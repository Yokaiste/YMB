use std::fs;

use serde_json::json;
use ymb_sdk::{metadata, paths};

use crate::{
    commands::{self, FindOptions},
    compiler,
    config::{self, Context},
    deploy::{self, Installer},
    diagnostics, engine,
    plan::Selection,
    plugin, release,
    state::{self, Root, Transaction},
    storage,
    ui::Ui,
};

mod bases;

fn setup_workspace() -> (tempfile::TempDir, Context) {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().join("Game");
    let root = game.join("YMB");
    fs::create_dir_all(game.join("GameData/Gameplay")).unwrap();
    fs::create_dir_all(game.join("GameData/Localisation/US")).unwrap();
    fs::create_dir_all(game.join("CommonData")).unwrap();
    fs::create_dir_all(root.join("mods")).unwrap();
    paths::write_atomic(
        &game.join("GameData/Gameplay/Sample.ndf"),
        "UnitA is TUnit\n(\n    Speed = 10\n    Range = 100\n)\n",
    )
    .unwrap();
    paths::write_atomic(
        &game.join("GameData/Localisation/US/UNITS.csv"),
        "\"TOKEN\";\"REFTEXT\"\n\"EXIST1\";\"Old\"\n",
    )
    .unwrap();
    paths::write_atomic(
        &root.join("ymb.yaml"),
        format!("configVersion: {}\n", metadata::CONFIG_VERSION),
    )
    .unwrap();
    let ctx = Context::resolve(Some(&root)).unwrap();
    (tmp, ctx)
}

#[test]
fn flat_and_nested_patches_plus_native_localisation() {
    let (_tmp, ctx) = setup_workspace();
    let mdir = ctx.mods.join("Alpha/config");
    paths::write_atomic(
        &mdir.join("mod.yaml"),
        format!(
            "configVersion: {}\n\nid: alpha\nname: Alpha\n\nenabled: true\n\nlocalisation:\n  - file: GameData/Localisation/US/UNITS.csv\n    rows:\n      ALPROW: \"Seeded by mod\"\n\nvariables:\n  modTag: ALP\n",
            metadata::CONFIG_VERSION
        ),
    )
    .unwrap();
    paths::write_atomic(
        &mdir.join("patch/speed.patch.yaml"),
        format!(
            "configVersion: {}\n\nid: alpha.speed\nname: Speed\n\ntargets:\n  - file: GameData/Gameplay/Sample.ndf\n    operations:\n      - op: modify\n        selector:\n          kind: field\n          by: path\n          value: UnitA.Speed\n        value: 25\nlocalisation:\n  - file: GameData/Localisation/US/UNITS.csv\n    updateExistingOnly: true\n    rows:\n      EXIST1: \"Updated\"\n      MISSING: \"Ignored\"\n",
            metadata::CONFIG_VERSION
        ),
    )
    .unwrap();
    paths::write_atomic(
        &mdir.join("patch/nested/patch.yaml"),
        format!(
            "configVersion: {}\n\nid: alpha.range\nname: Range\n\ntargets:\n  - file: GameData/Gameplay/Sample.ndf\n    operations:\n      - op: modify\n        selector:\n          kind: field\n          by: path\n          value: UnitA.Range\n        value: 250\n",
            metadata::CONFIG_VERSION
        ),
    )
    .unwrap();

    let res = commands::build(ctx.clone(), Selection::default(), "build", false).unwrap();
    assert_eq!(res["previewPublished"], true);
    let ndf_out = fs::read_to_string(ctx.output.join("GameData/Gameplay/Sample.ndf")).unwrap();
    assert!(ndf_out.contains("Speed = 25"));
    assert!(ndf_out.contains("Range = 250"));
    let csv_out =
        fs::read_to_string(ctx.output.join("GameData/Localisation/US/UNITS.csv")).unwrap();
    assert!(csv_out.contains("\"ALPROW\";\"Seeded by mod\""));
    assert!(csv_out.contains("\"EXIST1\";\"Updated\""));
    assert!(!csv_out.contains("MISSING"));
}

#[test]
fn referenced_symbols_exclude_declarations_fields_and_comments() {
    let (_tmp, ctx) = setup_workspace();
    let root = ctx.mods.join("demo/config");
    paths::write_atomic(
        &root.join("mod.yaml"),
        "configVersion: 4\nid: demo\nname: Demo\n",
    )
    .unwrap();
    paths::write_atomic(
        &root.join("patch/speed.patch.yaml"),
        r#"configVersion: 4
id: speed
name: Speed
targets:
  - file: GameData/Gameplay/Sample.ndf
    expect: { referenced: [UnitA] }
    operations:
      - op: modify
        selector: { kind: field, by: path, value: UnitA.Speed }
        value: 30
"#,
    )
    .unwrap();
    let other = ctx.game.join("CommonData/Sample.ndf");
    paths::write_atomic(&other, "Other is T(UnitA = 10) // ~/UnitA\n").unwrap();
    let err = commands::build(ctx.clone(), Selection::default(), "validate", false).unwrap_err();
    assert_eq!(err.code.as_deref(), Some("E15"));
    for reference in ["~/UnitA", "$/GFX/UnitA", "UnitA"] {
        paths::write_atomic(&other, format!("Other is T(Entry = {reference})\n")).unwrap();
        let report = commands::build(ctx.clone(), Selection::default(), "validate", false).unwrap();
        assert_eq!(report["metrics"]["patchCacheHits"], 1);
    }
}

#[test]
fn cache_honors_lowered_limits_and_keeps_unrelated_files() {
    let (_tmp, mut ctx) = setup_workspace();
    let store = engine::Store::new(&ctx.work).unwrap();
    let cache = engine::Cache::at(&ctx, ctx.cache.clone(), true);
    assert!(cache.write(&store, "demo", "key", "1234").unwrap());
    let keep = ctx.cache.join("notes/readme.txt");
    paths::write_atomic(&keep, "keep").unwrap();
    ctx.config.settings.cache.max_bytes = 3;
    let limited = engine::Cache::at(&ctx, ctx.cache.clone(), true);
    assert!(!limited.write(&store, "demo", "other", "1234").unwrap());
    assert!(limited.read_bytes("demo", "key").unwrap().is_none());
    assert!(limited.read(&store, "demo", "key").unwrap().is_none());
    limited.prune().unwrap();
    assert!(keep.is_file());
    assert!(cache.read_bytes("demo", "key").unwrap().is_none());
}

#[test]
fn optional_dependency_skips_propagate_in_plan_order() {
    let (_tmp, ctx) = setup_workspace();
    let root = ctx.mods.join("demo/config");
    paths::write_atomic(
        &root.join("mod.yaml"),
        "configVersion: 4\nid: demo\nname: Demo\n",
    )
    .unwrap();
    for (id, dependency) in [("a", "b"), ("b", "c"), ("c", "")] {
        paths::write_atomic(&root.join(format!("patch/{id}.patch.yaml")), format!(
            "configVersion: 4\nid: {id}\nname: {id}\noptional: {}\nbuildAfter: [{dependency}]\ntargets:\n  - file: GameData/Absent.ndf\n    operations:\n      - op: modify\n        selector: {{kind: field, by: path, value: A.B}}\n        value: 1\n",
            id == "c",
        )).unwrap();
    }
    let mut selection = Selection {
        patch_filters: vec!["a".into()],
        ..Default::default()
    };
    let report = commands::build(ctx.clone(), selection.clone(), "validate", false).unwrap();
    assert_eq!(
        report["selectedPatches"],
        json!(["demo:c", "demo:b", "demo:a"])
    );
    assert_eq!(report["skippedPatches"].as_array().unwrap().len(), 3);
    selection.require_all = true;
    let error = commands::build(ctx, selection, "validate", false).unwrap_err();
    assert_eq!(error.code.as_deref(), Some("E8"));
}

#[test]
fn build_sync_restore_doctor_and_external_edit_protection() {
    let (_tmp, ctx) = setup_workspace();
    let orig = fs::read_to_string(ctx.game.join("GameData/Gameplay/Sample.ndf")).unwrap();
    commands::init(ctx.clone(), "demo", "Demo", "Demo mod", None, false, false).unwrap();
    paths::write_atomic(
        &ctx.mods.join("demo/config/patch/edit.patch.yaml"),
        format!(
            "configVersion: {}\n\nid: demo.edit\nname: Edit\n\ntargets:\n  - file: GameData/Gameplay/Sample.ndf\n    operations:\n      - op: modify\n        selector:\n          kind: field\n          by: path\n          value: UnitA.Speed\n        value: 99\n",
            metadata::CONFIG_VERSION
        ),
    )
    .unwrap();

    let mut sel = Selection {
        yes: true,
        ..Default::default()
    };
    commands::build(ctx.clone(), sel.clone(), "sync", false).unwrap();
    let live = fs::read_to_string(ctx.game.join("GameData/Gameplay/Sample.ndf")).unwrap();
    assert!(live.contains("Speed = 99"));
    assert!(live.contains("YMB-START"));

    let doc_ok = commands::doctor(ctx.clone(), Selection::default()).unwrap();
    assert_eq!(doc_ok["healthy"], true);
    assert_eq!(doc_ok["operationLock"], false);
    assert_eq!(
        doc_ok["trackedFiles"]["GameData/Gameplay/Sample.ndf"],
        "synced"
    );
    let rendered = Ui::plain(90).report(&doc_ok, false);
    assert!(rendered.contains("Installation"));
    assert!(rendered.contains("synced"));

    // Unknown --mod filter in restore includes availableIds for typo suggestions
    let bad_rec = commands::restore(
        ctx.clone(),
        Selection {
            mod_filters: vec!["demoo".into()],
            ..sel.clone()
        },
    )
    .unwrap_err();
    assert!(Ui::plain(90).error(&bad_rec, false).contains("'demo'"));

    // Simulate external manual edit
    fs::write(
        ctx.game.join("GameData/Gameplay/Sample.ndf"),
        "Manual edit\n",
    )
    .unwrap();
    assert!(commands::restore(ctx.clone(), sel.clone()).is_err());

    // --force-overwrite allows full restore back to exact original
    sel.force_overwrite = true;
    commands::restore(ctx.clone(), sel).unwrap();
    assert_eq!(
        fs::read_to_string(ctx.game.join("GameData/Gameplay/Sample.ndf")).unwrap(),
        orig
    );
    commands::clean(ctx.clone(), Selection::default(), true).unwrap();
    assert!(!ctx.backups.exists());
}

#[test]
fn mod_layering_and_conflict_contributors_reporting() {
    let (_tmp, ctx) = setup_workspace();
    for (id, prio, layer, val) in [("base", 10, false, 20), ("over", 20, true, 30)] {
        let dir = ctx.mods.join(id).join("config");
        paths::write_atomic(
            &dir.join("mod.yaml"),
            format!(
                "configVersion: {}\n\nid: {id}\nname: {id}\n\npriority: {prio}\nallowLayering: {layer}\n",
                metadata::CONFIG_VERSION
            ),
        )
        .unwrap();
        paths::write_atomic(
            &dir.join("patch/p.patch.yaml"),
            format!(
                "configVersion: {}\n\nid: {id}.p\nname: P\n\ntargets:\n  - file: GameData/Gameplay/Sample.ndf\n    operations:\n      - op: modify\n        selector:\n          kind: field\n          by: path\n          value: UnitA.Speed\n        value: {val}\n",
                metadata::CONFIG_VERSION
            ),
        )
        .unwrap();
    }
    commands::build(ctx.clone(), Selection::default(), "build", false).unwrap();
    let out = fs::read_to_string(ctx.output.join("GameData/Gameplay/Sample.ndf")).unwrap();
    assert!(out.contains("Speed = 30"));

    // Disabling allowLayering on overlapping edits must report ConflictError + contributors
    paths::write_atomic(
        &ctx.mods.join("over/config/mod.yaml"),
        format!(
            "configVersion: {}\n\nid: over\nname: over\n\npriority: 20\nallowLayering: false\n",
            metadata::CONFIG_VERSION
        ),
    )
    .unwrap();
    let err = commands::build(ctx, Selection::default(), "build", false).unwrap_err();
    let txt = Ui::plain(90).error(&err, false);
    assert!(txt.contains("base:base.p"));
    assert!(txt.contains("over:over.p"));
}

#[test]
fn find_supports_name_type_field_file_and_yaml_excerpts() {
    let (_tmp, ctx) = setup_workspace();
    let res = commands::find(
        ctx.clone(),
        Selection::default(),
        FindOptions {
            files: vec!["GameData/Gameplay/Sample.ndf".into()],
            name: Some("UnitA".into()),
            type_name: Some("TUnit".into()),
            field: Some("Speed = 10".into()),
            limit: 10,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(res["totalMatches"], 1);
    assert_eq!(res["matches"][0]["name"], "UnitA");

    // 3. find rejects --limit 0 and --file combined with --mod
    let err0 = commands::find(
        ctx.clone(),
        Selection::default(),
        FindOptions {
            limit: 0,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(err0.category, "CommandError");
    let mut sel_mod = Selection::default();
    sel_mod.mod_filters.push("alpha".into());
    let err_combo = commands::find(
        ctx.clone(),
        sel_mod,
        FindOptions {
            files: vec!["GameData/Gameplay/Sample.ndf".into()],
            limit: 10,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(err_combo.category, "CommandError");

    // Broken YAML produces an inline excerpt with caret
    let bad = ctx.root.join("bad.yaml");
    paths::write_atomic(&bad, "configVersion: 4\nmods:\n  bad: [\n").unwrap();
    let err = config::load_yaml(&bad).unwrap_err();
    assert!(err.context.contains_key("excerpt"));
    assert!(Ui::plain(90).error(&err, false).contains("^"));
}

#[test]
fn transaction_journal_rolls_back_cleanly() {
    let (_tmp, ctx) = setup_workspace();
    let target = ctx.game.join("GameData/Gameplay/Sample.ndf");
    let before = fs::read(&target).unwrap();
    {
        let mut tx = Transaction::begin(&ctx, "sync").unwrap();
        tx.write(Root::Game, "GameData/Gameplay/Sample.ndf", b"corrupted")
            .unwrap();
    }
    assert_eq!(fs::read(&target).unwrap(), b"corrupted");
    assert!(state::recover_pending(&ctx).unwrap());
    assert_eq!(fs::read(&target).unwrap(), before);
    assert!(!ctx.journal.exists());
}

#[test]
fn preview_rollback_preserves_identical_originals_and_rejects_corrupt_backups() {
    let (_tmp, ctx) = setup_workspace();
    let staged = ctx.work.join("staged");
    let output = ctx.output.join("test.txt");
    paths::write_atomic(&output, "same").unwrap();
    for next in ["same", "changed"] {
        paths::write_atomic(&staged.join("test.txt"), next).unwrap();
        let mut tx = Transaction::begin(&ctx, "build").unwrap();
        tx.publish_preview(&staged).unwrap();
        drop(tx);
        let journal: serde_json::Value =
            serde_json::from_slice(&fs::read(ctx.journal.join("transaction.json")).unwrap())
                .unwrap();
        let previous = ctx
            .work
            .join(journal["directories"][0]["previous"].as_str().unwrap());
        if next == "same" {
            // Reproduce interruption immediately after saving the journal, before renaming.
            fs::rename(&ctx.output, &staged).unwrap();
            fs::rename(&previous, &ctx.output).unwrap();
        } else {
            paths::write_atomic(&previous.join("test.txt"), "external").unwrap();
            assert!(state::recover_pending(&ctx).is_err());
            assert_eq!(fs::read_to_string(&output).unwrap(), next);
            paths::write_atomic(&previous.join("test.txt"), "same").unwrap();
        }
        assert!(state::recover_pending(&ctx).unwrap());
        assert_eq!(fs::read_to_string(&output).unwrap(), "same");
        assert!(!state::recover_pending(&ctx).unwrap());
    }
}

#[test]
fn markers_preserve_utf8_bom_and_prologs() {
    for (path, source, prefix) in [
        ("GameData/A.ndf", "\u{feff}A is 1", "\u{feff}// YMB-START "),
        (
            "GameData/B.xml",
            "\u{feff}<?xml version=\"1.0\"?>\r\n<b/>",
            "\u{feff}<?xml version=\"1.0\"?>\r\n<!-- YMB-START ",
        ),
        (
            "GameData/C.py",
            "#!/usr/bin/python",
            "#!/usr/bin/python\n# YMB-START ",
        ),
    ] {
        let bytes = state::marked_bytes(source.as_bytes(), path, &[], std::path::Path::new("test"))
            .unwrap();
        assert!(bytes.starts_with(prefix.as_bytes()));
        assert!(state::has_marker_header(&bytes, path));
        assert_eq!(
            state::unwrap_marked(std::str::from_utf8(&bytes).unwrap(), path, &[])
                .unwrap()
                .unwrap(),
            source
        );
    }
}

#[test]
fn release_archive_is_disjoint_and_manifest_covers_every_file() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("package");
    let dest = tmp.path().join("installed");
    let archive = tmp.path().join("demo.zip");
    let manifest = "package-manifest.json";
    paths::write_atomic(&src.join("config/demo.txt"), "demo").unwrap();
    release::write_manifest(&src, manifest).unwrap();
    assert!(release::zip_directory(&src, &src.join("dist/mod.zip")).is_err());
    release::zip_directory(&src, &archive).unwrap();
    release::extract_zip(&archive, &dest).unwrap();
    assert_eq!(
        release::verify_manifest(&dest, manifest)
            .unwrap()
            .files
            .len(),
        1
    );
    paths::write_atomic(&dest.join("extra"), "extra").unwrap();
    assert!(release::verify_manifest(&dest, manifest).is_err());
    fs::remove_file(dest.join("extra")).unwrap();
    let file = dest.join("config/demo.txt");
    assert!(release::verify_static_imports(&file, false).is_err());
    paths::write_atomic(&file, "bad").unwrap();
    assert!(release::verify_manifest(&dest, manifest).is_err());
    fs::remove_file(&file).unwrap();
    assert!(release::verify_manifest(&dest, manifest).is_err());
}

#[test]
fn portable_validation_reuses_bundled_generator_and_detects_source_changes() {
    let (_tmp, ctx) = setup_workspace();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let sdk = ctx.root.join("sdk");
    paths::copy_tree_volatile(&repo.join("src/sdk/src"), &sdk.join("src")).unwrap();
    paths::copy_tree_volatile(&repo.join("locales"), &sdk.join("locales")).unwrap();
    paths::copy_atomic(&repo.join("src/sdk/build.rs"), &sdk.join("build.rs")).unwrap();
    paths::write_atomic(
        &sdk.join("Cargo.toml"),
        compiler::portable_sdk_manifest(repo).unwrap(),
    )
    .unwrap();
    paths::write_atomic(&sdk.join("Cargo.lock"), "standalone SDK lock").unwrap();
    let root = ctx.mods.join("Sample/config");
    paths::write_atomic(&root.join("mod.yaml"), format!(
        "configVersion: {}\nid: sample\nname: Demo\ngenerators:\n  - {{ id: generate, project: generator }}\n",
        metadata::CONFIG_VERSION,
    )).unwrap();
    paths::write_atomic(
        &root.join("generator/generator.toml"),
        "[dependencies]\nserde.workspace = true\n[target.'cfg(windows)'.dependencies]\nclap.workspace = true\n",
    )
    .unwrap();
    paths::write_atomic(&root.join("generator/src/main.rs"), "fn main() {}").unwrap();
    let mut plan = commands::prepare(ctx, Selection::default()).unwrap();
    let meta = plan.projects[0].generator_metadata();
    paths::write_atomic(&root.join("generator/target/debug/junk"), "discard").unwrap();
    paths::write_atomic(&root.join(".ymb/generators/old.exe"), "discard").unwrap();
    paths::write_atomic(&root.join(".ymb/decks/data"), "retain").unwrap();
    let stage = plan.context.work.join("stage");
    release::stage_config(&plan.projects[0], &stage).unwrap();
    assert!(!stage.join("generator/target").exists());
    assert!(!stage.join(".ymb/generators").exists());
    assert!(stage.join(".ymb/decks/data").is_file());
    let spec = compiler::resolve_project(&root, "generator").unwrap();
    let rendered = compiler::render_manifest(
        &plan.context.root,
        &spec,
        &meta,
        compiler::SdkTarget::Canonical,
    )
    .unwrap();
    let clap = &rendered.document["target"]["cfg(windows)"]["dependencies"]["clap"];
    assert!(clap.get("workspace").is_none());
    assert!(clap["version"].is_str());
    assert!(
        clap["features"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f.as_str() == Some("derive"))
    );
    let exe = storage::generator_bin(&root, &spec.manifest, None).unwrap();
    paths::write_atomic(&exe, "prebuilt").unwrap();
    compiler::stamp_executable(repo, &spec, Some(&meta), None, &exe).unwrap();
    compiler::sync_manifest(repo, &spec, &meta, compiler::SdkTarget::Portable, false).unwrap();
    assert!(compiler::is_up_to_date(&plan.context.root, &spec, Some(&meta), None, &exe).unwrap());
    plan.check_only = true;
    plugin::prepare(&mut plan, false).unwrap();
    assert!(plan.compiler.is_none());
    assert_eq!(plan.generators.values().next().unwrap().path, exe);
    let bin = root.join("generator/src/bin/extra.rs");
    paths::write_atomic(&bin, "fn main() {}").unwrap();
    assert!(!compiler::is_up_to_date(&plan.context.root, &spec, Some(&meta), None, &exe).unwrap());
    fs::remove_file(bin).unwrap();
    assert!(compiler::is_up_to_date(&plan.context.root, &spec, Some(&meta), None, &exe).unwrap());
    paths::write_atomic(&sdk.join("src/lib.rs"), "// changed").unwrap();
    assert!(!compiler::is_up_to_date(&plan.context.root, &spec, Some(&meta), None, &exe).unwrap());
}

#[test]
fn file_directory_conflicts_are_case_insensitive_in_both_orders() {
    let (_tmp, ctx) = setup_workspace();
    let plan = commands::prepare(ctx, Selection::default()).unwrap();
    for (a, b) in [("A", "a/b/c"), ("A/b/c", "a")] {
        let mut built = engine::Materialized::new(&plan).unwrap();
        let mut add = |name: &str| {
            built.combine(
                engine::Output {
                    target: format!("GameData/{name}"),
                    content: None,
                    contributors: vec![],
                    source_type: "file".into(),
                    preserve: true,
                },
                0,
                engine::Observed::Unobserved,
                &[],
            )
        };
        add(a).unwrap();
        add("A.txt").unwrap();
        assert_eq!(add(b).unwrap_err().category, "ConflictError");
    }
}

#[test]
fn deploy_payload_roundtrip_and_tamper_detection() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("YMB.exe");
    let out = tmp.path().join("Deploy-Demo.exe");
    paths::write_atomic(&exe, b"MZ fake builder binary").unwrap();
    assert!(deploy::read_payload(&exe).unwrap().is_none());

    let yml = tmp.path().join("mod.yaml");
    paths::write_atomic(
        &yml,
        format!(
            "configVersion: {}\n\nid: demo\nname: Demo\nversion: \"3.0.0\"\nrepository: https://example.com\n\nrelease:\n  url: \"${{mod.repository}}/Demo-config.zip\"\n  prereleaseUrl: \"${{mod.repository}}/pre/Demo-config.zip\"\n  dependencies:\n    - url: \"${{mod.repository}}/Base-config.zip\"\n      required: true\n",
            metadata::CONFIG_VERSION
        ),
    )
    .unwrap();
    let cfg = config::load_resolved_mod_config(&yml, None).unwrap();
    let inst = Installer::from_config("Demo", &cfg, true).unwrap();
    assert_eq!(inst.project.url, "https://example.com/Demo-config.zip");
    assert_eq!(
        inst.project.dependencies[0].url,
        "https://example.com/Base-config.zip"
    );
    deploy::write_payload(&exe, &out, &inst).unwrap();
    let decoded = deploy::read_payload(&out).unwrap().unwrap();
    assert_eq!(decoded.project.id, "demo");
    assert!(decoded.prerelease);
    assert_eq!(decoded.project.dependencies.len(), 1);

    let mut bytes = fs::read(&out).unwrap();
    bytes[25] ^= 0xFF;
    fs::write(&out, bytes).unwrap();
    assert!(deploy::read_payload(&out).is_err());

    let minimal: Installer = serde_json::from_value(json!({
        "project": { "name": "Old", "id": "old", "url": "https://example.com/Old-config.zip", "dependencies": [] },
        "version": "1.0.0"
    }))
    .unwrap();
    assert!(!minimal.prerelease);
}

#[test]
fn managed_manifest_renders_live_and_nested_portable_targets() {
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let cfg_root = tmp.path().join("mods/Sample/config");
    let proj_dir = cfg_root.join("generator");
    paths::write_atomic(
        &proj_dir.join("generator.toml"),
        "[dependencies]\nserde.workspace = true\n",
    )
    .unwrap();
    let spec = compiler::resolve_project(&cfg_root, "generator").unwrap();
    let meta = compiler::ModMetadata {
        id: "sample".into(),
        version: "3.0.0".into(),
        description: Some("Demo".into()),
        repository: None,
        license_file: None,
        config_root: Some(cfg_root.clone()),
    };
    let live =
        compiler::render_manifest(repo_root, &spec, &meta, compiler::SdkTarget::Live).unwrap();
    assert!(live.text.contains("unsafe_code = \"forbid\""));
    assert!(live.text.contains("[workspace]"));

    // Nested directory named `config` inside `config/patch/` must still compute exact depth from config_root.
    let nested_dir = cfg_root.join("patch/config/gen");
    paths::write_atomic(&nested_dir.join("generator.toml"), "[dependencies]\n").unwrap();
    let nested_spec = compiler::resolve_project(nested_dir.parent().unwrap(), "gen").unwrap();
    let nested_portable = compiler::render_manifest(
        repo_root,
        &nested_spec,
        &meta,
        compiler::SdkTarget::Portable,
    )
    .unwrap();
    assert!(
        nested_portable
            .text
            .contains("path = \"../../../../../../sdk\""),
        "unexpected sdk path:\n{}",
        nested_portable.text
    );
}

#[test]
fn diagnostics_argument_splitting_and_path_normalization() {
    assert_eq!(
        diagnostics::split_args(r#"init --name "My mod" --id='a b' --description ''"#).unwrap(),
        ["init", "--name", "My mod", "--id=a b", "--description", ""]
    );
    assert!(diagnostics::split_args("build --mod 'unclosed").is_err());

    let mut report = json!({
        "data": {
            "summary": "Done.",
            "previewPath": r"\\?\C:\Mods\YMB\.ymb\build\output"
        }
    });
    diagnostics::attach(&mut report);
    assert_eq!(
        report["data"]["previewPath"],
        "C:/Mods/YMB/.ymb/build/output"
    );
    assert_eq!(report["diagnosticCounts"]["info"], 1);
}

#[test]
fn compiler_paths_avoid_windows_verbatim_and_max_path() {
    #[cfg(windows)]
    {
        use std::path::Path;
        assert_eq!(
            compiler::plain_path(Path::new(r"\\?\C:\Mods\YMB")),
            Path::new(r"C:\Mods\YMB")
        );
        assert_eq!(
            compiler::plain_path(Path::new(r"\\?\UNC\server\share\YMB")),
            Path::new(r"\\server\share\YMB")
        );
        let short_root = Path::new(r"\\?\C:\Mods\YMB");
        assert_eq!(
            compiler::cargo_target_dir(short_root),
            Path::new(r"C:\Mods\YMB\.ymb\target")
        );
        let deep_root = Path::new(
            r"\\?\C:\Users\Developer\Documents\VeryDeepFolder\AnotherNestedDirectory\Workshop\Mods\LongProjectName\YMB",
        );
        let target = compiler::cargo_target_dir(deep_root);
        assert!(
            target.to_string_lossy().len() <= 110,
            "deep target dir should be shortened: {}",
            target.display()
        );
        assert!(!target.to_string_lossy().starts_with(r"\\?\"));
    }
}

#[test]
fn doctor_json_diagnostics_envelope_preserves_info_and_hides_empty_errors() {
    let env = crate::ui::envelope_ok(
        "doctor",
        json!({
            "summary": "Checked 5 tracked files (0 problems).",
            "healthy": true,
            "errors": []
        }),
        12.0,
    );
    assert!(env.get("errors").is_none());
    assert_eq!(env["diagnosticCounts"]["info"], 1);
    assert_eq!(env["diagnostics"]["I1"]["count"], 1);
}

#[test]
fn engine_guards_untracked_markers_literal_reads_and_disjoint_three_way_merge() {
    let (_tmp, ctx) = setup_workspace();
    let mdir = ctx.mods.join("alpha/config");
    paths::write_atomic(
        &mdir.join("mod.yaml"),
        format!(
            "configVersion: {}\nid: alpha\nname: Alpha\n",
            metadata::CONFIG_VERSION
        ),
    )
    .unwrap();

    // 1. Untracked file with YMB marker header must fail with RecoveryError instead of backing up modded bytes
    let marked_ndf = ctx.game.join("GameData/Marked.ndf");
    let marked = state::marked_bytes(
        b"Unit is TEntity(Cost = 10)\n",
        "GameData/Marked.ndf",
        &[state::Contributor {
            mod_id: "old".into(),
            mod_name: None,
            patch_id: None,
            patch_name: None,
            generator_id: None,
        }],
        &ctx.root,
    )
    .unwrap();
    paths::write_atomic(&marked_ndf, marked).unwrap();
    paths::write_atomic(
        &mdir.join("patch/mark.patch.yaml"),
        "configVersion: 4\nid: mark\nname: Mark\ntargets:\n  - file: GameData/Marked.ndf\n    operations:\n      - op: modify\n        selector: { kind: field, by: path, value: Unit.Cost }\n        value: 20\n",
    )
    .unwrap();
    let err = commands::build(ctx.clone(), Selection::default(), "validate", false).unwrap_err();
    assert_eq!(err.category, "RecoveryError");
    fs::remove_file(&marked_ndf).unwrap();
    fs::remove_file(mdir.join("patch/mark.patch.yaml")).unwrap();

    // 2. readValues reads bare numeric definitions and protects `${...}` inside descriptions & read strings
    paths::write_atomic(
        &ctx.game.join("GameData/Vals.ndf"),
        "BaseLimit is 42\nNote is TNote\n(\n    Text = '${notATemplate}'\n)\n",
    )
    .unwrap();
    paths::write_atomic(
        &mdir.join("patch/reads.patch.yaml"),
        "configVersion: 4\nid: reads\nname: Reads\ndescription: \"${'Keep $' + '{literalDesc} untouched'}\"\nreadValues:\n  lim: { file: GameData/Vals.ndf, path: BaseLimit }\n  noteText: { file: GameData/Vals.ndf, path: Note.Text }\ntargets:\n  - file: GameData/Vals.ndf\n    operations:\n      - op: modify\n        selector: { kind: field, by: path, value: Note.Text }\n        value: { $string: '${lim}:${noteText}:${patch.description}' }\n",
    )
    .unwrap();
    let plan = commands::prepare(ctx.clone(), Selection::default()).unwrap();
    let built = engine::materialize(&plan, 0).unwrap();
    let out = built
        .outputs
        .get(&paths::key("GameData/Vals.ndf"))
        .unwrap()
        .content
        .as_ref()
        .unwrap()
        .text()
        .unwrap();
    assert!(out.contains("42:${notATemplate}:Keep ${literalDesc} untouched"));
    fs::remove_file(mdir.join("patch/reads.patch.yaml")).unwrap();

    // 3. Disjoint 3-way merge of two independent mods editing different fields without layering
    paths::write_atomic(
        &mdir.join("patch/speed.patch.yaml"),
        "configVersion: 4\nid: speed\nname: Speed\ntargets:\n  - file: GameData/Gameplay/Sample.ndf\n    operations:\n      - op: modify\n        selector: { kind: field, by: path, value: UnitA.Speed }\n        value: 55\n",
    )
    .unwrap();
    let bdir = ctx.mods.join("beta/config");
    paths::write_atomic(
        &bdir.join("mod.yaml"),
        "configVersion: 4\nid: beta\nname: Beta\n",
    )
    .unwrap();
    paths::write_atomic(
        &bdir.join("patch/range.patch.yaml"),
        "configVersion: 4\nid: range\nname: Range\ntargets:\n  - file: GameData/Gameplay/Sample.ndf\n    operations:\n      - op: modify\n        selector: { kind: field, by: path, value: UnitA.Range }\n        value: 333\n",
    )
    .unwrap();
    let plan = commands::prepare(ctx, Selection::default()).unwrap();
    let built = engine::materialize(&plan, 0).unwrap();
    let merged = built
        .outputs
        .get(&paths::key("GameData/Gameplay/Sample.ndf"))
        .unwrap()
        .content
        .as_ref()
        .unwrap()
        .text()
        .unwrap();
    assert!(merged.contains("Speed = 55"));
    assert!(merged.contains("Range = 333"));
}

#[test]
fn multi_mod_localisation_create_if_missing_merges_disjoint_and_rejects_same_token() {
    let (_tmp, ctx) = setup_workspace();
    for (id, tok, val) in [("alpha", "TOK_A", "Mod A"), ("beta", "TOK_B", "Mod B")] {
        let dir = ctx.mods.join(id).join("config");
        paths::write_atomic(
            &dir.join("mod.yaml"),
            format!("configVersion: 4\nid: {id}\nname: {id}\n"),
        )
        .unwrap();
        paths::write_atomic(
            &dir.join("patch/loc.patch.yaml"),
            format!(
                "configVersion: 4\nid: loc\nname: Loc\nlocalisation:\n  - file: GameData/Localisation/NewDict/INTERFACE.csv\n    createIfMissing: true\n    rows:\n      {tok}: \"{val}\"\n"
            ),
        )
        .unwrap();
    }
    let plan = commands::prepare(ctx.clone(), Selection::default()).unwrap();
    let built = engine::materialize(&plan, 0).unwrap();
    let csv = built
        .outputs
        .get(&paths::key("GameData/Localisation/NewDict/INTERFACE.csv"))
        .unwrap()
        .content
        .as_ref()
        .unwrap()
        .text()
        .unwrap();
    assert!(csv.contains("\"TOK_A\";\"Mod A\""));
    assert!(csv.contains("\"TOK_B\";\"Mod B\""));

    // Same token edited to different text by both mods must still conflict.
    paths::write_atomic(
        &ctx.mods.join("beta/config/patch/loc.patch.yaml"),
        "configVersion: 4\nid: loc\nname: Loc\nlocalisation:\n  - file: GameData/Localisation/NewDict/INTERFACE.csv\n    createIfMissing: true\n    rows:\n      TOK_A: \"Conflicting\"\n",
    )
    .unwrap();
    let plan = commands::prepare(ctx, Selection::default()).unwrap();
    let err = engine::materialize(&plan, 0).err().unwrap();
    assert_eq!(err.category, "ConflictError");
}

#[test]
fn transaction_committed_cleanup_multi_root_rollback_and_tamper_guards() {
    let (_tmp, ctx) = setup_workspace();
    let game_file = ctx.game.join("GameData/Gameplay/Sample.ndf");
    let orig_game = fs::read(&game_file).unwrap();
    let mod_owned = ctx.mods.join("demo/config/data.txt");
    paths::write_atomic(&mod_owned, "before-mod").unwrap();

    // 1. Multi-root + multi-write postimages rollback restores Game, State, and Mods.
    {
        let mut tx = Transaction::begin(&ctx, "sync").unwrap();
        tx.write(Root::Game, "GameData/Gameplay/Sample.ndf", b"step1")
            .unwrap();
        tx.write(Root::Game, "GameData/Gameplay/Sample.ndf", b"step2")
            .unwrap();
        tx.write(Root::Backups, "manifest.json", b"{}").unwrap();
        tx.write(Root::Mods, "demo/config/data.txt", b"after-mod")
            .unwrap();
        // Drop without commit -> crash simulation.
    }
    assert_eq!(fs::read(&game_file).unwrap(), b"step2");
    assert_eq!(fs::read(&mod_owned).unwrap(), b"after-mod");

    // External edit blocks rollback safely.
    fs::write(&game_file, b"external-tamper").unwrap();
    assert!(state::recover_pending(&ctx).is_err());
    // Restore expected postimage, then tamper snapshot -> still rejected.
    fs::write(&game_file, b"step2").unwrap();
    let snap_dir = ctx.journal.join("snapshots");
    let first_snap = fs::read_dir(&snap_dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved_snap = fs::read(&first_snap).unwrap();
    fs::write(&first_snap, b"corrupt-snap").unwrap();
    assert!(state::recover_pending(&ctx).is_err());
    fs::write(&first_snap, saved_snap).unwrap();

    // Valid rollback restores all three roots and removes the journal.
    assert!(state::recover_pending(&ctx).unwrap());
    assert_eq!(fs::read(&game_file).unwrap(), orig_game);
    assert_eq!(fs::read(&mod_owned).unwrap(), b"before-mod");
    assert!(!ctx.backups.join("manifest.json").exists());
    assert!(!ctx.journal.exists());

    // 2. Committed journal finishes cleanup (removes old preview backup & journal).
    let staged = ctx.work.join("staged");
    paths::write_atomic(&ctx.output.join("a.txt"), "old").unwrap();
    paths::write_atomic(&staged.join("a.txt"), "new").unwrap();
    {
        let mut tx = Transaction::begin(&ctx, "build").unwrap();
        tx.publish_preview(&staged).unwrap();
        // Simulate crash right after writing committed=true.
        let jpath = ctx.journal.join("transaction.json");
        let mut j: serde_json::Value = serde_json::from_slice(&fs::read(&jpath).unwrap()).unwrap();
        j["committed"] = json!(true);
        paths::write_atomic(&jpath, serde_json::to_vec(&j).unwrap()).unwrap();
    }
    assert!(state::recover_pending(&ctx).unwrap());
    assert!(!ctx.journal.exists());
    assert_eq!(fs::read_to_string(ctx.output.join("a.txt")).unwrap(), "new");
}

#[test]
fn plan_enforces_cycles_priority_inversion_cross_mod_deps_and_layering() {
    let (_tmp, ctx) = setup_workspace();
    let write_mod = |id: &str, extra: &str| {
        let dir = ctx.mods.join(id).join("config");
        paths::write_atomic(
            &dir.join("mod.yaml"),
            format!("configVersion: 4\nid: {id}\nname: {id}\n{extra}"),
        )
        .unwrap();
        dir
    };

    // 1. Mod dependency cycle
    write_mod("a", "buildAfter: [b]\n");
    write_mod("b", "buildAfter: [a]\n");
    assert_eq!(
        commands::prepare(ctx.clone(), Selection::default())
            .err()
            .unwrap()
            .category,
        "ConfigError"
    );

    // 2. Priority inversion (a priority 1 depends on b priority 10)
    write_mod("a", "priority: 1\nbuildAfter: [b]\n");
    write_mod("b", "priority: 10\n");
    assert_eq!(
        commands::prepare(ctx.clone(), Selection::default())
            .err()
            .unwrap()
            .category,
        "ConfigError"
    );

    // 3. Patch cycle & cross-mod dev-scope dep rejected under prod
    let a = write_mod("a", "priority: 10\nallowLayering: true\n");
    let b = write_mod("b", "priority: 5\n");
    paths::write_atomic(
        &a.join("patch/p1.patch.yaml"),
        "configVersion: 4\nid: p1\nname: P1\nbuildAfter: [p2]\ntargets:\n  - file: GameData/Gameplay/Sample.ndf\n    operations: [{op: modify, selector: {kind: field, by: path, value: UnitA.Speed}, value: 1}]\n",
    )
    .unwrap();
    paths::write_atomic(
        &a.join("patch/p2.patch.yaml"),
        "configVersion: 4\nid: p2\nname: P2\nbuildAfter: [p1]\ntargets:\n  - file: GameData/Gameplay/Sample.ndf\n    operations: [{op: modify, selector: {kind: field, by: path, value: UnitA.Range}, value: 2}]\n",
    )
    .unwrap();
    assert!(commands::prepare(ctx.clone(), Selection::default()).is_err());

    fs::remove_file(a.join("patch/p2.patch.yaml")).unwrap();
    paths::write_atomic(
        &b.join("patch/devp.patch.yaml"),
        "configVersion: 4\nid: devp\nname: DevP\nscope: dev\ntargets:\n  - file: GameData/Gameplay/Sample.ndf\n    operations: [{op: modify, selector: {kind: field, by: path, value: UnitA.Speed}, value: 5}]\n",
    )
    .unwrap();
    paths::write_atomic(
        &a.join("patch/p1.patch.yaml"),
        "configVersion: 4\nid: p1\nname: P1\nbuildAfter: ['b:devp']\ntargets:\n  - file: GameData/Gameplay/Sample.ndf\n    operations: [{op: modify, selector: {kind: field, by: path, value: UnitA.Speed}, value: 9}]\n",
    )
    .unwrap();
    assert!(commands::prepare(ctx.clone(), Selection::default()).is_err());

    // Under dev scope, cross-mod patch dep succeeds and establishes ordered_after / can_layer.
    let dev_sel = Selection {
        scope: "dev".into(),
        ..Default::default()
    };
    let plan = commands::prepare(ctx, dev_sel).unwrap();
    let idx_a = plan
        .projects
        .iter()
        .position(|p| p.config.id == "a")
        .unwrap();
    let idx_b = plan
        .projects
        .iter()
        .position(|p| p.config.id == "b")
        .unwrap();
    assert!(plan.ordered_after(idx_a, idx_b));
    assert!(plan.can_layer(idx_a, idx_b));
}

#[test]
fn file_ops_unicode_paths_expectations_and_replace_conflicts() {
    let (_tmp, ctx) = setup_workspace();
    // Turkish dotless i (U+0131, 2 UTF-8 bytes) uppercases to ASCII 'I' (1 byte).
    let uni_src = "GameData/G\u{0131}r/Unit.ndf";
    paths::write_atomic(&ctx.game.join(uni_src), "U is T(Speed = 1)\n").unwrap();
    let dir = ctx.mods.join("demo/config");
    paths::write_atomic(
        &dir.join("mod.yaml"),
        "configVersion: 4\nid: demo\nname: Demo\n",
    )
    .unwrap();
    paths::write_atomic(
        &dir.join("patch/files.patch.yaml"),
        "configVersion: 4\nid: files\nname: Files\nfiles:\n  - op: copy\n    source: { root: game, path: 'GameData/G\u{0131}r' }\n    destination: GameData/Copied\n    expect: { files: 1 }\n  - op: remove\n    target: GameData/AlreadyGone.ndf\n",
    )
    .unwrap();
    let plan = commands::prepare(ctx.clone(), Selection::default()).unwrap();
    let built = engine::materialize(&plan, 0).unwrap();
    assert!(
        built
            .outputs
            .contains_key(&paths::key("GameData/Copied/Unit.ndf"))
    );
    assert!(built.notices.iter().any(|n| n["code"] == "W10"));

    // config/replace/ conflicting with a declarative target in the same mod must fail.
    paths::write_atomic(
        &dir.join("replace/GameData/Copied/Unit.ndf"),
        "U is T(Speed = 9)\n",
    )
    .unwrap();
    let plan = commands::prepare(ctx, Selection::default()).unwrap();
    assert_eq!(
        engine::materialize(&plan, 0).err().unwrap().category,
        "ConflictError"
    );
}

#[test]
fn config_ci_merge_and_semver_prerelease() {
    let (_tmp, ctx) = setup_workspace();
    let dir = ctx.mods.join("Demo/config");
    paths::write_atomic(
        &dir.join("mod.yaml"),
        "configVersion: 4\nid: Demo\nname: Demo\nvariables:\n  v: 1\n",
    )
    .unwrap();
    paths::write_atomic(
        &dir.join("patch/p.patch.yaml"),
        "configVersion: 4\nid: P1\nname: P1\ntargets:\n  - file: GameData/Gameplay/Sample.ndf\n    operations: [{op: modify, selector: {kind: field, by: path, value: UnitA.Speed}, value: '${v}'}]\n",
    )
    .unwrap();
    paths::write_atomic(
        &ctx.root.join("ymb.yaml"),
        "configVersion: 4\nmods:\n  demo:\n    ignoreUnknownPatches: true\n    variables:\n      v: 10\n    patches:\n      p1:\n        variables: { x: 1 }\n      stale:\n        enabled: false\n",
    )
    .unwrap();
    paths::write_atomic(
        &ctx.root.join(".ymb/config.yaml"),
        "configVersion: 4\nmods:\n  DEMO:\n    variables:\n      v: 77\n    patches:\n      P1:\n        variables: { y: 2 }\n",
    )
    .unwrap();

    let resolved = Context::resolve(Some(&ctx.root)).unwrap();
    let plan = commands::prepare(resolved, Selection::default()).unwrap();
    let warns = plan.override_warnings();
    assert!(warns.iter().any(|w| w["code"] == "W3"));
    let built = engine::materialize(&plan, 0).unwrap();
    let out = built
        .outputs
        .get(&paths::key("GameData/Gameplay/Sample.ndf"))
        .unwrap()
        .content
        .as_ref()
        .unwrap()
        .text()
        .unwrap();
    assert!(out.contains("Speed = 77"));

    // SemVer prerelease matching including Op::Greater & large numbers (no overflow).
    let gt = semver::VersionReq::parse(">1.2").unwrap();
    assert!(config::version_matches(
        &gt,
        &semver::Version::parse("1.3.0-alpha.1").unwrap(),
        true
    ));
    assert!(!config::version_matches(
        &gt,
        &semver::Version::parse("1.2.9-alpha.1").unwrap(),
        true
    ));
    let huge = semver::VersionReq::parse(&format!(">{}", u64::MAX)).unwrap();
    assert!(!config::version_matches(
        &huge,
        &semver::Version::parse("1.0.0-alpha.1").unwrap(),
        true
    ));
    assert!(
        config::check_requirement(
            ">=99.0.0",
            std::path::Path::new("mod.yaml"),
            Some(metadata::VERSION),
        )
        .is_ok()
    );
    assert!(config::check_requirement(">=99.0.0", std::path::Path::new("mod.yaml"), None).is_err());
}

#[test]
fn schema_v4_dynamic_configs_builtins_and_list_metadata() {
    let (_tmp, ctx) = setup_workspace();
    paths::write_atomic(
        &ctx.game.join("GameData/Gameplay/Info.ndf"),
        "Info is TInfo\n(\n    Label = 'old'\n)\n",
    )
    .unwrap();
    paths::write_atomic(
        &ctx.root.join("ymb.yaml"),
        r#"configVersion: 4

paths:
  baseSources: ["${baseDir}", "${baseDir}.zip"]

settings:
  cache:
    maxEntries: "${envCache}"

mods:
  alpha:
    enabled: "${modEnabled}"
    priority: "${customPrio}"
    allowLayering: "${modEnabled}"

variables:
  baseDir: base
  envCache: 64
  modEnabled: true
  customPrio: 15
"#,
    )
    .unwrap();

    let resolved = Context::resolve(Some(&ctx.root)).unwrap();
    assert_eq!(resolved.config.paths.base_sources, vec!["base", "base.zip"]);
    assert_eq!(resolved.config.settings.cache.max_entries, 64);
    assert_eq!(resolved.config.mods["alpha"].priority, Some(15));
    assert_eq!(resolved.config.mods["alpha"].allow_layering, Some(true));

    let mdir = resolved.mods.join("Alpha/config");
    paths::write_atomic(
        &mdir.join("mod.yaml"),
        format!(
            r#"configVersion: {}

id: alpha
name: "Alpha ${{tag}}"
version: "2.9.1"
description: "Desc for ${{mod.name}} v${{mod.version}}"
repository: https://github.com/example/Alpha
ymbVersion: "${{ymbRange}}"

enabled: "${{flag}}"
priority: "${{prio}}"

release:
  url: "${{mod.repository}}/releases/download/${{majorMinor(mod.version)}}/Alpha-config.zip"
  dependencies:
    - url: "${{mod.repository}}/releases/download/${{majorMinor(mod.version)}}/Dep-config.zip"
      required: true

variables:
  tag: Mod
  ymbRange: ">=3.1.0, <4"
  flag: true
  prio: 5
"#,
            metadata::CONFIG_VERSION
        ),
    )
    .unwrap();
    paths::write_atomic(
        &mdir.join("patch/dyn.patch.yaml"),
        format!(
            r#"configVersion: {}

id: dyn
name: "${{mod.name}} Dynamic"
description: "For ${{mod.id}} ${{mod.version}} on YMB ${{ymb.version}}"

enabled: "${{flag}}"

targets:
  - file: GameData/Gameplay/Info.ndf
    operations:
      - op: modify
        selector: {{ kind: field, by: path, value: Info.Label }}
        value: {{ $string: "${{mod.folder}}|${{mod.version}}|${{ymb.version}}|${{patch.name}}|${{config.mod.id}}" }}
"#,
            metadata::CONFIG_VERSION
        ),
    )
    .unwrap();

    let projects = config::discover(&resolved).unwrap();
    assert_eq!(projects.len(), 1);
    let mod_cfg = &projects[0].config;
    assert_eq!(mod_cfg.name, "Alpha Mod");
    assert_eq!(mod_cfg.version, "2.9.1");
    assert_eq!(mod_cfg.description, "Desc for Alpha Mod v2.9.1");
    assert_eq!(
        mod_cfg.release.url.as_deref(),
        Some("https://github.com/example/Alpha/releases/download/2.9/Alpha-config.zip")
    );
    assert_eq!(
        mod_cfg.release.dependencies[0].url,
        "https://github.com/example/Alpha/releases/download/2.9/Dep-config.zip"
    );
    assert_eq!(projects[0].patches[0].config.scope, "prod");
    assert_eq!(projects[0].patches[0].config.name, "Alpha Mod Dynamic");
    assert_eq!(
        projects[0].patches[0].config.description,
        format!("For alpha 2.9.1 on YMB {}", metadata::VERSION)
    );

    // Standalone mod config resolution (used by Deploy-<Mod>.exe) matches workspace resolution.
    let standalone = config::load_resolved_mod_config(&mdir.join("mod.yaml"), None).unwrap();
    assert_eq!(standalone.release.url, mod_cfg.release.url);
    assert_eq!(standalone.ymb_version, mod_cfg.ymb_version);

    // `list --json` exports resolved mod metadata for release automation.
    let listed = commands::list(resolved.clone(), Selection::default()).unwrap();
    let p0 = &listed["projects"][0];
    assert_eq!(p0["version"], "2.9.1");
    assert_eq!(p0["description"], "Desc for Alpha Mod v2.9.1");
    assert_eq!(p0["repository"], "https://github.com/example/Alpha");
    assert_eq!(p0["ymbVersion"], ">=3.1.0, <4");
    assert_eq!(p0["allowLayering"], true);
    assert_eq!(p0["priority"], 15);

    // Build materializes target with all structured built-in namespaces.
    commands::build(resolved.clone(), Selection::default(), "build", false).unwrap();
    let out = fs::read_to_string(resolved.output.join("GameData/Gameplay/Info.ndf")).unwrap();
    assert!(out.contains(&format!(
        "Game|2.9.1|{}|Alpha Mod Dynamic|alpha",
        metadata::VERSION
    )));
}

#[test]
fn schema_v4_rejects_legacy_version_cycles_and_reserved_namespaces() {
    let (_tmp, ctx) = setup_workspace();

    // 1. Legacy integer `version: 3` without `configVersion` emits a clear migration diagnostic.
    paths::write_atomic(&ctx.root.join("ymb.yaml"), "version: 3\n").unwrap();
    let err = Context::resolve(Some(&ctx.root)).unwrap_err();
    assert_eq!(err.category, "ConfigError");
    assert!(
        err.reason.contains("configVersion: 4"),
        "unexpected reason: {}",
        err.reason
    );

    // Restore valid workspace config.
    paths::write_atomic(&ctx.root.join("ymb.yaml"), "configVersion: 4\n").unwrap();
    let ctx = Context::resolve(Some(&ctx.root)).unwrap();

    // 2. Direct & indirect circular dynamic config references are rejected cleanly.
    let mdir = ctx.mods.join("cyc/config");
    paths::write_atomic(
        &mdir.join("mod.yaml"),
        "configVersion: 4\nid: cyc\nname: Cyc\nversion: \"${mod.version}\"\n",
    )
    .unwrap();
    let err = config::discover(&ctx).unwrap_err();
    assert_eq!(err.category, "ConfigError");
    assert!(
        err.reason.contains("Circular"),
        "unexpected cycle error: {}",
        err.reason
    );

    paths::write_atomic(
        &mdir.join("mod.yaml"),
        "configVersion: 4\nid: cyc\nname: Cyc\nversion: \"${v}\"\nvariables:\n  v: \"${mod.version}\"\n",
    )
    .unwrap();
    let err = config::discover(&ctx).unwrap_err();
    assert_eq!(err.category, "ConfigError");
    assert!(
        err.reason.contains("Circular"),
        "unexpected indirect cycle error: {}",
        err.reason
    );

    // 3. Reserved built-in namespaces (`ymb`, `mod`, `patch`, `config`) are rejected in `variables` & `readValues`.
    for ns in ["ymb", "mod", "patch", "config"] {
        paths::write_atomic(
            &mdir.join("mod.yaml"),
            format!("configVersion: 4\nid: cyc\nname: Cyc\nvariables:\n  {ns}: 1\n"),
        )
        .unwrap();
        let err = config::discover(&ctx).unwrap_err();
        assert_eq!(err.category, "ConfigError", "namespace {ns} should fail");
    }

    paths::write_atomic(
        &mdir.join("mod.yaml"),
        "configVersion: 4\nid: cyc\nname: Cyc\nreadValues:\n  mod: { file: GameData/Gameplay/Sample.ndf, path: UnitA.Speed }\n",
    )
    .unwrap();
    let err = config::discover(&ctx).unwrap_err();
    assert_eq!(err.category, "ConfigError");
}

#[test]
fn pe32_plus_static_crt_verification_msvc_vs_gnullvm() {
    fn synthetic_pe(dlls: &[&str]) -> Vec<u8> {
        let mut buf = vec![0u8; 0x400];
        buf[0..2].copy_from_slice(b"MZ");
        let pe = 0x80usize;
        buf[0x3C..0x40].copy_from_slice(&(pe as u32).to_le_bytes());
        buf[pe..pe + 4].copy_from_slice(b"PE\0\0");
        buf[pe + 6..pe + 8].copy_from_slice(&1u16.to_le_bytes()); // 1 section
        let opt_size = 0xF0u16;
        buf[pe + 20..pe + 22].copy_from_slice(&opt_size.to_le_bytes());
        let opt = pe + 24;
        buf[opt..opt + 2].copy_from_slice(&0x20Bu16.to_le_bytes()); // PE32+
        let import_rva = 0x1000u32;
        buf[opt + 120..opt + 124].copy_from_slice(&import_rva.to_le_bytes());
        // Single section: VA=0x1000, VSize=0x200, RawSize=0x200, RawPtr=0x200
        let sec = opt + opt_size as usize;
        buf[sec + 8..sec + 12].copy_from_slice(&0x200u32.to_le_bytes());
        buf[sec + 12..sec + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        buf[sec + 16..sec + 20].copy_from_slice(&0x200u32.to_le_bytes());
        buf[sec + 20..sec + 24].copy_from_slice(&0x200u32.to_le_bytes());
        // Import descriptors at file offset 0x200 (20 bytes each + null terminator), names at 0x280
        let mut name_off = 0x280usize;
        for (i, dll) in dlls.iter().enumerate() {
            let desc = 0x200 + i * 20;
            let name_rva = (0x1000 + (name_off - 0x200)) as u32;
            buf[desc + 12..desc + 16].copy_from_slice(&name_rva.to_le_bytes());
            buf[name_off..name_off + dll.len()].copy_from_slice(dll.as_bytes());
            buf[name_off + dll.len()] = 0;
            name_off += dll.len() + 1;
        }
        buf
    }

    let tmp = tempfile::tempdir().unwrap();
    let ucrt_exe = tmp.path().join("gnullvm.exe");
    paths::write_atomic(&ucrt_exe, synthetic_pe(&["KERNEL32.dll", "ucrtbase.dll"])).unwrap();
    assert!(release::verify_static_imports(&ucrt_exe, false).is_err());
    assert_eq!(
        release::verify_static_imports(&ucrt_exe, true).unwrap(),
        vec!["KERNEL32.dll", "ucrtbase.dll"]
    );

    let vc_exe = tmp.path().join("dynamic.exe");
    paths::write_atomic(&vc_exe, synthetic_pe(&["KERNEL32.dll", "VCRUNTIME140.dll"])).unwrap();
    assert!(release::verify_static_imports(&vc_exe, false).is_err());
    assert!(release::verify_static_imports(&vc_exe, true).is_err());
}

#[test]
fn docs_local_markdown_links_resolve() {
    use std::path::{Path, PathBuf};

    fn slug(heading: &str) -> String {
        let mut out = String::new();
        for ch in heading.trim().chars() {
            let lower = ch.to_ascii_lowercase();
            if lower.is_ascii_alphanumeric() || lower == '-' || lower == '_' {
                out.push(lower);
            } else if lower == ' ' {
                out.push('-');
            }
        }
        out
    }

    fn collect_md(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect_md(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("md") {
                out.push(path);
            }
        }
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = vec![root.join("README.md")];
    collect_md(&root.join("docs"), &mut files);

    let mut anchors: std::collections::HashMap<PathBuf, std::collections::HashSet<String>> =
        std::collections::HashMap::new();
    for file in &files {
        let content = fs::read_to_string(file).unwrap();
        let mut seen = std::collections::HashSet::new();
        let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        let mut in_fence = false;
        for line in content.lines() {
            if line.trim_start().starts_with("```") {
                in_fence = !in_fence;
                continue;
            }
            if !in_fence && let Some(rest) = line.strip_prefix('#') {
                let title = rest.trim_start_matches('#');
                if title.starts_with(' ') {
                    let base = slug(title);
                    let n = counts.entry(base.clone()).or_insert(0);
                    seen.insert(if *n == 0 { base } else { format!("{base}-{n}") });
                    *n += 1;
                }
            }
        }
        anchors.insert(fs::canonicalize(file).unwrap(), seen);
    }

    let mut broken = Vec::new();
    for file in &files {
        let content = fs::read_to_string(file).unwrap();
        let base_dir = file.parent().unwrap();
        let mut in_fence = false;
        for (idx, line) in content.lines().enumerate() {
            if line.trim_start().starts_with("```") {
                in_fence = !in_fence;
                continue;
            }
            if in_fence {
                continue;
            }
            let bytes = line.as_bytes();
            let mut in_code = false;
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'`' {
                    in_code = !in_code;
                    i += 1;
                    continue;
                }
                if !in_code && bytes[i] == b']' && bytes.get(i + 1) == Some(&b'(') {
                    let start = i + 2;
                    if let Some(end_rel) = line[start..].find(')') {
                        let raw = line[start..start + end_rel].trim();
                        let target = raw.split_whitespace().next().unwrap_or("");
                        if !target.is_empty()
                            && !target.starts_with("http://")
                            && !target.starts_with("https://")
                            && !target.starts_with("mailto:")
                        {
                            let (rel, frag) = match target.split_once('#') {
                                Some((p, f)) => (p, Some(f)),
                                None => (target, None),
                            };
                            let resolved = if rel.is_empty() {
                                file.clone()
                            } else {
                                base_dir.join(rel)
                            };
                            if !resolved.exists() {
                                broken.push(format!(
                                    "{}:{}: missing {target}",
                                    file.display(),
                                    idx + 1
                                ));
                            } else if let Some(frag) = frag
                                && resolved.extension().and_then(|e| e.to_str()) == Some("md")
                                && let Ok(canon) = fs::canonicalize(&resolved)
                                && let Some(set) = anchors.get(&canon)
                                && !set.contains(frag)
                            {
                                broken.push(format!(
                                    "{}:{}: missing anchor #{frag} in {target}",
                                    file.display(),
                                    idx + 1
                                ));
                            }
                        }
                        i = start + end_rel + 1;
                        continue;
                    }
                }
                i += 1;
            }
        }
    }
    assert!(
        broken.is_empty(),
        "Broken doc links:\n{}",
        broken.join("\n")
    );
}
