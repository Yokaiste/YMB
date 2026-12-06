use paths::copy_atomic as copy;
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};
use ymb::ui::{self, Progress};
use ymb_core::{Diagnostic, Result, layout, metadata, ndf, paths};
use ymb_sdk::distribution::remove;
fn main() {
    ymb::ui::configure(false, false);
    if let Err(error) = run(std::env::args_os().skip(1)) {
        eprint!("{}", ymb::ui::Ui::stderr().error(&error, true));
        std::process::exit(1);
    }
}
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned()
}
fn error(reason: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::new(
        "DevelopmentError",
        reason,
        crate::messages::text("main.error.fix_the_failed_check_and_retry"),
    )
}
fn run(mut arguments: impl ExactSizeIterator<Item = OsString>) -> Result<()> {
    let command = arguments.next();
    let name = command
        .as_ref()
        .map(|command| {
            command.to_str().ok_or_else(|| {
                error(crate::messages::text(
                    "dev.parse.development_commands_must_be_unicode",
                ))
            })
        })
        .transpose()?;
    if name != Some("dev") && arguments.len() > usize::from(matches!(name, Some("scan" | "bench")))
    {
        return Err(error(crate::messages::text(
            "main.run.unexpected_arguments",
        )));
    }
    match name {
        Some("dev") => std::process::exit(dev::run(arguments)),
        Some("build") => {
            build_executable()?;
            println!(
                "{}",
                crate::messages::format(
                    "main.run.built_dist_arg0",
                    &[("ARG0", layout::EXECUTABLE.to_string())]
                )
            );
            Ok(())
        }
        Some("release" | "package") => package(),
        Some("verify-release") => {
            verify_distribution()?;
            println!(
                "{}",
                crate::messages::text(
                    "verify.verify_release.verified_executable_cli_json_checksums_static_imports"
                )
            );
            Ok(())
        }
        Some("clean") => {
            let progress = Progress::start(vec![
                crate::messages::text("dev.plan.remove_generated_files").into(),
            ]);
            clean(&root())?;
            drop(progress);
            println!(
                "{}",
                crate::messages::text(
                    "main.run.removed_work_caches_packages_and_copied_executables"
                )
            );
            Ok(())
        }
        Some("scan") => scan(Path::new(&arguments.next().ok_or_else(|| {
            error(crate::messages::text(
                "main.run.scan_needs_a_warno_mod_folder",
            ))
        })?)),
        Some("bench") => bench(Path::new(&arguments.next().ok_or_else(|| {
            error(crate::messages::text("main.run.bench_needs_an_ndf_file"))
        })?)),
        Some("help") | None => {
            println!(
                "{}",
                crate::messages::text("main.run.cargo_xtask_build_release_verify_release_clean")
            );
            Ok(())
        }
        Some(command) => Err(error(crate::messages::format(
            "main.run.unknown_command_command_run_cargo_xtask_help",
            &[("COMMAND", command.to_string())],
        ))),
    }
}
fn build_executable() -> Result<()> {
    let _progress = Progress::start(vec![
        crate::messages::text("dev.plan.build_ymb_exe").into(),
        crate::messages::text("main.run.save_ymb_exe").into(),
    ]);
    let root = root();
    check_distribution_paths(&root)?;
    let (executable, _) = package::artifact()?;
    ui::step(1);
    save_executable(&root, &executable)
}

fn verify_distribution() -> Result<()> {
    let _progress = Progress::start(vec![
        crate::messages::text("dev.plan.verify_ymb_release").into(),
    ]);
    let root = root();
    check_distribution_paths(&root)?;
    ymb_sdk::distribution::with_locked_dist(&root, verify_release)
}

fn clean(root: &Path) -> Result<()> {
    let context = ymb::config::Context::resolve_recovery(Some(root))?;
    let _lock = ymb::operation_lock::OperationLock::acquire(&context, "clean")?;
    if context.journal.exists() {
        return Err(error(crate::messages::text(
            "main.clean.a_builder_operation_is_active_or_interrupted",
        )));
    }
    let output = root.join(".ymb");
    let current_exe_key = std::env::current_exe()
        .ok()
        .and_then(|path| paths::canonical_missing(&path).ok())
        .map(|path| paths::key(path.to_string_lossy()));
    let mut targets = vec![context.work.clone(), context.cache.clone()];
    targets.push(root.join("dist"));
    for name in [
        "g",
        "mods",
        "releases",
        "dist-stage",
        "dist.previous",
        "lock.reclaim",
        "release-plan",
        "docs-verification.json",
        "portable test 雪",
    ] {
        targets.push(output.join(name));
    }
    let mut best_effort_files = Vec::new();
    if output.is_dir() {
        for entry in fs::read_dir(&output).map_err(|e| Diagnostic::io(&output, e))? {
            let path = entry.map_err(|e| Diagnostic::io(&output, e))?.path();
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("lesson-check-"))
            {
                targets.push(path);
            } else if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("dev-") && n.ends_with(".exe"))
            {
                let is_self = current_exe_key.as_ref().is_some_and(|self_key| {
                    paths::canonical_missing(&path)
                        .ok()
                        .is_some_and(|canon| paths::key(canon.to_string_lossy()) == *self_key)
                });
                if !is_self {
                    best_effort_files.push(path);
                }
            }
        }
    }
    let protected = [
        context.mods,
        context.state,
        context.journal,
        context.lock,
        context.game.join("GameData"),
        context.game.join("CommonData"),
        output.join("engine"),
        root.join(layout::CONFIG),
        root.join(layout::LOCAL_CONFIG),
    ];
    for target in &targets {
        let target = paths::canonical_missing(target)?;
        for path in &protected {
            if paths::overlaps(&target, path)? {
                return Err(error(crate::messages::format(
                    "main.clean.development_cleanup_would_remove_protected_data_at",
                    &[("ARG0", paths::display(path))],
                )));
            }
        }
        let Some(parent) = target.parent() else {
            return Err(error(crate::messages::format(
                "main.clean.development_cleanup_would_remove_protected_data_at",
                &[("ARG0", paths::display(&target))],
            )));
        };
        paths::assert_no_links(parent, &target)?;
        if target.is_dir() {
            paths::check_tree(&target)?;
        }
    }
    check_distribution_paths(root)?;
    ymb_sdk::distribution::with_locked_dist(root, |_| {
        for target in targets {
            if target.is_dir() {
                if let Some(parent) = target.parent() {
                    remove(parent, &target)?;
                }
            } else if target.exists() {
                fs::remove_file(&target).map_err(|e| Diagnostic::io(&target, e))?;
            }
        }
        for file in best_effort_files {
            if file.is_file() && fs::remove_file(&file).is_err() {
                let _ = quarantine_locked_file(root, &file);
            }
        }
        prune_stale_dir(root);
        Ok(())
    })?;
    let dist_lock = output.join("dist.lock");
    if dist_lock.is_file() {
        let _ = fs::remove_file(&dist_lock);
    }
    Ok(())
}

fn is_lock_error(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::PermissionDenied
        || matches!(error.raw_os_error(), Some(5 | 32 | 33))
}

pub(crate) fn quarantine_locked_file(root: &Path, path: &Path) -> bool {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if !path.is_file() {
        return false;
    }
    let stale = root.join(".ymb/stale");
    if fs::create_dir_all(&stale).is_err() {
        return false;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "locked".into());
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let destination = stale.join(format!("{}-{stamp}-{seq}-{name}", std::process::id()));
    fs::rename(path, &destination).is_ok()
}

fn prune_stale_dir(root: &Path) {
    let stale = root.join(".ymb/stale");
    if !stale.is_dir() {
        return;
    }
    if let Ok(entries) = fs::read_dir(&stale) {
        for entry in entries.flatten() {
            let path = entry.path();
            let _ = if path.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
        }
    }
    if fs::read_dir(&stale)
        .map(|mut it| it.next().is_none())
        .unwrap_or(false)
    {
        let _ = fs::remove_dir(&stale);
    }
}

fn remove_or_quarantine_tree(root: &Path, dir: &Path) -> Result<usize> {
    if !dir.exists() {
        return Ok(0);
    }
    let parent = dir
        .parent()
        .ok_or_else(|| error("Cleanup target has no parent directory."))?;
    paths::assert_no_links(parent, dir)?;
    paths::check_tree(dir)?;
    let mut dirs = vec![dir.to_path_buf()];
    let mut all_dirs = Vec::new();
    let mut files = Vec::new();
    while let Some(current) = dirs.pop() {
        all_dirs.push(current.clone());
        for entry in fs::read_dir(&current).map_err(|e| Diagnostic::io(&current, e))? {
            let entry = entry.map_err(|e| Diagnostic::io(&current, e))?;
            let path = entry.path();
            if entry
                .file_type()
                .map_err(|e| Diagnostic::io(&path, e))?
                .is_dir()
            {
                dirs.push(path);
            } else {
                files.push(path);
            }
        }
    }
    let mut quarantined = 0usize;
    for file in files {
        let mut last_err = None;
        for attempt in 0..3 {
            match fs::remove_file(&file) {
                Ok(()) => {
                    last_err = None;
                    break;
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    last_err = None;
                    break;
                }
                Err(err) if is_lock_error(&err) => {
                    last_err = Some(err);
                    if attempt < 2 {
                        std::thread::sleep(std::time::Duration::from_millis(40));
                    }
                }
                Err(err) => return Err(Diagnostic::io(&file, err)),
            }
        }
        if let Some(err) = last_err {
            if quarantine_locked_file(root, &file) {
                quarantined += 1;
            } else {
                return Err(Diagnostic::io(&file, err));
            }
        }
    }
    for current in all_dirs.into_iter().rev() {
        for attempt in 0..3 {
            match fs::remove_dir(&current) {
                Ok(()) => break,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
                Err(err) if is_lock_error(&err) && attempt < 2 => {
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
                Err(err) => return Err(Diagnostic::io(&current, err)),
            }
        }
    }
    Ok(quarantined)
}

pub(crate) fn clean_compiler_caches(root: &Path) -> Result<usize> {
    let mut quarantined = 0usize;
    for relative in [".ymb/target", ".ymb/dev-target"] {
        quarantined += remove_or_quarantine_tree(root, &root.join(relative))?;
    }
    prune_stale_dir(root);
    Ok(quarantined)
}
fn save_executable(root: &Path, executable: &Path) -> Result<()> {
    ymb_sdk::distribution::with_locked_dist(root, |dist| {
        copy(executable, &dist.join(layout::EXECUTABLE))
    })
}

fn check_distribution_paths(root: &Path) -> Result<()> {
    let context = ymb::config::Context::resolve_recovery(Some(root))?;
    let protected = [
        context.mods,
        context.work,
        context.cache,
        context.state,
        context.lock,
        context.journal,
        context.game.join("GameData"),
        context.game.join("CommonData"),
        root.join(layout::CONFIG),
        root.join(layout::LOCAL_CONFIG),
    ];
    for relative in [
        "dist",
        ".ymb/dist-stage",
        ".ymb/dist.previous",
        ".ymb/dist.lock",
    ] {
        for path in &protected {
            if paths::overlaps(&root.join(relative), path)? {
                return Err(error(crate::messages::format(
                    "main.with_distribution.distribution_output_would_overwrite_configured_data_at",
                    &[("ARG0", paths::display(path))],
                )));
            }
        }
    }
    Ok(())
}
mod dev;
mod inspect;
mod package;
mod verify;
use inspect::{bench, scan};
use package::package;
use verify::verify_release;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unexpected_arguments_are_rejected_before_starting_work() {
        for args in [
            vec!["clean", "--dry-run"],
            vec!["build", "--unknown"],
            vec!["scan", "folder", "extra"],
        ] {
            assert!(run(args.into_iter().map(Into::into)).is_err());
        }
    }

    #[test]
    fn release_tree_keeps_nested_assets_hidden_files_and_empty_directories() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("resources/release/structure");
        let target = temp.path().join("stage");
        paths::write_atomic(&source.join(".ymb/assets/data.bin"), [0, 255, 42]).unwrap();
        fs::create_dir_all(source.join("mods/empty")).unwrap();
        paths::copy_tree(&source, &target).unwrap();
        assert_eq!(
            fs::read(target.join(".ymb/assets/data.bin")).unwrap(),
            [0, 255, 42]
        );
        assert!(target.join("mods/empty").is_dir());
        assert_eq!(paths::walk(&source, true).unwrap().len(), 1);
        assert!(paths::copy_tree(&source, &source.join("nested")).is_err());
    }

    #[test]
    fn clean_removes_builder_work_but_keeps_mods_settings_and_saved_originals() {
        let temp = tempfile::tempdir().unwrap();
        for name in ["build", "cache", "dist-stage", "state", "transaction"] {
            paths::write_atomic(&temp.path().join(".ymb").join(name).join("keep"), name).unwrap();
        }
        let project = temp.path().join("mods/Example");
        paths::write_atomic(&temp.path().join("dist/old.zip"), "old release").unwrap();
        paths::write_atomic(&project.join("config/generator/Cargo.toml"), "authored").unwrap();
        paths::write_atomic(&project.join("config/patch/keep.yaml"), "authored").unwrap();
        paths::write_atomic(&project.join("config/dist/package.zip"), "generated").unwrap();
        paths::write_atomic(&project.join("config/generator/target/output"), "generated").unwrap();
        paths::write_atomic(&project.join("config/.ymb/g/compiled"), "generated").unwrap();
        paths::write_atomic(
            &temp.path().join(".ymb/mods/example/compiler/cached"),
            "generated",
        )
        .unwrap();
        assert!(clean(temp.path()).is_err());
        assert!(temp.path().join(".ymb/build/keep").is_file());
        fs::remove_dir_all(temp.path().join(".ymb/transaction")).unwrap();
        paths::write_atomic(
            &temp.path().join(layout::LOCAL_CONFIG),
            format!("version: {}\n", metadata::CONFIG_VERSION),
        )
        .unwrap();
        clean(temp.path()).unwrap();
        assert!(temp.path().join(".ymb/state/keep").is_file());
        assert!(temp.path().join(layout::LOCAL_CONFIG).is_file());
        assert!(!temp.path().join(".ymb/build").exists());
        assert!(!temp.path().join(".ymb/cache").exists());
        assert!(!temp.path().join(".ymb/dist-stage").exists());
        assert!(!temp.path().join("dist").exists());
        assert!(project.join("config/dist/package.zip").is_file());
        assert!(project.join("config/generator/target/output").is_file());
        assert!(project.join("config/.ymb/g/compiled").is_file());
        assert!(!temp.path().join(".ymb/mods").exists());
        assert!(project.join("config/patch/keep.yaml").is_file());
        assert!(project.join("config/generator/Cargo.toml").is_file());
    }

    #[test]
    fn clean_cannot_remove_work_while_a_builder_command_owns_it() {
        let temp = tempfile::tempdir().unwrap();
        let context = ymb::config::Context::resolve_recovery(Some(temp.path())).unwrap();
        let work = context.work.join("active");
        paths::write_atomic(&work, "in use").unwrap();
        let lock = ymb::operation_lock::OperationLock::acquire(&context, "build").unwrap();
        assert!(clean(temp.path()).is_err());
        assert_eq!(fs::read_to_string(&work).unwrap(), "in use");
        drop(lock);
        clean(temp.path()).unwrap();
        assert!(!work.exists());
    }

    #[test]
    fn clean_cannot_remove_game_data_from_a_custom_game_root() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        paths::write_atomic(
            &root.join(layout::CONFIG),
            format!(
                "version: {}\npaths:\n  gameRoot: dist\n",
                metadata::CONFIG_VERSION
            ),
        )
        .unwrap();
        let game = root.join("dist/GameData/A.ndf");
        paths::write_atomic(&game, "original game data").unwrap();
        assert!(clean(root).is_err());
        assert_eq!(fs::read_to_string(game).unwrap(), "original game data");
    }

    #[test]
    fn distribution_preparation_cannot_replace_configured_recovery_data() {
        let temp = tempfile::tempdir().unwrap();
        for recovery in [
            "dist/originals",
            ".ymb/dist-stage/originals",
            ".ymb/dist.previous/originals",
        ] {
            paths::write_atomic(
                &temp.path().join(layout::CONFIG),
                format!(
                    "version: {}\npaths:\n  recoveryRoot: {recovery}\n",
                    metadata::CONFIG_VERSION
                ),
            )
            .unwrap();
            let original = temp.path().join(recovery).join("keep");
            paths::write_atomic(&original, "saved original").unwrap();
            assert!(check_distribution_paths(temp.path()).is_err());
            assert_eq!(fs::read_to_string(&original).unwrap(), "saved original");
        }
    }

    #[test]
    fn saving_an_executable_keeps_existing_archives() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let source = root.join("built.exe");
        let archive = root.join("dist/existing.zip");
        paths::write_atomic(&source, "new executable").unwrap();
        paths::write_atomic(&archive, "existing release").unwrap();
        save_executable(root, &source).unwrap();
        assert_eq!(fs::read_to_string(archive).unwrap(), "existing release");
        assert_eq!(
            fs::read_to_string(root.join("dist/YMB.exe")).unwrap(),
            "new executable"
        );
    }

    #[cfg(windows)]
    #[test]
    fn clean_compiler_caches_quarantines_locked_files_and_clears_target() {
        use std::process::Stdio;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let locked = root.join(".ymb/target/debug/build/clap_derive/out/locked_image.exe");
        let other = root.join(".ymb/target/debug/xtask.exe");
        fs::create_dir_all(locked.parent().unwrap()).unwrap();
        let system_root = std::env::var_os("SystemRoot").unwrap();
        let exe_src = PathBuf::from(system_root).join("System32\\sort.exe");
        fs::copy(&exe_src, &locked).unwrap();
        paths::write_atomic(&other, "ordinary artifact").unwrap();
        // A running Windows image holds a genuine SEC_IMAGE lock: DeleteFileW fails with
        // ERROR_ACCESS_DENIED (os error 5), while MoveFileExW (fs::rename) succeeds.
        let mut child = Command::new(&locked)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        assert!(
            child.try_wait().unwrap().is_none(),
            "helper process must stay alive to hold SEC_IMAGE lock"
        );
        let result = clean_compiler_caches(root);
        let stale_count = fs::read_dir(root.join(".ymb/stale"))
            .map(|entries| entries.filter_map(std::result::Result::ok).count())
            .unwrap_or(0);
        let _ = child.kill();
        let _ = child.wait();
        let quarantined = result.unwrap();
        assert_eq!(quarantined, 1);
        assert!(
            !root.join(".ymb/target").exists(),
            ".ymb/target must be completely removed after quarantining locked files"
        );
        assert_eq!(stale_count, 1);
    }
}
mod messages;
