use crate::{
    config::{self, Context, Dependency, ModConfig, ModProject},
    layout,
    plugin::capture,
    release,
    ui::{self, Progress, Tone, Ui},
};
use clap::{CommandFactory, Parser};
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashSet,
    fs,
    io::{IsTerminal, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use ymb_sdk::{Diagnostic, Result, hash, metadata, paths, t, unique_id};

const MAGIC: &[u8; 16] = b"YMB-DEPLOY-V1\0\0\0";
const TRAILER: u64 = 88;
const MAX_PAYLOAD: u64 = 1024 * 1024;

// --- Payload Schema & Trailer I/O ---

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Project {
    pub name: String,
    pub id: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prerelease_url: Option<String>,
    pub dependencies: Vec<Dependency>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Installer {
    pub project: Project,
    pub version: String,
    #[serde(default)]
    pub prerelease: bool,
}

impl Installer {
    pub fn from_config(name: &str, cfg: &ModConfig, prerelease: bool) -> Result<Self> {
        paths::identifier(name)?;
        paths::identifier(&cfg.id)?;
        let is_pre =
            prerelease || Version::parse(&cfg.release.version).is_ok_and(|v| !v.pre.is_empty());
        Ok(Self {
            project: Project {
                name: name.into(),
                id: cfg.id.clone(),
                url: cfg.release.url.clone().unwrap_or_default(),
                prerelease_url: cfg.release.prerelease_url.clone(),
                dependencies: cfg.dependencies.clone(),
            },
            version: cfg.release.version.clone(),
            prerelease: is_pre,
        })
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModSummary {
    id: String,
    #[serde(default)]
    requires: Option<String>,
    #[serde(default)]
    dependencies: Vec<Dependency>,
}

pub fn read_payload(path: &Path) -> Result<Option<Installer>> {
    let mut file = fs::File::open(path).map_err(|e| Diagnostic::io(path, e))?;
    let len = file.metadata().map_err(|e| Diagnostic::io(path, e))?.len();
    if len < TRAILER {
        return Ok(None);
    }
    file.seek(SeekFrom::End(-(TRAILER as i64)))
        .map_err(|e| Diagnostic::io(path, e))?;
    let mut trailer = [0u8; TRAILER as usize];
    file.read_exact(&mut trailer)
        .map_err(|e| Diagnostic::io(path, e))?;
    if &trailer[72..] != MAGIC {
        return Ok(None);
    }
    let size = u64::from_le_bytes(trailer[64..72].try_into().unwrap());
    if size > MAX_PAYLOAD || size > len - TRAILER {
        return Err(deploy_err("Invalid deploy payload length."));
    }
    file.seek(SeekFrom::Start(len - TRAILER - size))
        .map_err(|e| Diagnostic::io(path, e))?;
    let mut data = vec![0u8; size as usize];
    file.read_exact(&mut data)
        .map_err(|e| Diagnostic::io(path, e))?;
    if hash(&data).as_bytes() != &trailer[..64] {
        return Err(deploy_err("Deploy payload checksum mismatch."));
    }
    serde_json::from_slice(&data)
        .map(Some)
        .map_err(|e| deploy_err(e.to_string()))
}

pub fn write_payload(builder: &Path, target: &Path, installer: &Installer) -> Result<()> {
    if read_payload(builder)?.is_some() {
        return Err(deploy_err(
            "Use a standard YMB.exe (not an existing Deploy.exe) to build installers.",
        ));
    }
    let data = serde_json::to_vec(installer).map_err(|e| deploy_err(e.to_string()))?;
    if data.len() as u64 > MAX_PAYLOAD {
        return Err(deploy_err("Deploy payload exceeds 1 MiB."));
    }
    if let Some(p) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(p).map_err(|e| Diagnostic::io(p, e))?;
    }
    let tmp = paths::temporary_sibling(target);
    let res = (|| -> Result<()> {
        let mut src = fs::File::open(builder).map_err(|e| Diagnostic::io(builder, e))?;
        let mut dst = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| Diagnostic::io(&tmp, e))?;
        std::io::copy(&mut src, &mut dst).map_err(|e| Diagnostic::io(&tmp, e))?;
        for chunk in [
            data.as_slice(),
            hash(&data).as_bytes(),
            &(data.len() as u64).to_le_bytes(),
            MAGIC,
        ] {
            dst.write_all(chunk).map_err(|e| Diagnostic::io(&tmp, e))?;
        }
        dst.sync_all().map_err(|e| Diagnostic::io(&tmp, e))?;
        drop(dst);
        paths::rename(&tmp, target).map_err(|e| Diagnostic::io(target, e))
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

// --- HTTPS Downloading (native Windows System32/curl.exe) ---

fn curl_path() -> PathBuf {
    #[cfg(windows)]
    if let Some(sys) = std::env::var_os("SystemRoot") {
        let p = PathBuf::from(sys).join("System32/curl.exe");
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from("curl")
}

fn curl_command(max_filesize: &str) -> Command {
    let mut cmd = Command::new(curl_path());
    cmd.args([
        "--disable",
        "--globoff",
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-filesize",
        max_filesize,
        "--user-agent",
        &format!("YMB/{}", metadata::VERSION),
    ]);
    cmd
}

pub fn download(url: &str, dest: &Path) -> Result<()> {
    if !url
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
    {
        return Err(deploy_err(format!(
            "Refusing non-HTTPS download URL '{url}'."
        )));
    }
    if let Some(p) = dest.parent() {
        fs::create_dir_all(p).map_err(|e| Diagnostic::io(p, e))?;
    }
    let tmp = paths::temporary_sibling(dest);
    let mut cmd = curl_command("1073741824");
    cmd.args([
        "--retry",
        "2",
        "--connect-timeout",
        "15",
        "--max-time",
        "600",
        "--output",
    ])
    .arg(&tmp)
    .arg(url);
    let out = capture(&mut cmd, Duration::from_secs(620))?;
    if !out.status.success() {
        let _ = fs::remove_file(&tmp);
        return Err(deploy_err(format!(
            "Download failed for '{url}': {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    paths::rename(&tmp, dest).map_err(|e| Diagnostic::io(dest, e))
}

fn download_verified(url: &str, dest: &Path, expected_digest: Option<&str>) -> Result<()> {
    download(url, dest)?;
    let verified = (|| -> Result<()> {
        let expected = match expected_digest {
            Some(digest) => digest.to_owned(),
            None => {
                let sha_dest = release::checksum_path(dest);
                let suffix = url.find(['?', '#']).unwrap_or(url.len());
                let checksum_url = format!("{}.sha256{}", &url[..suffix], &url[suffix..]);
                download(&checksum_url, &sha_dest)?;
                let bytes = paths::read_limited(&sha_dest, 4096);
                let _ = fs::remove_file(&sha_dest);
                let bytes = bytes?;
                std::str::from_utf8(&bytes)
                    .ok()
                    .and_then(|s| s.split_whitespace().next())
                    .filter(|h| ymb_sdk::is_sha256_hex(h))
                    .ok_or_else(|| deploy_err(format!("Invalid .sha256 checksum for '{url}'.")))?
                    .to_owned()
            }
        };
        if !paths::hash_file(dest)?.eq_ignore_ascii_case(&expected) {
            return Err(Diagnostic::new(
                "DeploymentError",
                t!(cli_deploy_hash_mismatch, name = url),
                t!(cli_deploy_hash_hint),
            ));
        }
        Ok(())
    })();
    if verified.is_err() {
        let _ = fs::remove_file(dest);
    }
    verified
}

fn download_mod_archive(
    url: &str,
    pre_url: Option<&str>,
    prefer_pre: bool,
    dest: &Path,
) -> Result<()> {
    let mut candidates: Vec<(String, Option<String>)> = Vec::new();
    let push_unique = |list: &mut Vec<(String, Option<String>)>, u: String, d: Option<String>| {
        if !list.iter().any(|(existing, _)| existing == &u) {
            list.push((u, d));
        }
    };
    if prefer_pre {
        if let Some(explicit) = pre_url {
            let (resolved_url, digest) = resolve_github_asset(explicit, false)
                .unwrap_or_else(|| (explicit.to_owned(), None));
            push_unique(&mut candidates, resolved_url, digest);
        }
        if let Some((gh_pre, digest)) = resolve_github_asset(url, true) {
            push_unique(&mut candidates, gh_pre, digest);
        }
    }
    let (stable_url, stable_digest) =
        resolve_github_asset(url, false).unwrap_or_else(|| (url.to_owned(), None));
    push_unique(&mut candidates, stable_url, stable_digest);

    let mut last_err = None;
    for (candidate, digest) in &candidates {
        match download_verified(candidate, dest, digest.as_deref()) {
            Ok(()) => return Ok(()),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| deploy_err("No archive URL available.")))
}

fn fetch_json(url: &str) -> Result<Value> {
    let mut cmd = curl_command("16777216");
    cmd.args(["--header", "Accept: application/vnd.github+json", url]);
    let out = capture(&mut cmd, Duration::from_secs(30))?;
    if !out.status.success() {
        return Err(deploy_err(format!(
            "GitHub API request failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| deploy_err(e.to_string()))
}

// --- Shared Dependency Fetcher (reused by `YMB release --fetch-deps`) ---

pub fn fetch_mod_dependencies(
    context: &Context,
    proj: &ModProject,
    prerelease: bool,
) -> Result<()> {
    if proj.config.dependencies.is_empty() {
        return Ok(());
    }
    let work = context.work.join(format!("deps-{}", unique_id()));
    fs::create_dir_all(&work).map_err(|e| Diagnostic::io(&work, e))?;
    let res = (|| -> Result<()> {
        for dep in &proj.config.dependencies {
            let name = config::download_name(&dep.url)?;
            let target_dir = paths::resolve(&context.mods, name)?;
            if target_dir.join("config/ymb.mod.yaml").is_file() {
                continue;
            }
            if target_dir
                .try_exists()
                .map_err(|e| Diagnostic::io(&target_dir, e))?
            {
                return Err(deploy_err(t!(cli_dependency_occupied)).at(&target_dir));
            }
            let zip_path = work.join(format!("{name}.zip"));
            download_mod_archive(
                &dep.url,
                dep.prerelease_url.as_deref(),
                prerelease,
                &zip_path,
            )?;
            let extracted = work.join(name);
            release::extract_zip(&zip_path, &extracted)?;
            if extracted.join("package-manifest.json").is_file() {
                release::verify_manifest(&extracted, "package-manifest.json")?;
            }
            let _: (ModConfig, _) = config::load(&extracted.join("config/ymb.mod.yaml"))?;
            paths::rename(&extracted, &target_dir).map_err(|e| Diagnostic::io(&target_dir, e))?;
        }
        Ok(())
    })();
    let _ = paths::remove_tree(&context.work, &work);
    res
}

// --- Deploy-<Mod>.exe CLI & Transactional Installer ---

#[derive(Parser)]
#[command(
    name = "Deploy",
    disable_help_flag = true,
    about = "Install or update a YMB mod inside a WARNO mod folder."
)]
struct Options {
    /// Target WARNO mod folder (defaults to the folder containing this installer)
    #[arg(long, value_name = "FOLDER")]
    game: Option<PathBuf>,
    /// Use a local YMB release ZIP instead of downloading from GitHub
    #[arg(long, value_name = "ZIP")]
    builder: Option<PathBuf>,
    /// Use local mod package ZIP(s) instead of downloading (repeatable)
    #[arg(long, value_name = "ZIP")]
    project: Vec<PathBuf>,
    /// Include an optional dependency by name or extra mod ZIP URL (repeatable)
    #[arg(long, value_name = "NAME_OR_URL")]
    with: Vec<String>,
    /// Skip interactive confirmation prompts
    #[arg(long)]
    yes: bool,
    /// Prefer prerelease mod and YMB archives when available
    #[arg(long)]
    prerelease: bool,
    /// Fall back to the latest YMB release if no version satisfies requires
    #[arg(long)]
    try_latest_ymb: bool,
    /// Keep .ymb/config.yaml and saved mod data (such as deck IDs) when updating
    #[arg(long)]
    preserve_user_data: bool,
    /// Print installer and YMB versions
    #[arg(long, short = 'V')]
    version: bool,
    /// Print this help message
    #[arg(long, short = 'h')]
    help: bool,
}

pub fn run_installer(installer: Installer) -> Result<()> {
    let started = Instant::now();
    let opts = Options::try_parse().map_err(|e| {
        Diagnostic::new("CommandError", e.to_string(), "Run with --help for usage.")
    })?;
    if opts.help {
        let mut cmd = Options::command().name(format!("Deploy-{}.exe", installer.project.name));
        print!("{}", ui::help(&cmd.render_help().to_string()));
        for dep in &installer.project.dependencies {
            if let Ok(name) = config::download_name(&dep.url) {
                let kind = if dep.required { "required" } else { "optional" };
                let reason = dep
                    .reason
                    .as_deref()
                    .map(|r| format!(" — {r}"))
                    .unwrap_or_default();
                println!("  Dependency {name}: {kind}{reason}");
            }
        }
        return Ok(());
    }
    if opts.version {
        println!(
            "Deploy-{} {} (YMB {})",
            installer.project.name,
            installer.version,
            metadata::VERSION
        );
        return Ok(());
    }

    let ui = Ui::stderr();
    eprint!(
        "{}",
        ui.title(&format!(
            "Deploy {} v{}",
            installer.project.name, installer.version
        ))
    );

    let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let result = run_install_flow(&installer, &opts, interactive);
    eprint!("{}", ui.label("Elapsed", &ui::elapsed(started.elapsed())));
    if interactive && !opts.yes {
        let _ = ui::wait("Press Enter to close...");
    }
    result
}

fn run_install_flow(installer: &Installer, opts: &Options, interactive: bool) -> Result<()> {
    paths::identifier(&installer.project.name)?;
    paths::identifier(&installer.project.id)?;
    let game_dir = match &opts.game {
        Some(p) => paths::canonical_missing(p)?,
        None => std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(Path::to_owned))
            .ok_or_else(|| deploy_err("Cannot determine current folder."))?,
    };
    validate_game_dir(&game_dir)?;

    let ymb_dir = game_dir.join("YMB");
    let updating = ymb_dir.exists();
    let prefer_pre = opts.prerelease || installer.prerelease;

    // Ask about optional dependencies up front so confirmation lists the exact plan
    let mut chosen_deps: HashSet<String> = HashSet::new();
    let mut extra_with_urls: Vec<(String, String)> = Vec::new();
    let mut planned_names = Vec::new();
    for dep in &installer.project.dependencies {
        let dep_name = config::download_name(&dep.url)?.to_owned();
        let include = dep.required
            || opts
                .with
                .iter()
                .any(|w| w.eq_ignore_ascii_case(&dep_name) || w.eq_ignore_ascii_case(&dep.url))
            || (interactive
                && !opts.yes
                && ui::confirm(&[format!(
                    "Also install optional mod '{dep_name}'? {}",
                    dep.reason.as_deref().unwrap_or("")
                )])?);
        if include {
            chosen_deps.insert(paths::key(&dep_name));
            planned_names.push(dep_name);
        }
    }
    for extra in &opts.with {
        if extra.to_ascii_lowercase().starts_with("https://") {
            let extra_name = config::download_name(extra)?.to_owned();
            if chosen_deps.insert(paths::key(&extra_name)) {
                planned_names.push(extra_name.clone());
                extra_with_urls.push((extra_name, extra.clone()));
            }
        }
    }
    planned_names.push(installer.project.name.clone());

    let mut confirm_lines = vec![format!(
        "Install and sync [{}] inside {}.",
        planned_names.join(", "),
        paths::display(&game_dir)
    )];
    if updating {
        confirm_lines.push("Restore currently tracked live files before replacing YMB/.".into());
        confirm_lines.push(if opts.preserve_user_data {
            "Preserve .ymb/config.yaml, portable Rust engine, and mod persistent data (e.g. saved deck IDs).".into()
        } else {
            "Replace YMB/ cleanly (keeps the portable Rust engine; pass --preserve-user-data to keep .ymb/config.yaml and saved mod data).".into()
        });
    }
    if !opts.yes {
        if !interactive {
            return Err(Diagnostic::new(
                "CommandError",
                "Confirmation requires a terminal (or pass --yes).",
                "Re-run with --yes to confirm unattended deployment.",
            ));
        }
        if !ui::confirm(&confirm_lines)? {
            eprint!(
                "{}",
                Ui::stderr().block("  ", t!(cli_prompt_cancelled), Tone::Muted)
            );
            return Ok(());
        }
    }

    let lock = paths::FileLock::try_acquire(&game_dir.join(".ymb-deploy.lock"), "deploy")?;
    let work = game_dir.join(format!(".ymb-deploy-{}", unique_id()));
    let stage_ymb = game_dir.join(format!(".ymb-stage-{}", unique_id()));
    fs::create_dir_all(&work).map_err(|e| Diagnostic::io(&work, e))?;

    let mut steps = vec![
        "Download & verify mod packages".into(),
        "Download & stage YMB builder".into(),
        "Validate staged build before touching live files".into(),
    ];
    if updating {
        steps.push("Restore previous tracked files".into());
    }
    steps.push("Install staged YMB folder".into());
    steps.push("Apply mods to WARNO (sync)".into());
    let progress = Progress::start(steps);

    let outcome = (|| -> Result<Vec<String>> {
        let resolved = resolve_packages(
            installer,
            opts,
            &work,
            prefer_pre,
            &chosen_deps,
            &extra_with_urls,
        )?;
        let prev_ctx = updating
            .then(|| Context::resolve(Some(&ymb_dir)).ok())
            .flatten();
        stage_installation(
            opts,
            &work,
            &ymb_dir,
            &stage_ymb,
            updating,
            prev_ctx.as_ref(),
            &resolved.packages,
            &resolved.requires,
            prefer_pre,
        )?;
        swap_and_sync(
            &game_dir,
            &ymb_dir,
            &stage_ymb,
            updating,
            prev_ctx.as_ref(),
            &resolved.packages,
        )?;
        Ok(resolved.packages.into_iter().map(|p| p.name).collect())
    })();

    drop(progress);
    let _ = paths::remove_tree(&game_dir, &work);
    if stage_ymb.exists() {
        let _ = paths::remove_tree(&game_dir, &stage_ymb);
    }
    drop(lock);

    let installed = outcome?;
    let out_ui = Ui::stdout();
    println!(
        "\n  {} Installed and synced [{}] into {}.",
        out_ui.paint(out_ui.glyphs().check, Tone::Good),
        installed.join(", "),
        paths::display(&ymb_dir)
    );
    print!(
        "{}",
        out_ui.label(
            "Next",
            "Run GenerateMod.bat in your WARNO mod folder, then enable the mod in WARNO."
        )
    );
    print!(
        "{}",
        out_ui.label("Customize", "Edit YMB/.ymb/config.yaml or run YMB/YMB.exe.")
    );
    print!("{}", out_ui.label("Docs", "YMB/docs/README.md"));
    let guide = format!("YMB/mods/{}/GUIDE.md", installer.project.name);
    if game_dir.join(&guide).is_file() {
        print!("{}", out_ui.label("Guide", &guide));
    }
    print!("{}", out_ui.label("Help", "https://discord.gg/33Sqn6dTjf"));
    Ok(())
}

struct StagedPackage {
    name: String,
    id: String,
    dir: PathBuf,
}

struct ResolvedPackages {
    packages: Vec<StagedPackage>,
    requires: Vec<VersionReq>,
}

fn resolve_packages(
    installer: &Installer,
    opts: &Options,
    work: &Path,
    prefer_pre: bool,
    chosen_deps: &HashSet<String>,
    extra_with_urls: &[(String, String)],
) -> Result<ResolvedPackages> {
    let mut selected = Vec::new();
    let mut visited = HashSet::new();
    let mut seen_ids = HashSet::new();
    let mut matched_with: HashSet<String> = HashSet::new();
    let mut queue = vec![(
        installer.project.name.clone(),
        installer.project.url.clone(),
        installer.project.prerelease_url.clone(),
    )];
    for (ename, eurl) in extra_with_urls {
        queue.push((ename.clone(), eurl.clone(), None));
        matched_with.insert(paths::key(eurl));
    }
    let mut requires: Vec<VersionReq> = Vec::new();

    while let Some((name, url, pre_url)) = queue.pop() {
        if !visited.insert(paths::key(&name)) {
            continue;
        }
        ui::phase(format!("Fetching {name}"));
        let zip_path = if let Some(local) = opts.project.iter().find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| config::download_name(n).ok())
                .is_some_and(|dn| dn.eq_ignore_ascii_case(&name))
        }) {
            local.clone()
        } else {
            let dst = work.join(format!("{name}.zip"));
            download_mod_archive(&url, pre_url.as_deref(), prefer_pre, &dst)?;
            dst
        };
        let stage_mod = work.join("mods").join(&name);
        release::extract_zip(&zip_path, &stage_mod)?;
        if stage_mod.join("package-manifest.json").is_file() {
            release::verify_manifest(&stage_mod, "package-manifest.json")?;
        }
        let mod_yaml = stage_mod.join("config/ymb.mod.yaml");
        let doc = config::load_yaml(&mod_yaml)?;
        let summary: ModSummary = serde_json::from_value(doc.value)
            .map_err(|e| deploy_err(format!("Invalid mod manifest for '{name}': {e}")))?;
        paths::identifier(&summary.id)?;
        if name == installer.project.name && !summary.id.eq_ignore_ascii_case(&installer.project.id)
        {
            return Err(deploy_err(t!(
                cli_deploy_project_mismatch,
                expected = installer.project.id,
                actual = summary.id
            ))
            .at(&mod_yaml));
        }
        if !seen_ids.insert(paths::key(&summary.id)) {
            return Err(deploy_err(format!(
                "Duplicate project ID '{}' encountered while resolving packages.",
                summary.id
            )));
        }
        if let Some(req_str) = &summary.requires {
            requires.push(
                VersionReq::parse(req_str)
                    .map_err(|e| config::config_error(&mod_yaml, e.to_string()))?,
            );
        }
        for dep in &summary.dependencies {
            let dep_name = config::download_name(&dep.url)?.to_owned();
            let mut matched_flag = false;
            for w in &opts.with {
                if w.eq_ignore_ascii_case(&dep_name) || w.eq_ignore_ascii_case(&dep.url) {
                    matched_with.insert(paths::key(w));
                    matched_flag = true;
                }
            }
            if dep.required || chosen_deps.contains(&paths::key(&dep_name)) || matched_flag {
                queue.push((dep_name, dep.url.clone(), dep.prerelease_url.clone()));
            }
        }
        selected.push(StagedPackage {
            name,
            id: summary.id,
            dir: stage_mod,
        });
    }
    for w in &opts.with {
        if !matched_with.contains(&paths::key(w)) {
            return Err(Diagnostic::new(
                "CommandError",
                format!("Unknown --with dependency '{w}'."),
                "Pass a declared optional dependency name or a direct https://...zip URL.",
            ));
        }
    }
    Ok(ResolvedPackages {
        packages: selected,
        requires,
    })
}

#[allow(clippy::too_many_arguments)]
fn stage_installation(
    opts: &Options,
    work: &Path,
    ymb_dir: &Path,
    stage_ymb: &Path,
    updating: bool,
    prev_ctx: Option<&Context>,
    selected: &[StagedPackage],
    requires: &[VersionReq],
    prefer_pre: bool,
) -> Result<()> {
    // Step 1: Download or use local YMB builder release ZIP
    ui::step(1);
    ui::phase("Preparing YMB builder archive".into());
    let builder_zip = match &opts.builder {
        Some(p) => p.clone(),
        None => {
            let (url, digest) = resolve_ymb_release_url(requires, prefer_pre, opts.try_latest_ymb)?;
            let dst = work.join("YMB.zip");
            download_verified(&url, &dst, digest.as_deref())?;
            dst
        }
    };
    release::extract_zip(&builder_zip, stage_ymb)?;
    if stage_ymb.join("release-manifest.json").is_file() {
        release::verify_manifest(stage_ymb, "release-manifest.json")?;
    }

    // Carry portable Rust engine + local config (pruned to installed mods) + persistent mod data
    let selected_id_keys: HashSet<String> = selected.iter().map(|p| paths::key(&p.id)).collect();
    if ymb_dir.join(".ymb/engine").is_dir() {
        paths::copy_tree_volatile(&ymb_dir.join(".ymb/engine"), &stage_ymb.join(".ymb/engine"))?;
    }
    if opts.preserve_user_data {
        let prev_local = [
            ymb_dir.join(layout::LOCAL_CONFIG),
            ymb_dir.join(layout::LEGACY_LOCAL_CONFIG),
        ]
        .into_iter()
        .find(|p| p.is_file());
        if let Some(src_cfg) = prev_local {
            copy_pruned_local_config(
                &src_cfg,
                &stage_ymb.join(layout::LOCAL_CONFIG),
                &selected_id_keys,
            )?;
        }
    }
    let staged_ctx = Context::resolve(Some(stage_ymb)).ok();
    let staged_mods_dir = staged_ctx
        .as_ref()
        .map_or_else(|| stage_ymb.join("mods"), |c| c.mods.clone());
    let prev_mods_dir = prev_ctx.map_or_else(|| ymb_dir.join("mods"), |c| c.mods.clone());

    // Index previous mods by both folder name and declared mod id so renames preserve persistent data.
    let mut prev_mods_by_id: std::collections::HashMap<String, PathBuf> =
        std::collections::HashMap::new();
    if opts.preserve_user_data && prev_mods_dir.is_dir() {
        for entry in fs::read_dir(&prev_mods_dir)
            .map_err(|e| Diagnostic::io(&prev_mods_dir, e))?
            .flatten()
        {
            let p = entry.path();
            let manifest = p.join("config/ymb.mod.yaml");
            if manifest.is_file()
                && let Ok(doc) = config::load_yaml(&manifest)
                && let Some(id) = doc.value.get("id").and_then(Value::as_str)
            {
                prev_mods_by_id.insert(paths::key(id), p);
            }
        }
    }
    for pkg in selected {
        let dst = staged_mods_dir.join(&pkg.name);
        paths::copy_tree_volatile(&pkg.dir, &dst)?;
        if opts.preserve_user_data {
            let prev_mod_dir = prev_mods_by_id
                .get(&paths::key(&pkg.id))
                .cloned()
                .unwrap_or_else(|| prev_mods_dir.join(&pkg.name));
            let prev_persist = prev_mod_dir.join("config/.ymb");
            if prev_persist.is_dir() {
                for entry in
                    fs::read_dir(&prev_persist).map_err(|e| Diagnostic::io(&prev_persist, e))?
                {
                    let entry = entry.map_err(|e| Diagnostic::io(&prev_persist, e))?;
                    let fname = entry.file_name();
                    if crate::storage::disposable(&fname.to_string_lossy()) {
                        continue;
                    }
                    let src = entry.path();
                    let target = dst.join("config/.ymb").join(&fname);
                    if src.is_dir() {
                        paths::copy_tree_volatile(&src, &target)?;
                    } else if src.is_file() {
                        paths::copy_atomic(&src, &target)?;
                    }
                }
            }
        }
    }

    // Step 2: Validate staged build against WARNO before touching live files.
    ui::step(2);
    let staged_exe = stage_ymb.join(layout::EXECUTABLE);
    if !staged_exe.is_file() {
        return Err(deploy_err(t!(cli_deploy_missing_exe)).at(&staged_exe));
    }
    let prev_state = prev_ctx.map_or_else(|| ymb_dir.join(".ymb/state"), |c| c.state.clone());
    let staged_state = staged_ctx
        .as_ref()
        .map_or_else(|| stage_ymb.join(".ymb/state"), |c| c.state.clone());
    let copied_state = if updating && prev_state.is_dir() && prev_state != staged_state {
        paths::copy_tree_volatile(&prev_state, &staged_state)?;
        true
    } else {
        false
    };
    let mut val_cmd = Command::new(&staged_exe);
    val_cmd.args(["validate", "--ymb-path"]).arg(stage_ymb);
    for pkg in selected {
        val_cmd.args(["--mod", &pkg.id]);
    }
    let out = capture(&mut val_cmd, Duration::from_secs(300))?;
    if copied_state && staged_state.is_dir() {
        let remove_root = staged_state.parent().unwrap_or(stage_ymb);
        let _ = paths::remove_tree(remove_root, &staged_state);
    }
    if !out.status.success() {
        ui::failed_step(2);
        return Err(deploy_err(format!(
            "Staged build validation failed before touching WARNO:\n{}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(())
}

fn swap_and_sync(
    game_dir: &Path,
    ymb_dir: &Path,
    stage_ymb: &Path,
    updating: bool,
    prev_ctx: Option<&Context>,
    selected: &[StagedPackage],
) -> Result<()> {
    // Step 3 (if updating): Restore previously tracked live files cleanly via old YMB
    let mut step_idx = 3usize;
    let mut recovered_prev_live = false;
    if updating {
        ui::step(step_idx);
        let old_exe = ymb_dir.join(layout::EXECUTABLE);
        let prev_manifest = prev_ctx
            .map_or_else(|| ymb_dir.join(".ymb/state"), |c| c.state.clone())
            .join("manifest.json");
        if prev_manifest.is_file() {
            if !old_exe.is_file() {
                return Err(deploy_err(t!(cli_deploy_missing_exe)).at(&old_exe));
            }
            let mut rec = Command::new(&old_exe);
            rec.args(["recover", "--yes", "--ymb-path"]).arg(ymb_dir);
            let out = capture(&mut rec, Duration::from_secs(180))?;
            if !out.status.success() {
                ui::failed_step(step_idx);
                return Err(deploy_err(format!(
                    "Failed to recover previous live files:\n{}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            recovered_prev_live = true;
        }
        step_idx += 1;
    }

    // Swap staged YMB/ into place while retaining backup until sync completes cleanly
    ui::step(step_idx);
    let bak = game_dir.join(format!(".ymb-backup-{}", unique_id()));
    let had_prev = ymb_dir.exists();
    if had_prev {
        paths::rename(ymb_dir, &bak).map_err(|e| Diagnostic::io(ymb_dir, e))?;
    }
    if let Err(err) = paths::rename(stage_ymb, ymb_dir) {
        let mut diag = Diagnostic::io(ymb_dir, err);
        if had_prev && let Err(rb) = paths::rename(&bak, ymb_dir) {
            diag = diag.detail(format!(
                "Failed to restore previous YMB/ from {}: {rb}",
                paths::display(&bak)
            ));
        }
        return Err(diag);
    }
    step_idx += 1;

    // Apply mods via fresh YMB.exe sync --yes; roll back YMB/ if sync fails
    ui::step(step_idx);
    let live_exe = ymb_dir.join(layout::EXECUTABLE);
    let mut sync_cmd = Command::new(&live_exe);
    sync_cmd.args(["sync", "--yes", "--ymb-path"]).arg(ymb_dir);
    for pkg in selected {
        sync_cmd.args(["--mod", &pkg.id]);
    }
    let result = capture(&mut sync_cmd, Duration::from_secs(300)).and_then(|out| {
        if out.status.success() {
            Ok(())
        } else {
            Err(deploy_err(t!(cli_deploy_sync_failed))
                .detail(String::from_utf8_lossy(&out.stderr).trim()))
        }
    });
    if let Err(mut err) = result {
        ui::failed_step(step_idx);
        // Recovery records are bound to the installed folder. Keep both
        // copies if sync was interrupted or already committed live changes.
        let live_ctx = Context::resolve(Some(ymb_dir)).ok();
        let pending = live_ctx
            .as_ref()
            .map_or_else(|| ymb_dir.join(".ymb/transaction"), |c| c.journal.clone());
        let manifest = live_ctx
            .as_ref()
            .map_or_else(|| ymb_dir.join(".ymb/state"), |c| c.state.clone())
            .join("manifest.json");
        if had_prev
            && !pending.try_exists().unwrap_or(true)
            && !manifest.try_exists().unwrap_or(true)
        {
            let failed_dir = game_dir.join(format!(".ymb-failed-{}", unique_id()));
            match paths::rename(ymb_dir, &failed_dir) {
                Ok(()) => match paths::rename(&bak, ymb_dir) {
                    Ok(()) => {
                        let _ = paths::remove_tree(game_dir, &failed_dir);
                        if recovered_prev_live {
                            err = err.detail(
                                "Restored the previous YMB/ folder, but live WARNO files were already reverted to vanilla before the failed sync. Run 'YMB/YMB.exe sync' to re-apply your previous mods.",
                            );
                        }
                    }
                    Err(rb) => {
                        let _ = paths::rename(&failed_dir, ymb_dir);
                        err = err.detail(format!(
                            "Could not restore previous YMB/ from {}: {rb}",
                            paths::display(&bak)
                        ));
                    }
                },
                Err(mv) => {
                    err = err.detail(format!(
                        "Could not move failed YMB/ aside for rollback: {mv}"
                    ));
                }
            }
        }
        return Err(if had_prev && bak.exists() {
            err.with("previousInstallation", paths::display(&bak))
        } else {
            err
        });
    }
    if had_prev && bak.exists() {
        let _ = paths::remove_tree(game_dir, &bak);
    }
    Ok(())
}

fn validate_game_dir(dir: &Path) -> Result<()> {
    if dir.join(".git").exists()
        || dir.join("Cargo.toml").is_file()
        || dir.join("YMB/.git").exists()
        || (dir.join("YMB/Cargo.toml").is_file() && dir.join("YMB/src/ymb/src/main.rs").is_file())
    {
        return Err(Diagnostic::new(
            "DeploymentError",
            t!(cli_deploy_git_refuse),
            t!(cli_deploy_git_hint),
        )
        .at(dir));
    }
    let ymb_dir = dir.join("YMB");
    let journal = if ymb_dir.is_dir() {
        Context::resolve(Some(&ymb_dir))
            .map(|c| c.journal)
            .unwrap_or_else(|_| ymb_dir.join(".ymb/transaction"))
    } else {
        ymb_dir.join(".ymb/transaction")
    };
    if journal.exists() {
        return Err(Diagnostic::new(
            "DeploymentError",
            t!(cli_pending_tx),
            t!(cli_pending_tx_hint),
        )
        .at(journal));
    }
    if !dir.join("GameData").is_dir()
        || !dir.join("CommonData").is_dir()
        || !dir.join("GenerateMod.bat").is_file()
    {
        return Err(Diagnostic::new(
            "DeploymentError",
            t!(cli_deploy_invalid_game),
            t!(cli_deploy_game_hint),
        )
        .at(dir));
    }
    Ok(())
}

fn copy_pruned_local_config(
    src: &Path,
    dst: &Path,
    installed_mod_keys: &HashSet<String>,
) -> Result<()> {
    let Ok(mut doc) = config::load_yaml(src) else {
        return paths::copy_atomic(src, dst);
    };
    let mut modified = false;
    if let Some(mods) = doc.value.get_mut("mods").and_then(Value::as_object_mut) {
        let before = mods.len();
        mods.retain(|k, _| installed_mod_keys.contains(&paths::key(k)));
        if mods.len() != before {
            modified = true;
        }
        // Re-enable mods explicitly selected for this Deploy install so validation/sync can run.
        for cfg in mods.values_mut() {
            if let Some(obj) = cfg.as_object_mut()
                && obj.get("enabled") == Some(&Value::Bool(false))
            {
                obj.remove("enabled");
                modified = true;
            }
        }
    }
    if !modified {
        return paths::copy_atomic(src, dst);
    }
    let mut rendered = String::new();
    write_yaml_value(&doc.value, 0, &mut rendered);
    paths::write_atomic(dst, rendered)
}

fn write_yaml_value(value: &Value, indent: usize, out: &mut String) {
    let pad = " ".repeat(indent);
    match value {
        Value::Object(map) if map.is_empty() => out.push_str("{}\n"),
        Value::Object(map) => {
            for (k, v) in map {
                out.push_str(&pad);
                out.push_str(&yaml_key(k));
                out.push(':');
                match v {
                    Value::Object(m) if !m.is_empty() => {
                        out.push('\n');
                        write_yaml_value(v, indent + 2, out);
                    }
                    Value::Array(a) if !a.is_empty() => {
                        out.push('\n');
                        write_yaml_value(v, indent + 2, out);
                    }
                    _ => {
                        out.push(' ');
                        write_yaml_scalar(v, out);
                        out.push('\n');
                    }
                }
            }
        }
        Value::Array(arr) if arr.is_empty() => out.push_str("[]\n"),
        Value::Array(arr) => {
            for item in arr {
                out.push_str(&pad);
                match item {
                    Value::Object(m) if !m.is_empty() => {
                        out.push_str("-\n");
                        write_yaml_value(item, indent + 2, out);
                    }
                    Value::Array(a) if !a.is_empty() => {
                        out.push_str("-\n");
                        write_yaml_value(item, indent + 2, out);
                    }
                    _ => {
                        out.push_str("- ");
                        write_yaml_scalar(item, out);
                        out.push('\n');
                    }
                }
            }
        }
        _ => {
            out.push_str(&pad);
            write_yaml_scalar(value, out);
            out.push('\n');
        }
    }
}

fn yaml_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        && !matches!(
            key.to_ascii_lowercase().as_str(),
            "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "~"
        )
    {
        key.to_owned()
    } else {
        serde_json::to_string(key).unwrap()
    }
}

fn write_yaml_scalar(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => out.push_str(&serde_json::to_string(s).unwrap()),
        Value::Array(_) => out.push_str("[]"),
        Value::Object(_) => out.push_str("{}"),
    }
}

fn parse_release_version(raw: &str) -> Option<Version> {
    let trimmed = raw.trim().trim_start_matches('v');
    if let Ok(v) = Version::parse(trimmed) {
        return Some(v);
    }
    // Support unified `x.x` release tags (e.g. "3.0" -> 3.0.0)
    if let Some((maj, min)) = trimmed.split_once('.')
        && !min.contains('.')
        && let Ok(v) = Version::parse(&format!("{maj}.{min}.0"))
    {
        return Some(v);
    }
    // Extract version token from release titles like "YMB 3.0.0 (Preview)"
    for token in raw.split_whitespace() {
        let tok = token
            .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-' && c != '+')
            .trim_start_matches('v');
        if tok.contains('.') {
            if let Ok(v) = Version::parse(tok) {
                return Some(v);
            }
            if let Some((maj, min)) = tok.split_once('.')
                && !min.contains('.')
                && let Ok(v) = Version::parse(&format!("{maj}.{min}.0"))
            {
                return Some(v);
            }
        }
    }
    None
}

enum GitHubAssetRef<'a> {
    Latest {
        owner: &'a str,
        repo: &'a str,
        asset: &'a str,
    },
    Tag {
        owner: &'a str,
        repo: &'a str,
        tag: &'a str,
        asset: &'a str,
    },
}

fn parse_github_asset_url(url: &str) -> Option<GitHubAssetRef<'_>> {
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("HTTPS://github.com/"))?;
    let mut parts = rest.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    if parts.next()? != "releases" || owner.is_empty() || repo.is_empty() {
        return None;
    }
    match parts.next()? {
        "latest" => {
            if parts.next()? != "download" {
                return None;
            }
            let asset = parts.next()?;
            if parts.next().is_some() || asset.is_empty() {
                return None;
            }
            Some(GitHubAssetRef::Latest { owner, repo, asset })
        }
        "download" => {
            let tag = parts.next()?;
            let asset = parts.next()?;
            if parts.next().is_some() || tag.is_empty() || asset.is_empty() {
                return None;
            }
            Some(GitHubAssetRef::Tag {
                owner,
                repo,
                tag,
                asset,
            })
        }
        _ => None,
    }
}

fn extract_release_asset(rel: &Value, asset_name: &str) -> Option<(String, Option<String>)> {
    rel["assets"].as_array()?.iter().find_map(|a| {
        a["name"]
            .as_str()
            .filter(|n| n.eq_ignore_ascii_case(asset_name))?;
        let dl = a["browser_download_url"].as_str()?.to_owned();
        let sha = a["digest"]
            .as_str()
            .and_then(|d| d.strip_prefix("sha256:"))
            .filter(|h| ymb_sdk::is_sha256_hex(h))
            .map(str::to_owned);
        Some((dl, sha))
    })
}

fn resolve_github_asset(url: &str, include_prerelease: bool) -> Option<(String, Option<String>)> {
    match parse_github_asset_url(url)? {
        GitHubAssetRef::Tag {
            owner,
            repo,
            tag,
            asset,
        } => {
            let api = format!("https://api.github.com/repos/{owner}/{repo}/releases/tags/{tag}");
            let rel = fetch_json(&api).ok()?;
            extract_release_asset(&rel, asset)
        }
        GitHubAssetRef::Latest { owner, repo, asset } if !include_prerelease => {
            let api = format!("https://api.github.com/repos/{owner}/{repo}/releases/latest");
            let rel = fetch_json(&api).ok()?;
            extract_release_asset(&rel, asset)
        }
        GitHubAssetRef::Latest { owner, repo, asset } => {
            let api = format!("https://api.github.com/repos/{owner}/{repo}/releases?per_page=30");
            let releases = fetch_json(&api).ok()?;
            let list = releases.as_array()?;
            let mut best: Option<(Version, bool, String, Option<String>)> = None;
            for rel in list {
                if rel["draft"] == true {
                    continue;
                }
                let is_pre = rel["prerelease"] == true;
                let Some((dl, sha)) = extract_release_asset(rel, asset) else {
                    continue;
                };
                let ver = rel["name"]
                    .as_str()
                    .and_then(parse_release_version)
                    .or_else(|| rel["tag_name"].as_str().and_then(parse_release_version))
                    .unwrap_or_else(|| Version::new(0, 0, 0));
                let better = best
                    .as_ref()
                    .is_none_or(|(bv, bp, _, _)| ver > *bv || (ver == *bv && is_pre && !*bp));
                if better {
                    best = Some((ver, is_pre, dl, sha));
                }
            }
            best.map(|(_, _, dl, sha)| (dl, sha))
        }
    }
}

fn resolve_ymb_release_url(
    requires: &[VersionReq],
    prerelease: bool,
    try_latest: bool,
) -> Result<(String, Option<String>)> {
    let allow_pre = prerelease || requires.iter().any(config::allows_prerelease);
    let releases = fetch_json("https://api.github.com/repos/Yokaiste/YMB/releases?per_page=30")?;
    let list = releases
        .as_array()
        .ok_or_else(|| deploy_err("Unexpected GitHub releases response."))?;
    let mut best: Option<(Version, String, Option<String>)> = None;
    let mut latest_any: Option<(Version, String, Option<String>)> = None;
    for rel in list {
        if rel["draft"] == true {
            continue;
        }
        let is_pre = rel["prerelease"] == true;
        if is_pre && !allow_pre {
            continue;
        }
        let assets = rel["assets"].as_array();
        let asset_ver = assets.and_then(|list| {
            list.iter().find_map(|a| {
                let n = a["name"].as_str()?;
                n.strip_prefix("YMB-")
                    .and_then(|s| s.strip_suffix(".zip"))
                    .and_then(parse_release_version)
            })
        });
        let Some(ver) = asset_ver
            .or_else(|| rel["name"].as_str().and_then(parse_release_version))
            .or_else(|| rel["tag_name"].as_str().and_then(parse_release_version))
        else {
            continue;
        };
        let Some((url, digest)) = assets.and_then(|assets| {
            assets.iter().find_map(|a| {
                let n = a["name"].as_str()?;
                (n.eq_ignore_ascii_case("YMB.zip")
                    || (n.starts_with("YMB-") && n.ends_with(".zip")))
                .then(|| {
                    let dl = a["browser_download_url"].as_str()?.to_owned();
                    let sha = a["digest"]
                        .as_str()
                        .and_then(|d| d.strip_prefix("sha256:"))
                        .filter(|h| ymb_sdk::is_sha256_hex(h))
                        .map(str::to_owned);
                    Some((dl, sha))
                })
                .flatten()
            })
        }) else {
            continue;
        };
        if latest_any.as_ref().is_none_or(|(bv, _, _)| ver > *bv) {
            latest_any = Some((ver.clone(), url.clone(), digest.clone()));
        }
        let ok = requires
            .iter()
            .all(|r| config::version_matches(r, &ver, allow_pre));
        if ok && best.as_ref().is_none_or(|(bv, _, _)| ver > *bv) {
            best = Some((ver, url, digest));
        }
    }
    if let Some((_, url, digest)) = best {
        return Ok((url, digest));
    }
    if try_latest && let Some((_, url, digest)) = latest_any {
        return Ok((url, digest));
    }
    let req_desc = requires
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" && ");
    Err(Diagnostic::new(
        "DeploymentError",
        t!(cli_deploy_no_builder, requires = req_desc),
        t!(cli_deploy_no_builder_hint),
    ))
}

fn deploy_err(reason: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::new("DeploymentError", reason, t!(common_io_hint))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pruned_local_config_keeps_comments_when_unchanged_and_emits_yaml_when_pruned() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src.yaml");
        let dst = tmp.path().join("dst.yaml");
        let raw = "# keep this comment\nversion: 3\nmods:\n  demo:\n    variables:\n      k: 5\n";
        paths::write_atomic(&src, raw).unwrap();
        let keep = HashSet::from([paths::key("demo")]);
        copy_pruned_local_config(&src, &dst, &keep).unwrap();
        assert_eq!(fs::read_to_string(&dst).unwrap(), raw);

        // Pruning stale mod & re-enabling disabled installed mod writes valid YAML (not JSON).
        let with_stale = "version: 3\nmods:\n  demo:\n    enabled: false\n    variables:\n      k: 5\n  old:\n    enabled: true\n";
        paths::write_atomic(&src, with_stale).unwrap();
        copy_pruned_local_config(&src, &dst, &keep).unwrap();
        let out = fs::read_to_string(&dst).unwrap();
        assert!(!out.trim_start().starts_with('{'), "expected YAML:\n{out}");
        let parsed = config::load_yaml(&dst).unwrap();
        assert!(parsed.value["mods"].get("old").is_none());
        assert!(parsed.value["mods"]["demo"].get("enabled").is_none());
        assert_eq!(parsed.value["mods"]["demo"]["variables"]["k"], 5);
    }

    #[test]
    fn deploy_options_have_help_docs_and_rejects_unknown_with_and_non_https() {
        let help = Options::command().render_help().to_string();
        assert!(help.contains("Target WARNO mod folder"));
        assert!(help.contains("Keep .ymb/config.yaml"));

        let tmp = tempfile::tempdir().unwrap();
        assert!(download("http://example.com/a.zip", &tmp.path().join("a.zip")).is_err());

        // Unknown --with name is rejected cleanly when resolving local package ZIPs.
        let pkg_src = tmp.path().join("pkg");
        paths::write_atomic(
            &pkg_src.join("config/ymb.mod.yaml"),
            "version: 3\nid: demo\nname: Demo\n",
        )
        .unwrap();
        let pkg_zip = tmp.path().join("Demo-config.zip");
        release::zip_directory(&pkg_src, &pkg_zip).unwrap();
        let installer = Installer {
            project: Project {
                name: "Demo".into(),
                id: "demo".into(),
                url: "https://example.com/Demo-config.zip".into(),
                prerelease_url: None,
                dependencies: vec![],
            },
            version: "1.0.0".into(),
            prerelease: false,
        };
        let opts = Options {
            game: None,
            builder: None,
            project: vec![pkg_zip],
            with: vec!["nonexistent_dep".into()],
            yes: true,
            prerelease: false,
            try_latest_ymb: false,
            preserve_user_data: false,
            version: false,
            help: false,
        };
        let work = tmp.path().join("work");
        fs::create_dir_all(&work).unwrap();
        let err = resolve_packages(&installer, &opts, &work, false, &HashSet::new(), &[])
            .err()
            .unwrap();
        assert_eq!(err.category, "CommandError");
        assert!(err.reason.contains("nonexistent_dep"));
    }

    #[test]
    fn parses_x_x_release_tags_titles_and_github_asset_urls() {
        assert_eq!(parse_release_version("3.0"), Some(Version::new(3, 0, 0)));
        assert_eq!(parse_release_version("2.10"), Some(Version::new(2, 10, 0)));
        assert_eq!(parse_release_version("3.0.2"), Some(Version::new(3, 0, 2)));
        assert_eq!(
            parse_release_version("YMB 3.0.1 (Preview)"),
            Some(Version::new(3, 0, 1))
        );
        assert_eq!(parse_release_version("preview"), None);
        assert!(matches!(
            parse_github_asset_url(
                "https://github.com/Yokaiste/YSM/releases/latest/download/YSM-config.zip"
            ),
            Some(GitHubAssetRef::Latest {
                owner: "Yokaiste",
                repo: "YSM",
                asset: "YSM-config.zip",
            })
        ));
        assert!(matches!(
            parse_github_asset_url(
                "https://github.com/Yokaiste/YSM/releases/download/2.9/YSM-config.zip"
            ),
            Some(GitHubAssetRef::Tag {
                owner: "Yokaiste",
                repo: "YSM",
                tag: "2.9",
                asset: "YSM-config.zip",
            })
        ));
        assert!(parse_github_asset_url("https://example.com/YSM-config.zip").is_none());
    }
}
