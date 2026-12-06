use super::*;

pub fn copy_tree(source: &Path, target: &Path) -> Result<()> {
    copy_tree_filtered(source, target, &[])
}

pub fn copy_tree_volatile(source: &Path, target: &Path) -> Result<()> {
    copy_tree_filtered_volatile(source, target, &[])
}

fn prepare_skip(skip: &[&str]) -> Vec<String> {
    skip.iter().map(key).collect()
}

fn skipped_keys(relative: &str, skip_keys: &[String]) -> bool {
    if skip_keys.is_empty() {
        return false;
    }
    let relative = key(relative);
    skip_keys.iter().any(|path| {
        relative == *path
            || (relative.len() > path.len()
                && relative.starts_with(path.as_str())
                && relative.as_bytes()[path.len()] == b'/')
    })
}

pub fn walk(root: &Path, reject_links: bool) -> Result<Vec<PathBuf>> {
    if !root.try_exists().map_err(|e| Diagnostic::io(root, e))? {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    visit(root, &[], reject_links, false, |path, _| result.push(path))?;
    result.sort_by_cached_key(|path| key(path.to_string_lossy()));
    Ok(result)
}

pub fn entries(root: &Path, skip: &[&str]) -> Result<Vec<PathBuf>> {
    let skip_keys = prepare_skip(skip);
    let mut result = Vec::new();
    visit(root, &skip_keys, true, true, |path, _| result.push(path))?;
    result.sort_by_cached_key(|path| key(path.to_string_lossy()));
    Ok(result)
}

pub fn check_tree(root: &Path) -> Result<()> {
    visit(root, &[], true, true, |_, _| {})
}

fn visit(
    root: &Path,
    skip_keys: &[String],
    reject_links: bool,
    include_directories: bool,
    mut entry_found: impl FnMut(PathBuf, bool),
) -> Result<()> {
    if reject_links {
        assert_no_links(root, root)?;
    }
    let mut pending = vec![root.to_owned()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory).map_err(|e| Diagnostic::io(&directory, e))? {
            let path = entry.map_err(|e| Diagnostic::io(&directory, e))?.path();
            let metadata = fs::symlink_metadata(&path).map_err(|e| Diagnostic::io(&path, e))?;
            let is_link = is_link_at(&path, &metadata);
            if !skip_keys.is_empty()
                && skipped_keys(
                    &path.strip_prefix(root).unwrap().to_string_lossy(),
                    skip_keys,
                )
            {
                if is_link && reject_links {
                    return Err(path_error(
                        &path.to_string_lossy(),
                        crate::messages::text(
                            "paths.tree.collect.this_authored_tree_contains_a_symlink_or",
                        ),
                    ));
                }
                continue;
            }
            if is_link {
                if reject_links {
                    return Err(path_error(
                        &path.to_string_lossy(),
                        crate::messages::text(
                            "paths.tree.collect.this_authored_tree_contains_a_symlink_or",
                        ),
                    ));
                }
                continue;
            }
            let is_dir = metadata.is_dir();
            if is_dir {
                pending.push(path.clone());
                if !include_directories {
                    continue;
                }
            } else if !metadata.is_file() {
                if include_directories {
                    return Err(path_error(
                        &path.to_string_lossy(),
                        crate::messages::text(
                            "paths.tree.collect.copy_sources_must_contain_regular_files_and",
                        ),
                    ));
                }
                continue;
            }
            entry_found(path, is_dir);
        }
    }
    Ok(())
}

pub fn copy_tree_filtered(source: &Path, target: &Path, skip: &[&str]) -> Result<()> {
    copy_tree_inner(source, target, skip, true)
}

/// Copy a directory tree into disposable staging without per-file fsync overhead.
pub fn copy_tree_filtered_volatile(source: &Path, target: &Path, skip: &[&str]) -> Result<()> {
    copy_tree_inner(source, target, skip, false)
}

fn copy_tree_inner(source: &Path, target: &Path, skip: &[&str], durable: bool) -> Result<()> {
    let skip_keys = prepare_skip(skip);
    let source_canonical = canonical_missing(source)?;
    let target_canonical = canonical_missing(target)?;
    let a = key(source_canonical.to_string_lossy());
    let b = key(target_canonical.to_string_lossy());
    let overlaps = a == b
        || (a.len() > b.len() && a.starts_with(b.as_str()) && a.as_bytes()[b.len()] == b'/')
        || (b.len() > a.len() && b.starts_with(a.as_str()) && b.as_bytes()[a.len()] == b'/');
    if overlaps {
        let excluded = strip_prefix(&source_canonical, &target_canonical).is_some_and(|relative| {
            !relative.as_os_str().is_empty()
                && skipped_keys(&relative.to_string_lossy(), &skip_keys)
        });
        if !excluded {
            return Err(path_error(
                &target.to_string_lossy(),
                crate::messages::text(
                    "paths.tree.copy_tree_filtered.copy_source_and_destination_must_not_overlap",
                ),
            ));
        }
    }
    assert_no_links(target, target)?;
    let mut items = Vec::new();
    visit(source, &skip_keys, true, true, |path, is_dir| {
        items.push((path, is_dir));
    })?;
    items.sort_by_cached_key(|(path, _)| key(path.to_string_lossy()));
    fs::create_dir_all(target).map_err(|e| Diagnostic::io(target, e))?;
    for (source_path, is_dir) in items {
        let relative = source_path
            .strip_prefix(source)
            .unwrap()
            .to_str()
            .ok_or_else(|| {
                path_error(
                    &source.to_string_lossy(),
                    crate::messages::text(
                        "paths.tree.copy_tree_filtered.filenames_must_be_valid_unicode",
                    ),
                )
            })?;
        let destination = resolve(target, relative)?;
        if is_dir {
            fs::create_dir_all(&destination).map_err(|e| Diagnostic::io(&destination, e))?;
        } else if durable {
            copy_atomic(&source_path, &destination)?;
        } else {
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent).map_err(|e| Diagnostic::io(parent, e))?;
            }
            fs::copy(&source_path, &destination).map_err(|e| Diagnostic::io(&destination, e))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_share_validation_and_preserve_hidden_files_and_empty_directories() {
        let root = std::env::temp_dir().join(format!("ymb-tree-{}", uuid::Uuid::new_v4()));
        let source = root.join("src");
        write_atomic(&source.join(".hidden/雪.bin"), [0, 255, 42]).unwrap();
        write_atomic(&source.join("ignored/data"), "skip").unwrap();
        write_atomic(&source.join("ignored-neighbor/data"), "keep").unwrap();
        fs::create_dir_all(source.join("empty/nested")).unwrap();
        let plain = root.join("plain");
        let filtered = root.join("filtered");
        let volatile = root.join("volatile");
        copy_tree(&source, &plain).unwrap();
        copy_tree_filtered(&source, &filtered, &["IGNORED/"]).unwrap();
        copy_tree_filtered_volatile(&source, &volatile, &["IGNORED/"]).unwrap();
        for target in [&plain, &filtered, &volatile] {
            assert_eq!(
                fs::read(target.join(".hidden/雪.bin")).unwrap(),
                [0, 255, 42]
            );
            assert!(target.join("empty/nested").is_dir());
            assert_eq!(
                fs::read(target.join("ignored-neighbor/data")).unwrap(),
                b"keep"
            );
        }
        assert!(plain.join("ignored/data").is_file());
        assert!(!filtered.join("ignored").exists());
        assert!(!volatile.join("ignored").exists());
        for skip in [&[][..], &["ignored"][..]] {
            let nested = source.join("nested");
            assert!(copy_tree_filtered(&source, &nested, skip).is_err());
            assert!(!nested.exists());
        }
        fs::remove_dir_all(root).unwrap();
    }
}
