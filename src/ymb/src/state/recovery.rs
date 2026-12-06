use super::*;

pub(super) fn rollback(context: &Context, journal: &Journal) -> Result<()> {
    if journal.roots != root_identity(context) {
        return Err(recovery(
            &context.journal,
            crate::messages::text(
                "state.recovery.rollback.configured_roots_differ_from_those_protected_by",
            ),
        ));
    }
    let mut seen = HashSet::new();
    for file in &journal.files {
        journal_path(context, &file.root, &file.path)?;
        if !seen.insert(format!("{:?}:{}", file.root, paths::key(&file.path))) {
            return Err(recovery(
                &context.journal,
                crate::messages::text(
                    "state.recovery.rollback.interrupted_journal_repeats_a_target",
                ),
            ));
        }
        if file.existed != file.hash.is_some()
            || file
                .postimages
                .iter()
                .flatten()
                .any(|hash| !valid_hash(hash))
        {
            return Err(recovery(
                &context.journal,
                crate::messages::text("state.recovery.rollback.invalid_protected_file_hashes"),
            ));
        }
        if file.existed {
            let name = file
                .snapshot
                .as_ref()
                .filter(|s| s.strip_suffix(".bin").is_some_and(valid_hash))
                .ok_or_else(|| {
                    recovery(
                        &context.journal,
                        crate::messages::text("state.recovery.rollback.interrupted_journal_has_an_invalid_snapshot_name"),
                    )
                })?;
            let snapshot = paths::resolve(&context.journal.join("snapshots"), name)?;
            if file.hash.as_ref().is_none_or(|hash| !valid_hash(hash))
                || paths::hash_file(&snapshot).ok().as_ref() != file.hash.as_ref()
            {
                return Err(recovery(
                    &snapshot,
                    crate::messages::text(
                        "state.recovery.rollback.rollback_snapshot_is_missing_or_damaged_no",
                    ),
                ));
            }
        }
        let absolute = journal_path(context, &file.root, &file.path)?;
        let actual = file_hash(&absolute)?;
        if actual != file.hash && !file.postimages.contains(&actual) {
            return Err(recovery(
                &absolute,
                crate::messages::text(
                    "state.recovery.rollback.the_file_changed_while_rollback_was_pending",
                ),
            ));
        }
    }
    check_swaps(context, journal, false)?;
    for file in journal.files.iter().rev() {
        let absolute = journal_path(context, &file.root, &file.path)?;
        if file.existed {
            if file_hash(&absolute).ok().flatten().as_ref() == file.hash.as_ref() {
                continue;
            }
            paths::copy_atomic(
                &context
                    .journal
                    .join("snapshots")
                    .join(file.snapshot.as_ref().unwrap()),
                &absolute,
            )?;
        } else if absolute.exists() {
            fs::remove_file(&absolute).map_err(|e| Diagnostic::io(&absolute, e))?;
        }
    }
    for swap in journal.directories.iter().rev() {
        let destination = paths::resolve(&context.work, &swap.path)?;
        let previous = paths::resolve(&context.work, &swap.previous)?;
        if previous.exists() {
            if destination.exists() {
                paths::remove_tree(&context.work, &destination)?;
            }
            paths::rename(&previous, &destination).map_err(|e| Diagnostic::io(&destination, e))?;
        } else if !swap.existed && destination.exists() {
            paths::remove_tree(&context.work, &destination)?;
        }
    }
    remove_journal(&context.journal)
}
pub(super) fn remove_journal(journal: &Path) -> Result<()> {
    let parent = journal.parent().unwrap_or(journal);
    let retired = paths::temporary_sibling(journal);
    match paths::rename(journal, &retired) {
        Ok(()) => paths::remove_tree(parent, &retired),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Diagnostic::io(journal, error)),
    }
}
pub fn prepare_pending(context: &Context, read_only: bool) -> Result<bool> {
    if !read_only {
        return recover_pending(context);
    }
    if context
        .journal
        .try_exists()
        .map_err(|e| Diagnostic::io(&context.journal, e))?
    {
        return Err(Diagnostic::new(
            "RecoveryError",
            crate::messages::text("commands.inspect.inspect.an_interrupted_operation_is_pending"),
            crate::messages::text(
                "commands.inspect.inspect.run_build_to_roll_back_the_interrupted",
            ),
        )
        .at(&context.journal));
    }
    Ok(false)
}
pub fn recover_pending(context: &Context) -> Result<bool> {
    if !context
        .journal
        .try_exists()
        .map_err(|e| Diagnostic::io(&context.journal, e))?
    {
        return Ok(false);
    }
    let path = context.journal.join("transaction.json");
    paths::assert_no_links(&context.journal, &path)?;
    if !path.try_exists().map_err(|e| Diagnostic::io(&path, e))? {
        return Err(recovery(
            &path,
            crate::messages::text(
                "state.recovery.recover_pending.transaction_has_no_format_version",
            ),
        ));
    }
    let bytes = paths::read_limited(&path, MAX_METADATA_BYTES as u64)?;
    let raw: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| recovery(&path, e.to_string()))?;
    let version = raw
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| {
            recovery(
                &path,
                crate::messages::text(
                    "state.recovery.recover_pending.transaction_has_no_format_version",
                ),
            )
        })?;
    if version != u64::from(metadata::JOURNAL_VERSION) {
        return Err(recovery(
            &path,
            crate::messages::format(
                "state.recovery.recover_pending.unsupported_transaction_version_version",
                &[("VERSION", version.to_string())],
            ),
        ));
    }
    let journal: Journal =
        serde_json::from_value(raw).map_err(|e| recovery(&path, e.to_string()))?;
    if journal.roots != root_identity(context) {
        return Err(recovery(
            &context.journal,
            crate::messages::text(
                "common.shared.configured_roots_differ_from_the_interrupted_operation",
            ),
        ));
    }
    for swap in &journal.directories {
        let valid_name = swap
            .previous
            .strip_prefix(".ymb-")
            .and_then(|s| s.strip_suffix(".tmp"))
            .is_some_and(|s| uuid::Uuid::parse_str(s).is_ok());
        if swap.path != "output" || !valid_name {
            return Err(recovery(
                &context.journal,
                crate::messages::text(
                    "state.recovery.recover_pending.invalid_interrupted_preview_path",
                ),
            ));
        }
        paths::resolve(&context.work, &swap.previous)?;
    }
    if journal.committed {
        let transaction = Transaction {
            context: context.clone(),
            journal,
        };
        transaction.finish()?;
        Ok(false)
    } else {
        rollback(context, &journal)?;
        Ok(true)
    }
}

pub(super) fn tree_hash(root: &Path, context: &Context) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut records = Vec::new();
    let mut pending = vec![PathBuf::new()];
    let mut cursor = 0;
    while cursor < pending.len() {
        let relative = pending[cursor].clone();
        cursor += 1;
        let directory = root.join(&relative);
        paths::assert_no_links(root, &directory)?;
        let mut entries = fs::read_dir(&directory)
            .map_err(|e| Diagnostic::io(&directory, e))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| Diagnostic::io(&directory, e))?;
        entries.sort_by_cached_key(|entry| entry.file_name().to_string_lossy().to_lowercase());
        for entry in entries {
            let relative = relative.join(entry.file_name());
            let name = relative.to_string_lossy().replace('\\', "/");
            let metadata =
                fs::symlink_metadata(entry.path()).map_err(|e| Diagnostic::io(&entry.path(), e))?;
            if paths::is_link_at(&entry.path(), &metadata) {
                return Err(recovery(
                    &entry.path(),
                    crate::messages::text("state.recovery.tree_hash.preview_contains_a_link"),
                ));
            }
            if metadata.is_dir() {
                records.push((format!("D:{name}\0"), None, 0));
                pending.push(relative);
            } else if metadata.is_file() {
                records.push((
                    format!("F:{name}\0"),
                    Some(entry.path()),
                    metadata.len() as usize,
                ));
            } else {
                return Err(recovery(
                    &entry.path(),
                    crate::messages::text(
                        "state.recovery.tree_hash.preview_contains_a_special_file",
                    ),
                ));
            }
        }
    }
    let hashes = ymb_core::parallel::map(
        &records,
        context.config.settings.parallel_limits(),
        |(_, _, bytes)| ymb_core::parallel::Cost {
            memory_bytes: 64 << 10,
            work_bytes: *bytes,
        },
        |(_, path, _)| path.as_ref().map(|path| paths::hash_file(path)).transpose(),
    );
    let mut digest = Sha256::new();
    for ((record, _, _), hash) in records.into_iter().zip(hashes) {
        digest.update(record);
        if let Some(hash) = hash? {
            digest.update(hash);
            digest.update(b"\0");
        }
    }
    Ok(ymb_core::hex(&digest.finalize()))
}
pub(super) fn check_swaps(context: &Context, journal: &Journal, committed: bool) -> Result<()> {
    if journal.roots != root_identity(context) {
        return Err(recovery(
            &context.journal,
            crate::messages::text(
                "common.shared.configured_roots_differ_from_the_interrupted_operation",
            ),
        ));
    }
    let mut seen = HashSet::new();
    for swap in &journal.directories {
        let valid_name = swap
            .previous
            .strip_prefix(".ymb-")
            .and_then(|s| s.strip_suffix(".tmp"))
            .is_some_and(|s| uuid::Uuid::parse_str(s).is_ok());
        if swap.path != "output"
            || !valid_name
            || !seen.insert(&swap.path)
            || !valid_hash(&swap.published_hash)
            || swap.existed != swap.previous_hash.is_some()
        {
            return Err(recovery(
                &context.journal,
                crate::messages::text(
                    "state.recovery.check_swaps.interrupted_preview_metadata_is_invalid",
                ),
            ));
        }
        let previous = paths::resolve(&context.work, &swap.previous)?;
        let destination = paths::resolve(&context.work, &swap.path)?;
        if previous.exists() {
            if tree_hash(&previous, context).ok().as_ref() != swap.previous_hash.as_ref() {
                return Err(recovery(
                    &previous,
                    crate::messages::text(
                        "state.recovery.check_swaps.previous_preview_checksum_does_not_match_nothing",
                    ),
                ));
            }
            if !committed
                && destination.exists()
                && tree_hash(&destination, context)? != swap.published_hash
            {
                return Err(recovery(
                    &destination,
                    crate::messages::text(
                        "state.recovery.check_swaps.published_preview_changed_while_rollback_was_pending",
                    ),
                ));
            }
        } else if !committed && swap.existed {
            if !destination.exists()
                || tree_hash(&destination, context).ok().as_ref() != swap.previous_hash.as_ref()
            {
                return Err(recovery(
                    &previous,
                    crate::messages::text(
                        "state.recovery.check_swaps.previous_preview_is_missing_or_damaged_nothing",
                    ),
                ));
            }
        } else if !committed
            && destination.exists()
            && tree_hash(&destination, context)? != swap.published_hash
        {
            return Err(recovery(
                &destination,
                crate::messages::text(
                    "state.recovery.check_swaps.an_unrelated_preview_appeared_while_rollback_was",
                ),
            ));
        }
    }
    Ok(())
}
