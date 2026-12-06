use super::*;

pub(super) use ymb_core::paths::rename;

const NEXT: &str = ".ymb-install-next";
pub(super) const STAGE_MARKER: &str = ".ymb-stage";
pub(super) const STAGE_OWNER: &str = "YMB staged update\n";

pub(super) fn prepare_next(root: &Path, work: &Path) -> Result<PathBuf> {
    let next = paths::resolve(root, NEXT)?;
    if next.exists() {
        return Err(unrecognized_next());
    }
    // Mark the folder inside owned work before making it visible beside YMB.
    with_work(work, "stage", |stage| {
        paths::write_atomic(&stage.join(STAGE_MARKER), STAGE_OWNER)?;
        rename(stage, &next).map_err(|e| Diagnostic::io(&next, e))
    })?;
    Ok(next)
}

fn has_stage_marker(directory: &Path) -> Result<bool> {
    let marker = paths::resolve(directory, STAGE_MARKER)?;
    Ok(paths::read_limited(&marker, STAGE_OWNER.len() as u64)
        .ok()
        .as_deref()
        == Some(STAGE_OWNER.as_bytes()))
}

fn unrecognized_next() -> Box<Diagnostic> {
    error(crate::messages::text(
        "deploy.transaction.recover.an_unrecognized_ymb_install_next_folder_already",
    ))
}

pub fn recover(root: &Path, work: &Path) -> Result<()> {
    let live = root.join("YMB");
    let before = work.join("before");
    let next = paths::resolve(root, NEXT)?;
    let phase = paths::resolve(work, "phase.json")?;
    if next.exists() && !has_stage_marker(&next)? {
        return Err(unrecognized_next());
    }
    let staged_live = has_stage_marker(&live)?;
    clear_interrupted_lock(&live)?;
    clear_interrupted_lock(&before)?;
    if before.exists() {
        let committed = paths::read_limited(&phase, 1024)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .is_some_and(|v| v["phase"] == "installed");
        if live.exists() {
            if !committed && !staged_live {
                return Err(error(crate::messages::text(
                    "deploy.transaction.recover.an_interrupted_update_found_an_unrecognized_ymb",
                )));
            }
            remove(work, &before)?;
        } else {
            rename(&before, &live).map_err(|e| Diagnostic::io(&live, e))?;
        }
    }
    if staged_live {
        let marker = live.join(STAGE_MARKER);
        fs::remove_file(&marker).map_err(|e| Diagnostic::io(&marker, e))?;
    }
    remove(root, &next)?;
    remove(work, &work.join("stage"))?;
    if phase.exists() {
        fs::remove_file(&phase).map_err(|e| Diagnostic::io(&phase, e))?;
    }
    Ok(())
}
pub(super) fn install(
    root: &Path,
    work: &Path,
    next: &Path,
    old_lock: &mut Option<OperationLock>,
) -> Result<()> {
    let live = root.join("YMB");
    let before = work.join("before");
    let phase = work.join("phase.json");
    let mut new_lock = lock_builder(next)?;
    paths::write_atomic(
        &phase,
        serde_json::to_vec(&json!({"phase":"prepared"})).unwrap(),
    )?;
    // Windows cannot rename these directories with open lock handles; live owner PIDs still exclude YMB commands.
    new_lock.close_handle_for_move();
    if let Some(lock) = old_lock.as_mut() {
        lock.close_handle_for_move();
    }
    if live.exists() {
        rename(&live, &before).map_err(|e| Diagnostic::io(&live, e))?;
        if let Some(lock) = old_lock.as_mut() {
            lock.relocated(builder_lock_root(&before));
        }
    }
    if let Err(e) = rename(next, &live) {
        if before.exists() {
            rename(&before, &live).map_err(|restore| {
                error(crate::messages::format(
                    "deploy.transaction.install.install_failed_e_restore_failed_restore_keep",
                    &[("E", format!("{e}")), ("RESTORE", format!("{restore}"))],
                ))
            })?;
        }
        if let Some(lock) = old_lock.as_mut() {
            lock.relocated(builder_lock_root(&live));
        }
        return Err(Diagnostic::io(&live, e));
    }
    new_lock.relocated(builder_lock_root(&live));
    paths::write_atomic(
        &phase,
        serde_json::to_vec(&json!({"phase":"installed"})).unwrap(),
    )?;
    if let Some(lock) = old_lock.as_mut() {
        lock.release()?;
    }
    new_lock.release()?;
    let marker = live.join(STAGE_MARKER);
    if marker.exists() {
        fs::remove_file(&marker).map_err(|e| Diagnostic::io(&marker, e))?;
    }
    remove(work, &before)?;
    fs::remove_file(&phase).map_err(|e| Diagnostic::io(&phase, e))?;
    Ok(())
}
