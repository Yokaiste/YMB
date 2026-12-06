use super::*;

#[test]
fn doctor_reports_external_edits_and_pending_recovery_without_writing() {
    let w = Workspace::new();
    w.project("a", json!({}));
    w.field("a", "main", "A.X", 4);
    w.run("sync");
    paths::write_atomic(&w.context.game.join("GameData/A.ndf"), "external").unwrap();
    let transaction = Transaction::begin(&w.context, "interrupted").unwrap();
    let result = commands::inspect(w.context.clone(), Selection::default(), "doctor").unwrap();
    let errors = result["errors"].as_array().unwrap();
    assert!(errors.iter().any(|error| error["code"] == "E12"));
    assert!(errors.iter().any(|error| error["code"] == "E11"));
    assert_eq!(result["trackedFiles"]["GameData/A.ndf"], "changed");
    assert_eq!(w.game(), "external");
    assert!(w.context.journal.exists());
    transaction.rollback().unwrap();
}

#[test]
fn sync_is_idempotent_and_recovery_is_byte_exact() {
    let w = Workspace::new();
    w.project("one", json!({}));
    w.field("one", "main", "A.X", 4);
    assert_eq!(w.run("sync")["changedFiles"], 1);
    let synced = w.game();
    assert!(synced.contains("X = 4"));
    assert_eq!(
        fs::read_to_string(w.context.output.join("GameData/A.ndf")).unwrap(),
        synced
    );
    assert_eq!(w.run("sync")["changedFiles"], 0);
    assert_eq!(w.game(), synced);
    let original = Manifest::load(&w.context).unwrap().entries.remove(0);
    let saved = w
        .context
        .state
        .join("originals")
        .join(original.backup_file_name);
    let extra = w.context.state.join("originals/manual-backup.bin");
    paths::write_atomic(&extra, "manual backup").unwrap();
    commands::recover(w.context.clone(), Selection::default()).unwrap();
    assert_eq!(w.game(), SOURCE);
    assert!(Manifest::load(&w.context).unwrap().entries.is_empty());
    assert!(!saved.exists());
    assert_eq!(fs::read_to_string(extra).unwrap(), "manual backup");
}

#[test]
fn an_empty_manifest_cannot_discard_a_saved_original() {
    let w = Workspace::new();
    w.project("one", json!({}));
    w.field("one", "main", "A.X", 4);
    w.run("sync");
    let live = w.game();
    let path = w.context.state.join("manifest.json");
    let intact = fs::read(&path).unwrap();
    let original =
        state::original_backup(&w.context, &Manifest::load(&w.context).unwrap().entries[0])
            .unwrap();
    paths::write_atomic(&path, br#"{"version":1,"entries":[]}"#).unwrap();
    let check = commands::inspect(w.context.clone(), Selection::default(), "doctor").unwrap();
    assert_eq!(check["errors"][0]["code"], "E11");
    assert!(commands::recover(w.context.clone(), Selection::default()).is_err());
    for dry_run in [true, false] {
        let selection = Selection {
            dry_run,
            ..Default::default()
        };
        assert!(commands::cleanup(w.context.clone(), selection, true).is_err());
        assert_eq!(fs::read_to_string(&original).unwrap(), SOURCE);
        assert_eq!(w.game(), live);
    }
    paths::write_atomic(&path, b"{}").unwrap();
    assert!(Manifest::load(&w.context).is_err());
    let mut no_owners: Value = serde_json::from_slice(&intact).unwrap();
    no_owners["entries"][0]["contributors"] = json!([]);
    paths::write_atomic(&path, serde_json::to_vec(&no_owners).unwrap()).unwrap();
    assert!(commands::recover(w.context.clone(), Selection::default()).is_err());
    assert_eq!(w.game(), live);
    paths::write_atomic(&path, intact).unwrap();
    commands::recover(w.context.clone(), Selection::default()).unwrap();
    assert_eq!(w.game(), SOURCE);
}

#[test]
fn full_cleanup_preserves_personal_files_in_the_recovery_folder() {
    let w = Workspace::new();
    w.project("one", json!({}));
    w.field("one", "main", "A.X", 4);
    w.run("sync");
    commands::recover(w.context.clone(), Selection::default()).unwrap();
    let cached = w.context.cache.join("keep-until-cleanup");
    paths::write_atomic(&cached, "cache").unwrap();
    for name in [
        "originals/manual-backup.bin",
        "manifest.json.bak",
        "notes.txt",
    ] {
        let personal = w.context.state.join(name);
        Manifest::load(&w.context)
            .unwrap()
            .validate_cleanup(&w.context)
            .unwrap();
        paths::write_atomic(&personal, "keep").unwrap();
        assert!(Manifest::remove_empty_state(&w.context).is_err());
        for dry_run in [true, false] {
            let selection = Selection {
                dry_run,
                ..Default::default()
            };
            assert!(commands::cleanup(w.context.clone(), selection, true).is_err());
            assert_eq!(fs::read(&personal).unwrap(), b"keep");
            assert!(cached.is_file());
        }
        fs::remove_file(personal).unwrap();
    }
    commands::cleanup(w.context.clone(), Selection::default(), true).unwrap();
    assert!(!w.context.state.exists());
    assert!(!cached.exists());
}
#[test]
fn a_file_changed_after_preflight_is_left_alone() {
    let w = Workspace::new();
    let target = w.context.game.join("GameData/A.ndf");
    let expected = state::file_hash(&target).unwrap();
    let staged = w._temp.path().join("staged.ndf");
    paths::write_atomic(&staged, SOURCE.replace("X = 1", "X = 4")).unwrap();
    paths::write_atomic(&target, SOURCE.replace("Y = 2", "Y = 8")).unwrap();

    let mut transaction = Transaction::begin(&w.context, "sync").unwrap();
    let error = transaction
        .set_file(Root::Game, "GameData/A.ndf", Some(&staged), Some(&expected))
        .unwrap_err();
    assert_eq!(error.code.as_deref(), Some("E11"));
    transaction.rollback().unwrap();
    assert!(w.game().contains("Y = 8"));
}

#[test]
fn corrupted_originals_abort_before_any_write() {
    let w = Workspace::new();
    w.project("one", json!({}));
    w.field("one", "main", "A.X", 4);
    w.run("sync");
    let manifest = Manifest::load(&w.context).unwrap();
    let backup = w
        .context
        .state
        .join("originals")
        .join(&manifest.entries[0].backup_file_name);
    paths::write_atomic(&backup, "damaged").unwrap();
    let before = w.game();
    assert!(commands::recover(w.context.clone(), Selection::default()).is_err());
    assert_eq!(w.game(), before);
}
#[test]
fn obsolete_outputs_restore_originals_on_next_sync() {
    let w = Workspace::new();
    w.project("one", json!({}));
    w.field("one", "main", "A.X", 4);
    w.patch(
        "one",
        "asset",
        json!({"files":[{"op":"copy","source":{"root":"patch","path":"asset.txt"},"destination":"CommonData/asset.txt"}]}),
    );
    w.write("mods/one/config/patch/asset/asset.txt", "new file");
    w.run("sync");
    w.patch("one", "main", json!({"enabled":false}));
    w.patch("one", "asset", json!({"enabled":false}));
    let synced = w.game();
    let plan = commands::build(
        w.context.clone(),
        Selection {
            dry_run: true,
            ..Default::default()
        },
        "sync",
    )
    .unwrap();
    assert_eq!(plan["restoreOriginals"], json!(["GameData/A.ndf"]));
    assert_eq!(plan["removeAdditions"], json!(["CommonData/asset.txt"]));
    assert_eq!(w.game(), synced);
    assert_eq!(Manifest::load(&w.context).unwrap().entries.len(), 2);
    let added = w.context.game.join("CommonData/asset.txt");
    assert!(added.is_file());
    w.run("sync");
    assert_eq!(w.game(), SOURCE);
    assert!(!added.exists());
    assert!(Manifest::load(&w.context).unwrap().entries.is_empty());
}

#[test]
fn recovery_warns_only_for_other_contributors_to_selected_files() {
    let w = Workspace::new();
    w.project("a", json!({}));
    w.field("a", "first", "A.X", 4);
    w.field("a", "second", "A.Y", 7);
    w.run("sync");
    let mut selection = Selection {
        mod_filters: vec!["a".into()],
        dry_run: true,
        ..Default::default()
    };
    let report = commands::recover(w.context.clone(), selection.clone()).unwrap();
    assert_eq!(report["warnings"], json!([]));
    selection.patch_filters.push("first".into());
    let report = commands::recover(w.context, selection).unwrap();
    assert_eq!(report["warnings"][0]["code"], "W5");
    assert_eq!(
        report["warnings"][0]["contributors"][0]["patchId"],
        "second"
    );
    assert_eq!(
        report["warnings"][0]["contributors"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn dependency_and_disabled_project_scopes_restore_only_their_own_obsolete_files() {
    let w = Workspace::new();
    w.project("a", json!({}));
    w.project("b", json!({"dependsOn":["a"]}));
    w.field("a", "main", "A.X", 4);
    let selection = Selection {
        mod_filters: vec!["b".into()],
        ..Default::default()
    };
    commands::build(w.context.clone(), selection.clone(), "sync").unwrap();
    w.patch("a", "main", json!({"enabled":false}));
    commands::build(w.context.clone(), selection, "sync").unwrap();
    assert_eq!(w.game(), SOURCE);
    assert!(Manifest::load(&w.context).unwrap().entries.is_empty());

    w.project("b", json!({}));
    w.field("a", "main", "A.X", 4);
    paths::write_atomic(&w.context.game.join("CommonData/B.ndf"), SOURCE).unwrap();
    w.patch("b", "main", json!({"targets":[{"file":"CommonData/B.ndf","operations":[{"op":"modify","selector":{"kind":"field","by":"path","value":"A.Y"},"value":8}]}]}));
    w.run("sync");
    let retained = fs::read(w.context.game.join("CommonData/B.ndf")).unwrap();
    w.project("a", json!({"enabled":false}));
    commands::build(
        w.context.clone(),
        Selection {
            mod_filters: vec!["a".into()],
            ..Default::default()
        },
        "sync",
    )
    .unwrap();
    assert_eq!(w.game(), SOURCE);
    assert_eq!(
        fs::read(w.context.game.join("CommonData/B.ndf")).unwrap(),
        retained
    );
    assert_eq!(Manifest::load(&w.context).unwrap().entries.len(), 1);
}
#[test]
fn file_operations_keep_binary_bytes_and_recover_deletions() {
    let w = Workspace::new();
    w.project("files", json!({}));
    w.write("mods/files/config/payload.bin", [0, 255, 9]);
    w.patch("files","main",json!({"files":[{"op":"add","source":{"root":"mod","path":"payload.bin"},"destination":"CommonData/copied.bin"},{"op":"remove","target":"GameData/A.ndf","expect":{"files":1}}]}));
    w.run("sync");
    assert!(!w.context.game.join("GameData/A.ndf").exists());
    assert_eq!(
        fs::read(w.context.game.join("CommonData/copied.bin")).unwrap(),
        [0, 255, 9]
    );
    w.run("sync");
    commands::recover(w.context.clone(), Selection::default()).unwrap();
    assert_eq!(w.game(), SOURCE);
    assert!(!w.context.game.join("CommonData/copied.bin").exists());
}
#[test]
fn file_sources_always_use_saved_game_originals() {
    let w = Workspace::new();
    w.project("a", json!({}));
    w.field("a", "main", "A.X", 4);
    w.run("sync");
    w.project("b", json!({}));
    w.patch("b","copy",json!({"files":[{"op":"copy","source":{"root":"game","path":"GameData/A.ndf"},"destination":"CommonData/copy.ndf"}]}));
    let selection = Selection {
        mod_filters: vec!["b".into()],
        ..Default::default()
    };
    commands::build(w.context.clone(), selection, "build").unwrap();
    assert_eq!(
        fs::read_to_string(w.context.output.join("CommonData/copy.ndf")).unwrap(),
        SOURCE
    );
}
#[test]
fn read_values_and_overrides_resolve_against_original_bytes() {
    let w = Workspace::new();
    w.project("a",json!({"readValues":{"x":{"file":"GameData/A.ndf","path":"A.X"}},"variables":{"wanted":"${x + 2}"}}));
    w.patch("a","main",json!({"targets":[{"file":"GameData/A.ndf","operations":[{"op":"modify","selector":{"kind":"field","by":"path","value":"A.X"},"value":"${wanted}"}]}]}));
    w.run("sync");
    assert!(w.game().contains("X = 3"));
    w.run("sync");
    assert!(w.game().contains("X = 3"));
}
#[test]
fn alternate_read_paths_only_apply_to_missing_definitions() {
    let w = Workspace::new();
    let path = w.context.game.join("CommonData/Scale.ndf");
    w.project("a", json!({"readValues":{"scale":{"file":"CommonData/Scale.ndf","path":"Scale","fallbackPaths":["Older", "@type:TScale.Value"]}}}));
    w.patch("a", "main", json!({"targets":[{"file":"GameData/A.ndf","operations":[{"op":"modify","selector":{"kind":"field","by":"path","value":"A.X"},"value":"${scale}"}]}]}));
    for (source, value) in [
        ("unnamed TScale(Value = 3)", "X = 3"),
        ("Older is 4\nunnamed TScale(Value = 3)", "X = 4"),
        (
            "Scale is 5\nOlder is 4\nunnamed TScale(Value = ~/Scale)",
            "X = 5",
        ),
    ] {
        paths::write_atomic(&path, source).unwrap();
        w.run("build");
        let preview = fs::read_to_string(w.context.output.join("GameData/A.ndf")).unwrap();
        assert!(preview.contains(value), "{preview}");
    }
    for source in [
        "Scale is ~/Other\nunnamed TScale(Value = 3)",
        "Scale is 2\nScale is 4\nunnamed TScale(Value = 3)",
        "unnamed TScale(Value = 3)\nunnamed TScale(Value = 4)",
        "unnamed TScale(Value = )",
    ] {
        paths::write_atomic(&path, source).unwrap();
        assert!(commands::build(w.context.clone(), Selection::default(), "build").is_err());
    }
}
#[test]
fn transaction_rollback_restores_touched_roots_and_removes_new_files() {
    let w = Workspace::new();
    let mut tx = Transaction::begin(&w.context, "test").unwrap();
    tx.write(Root::Game, "GameData/A.ndf", b"changed").unwrap();
    tx.write(Root::Mods, "one/config/store.txt", b"authored")
        .unwrap();
    tx.write(Root::State, "manifest.json", b"changed").unwrap();
    drop(tx);
    assert!(state::recover_pending(&w.context).unwrap());
    assert_eq!(w.game(), SOURCE);
    assert!(!w.context.mods.join("one/config/store.txt").exists());
    assert!(!w.context.state.join("manifest.json").exists());
}
#[test]
fn damaged_journal_aborts_before_restoring_any_target() {
    let w = Workspace::new();
    let mut tx = Transaction::begin(&w.context, "test").unwrap();
    tx.write(Root::Game, "GameData/A.ndf", b"changed").unwrap();
    drop(tx);
    let snapshots = paths::walk(&w.context.journal.join("snapshots"), true).unwrap();
    paths::write_atomic(&snapshots[0], "bad").unwrap();
    assert!(state::recover_pending(&w.context).is_err());
    assert_eq!(w.game(), "changed");
}
#[test]
fn preview_swap_is_recovered_after_interruption() {
    let w = Workspace::new();
    paths::write_atomic(&w.context.output.join("old.txt"), "old").unwrap();
    let staged = w.context.work.join("staged");
    paths::write_atomic(&staged.join("new.txt"), "new").unwrap();
    let mut tx = Transaction::begin(&w.context, "test").unwrap();
    tx.publish_preview(&staged).unwrap();
    drop(tx);
    state::recover_pending(&w.context).unwrap();
    assert!(w.context.output.join("old.txt").exists());
    assert!(!w.context.output.join("new.txt").exists());
}
#[test]
fn locks_are_exclusive_and_release_without_leftovers() {
    let w = Workspace::new();
    let lock = OperationLock::acquire(&w.context, "test").unwrap();
    assert!(OperationLock::acquire(&w.context, "other").is_err());
    let owner: Value =
        serde_json::from_slice(&fs::read(w.context.lock.join("owner.json")).unwrap()).unwrap();
    assert!(owner["startedAt"].as_str().unwrap().ends_with('Z'));
    drop(lock);
    assert!(!w.context.lock.exists());
    OperationLock::acquire(&w.context, "again").unwrap();
}

#[test]
fn concurrent_lock_requests_remain_exclusive_and_report_contention() {
    use std::sync::{
        Barrier,
        atomic::{AtomicUsize, Ordering},
    };
    let w = Workspace::new();
    let barrier = Barrier::new(12);
    let owners = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..12 {
            scope.spawn(|| {
                barrier.wait();
                for _ in 0..12 {
                    match OperationLock::acquire(&w.context, "concurrent") {
                        Ok(lock) => {
                            assert_eq!(owners.fetch_add(1, Ordering::SeqCst), 0);
                            std::thread::yield_now();
                            assert_eq!(owners.fetch_sub(1, Ordering::SeqCst), 1);
                            drop(lock);
                        }
                        Err(error) => assert_eq!(error.category, "CommandError", "{error}"),
                    }
                }
            });
        }
    });
    assert_eq!(owners.load(Ordering::SeqCst), 0);
    assert!(!w.context.lock.exists());
}
#[test]
fn cleanup_refuses_to_destroy_live_recovery() {
    let w = Workspace::new();
    w.project("a", json!({}));
    w.field("a", "main", "A.X", 4);
    w.run("sync");
    assert!(commands::cleanup(w.context.clone(), Selection::default(), true).is_err());
    commands::cleanup(w.context.clone(), Selection::default(), false).unwrap();
    assert!(!w.context.work.exists());
    assert_eq!(Manifest::load(&w.context).unwrap().entries.len(), 1);
}
#[test]
fn marker_roundtrip_and_corruption_checks_handle_newlines() {
    for source in ["", "A is 1", "A is 1\n", "A is 1\r\n", "A is 1\r"] {
        let bytes = state::marked_bytes(
            source.as_bytes(),
            "GameData/A.ndf",
            &[],
            Path::new("C:/YMB"),
        )
        .unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert_eq!(
            state::unwrap_marked(&text, "GameData/A.ndf", &[])
                .unwrap()
                .as_deref(),
            Some(source)
        );
        let changed = text.replacen("YMB-END", "edited\n// YMB-END", 1);
        assert!(state::unwrap_marked(&changed, "GameData/A.ndf", &[]).is_err());
        assert_ne!(hash(source), hash(text));
    }
    let xml = "<?xml version=\"1.0\"?>\n<root />\n";
    let marked_xml = String::from_utf8(
        state::marked_bytes(xml.as_bytes(), "GameData/a.xml", &[], Path::new("C:/YMB")).unwrap(),
    )
    .unwrap();
    assert!(marked_xml.starts_with("<?xml version=\"1.0\"?>\n<!-- YMB-START "));
    assert_eq!(
        state::unwrap_marked(&marked_xml, "GameData/a.xml", &[])
            .unwrap()
            .as_deref(),
        Some(xml)
    );
}

#[test]
fn qualified_recovery_filters_match_the_manifest_without_project_discovery() {
    let w = Workspace::new();
    w.project("a", json!({}));
    w.field("a", "main", "A.X", 4);
    w.run("sync");
    w.write("mods/a/config/ymb.mod.yaml", "broken: [");
    commands::recover(
        w.context.clone(),
        Selection {
            patch_filters: vec!["a:main".into()],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(w.game(), SOURCE);
}
#[test]
fn recovery_checks_every_filter_and_accepts_recorded_patch_names() {
    let w = Workspace::new();
    w.project("a", json!({"name":"Project A"}));
    w.project("b", json!({}));
    w.patch("a", "first", json!({"name":"First patch", "targets":[{"file":"GameData/A.ndf", "operations":[{"op":"modify","selector":{"kind":"field","by":"path","value":"A.X"},"value":4}]}]}));
    w.field("b", "second", "B.X", 6);
    w.run("sync");
    let live = w.game();
    let manifest = fs::read(w.context.state.join("manifest.json")).unwrap();
    let doctor = commands::inspect(w.context.clone(), Selection::default(), "doctor").unwrap();
    assert_eq!(
        doctor["trackedContributors"]["GameData/A.ndf"][0]["patchName"],
        "First patch"
    );
    for (mods, patches) in [
        (vec!["a", "unknown"], vec![]),
        (vec![], vec!["first", "unknown"]),
        (vec!["a"], vec!["second"]),
        (vec!["a"], vec!["first", "second"]),
    ] {
        let selection = Selection {
            mod_filters: mods.into_iter().map(str::to_owned).collect(),
            patch_filters: patches.into_iter().map(str::to_owned).collect(),
            ..Default::default()
        };
        let error = commands::recover(w.context.clone(), selection).unwrap_err();
        assert_eq!(error.code.as_deref(), Some("E1"));
        assert_eq!(w.game(), live);
        assert_eq!(
            fs::read(w.context.state.join("manifest.json")).unwrap(),
            manifest
        );
    }
    w.write("mods/a/config/ymb.mod.yaml", "broken: [");
    commands::recover(
        w.context.clone(),
        Selection {
            mod_filters: vec!["project a".into()],
            patch_filters: vec!["first PATCH".into()],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(w.game(), SOURCE);
    commands::recover(
        w.context,
        Selection {
            mod_filters: vec!["a".into()],
            ..Default::default()
        },
    )
    .unwrap();
}
#[test]
fn rollback_refuses_a_missing_preview_before_restoring_other_files() {
    let w = Workspace::new();
    paths::write_atomic(&w.context.output.join("old.txt"), "old").unwrap();
    let staged = w.context.work.join("staged");
    paths::write_atomic(&staged.join("new.txt"), "new").unwrap();
    let mut tx = Transaction::begin(&w.context, "test").unwrap();
    tx.write(Root::Game, "GameData/A.ndf", b"changed").unwrap();
    tx.publish_preview(&staged).unwrap();
    drop(tx);
    let raw: Value =
        serde_json::from_slice(&fs::read(w.context.journal.join("transaction.json")).unwrap())
            .unwrap();
    let previous = w
        .context
        .work
        .join(raw["directories"][0]["previous"].as_str().unwrap());
    assert!(previous.starts_with(&w.context.work));
    fs::remove_dir_all(previous).unwrap();
    assert!(state::recover_pending(&w.context).is_err());
    assert_eq!(w.game(), "changed");
}
#[test]
fn tampered_committed_journals_cannot_delete_an_arbitrary_work_directory() {
    let w = Workspace::new();
    let tx = Transaction::begin(&w.context, "test").unwrap();
    drop(tx);
    let path = w.context.journal.join("transaction.json");
    let mut raw: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    raw["committed"] = json!(true);
    raw["directories"] = json!([{"path":"output","previous":"valuable","existed":true,"previousHash":hash("x"),"publishedHash":hash("x")}]);
    paths::write_atomic(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
    paths::write_atomic(&w.context.work.join("valuable/keep.txt"), "keep").unwrap();
    assert!(state::recover_pending(&w.context).is_err());
    assert!(w.context.work.join("valuable/keep.txt").exists());
}
#[test]
fn unsupported_journal_versions_are_rejected_without_touching_game_files() {
    let w = Workspace::new();
    let journal = &w.context.journal;
    for version in [1, 2, 3, 99] {
        let raw = json!({"version": version});
        paths::write_atomic(
            &journal.join("transaction.json"),
            serde_json::to_vec(&raw).unwrap(),
        )
        .unwrap();
        assert!(state::recover_pending(&w.context).is_err());
        assert_eq!(w.game(), SOURCE);
    }
}

#[test]
fn a_failed_operation_and_an_interrupted_rollback_report_both_causes() {
    let w = Workspace::new();
    let mut tx = Transaction::begin(&w.context, "sync").unwrap();
    tx.write(Root::Game, "GameData/A.ndf", b"partial").unwrap();
    paths::write_atomic(&w.context.game.join("GameData/A.ndf"), "later edit").unwrap();
    let missing = crate::engine::missing("GameData/Missing.ndf");
    let error = tx.complete(Err(missing)).unwrap_err();
    assert_eq!(
        error
            .related
            .iter()
            .filter_map(|item| item.code.as_deref())
            .collect::<Vec<_>>(),
        ["E8", "E11"]
    );
    assert_eq!(w.game(), "later edit");
    assert!(w.context.journal.is_dir());
    paths::write_atomic(&w.context.game.join("GameData/A.ndf"), "partial").unwrap();
    state::recover_pending(&w.context).unwrap();
    assert_eq!(w.game(), SOURCE);
}

#[test]
fn pending_rollback_preserves_later_edits_and_dry_runs() {
    for target in ["GameData/A.ndf", "GameData/new.txt"] {
        let w = Workspace::new();
        let mut tx = Transaction::begin(&w.context, "sync").unwrap();
        tx.write(Root::Game, "GameData/A.ndf", b"partial").unwrap();
        tx.write(Root::Game, "GameData/new.txt", b"new partial")
            .unwrap();
        drop(tx);
        let journal = fs::read(w.context.journal.join("transaction.json")).unwrap();
        let selection = Selection {
            dry_run: true,
            ..Default::default()
        };
        assert!(commands::recover(w.context.clone(), selection.clone()).is_err());
        assert!(commands::build(w.context.clone(), selection.clone(), "build").is_err());
        assert!(commands::build(w.context.clone(), Selection::default(), "validate").is_err());
        let search = commands::find(
            w.context.clone(),
            Selection::default(),
            commands::FindOptions {
                files: vec!["GameData/A.ndf".into()],
                name: None,
                type_name: None,
                field: None,
                limit: 10,
            },
        )
        .unwrap_err();
        assert_eq!(search.code.as_deref(), Some("E11"));
        assert!(search.suggestion.contains("build"));
        assert!(commands::cleanup(w.context.clone(), selection, false).is_err());
        assert_eq!(w.game(), "partial");
        assert_eq!(
            fs::read(w.context.journal.join("transaction.json")).unwrap(),
            journal
        );
        paths::write_atomic(&w.context.game.join(target), "later manual edit").unwrap();
        assert!(state::recover_pending(&w.context).is_err());
        assert_eq!(
            fs::read_to_string(w.context.game.join(target)).unwrap(),
            "later manual edit"
        );
        assert!(w.context.game.join("GameData/new.txt").exists());
    }
}

#[test]
fn journal_entries_without_postimages_refuse_unknown_edits() {
    let w = Workspace::new();
    let mut tx = Transaction::begin(&w.context, "sync").unwrap();
    tx.write(Root::Game, "GameData/A.ndf", b"partial").unwrap();
    drop(tx);
    let path = w.context.journal.join("transaction.json");
    let mut raw: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    raw["files"][0]
        .as_object_mut()
        .unwrap()
        .remove("postimages");
    paths::write_atomic(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
    assert!(state::recover_pending(&w.context).is_err());
    assert_eq!(w.game(), "partial");
    paths::write_atomic(&w.context.game.join("GameData/A.ndf"), SOURCE).unwrap();
    assert!(state::recover_pending(&w.context).unwrap());
}
#[test]
fn cleanup_protects_nested_configuration_and_authored_stores() {
    let w = Workspace::new();
    w.project("a", json!({"tempPaths":["patch"]}));
    w.field("a", "main", "A.X", 4);
    assert!(commands::cleanup(w.context.clone(), Selection::default(), false).is_err());
    w.project(
        "a",
        json!({"tempPaths":["data",{"path":"data/identity","unsafeToRemove":true}]}),
    );
    w.write("mods/a/config/data/identity/store.txt", "stable");
    commands::cleanup(w.context.clone(), Selection::default(), false).unwrap();
    assert!(
        w.context
            .mods
            .join("a/config/data/identity/store.txt")
            .exists()
    );
}

#[test]
fn cleanup_honors_protection_declared_by_disabled_patches() {
    let w = Workspace::new();
    w.project("a", json!({"tempPaths":["patch/feature/data","scratch"]}));
    w.patch(
        "a",
        "feature",
        json!({"enabled":false,"tempPaths":[{"path":"data","unsafeToRemove":true},"inactive"]}),
    );
    w.write("mods/a/config/patch/feature/data/store.txt", "stable");
    w.write(
        "mods/a/config/patch/feature/inactive/keep.txt",
        "unselected",
    );
    w.write("mods/a/config/scratch/disposable.txt", "temporary");

    commands::cleanup(w.context.clone(), Selection::default(), false).unwrap();

    let root = w.context.mods.join("a/config");
    assert!(root.join("patch/feature/data/store.txt").is_file());
    assert!(root.join("patch/feature/inactive/keep.txt").is_file());
    assert!(!root.join("scratch").exists());
}

#[test]
fn cleanup_removes_only_selected_mod_storage_and_respects_dry_runs() {
    let w = Workspace::new();
    for id in ["a", "b"] {
        w.project(id, json!({}));
        w.write(
            &format!("mods/{id}/config/.ymb/g/compiled"),
            "reusable work",
        );
        w.write(&format!(".ymb/mods/{id}/cache/data"), "long-lived work");
        w.write(
            &format!("mods/{id}/config/identity.txt"),
            "authored identity",
        );
    }
    let mut selection = Selection {
        mod_filters: vec!["a".into()],
        dry_run: true,
        ..Default::default()
    };
    let report = commands::cleanup(w.context.clone(), selection.clone(), false).unwrap();
    assert!(
        report["paths"]
            .as_array()
            .unwrap()
            .contains(&json!(w.context.root.join(".ymb/mods/a/cache")))
    );
    assert!(w.context.mods.join("a/config/.ymb/g/compiled").exists());
    selection.dry_run = false;
    commands::cleanup(w.context.clone(), selection, false).unwrap();
    assert!(!w.context.root.join(".ymb/mods/a/cache").exists());
    assert!(w.context.root.join(".ymb/mods/b/cache/data").exists());
    for id in ["a", "b"] {
        assert_eq!(
            fs::read_to_string(w.context.mods.join(id).join("config/identity.txt")).unwrap(),
            "authored identity"
        );
    }
}

#[test]
fn cleanup_counts_only_paths_that_exist_and_were_removed() {
    let w = Workspace::new();
    let dry = Selection {
        dry_run: true,
        ..Default::default()
    };
    let report = commands::cleanup(w.context.clone(), dry.clone(), false).unwrap();
    assert_eq!(report["paths"], json!([]));
    w.write(".ymb/cache/entry", "disposable cache");
    let report = commands::cleanup(w.context.clone(), dry, false).unwrap();
    assert_eq!(report["paths"].as_array().unwrap().len(), 1);
    assert!(w.context.cache.join("entry").exists());
    let report = commands::cleanup(w.context.clone(), Selection::default(), false).unwrap();
    assert_eq!(report["paths"].as_array().unwrap().len(), 1);
    assert!(!w.context.cache.exists());
    let report = commands::cleanup(w.context, Selection::default(), false).unwrap();
    assert_eq!(report["paths"], json!([]));
}
#[cfg(windows)]
#[test]
fn a_failed_sync_rolls_back_earlier_writes() {
    let w = Workspace::new();
    w.project("a", json!({}));
    w.field("a", "main", "A.X", 4);
    let blocked = w.context.game.join("GameData/Z.ndf");
    paths::write_atomic(&blocked, "Z is 1\n").unwrap();
    w.write("mods/a/config/replace/GameData/Z.ndf", "Z is 2\n");
    let original_permissions = fs::metadata(&blocked).unwrap().permissions();
    let mut permissions = original_permissions.clone();
    permissions.set_readonly(true);
    fs::set_permissions(&blocked, permissions).unwrap();
    let result = commands::build(w.context.clone(), Selection::default(), "sync");
    fs::set_permissions(&blocked, original_permissions).unwrap();
    assert!(result.is_err());
    assert_eq!(w.game(), SOURCE);
    assert_eq!(fs::read_to_string(&blocked).unwrap(), "Z is 1\n");
    assert!(!w.context.journal.exists());
}
#[test]
fn doctor_and_recover_work_without_loading_broken_project_configs() {
    let w = Workspace::new();
    w.write(
        "mods/old/config/ymb.mod.yaml",
        "version: 1\nscripts: [old-script.ts]\n",
    );
    let context = Context::resolve_recovery(Some(&w.context.root)).unwrap();
    assert!(commands::inspect(context.clone(), Selection::default(), "doctor").is_ok());
    commands::recover(context, Selection::default()).unwrap();
}
#[test]
fn hashless_markers_are_classified_and_recovered() {
    let w = Workspace::new();
    w.project("a", json!({}));
    w.project("b", json!({}));
    w.field("a", "main", "A.X", 4);
    paths::write_atomic(&w.context.game.join("GameData/Z.ndf"), "Z is 1\n").unwrap();
    w.write("mods/b/config/replace/GameData/Z.ndf", "Z is 2\n");
    w.run("sync");
    let manifest = w.context.state.join("manifest.json");
    let mut raw: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    raw.as_object_mut().unwrap().remove("version");
    for entry in raw["entries"].as_array_mut().unwrap() {
        entry["originalContentHash"] = Value::Null;
        entry["syncedContentHash"] = Value::Null;
    }
    paths::write_atomic(&manifest, serde_json::to_vec(&raw).unwrap()).unwrap();
    for entry in &Manifest::load(&w.context).unwrap().entries {
        assert_eq!(
            state::classify(&w.context, entry).unwrap().0,
            state::TrackedState::Synced
        );
    }
    commands::recover(
        w.context.clone(),
        Selection {
            mod_filters: vec!["a".into()],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(w.game(), SOURCE);
    let remaining = Manifest::load(&w.context).unwrap();
    assert_eq!(remaining.entries.len(), 1);
}

#[test]
fn recovery_checks_the_owners_of_a_marked_file() {
    let w = Workspace::new();
    w.project("one", json!({}));
    w.field("one", "main", "A.X", 4);
    w.run("sync");
    let path = w.context.state.join("manifest.json");
    let mut manifest = Manifest::load(&w.context).unwrap();
    let entry = &mut manifest.entries[0];
    entry.synced_content_hash = None;
    entry.contributors[0].mod_name = Some("Renamed project".into());
    assert_eq!(
        state::classify(&w.context, entry).unwrap().0,
        state::TrackedState::Synced
    );
    let mut other = entry.contributors.clone();
    other[0].patch_id = Some("other-patch".into());
    let target = entry.target_relative_path.clone();
    let foreign =
        state::marked_bytes(b"An external edit", &target, &other, &w.context.root).unwrap();
    paths::write_atomic(&w.context.game.join(&target), &foreign).unwrap();
    paths::write_atomic(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let error = commands::recover(w.context.clone(), Selection::default()).unwrap_err();
    assert_eq!(error.code.as_deref(), Some("E12"));
    assert_eq!(fs::read(w.context.game.join(target)).unwrap(), foreign);
}

#[test]
fn hashes_for_absent_files_cannot_claim_a_later_edit() {
    let w = Workspace::new();
    w.project("one", json!({}));
    w.write("mods/one/config/replace/GameData/new.txt", "generated");
    w.run("sync");
    let path = w.context.state.join("manifest.json");
    let mut manifest = Manifest::load(&w.context).unwrap();
    let entry = &mut manifest.entries[0];
    assert!(!entry.original_exists);
    let external = "saved by the player";
    paths::write_atomic(&w.context.game.join("GameData/new.txt"), external).unwrap();
    entry.original_content_hash = Some(hash(external));
    assert_eq!(
        state::classify(&w.context, entry).unwrap().0,
        state::TrackedState::Changed
    );
    entry.expected_state = "absent".into();
    entry.synced_content_hash = Some(hash(external));
    paths::write_atomic(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    assert_eq!(
        commands::recover(w.context.clone(), Selection::default())
            .unwrap_err()
            .code
            .as_deref(),
        Some("E12")
    );
    assert_eq!(
        fs::read(w.context.game.join("GameData/new.txt")).unwrap(),
        external.as_bytes()
    );
}
#[test]
fn unsupported_state_versions_fail_before_writing() {
    let w = Workspace::new();
    paths::write_atomic(
        &w.context.state.join("manifest.json"),
        b"{\"version\":999,\"entries\":[]}",
    )
    .unwrap();
    assert!(commands::recover(w.context.clone(), Selection::default()).is_err());
    assert_eq!(w.game(), SOURCE);
}
#[test]
fn recovery_recreates_missing_data_directories() {
    let w = Workspace::new();
    w.project("a", json!({}));
    w.field("a", "main", "A.X", 4);
    w.run("sync");
    let data = paths::canonical_missing(&w.context.game.join("GameData")).unwrap();
    let allowed = paths::canonical_missing(w._temp.path()).unwrap();
    assert!(data.starts_with(&allowed));
    fs::remove_dir_all(data).unwrap();
    let context = Context::resolve_recovery(Some(&w.context.root)).unwrap();
    commands::recover(
        context,
        Selection {
            reset_changed: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(w.game(), SOURCE);
}
#[test]
fn an_untracked_marker_never_becomes_a_new_original() {
    let w = Workspace::new();
    let marked =
        state::marked_bytes(SOURCE.as_bytes(), "GameData/A.ndf", &[], &w.context.root).unwrap();
    paths::write_atomic(&w.context.game.join("GameData/A.ndf"), marked).unwrap();
    w.project("a", json!({}));
    w.field("a", "main", "A.X", 4);
    assert!(commands::build(w.context.clone(), Selection::default(), "sync").is_err());
    assert!(!w.context.state.exists());
}
#[test]
fn explicit_find_checks_only_the_saved_originals_it_reads() {
    let w = Workspace::new();
    w.project("one", json!({}));
    w.field("one", "main", "A.X", 4);
    w.run("sync");
    let manifest = Manifest::load(&w.context).unwrap();
    let backup = state::original_backup(&w.context, &manifest.entries[0]).unwrap();
    paths::write_atomic(&backup, "corrupt").unwrap();
    paths::write_atomic(&w.context.game.join("GameData/Other.ndf"), SOURCE).unwrap();
    let inspect = |file: &str| {
        commands::find(
            w.context.clone(),
            Selection::default(),
            commands::FindOptions {
                files: vec![file.into()],
                name: None,
                type_name: None,
                field: None,
                limit: 10,
            },
        )
    };
    assert!(inspect("GameData/Other.ndf").is_ok());
    assert!(inspect("GameData/A.ndf").is_err());
    assert!(commands::build(w.context.clone(), Selection::default(), "build").is_err());
}
#[test]
fn doctor_and_recover_expose_structured_diagnostics_on_corrupt_state_and_filters() {
    let w = Workspace::new();
    w.project("alpha", json!({}));
    w.field("alpha", "main", "A.X", 4);
    w.write(
        "mods/alpha/config/replace/GameData/Added.ndf",
        "Added is T()\n",
    );
    let sync = w.run("sync");
    assert_eq!(sync["restoreOriginals"], json!([]));
    assert_eq!(sync["removeAdditions"], json!([]));
    let bad_filter = commands::recover(
        w.context.clone(),
        Selection {
            mod_filters: vec!["alpa".into()],
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(
        bad_filter.context["filter"]["availableIds"],
        json!(["alpha"])
    );
    let _lock = state::OperationLock::acquire(&w.context, "test-holder").unwrap();
    let doctor_locked =
        commands::inspect(w.context.clone(), Selection::default(), "doctor").unwrap();
    assert_eq!(doctor_locked["healthy"], true);
    assert_eq!(doctor_locked["previewExists"], true);
    assert_eq!(doctor_locked["operationLock"], true);
    assert_eq!(
        doctor_locked["operationLockOwner"]["command"],
        "test-holder"
    );
    assert!(doctor_locked["operationLockOwner"].get("token").is_none());
    drop(_lock);
    let plan = commands::recover(
        w.context.clone(),
        Selection {
            dry_run: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(plan["restoreOriginals"], json!(["GameData/A.ndf"]));
    assert_eq!(plan["removeAdditions"], json!(["GameData/Added.ndf"]));
    paths::write_atomic(&w.context.state.join("manifest.json"), b"{corrupt").unwrap();
    let doctor_corrupt = commands::inspect(w.context, Selection::default(), "doctor").unwrap();
    assert_eq!(doctor_corrupt["healthy"], false);
    assert_eq!(doctor_corrupt["errors"][0]["code"], "E11");
    assert_eq!(doctor_corrupt["previewExists"], true);
}
