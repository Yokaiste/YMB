use std::{
    collections::BTreeMap, ffi::OsString, fs, io::IsTerminal, path::Path, process::Command, thread,
    time::Duration,
};

use semver::{BuildMetadata, Version, VersionReq};
use serde_json::Value;
use ymb::{
    plugin,
    ui::{self, Progress, Tone, Ui},
};
use ymb_sdk::{Diagnostic, Result, paths};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateKind {
    Toolchain,
    Dependency,
    Action,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedUpdate {
    pub kind: UpdateKind,
    pub name: String,
    pub current: String,
    pub target: String,
    pub major: bool,
    /// Optional Cargo.toml version requirement update (None for lockfile-only compatible bumps).
    pub manifest_target: Option<String>,
}

#[derive(Debug)]
struct RustCheck {
    workspace_ver: Option<Version>,
    local_ver: Option<Version>,
    latest_stable: Option<Version>,
    workflow_vers: Vec<(String, String)>,
}

fn cargo_program() -> OsString {
    std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"))
}

fn curl_get(url: &str, github_api: bool) -> Result<String> {
    let mut cmd = Command::new("curl.exe");
    cmd.args([
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--max-time",
        "15",
        "--retry",
        "1",
        "-H",
        "User-Agent: YMB-xtask-updater",
    ]);
    if github_api {
        cmd.args(["-H", "Accept: application/vnd.github+json"]);
        if let Some(tok) = std::env::var_os("GH_TOKEN").or_else(|| std::env::var_os("GITHUB_TOKEN"))
            && let Some(s) = tok.to_str()
            && !s.trim().is_empty()
        {
            cmd.args(["-H", &format!("Authorization: Bearer {}", s.trim())]);
        }
    }
    cmd.arg(url);
    let out = plugin::capture(&mut cmd, Duration::from_secs(25))?;
    if !out.status.success() {
        return Err(Diagnostic::new(
            "NetworkError",
            format!("Request failed for {url}."),
            "Check your internet connection and retry.",
        )
        .detail(String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn sparse_index_url(crate_name: &str) -> String {
    let lower = crate_name.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let path = match bytes.len() {
        1 => format!("1/{lower}"),
        2 => format!("2/{lower}"),
        3 => format!("3/{}/{lower}", &lower[..1]),
        _ => format!("{}/{}/{lower}", &lower[..2], &lower[2..4]),
    };
    format!("https://index.crates.io/{path}")
}

pub fn latest_stable_from_sparse_ndjson(ndjson: &str) -> Option<Version> {
    ndjson
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|v| v["yanked"].as_bool() != Some(true))
        .filter_map(|v| {
            let mut ver = Version::parse(v["vers"].as_str()?).ok()?;
            if !ver.pre.is_empty() {
                return None;
            }
            ver.build = BuildMetadata::EMPTY;
            Some(ver)
        })
        .max()
}

pub fn parse_rust_channel_version(channel_toml: &str) -> Option<Version> {
    let parsed: toml::Value = toml::from_str(channel_toml).ok()?;
    let raw = parsed.get("pkg")?.get("rust")?.get("version")?.as_str()?;
    let token = raw.split_whitespace().next()?;
    Version::parse(token).ok()
}

pub fn parse_rustc_version(stdout: &str) -> Option<Version> {
    let token = stdout.split_whitespace().nth(1)?.split('-').next()?;
    Version::parse(token).ok()
}

pub fn parse_action_major(tag: &str) -> Option<u64> {
    let trimmed = tag.trim().trim_start_matches(['v', 'V']);
    let first = trimmed.split('.').next()?;
    first.parse::<u64>().ok()
}

/// Parses a Cargo version requirement like `"1"`, `"0.29"`, or `"4.6.10"` into `(base_version, precision)`.
pub fn parse_req_base(req: &str) -> Option<(Version, u8)> {
    let bare = req.trim().trim_start_matches(['^', '=', '~']);
    let parts: Vec<&str> = bare.split('.').collect();
    match parts.as_slice() {
        [maj] => Some((Version::new(maj.parse().ok()?, 0, 0), 1)),
        [maj, min] => Some((Version::new(maj.parse().ok()?, min.parse().ok()?, 0), 2)),
        [maj, min, pat] => Some((
            Version::new(
                maj.parse().ok()?,
                min.parse().ok()?,
                pat.split(['-', '+']).next()?.parse().ok()?,
            ),
            3,
        )),
        _ => None,
    }
}

/// Returns `true` when updating from `current_req` to `latest` is a SemVer-incompatible (major/breaking) jump.
pub fn is_major_crate_bump(current_req: &str, latest: &Version) -> bool {
    match VersionReq::parse(current_req.trim()) {
        Ok(req) => !req.matches(latest),
        Err(_) => parse_req_base(current_req)
            .map(|(base, _)| {
                latest.major != base.major || (base.major == 0 && latest.minor != base.minor)
            })
            .unwrap_or(true),
    }
}

/// Formats the next Cargo.toml version requirement preserving the author's precision style.
pub fn format_next_req(current_req: &str, latest: &Version) -> Option<String> {
    let (base, precision) = parse_req_base(current_req)?;
    if latest <= &base {
        return None;
    }
    let major_jump = is_major_crate_bump(current_req, latest);
    let next = match precision {
        1 if !major_jump => return None, // `"1"` already accepts all `1.x.y` (Cargo.lock updates instead)
        1 => {
            if latest.minor == 0 && latest.patch == 0 {
                format!("{}", latest.major)
            } else if latest.patch == 0 {
                format!("{}.{}", latest.major, latest.minor)
            } else {
                latest.to_string()
            }
        }
        2 => {
            if !major_jump && latest.minor == base.minor {
                return None; // `"0.29"` already covers `0.29.x` patch bumps via Cargo.lock
            }
            format!("{}.{}", latest.major, latest.minor)
        }
        _ => latest.to_string(),
    };
    (next != current_req.trim()).then_some(next)
}

fn fetch_latest_rust() -> Result<Version> {
    if let Ok(body) = curl_get(
        "https://static.rust-lang.org/dist/channel-rust-stable.toml",
        false,
    ) && let Some(ver) = parse_rust_channel_version(&body)
    {
        return Ok(ver);
    }
    let body = curl_get(
        "https://api.github.com/repos/rust-lang/rust/releases/latest",
        true,
    )?;
    let val: Value = serde_json::from_str(&body).map_err(|e| {
        Diagnostic::new(
            "NetworkError",
            format!("Invalid GitHub API response: {e}"),
            "",
        )
    })?;
    let tag = val["tag_name"]
        .as_str()
        .unwrap_or("")
        .trim_start_matches('v');
    Version::parse(tag).map_err(|e| {
        Diagnostic::new(
            "NetworkError",
            format!("Cannot parse latest Rust version '{tag}': {e}"),
            "",
        )
    })
}

fn detect_local_rustc() -> Option<Version> {
    let mut cmd = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
    cmd.arg("--version");
    let out = plugin::capture(&mut cmd, Duration::from_secs(10)).ok()?;
    if !out.status.success() {
        return None;
    }
    parse_rustc_version(&String::from_utf8_lossy(&out.stdout))
}

fn has_rustup() -> bool {
    let mut cmd = Command::new("rustup");
    cmd.arg("--version");
    plugin::capture(&mut cmd, Duration::from_secs(10)).is_ok_and(|o| o.status.success())
}

fn read_locked_versions(root: &Path) -> BTreeMap<String, Vec<Version>> {
    let mut map: BTreeMap<String, Vec<Version>> = BTreeMap::new();
    let Ok(raw) = fs::read_to_string(root.join("Cargo.lock")) else {
        return map;
    };
    let Ok(parsed) = toml::from_str::<toml::Value>(&raw) else {
        return map;
    };
    if let Some(pkgs) = parsed.get("package").and_then(toml::Value::as_array) {
        for pkg in pkgs {
            if let (Some(name), Some(ver_str)) = (
                pkg.get("name").and_then(toml::Value::as_str),
                pkg.get("version").and_then(toml::Value::as_str),
            ) && let Ok(mut ver) = Version::parse(ver_str)
            {
                ver.build = BuildMetadata::EMPTY;
                map.entry(name.to_owned()).or_default().push(ver);
            }
        }
    }
    map
}

fn read_workspace_deps(cargo_toml: &str) -> Result<Vec<(String, String)>> {
    let parsed: toml::Value = toml::from_str(cargo_toml)
        .map_err(|e| Diagnostic::new("ConfigError", format!("Invalid Cargo.toml: {e}"), ""))?;
    let mut deps = Vec::new();
    if let Some(tbl) = parsed
        .get("workspace")
        .and_then(|w| w.get("dependencies"))
        .and_then(toml::Value::as_table)
    {
        for (name, spec) in tbl {
            let ver = match spec {
                toml::Value::String(s) => Some(s.clone()),
                toml::Value::Table(t) => t
                    .get("version")
                    .and_then(toml::Value::as_str)
                    .map(str::to_owned),
                _ => None,
            };
            if let Some(v) = ver {
                deps.push((name.clone(), v));
            }
        }
    }
    Ok(deps)
}

fn read_workspace_rust_version(cargo_toml: &str) -> Option<Version> {
    let parsed: toml::Value = toml::from_str(cargo_toml).ok()?;
    let raw = parsed
        .get("workspace")?
        .get("package")?
        .get("rust-version")?
        .as_str()?;
    Version::parse(raw.trim()).ok()
}

fn scan_workflows(root: &Path) -> (Vec<(String, String)>, BTreeMap<String, u64>) {
    let mut toolchain_refs = Vec::new();
    let mut actions: BTreeMap<String, u64> = BTreeMap::new();
    let wf_dir = root.join(".github/workflows");
    let Ok(entries) = fs::read_dir(&wf_dir) else {
        return (toolchain_refs, actions);
    };
    let mut files: Vec<_> = entries
        .filter_map(|e| e.ok().map(|d| d.path()))
        .filter(|p| matches!(p.extension().and_then(|e| e.to_str()), Some("yml" | "yaml")))
        .collect();
    files.sort();
    for file in files {
        let Ok(raw) = fs::read_to_string(&file) else {
            continue;
        };
        let fname = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        for line in raw.lines() {
            let trimmed = line.trim();
            let rest = trimmed
                .strip_prefix("- uses:")
                .or_else(|| trimmed.strip_prefix("uses:"))
                .map(str::trim);
            let Some(spec) = rest else {
                continue;
            };
            let spec = spec.split('#').next().unwrap_or("").trim();
            let Some((repo, ver_ref)) = spec.split_once('@') else {
                continue;
            };
            let repo = repo.trim();
            let ver_ref = ver_ref.trim();
            if repo.eq_ignore_ascii_case("dtolnay/rust-toolchain") {
                toolchain_refs.push((fname.clone(), ver_ref.to_owned()));
            } else if let Some(maj) = ver_ref
                .strip_prefix('v')
                .and_then(|n| n.parse::<u64>().ok())
            {
                actions
                    .entry(repo.to_owned())
                    .and_modify(|cur| {
                        if maj < *cur {
                            *cur = maj;
                        }
                    })
                    .or_insert(maj);
            }
        }
    }
    (toolchain_refs, actions)
}

/// Replaces `rust-version = "..."` in `[workspace.package]` preserving formatting and comments.
pub fn replace_cargo_rust_version(cargo_toml: &str, new_ver: &str) -> String {
    let mut in_pkg = false;
    let mut out = Vec::new();
    for line in cargo_toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && !trimmed.starts_with("[[") {
            in_pkg = trimmed == "[workspace.package]";
        }
        if in_pkg
            && let Some(rest) = trimmed.strip_prefix("rust-version")
            && rest.trim_start().starts_with('=')
            && let Some(eq) = line.find('=')
        {
            let prefix = &line[..=eq];
            out.push(format!("{prefix} \"{new_ver}\""));
            continue;
        }
        out.push(line.to_owned());
    }
    let mut res = out.join("\n");
    if cargo_toml.ends_with('\n') {
        res.push('\n');
    }
    res
}

/// Replaces the version string of `dep_name` inside `[workspace.dependencies]` preserving formatting and comments.
pub fn replace_cargo_dep_version(cargo_toml: &str, dep_name: &str, new_ver: &str) -> String {
    let mut in_deps = false;
    let mut out = Vec::new();
    for line in cargo_toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && !trimmed.starts_with("[[") {
            in_deps = trimmed == "[workspace.dependencies]";
        }
        if in_deps
            && let Some(after_name) = trimmed.strip_prefix(dep_name)
            && after_name.trim_start().starts_with('=')
            && let Some(updated) = replace_version_in_dep_line(line, new_ver)
        {
            out.push(updated);
            continue;
        }
        out.push(line.to_owned());
    }
    let mut res = out.join("\n");
    if cargo_toml.ends_with('\n') {
        res.push('\n');
    }
    res
}

fn replace_version_in_dep_line(line: &str, new_ver: &str) -> Option<String> {
    let eq = line.find('=')?;
    let rhs = &line[eq + 1..];
    let rhs_trim = rhs.trim_start();
    if rhs_trim.starts_with('"') {
        let q1 = eq + 1 + rhs.find('"')?;
        let q2 = q1 + 1 + line[q1 + 1..].find('"')?;
        return Some(format!("{}\"{new_ver}\"{}", &line[..q1], &line[q2 + 1..]));
    }
    if rhs_trim.starts_with('{') {
        let ver_idx = line[eq + 1..].find("version")? + eq + 1;
        let after_ver = &line[ver_idx + "version".len()..];
        let v_eq = after_ver.find('=')?;
        let after_veq = &after_ver[v_eq + 1..];
        let q1_rel = after_veq.find('"')?;
        let q1 = ver_idx + "version".len() + v_eq + 1 + q1_rel;
        let q2 = q1 + 1 + line[q1 + 1..].find('"')?;
        return Some(format!("{}\"{new_ver}\"{}", &line[..q1], &line[q2 + 1..]));
    }
    None
}

/// Replaces `uses: <repo>@<old>` with `uses: <repo>@<new>` across a workflow file.
pub fn replace_workflow_uses(yaml: &str, repo: &str, new_ref: &str) -> String {
    let mut out = Vec::new();
    let needle = format!("{repo}@");
    for line in yaml.lines() {
        if let Some(pos) = line.find(&needle) {
            let after = &line[pos + needle.len()..];
            let end_rel = after
                .find(|c: char| c.is_whitespace() || c == '#')
                .unwrap_or(after.len());
            let mut next = String::with_capacity(line.len() + 8);
            next.push_str(&line[..pos + needle.len()]);
            next.push_str(new_ref);
            next.push_str(&after[end_rel..]);
            out.push(next);
        } else {
            out.push(line.to_owned());
        }
    }
    let mut res = out.join("\n");
    if yaml.ends_with('\n') {
        res.push('\n');
    }
    res
}

pub fn run(root: &Path, yes: bool, dry_run: bool, compatible_only: bool) -> Result<String> {
    let ui = Ui::stderr();
    let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();

    let cargo_path = root.join("Cargo.toml");
    let cargo_src = fs::read_to_string(&cargo_path).map_err(|e| Diagnostic::io(&cargo_path, e))?;
    let workspace_rust = read_workspace_rust_version(&cargo_src);
    let deps = read_workspace_deps(&cargo_src)?;
    let locked = read_locked_versions(root);
    let (wf_toolchains, wf_actions) = scan_workflows(root);

    let progress = Progress::start(vec![
        "Check latest Rust toolchain".into(),
        "Check crates.io dependencies & GitHub Actions".into(),
    ]);

    let mut warnings: Vec<String> = Vec::new();
    ui::phase("Query channel-rust-stable.toml & local rustc".into());
    let local_rust = detect_local_rustc();
    let latest_rust = match fetch_latest_rust() {
        Ok(v) => Some(v),
        Err(err) => {
            warnings.push(format!(
                "Could not query latest Rust version: {}",
                err.reason
            ));
            None
        }
    };

    ui::step(1);
    ui::phase(format!(
        "{} crates, {} actions",
        deps.len(),
        wf_actions.len()
    ));

    // Fetch crate versions and GitHub Actions versions concurrently
    let (dep_results, action_results) = thread::scope(|s| {
        let dep_handles: Vec<_> = deps
            .iter()
            .map(|(name, req)| {
                let name = name.clone();
                let req = req.clone();
                s.spawn(move || {
                    let url = sparse_index_url(&name);
                    let res = curl_get(&url, false)
                        .ok()
                        .and_then(|body| latest_stable_from_sparse_ndjson(&body));
                    (name, req, res)
                })
            })
            .collect();

        let action_handles: Vec<_> = wf_actions
            .iter()
            .map(|(repo, cur_maj)| {
                let repo = repo.clone();
                let cur_maj = *cur_maj;
                s.spawn(move || {
                    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
                    let res = curl_get(&url, true)
                        .ok()
                        .and_then(|body| serde_json::from_str::<Value>(&body).ok())
                        .and_then(|v| v["tag_name"].as_str().and_then(parse_action_major));
                    (repo, cur_maj, res)
                })
            })
            .collect();

        let deps_out: Vec<_> = dep_handles
            .into_iter()
            .filter_map(|h| h.join().ok())
            .collect();
        let actions_out: Vec<_> = action_handles
            .into_iter()
            .filter_map(|h| h.join().ok())
            .collect();
        (deps_out, actions_out)
    });

    drop(progress);

    let rust_check = RustCheck {
        workspace_ver: workspace_rust,
        local_ver: local_rust,
        latest_stable: latest_rust,
        workflow_vers: wf_toolchains,
    };

    let mut updates: Vec<PlannedUpdate> = Vec::new();

    // 1. Evaluate Rust toolchain updates
    if let (Some(ws), Some(latest)) = (&rust_check.workspace_ver, &rust_check.latest_stable) {
        let wf_out_of_sync = rust_check
            .workflow_vers
            .iter()
            .any(|(_, v)| v != &latest.to_string());
        if latest > ws || wf_out_of_sync {
            updates.push(PlannedUpdate {
                kind: UpdateKind::Toolchain,
                name: "Rust toolchain".into(),
                current: ws.to_string(),
                target: latest.to_string(),
                major: latest.major > ws.major,
                manifest_target: Some(latest.to_string()),
            });
        }
    }

    // 2. Evaluate crate dependency updates
    for (name, req, latest_opt) in dep_results {
        let Some(latest) = latest_opt else {
            warnings.push(format!("Could not query crates.io for '{name}'."));
            continue;
        };
        let major = is_major_crate_bump(&req, &latest);
        let locked_cur = locked
            .get(&name)
            .and_then(|vs| {
                let parsed_req = VersionReq::parse(req.trim()).ok()?;
                vs.iter().filter(|v| parsed_req.matches(v)).max().cloned()
            })
            .or_else(|| locked.get(&name).and_then(|vs| vs.iter().max().cloned()));
        let manifest_target = format_next_req(&req, &latest);
        let lock_needs_bump = locked_cur.as_ref().is_some_and(|cur| &latest > cur);
        if major || manifest_target.is_some() || lock_needs_bump {
            let current_display = match &locked_cur {
                Some(cur) if cur.to_string() != req => format!("{req} (locked {cur})"),
                _ => req,
            };
            updates.push(PlannedUpdate {
                kind: UpdateKind::Dependency,
                name,
                current: current_display,
                target: latest.to_string(),
                major,
                manifest_target,
            });
        }
    }

    // 3. Evaluate GitHub Actions updates
    for (repo, cur_maj, latest_opt) in action_results {
        let Some(latest_maj) = latest_opt else {
            warnings.push(format!(
                "Could not query latest release for GitHub Action '{repo}'."
            ));
            continue;
        };
        if latest_maj > cur_maj {
            updates.push(PlannedUpdate {
                kind: UpdateKind::Action,
                name: repo,
                current: format!("v{cur_maj}"),
                target: format!("v{latest_maj}"),
                major: true,
                manifest_target: Some(format!("v{latest_maj}")),
            });
        }
    }

    // Check local machine Rust version and suggest updating if older
    let local_rust_outdated = match (&rust_check.local_ver, &rust_check.latest_stable) {
        (Some(local), Some(latest)) if local < latest => Some((local.clone(), latest.clone())),
        _ => None,
    };

    // Display report
    if !warnings.is_empty() {
        eprint!("{}", ui.rule("Lookup warnings"));
        for w in &warnings {
            eprint!("{}", ui.block("  ! ", w, Tone::Warn));
        }
    }

    if let Some((local, latest)) = &local_rust_outdated {
        eprint!("{}", ui.rule("Local Rust toolchain"));
        eprint!(
            "{}",
            ui.block(
                "  ! ",
                &format!(
                    "Installed rustc {local} is older than latest stable {latest}. Update with 'rustup update stable' (or https://rustup.rs)."
                ),
                Tone::Warn
            )
        );
    }

    if updates.is_empty() {
        if let Some((local, latest)) = &local_rust_outdated
            && !dry_run
            && interactive
            && has_rustup()
            && (yes
                || ui::confirm(&[format!(
                    "Update local Rust toolchain from {local} to {latest} via 'rustup update stable'?"
                )])?)
        {
            run_rustup_update()?;
        }
        return Ok(
            "YMB Rust version, dependencies, and GitHub Actions are already up to date.".into(),
        );
    }

    let major_updates: Vec<&PlannedUpdate> = updates.iter().filter(|u| u.major).collect();
    let compat_updates: Vec<&PlannedUpdate> = updates.iter().filter(|u| !u.major).collect();

    eprint!("{}", ui.rule("Available updates"));
    for u in &updates {
        let kind_tag = match u.kind {
            UpdateKind::Toolchain => "rust  ",
            UpdateKind::Dependency => "crate ",
            UpdateKind::Action => "action",
        };
        let badge = if u.major {
            ui.paint("[MAJOR]", Tone::Warn)
        } else {
            ui.paint("[minor/patch]", Tone::Good)
        };
        eprintln!(
            "  {}  {:<26}  {} -> {}  {}",
            ui.paint(kind_tag, Tone::Muted),
            ui.paint(&u.name, Tone::Strong),
            ui.paint(&u.current, Tone::Muted),
            ui.paint(&u.target, Tone::Accent),
            badge,
        );
    }

    if dry_run {
        return Ok(format!(
            "Dry-run: {} compatible, {} major update(s) found — no files modified.",
            compat_updates.len(),
            major_updates.len()
        ));
    }

    // Decide whether to apply major updates (ONE consolidated confirmation listing every major change)
    let apply_major = if major_updates.is_empty() {
        false
    } else if compatible_only {
        eprint!(
            "{}",
            ui.label(
                "Skipped",
                &format!(
                    "Skipping {} major update(s) (--compatible-only).",
                    major_updates.len()
                )
            )
        );
        false
    } else if yes {
        true
    } else if !interactive {
        return Err(Diagnostic::new(
            "CommandError",
            format!(
                "{} major update(s) require confirmation in non-interactive mode.",
                major_updates.len()
            ),
            "Re-run with --yes to apply major updates, or --compatible-only to apply only minor/patch updates.",
        ));
    } else {
        let mut confirm_items = vec![format!(
            "Apply {} major update(s) (may include breaking changes):",
            major_updates.len()
        )];
        for u in &major_updates {
            let tag = match u.kind {
                UpdateKind::Toolchain => "rust",
                UpdateKind::Dependency => "crate",
                UpdateKind::Action => "action",
            };
            confirm_items.push(format!("[{tag}] {}: {} -> {}", u.name, u.current, u.target));
        }
        if !compat_updates.is_empty() {
            confirm_items.push(format!(
                "Declining will still apply {} compatible minor/patch update(s).",
                compat_updates.len()
            ));
        }
        ui::confirm(&confirm_items)?
    };

    let selected: Vec<&PlannedUpdate> =
        updates.iter().filter(|u| !u.major || apply_major).collect();
    if selected.is_empty() {
        return Err(Diagnostic::new(
            "CommandError",
            "update cancelled — no changes made.",
            "Run update again when ready.",
        )
        .code("I2"));
    }

    // If updating Rust toolchain and local rustc is older, offer/run rustup update first so cargo check passes!
    let updating_rust_to = selected
        .iter()
        .find(|u| u.kind == UpdateKind::Toolchain)
        .map(|u| u.target.clone());
    if let Some((local, latest)) = &local_rust_outdated
        && has_rustup()
    {
        let should_update_local = if yes {
            updating_rust_to.is_some()
        } else if interactive {
            ui::confirm(&[format!(
                "Update local Rust toolchain from {local} to {latest} via 'rustup update stable'?"
            )])?
        } else {
            false
        };
        if should_update_local {
            run_rustup_update()?;
        } else if updating_rust_to.is_some() {
            eprint!(
                "{}",
                ui.block(
                    "  ! ",
                    "Local rustc is still older than the new workspace rust-version; run 'rustup update stable' to compile.",
                    Tone::Warn
                )
            );
        }
    }

    // Apply Cargo.toml updates
    let mut next_cargo = cargo_src;
    let mut cargo_changed = false;
    let mut dep_updates_present = false;
    for u in &selected {
        match u.kind {
            UpdateKind::Toolchain => {
                if let Some(target) = &u.manifest_target {
                    let updated = replace_cargo_rust_version(&next_cargo, target);
                    if updated != next_cargo {
                        next_cargo = updated;
                        cargo_changed = true;
                    }
                }
            }
            UpdateKind::Dependency => {
                dep_updates_present = true;
                if let Some(target) = &u.manifest_target {
                    let updated = replace_cargo_dep_version(&next_cargo, &u.name, target);
                    if updated != next_cargo {
                        next_cargo = updated;
                        cargo_changed = true;
                    }
                }
            }
            UpdateKind::Action => {}
        }
    }
    if cargo_changed {
        paths::write_atomic(&cargo_path, &next_cargo)?;
    }

    // Apply workflow updates (Rust toolchain + approved GitHub Actions)
    let wf_dir = root.join(".github/workflows");
    if let Ok(entries) = fs::read_dir(&wf_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("yml" | "yaml")
            ) {
                continue;
            }
            let Ok(orig) = fs::read_to_string(&path) else {
                continue;
            };
            let mut next = orig.clone();
            if let Some(ref ver) = updating_rust_to {
                next = replace_workflow_uses(&next, "dtolnay/rust-toolchain", ver);
            }
            for u in selected.iter().filter(|u| u.kind == UpdateKind::Action) {
                if let Some(target) = &u.manifest_target {
                    next = replace_workflow_uses(&next, &u.name, target);
                }
            }
            if next != orig {
                paths::write_atomic(&path, &next)?;
            }
        }
    }

    // Refresh Cargo.lock and verify workspace compiles with unified progress
    if dep_updates_present || cargo_changed {
        let apply_progress = Progress::start(vec![
            "Update Cargo.lock".into(),
            "Verify workspace compilation".into(),
        ]);
        ui::phase("cargo update".into());
        let mut upd = Command::new(cargo_program());
        upd.current_dir(root).arg("update");
        let out = plugin::capture(&mut upd, Duration::from_secs(300))?;
        if !out.status.success() {
            ui::failed_step(0);
            drop(apply_progress);
            return Err(Diagnostic::new(
                "DevelopmentError",
                "cargo update failed after updating versions.",
                "Inspect the error below or revert Cargo.toml with 'git checkout Cargo.toml Cargo.lock'.",
            )
            .detail(String::from_utf8_lossy(&out.stderr).trim()));
        }

        ui::step(1);
        ui::phase("cargo check --workspace --all-targets".into());
        let mut chk = Command::new(cargo_program());
        chk.current_dir(root)
            .args(["check", "--workspace", "--all-targets"]);
        let out = plugin::capture(&mut chk, Duration::from_secs(300))?;
        if !out.status.success() {
            ui::failed_step(1);
            drop(apply_progress);
            return Err(Diagnostic::new(
                "DevelopmentError",
                "Workspace failed to compile after applying updates.",
                "Adjust code for any breaking major changes below, or revert with 'git checkout Cargo.toml Cargo.lock'.",
            )
            .detail(String::from_utf8_lossy(&out.stderr).trim()));
        }
        drop(apply_progress);
    }

    Ok(format!(
        "Applied {} ({} major, {} compatible).",
        ui::count(selected.len(), "update", "updates"),
        selected.iter().filter(|u| u.major).count(),
        selected.iter().filter(|u| !u.major).count(),
    ))
}

fn run_rustup_update() -> Result<()> {
    let st = Command::new("rustup")
        .args(["update", "stable"])
        .status()
        .map_err(|e| {
            Diagnostic::new("DevelopmentError", format!("Failed to run rustup: {e}"), "")
        })?;
    if !st.success() {
        return Err(Diagnostic::new(
            "DevelopmentError",
            "rustup update stable failed.",
            "Run 'rustup update stable' manually and retry.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sparse_index_rust_channel_and_action_tags() {
        assert_eq!(sparse_index_url("a"), "https://index.crates.io/1/a");
        assert_eq!(sparse_index_url("ab"), "https://index.crates.io/2/ab");
        assert_eq!(sparse_index_url("zip"), "https://index.crates.io/3/z/zip");
        assert_eq!(
            sparse_index_url("Serde_JSON"),
            "https://index.crates.io/se/rd/serde_json"
        );

        let ndjson = concat!(
            r#"{"vers":"1.0.0","yanked":false}"#,
            "\n",
            r#"{"vers":"1.2.0","yanked":true}"#,
            "\n",
            r#"{"vers":"1.3.0-rc.1","yanked":false}"#,
            "\n",
            r#"{"vers":"1.1.5+spec-1.1.0","yanked":false}"#,
            "\n",
        );
        assert_eq!(
            latest_stable_from_sparse_ndjson(ndjson),
            Some(Version::new(1, 1, 5))
        );

        let chan = "[pkg.rust]\nversion = \"1.101.0 (abcdef 2026-05-01)\"\n";
        assert_eq!(
            parse_rust_channel_version(chan),
            Some(Version::new(1, 101, 0))
        );
        assert_eq!(
            parse_rustc_version("rustc 1.100.1 (deadbeef 2026-03-01)"),
            Some(Version::new(1, 100, 1))
        );
        assert_eq!(parse_action_major("v7.1.2"), Some(7));
    }

    #[test]
    fn classifies_major_vs_compatible_and_patches_manifests() {
        assert!(!is_major_crate_bump("1", &Version::new(1, 5, 0)));
        assert!(is_major_crate_bump("1", &Version::new(2, 0, 0)));
        assert!(!is_major_crate_bump("0.29", &Version::new(0, 29, 3)));
        assert!(is_major_crate_bump("0.29", &Version::new(0, 30, 0)));
        assert!(!is_major_crate_bump("4.6.10", &Version::new(4, 7, 0)));
        assert!(is_major_crate_bump("4.6.10", &Version::new(5, 0, 0)));

        assert_eq!(format_next_req("1", &Version::new(1, 0, 228)), None);
        assert_eq!(
            format_next_req("1", &Version::new(2, 0, 0)),
            Some("2".into())
        );
        assert_eq!(format_next_req("0.29", &Version::new(0, 29, 4)), None);
        assert_eq!(
            format_next_req("0.29", &Version::new(0, 30, 1)),
            Some("0.30".into())
        );
        assert_eq!(
            format_next_req("4.6.10", &Version::new(4, 6, 11)),
            Some("4.6.11".into())
        );

        let cargo = "[workspace.package]\nrust-version = \"1.100.1\"\n\n[workspace.dependencies]\nserde = { version = \"1\", features = [\"derive\"] }\nsha2 = \"0.11.3\"\n";
        let c1 = replace_cargo_rust_version(cargo, "1.101.0");
        assert!(c1.contains("rust-version = \"1.101.0\""));
        let c2 = replace_cargo_dep_version(&c1, "serde", "2");
        assert!(c2.contains("serde = { version = \"2\", features = [\"derive\"] }"));
        let c3 = replace_cargo_dep_version(&c2, "sha2", "0.12.0");
        assert!(c3.contains("sha2 = \"0.12.0\""));

        let wf =
            "      - uses: actions/checkout@v7\n      - uses: dtolnay/rust-toolchain@1.100.1\n";
        let wf2 = replace_workflow_uses(wf, "actions/checkout", "v8");
        let wf3 = replace_workflow_uses(&wf2, "dtolnay/rust-toolchain", "1.101.0");
        assert!(wf3.contains("actions/checkout@v8"));
        assert!(wf3.contains("dtolnay/rust-toolchain@1.101.0"));
    }
}
