use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use ymb::{plugin, release};
use ymb_sdk::{Diagnostic, Result, metadata, paths};

/// Verifies the packaged portable release in `root/dist/`.
pub fn verify_release(root: &Path) -> Result<()> {
    verify_release_in(&root.join("dist"))
}

fn verify_checksum(file: &Path) -> Result<()> {
    let sha_file = release::checksum_path(file);
    if !file.is_file() || !sha_file.is_file() {
        return Err(Diagnostic::new(
            "ReleaseError",
            format!(
                "Release artifact '{}' or its .sha256 is missing.",
                paths::display(file)
            ),
            "Run 'cargo xtask release' first.",
        ));
    }
    let expected = fs::read_to_string(&sha_file)
        .map_err(|e| Diagnostic::io(&sha_file, e))?
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_owned();
    let actual = paths::hash_file(file)?;
    if !actual.eq_ignore_ascii_case(&expected) {
        return Err(Diagnostic::new(
            "ReleaseError",
            format!("SHA-256 checksum mismatch for '{}'.", paths::display(file)),
            "Rebuild the release.",
        ));
    }
    Ok(())
}

/// Verifies all staged dist artifacts inside a Unicode temp workspace with Rust stripped from PATH.
pub fn verify_release_in(dist: &Path) -> Result<()> {
    let zip = dist.join(format!("YMB-{}.zip", metadata::VERSION));
    let stable_zip = dist.join("YMB.zip");
    let exe_dist = dist.join(ymb::layout::EXECUTABLE);
    for artifact in [&zip, &stable_zip, &exe_dist] {
        verify_checksum(artifact)?;
    }
    if !dist.join("THIRD_PARTY_NOTICES.md").is_file() {
        return Err(Diagnostic::new(
            "ReleaseError",
            "Release dist/ is missing THIRD_PARTY_NOTICES.md.",
            "Run 'cargo xtask release' first.",
        ));
    }

    let tmp = tempfile::tempdir().map_err(|e| Diagnostic::io(dist, e))?;
    // Include Unicode characters & spaces in the path to catch encoding bugs on Windows
    let game_dir = tmp.path().join("WARNO Mod 测试 Café");
    let ymb_dir = game_dir.join("YMB");
    fs::create_dir_all(game_dir.join("GameData/Gameplay"))
        .map_err(|e| Diagnostic::io(&game_dir, e))?;
    fs::create_dir_all(game_dir.join("GameData/UserInterface/Use/OutGame"))
        .map_err(|e| Diagnostic::io(&game_dir, e))?;
    fs::create_dir_all(game_dir.join("CommonData")).map_err(|e| Diagnostic::io(&game_dir, e))?;

    let orig_ndf = "UnitA is TUnit\n(\n    Speed = 10\n)\n";
    let welcome_ndf = "export UISpecificOutGameWelcomeDescriptor is BUCKContainerDescriptor\n(\n    Components = [\n    ]\n)\n";
    paths::write_atomic(&game_dir.join("GameData/Gameplay/Sample.ndf"), orig_ndf)?;
    paths::write_atomic(
        &game_dir.join("GameData/UserInterface/Use/OutGame/UISpecificOutGameWelcomeView.ndf"),
        welcome_ndf,
    )?;

    release::extract_zip(&zip, &ymb_dir)?;
    release::verify_manifest(&ymb_dir, "release-manifest.json")?;
    if !ymb_dir.join("sdk/Cargo.toml").is_file()
        || !ymb_dir.join("sdk/locales/en.toml").is_file()
        || !ymb_dir.join("THIRD_PARTY_NOTICES.md").is_file()
    {
        return Err(Diagnostic::new(
            "ReleaseError",
            "Portable release is missing required sdk/ or THIRD_PARTY_NOTICES.md files.",
            "Check release::stage_builder.",
        ));
    }
    if ymb_dir
        .join("licenses/rust-standard-library.html")
        .is_file()
        && !dist.join("licenses/rust-standard-library.html").is_file()
    {
        return Err(Diagnostic::new(
            "ReleaseError",
            "Release dist/ is missing licenses/rust-standard-library.html.",
            "Check xtask::package_release.",
        ));
    }

    let exe = ymb_dir.join(ymb::layout::EXECUTABLE);
    // Strip Rust / Cargo / user profile paths from env to verify standalone execution
    let clean_path = std::env::var_os("SystemRoot")
        .map(|s| PathBuf::from(s).join("System32"))
        .unwrap_or_default();
    let run_ymb = |args: &[&str]| -> Result<(String, Value)> {
        let mut cmd = Command::new(&exe);
        cmd.current_dir(&ymb_dir)
            .env("PATH", &clean_path)
            .env_remove("CARGO")
            .env_remove("RUSTC")
            .env_remove("CARGO_HOME")
            .env_remove("RUSTUP_HOME")
            .env_remove("RUSTUP_TOOLCHAIN")
            .env_remove("RUSTDOC")
            .env_remove("USERPROFILE")
            .env_remove("HOME")
            .args(args);
        let out = plugin::capture(&mut cmd, Duration::from_secs(60))?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if !out.status.success() {
            return Err(Diagnostic::new(
                "ReleaseError",
                format!("Portable YMB failed on {args:?}."),
                "Inspect stdout/stderr.",
            )
            .detail(format!("STDOUT:\n{stdout}\nSTDERR:\n{stderr}")));
        }
        if args.contains(&"--json") {
            if !stderr.trim().is_empty() {
                return Err(Diagnostic::new(
                    "ReleaseError",
                    format!("Portable YMB wrote unexpected stderr in --json mode on {args:?}."),
                    "Keep --json stderr silent.",
                )
                .detail(stderr));
            }
            let v: Value = serde_json::from_str(&stdout)
                .map_err(|e| Diagnostic::new("ReleaseError", e.to_string(), "Fix JSON output."))?;
            if v["status"] != "ok" {
                return Err(Diagnostic::new(
                    "ReleaseError",
                    "Portable YMB returned non-ok JSON.",
                    "Inspect output.",
                ));
            }
            Ok((stdout, v))
        } else {
            Ok((stdout, Value::Null))
        }
    };

    let (ver_out, _) = run_ymb(&["--version"])?;
    if !ver_out.contains(metadata::VERSION) {
        return Err(Diagnostic::new(
            "ReleaseError",
            format!(
                "--version output '{ver_out}' did not contain {}.",
                metadata::VERSION
            ),
            "Check binary version metadata.",
        ));
    }
    run_ymb(&["--help", "--json"])?;
    run_ymb(&["init", "smoke", "--name", "Smoke Test", "--json"])?;
    paths::write_atomic(
        &ymb_dir.join("mods/smoke/config/patch/speed.patch.yaml"),
        format!(
            "version: {}\nid: smoke.speed\nname: Speed\nscope: prod\ntargets:\n  - file: GameData/Gameplay/Sample.ndf\n    operations:\n      - op: modify\n        selector:\n          kind: field\n          by: path\n          value: UnitA.Speed\n        value: 77\n",
            metadata::CONFIG_VERSION
        ),
    )?;
    run_ymb(&[
        "find",
        "--file",
        "GameData/Gameplay/Sample.ndf",
        "--name",
        "UnitA",
        "--json",
    ])?;
    let (_, doc_json) = run_ymb(&["doctor", "--json"])?;
    if doc_json["diagnosticCounts"]["info"].as_u64().unwrap_or(0) < 1 {
        return Err(Diagnostic::new(
            "ReleaseError",
            "doctor --json missing I1 info diagnostic.",
            "Check diagnostics::attach and envelope_ok.",
        ));
    }
    run_ymb(&["build", "--json"])?;
    let preview =
        fs::read_to_string(ymb_dir.join(".ymb/build/output/GameData/Gameplay/Sample.ndf"))
            .map_err(|e| Diagnostic::io(&ymb_dir, e))?;
    if !preview.contains("Speed = 77") {
        return Err(Diagnostic::new(
            "ReleaseError",
            "Portable build preview missing Speed = 77.",
            "Check engine.",
        ));
    }
    let welcome_out = fs::read_to_string(ymb_dir.join(
        ".ymb/build/output/GameData/UserInterface/Use/OutGame/UISpecificOutGameWelcomeView.ndf",
    ))
    .map_err(|e| Diagnostic::io(&ymb_dir, e))?;
    if !welcome_out.contains("YmbTitlesmoke") {
        return Err(Diagnostic::new(
            "ReleaseError",
            "Starter welcome example did not add welcome title descriptor.",
            "Check resources/examples/welcome.",
        ));
    }

    run_ymb(&["sync", "--yes", "--json"])?;
    let live = fs::read_to_string(game_dir.join("GameData/Gameplay/Sample.ndf"))
        .map_err(|e| Diagnostic::io(&game_dir, e))?;
    if !live.contains("Speed = 77") {
        return Err(Diagnostic::new(
            "ReleaseError",
            "Portable sync did not update live NDF.",
            "Check sync.",
        ));
    }

    run_ymb(&["recover", "--yes", "--json"])?;
    let restored = fs::read_to_string(game_dir.join("GameData/Gameplay/Sample.ndf"))
        .map_err(|e| Diagnostic::io(&game_dir, e))?;
    if restored != orig_ndf {
        return Err(Diagnostic::new(
            "ReleaseError",
            "Portable recover did not restore byte-exact original.",
            "Check recover.",
        ));
    }

    run_ymb(&["cleanup", "--all", "--yes", "--json"])?;
    println!(
        "Verified portable release '{}' in Unicode path with Rust stripped from PATH.",
        paths::display(&zip)
    );
    Ok(())
}
