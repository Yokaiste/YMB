use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

use serde_json::{Value, json};
use ymb_sdk::{Diagnostic, Result, hash, metadata, ndf, parallel, paths, t, unique_id};

use crate::{
    compiler,
    config::{self, Context},
    engine::{self, Materialized},
    inputs, layout,
    plan::{Plan, Selection},
    plugin,
    state::{self, Manifest, ManifestEntry, OperationLock, Root, TrackedState, Transaction},
    storage,
};

pub fn prepare(context: Context, selection: Selection) -> Result<Plan> {
    let projects = config::discover(&context)?;
    Plan::new(context, selection, projects)
}

pub fn confirmation_items(
    context: &Context,
    command: &str,
    selection: &Selection,
    cleanup_all: bool,
) -> Vec<String> {
    let mut items = match command {
        "sync" => vec![
            t!(
                cli_confirm_sync_preview,
                path = paths::display(&context.output)
            ),
            t!(cli_confirm_sync_apply, path = paths::display(&context.game)),
        ],
        "restore" => vec![
            t!(
                cli_confirm_restore_files,
                path = paths::display(&context.game)
            ),
            t!(cli_confirm_restore_shared).into(),
        ],
        "clean" => {
            let mut out = Vec::new();
            if cleanup_all || selection.mod_filters.is_empty() {
                out.push(t!(
                    cli_confirm_clean_work,
                    work = paths::display(&context.work),
                    cache = paths::display(&context.cache)
                ));
            }
            let has_temp_paths = config::discover(context).ok().is_some_and(|projects| {
                projects.iter().any(|p| {
                    crate::plan::matches(&selection.mod_filters, &p.config.id, &p.config.name)
                        && (p.config.temp_paths.iter().any(|r| !r.protected())
                            || p.patches
                                .iter()
                                .any(|pa| pa.config.temp_paths.iter().any(|r| !r.protected())))
                })
            });
            if has_temp_paths {
                out.push(t!(cli_confirm_clean_temp).into());
            }
            if cleanup_all {
                out.push(t!(
                    cli_confirm_clean_backups,
                    path = paths::display(&context.backups)
                ));
            }
            out
        }
        _ => Vec::new(),
    };
    let proj_label = if selection.mod_filters.is_empty() {
        "all".to_owned()
    } else {
        selection.mod_filters.join(", ")
    };
    items.push(t!(cli_confirm_projects, projects = proj_label));
    if !selection.patch_filters.is_empty() {
        items.push(t!(
            cli_confirm_patches,
            patches = selection.patch_filters.join(", ")
        ));
    }
    if matches!(command, "sync" | "clean") && selection.scope != "prod" {
        items.push(t!(cli_confirm_scope, scope = selection.scope));
    }
    if selection.force_overwrite {
        items.push(t!(cli_confirm_force_overwrite).into());
    }
    items
}

// --- build / validate / sync ---

pub fn build(
    context: Context,
    selection: Selection,
    command: &str,
    auto_install_rust: bool,
) -> Result<Value> {
    let _progress = crate::ui::Progress::start(vec!["Read projects and resolve selection".into()]);
    let save_preview = command != "validate" && !selection.dry_run;
    let _lock = OperationLock::acquire(&context, command)?;
    let recovered = state::prepare_pending(&context, !save_preview)?;
    let mut plan = prepare(context, selection)?;
    plan.check_only = !save_preview;
    plan.require_matches()?;
    if plan.mods.is_empty() {
        return Err(Diagnostic::new(
            "CommandError",
            t!(cli_no_mods_selected),
            t!(cli_no_mods_hint),
        )
        .at(&plan.context.mods));
    }

    let mut sync_sel = plan.selection.clone();
    if !sync_sel.mod_filters.is_empty() {
        sync_sel.mod_filters.extend(
            plan.mods
                .iter()
                .map(|&i| plan.projects[i].config.id.clone()),
        );
    }
    if !sync_sel.patch_filters.is_empty() {
        sync_sel
            .patch_filters
            .extend(plan.patches.iter().map(|&k| plan.qualified(k)));
    }

    let mut steps = vec!["Prepare build workspace".to_owned()];
    let first_project_step = 1 + steps.len();
    for &m in &plan.mods {
        steps.push(format!("Build {}", plan.projects[m].config.name));
    }
    steps.push("Check references and NDF syntax".into());
    let preview_step = 1 + steps.len();
    if save_preview {
        steps.push("Stage preview outputs".into());
        if command == "sync" {
            steps.push("Back up originals and apply to WARNO".into());
        }
        steps.push("Publish preview and commit transaction".into());
    }
    crate::ui::extend_steps(steps);
    crate::ui::step(1);

    if let Err(err) = plugin::prepare(&mut plan, auto_install_rust) {
        crate::ui::failed_step(1);
        return Err(err);
    }
    let started = Instant::now();
    if save_preview {
        reset_work(&plan.context)?;
    }
    let reset_ms = started.elapsed().as_secs_f64() * 1000.0;

    let mut built = engine::materialize(&plan, first_project_step)?;
    built
        .metrics
        .timings_ms
        .insert("resetWork".into(), reset_ms);

    let mut warnings = plan.override_warnings();
    warnings.extend(built.skipped.iter().map(|item| {
        json!({
            "code": "W2",
            "reason": t!(cli_warn_optional_skipped),
            "modId": item.mod_id,
            "patchId": item.patch_id,
            "cause": item.reason,
            "patch": item
        })
    }));

    let tracked = if command == "sync" {
        check_tracked(&built, &sync_sel, &mut warnings)?
    } else {
        BTreeMap::new()
    };
    let obsolete: Vec<_> = built
        .manifest
        .entries
        .iter()
        .filter(|e| {
            let k = paths::key(&e.target_relative_path);
            tracked.contains_key(&k) && !built.outputs.contains_key(&k)
        })
        .cloned()
        .collect();

    let staged = save_preview.then(|| built.store.root.join("preview"));
    if save_preview {
        crate::ui::step(preview_step);
    }
    let started = Instant::now();
    let (outputs, staged_hashes) = prepare_outputs(&built, staged.as_deref())?;
    let mut changed = 0usize;

    if let Some(staged) = staged.as_deref() {
        built.metrics.record("preview", started);
        let mut tx = Transaction::begin(&plan.context, command)?;
        let tx_res = (|| -> Result<()> {
            commit_owned(&built, &mut tx)?;
            if command == "sync" {
                crate::ui::step(preview_step + 1);
                changed = apply_sync(
                    &mut built,
                    &tracked,
                    &obsolete,
                    staged,
                    &staged_hashes,
                    &mut tx,
                )?;
            }
            crate::ui::step(preview_step + if command == "sync" { 2 } else { 1 });
            tx.publish_preview(staged)
        })();
        tx.complete(tx_res)?;
    }

    let total_files = outputs.len() + obsolete.len();
    let files_str = crate::ui::count(total_files, "file", "files");
    let mods_str = crate::ui::count(plan.mods.len(), "mod", "mods");
    let summary = match command {
        "validate" if plan.selection.dry_run => {
            t!(cli_summary_validate_dry, files = files_str, mods = mods_str)
        }
        "validate" => t!(cli_summary_validate, files = files_str, mods = mods_str),
        "sync" if plan.selection.dry_run => t!(cli_summary_sync_dry, files = files_str),
        "sync" => t!(cli_summary_sync, files = files_str, changed = changed),
        _ if plan.selection.dry_run => t!(cli_summary_build_dry, files = files_str),
        _ => t!(cli_summary_build, files = files_str),
    };

    let (warning_notices, notices): (Vec<_>, Vec<_>) = built.notices.into_iter().partition(|n| {
        n["code"]
            .as_str()
            .is_some_and(|c| crate::diagnostics::severity(c) == "warning")
    });
    warnings.extend(warning_notices);

    let mut report = json!({
        "summary": summary,
        "command": command,
        "dryRun": plan.selection.dry_run,
        "applied": command == "sync" && !plan.selection.dry_run,
        "recoveredInterruptedOperation": recovered,
        "previewPublished": save_preview,
        "previewPath": paths::display(&plan.context.output),
        "changedFiles": changed,
        "selectedMods": plan.mods.iter().map(|&i| &plan.projects[i].config.id).collect::<Vec<_>>(),
        "selectedPatches": plan.patches.iter().map(|&k| plan.qualified(k)).collect::<Vec<_>>(),
        "outputs": outputs,
        "tests": built.tests,
        "warnings": warnings,
        "notices": notices,
        "skippedPatches": built.skipped,
        "metrics": built.metrics
    });
    if command == "sync" {
        let (originals, additions): (Vec<_>, Vec<_>) =
            obsolete.iter().partition(|e| e.original_exists);
        report["restoreOriginals"] = json!(
            originals
                .iter()
                .map(|e| &e.target_relative_path)
                .collect::<Vec<_>>()
        );
        report["removeAdditions"] = json!(
            additions
                .iter()
                .map(|e| &e.target_relative_path)
                .collect::<Vec<_>>()
        );
    }
    Ok(report)
}

fn reset_work(context: &Context) -> Result<()> {
    if context.conflicts.is_dir() {
        paths::remove_tree(&context.work, &context.conflicts)?;
    }
    if context.work.is_dir()
        && let Ok(entries) = fs::read_dir(&context.work)
    {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if s.starts_with("run-") || s.starts_with("stage-") || s.starts_with("release-") {
                let p = entry.path();
                if p.is_dir() {
                    let _ = paths::remove_tree(&context.work, &p);
                } else {
                    let _ = fs::remove_file(&p);
                }
            }
        }
    }
    Ok(())
}

fn check_tracked(
    built: &Materialized<'_>,
    selection: &Selection,
    warnings: &mut Vec<Value>,
) -> Result<BTreeMap<String, Option<String>>> {
    let mut tracked = BTreeMap::new();
    let mut errors = Vec::new();
    for entry in &built.manifest.entries {
        let key = paths::key(&entry.target_relative_path);
        let output = built.outputs.get(&key);
        if output.is_none() && !state::selected(entry, selection) {
            continue;
        }
        let excluded: Vec<_> = entry
            .contributors
            .iter()
            .filter(|owner| {
                !state::contributor_selected(owner, selection)
                    && !output.is_some_and(|out| {
                        out.contributors.iter().any(|next| {
                            next.mod_id == owner.mod_id
                                && next.patch_id == owner.patch_id
                                && next.generator_id == owner.generator_id
                        })
                    })
            })
            .collect();
        if !excluded.is_empty() {
            errors.push(
                *Diagnostic::new(
                    "ConflictError",
                    t!(cli_err_sync_excluded, path = entry.target_relative_path),
                    t!(cli_err_sync_excluded_hint),
                )
                .at(&entry.target_relative_path)
                .with("contributors", excluded),
            );
            continue;
        }
        let (st, cur_hash) = state::classify(&built.plan.context, entry)?;
        if st == TrackedState::Changed {
            if built.plan.selection.force_overwrite {
                warnings.push(json!({
                    "code": "W4",
                    "path": entry.target_relative_path,
                    "reason": t!(cli_warn_force_overwrite)
                }));
            } else {
                errors.push(*changed_error(&entry.target_relative_path));
            }
        }
        tracked.insert(key, cur_hash);
    }
    if let Some(err) = Diagnostic::group(errors) {
        return Err(err);
    }
    Ok(tracked)
}

fn changed_error(target: &str) -> Box<Diagnostic> {
    Diagnostic::new(
        "RecoveryError",
        t!(cli_external_edit, path = target),
        t!(cli_external_edit_hint),
    )
    .at(target)
    .code("E12")
}

fn copy_volatile(source: &Path, destination: &Path) -> Result<()> {
    if let Some(parent) = destination.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| Diagnostic::io(parent, e))?;
    }
    let mut input = fs::File::open(source).map_err(|e| Diagnostic::io(source, e))?;
    let mut output = fs::File::create(destination).map_err(|e| Diagnostic::io(destination, e))?;
    std::io::copy(&mut input, &mut output).map_err(|e| Diagnostic::io(destination, e))?;
    Ok(())
}

fn prepare_outputs(
    built: &Materialized<'_>,
    staged: Option<&Path>,
) -> Result<(Vec<Value>, BTreeMap<String, String>)> {
    if let Some(dir) = staged {
        fs::create_dir_all(dir).map_err(|e| Diagnostic::io(dir, e))?;
    }
    let items: Vec<_> = built.outputs.values().collect();
    let deletions: Vec<_> = items
        .iter()
        .filter(|o| o.content.is_none())
        .map(|o| json!({"targetRelativePath": o.target, "contributors": o.contributors}))
        .collect();
    let results = parallel::map(
        &items,
        built.plan.context.config.settings.parallel_limits(),
        |o| o.content.as_ref().map_or(0, |s| s.bytes as usize),
        |output| -> Result<(Value, Option<(String, String)>)> {
            let target = staged
                .map(|root| paths::resolve(root, &output.target))
                .transpose()?;
            let (file_hash, file_bytes) = match &output.content {
                Some(snap) if output.preserve || state::comment_style(&output.target).is_none() => {
                    if let Some(t) = &target {
                        copy_volatile(&snap.path, t)?;
                    }
                    (Some(snap.hash.clone()), snap.bytes)
                }
                Some(snap) => {
                    let bytes = state::marked_bytes(
                        &snap.read()?,
                        &output.target,
                        &output.contributors,
                        &built.plan.context.root,
                    )?;
                    if let Some(t) = &target {
                        paths::write_atomic_volatile(t, &bytes)?;
                    }
                    (Some(hash(&bytes)), bytes.len() as u64)
                }
                None => (None, 0),
            };
            let key_hash = file_hash
                .as_ref()
                .map(|h| (paths::key(&output.target), h.clone()));
            Ok((
                json!({
                    "targetRelativePath": output.target,
                    "state": if output.content.is_some() { "present" } else { "absent" },
                    "contentHash": output.content.as_ref().map(|s| &s.hash),
                    "bytes": output.content.as_ref().map_or(0, |s| s.bytes),
                    "fileHash": file_hash,
                    "fileBytes": file_bytes,
                    "sourceType": output.source_type,
                    "contributors": output.contributors
                }),
                key_hash,
            ))
        },
    )
    .into_iter()
    .collect::<Result<Vec<_>>>()?;

    let mut reports = Vec::with_capacity(results.len());
    let mut staged_hashes = BTreeMap::new();
    for (report, key_hash) in results {
        reports.push(report);
        if let Some((k, h)) = key_hash {
            staged_hashes.insert(k, h);
        }
    }

    if let Some(dir) = staged {
        paths::write_atomic_volatile(
            &dir.join("deletions.json"),
            serde_json::to_vec_pretty(&json!({
                "version": metadata::CACHE_VERSION,
                "files": deletions
            }))
            .unwrap(),
        )?;
    }
    Ok((reports, staged_hashes))
}

fn commit_owned(built: &Materialized<'_>, tx: &mut Transaction) -> Result<()> {
    for (path, expected) in built.owned_originals.values() {
        let Some(snap) = built.overlay(path) else {
            continue;
        };
        if expected.as_deref() == Some(snap.hash.as_str()) {
            continue;
        }
        let rel = paths::strip_prefix(&built.plan.context.mods, path)
            .ok_or_else(|| {
                Diagnostic::new(
                    "GeneratorError",
                    t!(cli_err_owned_escape),
                    t!(sdk_protocol_hint),
                )
            })?
            .to_string_lossy()
            .replace('\\', "/");
        tx.set_file_with_hash(
            Root::Mods,
            &rel,
            Some(&snap.path),
            Some(&snap.hash),
            Some(expected),
        )?;
    }
    Ok(())
}

fn apply_sync(
    built: &mut Materialized<'_>,
    tracked: &BTreeMap<String, Option<String>>,
    obsolete: &[ManifestEntry],
    staged: &Path,
    staged_hashes: &BTreeMap<String, String>,
    tx: &mut Transaction,
) -> Result<usize> {
    let context = &built.plan.context;
    let mut entries = built.manifest.map();
    let mut changed = 0usize;

    for entry in obsolete {
        let k = paths::key(&entry.target_relative_path);
        changed += usize::from(restore_entry(tx, context, entry, &tracked[&k])?);
        entries.remove(&k);
    }

    let keys: Vec<String> = built.outputs.keys().cloned().collect();
    for k in keys {
        let output = built.outputs[&k].clone();
        let orig = built.live_original(&output.target)?;
        let orig_hash = orig.as_ref().map(|s| s.hash.clone());
        let expected = tracked.get(&k).unwrap_or(&orig_hash);
        let bak_name = entries.get(&k).map_or_else(
            || {
                state::backup_name(
                    &output.target,
                    orig_hash.as_deref().unwrap_or(&hash([])),
                    engine::is_ndf(&output.target),
                )
            },
            |e| e.backup_file_name.clone(),
        );
        if let Some(snap) = &orig {
            let bak = context.backups.join("originals").join(&bak_name);
            if !bak.exists() {
                tx.set_file_with_hash(
                    Root::Backups,
                    &format!("originals/{bak_name}"),
                    Some(&snap.path),
                    Some(&snap.hash),
                    Some(&None),
                )?;
            } else if paths::hash_file(&bak)? != snap.hash {
                return Err(state::recovery(&bak, t!(cli_err_backup_mismatch)));
            }
        }
        let staged_file = output.content.as_ref().map(|_| staged.join(&output.target));
        let staged_hash = staged_hashes.get(&k).map(String::as_str);
        let next_hash = tx.set_file_with_hash(
            Root::Game,
            &output.target,
            staged_file.as_deref(),
            staged_hash,
            Some(expected),
        )?;
        if next_hash != *expected {
            changed += 1;
        }
        entries.insert(
            k,
            ManifestEntry {
                target_relative_path: output.target.clone(),
                backup_file_name: bak_name,
                original_exists: orig.is_some(),
                expected_state: if output.content.is_some() {
                    "present"
                } else {
                    "absent"
                }
                .into(),
                original_content_hash: orig_hash,
                synced_content_hash: next_hash,
                contributors: output.contributors,
            },
        );
    }

    let manifest = Manifest {
        version: metadata::BACKUP_VERSION,
        entries: entries.into_values().collect(),
    };
    let bytes = state::checked_metadata(
        serde_json::to_vec_pretty(&manifest).unwrap(),
        &context.backups.join("manifest.json"),
    )?;
    tx.write(Root::Backups, "manifest.json", &bytes)?;
    prune_originals(&built.manifest, &manifest, tx)?;
    Ok(changed)
}

fn prune_originals(previous: &Manifest, remaining: &Manifest, tx: &mut Transaction) -> Result<()> {
    let mut keep: HashSet<_> = remaining
        .entries
        .iter()
        .filter(|e| e.original_exists)
        .map(|e| e.backup_file_name.as_str())
        .collect();
    for entry in &previous.entries {
        if entry.original_exists && keep.insert(entry.backup_file_name.as_str()) {
            tx.set_file(
                Root::Backups,
                &format!("originals/{}", entry.backup_file_name),
                None,
                None,
            )?;
        }
    }
    Ok(())
}

fn restore_entry(
    tx: &mut Transaction,
    context: &Context,
    entry: &ManifestEntry,
    expected: &Option<String>,
) -> Result<bool> {
    let next = if entry.original_exists {
        let bak = state::original_backup(context, entry)?;
        tx.set_file(
            Root::Game,
            &entry.target_relative_path,
            Some(&bak),
            Some(expected),
        )?
    } else {
        tx.set_file(
            Root::Game,
            &entry.target_relative_path,
            None,
            Some(expected),
        )?
    };
    if entry.original_exists
        && !next
            .as_deref()
            .is_some_and(|hash| entry.matches_original(hash))
    {
        return Err(state::recovery(
            Path::new(&entry.target_relative_path),
            t!(cli_backup_mismatch),
        ));
    }
    Ok(next != *expected)
}

// --- restore ---

pub fn restore(context: Context, selection: Selection) -> Result<Value> {
    let _progress =
        crate::ui::Progress::start(vec!["Check saved originals and selected files".into()]);
    let _lock = OperationLock::acquire(&context, "restore")?;
    let recovered_tx = state::prepare_pending(&context, selection.dry_run)?;
    let manifest = Manifest::load(&context)?;
    manifest.validate_backups(&context)?;

    let selected: Vec<_> = manifest
        .entries
        .iter()
        .filter(|e| state::selected(e, &selection))
        .collect();

    if !manifest.entries.is_empty() {
        for (option, filters) in [
            ("--mod", &selection.mod_filters),
            ("--patch", &selection.patch_filters),
        ] {
            for filter in filters {
                let single = Selection {
                    mod_filters: if option == "--mod" {
                        vec![filter.clone()]
                    } else {
                        selection.mod_filters.clone()
                    },
                    patch_filters: if option == "--patch" {
                        vec![filter.clone()]
                    } else {
                        vec![]
                    },
                    ..Default::default()
                };
                if !manifest.entries.iter().any(|e| state::selected(e, &single)) {
                    let mut available: Vec<String> = manifest
                        .entries
                        .iter()
                        .flat_map(|e| e.contributors.iter())
                        .filter_map(|o| {
                            if option == "--mod" {
                                Some(o.mod_id.clone())
                            } else {
                                o.patch_id.as_ref().map(|p| format!("{}:{p}", o.mod_id))
                            }
                        })
                        .collect();
                    available.sort();
                    available.dedup();
                    return Err(Diagnostic::new(
                        "CommandError",
                        t!(cli_err_restore_unmatched, option = option, value = filter),
                        t!(cli_err_restore_unmatched_hint),
                    )
                    .with(
                        "filter",
                        json!({"option": option, "value": filter, "availableIds": available}),
                    ));
                }
            }
        }
        if selected.is_empty() {
            return Err(Diagnostic::new(
                "CommandError",
                t!(cli_err_restore_empty),
                t!(cli_err_restore_empty_hint),
            ));
        }
    }

    let mut warnings = Vec::new();
    let mut to_restore = Vec::new();
    let mut external = Vec::new();
    for entry in &selected {
        let (st, cur_hash) = state::classify(&context, entry)?;
        if st == TrackedState::Changed {
            if selection.force_overwrite {
                warnings.push(json!({
                    "code": "W4",
                    "path": entry.target_relative_path,
                    "reason": t!(cli_warn_force_restore)
                }));
            } else {
                external.push(*changed_error(&entry.target_relative_path));
                continue;
            }
        }
        let excluded: Vec<_> = entry
            .contributors
            .iter()
            .filter(|o| !state::contributor_selected(o, &selection))
            .collect();
        if !excluded.is_empty() {
            warnings.push(json!({
                "code": "W5",
                "path": entry.target_relative_path,
                "reason": t!(cli_warn_restore_shared),
                "contributors": excluded
            }));
        }
        to_restore.push(((*entry).clone(), cur_hash));
    }
    if let Some(err) = Diagnostic::group(external) {
        return Err(err);
    }

    let mut restored = 0usize;
    if !selection.dry_run && !to_restore.is_empty() {
        crate::ui::extend_steps(vec![
            "Restore whole files".into(),
            "Update backup records".into(),
        ]);
        crate::ui::step(1);
        let mut tx = Transaction::begin(&context, "restore")?;
        let tx_res = (|| -> Result<()> {
            let mut remaining = manifest.map();
            for (entry, expected) in &to_restore {
                if restore_entry(&mut tx, &context, entry, expected)? {
                    restored += 1;
                }
                remaining.remove(&paths::key(&entry.target_relative_path));
            }
            let next_manifest = Manifest {
                version: metadata::BACKUP_VERSION,
                entries: remaining.into_values().collect(),
            };
            crate::ui::step(2);
            let bytes = state::checked_metadata(
                serde_json::to_vec_pretty(&next_manifest).unwrap(),
                &context.backups.join("manifest.json"),
            )?;
            tx.write(Root::Backups, "manifest.json", &bytes)?;
            prune_originals(&manifest, &next_manifest, &mut tx)
        })();
        tx.complete(tx_res)?;
    }

    let paths_list: Vec<_> = to_restore
        .iter()
        .map(|(e, _)| e.target_relative_path.clone())
        .collect();
    let (originals, additions): (Vec<_>, Vec<_>) =
        to_restore.iter().partition(|(e, _)| e.original_exists);
    let restore_originals: Vec<_> = originals
        .iter()
        .map(|(e, _)| &e.target_relative_path)
        .collect();
    let remove_additions: Vec<_> = additions
        .iter()
        .map(|(e, _)| &e.target_relative_path)
        .collect();

    let files_str = crate::ui::count(paths_list.len(), "tracked file", "tracked files");
    Ok(json!({
        "summary": if selection.dry_run {
            t!(cli_summary_restore_dry, files = files_str)
        } else {
            t!(cli_summary_restore, files = files_str, restored = restored)
        },
        "dryRun": selection.dry_run,
        "recoveredInterruptedOperation": recovered_tx,
        "files": paths_list,
        "restoreOriginals": restore_originals,
        "removeAdditions": remove_additions,
        "trackedCount": to_restore.len(),
        "restoredCount": restored,
        "warnings": warnings
    }))
}

// --- inspect commands: doctor, list, explain, find ---

pub fn doctor(context: Context, _selection: Selection) -> Result<Value> {
    let _progress =
        crate::ui::Progress::start(vec!["Check installation and saved originals".into()]);
    let mut errors = Vec::new();
    let manifest = match Manifest::load(&context) {
        Ok(m) => {
            if let Err(err) = m.validate_backups(&context) {
                errors.push(*err);
            }
            m
        }
        Err(err) => {
            errors.push(*err);
            Manifest::default()
        }
    };
    if let Err(err) = state::prepare_pending(&context, true) {
        errors.push(*err);
    }
    for root in ["GameData", "CommonData"] {
        let p = context.game.join(root);
        if !p.is_dir() {
            if !p.exists() {
                match inputs::files(&context, &manifest, root) {
                    Ok(files) if !files.is_empty() => continue,
                    Err(err) => {
                        errors.push(*err);
                        continue;
                    }
                    _ => {}
                }
            }
            errors.push(
                *Diagnostic::new(
                    "LayoutError",
                    t!(cli_err_missing_game_root, root = root),
                    t!(common_missing_target_hint),
                )
                .at(&p),
            );
        }
    }
    let mut tracked_files = BTreeMap::new();
    for entry in &manifest.entries {
        match state::classify(&context, entry) {
            Ok((st, _)) => {
                if st == TrackedState::Changed {
                    errors.push(*changed_error(&entry.target_relative_path));
                }
                tracked_files.insert(
                    entry.target_relative_path.clone(),
                    format!("{st:?}").to_lowercase(),
                );
            }
            Err(err) => errors.push(*err),
        }
    }
    let contributors: BTreeMap<_, _> = manifest
        .entries
        .iter()
        .map(|e| (&e.target_relative_path, &e.contributors))
        .collect();
    let locked = OperationLock::is_locked(&context.lock);
    let lock_owner = OperationLock::read_owner(&context.lock);
    let rust = compiler::discover(&context.root).ok();

    let summary = t!(
        cli_summary_doctor,
        files = crate::ui::count(manifest.entries.len(), "tracked file", "tracked files"),
        problems = crate::ui::count(errors.len(), "problem", "problems")
    );
    Ok(json!({
        "summary": summary,
        "healthy": errors.is_empty(),
        "builderDir": paths::display(&context.root),
        "gameDir": paths::display(&context.game),
        "baseSources": context.bases.paths().map(paths::display).collect::<Vec<_>>(),
        "configPath": paths::display(&context.config_path),
        "localConfigPath": paths::display(context.root.join(layout::LOCAL_CONFIG)),
        "modsDir": paths::display(&context.mods),
        "workDir": paths::display(&context.work),
        "cacheDir": paths::display(&context.cache),
        "previewPath": paths::display(&context.output),
        "previewExists": context.output.is_dir(),
        "backupDir": paths::display(&context.backups),
        "operationLock": locked,
        "operationLockOwner": lock_owner,
        "pendingTransaction": context.journal.exists(),
        "rustVersion": rust.as_ref().map(|r| &r.version),
        "trackedFiles": tracked_files,
        "trackedContributors": contributors,
        "errors": errors
    }))
}

fn unmatched_warnings(unmatched: &[crate::plan::UnmatchedFilter]) -> Vec<Value> {
    unmatched
        .iter()
        .map(|f| {
            json!({
                "code": "W1",
                "reason": t!(cli_warn_unmatched, option = f.option, value = f.value),
                "suggestion": t!(cli_warn_unmatched_hint),
                "filter": f
            })
        })
        .collect()
}

pub fn list(context: Context, selection: Selection) -> Result<Value> {
    let _progress = crate::ui::Progress::start(vec!["Read projects and resolve selection".into()]);
    let plan = prepare(context, selection)?;
    let mut warnings = plan.override_warnings();
    warnings.extend(unmatched_warnings(&plan.unmatched));
    let mods: Vec<Value> = plan
        .projects
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let selected = plan.mods.contains(&i);
            let patches: Vec<Value> = p
                .patches
                .iter()
                .enumerate()
                .map(|(j, pa)| {
                    json!({
                        "id": pa.config.id,
                        "name": pa.config.name,
                        "description": pa.config.description,
                        "scope": pa.config.scope,
                        "enabled": pa.config.enabled,
                        "optional": pa.config.optional,
                        "buildAfter": pa.config.build_after,
                        "generators": pa.config.generators,
                        "selected": plan.patches.contains(&crate::plan::PatchRef { project: i, patch: j })
                    })
                })
                .collect();
            json!({
                "id": p.config.id,
                "name": p.config.name,
                "version": p.config.version,
                "description": p.config.description,
                "repository": p.config.repository,
                "ymbVersion": p.config.ymb_version,
                "enabled": p.config.enabled,
                "priority": p.config.priority,
                "allowLayering": p.config.allow_layering,
                "buildAfter": p.config.build_after,
                "generators": p.config.generators,
                "selected": selected,
                "patches": patches
            })
        })
        .collect();
    let notices = if plan.projects.is_empty() {
        vec![json!({
            "code": "I7",
            "reason": t!(cli_notice_no_projects),
            "suggestion": t!(cli_notice_no_projects_hint),
            "path": paths::display(&plan.context.mods)
        })]
    } else {
        Vec::new()
    };
    let projects_str = crate::ui::count(plan.mods.len(), "project", "projects");
    let patches_str = crate::ui::count(plan.patches.len(), "patch", "patches");
    let summary = if plan.mods.len() == plan.projects.len() {
        t!(
            cli_summary_list_all,
            projects = projects_str,
            patches = patches_str
        )
    } else {
        t!(
            cli_summary_list_sub,
            projects = projects_str,
            patches = patches_str,
            total = plan.projects.len()
        )
    };
    Ok(json!({
        "summary": summary,
        "projects": mods,
        "unmatchedFilters": plan.unmatched,
        "warnings": warnings,
        "notices": notices
    }))
}

pub fn explain(context: Context, selection: Selection) -> Result<Value> {
    let _progress = crate::ui::Progress::start(vec!["Read projects and resolve selection".into()]);
    let plan = prepare(context, selection)?;
    let mut warnings = plan.override_warnings();
    warnings.extend(unmatched_warnings(&plan.unmatched));
    Ok(json!({
        "summary": t!(
            cli_summary_explain,
            patches = crate::ui::count(plan.explanations.len(), "patch", "patches"),
            included = plan.patches.len()
        ),
        "explanations": plan.explanations,
        "unmatchedFilters": plan.unmatched,
        "warnings": warnings
    }))
}

fn contains_ignore_ascii_case(value: &str, needle: &str) -> bool {
    needle.is_empty()
        || value
            .as_bytes()
            .windows(needle.len())
            .any(|part| part.eq_ignore_ascii_case(needle.as_bytes()))
}

pub fn parse_field_filter(field: &str) -> Option<(String, String)> {
    field
        .split_once('=')
        .map(|(k, v)| (k.trim(), v.trim()))
        .filter(|(k, v)| !k.is_empty() && !v.is_empty())
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
}

#[derive(Clone, Debug, Default)]
pub struct FindOptions {
    pub query: Option<String>,
    pub files: Vec<String>,
    pub name: Option<String>,
    pub type_name: Option<String>,
    pub field: Option<String>,
    pub limit: usize,
}

pub fn find(context: Context, selection: Selection, options: FindOptions) -> Result<Value> {
    if options.limit == 0 {
        return Err(Diagnostic::new(
            "CommandError",
            t!(cli_err_find_limit),
            t!(cli_err_find_limit_hint),
        ));
    }
    if !options.files.is_empty()
        && (!selection.mod_filters.is_empty() || !selection.patch_filters.is_empty())
    {
        return Err(Diagnostic::new(
            "CommandError",
            t!(cli_err_find_combo),
            t!(cli_err_find_combo_hint),
        ));
    }
    let limit = options.limit;
    let _progress = crate::ui::Progress::start(vec![
        "Select NDF files to search".into(),
        "Search NDF objects".into(),
    ]);
    let _lock = OperationLock::acquire(&context, "find")?;
    state::prepare_pending(&context, true)?;
    let manifest = Manifest::load(&context)?;
    let tracked = manifest.map();

    let field_filter = options
        .field
        .as_ref()
        .map(|f| {
            parse_field_filter(f).ok_or_else(|| {
                Diagnostic::new(
                    "CommandError",
                    t!(cli_err_find_field),
                    t!(cli_err_find_field_hint),
                )
            })
        })
        .transpose()?;

    let mut targets = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |rel: &str| -> Result<bool> {
        let norm = paths::game_relative(rel)?;
        let key = paths::key(&norm);
        if seen.contains(&key) {
            return Ok(true);
        }
        if let Some(source) = inputs::lookup(&context, &norm, tracked.get(&key))? {
            targets.push((norm, source.file));
            seen.insert(key);
            return Ok(true);
        }
        Ok(false)
    };
    let all_ndf = || -> Result<Vec<String>> {
        let mut files = Vec::new();
        for folder in ["GameData", "CommonData"] {
            files.extend(
                inputs::files(&context, &manifest, folder)?
                    .into_values()
                    .filter(|rel| engine::is_ndf(rel)),
            );
        }
        Ok(files)
    };
    if !options.files.is_empty() {
        let mut names = None;
        for f in &options.files {
            if let Ok(norm) = paths::game_relative(f)
                && engine::is_ndf(&norm)
                && add(&norm)?
            {
                continue;
            }
            let needle = paths::key(f);
            if names.is_none() {
                names = Some(all_ndf()?);
            }
            let mut found = false;
            for rel in names.as_ref().unwrap() {
                if paths::key(rel).contains(&needle) {
                    found |= add(rel)?;
                }
            }
            if !found {
                return Err(engine::missing(f));
            }
        }
    } else if !selection.mod_filters.is_empty() || !selection.patch_filters.is_empty() {
        let plan = prepare(context.clone(), selection.clone())?;
        plan.require_matches()?;
        for &key in &plan.patches {
            for t in &plan.patch(key).config.targets {
                if !t.file.contains("${") && engine::is_ndf(&t.file) {
                    add(&t.file)?;
                }
            }
        }
        if targets.is_empty() {
            return Ok(json!({
                "summary": t!(cli_summary_find_no_targets),
                "matches": [],
                "totalMatches": 0,
                "truncated": false
            }));
        }
    } else {
        for rel in all_ndf()? {
            add(&rel)?;
        }
    }

    crate::ui::step(1);

    let mut matches = Vec::new();
    let mut total_matches = 0usize;
    let mut searched_files = 0usize;

    for (rel, file) in &targets {
        if selection.progress() {
            crate::ui::phase(format!("Searching {rel}"));
        }
        let bytes = match file.read_limited(64 << 20) {
            Ok(bytes) => bytes,
            Err(e) if e.code.as_deref() == Some("E9") => continue,
            Err(e) => return Err(e),
        };
        let Ok(src) = std::str::from_utf8(&bytes) else {
            continue;
        };
        let Ok(blocks) = ndf::scan(src) else {
            continue;
        };
        searched_files += 1;
        let mut line = 1usize;
        let mut line_cursor = 0usize;
        for (index, block) in blocks
            .iter()
            .filter(|b| b.kind == ndf::BlockKind::Object)
            .enumerate()
        {
            let name = block.name.unwrap_or("");
            if let Some(needle) = &options.query
                && !contains_ignore_ascii_case(name, needle)
                && !contains_ignore_ascii_case(block.type_name, needle)
            {
                continue;
            }
            if let Some(n) = &options.name
                && !contains_ignore_ascii_case(name, n)
            {
                continue;
            }
            if let Some(tname) = &options.type_name
                && !contains_ignore_ascii_case(block.type_name, tname)
            {
                continue;
            }
            if let Some((fk, fv)) = &field_filter {
                let body = &src[block.span.clone()];
                let hit = ndf::read::direct_fields(body).is_ok_and(|fields| {
                    fields.iter().any(|f| {
                        f.name.eq_ignore_ascii_case(fk)
                            && contains_ignore_ascii_case(&body[f.value.clone()], fv)
                    })
                });
                if !hit {
                    continue;
                }
            }
            total_matches += 1;
            if matches.len() < limit {
                line += src[line_cursor..block.span.start]
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count();
                line_cursor = block.span.start;
                matches.push(json!({
                    "file": rel,
                    "index": index,
                    "name": block.name,
                    "type": block.type_name,
                    "line": line
                }));
            }
        }
    }

    let matches_str = crate::ui::count(total_matches, "match", "matches");
    let summary = if total_matches > matches.len() {
        t!(
            cli_summary_find_trunc,
            matches = matches_str,
            shown = matches.len()
        )
    } else {
        t!(cli_summary_find, matches = matches_str)
    };
    Ok(json!({
        "summary": summary,
        "totalMatches": total_matches,
        "limit": limit,
        "truncated": total_matches > matches.len(),
        "searchedFiles": searched_files,
        "matches": matches
    }))
}

// --- clean, generators, init ---

pub fn clean(context: Context, selection: Selection, all: bool) -> Result<Value> {
    let _progress = crate::ui::Progress::start(vec!["Check temporary and protected paths".into()]);
    let _lock = OperationLock::acquire(&context, "clean")?;
    let recovered = state::prepare_pending(&context, selection.dry_run)?;
    let manifest = Manifest::load(&context)?;
    if all {
        manifest.validate_cleanup(&context)?;
    }
    let plan = prepare(context.clone(), selection.clone())?;
    plan.require_matches()?;

    let mut targets = if all || selection.mod_filters.is_empty() {
        vec![context.work.clone(), context.cache.clone()]
    } else {
        Vec::new()
    };
    if all {
        targets.push(context.backups.clone());
        if selection.mod_filters.is_empty() {
            targets.push(context.root.join(".ymb/sessions"));
        }
    }
    let mut protected = Vec::new();
    let selected_patches: HashSet<_> = plan.patches.iter().copied().collect();
    for &project in &plan.mods {
        let owner = &plan.projects[project];
        let session = storage::session_dir(&context.root, &owner.config.id)?;
        if all {
            targets.push(session);
        } else {
            targets.extend([
                session.join("run"),
                session.join("cache"),
                session.join("check"),
                session.join("release"),
            ]);
        }
        protected.push(storage::data_dir(&owner.config_root)?);
        let requests = owner
            .config
            .temp_paths
            .iter()
            .map(|p| (&owner.config_root, p))
            .chain(owner.patches.iter().enumerate().flat_map(|(idx, patch)| {
                let sel = selected_patches.contains(&crate::plan::PatchRef {
                    project,
                    patch: idx,
                });
                patch
                    .config
                    .temp_paths
                    .iter()
                    .filter(move |req| sel || req.protected())
                    .map(|req| (&patch.root, req))
            }));
        for (root, req) in requests {
            let target = paths::resolve(root, req.path())?;
            if req.protected() {
                protected.push(target);
            } else {
                for critical in [&owner.config_path, &context.config_path]
                    .into_iter()
                    .chain(owner.patches.iter().map(|p| &p.config_path))
                {
                    if paths::overlaps(&target, critical)? {
                        return Err(Diagnostic::new(
                            "ConfigError",
                            t!(cli_err_temp_config),
                            t!(cli_err_temp_config_hint),
                        )
                        .at(&target));
                    }
                }
                targets.push(target);
            }
        }
    }

    targets.retain(|t| {
        !protected
            .iter()
            .any(|keep| paths::overlaps(t, keep).unwrap_or(true))
    });
    targets.sort_by_cached_key(|p| paths::key(p.to_string_lossy()));
    targets.dedup_by(|a, b| paths::key(a.to_string_lossy()) == paths::key(b.to_string_lossy()));
    let mut compact: Vec<PathBuf> = Vec::new();
    for t in targets {
        if !compact
            .iter()
            .any(|parent| paths::strip_prefix(parent, &t).is_some())
        {
            compact.push(t);
        }
    }
    let mut existing = Vec::new();
    for t in compact {
        paths::assert_no_links(&t, &t)?;
        if t.try_exists().map_err(|e| Diagnostic::io(&t, e))? {
            if t.is_dir() {
                paths::check_tree(&t)?;
            }
            existing.push(t);
        }
    }
    let mut removed = existing;
    if !selection.dry_run && !removed.is_empty() {
        crate::ui::extend_steps(vec!["Remove disposable files".into()]);
        crate::ui::step(1);
        let state_key = paths::key(context.backups.to_string_lossy());
        let mut done = Vec::new();
        for t in &removed {
            if paths::key(t.to_string_lossy()) == state_key {
                Manifest::remove_empty_state(&context)?;
                done.push(t.clone());
            } else if t.is_dir() {
                paths::remove_tree(t.parent().unwrap(), t)?;
                done.push(t.clone());
            } else if t.exists() {
                fs::remove_file(t).map_err(|e| Diagnostic::io(t, e))?;
                done.push(t.clone());
            }
        }
        removed = done;
    }

    let path_strings: Vec<String> = removed.iter().map(paths::display).collect();
    let protected_strings: Vec<String> = protected.iter().map(paths::display).collect();
    let loc_str = crate::ui::count(path_strings.len(), "location", "locations");
    Ok(json!({
        "summary": if selection.dry_run {
            t!(cli_summary_clean_dry, locations = loc_str)
        } else {
            t!(cli_summary_clean, locations = loc_str)
        },
        "paths": path_strings,
        "protectedPaths": protected_strings,
        "all": all,
        "recoveredInterruptedOperation": recovered,
        "dryRun": selection.dry_run
    }))
}

pub fn generators(context: Context, selection: Selection) -> Result<Value> {
    let _progress = crate::ui::Progress::start(vec!["Sync generator Cargo.toml manifests".into()]);
    let _lock = OperationLock::acquire(&context, "generators")?;
    let plan = prepare(context, selection)?;
    plan.require_matches()?;
    let selected: Vec<_> = plan
        .mods
        .iter()
        .map(|&i| plan.projects[i].clone())
        .collect();
    let items = plugin::sync_all_manifests(&plan.context.root, &selected, plan.selection.dry_run)?;
    Ok(json!({
        "summary": t!(
            cli_summary_generators,
            manifests = crate::ui::count(items.len(), "generator manifest", "generator manifests")
        ),
        "dryRun": plan.selection.dry_run,
        "generators": items
    }))
}

pub fn choose_example(
    context: &Context,
    requested: Option<&str>,
    interactive: bool,
) -> Result<Option<String>> {
    let root = context.root.join("resources/examples");
    if !root.is_dir() {
        return Ok(None);
    }
    let mut examples = Vec::new();
    for entry in fs::read_dir(&root).map_err(|e| Diagnostic::io(&root, e))? {
        let entry = entry.map_err(|e| Diagnostic::io(&root, e))?;
        if entry.path().is_dir()
            && let Some(name) = entry.file_name().to_str()
            && paths::identifier(name).is_ok()
        {
            examples.push(name.to_owned());
        }
    }
    examples.sort();
    if examples.is_empty() {
        return Ok(None);
    }
    if let Some(req) = requested {
        return examples
            .iter()
            .find(|n| n.eq_ignore_ascii_case(req))
            .cloned()
            .map(Some)
            .ok_or_else(|| {
                crate::diagnostics::suggest_diagnostic(
                    Diagnostic::new(
                        "CommandError",
                        t!(cli_err_example_unknown, value = req),
                        t!(
                            cli_err_example_unknown_hint,
                            available = examples.join(", ")
                        ),
                    ),
                    req,
                    &examples,
                )
            });
    }
    if examples.len() == 1 {
        return Ok(Some(examples.remove(0)));
    }
    if !interactive {
        return Ok(Some(examples.remove(0)));
    }
    let items: Vec<_> = examples
        .iter()
        .enumerate()
        .map(|(i, n)| crate::ui::SelectItem {
            key: (i + 1).to_string(),
            label: n.clone(),
            detail: String::new(),
            badge: String::new(),
        })
        .collect();
    let idx = crate::ui::select("Starter examples", &items, "Example")?;
    idx.and_then(|i| examples.get(i).cloned())
        .map(Some)
        .ok_or_else(|| {
            Diagnostic::new(
                "CommandError",
                t!(cli_err_example_none),
                t!(cli_err_example_none_hint),
            )
            .code("I2")
        })
}

pub fn init(
    context: Context,
    id: &str,
    name: &str,
    description: &str,
    example: Option<&str>,
    with_generator: bool,
    dry_run: bool,
) -> Result<Value> {
    let _progress = crate::ui::Progress::start(vec![
        "Check project destination".into(),
        "Write starter project".into(),
    ]);
    let _lock = OperationLock::acquire(&context, "init")?;
    let recovered = state::prepare_pending(&context, dry_run)?;

    let id = paths::identifier(id)?;
    let display_name = if name.trim().is_empty() {
        id.as_str()
    } else {
        name
    };
    let dir = paths::resolve(&context.mods, &id)?;
    if dir.exists() {
        return Err(Diagnostic::new(
            "CommandError",
            t!(cli_err_init_exists, path = paths::display(&dir)),
            t!(cli_err_init_exists_hint),
        )
        .at(&dir));
    }
    if let Some(existing) = config::discover(&context)?
        .iter()
        .find(|p| p.config.id.eq_ignore_ascii_case(&id))
    {
        return Err(Diagnostic::new(
            "CommandError",
            t!(cli_err_init_id_used, id = id),
            t!(cli_err_init_id_used_hint),
        )
        .at(&existing.config_path));
    }
    if dry_run {
        return Ok(json!({
            "summary": t!(cli_summary_init_dry, id = id, path = paths::display(&dir)),
            "dryRun": true,
            "id": id,
            "name": display_name,
            "description": description,
            "example": example,
            "projectPath": paths::display(&dir),
            "configPath": paths::display(dir.join("config").join(layout::MOD_CONFIG)),
            "recoveredInterruptedOperation": recovered
        }));
    }

    crate::ui::step(1);
    fs::create_dir_all(&context.mods).map_err(|e| Diagnostic::io(&context.mods, e))?;

    let token = hash(format!("ymb:welcome:{id}"))[..8].to_ascii_uppercase();
    let ver = semver::Version::parse(metadata::VERSION).ok();
    let (major, minor) = ver.as_ref().map_or((3, 1), |v| (v.major, v.minor));
    let ymb_req = format!(">={major}.{minor}.0, <{}", major + 1);
    let safe_id: String = id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let placeholders = [
        ("@CONFIG_VERSION@", metadata::CONFIG_VERSION.to_string()),
        ("@ID@", json!(&id).to_string()),
        ("@NAME@", json!(display_name).to_string()),
        ("@MOD_VERSION@", json!("1.0.0").to_string()),
        ("@DESCRIPTION@", json!(description).to_string()),
        ("@YMB_VERSION@", json!(&ymb_req).to_string()),
        ("@TITLE@", json!(format!("{token}_T")).to_string()),
        ("@DETAIL@", json!(format!("{token}_I")).to_string()),
        ("@SAFE_ID@", safe_id.clone()),
        ("@PROJECT_ID@", id.clone()),
        ("@PROJECT_NAME@", display_name.to_owned()),
        ("@PROJECT_DESCRIPTION@", description.to_owned()),
        ("@REPOSITORY@", env!("CARGO_PKG_REPOSITORY").to_owned()),
    ];

    let staged = context.mods.join(format!(".ymb-init-{}", unique_id()));
    let project_stage = staged.join(&id);
    let outcome = (|| -> Result<()> {
        if let Some(ex) = example {
            let ex_dir = paths::resolve(&context.root.join("resources/examples"), ex)?;
            if ex_dir.is_dir() {
                paths::copy_tree(&ex_dir, &project_stage)?;
                for path in paths::walk(&project_stage, true)? {
                    if fs::metadata(&path)
                        .map_err(|e| Diagnostic::io(&path, e))?
                        .len()
                        > 16 << 20
                    {
                        continue;
                    }
                    let bytes = paths::read_limited(&path, 16 << 20)?;
                    let Ok(text) = std::str::from_utf8(&bytes) else {
                        continue;
                    };
                    if text.contains('\0') {
                        continue;
                    }
                    let mut rendered = text.to_owned();
                    for (pat, val) in &placeholders {
                        if rendered.contains(pat) {
                            rendered = rendered.replace(pat, val);
                        }
                    }
                    if rendered != text {
                        paths::write_atomic(&path, rendered)?;
                    }
                }
            }
        }
        let mod_cfg_path = project_stage.join("config").join(layout::MOD_CONFIG);
        if !mod_cfg_path.is_file() {
            let mod_yaml = format!(
                "configVersion: {}\n\nid: {}\nname: {}\nversion: \"1.0.0\"\ndescription: {}\nymbVersion: {}\n\nenabled: true\n\nrelease:\n  include: [README.md]\n\nvariables:\n  titleToken: \"{}_T\"\n  detailToken: \"{}_I\"\n",
                metadata::CONFIG_VERSION,
                json!(&id),
                json!(display_name),
                json!(description),
                json!(&ymb_req),
                token,
                token,
            );
            let patch_yaml = format!(
                "configVersion: {}\n\nid: welcome_title\nname: Welcome title\ndescription: Add this mod's title and hover tooltip to the WARNO welcome screen.\n\nenabled: true\nscope: prod\noptional: true\n\ntargets:\n  - file: GameData/UserInterface/Use/OutGame/UISpecificOutGameWelcomeView.ndf\n    operations:\n      - op: add\n        selector:\n          kind: collection\n          by: path\n          value: UISpecificOutGameWelcomeDescriptor.Components\n        value:\n          $raw: |\n            BUCKTextDescriptor\n            (\n                ElementName = \"YmbTitle{}\"\n                ComponentFrame = TUIFramePropertyRTTI\n                (\n                    MagnifiableWidthHeight = [1500.0, 90.0]\n                    AlignementToAnchor = [0.5, 0.15]\n                    AlignementToFather = [0.5, 0.15]\n                )\n                ParagraphStyle = TParagraphStyle\n                (\n                    VerticalAlignment = ~/UIText_VerticalCenter\n                    Alignment = ~/UIText_Center\n                )\n                TextColor = \"ListeExcel/Cartouche\"\n                TextSize = \"50\"\n                TextStyle = \"Default\"\n                TypefaceToken = \"UIMainFont\"\n                TextDico = ~/LocalisationConstantes/dico_interface_outgame\n                TextToken = \"${{titleToken}}\"\n                Components =\n                [\n                    BUCKSpecificHintableArea\n                    (\n                        HintTitleToken = \"${{titleToken}}\"\n                        HintBodyToken = \"${{detailToken}}\"\n                        DicoToken = ~/LocalisationConstantes/dico_interface_outgame\n                    ),\n                ]\n            )\n\nlocalisation:\n  - file: GameData/Localisation/${{mod.folder}}/INTERFACE_OUTGAME.csv\n    createIfMissing: true\n    rows:\n      \"${{titleToken}}\": \"${{mod.name}}\"\n      \"${{detailToken}}\": \"${{mod.description || 'Built with YMB.'}}\"\n",
                metadata::CONFIG_VERSION,
                safe_id,
            );
            paths::write_atomic(&mod_cfg_path, mod_yaml)?;
            paths::write_atomic(
                &project_stage.join("config/patch/welcome.patch.yaml"),
                patch_yaml,
            )?;
            paths::write_atomic(
                &project_stage.join("README.md"),
                format!("# {display_name}\n\n{description}\n"),
            )?;
        }
        if with_generator {
            let crate_name: String = id
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                        c.to_ascii_lowercase()
                    } else {
                        '-'
                    }
                })
                .collect();
            let crate_name = if crate_name.starts_with(|c: char| c.is_ascii_alphabetic()) {
                crate_name
            } else {
                format!("mod-{crate_name}")
            };
            paths::write_atomic(
                &project_stage
                    .join("config/generator")
                    .join(layout::GENERATOR_MANIFEST),
                format!(
                    "[package]\nname = \"{crate_name}\"\n\n[[bin]]\nname = \"{crate_name}\"\npath = \"src/main.rs\"\n"
                ),
            )?;
            paths::write_atomic(
                &project_stage.join("config/generator/src/main.rs"),
                "#![forbid(unsafe_code)]\n\nuse ymb_sdk::{Context, GeneratedFile, GeneratorEntry, Result};\n\nfn main() {\n    ymb_sdk::run(&[GeneratorEntry { name: \"generate\", generate }], &[]);\n}\n\nfn generate(_ctx: &mut Context) -> Result<Vec<GeneratedFile>> {\n    Ok(Vec::new())\n}\n",
            )?;
            let mut mod_yaml =
                fs::read_to_string(&mod_cfg_path).map_err(|e| Diagnostic::io(&mod_cfg_path, e))?;
            if !mod_yaml.contains("generators:") {
                if !mod_yaml.ends_with('\n') {
                    mod_yaml.push('\n');
                }
                mod_yaml.push_str(&format!(
                    "\ngenerators:\n  - id: {crate_name}\n    project: generator\n    binary: {crate_name}\n    entry: generate\n"
                ));
                let organized = crate::fix::yaml::organize_yaml(
                    &mod_cfg_path,
                    &mod_yaml,
                    crate::fix::yaml::YamlKind::Mod,
                    false,
                )?;
                paths::write_atomic(&mod_cfg_path, organized.content)?;
            }
        }
        paths::rename(&project_stage, &dir).map_err(|e| Diagnostic::io(&dir, e))
    })();
    let _ = paths::remove_tree(&context.mods, &staged);
    outcome?;

    Ok(json!({
        "summary": t!(cli_summary_init, id = id),
        "id": id,
        "name": display_name,
        "description": description,
        "example": example,
        "projectPath": paths::display(&dir),
        "configPath": paths::display(dir.join("config").join(layout::MOD_CONFIG)),
        "recoveredInterruptedOperation": recovered
    }))
}
