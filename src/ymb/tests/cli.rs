use serde_json::Value;
use std::process::Command;

#[test]
fn init_requires_an_example_only_when_several_exist_and_copies_its_workflow() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("YMB");
    for folder in ["GameData", "CommonData"] {
        std::fs::create_dir(temp.path().join(folder)).unwrap();
    }
    let examples = root.join("resources/examples");
    std::fs::create_dir_all(&examples).unwrap();
    let run = |example: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ymb"));
        command
            .args([
                "init",
                "--id",
                "example",
                "--name",
                "Example",
                "--json",
                "--ymb-path",
            ])
            .arg(&root);
        if let Some(example) = example {
            command.args(["--example", example]);
        }
        let output = command.output().unwrap();
        assert!(output.stderr.is_empty());
        (
            output.status.success(),
            serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        )
    };
    assert!(!run(None).0);
    assert!(!root.join("mods/example").exists());
    for name in ["one", "two"] {
        let project = examples.join(name);
        std::fs::create_dir_all(project.join("config")).unwrap();
        std::fs::create_dir_all(project.join(".github/workflows")).unwrap();
        std::fs::write(
            project.join("config/ymb.mod.yaml"),
            "version: @FORMAT@\nid: @ID@\nname: @NAME@\n",
        )
        .unwrap();
        std::fs::write(
            project.join(".github/workflows/release.yml"),
            format!("example: {name}\nproject: @PROJECT_ID@\n"),
        )
        .unwrap();
    }
    let (success, report) = run(None);
    assert!(!success);
    assert_eq!(
        report["errors"][0]["examples"],
        serde_json::json!(["one", "two"])
    );
    assert!(!run(Some("missing")).0);
    let (success, report) = run(Some("two"));
    assert!(success, "{report}");
    assert_eq!(report["data"]["example"], "two");
    assert_eq!(
        std::fs::read_to_string(root.join("mods/example/.github/workflows/release.yml")).unwrap(),
        "example: two\nproject: example\n"
    );
}

#[test]
fn malformed_ndf_reports_an_error_count_and_the_input_file() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("YMB");
    let config = root.join("mods/example/config");
    std::fs::create_dir_all(config.join("patch/main")).unwrap();
    std::fs::create_dir(temp.path().join("GameData")).unwrap();
    std::fs::create_dir(temp.path().join("CommonData")).unwrap();
    std::fs::write(temp.path().join("GameData/A.ndf"), "A is T(X = )").unwrap();
    std::fs::write(
        config.join("ymb.mod.yaml"),
        format!(
            "version: {}\nid: example\nname: Example\n",
            ymb_core::metadata::CONFIG_VERSION
        ),
    )
    .unwrap();
    std::fs::write(config.join("patch/main/ymb.patch.yaml"), serde_json::to_vec(&serde_json::json!({
        "version":ymb_core::metadata::CONFIG_VERSION,"id":"main","name":"Main","scope":"prod",
        "targets":[{"file":"GameData/A.ndf","operations":[{"op":"modify","selector":{"kind":"field","by":"path","value":"A.X"},"value":4}]}]
    })).unwrap()).unwrap();
    for args in [vec!["build"], vec!["find", "--file", "GameData/A.ndf"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_ymb"))
            .args(args)
            .args(["--json", "--ymb-path"])
            .arg(&root)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stderr.is_empty());
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["errors"][0]["code"], "E14");
        assert_eq!(report["errors"][0]["path"], "GameData/A.ndf");
        assert_eq!(report["errors"][0]["line"], 1);
        assert_eq!(report["diagnosticCounts"]["error"], 1);
        assert_eq!(report["diagnosticCounts"]["info"], 0);
    }
}

#[test]
fn native_commands_accept_partial_options_and_quoted_values_without_chatter() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("YMB");
    for folder in [
        &root,
        &temp.path().join("GameData"),
        &temp.path().join("CommonData"),
    ] {
        std::fs::create_dir(folder).unwrap();
    }
    for args in [
        vec![
            "init",
            "--id",
            "example",
            "--na",
            "Example with spaces",
            "--j",
        ],
        vec!["li", "--mo", "example", "--js"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_ymb"))
            .args(args)
            .arg("--ymb-path")
            .arg(&root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(
            output.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["status"], "ok");
        if report["command"] == "list" {
            assert_eq!(report["data"]["projects"][0]["name"], "Example with spaces");
        }
    }
}

#[test]
fn invalid_input_returns_ranked_suggestions_and_partial_json_stays_silent() {
    for (args, first) in [
        (vec!["buid", "--j"], "build"),
        (vec!["sync", "--re", "--json"], "--require-all"),
        (vec!["find", "--naem", "a", "--js"], "--name"),
        (vec!["build", "--scope", "prdo", "--j"], "prod"),
        (
            vec!["--mod", "find", "build", "--modd", "a", "--json"],
            "--mod",
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_ymb"))
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(
            output.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["status"], "error");
        assert_eq!(report["errors"][0]["suggestions"][0], first, "{report}");
        assert!(
            report["errors"][0]["suggestion"]
                .as_str()
                .unwrap()
                .starts_with("Did you mean")
        );
    }
    for args in [
        ["--dry-run", "sync", "--reset-changed", "--j"],
        ["--reset-changed", "sync", "--dry-run", "--j"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_ymb"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stderr.is_empty());
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["errors"][0]["code"], "E1");
    }
}

#[test]
fn commands_show_only_their_options_and_reject_unused_options() {
    let exe = env!("CARGO_BIN_EXE_ymb");
    for args in [
        &["recover", "--scope", "dev"][..],
        &["--scope", "prod", "recover"],
        &["--mod", "example", "find", "--file", "GameData/A.ndf"],
        &["find", "--file", "GameData/A.ndf", "--patch", "example"],
        &["find", "--file", "GameData/A.ndf", "--scope", "dev"],
    ] {
        let output = Command::new(exe).args(args).arg("--json").output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stderr.is_empty());
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["errors"][0]["code"], "E1");
    }
    let output = Command::new(exe)
        .args(["recover", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let help = String::from_utf8(output.stdout).unwrap();
    assert!(help.contains("--reset-changed"));
    assert!(!help.contains("--scope") && !help.contains("--no-cache"));

    let output = Command::new(exe).arg("--version").output().unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    assert!(String::from_utf8_lossy(&output.stdout).contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn generators_command_syncs_managed_manifests_without_game_data_and_honors_dry_run() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("YMB");
    std::fs::create_dir_all(root.join("sdk/src/core")).unwrap();
    std::fs::create_dir_all(root.join("sdk/src/sdk")).unwrap();
    std::fs::write(
        root.join("sdk/Cargo.toml"),
        format!(
            "[workspace]\nmembers = [\"src/core\", \"src/sdk\"]\nresolver = \"3\"\n[workspace.package]\nversion = \"{}\"\nedition = \"{}\"\nrust-version = \"{}\"\n[workspace.metadata.ymb.generator.lints.rust]\nunsafe_code = \"forbid\"\n[workspace.dependencies]\nserde_json = {{ version = \"1\", features = [\"preserve_order\"] }}\n[profile.release]\nlto = \"thin\"\n",
            ymb_core::metadata::VERSION,
            ymb_core::metadata::EDITION,
            ymb_core::metadata::RUST_VERSION,
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("sdk/src/core/Cargo.toml"),
        "[package]\nname = \"ymb-core\"\nversion = \"1.0.0\"\n[dependencies]\nserde_json.workspace = true\n",
    )
    .unwrap();
    std::fs::write(
        root.join("sdk/src/sdk/Cargo.toml"),
        "[package]\nname = \"ymb-sdk\"\nversion = \"1.0.0\"\n[dependencies]\nserde_json.workspace = true\n",
    )
    .unwrap();
    let mod_root = root.join("mods/Sample");
    std::fs::create_dir_all(mod_root.join("config/generator/src")).unwrap();
    std::fs::write(mod_root.join("LICENSE"), "MIT").unwrap();
    std::fs::write(
        mod_root.join("config/ymb.mod.yaml"),
        serde_json::to_vec(&serde_json::json!({
            "version": ymb_core::metadata::CONFIG_VERSION,
            "id": "sample",
            "name": "Sample",
            "description": "Sample mod",
            "release": {
                "version": "4.2.0",
                "url": "https://github.com/Yokaiste/Sample/releases/latest/download/Sample-config.zip",
                "include": ["LICENSE"]
            },
            "generators": [{ "id": "gen", "project": "generator", "binary": "sample" }]
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        mod_root.join("config/generator/ymb.cargo.toml"),
        "[dependencies]\nserde_json.workspace = true\n",
    )
    .unwrap();
    let exe = env!("CARGO_BIN_EXE_ymb");
    let run = |args: &[&str]| {
        let output = Command::new(exe)
            .arg("generators")
            .args(args)
            .args(["--json", "--ymb-path"])
            .arg(&root)
            .output()
            .unwrap();
        assert!(
            output.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        (
            output.status.success(),
            serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        )
    };
    let manifest = mod_root.join("config/generator/Cargo.toml");
    let (ok, dry) = run(&["--mod", "sample", "--dry-run"]);
    assert!(ok, "{dry}");
    assert!(!manifest.exists());
    assert_eq!(dry["data"]["generators"][0]["managed"], true);
    assert_eq!(dry["data"]["generators"][0]["updated"], true);

    let (ok, first) = run(&["--mod", "sample"]);
    assert!(ok, "{first}");
    assert!(manifest.is_file());
    assert_eq!(first["data"]["generators"][0]["updated"], true);
    let content = std::fs::read_to_string(&manifest).unwrap();
    assert!(content.contains("version = \"4.2.0\""));
    assert!(content.contains("path = \"../../../../sdk/src/sdk\""));
    assert!(content.contains("license-file = \"../../LICENSE\""));
    assert!(content.contains("repository = \"https://github.com/Yokaiste/Sample\""));

    let (ok, second) = run(&["--mod", "sample"]);
    assert!(ok, "{second}");
    assert_eq!(second["data"]["generators"][0]["updated"], false);

    let (ok, bad) = run(&["--mod", "typo"]);
    assert!(!ok);
    assert_eq!(bad["errors"][0]["code"], "E1");
}
