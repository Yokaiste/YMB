use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

use crate::{Diagnostic, Result, t};

pub fn display(path: impl AsRef<Path>) -> String {
    let original = path.as_ref().to_string_lossy();
    let normalized = original.replace('\\', "/");
    let plain = if let Some(rest) = normalized.strip_prefix("//?/UNC/") {
        format!("//{rest}")
    } else if let Some(rest) = normalized.strip_prefix("//?/").filter(|rest| {
        rest.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && rest.as_bytes().get(1..3) == Some(b":/")
    }) {
        rest.to_owned()
    } else {
        return if normalized.starts_with("//?/") {
            original.into_owned()
        } else {
            normalized
        };
    };
    let drive = !plain.starts_with("//");
    if plain.encode_utf16().count() < 260
        && plain
            .split('/')
            .skip(usize::from(drive))
            .all(|part| !unsafe_segment(part))
    {
        plain
    } else {
        original.into_owned()
    }
}

pub fn relative(value: &str) -> Result<String> {
    let value = value.replace('\\', "/");
    if value.starts_with('/') || value.as_bytes().get(1) == Some(&b':') {
        return Err(path_error(&value, t!(paths_relative_only)));
    }
    let mut parts = Vec::new();
    for part in value.split('/') {
        match part {
            "" | "." => (),
            ".." => {
                if parts.pop().is_none() {
                    return Err(path_error(&value, t!(paths_escapes_root)));
                }
            }
            _ => {
                if unsafe_segment(part) {
                    return Err(path_error(&value, t!(paths_unsafe_segment)));
                }
                parts.push(part);
            }
        }
    }
    if parts.is_empty() {
        return Err(path_error(&value, t!(paths_empty_path)));
    }
    Ok(parts.join("/"))
}

pub fn game_relative(value: &str) -> Result<String> {
    let normalized = relative(value)?;
    if !(normalized.starts_with("GameData/") || normalized.starts_with("CommonData/")) {
        return Err(path_error(value, t!(paths_game_root_only)));
    }
    Ok(normalized)
}

pub fn identifier(value: &str) -> Result<String> {
    if value.is_empty()
        || matches!(value, "." | "..")
        || unsafe_segment(value)
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(Diagnostic::new(
            "ConfigError",
            t!(paths_invalid_id, value = value),
            t!(paths_id_hint),
        ));
    }
    Ok(value.into())
}

pub(crate) fn unsafe_segment(segment: &str) -> bool {
    let stem = segment
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    segment
        .chars()
        .any(|c| c.is_control() || "<>:\"|?*".contains(c))
        || segment.ends_with(['.', ' '])
        || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || segment.eq_ignore_ascii_case("CONIN$")
        || segment.eq_ignore_ascii_case("CONOUT$")
        || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|s| {
                matches!(
                    s,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
}

pub fn key(value: impl AsRef<str>) -> String {
    let trimmed = value.as_ref().trim_end_matches(['/', '\\']);
    let mut out = String::with_capacity(trimmed.len());
    if trimmed.is_ascii() {
        for b in trimmed.bytes() {
            out.push(if b == b'\\' {
                '/'
            } else {
                b.to_ascii_uppercase() as char
            });
        }
        return out;
    }
    for ch in trimmed.chars() {
        if ch == '\\' {
            out.push('/');
        } else if ch.is_ascii() {
            out.push(ch.to_ascii_uppercase());
        } else {
            let mut upper = ch.to_uppercase();
            let first = upper.next().unwrap();
            out.push(if upper.next().is_none() { first } else { ch });
        }
    }
    out
}

pub fn strip_prefix<'a>(root: &Path, path: &'a Path) -> Option<&'a Path> {
    let mut remaining = path.components();
    for part in root.components() {
        if key(part.as_os_str().to_string_lossy())
            != key(remaining.next()?.as_os_str().to_string_lossy())
        {
            return None;
        }
    }
    Some(remaining.as_path())
}

pub(crate) fn absolute(path: &Path) -> Result<PathBuf> {
    std::path::absolute(path).map_err(|e| Diagnostic::io(path, e))
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => (),
            Component::ParentDir => {
                if !matches!(
                    out.components().next_back(),
                    Some(Component::RootDir | Component::Prefix(_)) | None
                ) {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn canonical_missing(path: &Path) -> Result<PathBuf> {
    let path = normalize_lexical(&absolute(path)?);
    let mut existing = path.as_path();
    let mut suffix = Vec::new();
    let mut resolved = loop {
        let mut attempts = 0;
        let resolved = loop {
            let result = fs::canonicalize(existing).and_then(|resolved| {
                if fs::canonicalize(existing)? == resolved {
                    Ok(resolved)
                } else {
                    Err(std::io::ErrorKind::WouldBlock.into())
                }
            });
            match result {
                Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied && attempts < 8 => {
                    attempts += 1;
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                res => break res,
            }
        };
        match resolved {
            Ok(resolved) => break resolved,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => (),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                return Err(Diagnostic::new(
                    "CommandError",
                    t!(paths_path_moved),
                    t!(paths_path_moved_hint),
                )
                .at(existing)
                .code("E13"));
            }
            Err(err) => return Err(Diagnostic::io(existing, err)),
        }
        suffix.push(
            existing
                .file_name()
                .ok_or_else(|| path_error(&path, t!(paths_no_parent)))?
                .to_owned(),
        );
        existing = existing
            .parent()
            .ok_or_else(|| path_error(&path, t!(paths_no_parent)))?;
    };
    for part in suffix.into_iter().rev() {
        resolved.push(part);
    }
    Ok(resolved)
}

fn overlaps_keys(a: &Path, b: &Path) -> bool {
    let a = key(a.to_string_lossy());
    let b = key(b.to_string_lossy());
    a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

pub fn overlaps(a: &Path, b: &Path) -> Result<bool> {
    Ok(overlaps_keys(
        &canonical_missing(a)?,
        &canonical_missing(b)?,
    ))
}

pub fn resolve(root: &Path, input: &str) -> Result<PathBuf> {
    let rel = relative(input)?;
    let candidate = root.join(rel);
    assert_no_links(root, &candidate)?;
    Ok(candidate)
}

pub fn is_link_at(path: &Path, metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::{ffi::OsStrExt, fs::MetadataExt};
        use windows_sys::Win32::{
            Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
            Storage::FileSystem::{
                CreateFileW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO,
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
                FILE_SHARE_READ, FILE_SHARE_WRITE, FileAttributeTagInfo,
                GetFileInformationByHandleEx, OPEN_EXISTING,
            },
        };
        const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
        const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
            // Add the verbatim prefix when an absolute path approaches MAX_PATH.
            let is_verbatim =
                wide.starts_with(&[b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16])
                    || wide.starts_with(&[b'\\' as u16, b'\\' as u16, b'.' as u16, b'\\' as u16]);
            if wide.len() >= 248 && path.is_absolute() && !is_verbatim {
                for u in &mut wide {
                    if *u == b'/' as u16 {
                        *u = b'\\' as u16;
                    }
                }
                let mut prefixed = Vec::with_capacity(wide.len() + 8);
                if wide.starts_with(&[b'\\' as u16, b'\\' as u16]) {
                    prefixed.extend("\\\\?\\UNC\\".encode_utf16());
                    prefixed.extend_from_slice(&wide[2..]);
                } else {
                    prefixed.extend("\\\\?\\".encode_utf16());
                    prefixed.extend_from_slice(&wide);
                }
                wide = prefixed;
            }
            wide.push(0);
            unsafe {
                let handle = CreateFileW(
                    wide.as_ptr(),
                    0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                    std::ptr::null_mut(),
                );
                if handle == INVALID_HANDLE_VALUE {
                    return true;
                }
                let mut info: FILE_ATTRIBUTE_TAG_INFO = std::mem::zeroed();
                let ok = GetFileInformationByHandleEx(
                    handle,
                    FileAttributeTagInfo,
                    (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
                    std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
                );
                CloseHandle(handle);
                if ok == 0 {
                    return true;
                }
                return matches!(
                    info.ReparseTag,
                    IO_REPARSE_TAG_SYMLINK | IO_REPARSE_TAG_MOUNT_POINT
                );
            }
        }
    }
    let _ = path;
    false
}

pub fn assert_no_links(root: &Path, target: &Path) -> Result<()> {
    let rel =
        strip_prefix(root, target).ok_or_else(|| path_error(target, t!(paths_escapes_root)))?;
    let mut cursor = root.to_owned();
    for part in std::iter::once(None).chain(rel.components().map(Some)) {
        if let Some(part) = part {
            if !matches!(part, Component::Normal(_)) {
                return Err(path_error(target, t!(paths_unsafe_segment)));
            }
            cursor.push(part.as_os_str());
        }
        match fs::symlink_metadata(&cursor) {
            Ok(meta) if is_link_at(&cursor, &meta) => {
                return Err(path_error(&cursor, t!(paths_links_forbidden)));
            }
            Ok(_) => (),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(err) => return Err(Diagnostic::io(&cursor, err)),
        }
    }
    Ok(())
}

pub fn temporary_sibling(path: &Path) -> PathBuf {
    path.with_file_name(format!(".ymb-{}.tmp", crate::unique_id()))
}

pub fn rename(source: &Path, destination: &Path) -> std::io::Result<()> {
    retry_windows(|| fs::rename(source, destination))
}

pub fn retry_windows<T>(mut op: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    const DELAYS_MS: &[u64] = &[5, 10, 20, 40, 80, 100, 100, 100, 100, 100, 100, 100];
    let mut attempts = 0;
    loop {
        match op() {
            Err(err)
                if cfg!(windows)
                    && matches!(err.raw_os_error(), Some(5 | 32 | 33))
                    && attempts < DELAYS_MS.len() =>
            {
                std::thread::sleep(std::time::Duration::from_millis(DELAYS_MS[attempts]));
                attempts += 1;
            }
            result => return result,
        }
    }
}

/// Atomically replace `target` with `staged`, preserving a rollback backup if `target` exists.
pub fn atomic_swap_dir(target: &Path, staged: &Path, backup: &Path) -> Result<()> {
    let exists = |path: &Path| -> Result<Option<fs::Metadata>> {
        match fs::symlink_metadata(path) {
            Ok(meta) => Ok(Some(meta)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(Diagnostic::io(path, err)),
        }
    };
    let had_target = exists(target)?.is_some();
    if let Some(meta) = exists(backup)? {
        if meta.is_dir() && !is_link_at(backup, &meta) {
            retry_windows(|| fs::remove_dir_all(backup)).map_err(|e| Diagnostic::io(backup, e))?;
        } else {
            retry_windows(|| fs::remove_file(backup)).map_err(|e| Diagnostic::io(backup, e))?;
        }
    }
    if had_target {
        rename(target, backup).map_err(|e| Diagnostic::io(target, e))?;
    }
    if let Err(err) = rename(staged, target) {
        let mut diag = Diagnostic::io(target, err);
        if had_target && let Err(rollback_err) = rename(backup, target) {
            diag = diag.detail(format!(
                "Rollback from {} also failed: {rollback_err}",
                display(backup)
            ));
        }
        return Err(diag);
    }
    if had_target {
        let _ = retry_windows(|| fs::remove_dir_all(backup));
    }
    Ok(())
}

/// Native OS exclusive file lock backed by Rust's `std::fs::File::try_lock()`.
/// Owner metadata is written to a sibling `.owner` file so other processes on Windows
/// can read who holds the lock without hitting `ERROR_LOCK_VIOLATION`.
pub struct FileLock {
    file: File,
    path: PathBuf,
    owner_path: PathBuf,
}

impl FileLock {
    pub fn owner_file(lock_path: &Path) -> PathBuf {
        let mut name = lock_path.as_os_str().to_os_string();
        name.push(".owner");
        PathBuf::from(name)
    }

    pub fn try_acquire(path: &Path, owner_note: &str) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|e| Diagnostic::io(parent, e))?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(|e| Diagnostic::io(path, e))?;
        let owner_path = Self::owner_file(path);
        match file.try_lock() {
            Ok(()) => {
                let _ = write_atomic_volatile(&owner_path, owner_note.as_bytes());
                Ok(Self {
                    file,
                    path: path.to_owned(),
                    owner_path,
                })
            }
            Err(fs::TryLockError::WouldBlock) => {
                let existing = fs::read_to_string(&owner_path).unwrap_or_default();
                let pid = existing.trim();
                let pid = if pid.is_empty() { "unknown" } else { pid };
                Err(Diagnostic::new(
                    "CommandError",
                    t!(cli_lock_busy, pid = pid),
                    t!(cli_lock_hint),
                )
                .at(path)
                .code("E1"))
            }
            Err(fs::TryLockError::Error(err)) => Err(Diagnostic::io(path, err)),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.owner_path);
        let _ = self.file.unlock();
    }
}

pub fn write_atomic(path: &Path, bytes: impl AsRef<[u8]>) -> Result<()> {
    atomic_write(path, true, |f| f.write_all(bytes.as_ref()))
}

pub fn write_atomic_volatile(path: &Path, bytes: impl AsRef<[u8]>) -> Result<()> {
    atomic_write(path, false, |f| f.write_all(bytes.as_ref()))
}

pub fn copy_atomic(source: &Path, destination: &Path) -> Result<()> {
    let mut input = File::open(source).map_err(|e| Diagnostic::io(source, e))?;
    atomic_write(destination, true, |out| {
        std::io::copy(&mut input, out).map(|_| ())
    })
}

fn atomic_write(
    path: &Path,
    durable: bool,
    write: impl FnOnce(&mut File) -> std::io::Result<()>,
) -> Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| Diagnostic::io(parent, e))?;
    }
    let temporary = temporary_sibling(path);
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|e| Diagnostic::io(&temporary, e))?;
        write(&mut file).map_err(|e| Diagnostic::io(&temporary, e))?;
        if durable {
            file.sync_all().map_err(|e| Diagnostic::io(&temporary, e))?;
        }
        drop(file);
        rename(&temporary, path).map_err(|e| Diagnostic::io(path, e))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

pub fn remove_tree(root: &Path, target: &Path) -> Result<()> {
    // Normalize relative/absolute mix before symlink checks so symlinks are never followed.
    let abs_root = normalize_lexical(&absolute(root)?);
    let abs_target = normalize_lexical(&absolute(target)?);
    assert_no_links(&abs_root, &abs_target)?;
    let root = canonical_missing(&abs_root)?;
    let target = canonical_missing(&abs_target)?;
    if target == root || strip_prefix(&root, &target).is_none() {
        return Err(path_error(&target, t!(paths_remove_root_forbidden)));
    }
    if target
        .try_exists()
        .map_err(|e| Diagnostic::io(&target, e))?
    {
        check_tree(&target)?;
        retry_windows(|| fs::remove_dir_all(&target)).map_err(|e| Diagnostic::io(&target, e))?;
    }
    Ok(())
}

pub fn hash_file(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut file = File::open(path).map_err(|e| Diagnostic::io(path, e))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        let n = file
            .read(&mut buffer)
            .map_err(|e| Diagnostic::io(path, e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(crate::hex(&hasher.finalize()))
}

pub fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let input = File::open(path).map_err(|e| Diagnostic::io(path, e))?;
    let meta = input.metadata().map_err(|e| Diagnostic::io(path, e))?;
    let too_large = || {
        Diagnostic::new(
            "InputError",
            t!(paths_file_too_large, limit = limit),
            t!(paths_file_too_large_hint),
        )
        .at(path)
        .code("E9")
    };
    if !meta.is_file() {
        return Err(Diagnostic::new(
            "InputError",
            t!(paths_not_regular_file),
            t!(paths_choose_file_hint),
        )
        .at(path));
    }
    if meta.len() > limit {
        return Err(too_large());
    }
    let cap = usize::try_from(meta.len().saturating_add(1)).map_err(|_| too_large())?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(cap).map_err(|e| {
        Diagnostic::new("InputError", e.to_string(), t!(paths_memory_hint)).at(path)
    })?;
    input
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| Diagnostic::io(path, e))?;
    if bytes.len() as u64 > limit {
        return Err(too_large());
    }
    Ok(bytes)
}

pub fn copy_tree(source: &Path, target: &Path) -> Result<()> {
    copy_tree_inner(source, target, &[], true)
}

pub fn copy_tree_volatile(source: &Path, target: &Path) -> Result<()> {
    copy_tree_inner(source, target, &[], false)
}

pub fn copy_tree_filtered(source: &Path, target: &Path, skip: &[&str]) -> Result<()> {
    copy_tree_inner(source, target, skip, true)
}

pub fn copy_tree_filtered_volatile(source: &Path, target: &Path, skip: &[&str]) -> Result<()> {
    copy_tree_inner(source, target, skip, false)
}

pub fn walk(root: &Path, reject_links: bool) -> Result<Vec<PathBuf>> {
    if !root.try_exists().map_err(|e| Diagnostic::io(root, e))? {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    visit(root, &[], reject_links, false, |p, _| out.push(p))?;
    out.sort_by_cached_key(|p| key(p.to_string_lossy()));
    Ok(out)
}

pub fn entries(root: &Path, skip: &[&str]) -> Result<Vec<PathBuf>> {
    let skip_keys: Vec<String> = skip.iter().map(key).collect();
    let mut out = Vec::new();
    visit(root, &skip_keys, true, true, |p, _| out.push(p))?;
    out.sort_by_cached_key(|p| key(p.to_string_lossy()));
    Ok(out)
}

pub fn check_tree(root: &Path) -> Result<()> {
    visit(root, &[], true, true, |_, _| {})
}

fn skipped_keys(rel: &str, skip_keys: &[String]) -> bool {
    if skip_keys.is_empty() {
        return false;
    }
    let rel = key(rel);
    skip_keys.iter().any(|p| {
        rel == *p
            || (rel.len() > p.len()
                && rel.starts_with(p.as_str())
                && rel.as_bytes()[p.len()] == b'/')
    })
}

fn visit(
    root: &Path,
    skip_keys: &[String],
    reject_links: bool,
    include_dirs: bool,
    mut on_entry: impl FnMut(PathBuf, bool),
) -> Result<()> {
    if reject_links {
        assert_no_links(root, root)?;
    }
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| Diagnostic::io(&dir, e))? {
            let path = entry.map_err(|e| Diagnostic::io(&dir, e))?.path();
            let meta = fs::symlink_metadata(&path).map_err(|e| Diagnostic::io(&path, e))?;
            let is_link = is_link_at(&path, &meta);
            if !skip_keys.is_empty()
                && skipped_keys(
                    &path.strip_prefix(root).unwrap().to_string_lossy(),
                    skip_keys,
                )
            {
                if is_link && reject_links {
                    return Err(path_error(&path, t!(paths_links_forbidden)));
                }
                continue;
            }
            if is_link {
                if reject_links {
                    return Err(path_error(&path, t!(paths_links_forbidden)));
                }
                continue;
            }
            let is_dir = meta.is_dir();
            if is_dir {
                pending.push(path.clone());
                if !include_dirs {
                    continue;
                }
            } else if !meta.is_file() {
                if include_dirs {
                    return Err(path_error(&path, t!(paths_non_file_entry)));
                }
                continue;
            }
            on_entry(path, is_dir);
        }
    }
    Ok(())
}

fn copy_tree_inner(source: &Path, target: &Path, skip: &[&str], durable: bool) -> Result<()> {
    let skip_keys: Vec<String> = skip.iter().map(key).collect();
    let src_can = canonical_missing(source)?;
    let dst_can = canonical_missing(target)?;
    if overlaps_keys(&src_can, &dst_can) {
        let excluded = strip_prefix(&src_can, &dst_can).is_some_and(|rel| {
            !rel.as_os_str().is_empty() && skipped_keys(&rel.to_string_lossy(), &skip_keys)
        });
        if !excluded {
            return Err(path_error(target, t!(paths_copy_overlap)));
        }
    }
    assert_no_links(target, target)?;
    let mut items = Vec::new();
    visit(source, &skip_keys, true, true, |p, is_dir| {
        items.push((p, is_dir));
    })?;
    items.sort_by_cached_key(|(p, _)| key(p.to_string_lossy()));
    fs::create_dir_all(target).map_err(|e| Diagnostic::io(target, e))?;
    // Because `items` is sorted in parent-before-child order, checking each destination
    // leaf catches every symlink at or below `target` without re-walking ancestors.
    for (src_path, is_dir) in items {
        let rel = src_path
            .strip_prefix(source)
            .unwrap()
            .to_str()
            .ok_or_else(|| path_error(&src_path, t!(paths_invalid_unicode_name)))?;
        let dst = target.join(relative(rel)?);
        match fs::symlink_metadata(&dst) {
            Ok(meta) if is_link_at(&dst, &meta) => {
                return Err(path_error(&dst, t!(paths_links_forbidden)));
            }
            Ok(_) => (),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => (),
            Err(err) => return Err(Diagnostic::io(&dst, err)),
        }
        if is_dir {
            fs::create_dir_all(&dst).map_err(|e| Diagnostic::io(&dst, e))?;
        } else if durable {
            copy_atomic(&src_path, &dst)?;
        } else {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(|e| Diagnostic::io(parent, e))?;
            }
            // Stream rather than `fs::copy` so source read-only attributes are not copied.
            let mut input = File::open(&src_path).map_err(|e| Diagnostic::io(&src_path, e))?;
            let mut output = File::create(&dst).map_err(|e| Diagnostic::io(&dst, e))?;
            std::io::copy(&mut input, &mut output).map_err(|e| Diagnostic::io(&dst, e))?;
        }
    }
    Ok(())
}

fn path_error(path: impl AsRef<Path>, reason: &str) -> Box<Diagnostic> {
    Diagnostic::new("LayoutError", reason, t!(common_path_hint)).at(path)
}
