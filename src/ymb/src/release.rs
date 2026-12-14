use crate::{
    compiler::{self, SdkTarget, Toolchain},
    config::{self, Context, ModProject},
    deploy::{self, Installer},
    layout,
    plan::Selection,
    plugin,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use ymb_sdk::{Diagnostic, Result, metadata, paths, t, unique_id};

pub(crate) const MAX_EXTRACT_BYTES: u64 = 1 << 30; // 1 GiB
const MAX_EXTRACT_ENTRIES: usize = 100_000;

// --- ZIP Archive & Package Manifest ---

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageManifest {
    pub version: u32,
    pub ymb_version: String,
    pub files: BTreeMap<String, String>,
}

pub fn zip_directory(source: &Path, archive: &Path) -> Result<()> {
    if paths::overlaps(source, archive)? {
        return Err(Diagnostic::new(
            "ReleaseError",
            t!(cli_archive_overlap),
            t!(common_path_hint),
        )
        .at(archive));
    }
    if let Some(p) = archive.parent() {
        fs::create_dir_all(p).map_err(|e| Diagnostic::io(p, e))?;
    }
    let tmp = paths::temporary_sibling(archive);
    let res = (|| -> Result<()> {
        let file = fs::File::create(&tmp).map_err(|e| Diagnostic::io(&tmp, e))?;
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some(6))
            .last_modified_time(zip::DateTime::from_date_and_time(2025, 1, 1, 0, 0, 0).unwrap());
        let mut all = paths::walk(source, true)?;
        all.sort();
        for abs in all {
            let rel = abs
                .strip_prefix(source)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            zip.start_file(&rel, opts)
                .map_err(|e| Diagnostic::new("ReleaseError", e.to_string(), t!(common_io_hint)))?;
            let mut src = fs::File::open(&abs).map_err(|e| Diagnostic::io(&abs, e))?;
            std::io::copy(&mut src, &mut zip).map_err(|e| Diagnostic::io(&tmp, e))?;
        }
        zip.finish()
            .map_err(|e| Diagnostic::new("ReleaseError", e.to_string(), t!(common_io_hint)))?;
        paths::rename(&tmp, archive).map_err(|e| Diagnostic::io(archive, e))
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

pub fn extract_zip(archive: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest).map_err(|e| Diagnostic::io(dest, e))?;
    let file = fs::File::open(archive).map_err(|e| Diagnostic::io(archive, e))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| {
        Diagnostic::new(
            "ReleaseError",
            format!("Invalid ZIP archive: {e}"),
            t!(common_io_hint),
        )
        .at(archive)
    })?;
    if zip.len() > MAX_EXTRACT_ENTRIES {
        return Err(Diagnostic::new(
            "ReleaseError",
            format!("Archive contains more than {MAX_EXTRACT_ENTRIES} entries."),
            "Verify archive contents.",
        )
        .at(archive));
    }
    let mut seen = HashSet::new();
    let mut total = 0u64;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| {
            Diagnostic::new("ReleaseError", e.to_string(), t!(common_io_hint)).at(archive)
        })?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().map_err(|e| {
            Diagnostic::new("ReleaseError", e.to_string(), t!(common_io_hint)).at(archive)
        })?;
        if !entry.is_file() {
            return Err(Diagnostic::new(
                "ReleaseError",
                format!("Archive contains unsupported non-file entry '{name}'."),
                "Rebuild the archive without symlinks or special files.",
            )
            .at(archive));
        }
        let rel = paths::relative(&name)?;
        if !seen.insert(paths::key(&rel)) {
            return Err(Diagnostic::new(
                "ReleaseError",
                format!("Archive contains duplicate case-insensitive path '{rel}'."),
                "Rebuild the archive without colliding filenames.",
            )
            .at(archive));
        }
        let remaining = MAX_EXTRACT_BYTES.saturating_sub(total);
        let target = paths::resolve(dest, &rel)?;
        if let Some(p) = target.parent() {
            fs::create_dir_all(p).map_err(|e| Diagnostic::io(p, e))?;
        }
        let mut out = fs::File::create(&target).map_err(|e| Diagnostic::io(&target, e))?;
        let mut limited = entry.by_ref().take(remaining.saturating_add(1));
        let written =
            std::io::copy(&mut limited, &mut out).map_err(|e| Diagnostic::io(&target, e))?;
        total = total.saturating_add(written);
        if total > MAX_EXTRACT_BYTES {
            drop(out);
            let _ = fs::remove_file(&target);
            return Err(Diagnostic::new(
                "ReleaseError",
                "Extracted archive exceeds the 1 GiB safety limit.",
                "Verify archive contents.",
            )
            .at(archive));
        }
    }
    Ok(())
}

pub fn checksum_path(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_os_string();
    name.push(".sha256");
    PathBuf::from(name)
}

pub fn write_checksum(file: &Path) -> Result<PathBuf> {
    let digest = paths::hash_file(file)?;
    let name = file.file_name().unwrap().to_string_lossy();
    let sha_path = checksum_path(file);
    paths::write_atomic(&sha_path, format!("{digest}  {name}\n"))?;
    Ok(sha_path)
}

fn package_files(root: &Path, filename: &str) -> Result<BTreeMap<String, String>> {
    let mut files = BTreeMap::new();
    for p in paths::walk(root, true)? {
        let rel = p
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if rel == filename {
            continue;
        }
        files.insert(rel, paths::hash_file(&p)?);
    }
    Ok(files)
}

pub fn write_manifest(root: &Path, filename: &str) -> Result<PackageManifest> {
    let manifest = PackageManifest {
        version: 1,
        ymb_version: metadata::VERSION.into(),
        files: package_files(root, filename)?,
    };
    paths::write_atomic(
        &root.join(filename),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )?;
    Ok(manifest)
}

pub fn verify_manifest(root: &Path, filename: &str) -> Result<PackageManifest> {
    let path = paths::resolve(root, filename)?;
    let bytes = paths::read_limited(&path, 16 << 20)?;
    let manifest: PackageManifest = serde_json::from_slice(&bytes).map_err(|e| {
        Diagnostic::new(
            "ReleaseError",
            format!("Invalid {filename}: {e}"),
            t!(common_io_hint),
        )
        .at(&path)
    })?;
    if manifest.version != 1 || manifest.files.is_empty() {
        return Err(Diagnostic::new(
            "ReleaseError",
            t!(cli_package_invalid),
            t!(cli_deploy_hash_hint),
        )
        .at(path));
    }
    let actual = package_files(root, filename)?;
    if let Some(rel) = manifest
        .files
        .keys()
        .chain(actual.keys())
        .find(|rel| manifest.files.get(*rel) != actual.get(*rel))
    {
        return Err(Diagnostic::new(
            "ReleaseError",
            t!(cli_package_mismatch, path = rel),
            t!(cli_deploy_hash_hint),
        )
        .at(path));
    }
    Ok(manifest)
}

// --- PE32+ Static-CRT Import Verification ---

pub fn verify_static_imports(exe: &Path, is_gnullvm: bool) -> Result<Vec<String>> {
    let bytes = fs::read(exe).map_err(|e| Diagnostic::io(exe, e))?;
    let imports = parse_pe_imports(&bytes).ok_or_else(|| {
        Diagnostic::new(
            "ReleaseError",
            t!(cli_invalid_executable),
            t!(common_io_hint),
        )
        .at(exe)
    })?;
    for dll in &imports {
        let lower = dll.to_ascii_lowercase();
        let bad_common = [
            "vcruntime",
            "msvcp",
            "msvcr",
            "libgcc",
            "libstdc++",
            "libwinpthread",
        ]
        .iter()
        .any(|b| lower.contains(b));
        let bad_crt = !is_gnullvm
            && ["ucrtbase", "api-ms-win-crt-"]
                .iter()
                .any(|b| lower.contains(b));
        if bad_common || bad_crt {
            return Err(Diagnostic::new(
                "ReleaseError",
                format!(
                    "Executable '{}' dynamically imports forbidden runtime DLL '{dll}'.",
                    paths::display(exe)
                ),
                "Build with static CRT (+crt-static on MSVC or gnullvm).",
            )
            .at(exe));
        }
    }
    Ok(imports)
}

fn parse_pe_imports(b: &[u8]) -> Option<Vec<String>> {
    let u16le =
        |o: usize| -> Option<u16> { Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?)) };
    let u32le =
        |o: usize| -> Option<u32> { Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?)) };
    if b.get(0..2) != Some(b"MZ") {
        return None;
    }
    let pe = u32le(0x3C)? as usize;
    if b.get(pe..pe + 4) != Some(b"PE\0\0") {
        return None;
    }
    let sections_count = u16le(pe + 6)? as usize;
    let opt_size = u16le(pe + 20)? as usize;
    let opt = pe + 24;
    let magic = u16le(opt)?;
    let import_dir_off = match magic {
        0x20B if opt_size >= 128 => opt + 120,
        0x10B if opt_size >= 112 => opt + 104,
        _ => return None,
    };
    let import_rva = u32le(import_dir_off)?;
    if import_rva == 0 {
        return Some(Vec::new());
    }
    let sec_start = opt + opt_size;
    let mut sections = Vec::with_capacity(sections_count);
    for i in 0..sections_count {
        let s = sec_start + i * 40;
        let vsize = u32le(s + 8)?;
        let vaddr = u32le(s + 12)?;
        let rsize = u32le(s + 16)?;
        let rptr = u32le(s + 20)?;
        sections.push((vaddr, vsize.max(rsize), rptr));
    }
    let rva_to_off = |rva: u32| -> Option<usize> {
        for &(va, sz, rp) in &sections {
            if rva >= va && rva < va.saturating_add(sz) {
                return Some(rp.checked_add(rva - va)? as usize);
            }
        }
        None
    };
    let mut off = rva_to_off(import_rva)?;
    let mut dlls = Vec::new();
    loop {
        b.get(off..off + 20)?;
        let name_rva = u32le(off + 12)?;
        if name_rva == 0 {
            return Some(dlls);
        }
        let name = b.get(rva_to_off(name_rva)?..)?;
        let end = name.iter().position(|&c| c == 0)?;
        dlls.push(std::str::from_utf8(&name[..end]).ok()?.to_owned());
        off += 20;
    }
}

// --- Third-Party Notices Generator ---

pub fn generate_notices(
    stage: &Path,
    manifest_path: &Path,
    packages: &HashSet<String>,
    tc: &Toolchain,
) -> Result<()> {
    generate_notices_many(
        stage,
        &[(manifest_path.to_path_buf(), packages.clone())],
        tc,
    )
}

fn generate_notices_many(
    stage: &Path,
    manifests: &[(PathBuf, HashSet<String>)],
    tc: &Toolchain,
) -> Result<()> {
    let mut md = String::from(
        "# Third-Party Notices\n\nThis release bundles the following open-source components.\n\n",
    );
    let std_lic = tc.sysroot.join("share/doc/rust/COPYRIGHT-library.html");
    if std_lic.is_file() {
        paths::copy_atomic(&std_lic, &stage.join("licenses/rust-standard-library.html"))?;
        md.push_str(&format!(
            "## Rust Standard Library\n\n- Compiler: `rustc {}`\n- License: `licenses/rust-standard-library.html`\n\n",
            tc.version
        ));
    }

    let mut by_key: BTreeMap<(String, String), Value> = BTreeMap::new();
    for (manifest_path, packages) in manifests {
        let mut cmd = tc.command(&tc.cargo);
        cmd.args([
            "metadata",
            "--locked",
            "--format-version=1",
            "--manifest-path",
        ])
        .arg(compiler::plain_path(manifest_path));
        let out = plugin::capture(&mut cmd, Duration::from_secs(60))?;
        if !out.status.success() {
            return Err(Diagnostic::new(
                "ReleaseError",
                "cargo metadata failed while collecting third-party notices.",
                t!(common_io_hint),
            )
            .detail(String::from_utf8_lossy(&out.stderr)));
        }
        let meta: Value = serde_json::from_slice(&out.stdout)
            .map_err(|e| Diagnostic::new("ReleaseError", e.to_string(), t!(common_io_hint)))?;
        for pkg in meta["packages"].as_array().into_iter().flatten() {
            if pkg["source"].is_null() {
                continue;
            }
            let pid = pkg["id"].as_str().unwrap_or("");
            if !packages.is_empty() && !packages.contains(pid) {
                continue;
            }
            let name = pkg["name"].as_str().unwrap_or("unknown").to_owned();
            let ver = pkg["version"].as_str().unwrap_or("").to_owned();
            by_key.entry((name, ver)).or_insert_with(|| pkg.clone());
        }
    }

    for ((name, ver), pkg) in by_key {
        let lic = pkg["license"].as_str().unwrap_or("See bundled license");
        let repo = pkg["repository"].as_str().unwrap_or("https://crates.io");
        md.push_str(&format!(
            "## {name} {ver}\n\n- License: {lic}\n- Source: {repo}\n\n"
        ));

        let Some(dir) = pkg["manifest_path"]
            .as_str()
            .and_then(|p| Path::new(p).parent())
        else {
            continue;
        };
        let mut files = Vec::new();
        let mut seen = HashSet::new();
        if let Some(lf) = pkg["license_file"].as_str() {
            let p = dir.join(lf);
            if p.is_file() && seen.insert(paths::key(p.to_string_lossy())) {
                files.push(p);
            }
        }
        if let Ok(rd) = fs::read_dir(dir) {
            for item in rd.flatten() {
                let p = item.path();
                let up = item.file_name().to_string_lossy().to_ascii_uppercase();
                if p.is_file()
                    && (up.starts_with("LICENSE")
                        || up.starts_with("COPYING")
                        || up.starts_with("NOTICE")
                        || up == "COPYRIGHT")
                    && seen.insert(paths::key(p.to_string_lossy()))
                {
                    files.push(p);
                }
            }
        }
        files.sort();
        if files.is_empty() {
            // General fallback: check top-of-file /* ... */ license header in src/lib.rs (e.g. qrcodegen)
            let lib_rs = dir.join("src/lib.rs");
            if let Ok(src) = fs::read_to_string(&lib_rs)
                && let Some((hdr, _)) = src.split_once("*/")
                && (hdr.contains("Permission is hereby granted")
                    || hdr.contains("Apache License")
                    || hdr.contains("MIT License"))
            {
                md.push_str("```text\n");
                md.push_str(hdr.trim());
                md.push_str("\n*/\n```\n\n");
            }
        } else {
            for f in files {
                if let Ok(txt) = fs::read_to_string(&f) {
                    md.push_str("```text\n");
                    md.push_str(txt.trim());
                    md.push_str("\n```\n\n");
                }
            }
        }
    }
    paths::write_atomic(&stage.join("THIRD_PARTY_NOTICES.md"), md)
}

// --- Portable YMB Builder Staging (used by xtask release) ---

pub fn build_builder(root: &Path, tc: &Toolchain) -> Result<(PathBuf, HashSet<String>)> {
    let mut cmd = tc.command(&tc.cargo);
    cmd.current_dir(compiler::plain_path(root)).args([
        "build",
        "--release",
        "--locked",
        "--package",
        "ymb",
    ]);
    compiler::run_cargo_build(
        tc,
        &mut cmd,
        compiler::CargoBuildContext {
            expected_bin: Some("YMB"),
            category: "ReleaseError",
            fail_reason: "Failed to build YMB release binary.".into(),
            fail_hint: t!(common_io_hint),
            missing_reason: "Cargo returned no YMB executable.",
            error_path: None,
            error_code: None,
        },
    )
}

pub fn stage_builder(
    root: &Path,
    stage: &Path,
    exe: &Path,
    packages: &HashSet<String>,
    tc: &Toolchain,
) -> Result<()> {
    paths::copy_atomic(exe, &stage.join(layout::EXECUTABLE))?;
    for file in ["README.md", "LICENSE", "NOTICE", layout::CONFIG] {
        let p = root.join(file);
        if p.is_file() {
            paths::copy_atomic(&p, &stage.join(file))?;
        }
    }
    if root.join("docs").is_dir() {
        paths::copy_tree_volatile(&root.join("docs"), &stage.join("docs"))?;
    }
    if root.join("resources/examples").is_dir() {
        paths::copy_tree_volatile(
            &root.join("resources/examples"),
            &stage.join("resources/examples"),
        )?;
    }

    // Embedded lightweight release AGENTS.md & mods/README.md (no resources/release/ folder needed!)
    paths::write_atomic(
        &stage.join("mods/README.md"),
        "# Mods\n\nPlace YMB mod projects here (each containing `config/ymb.mod.yaml`), then run `YMB.exe`.\n",
    )?;
    paths::write_atomic(
        &stage.join("AGENTS.md"),
        "# YMB Portable Release\n\n- Run `YMB.exe build --json` to preview changes safely into `.ymb/build/output/`.\n- Run `YMB.exe sync --yes` to apply mods to WARNO (`GameData/` / `CommonData/`) with automatic backup & rollback.\n- Run `YMB.exe recover --yes` to restore tracked files back to vanilla.\n- See `docs/README.md` for full documentation.\n",
    )?;

    // Single-crate portable SDK under sdk/
    let sdk = stage.join("sdk");
    paths::copy_tree_volatile(&root.join("src/sdk/src"), &sdk.join("src"))?;
    paths::copy_atomic(&root.join("src/sdk/build.rs"), &sdk.join("build.rs"))?;
    paths::copy_tree_volatile(&root.join("locales"), &sdk.join("locales"))?;
    for f in ["LICENSE", "NOTICE"] {
        if root.join(f).is_file() {
            paths::copy_atomic(&root.join(f), &sdk.join(f))?;
        }
    }
    paths::write_atomic(
        &sdk.join("Cargo.toml"),
        compiler::portable_sdk_manifest(root)?,
    )?;
    // Copy portable .cargo/config.toml
    let cargo_cfg_src = root.join(".cargo/config.toml");
    if cargo_cfg_src.is_file() {
        let mut doc = compiler::load_toml(&cargo_cfg_src)?;
        if let Some(t) = doc.as_table_mut() {
            t.remove("alias");
            let build = t
                .entry("build")
                .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
            if let Some(bm) = build.as_table_mut() {
                bm.insert(
                    "target-dir".into(),
                    toml::Value::String("../.ymb/target".into()),
                );
            }
        }
        paths::write_atomic(
            &sdk.join(".cargo/config.toml"),
            toml::to_string_pretty(&doc).unwrap(),
        )?;
    }
    // Start from the tested lockfile. Cargo drops unrelated workspace crates.
    paths::copy_atomic(&root.join("Cargo.lock"), &sdk.join("Cargo.lock"))?;
    let lock = plugin::capture(
        tc.command(&tc.cargo)
            .args(["metadata", "--format-version=1", "--manifest-path"])
            .arg(compiler::plain_path(&sdk.join("Cargo.toml"))),
        Duration::from_secs(60),
    )?;
    if !lock.status.success() {
        return Err(
            Diagnostic::new("ReleaseError", t!(cli_sdk_lock_failed), t!(common_io_hint))
                .detail(String::from_utf8_lossy(&lock.stderr)),
        );
    }

    generate_notices(stage, &root.join("Cargo.toml"), packages, tc)?;
    if tc.host.contains("windows") {
        verify_static_imports(
            &stage.join(layout::EXECUTABLE),
            tc.host.ends_with("windows-gnullvm"),
        )?;
    }
    write_manifest(stage, "release-manifest.json")?;
    Ok(())
}

pub fn with_dist<T>(root: &Path, f: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    let lock_path = root.join(".ymb/dist.lock");
    let _lock = paths::FileLock::try_acquire(&lock_path, "dist")?;
    let staged = root.join(format!(".ymb/dist-stage-{}", unique_id()));
    fs::create_dir_all(&staged).map_err(|e| Diagnostic::io(&staged, e))?;
    let res = f(&staged);
    match res {
        Ok(val) => {
            let backup = root.join(".ymb/dist.previous");
            paths::atomic_swap_dir(&root.join("dist"), &staged, &backup)?;
            Ok(val)
        }
        Err(err) => {
            let _ = paths::remove_tree(&root.join(".ymb"), &staged);
            Err(err)
        }
    }
}

// --- Mod Release Packaging (with native --fetch-deps) ---

pub(crate) fn stage_config(proj: &ModProject, stage: &Path) -> Result<()> {
    // Filter before copying. Cargo targets can dwarf the actual mod, especially
    // when generators live inside nested patches.
    let mut skip = HashSet::from(["dist".to_owned(), "target".into(), ".git".into()]);
    for (owner, g) in proj.generators() {
        let Some(pref) = &g.project else { continue };
        let mut dir = paths::resolve(owner, pref)?;
        if !dir.is_dir() && (dir.is_file() || dir.extension().is_some_and(|e| e == "toml")) {
            dir.pop();
        }
        let rel = dir
            .strip_prefix(&proj.config_root)
            .map_err(|_| config::config_error(&dir, t!(paths_escapes_root)))?;
        skip.insert(rel.join("target").to_string_lossy().into_owned());
    }
    let persistent = crate::storage::persistent(&proj.config_root)?;
    if persistent.is_dir() {
        for entry in fs::read_dir(&persistent).map_err(|e| Diagnostic::io(&persistent, e))? {
            let entry = entry.map_err(|e| Diagnostic::io(&persistent, e))?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if crate::storage::disposable(&name) {
                skip.insert(format!(".ymb/{name}"));
            }
        }
    }
    let skip: Vec<_> = skip.iter().map(String::as_str).collect();
    paths::copy_tree_filtered_volatile(&proj.config_root, stage, &skip)
}

pub fn release_mods(
    context: Context,
    selection: Selection,
    prerelease: bool,
    fetch_deps: bool,
    auto_install_rust: bool,
) -> Result<Value> {
    let _progress = crate::ui::Progress::start(vec!["Prepare release plan".into()]);
    let _lock = crate::state::OperationLock::acquire(&context, "release")?;
    if fetch_deps && !selection.dry_run {
        crate::ui::phase("Fetching mod dependencies".into());
        let initial = config::discover(&context)?;
        for proj in &initial {
            if crate::plan::matches(&selection.mod_filters, &proj.config.id, &proj.config.name) {
                deploy::fetch_mod_dependencies(&context, proj, prerelease)?;
            }
        }
    }
    let plan = crate::commands::prepare(context, selection)?;
    plan.require_matches()?;
    if plan.mods.is_empty() {
        return Err(Diagnostic::new(
            "CommandError",
            t!(cli_no_mods_selected),
            t!(cli_no_mods_hint),
        ));
    }

    if plan.selection.dry_run {
        let mut planned = Vec::new();
        for &idx in &plan.mods {
            let proj = &plan.projects[idx];
            let name = proj
                .root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| proj.config.id.clone());
            let dist_dir = proj.config_root.join("dist");
            let zip_path = dist_dir.join(format!("{name}-config.zip"));
            let deploy_path = proj.config.release.url.as_ref().map(|_| {
                paths::display(
                    dist_dir.join(format!("Deploy-{name}{}", std::env::consts::EXE_SUFFIX)),
                )
            });
            planned.push(json!({
                "modId": proj.config.id,
                "name": name,
                "version": proj.config.release.version,
                "archive": paths::display(&zip_path),
                "deploy": deploy_path,
                "deploySkippedReason": proj.config.release.url.is_none().then_some("No release.url configured in ymb.mod.yaml.")
            }));
        }
        return Ok(json!({
            "summary": format!("Dry-run: would package {} mod release(s).", planned.len()),
            "dryRun": true,
            "releases": planned
        }));
    }

    crate::ui::extend_steps(
        plan.mods
            .iter()
            .map(|&idx| format!("Package {}", plan.projects[idx].config.name))
            .collect(),
    );

    let builder_exe =
        std::env::current_exe().map_err(|e| Diagnostic::io(Path::new("YMB.exe"), e))?;
    let mut releases = Vec::new();
    for (step_offset, &idx) in plan.mods.iter().enumerate() {
        crate::ui::step(1 + step_offset);
        let proj = &plan.projects[idx];
        releases.push(package_mod(
            &plan.context,
            proj,
            &builder_exe,
            prerelease,
            auto_install_rust,
        )?);
    }

    Ok(json!({
        "summary": format!("Packaged {} mod release(s).", releases.len()),
        "releases": releases
    }))
}

fn package_mod(
    context: &Context,
    proj: &ModProject,
    builder_exe: &Path,
    prerelease: bool,
    auto_install_rust: bool,
) -> Result<Value> {
    let name = proj
        .root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| proj.config.id.clone());
    let dist_dir = proj.config_root.join("dist");
    let work = context.work.join(format!("release-{}", unique_id()));
    let package = work.join("package");
    let stage = package.join("config");
    let outcome = (|| -> Result<Value> {
        stage_config(proj, &stage)?;
        // Copy release.include files from mod root (reject missing or overlapping config/.ymb/dist)
        let forbidden_roots = [
            proj.config_root.clone(),
            proj.root.join(".ymb"),
            proj.root.join("dist"),
        ];
        for inc in &proj.config.release.include {
            let rel = paths::relative(inc)?;
            let src = paths::resolve(&proj.root, &rel)?;
            for bad in &forbidden_roots {
                if paths::overlaps(&src, bad)? {
                    return Err(Diagnostic::new(
                        "ConfigError",
                        format!(
                            "release.include path '{inc}' overlaps reserved directory '{}'.",
                            paths::display(bad)
                        ),
                        "Only list extra top-level mod files (such as README.md, LICENSE, NOTICE).",
                    )
                    .at(&proj.config_path));
                }
            }
            if src.is_file() {
                paths::copy_atomic(&src, &package.join(&rel))?;
            } else if src.is_dir() {
                paths::copy_tree_volatile(&src, &package.join(&rel))?;
            } else {
                return Err(Diagnostic::new(
                    "ReleaseError",
                    format!("release.include path '{inc}' was not found."),
                    "Create the file or remove it from release.include in ymb.mod.yaml.",
                )
                .at(&src));
            }
        }
        // Sync portable generator manifests + compile prebuilt generator binaries into staged .ymb/g/
        let meta = proj.generator_metadata_at(&package, &stage);
        let mut seen = HashSet::new();
        let mut notice_inputs: Vec<(PathBuf, HashSet<String>)> = Vec::new();
        let mut notice_tc: Option<Toolchain> = None;
        let mut portable_resync: Vec<compiler::GeneratorProject> = Vec::new();
        for (owner, g) in proj.generators().filter(|(_, g)| g.enabled) {
            let Some(pref) = &g.project else { continue };
            let relative = owner
                .strip_prefix(&proj.config_root)
                .map_err(|_| config::config_error(owner, t!(paths_escapes_root)))?;
            let code_root = stage.join(relative);
            let spec = compiler::resolve_project(&code_root, pref)?;
            let key = format!(
                "{}::{}",
                paths::key(spec.manifest.to_string_lossy()),
                g.binary.as_deref().unwrap_or("")
            );
            if !seen.insert(key) {
                continue;
            }
            crate::ui::phase(format!("Compiling Rust generator for {}", proj.config.id));
            if spec.is_managed() {
                compiler::sync_manifest(&context.root, &spec, &meta, SdkTarget::Live, false)?;
            }
            let msrv = compiler::project_msrv(&spec.manifest)?;
            let tc = compiler::ensure(context, &msrv, auto_install_rust)?;
            let (built_exe, pkgs) = plugin::compile_project(
                &context.root,
                &tc,
                &spec.manifest,
                g.binary.as_deref(),
                spec.dir.join("Cargo.lock").is_file(),
            )?;
            if tc.host.contains("windows") {
                verify_static_imports(&built_exe, tc.host.ends_with("windows-gnullvm"))?;
            }
            let bin_dst = if let Some(exe) = &g.executable {
                paths::resolve(&code_root, exe)?
            } else {
                crate::storage::generator_bin(&stage, &spec.manifest, g.binary.as_deref())?
            };
            paths::copy_atomic(&built_exe, &bin_dst)?;
            compiler::stamp_executable(
                &context.root,
                &spec,
                Some(&meta),
                g.binary.as_deref(),
                &bin_dst,
            )?;
            notice_inputs.push((spec.manifest.clone(), pkgs));
            notice_tc = Some(tc);
            if spec.is_managed() {
                portable_resync.push(spec);
            }
        }
        if let Some(tc) = &notice_tc
            && !notice_inputs.is_empty()
        {
            generate_notices_many(&stage, &notice_inputs, tc)?;
        }
        for spec in &portable_resync {
            compiler::sync_manifest(&context.root, spec, &meta, SdkTarget::Portable, false)?;
        }

        write_manifest(&package, "package-manifest.json")?;
        let dist_stage = work.join("dist-stage");
        fs::create_dir_all(&dist_stage).map_err(|e| Diagnostic::io(&dist_stage, e))?;
        let zip_stage = dist_stage.join(format!("{name}-config.zip"));
        zip_directory(&package, &zip_stage)?;
        write_checksum(&zip_stage)?;

        let mut deploy_path = None;
        let mut deploy_skipped = None;
        if proj.config.release.url.is_some() {
            if cfg!(windows) {
                verify_static_imports(builder_exe, cfg!(target_env = "gnu"))?;
            }
            let installer = Installer::from_config(&name, &proj.config, prerelease)?;
            let exe_name = format!("Deploy-{name}{}", std::env::consts::EXE_SUFFIX);
            let exe_stage = dist_stage.join(&exe_name);
            deploy::write_payload(builder_exe, &exe_stage, &installer)?;
            // Lightweight smoke verification (payload round-trip + --version)
            let decoded = deploy::read_payload(&exe_stage)?.ok_or_else(|| {
                Diagnostic::new(
                    "ReleaseError",
                    "Written Deploy executable payload could not be read back.",
                    t!(common_io_hint),
                )
            })?;
            if decoded.project.id != proj.config.id {
                return Err(Diagnostic::new(
                    "ReleaseError",
                    "Deploy payload project ID mismatch.",
                    t!(common_io_hint),
                ));
            }
            let ver_out = plugin::capture(
                Command::new(&exe_stage).arg("--version"),
                Duration::from_secs(10),
            )?;
            if !ver_out.status.success() {
                return Err(Diagnostic::new(
                    "ReleaseError",
                    "Deploy executable failed --version smoke check.",
                    t!(common_io_hint),
                ));
            }
            write_checksum(&exe_stage)?;
            // Bundle YMB/third-party notices alongside Deploy-<Mod>.exe for standalone GitHub releases.
            for (src_rel, dst_rel) in [
                ("THIRD_PARTY_NOTICES.md", "THIRD_PARTY_NOTICES.md"),
                (
                    "licenses/rust-standard-library.html",
                    "licenses/rust-standard-library.html",
                ),
            ] {
                let candidate = [
                    context.root.join("dist").join(src_rel),
                    context.root.join(src_rel),
                    stage.join(src_rel),
                ]
                .into_iter()
                .find(|p| p.is_file());
                if let Some(src) = candidate {
                    paths::copy_atomic(&src, &dist_stage.join(dst_rel))?;
                }
            }
            deploy_path = Some(paths::display(dist_dir.join(&exe_name)));
        } else {
            deploy_skipped = Some("No release.url configured in ymb.mod.yaml.".to_owned());
        }

        let dist_bak = work.join("dist-previous");
        paths::atomic_swap_dir(&dist_dir, &dist_stage, &dist_bak)?;
        let zip_path = dist_dir.join(format!("{name}-config.zip"));

        Ok(json!({
            "modId": proj.config.id,
            "name": name,
            "version": proj.config.release.version,
            "archive": paths::display(&zip_path),
            "deploy": deploy_path,
            "deploySkippedReason": deploy_skipped
        }))
    })();
    let _ = paths::remove_tree(&context.work, &work);
    outcome
}
