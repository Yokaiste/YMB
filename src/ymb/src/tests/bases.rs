use std::{io::Write, path::Path};

use super::{Context, FindOptions, Selection, commands, engine, fs, paths, setup_workspace, state};
use crate::inputs;

const FILE: &str = "GameData/Gameplay/Sample.ndf";
const OTHER: &str = "CommonData/Support.ndf";
const SAMPLE: &str = "UnitA is TUnit\n(\n    Speed = 17\n)\n";

fn zip(path: &Path, files: &[(&str, &str)]) {
    let mut writer = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, text) in files {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(text.as_bytes()).unwrap();
    }
    writer.finish().unwrap();
}

fn patch(ctx: &Context) {
    let dir = ctx.mods.join("demo/config");
    paths::write_atomic(
        &dir.join("mod.yaml"),
        "configVersion: 4\nid: demo\nname: Demo\n",
    )
    .unwrap();
    paths::write_atomic(
        &dir.join("patch/demo.patch.yaml"),
        r#"configVersion: 4
id: edit
name: Edit
readValues:
  speed: { file: CommonData/Support.ndf, path: Limit }
targets:
  - file: GameData/Gameplay/Sample.ndf
    expect: { referenced: [UnitA] }
    operations:
      - op: modify
        selector: { kind: field, by: path, value: UnitA.Speed }
        value: ${speed}
"#,
    )
    .unwrap();
}

fn read(ctx: &Context, target: &str) -> String {
    let file = inputs::lookup(ctx, target, None).unwrap().unwrap();
    String::from_utf8(file.file.read_limited(1 << 20).unwrap()).unwrap()
}

#[test]
fn live_then_nested_folder_then_zip_and_no_fallback_on_invalid_live_files() {
    let (_tmp, ctx) = setup_workspace();
    let live = ctx.game.join(FILE);
    let direct = ctx.game.join("base").join(FILE);
    let nested = ctx.game.join("base/version/content").join(FILE);
    paths::write_atomic(&direct, "Flat").unwrap();
    paths::write_atomic(&nested, "Nested").unwrap();
    zip(
        &ctx.game.join("base.zip"),
        &[
            (&format!("package/{FILE}"), "From archive"),
            ("package/inner/COMMONDATA/Support.ndf", "Other"),
        ],
    );
    assert!(read(&ctx, FILE).contains("Speed = 10"));
    fs::remove_file(&live).unwrap();
    assert_eq!(read(&ctx, FILE), "Flat");
    fs::remove_file(direct).unwrap();
    assert_eq!(read(&ctx, FILE), "Nested");
    fs::remove_file(nested).unwrap();
    assert_eq!(read(&ctx, FILE), "From archive");
    assert_eq!(read(&ctx, OTHER), "Other");
    fs::create_dir(&live).unwrap();
    assert!(inputs::lookup(&ctx, FILE, None).is_err());
}

#[test]
fn custom_sources_are_ordered_deduplicated_and_individually_searchable() {
    let (_tmp, ctx) = setup_workspace();
    fs::remove_file(ctx.game.join(FILE)).unwrap();
    let folder = ctx.game.join("Content 版本");
    paths::write_atomic(&folder.join("nested").join(FILE), "Second").unwrap();
    paths::write_atomic(&folder.join("nested/GameData/Gameplay/Next.ndf"), "Next").unwrap();
    zip(
        &ctx.game.join("one.zip"),
        &[(&format!("files/{FILE}"), SAMPLE)],
    );
    zip(&ctx.game.join("two.zip"), &[(OTHER, "Limit is 42")]);
    paths::write_atomic(
        &ctx.config_path,
        serde_json::json!({
            "configVersion":4,"paths":{"baseSources":["missing", "one.zip",folder,"two.zip","two.zip"]}
        })
        .to_string(),
    )
    .unwrap();
    let ctx = Context::resolve(Some(&ctx.root)).unwrap();
    assert_eq!(read(&ctx, FILE), SAMPLE);
    assert_eq!(read(&ctx, OTHER), "Limit is 42");
    assert_eq!(
        inputs::files(&ctx, &state::Manifest::default(), "GameData/Gameplay")
            .unwrap()
            .len(),
        2
    );
    for file in [FILE, "Sample.ndf"] {
        let res = commands::find(
            ctx.clone(),
            Selection::default(),
            FindOptions {
                files: vec![file.to_owned()],
                name: Some("UnitA".into()),
                limit: 2,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(res["totalMatches"], 1);
    }
    paths::write_atomic(
        &ctx.config_path,
        "configVersion: 4\npaths:\n  baseSources: []\n",
    )
    .unwrap();
    let ctx = Context::resolve(Some(&ctx.root)).unwrap();
    assert!(inputs::lookup(&ctx, FILE, None).unwrap().is_none());
}

#[test]
fn zip_only_build_sync_rebuild_and_restore_sparsity() {
    let (_tmp, ctx) = setup_workspace();
    patch(&ctx);
    let live = ctx.game.join(FILE);
    fs::remove_file(&live).unwrap();
    let archive = ctx.game.join("base.zip");
    zip(
        &archive,
        &[
            (&format!("deep/folder/{FILE}"), SAMPLE),
            (OTHER, "Limit is 39\nExample is T(Choice = ~/UnitA)\n"),
            ("GameData/Other.ndf", "Unchanged is 1\n"),
        ],
    );
    let hash = paths::hash_file(&archive).unwrap();
    let sel = Selection {
        yes: true,
        require_all: true,
        ..Default::default()
    };
    commands::build(ctx.clone(), sel.clone(), "build", false).unwrap();
    assert!(!live.exists());
    assert!(
        fs::read_to_string(ctx.output.join(FILE))
            .unwrap()
            .contains("Speed = 39")
    );
    commands::build(ctx.clone(), sel.clone(), "sync", false).unwrap();
    let report = commands::build(ctx.clone(), sel.clone(), "sync", false).unwrap();
    assert_eq!(report["changedFiles"], 0);
    let saved = state::Manifest::load(&ctx).unwrap();
    assert_eq!(saved.entries.len(), 1);
    assert!(!saved.entries[0].original_exists);
    assert!(!ctx.game.join(OTHER).exists());
    assert!(!ctx.game.join("GameData/Other.ndf").exists());
    assert!(fs::read_to_string(&live).unwrap().contains("Speed = 39"));
    commands::restore(ctx, sel).unwrap();
    assert!(!live.exists());
    assert_eq!(paths::hash_file(&archive).unwrap(), hash);
}

#[test]
fn missing_recovery_backup_uses_only_matching_bytes_across_all_roots() {
    let (_tmp, ctx) = setup_workspace();
    patch(&ctx);
    let live = ctx.game.join(FILE);
    let original = fs::read_to_string(&live).unwrap();
    paths::write_atomic(
        &ctx.game.join(OTHER),
        "Limit is 30\nExample is T(Choice = ~/UnitA)\n",
    )
    .unwrap();
    paths::write_atomic(&ctx.game.join("base").join(FILE), "Wrong version").unwrap();
    let sel = Selection {
        yes: true,
        ..Default::default()
    };
    commands::build(ctx.clone(), sel.clone(), "sync", false).unwrap();
    let saved = state::Manifest::load(&ctx).unwrap();
    fs::remove_file(
        ctx.backups
            .join("originals")
            .join(&saved.entries[0].backup_file_name),
    )
    .unwrap();
    let changed = fs::read(&live).unwrap();
    assert!(commands::restore(ctx.clone(), sel.clone()).is_err());
    assert_eq!(fs::read(&live).unwrap(), changed);
    zip(
        &ctx.game.join("base.zip"),
        &[(&format!("previous/{FILE}"), &original)],
    );
    let ctx = Context::resolve(Some(&ctx.root)).unwrap();
    commands::restore(ctx, sel).unwrap();
    assert_eq!(fs::read_to_string(&live).unwrap(), original);
}

#[test]
fn invalid_or_unsafe_archives_are_not_consulted_for_live_targets() {
    for entry in ["../GameData/Bad.ndf", "GameData/../Bad.ndf"] {
        let (_tmp, ctx) = setup_workspace();
        zip(&ctx.game.join("base.zip"), &[(entry, "Bad")]);
        assert!(read(&ctx, FILE).contains("Speed = 10"));
        assert!(inputs::lookup(&ctx, OTHER, None).is_err());
        assert!(!ctx.game.join("Bad.ndf").exists());
    }
    // Unrelated metadata outside GameData/ and CommonData/ must not reject valid entries.
    let (_tmp, ctx) = setup_workspace();
    zip(
        &ctx.game.join("base.zip"),
        &[
            ("README.", "ignore"),
            ("notes/a:b", "ignore"),
            (OTHER, "Ok"),
        ],
    );
    assert_eq!(read(&ctx, OTHER), "Ok");
}

#[test]
fn zip_lookup_orders_wrappers_and_limits_reads_before_staging() {
    let (_tmp, ctx) = setup_workspace();
    zip(
        &ctx.game.join("base.zip"),
        &[
            ("z/CommonData/Support.ndf", "Last"),
            ("a/inner/CommonData/Support.ndf", "Deep"),
            ("b/CommonData/Support.ndf", "First"),
        ],
    );
    let file = ctx.bases.lookup(OTHER).unwrap().unwrap();
    assert_eq!(
        file.read_limited(4).unwrap_err().code.as_deref(),
        Some("E9")
    );
    assert_eq!(file.read_limited(5).unwrap(), b"First");
    let hash = ymb_sdk::hash("Deep");
    let backup = ctx
        .bases
        .lookup_matching_by(OTHER, |h| h == hash)
        .unwrap()
        .unwrap();
    assert_eq!(fs::read(&backup).unwrap(), b"Deep");
    assert_eq!(file.read_limited(5).unwrap(), b"First");
    drop(ctx);
    assert!(!backup.exists());
}

#[test]
fn ambiguous_zip_names_are_rejected_even_after_normalization() {
    for duplicate in ["commondata/support.ndf", "CommonData/./Support.ndf"] {
        let (_tmp, ctx) = setup_workspace();
        zip(
            &ctx.game.join("base.zip"),
            &[(OTHER, "A"), (duplicate, "B")],
        );
        assert!(ctx.bases.lookup(OTHER).is_err());
    }
}

#[test]
fn folder_index_finds_new_files_without_caching_tree_contents() {
    let (_tmp, ctx) = setup_workspace();
    let data = ctx.game.join("base/subtree/CommonData");
    fs::create_dir_all(&data).unwrap();
    assert!(ctx.bases.lookup(OTHER).unwrap().is_none());
    paths::write_atomic(&data.join("Support.ndf"), "Added").unwrap();
    assert_eq!(read(&ctx, OTHER), "Added");
    assert_eq!(
        inputs::files(&ctx, &state::Manifest::default(), "CommonData")
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn find_matches_mixed_case_fields_and_skips_hidden_copies() {
    let (_tmp, ctx) = setup_workspace();
    zip(
        &ctx.game.join("base.zip"),
        &[(FILE, SAMPLE), (OTHER, SAMPLE)],
    );
    let report = commands::find(
        ctx,
        Selection::default(),
        FindOptions {
            query: Some("uNiT".into()),
            name: Some("UnItA".into()),
            type_name: Some("tUNIT".into()),
            field: Some("sPeEd = 17".into()),
            limit: 5,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(report["searchedFiles"], 2);
    assert_eq!(report["totalMatches"], 1);
    assert_eq!(report["matches"][0]["file"], OTHER);
}

#[test]
fn changed_owned_files_keep_the_first_observed_digest() {
    let (_tmp, ctx) = setup_workspace();
    patch(&ctx);
    let file = ctx.mods.join("demo/config/.ymb/data");
    let plan = commands::prepare(ctx, Selection::default()).unwrap();
    let mut built = engine::Materialized::new(&plan).unwrap();
    assert!(built.owned_read(&file).unwrap().is_none());
    paths::write_atomic(&file, "external edit").unwrap();
    assert!(built.owned_read(&file).is_err());
    assert_eq!(built.owned_originals.values().next().unwrap().1, None);
}

#[test]
fn unchanged_vanilla_copies_do_not_become_live_overrides() {
    let (_tmp, ctx) = setup_workspace();
    let dir = ctx.mods.join("demo/config");
    paths::write_atomic(
        &dir.join("mod.yaml"),
        "configVersion: 4\nid: demo\nname: Demo\n",
    )
    .unwrap();
    paths::write_atomic(&dir.join("replace").join(OTHER), "Original is 1\n").unwrap();
    paths::write_atomic(&ctx.game.join("base").join(OTHER), "Original is 1\n").unwrap();
    let plan = commands::prepare(ctx.clone(), Selection::default()).unwrap();
    let built = engine::materialize(&plan, 0).unwrap();
    assert!(!built.outputs.contains_key(&paths::key(OTHER)));
    assert!(!ctx.game.join(OTHER).exists());
}

#[test]
fn invalid_base_sources_cannot_overlap_live_data_or_cleanup_paths() {
    let (_tmp, ctx) = setup_workspace();
    for path in [
        "",
        ".",
        "GameData",
        "CommonData/child",
        "YMB/.ymb/build/protected",
    ] {
        paths::write_atomic(
            &ctx.config_path,
            serde_json::json!({
                "configVersion":4,"paths":{"baseSources":[path]}
            })
            .to_string(),
        )
        .unwrap();
        assert!(Context::resolve(Some(&ctx.root)).is_err(), "{path}");
    }
}

#[test]
fn authorized_layer_still_cannot_overwrite_foreign_generated_regions() {
    use ymb_sdk::{protocol::ContentKind, text::generated};
    let (_tmp, ctx) = setup_workspace();
    patch(&ctx);
    let plan = commands::prepare(ctx, Selection::default()).unwrap();
    let mut built = engine::Materialized::new(&plan).unwrap();
    let out = |value: &str| {
        let region = generated::render("a", &[value.into()], None, Some("owner-a")).unwrap();
        engine::Output {
            target: FILE.into(),
            content: Some(built.store.put(region, ContentKind::Text).unwrap()),
            contributors: vec![],
            source_type: "generator".into(),
            preserve: false,
        }
    };
    let prev = out("A is 1");
    let next = out("A is 2");
    let hash = prev.content.as_ref().unwrap().hash.clone();
    built
        .combine(prev, 0, engine::Observed::Unobserved, &[])
        .unwrap();
    assert!(
        built
            .combine(
                next,
                0,
                engine::Observed::Present(&hash),
                &["owner-b".into()]
            )
            .is_err()
    );
}
