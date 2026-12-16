//! The pre-sync view of WARNO's data. Files in base/ are read-only inputs,
//! never recovery backups or destinations.
use std::{collections::BTreeMap, fs, path::Path};

use ymb_sdk::{Diagnostic, Result, paths, t};

use crate::{
    base::DataFile,
    config::Context,
    state::{Manifest, ManifestEntry, original_backup},
};

pub(crate) struct Source<'a> {
    pub file: DataFile<'a>,
    pub from_base: bool,
}

// Only a genuinely absent file permits fallback. A directory, link, or an
// unreadable override must never silently select a different data source.
pub(crate) fn regular_file(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !paths::is_link_at(path, &meta) => Ok(true),
        Ok(_) => Err(Diagnostic::new(
            "InputError",
            t!(paths_not_regular_file),
            t!(paths_choose_file_hint),
        )
        .at(path)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(Diagnostic::io(path, e)),
    }
}

pub(crate) fn lookup<'a>(
    context: &'a Context,
    target: &str,
    tracked: Option<&ManifestEntry>,
) -> Result<Option<Source<'a>>> {
    let original = match tracked {
        Some(entry) if entry.original_exists => Some(original_backup(context, entry)?),
        // The live copy is our own output. Its pre-sync location was empty.
        Some(_) => None,
        None => {
            let live = context.target(target)?;
            regular_file(&live)?.then_some(live)
        }
    };
    if let Some(path) = original {
        return Ok(Some(Source {
            file: DataFile::Disk(path),
            from_base: false,
        }));
    }
    Ok(context.bases.lookup(target)?.map(|file| Source {
        file,
        from_base: true,
    }))
}

pub(crate) type Files = BTreeMap<String, String>;

/// Resolve a file or an entire tree in the same order as lookup(). Directory
/// walks validate each path once rather than probing every ancestor per file.
pub(crate) fn files(context: &Context, manifest: &Manifest, target: &str) -> Result<Files> {
    let target = match target {
        "GameData" | "CommonData" => target.to_owned(),
        _ => paths::game_relative(target)?,
    };
    let key = paths::key(&target);
    let prefix = format!("{key}/");
    let mut found = Files::new();
    collect(
        &paths::resolve(&context.game, &target)?,
        &target,
        &mut found,
    )?;
    for entry in &manifest.entries {
        let rel = &entry.target_relative_path;
        let k = paths::key(rel);
        if k == key || k.starts_with(&prefix) {
            if entry.original_exists {
                found.insert(k, rel.clone());
            } else {
                found.remove(&k);
            }
        }
    }
    context.bases.add_names(&target, &mut found)?;
    Ok(found)
}

pub(crate) fn collect(path: &Path, target: &str, found: &mut Files) -> Result<()> {
    if path.is_dir() {
        for child in paths::walk(path, true)? {
            let suffix = child.strip_prefix(path).unwrap().to_string_lossy();
            let rel = paths::game_relative(&format!("{target}/{suffix}"))?;
            found.entry(paths::key(&rel)).or_insert(rel);
        }
    } else if regular_file(path)? && found.is_empty() {
        found.insert(paths::key(target), target.to_owned());
    }
    Ok(())
}
