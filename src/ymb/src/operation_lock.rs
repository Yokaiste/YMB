use crate::config::Context;
use std::{
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};
use ymb_core::{Diagnostic, Result, paths};

pub struct OperationLock {
    root: PathBuf,
    file: Option<fs::File>,
    token: String,
}
impl OperationLock {
    pub fn acquire(context: &Context, command: &str) -> Result<Self> {
        Self::acquire_at(&context.lock, command)
    }

    /// Acquire the operation lock at `root`, reclaiming stale locks left by dead local processes.
    pub fn acquire_at(root: &Path, command: &str) -> Result<Self> {
        check_lock_path(root, root)?;
        for attempt in 0..3 {
            if root.exists() {
                let reclaimed = reclaim(root, |owner| stale_lock(root, owner))?;
                if !reclaimed {
                    // If the holder released the lock concurrently while we inspected it, retry.
                    if !root.exists() && attempt < 2 {
                        continue;
                    }
                    return Err(lock_error(root));
                }
            }
            match Self::create(root, command) {
                Ok(lock) => return Ok(lock),
                Err(error)
                    if attempt < 2
                        && error.context.get("lockBusy") == Some(&serde_json::json!(true)) =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        Err(lock_error(root))
    }

    /// An installer holding its installation lock can clear an interrupted run of the same command.
    pub fn clear_interrupted(root: &Path, command: &str) -> Result<()> {
        reclaim(root, |owner| owner["command"].as_str() == Some(command))?;
        Ok(())
    }

    /// Claim an unused lock directory. Deployment also uses this for older builder layouts.
    pub fn create(root: &Path, command: &str) -> Result<Self> {
        check_lock_path(root, root)?;
        if let Some(parent) = root.parent() {
            fs::create_dir_all(parent).map_err(|e| Diagnostic::io(parent, e))?;
        }
        fs::create_dir(root).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                lock_error(root)
            } else {
                Diagnostic::io(root, e)
            }
        })?;
        let result = (|| -> Result<Self> {
            let token = uuid::Uuid::new_v4().to_string();
            let file_path = root.join("native.lock");
            let file = fs::OpenOptions::new()
                .create_new(true)
                .read(true)
                .write(true)
                .open(&file_path)
                .map_err(|e| Diagnostic::io(&file_path, e))?;
            file.try_lock().map_err(|_| lock_error(root))?;
            let owner = serde_json::json!({"token":token,"command":command,"pid":std::process::id(),"hostname":hostname(),"startedAt":timestamp()});
            paths::write_atomic(
                &root.join("owner.json"),
                serde_json::to_vec(&owner).unwrap(),
            )?;
            Ok(Self {
                root: root.to_owned(),
                file: Some(file),
                token,
            })
        })();
        if result.is_err() {
            let _ = fs::remove_file(root.join("native.lock"));
            let _ = fs::remove_dir(root);
        }
        result
    }

    pub fn close_handle_for_move(&mut self) {
        drop(self.file.take());
    }

    pub fn relocated(&mut self, root: PathBuf) {
        self.root = root;
    }

    pub fn release(&mut self) -> Result<()> {
        if self.token.is_empty() {
            return Ok(());
        }
        let owner = self.root.join("owner.json");
        let bytes = paths::read_limited(&owner, 16384)?;
        let recorded: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| lock_error(&self.root))?;
        if recorded["token"].as_str() != Some(&self.token) {
            return Err(lock_error(&self.root));
        }
        // Remove owner.json BEFORE releasing the OS file lock so any concurrent reclaimer sees
        // `read_owner() != observed` and refreshed directory mtime (age == 0), preventing a race
        // where a new acquirer recreates the lock before we remove native.lock and root.
        fs::remove_file(&owner).map_err(|e| Diagnostic::io(&owner, e))?;
        drop(self.file.take());
        let native = self.root.join("native.lock");
        match fs::remove_file(&native) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(Diagnostic::io(&native, e));
            }
            _ => {}
        }
        fs::remove_dir(&self.root).map_err(|e| Diagnostic::io(&self.root, e))?;
        self.token.clear();
        Ok(())
    }
}
impl Drop for OperationLock {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

fn lock_files(root: &Path) -> Result<Vec<std::ffi::OsString>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(root).map_err(|e| Diagnostic::io(root, e))? {
        let entry = entry.map_err(|e| Diagnostic::io(root, e))?;
        let name = entry.file_name();
        let temporary = name
            .to_str()
            .and_then(|s| s.strip_prefix(".ymb-"))
            .and_then(|s| s.strip_suffix(".tmp"))
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok());
        if !(name == "owner.json" || name == "native.lock" || temporary)
            || !entry
                .file_type()
                .map_err(|e| Diagnostic::io(&entry.path(), e))?
                .is_file()
        {
            return Err(Diagnostic::new(
                "LayoutError",
                crate::messages::text("state.lock.lock_error.unrecognized_contents"),
                crate::messages::text("state.lock.lock_error.choose_lock_folder"),
            )
            .at(entry.path()));
        }
        files.push(name);
    }
    Ok(files)
}

fn reclaim(root: &Path, abandoned: impl Fn(&serde_json::Value) -> bool) -> Result<bool> {
    let path = root.join("owner.json");
    check_lock_path(root, &path)?;
    let read_owner = || paths::read_limited(&path, 16384).ok();
    let observed = read_owner();
    let owner = observed
        .as_deref()
        .and_then(|bytes| serde_json::from_slice(bytes).ok())
        .unwrap_or_default();
    if !abandoned(&owner) {
        return Ok(false);
    }
    if owner["hostname"]
        .as_str()
        .is_some_and(|host| host != hostname())
    {
        return Err(lock_error(root));
    }
    let mut reclaim_name = root.as_os_str().to_os_string();
    reclaim_name.push(".reclaim");
    let gate = PathBuf::from(reclaim_name);
    let claim = gate.join("native.lock");
    check_lock_path(&gate, &claim)?;
    fs::create_dir_all(&gate).map_err(|e| Diagnostic::io(&gate, e))?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&claim)
        .map_err(|e| Diagnostic::io(&claim, e))?;
    file.try_lock().map_err(|_| lock_error(root))?;
    let result = (|| -> Result<bool> {
        if read_owner() != observed || !abandoned(&owner) {
            return Err(lock_error(root));
        }
        let files = lock_files(root)?;
        let native = root.join("native.lock");
        check_lock_path(root, &native)?;
        match fs::OpenOptions::new().read(true).write(true).open(&native) {
            Ok(handle) => handle.try_lock().map_err(|_| lock_error(root))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(Diagnostic::io(&native, error)),
        }
        // Windows needs the native handle closed for the move. The reclaim gate stays locked.
        let displaced = paths::temporary_sibling(root);
        paths::rename(root, &displaced).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound | std::io::ErrorKind::AlreadyExists => lock_error(root),
            _ => Diagnostic::io(root, e),
        })?;
        for name in files {
            let path = displaced.join(name);
            fs::remove_file(&path).map_err(|e| Diagnostic::io(&path, e))?;
        }
        fs::remove_dir(&displaced).map_err(|e| Diagnostic::io(&displaced, e))?;
        Ok(true)
    })();
    drop(file);
    let _ = fs::remove_file(&claim);
    let _ = fs::remove_dir(&gate);
    result
}

fn stale_lock(root: &Path, owner: &serde_json::Value) -> bool {
    let age = fs::metadata(root.join("owner.json"))
        .or_else(|_| fs::metadata(root))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .map_or(0, |d| d.as_secs());
    if let Some(pid) = owner["pid"]
        .as_u64()
        .filter(|p| *p > 0 && *p <= u32::MAX as u64)
    {
        if owner["hostname"].as_str() != Some(hostname().as_str()) {
            return false;
        }
        if !crate::platform::process_alive(pid as u32) {
            return true;
        }
        // Handle recycled PIDs: a lock older than 30s whose OS file lock is no longer held is stale.
        if age >= 30 {
            let native = root.join("native.lock");
            if let Ok(handle) = fs::OpenOptions::new().read(true).write(true).open(&native)
                && handle.try_lock().is_ok()
            {
                return true;
            }
        }
        return false;
    }
    age >= 30
}
fn check_lock_path(root: &Path, path: &Path) -> Result<()> {
    paths::assert_no_links(root, path).map_err(|error| {
        if error.category == "IoError" {
            lock_error(root).detail(error.to_string())
        } else {
            error
        }
    })
}
pub fn read_owner(root: &Path) -> Option<serde_json::Value> {
    let owner = root.join("owner.json");
    let bytes = paths::read_limited(&owner, 16384).ok()?;
    let mut parsed: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if let Some(obj) = parsed.as_object_mut() {
        obj.remove("token");
    }
    Some(parsed)
}

fn lock_error(path: &Path) -> Box<Diagnostic> {
    let mut diag = Diagnostic::new(
        "CommandError",
        crate::messages::text("state.lock.lock_error.ymb_s_operation_lock_is_busy_or"),
        crate::messages::text("state.lock.lock_error.wait_for_other_commands_to_finish_then"),
    )
    .at(path)
    .with("lockBusy", true);
    if let Some(owner) = read_owner(path) {
        diag = diag.with("lockOwner", owner);
    }
    diag
}
fn hostname() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "localhost".into())
}
fn timestamp() -> String {
    let seconds = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = seconds / 86400;
    let z = days as i64 + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.000Z",
        seconds % 86400 / 3600,
        seconds % 3600 / 60,
        seconds % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_owner_record_cannot_displace_a_held_native_lock() {
        let temp = tempfile::tempdir().unwrap();
        let context = Context::resolve_recovery(Some(temp.path())).unwrap();
        let first = OperationLock::acquire(&context, "sync").unwrap();
        let path = context.lock.join("owner.json");
        let mut record: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        record["pid"] = u32::MAX.into();
        let bytes = serde_json::to_vec(&record).unwrap();
        paths::write_atomic(&path, &bytes).unwrap();
        let result = OperationLock::acquire(&context, "cleanup");
        assert!(matches!(result, Err(error) if error.category == "CommandError"));
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(context.lock.join("native.lock").is_file());
        drop(first);
        OperationLock::acquire(&context, "recover").unwrap();
    }

    #[test]
    fn releasing_a_moved_lock_leaves_the_next_owner_in_place() {
        let temp = tempfile::tempdir().unwrap();
        let initial = temp.path().join("initial");
        let moved = temp.path().join("moved");
        let mut first = OperationLock::create(&initial, "installer").unwrap();
        first.close_handle_for_move();
        fs::rename(&initial, &moved).unwrap();
        first.relocated(moved.clone());
        first.release().unwrap();
        let second = OperationLock::create(&moved, "sync").unwrap();
        drop(first);
        assert!(OperationLock::create(&moved, "third").is_err());
        drop(second);
        assert!(!moved.exists());
    }

    #[test]
    fn an_interrupted_reclaim_does_not_block_the_next_command() {
        let root = tempfile::tempdir().unwrap();
        let context = Context::resolve_recovery(Some(root.path())).unwrap();
        paths::write_atomic(
            &context.lock.join("owner.json"),
            serde_json::to_vec(&serde_json::json!({"pid": u32::MAX, "hostname": hostname()}))
                .unwrap(),
        )
        .unwrap();
        fs::create_dir(context.lock.with_extension("reclaim")).unwrap();
        let unrelated = context.lock.join("saved.txt");
        paths::write_atomic(&unrelated, "keep").unwrap();
        assert!(OperationLock::acquire(&context, "fixture").is_err());
        assert_eq!(fs::read(&unrelated).unwrap(), b"keep");
        fs::remove_file(unrelated).unwrap();
        let lock = OperationLock::acquire(&context, "fixture").unwrap();
        assert!(OperationLock::acquire(&context, "other").is_err());
        drop(lock);
        assert!(!context.lock.exists());
    }
}
