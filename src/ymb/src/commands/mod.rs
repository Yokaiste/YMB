use crate::{
    config::{self, Context},
    engine::{self, Materialized},
    plan::{Plan, Selection},
    state::{self, Manifest, ManifestEntry, OperationLock, Root, TrackedState, Transaction},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    time::Instant,
};
use ymb_core::{Diagnostic, Result, hash, metadata, ndf, parallel, paths};

pub fn prepare(context: Context, selection: Selection) -> Result<Plan> {
    let projects = config::discover(&context)?;
    Plan::new(context, selection, projects)
}
pub fn build(context: Context, selection: Selection, command: &str) -> Result<Value> {
    let _progress = crate::ui::Progress::start(vec![
        crate::messages::text("commands.inspect.inspect.read_projects_and_resolve_selection")
            .into(),
    ]);
    let save_preview = command != "validate" && !selection.dry_run;
    let _lock = OperationLock::acquire(&context, command)?;
    let recovered = state::prepare_pending(&context, !save_preview)?;
    let mut plan = prepare(context, selection)?;
    plan.check_only = !save_preview;
    plan.require_matches()?;
    if plan.projects.is_empty() {
        return Err(Diagnostic::new(
            "CommandError",
            crate::messages::text("common.shared.no_projects_found"),
            crate::messages::text("common.shared.add_or_create_project"),
        )
        .at(&plan.context.mods));
    }
    let mut sync_selection = plan.selection.clone();
    if !sync_selection.mod_filters.is_empty() {
        sync_selection.mod_filters.extend(
            plan.mods
                .iter()
                .map(|id| plan.projects[*id].config.id.clone()),
        );
    }
    if !sync_selection.patch_filters.is_empty() {
        sync_selection
            .patch_filters
            .extend(plan.patches.iter().map(|key| plan.qualified(*key)));
    }
    let mut steps =
        vec![crate::messages::text("commands.mod.build.prepare_build_workspace").to_owned()];
    let first_project_step = 1 + steps.len();
    steps.extend(plan.mods.iter().map(|id| {
        crate::messages::format(
            "commands.mod.build.build_project_arg0",
            &[("ARG0", plan.projects[*id].config.name.to_string())],
        )
    }));
    steps
        .push(crate::messages::text("commands.mod.build.check_references_and_final_output").into());
    let preview_step = 1 + steps.len();
    if save_preview {
        steps.push(
            crate::messages::text("commands.mod.build.stage_preview_and_generator_owned_files")
                .into(),
        );
        if command == "sync" {
            steps.push(
                crate::messages::text("commands.mod.build.apply_files_and_save_originals").into(),
            );
        }
        steps.push(
            crate::messages::text(
                "commands.mod.build.save_preview_and_finish_the_file_transaction",
            )
            .into(),
        );
    }
    crate::ui::extend_steps(steps);
    crate::ui::step(1);
    if let Err(error) = crate::plugin::prepare(&mut plan) {
        crate::ui::failed_step(1);
        return Err(error);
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
    warnings.extend(built.skipped.iter().map(|item|json!({"code":"W2","reason":crate::messages::text("commands.mod.build.an_optional_patch_could_not_run"),"modId":item.mod_id,"patchId":item.patch_id,"cause":item.reason,"patch":item})));
    let mut changed = 0;
    let tracked = if command == "sync" {
        check_tracked(&built, &sync_selection, &mut warnings)?
    } else {
        BTreeMap::new()
    };
    let obsolete: Vec<_> = built
        .manifest
        .entries
        .iter()
        .filter(|entry| {
            let key = paths::key(&entry.target_relative_path);
            tracked.contains_key(&key) && !built.outputs.contains_key(&key)
        })
        .cloned()
        .collect();
    let staged = save_preview.then(|| built.store.root.join("preview"));
    if save_preview {
        crate::ui::step(preview_step);
    }
    let started = Instant::now();
    let outputs = prepare_outputs(&built, staged.as_deref())?;
    if let Some(staged) = staged.as_deref() {
        built.metrics.record("preview", started);
        let mut transaction = Transaction::begin(&plan.context, command)?;
        let started = Instant::now();
        let result = (|| -> Result<()> {
            commit_owned(&built, &mut transaction)?;
            if command == "sync" {
                crate::ui::step(preview_step + 1);
                changed = sync(&mut built, &tracked, &obsolete, staged, &mut transaction)?;
            }
            crate::ui::step(preview_step + if command == "sync" { 2 } else { 1 });
            transaction.publish_preview(staged)?;
            Ok(())
        })();
        transaction.complete(result)?;
        built.metrics.record(
            if command == "sync" {
                "applyAndPublish"
            } else {
                "publish"
            },
            started,
        );
    }
    let summary = crate::messages::quantity(
        match (command, plan.selection.dry_run) {
            ("validate", true) => "commands.mod.build.summary.validate_dry",
            ("validate", false) => "commands.mod.build.summary.validate",
            ("sync", true) => "commands.mod.build.summary.sync_plan",
            (_, true) => "commands.mod.build.summary.plan",
            ("sync", false) => "commands.mod.build.summary.sync",
            _ => "commands.mod.build.summary.build",
        },
        outputs.len() + obsolete.len(),
        &[],
    );
    let (warning_notices, notices): (Vec<_>, Vec<_>) =
        built.notices.into_iter().partition(|item| {
            item["code"]
                .as_str()
                .is_some_and(|code| crate::diagnostics::severity(code) == "warning")
        });
    warnings.extend(warning_notices);
    let mut report = json!({"summary":summary,"outputs":outputs,"changedFiles":changed,"warnings":warnings,"notices":notices,"tests":built.tests,"skippedPatches":built.skipped,"metrics":built.metrics,"recoveredInterruptedOperation":recovered,"previewPath":plan.context.output,"previewPublished":save_preview,"applied":command=="sync"&&!plan.selection.dry_run,"dryRun":plan.selection.dry_run});
    if command == "sync" {
        let (originals, additions): (Vec<_>, Vec<_>) =
            obsolete.iter().partition(|entry| entry.original_exists);
        report["restoreOriginals"] = json!(
            originals
                .iter()
                .map(|entry| &entry.target_relative_path)
                .collect::<Vec<_>>()
        );
        report["removeAdditions"] = json!(
            additions
                .iter()
                .map(|entry| &entry.target_relative_path)
                .collect::<Vec<_>>()
        );
    }
    Ok(report)
}
fn reset_work(context: &Context) -> Result<()> {
    paths::assert_no_links(&context.work, &context.work)?;
    if context.work.exists() {
        let preview = paths::key(context.output.to_string_lossy());
        for entry in fs::read_dir(&context.work).map_err(|e| Diagnostic::io(&context.work, e))? {
            let path = entry.map_err(|e| Diagnostic::io(&context.work, e))?.path();
            paths::assert_no_links(&context.work, &path)?;
            if paths::key(path.to_string_lossy()) != preview {
                if path.is_dir() {
                    paths::remove_tree(&context.work, &path)?;
                } else {
                    fs::remove_file(&path).map_err(|e| Diagnostic::io(&path, e))?;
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
    let mut errors = Vec::new();
    let mut tracked = BTreeMap::new();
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
                    && !output.is_some_and(|output| {
                        output.contributors.iter().any(|next| {
                            next.mod_id == owner.mod_id
                                && next.patch_id == owner.patch_id
                                && next.generator_id == owner.generator_id
                        })
                    })
            })
            .collect();
        if !excluded.is_empty() {
            errors.push(*Diagnostic::new(
                "ConflictError",
                crate::messages::text("commands.mod.check_tracked.this_sync_would_remove_excluded_contributors_from"),
                crate::messages::text("commands.mod.check_tracked.include_all_contributors_in_the_sync_selection"),
            ).at(&entry.target_relative_path).with("contributors", excluded));
            continue;
        }
        let (state, hash) = state::classify(&built.plan.context, entry)?;
        if state == TrackedState::Changed {
            if selection.reset_changed {
                warnings.push(json!({"code":"W4","reason":crate::messages::text("commands.mod.check_tracked.external_edits_to_a_tracked_file_will"),"path":entry.target_relative_path}));
            } else {
                errors.push(*changed_error(&entry.target_relative_path));
            }
        }
        tracked.insert(key, hash);
    }
    if let Some(error) = Diagnostic::group(errors) {
        return Err(error);
    }
    Ok(tracked)
}
fn prepare_outputs(built: &Materialized<'_>, staged: Option<&Path>) -> Result<Vec<Value>> {
    if let Some(staged) = staged {
        fs::create_dir(staged).map_err(|e| Diagnostic::io(staged, e))?;
    }
    let mut deletions = Vec::new();
    let mut outputs = Vec::new();
    // Create and validate shared parents before writers start on Windows.
    for output in built.outputs.values() {
        let target = match staged {
            Some(staged) if output.content.is_some() => {
                let target = paths::resolve(staged, &output.target)?;
                let parent = target.parent().unwrap();
                fs::create_dir_all(parent).map_err(|e| Diagnostic::io(parent, e))?;
                Some(target)
            }
            Some(_) => {
                deletions.push(
                    json!({"targetRelativePath":output.target,"contributors":output.contributors}),
                );
                None
            }
            None => None,
        };
        outputs.push((output, target));
    }
    let mut limits = built.plan.context.config.settings.parallel_limits();
    // Copy throughput plateaus at eight writers on the measured Windows workload.
    limits.threads = limits.threads.min(8);
    let reports = parallel::map(
        &outputs,
        limits,
        |(output, _)| {
            output
                .content
                .as_ref()
                .map_or(0, |content| (content.bytes as usize).saturating_mul(4))
        },
        |(output, target)| -> Result<Value> {
            let (file_hash, file_bytes) = match &output.content {
                Some(content)
                    if output.preserve || state::comment_style(&output.target).is_none() =>
                {
                    if let Some(target) = target {
                        paths::copy_atomic_volatile(&content.path, target)?;
                    }
                    (Some(content.hash.clone()), content.bytes)
                }
                Some(content) => {
                    let bytes = state::marked_bytes(
                        &content.read()?,
                        &output.target,
                        &output.contributors,
                        &built.plan.context.root,
                    )?;
                    if let Some(target) = target {
                        paths::write_atomic_volatile(target, &bytes)?;
                    }
                    (Some(hash(&bytes)), bytes.len() as u64)
                }
                None => (None, 0),
            };
            Ok(json!({
                "targetRelativePath": output.target,
                "state": if output.content.is_some() { "present" } else { "absent" },
                "contentHash": output.content.as_ref().map(|content| &content.hash),
                "bytes": output.content.as_ref().map_or(0, |content| content.bytes),
                "fileHash": file_hash,
                "fileBytes": file_bytes,
                "sourceType": output.source_type,
                "contributors": output.contributors,
            }))
        },
    )
    .into_iter()
    .collect::<Result<Vec<_>>>()?;
    if let Some(staged) = staged {
        paths::write_atomic(
            &staged.join("deletions.json"),
            serde_json::to_vec_pretty(
                &json!({"version":metadata::CACHE_VERSION,"files":deletions}),
            )
            .unwrap(),
        )?;
    }
    Ok(reports)
}
fn commit_owned(built: &Materialized<'_>, transaction: &mut Transaction) -> Result<()> {
    for (path, expected) in built.owned_originals.values() {
        let Some(snapshot) = built.overlay(path) else {
            continue;
        };
        let relative = paths::strip_prefix(&built.plan.context.mods, path)
            .ok_or_else(|| {
                Diagnostic::new(
                    "GeneratorError",
                    crate::messages::text(
                        "commands.mod.commit_owned.an_owned_write_escaped_the_source_project",
                    ),
                    crate::messages::text(
                        "commands.mod.commit_owned.use_context_owned_file_helpers",
                    ),
                )
            })?
            .to_string_lossy()
            .replace('\\', "/");
        transaction.set_file(Root::Mods, &relative, Some(&snapshot.path), Some(expected))?;
    }
    Ok(())
}
fn sync(
    built: &mut Materialized<'_>,
    tracked: &BTreeMap<String, Option<String>>,
    obsolete: &[ManifestEntry],
    staged: &Path,
    transaction: &mut Transaction,
) -> Result<usize> {
    let targets: Vec<_> = built.outputs.values().map(|o| o.target.clone()).collect();
    for target in targets {
        built.original(&target)?;
    }
    let context = &built.plan.context;
    let mut entries = built.manifest.map();
    let mut changed = 0;
    for entry in obsolete {
        let key = paths::key(&entry.target_relative_path);
        changed += usize::from(restore(transaction, context, entry, &tracked[&key])?);
        entries.remove(&key);
    }
    let targets: Vec<_> = built.outputs.keys().cloned().collect();
    for key in targets {
        let output = built.outputs[&key].clone();
        let original = built.original(&output.target)?;
        let original_hash = original.as_ref().map(|s| s.hash.clone());
        let expected = tracked.get(&key).unwrap_or(&original_hash);
        let original_exists = original.is_some();
        let name = entries.get(&key).map_or_else(
            || {
                state::backup_name(
                    &output.target,
                    original_hash.as_deref().unwrap_or(&hash([])),
                    engine::is_ndf(&output.target),
                )
            },
            |entry| entry.backup_file_name.clone(),
        );
        if let Some(snapshot) = original {
            let already_verified = entries.get(&key).is_some_and(|entry| {
                entry.original_exists
                    && entry.backup_file_name == name
                    && entry.original_content_hash.as_deref() == Some(snapshot.hash.as_str())
            });
            if !already_verified {
                let backup = context.state.join("originals").join(&name);
                if !backup.exists() {
                    transaction.set_file(
                        Root::State,
                        &format!("originals/{name}"),
                        Some(&snapshot.path),
                        Some(&None),
                    )?;
                } else if paths::hash_file(&backup)? != snapshot.hash {
                    return Err(state::recovery(
                        &backup,
                        crate::messages::text(
                            "commands.mod.sync.existing_original_backup_has_unexpected_contents",
                        ),
                    ));
                }
            }
        }
        let desired = output
            .content
            .as_ref()
            .map(|_| paths::resolve(staged, &output.target))
            .transpose()?;
        let synced_hash = transaction.set_file(
            Root::Game,
            &output.target,
            desired.as_deref(),
            Some(expected),
        )?;
        changed += usize::from(synced_hash != *expected);
        entries.insert(
            key,
            ManifestEntry {
                target_relative_path: output.target,
                backup_file_name: name,
                original_exists,
                expected_state: if output.content.is_some() {
                    "present".into()
                } else {
                    "absent".into()
                },
                original_content_hash: original_hash,
                synced_content_hash: synced_hash,
                contributors: output.contributors,
            },
        );
    }
    let manifest = Manifest {
        version: Some(metadata::STATE_VERSION),
        entries: entries.into_values().collect(),
    };
    transaction.write(
        Root::State,
        "manifest.json",
        &state::checked_metadata(
            serde_json::to_vec_pretty(&manifest).unwrap(),
            &context.state.join("manifest.json"),
        )?,
    )?;
    prune_originals(&built.manifest, &manifest, transaction)?;
    Ok(changed)
}
fn restore(
    transaction: &mut Transaction,
    context: &Context,
    entry: &ManifestEntry,
    expected: &Option<String>,
) -> Result<bool> {
    let original = entry
        .original_exists
        .then(|| state::original_backup(context, entry))
        .transpose()?;
    let restored = transaction.set_file(
        Root::Game,
        &entry.target_relative_path,
        original.as_deref(),
        Some(expected),
    )?;
    Ok(restored != *expected)
}
fn prune_originals(
    previous: &Manifest,
    remaining: &Manifest,
    transaction: &mut Transaction,
) -> Result<()> {
    let mut keep: HashSet<_> = remaining
        .entries
        .iter()
        .filter(|e| e.original_exists)
        .map(|e| e.backup_file_name.as_str())
        .collect();
    for entry in &previous.entries {
        if entry.original_exists && keep.insert(entry.backup_file_name.as_str()) {
            transaction.set_file(
                Root::State,
                &format!("originals/{}", entry.backup_file_name),
                None,
                None,
            )?;
        }
    }
    Ok(())
}
pub fn recover(context: Context, selection: Selection) -> Result<Value> {
    let _progress = crate::ui::Progress::start(vec![
        crate::messages::text("commands.mod.recover.check_saved_originals_and_selected_files")
            .into(),
    ]);
    let _lock = OperationLock::acquire(&context, "recover")?;
    let interrupted = state::prepare_pending(&context, selection.dry_run)?;
    let manifest = Manifest::load(&context)?;
    manifest.validate_backups(&context)?;
    let selected: Vec<_> = manifest
        .entries
        .iter()
        .filter(|entry| state::selected(entry, &selection))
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
                if !manifest
                    .entries
                    .iter()
                    .any(|entry| state::selected(entry, &single))
                {
                    let mut available: Vec<String> = manifest
                        .entries
                        .iter()
                        .flat_map(|entry| entry.contributors.iter())
                        .filter_map(|owner| {
                            if option == "--mod" {
                                Some(owner.mod_id.clone())
                            } else if selection.mod_filters.is_empty()
                                || state::contributor_selected(
                                    owner,
                                    &Selection {
                                        mod_filters: selection.mod_filters.clone(),
                                        ..Default::default()
                                    },
                                )
                            {
                                owner
                                    .patch_id
                                    .as_ref()
                                    .map(|patch| format!("{}:{patch}", owner.mod_id))
                            } else {
                                None
                            }
                        })
                        .collect();
                    available.sort();
                    available.dedup();
                    return Err(Diagnostic::new(
                        "CommandError",
                        crate::messages::format(
                            "commands.mod.recover.unknown_filter",
                            &[("OPTION", option.into()), ("VALUE", filter.clone())],
                        ),
                        crate::messages::text("commands.mod.recover.check_tracked_selection"),
                    )
                    .with(
                        "filter",
                        json!({"option":option,"value":filter,"availableIds":available}),
                    ));
                }
            }
        }
        if selected.is_empty() {
            return Err(Diagnostic::new(
                "CommandError",
                crate::messages::text("commands.mod.recover.empty_combination"),
                crate::messages::text("commands.mod.recover.check_tracked_selection"),
            ));
        }
    }
    let mut warnings = Vec::new();
    let mut changed_errors = Vec::new();
    let mut preimages = Vec::with_capacity(selected.len());
    for entry in &selected {
        let (state, hash) = state::classify(&context, entry)?;
        if state == TrackedState::Changed {
            if selection.reset_changed {
                warnings.push(json!({"code":"W4","reason":crate::messages::text("commands.mod.check_tracked.external_edits_to_a_tracked_file_will"),"path":entry.target_relative_path}));
            } else {
                changed_errors.push(*changed_error(&entry.target_relative_path));
                continue;
            }
        }
        preimages.push(hash);
        let excluded: Vec<_> = entry
            .contributors
            .iter()
            .filter(|owner| !state::contributor_selected(owner, &selection))
            .collect();
        if !excluded.is_empty() {
            warnings.push(json!({"code":"W5","reason":crate::messages::text("commands.mod.recover.recovery_also_undoes_changes_outside_your_selection"),"path":entry.target_relative_path,"contributors":excluded}));
        }
    }
    if let Some(error) = Diagnostic::group(changed_errors) {
        return Err(error);
    }
    let paths: Vec<_> = selected
        .iter()
        .map(|entry| entry.target_relative_path.clone())
        .collect();
    if !selection.dry_run && !selected.is_empty() {
        crate::ui::extend_steps(vec![
            crate::messages::text("commands.mod.recover.restore_whole_files").into(),
            crate::messages::text("commands.mod.recover.update_recovery_records").into(),
        ]);
        crate::ui::step(1);
        let mut transaction = Transaction::begin(&context, "recover")?;
        let result = (|| -> Result<()> {
            for (entry, expected) in selected.iter().zip(&preimages) {
                restore(&mut transaction, &context, entry, expected)?;
            }
            let keys: HashSet<_> = paths.iter().map(paths::key).collect();
            let remaining = Manifest {
                version: manifest.version,
                entries: manifest
                    .entries
                    .iter()
                    .filter(|entry| !keys.contains(&paths::key(&entry.target_relative_path)))
                    .cloned()
                    .collect(),
            };
            crate::ui::step(2);
            transaction.write(
                Root::State,
                "manifest.json",
                &state::checked_metadata(
                    serde_json::to_vec_pretty(&remaining).unwrap(),
                    &context.state.join("manifest.json"),
                )?,
            )?;
            prune_originals(&manifest, &remaining, &mut transaction)
        })();
        transaction.complete(result)?;
    }
    let summary = crate::messages::quantity(
        if selection.dry_run {
            "commands.mod.recover.summary.plan"
        } else {
            "commands.mod.recover.summary.restore"
        },
        paths.len(),
        &[],
    );
    let (originals, additions): (Vec<&ManifestEntry>, Vec<&ManifestEntry>) = selected
        .iter()
        .copied()
        .partition(|entry| entry.original_exists);
    let restore_originals: Vec<_> = originals
        .iter()
        .map(|entry| &entry.target_relative_path)
        .collect();
    let remove_additions: Vec<_> = additions
        .iter()
        .map(|entry| &entry.target_relative_path)
        .collect();
    Ok(
        json!({"summary":summary,"files":paths,"restoreOriginals":restore_originals,"removeAdditions":remove_additions,"warnings":warnings,"recoveredInterruptedOperation":interrupted,"dryRun":selection.dry_run}),
    )
}
fn changed_error(target: &str) -> Box<Diagnostic> {
    Diagnostic::new(
        "RecoveryError",
        crate::messages::format(
            "commands.mod.changed_error.tracked_file_target_has_external_changes",
            &[("TARGET", target.to_string())],
        ),
        crate::messages::text("commands.mod.changed_error.keep_a_copy_of_those_changes_then"),
    )
    .at(target)
    .code("E12")
}

mod inspect;
pub use inspect::{FindOptions, cleanup, find, inspect, parse_field_filter};
