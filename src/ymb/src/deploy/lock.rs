use super::*;

const INSTALLER_OWNER: &[u8] = b"YMB mod installer\n";
const BUILDER_LOCK_OWNER: &str = "YMB mod installer";

pub(super) fn lock_installation(root: &Path, work: &Path) -> Result<fs::File> {
    let owner = work.join("owner");
    let lock = work.join("lock");
    paths::assert_no_links(root, &owner)?;
    paths::assert_no_links(root, &lock)?;
    fs::create_dir_all(work).map_err(|e| Diagnostic::io(work, e))?;
    let read_owner = || paths::read_limited(&owner, INSTALLER_OWNER.len() as u64).ok();
    if read_owner().as_deref() != Some(INSTALLER_OWNER) {
        // An interrupted first run may have created only the empty lock or part of the owner marker.
        for entry in fs::read_dir(work).map_err(|e| Diagnostic::io(work, e))? {
            let entry = entry.map_err(|e| Diagnostic::io(work, e))?;
            if (entry.file_name() == "owner"
                && read_owner().is_some_and(|bytes| INSTALLER_OWNER.starts_with(&bytes)))
                || (entry.file_name() == "lock"
                    && entry.metadata().is_ok_and(|m| m.is_file() && m.len() == 0))
            {
                continue;
            }
            return Err(error(crate::messages::text(
                "deploy.mod.run.ymb_install_exists_without_its_installer_marker",
            )));
        }
    }
    let mut options = fs::OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Permit reading and writing, but retain the lock file while another installer has it open.
        options.share_mode(1 | 2);
    }
    let file = options.open(&lock).map_err(|e| Diagnostic::io(&lock, e))?;
    file.try_lock().map_err(|_| {
        error(crate::messages::text(
            "deploy.mod.run.another_mod_installer_is_running_in_this",
        ))
    })?;
    if read_owner().as_deref() != Some(INSTALLER_OWNER) {
        let mut marker = fs::File::create(&owner).map_err(|e| Diagnostic::io(&owner, e))?;
        marker
            .write_all(INSTALLER_OWNER)
            .and_then(|()| marker.sync_all())
            .map_err(|e| Diagnostic::io(&owner, e))?;
    }
    Ok(file)
}

pub(super) fn finish_installation(work: &Path, lock: fs::File) -> Result<()> {
    use std::io::ErrorKind::{DirectoryNotEmpty, NotFound};
    let owner = work.join("owner");
    let lock_path = work.join("lock");
    // Keep the ownership marker until the scratch files are gone.
    for entry in fs::read_dir(work).map_err(|e| Diagnostic::io(work, e))? {
        let path = entry.map_err(|e| Diagnostic::io(work, e))?.path();
        if path != owner && path != lock_path {
            paths::assert_no_links(work, &path)?;
            if path.is_dir() {
                remove(work, &path)?;
            } else {
                fs::remove_file(&path).map_err(|e| Diagnostic::io(&path, e))?;
            }
        }
    }
    fs::remove_file(&owner).map_err(|e| Diagnostic::io(&owner, e))?;
    drop(lock);
    match fs::remove_file(&lock_path) {
        Ok(()) => (),
        Err(error) if error.kind() == NotFound => (),
        // Another Windows installer can start as soon as our handle closes.
        Err(error) if cfg!(windows) && error.raw_os_error() == Some(32) => return Ok(()),
        Err(error) => return Err(Diagnostic::io(&lock_path, error)),
    }
    match fs::remove_dir(work) {
        Ok(()) => Ok(()),
        Err(error) if matches!(error.kind(), NotFound | DirectoryNotEmpty) => Ok(()),
        Err(error) => Err(Diagnostic::io(work, error)),
    }
}

pub(super) fn lock_builder(builder: &Path) -> Result<OperationLock> {
    let root = builder_lock_root(builder);
    paths::assert_no_links(builder, &root)?;
    OperationLock::acquire_at(&root, BUILDER_LOCK_OWNER).map_err(|cause| {
        if cause.category == "CommandError" {
            error(crate::messages::text(
                "deploy.lock.acquire.another_command_is_using_ymb_close_it",
            ))
            .at(&root)
        } else {
            cause
        }
    })
}
pub(super) fn clear_interrupted_lock(builder: &Path) -> Result<()> {
    let root = builder_lock_root(builder);
    paths::assert_no_links(builder, &root)?;
    OperationLock::clear_interrupted(&root, BUILDER_LOCK_OWNER)
}
