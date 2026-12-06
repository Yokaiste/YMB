use super::*;

pub(super) fn template_snapshot(
    store: &Store,
    input: &Snapshot,
    target: &str,
    variables: &Value,
    template: bool,
) -> Result<Snapshot> {
    let output = if template {
        let text = input.text()?;
        let resolved = templates::resolve_resolved(&json!(text), variables)?;
        let text = resolved
            .as_str()
            .map_or_else(|| resolved.to_string(), str::to_owned);
        store.put(text, ContentKind::Text)?
    } else {
        input.clone()
    };
    if is_ndf(target) {
        store.validate_ndf(&output, target)?;
    }
    Ok(output)
}
pub(super) fn patch_after(plan: &Plan, later: PatchRef, earlier: PatchRef) -> bool {
    let mut pending = vec![later];
    let mut seen = HashSet::new();
    while let Some(key) = pending.pop() {
        if !seen.insert(key) {
            continue;
        }
        if let Some(deps) = plan.patch_dependencies.get(&key) {
            if deps.contains(&earlier) {
                return true;
            }
            pending.extend(deps);
        }
    }
    false
}
pub(super) fn file_operations(
    built: &mut Materialized<'_>,
    key: PatchRef,
    variables: &Value,
    file_owners: &mut HashMap<String, PatchRef>,
) -> Result<()> {
    let plan = built.plan;
    let project = &plan.projects[key.project];
    let patch = plan.patch(key);
    for operation in &patch.config.files {
        if operation.op == "remove" {
            let target = paths::game_relative(&resolve_path_template(
                operation.target.as_ref().unwrap(),
                variables,
            )?)?;
            let mut candidates: BTreeMap<String, String> = game_files(built, &target)?
                .into_iter()
                .map(|path| (paths::key(&path), path))
                .collect();
            for output in built.outputs.values() {
                if output.target.eq_ignore_ascii_case(&target)
                    || paths::key(&output.target).starts_with(&format!("{}/", paths::key(&target)))
                {
                    candidates
                        .entry(paths::key(&output.target))
                        .or_insert_with(|| output.target.clone());
                }
            }
            let mut count = 0;
            for (target_key, target) in candidates {
                let existing = built.visible(&target, key.project)?;
                if existing.is_none() {
                    continue;
                }
                check_file_owner(plan, file_owners, key, &target)?;
                let output = Output {
                    target: target.clone(),
                    content: None,
                    contributors: vec![contributor(project, Some(patch), None)],
                    source_type: "file".into(),
                    preserve: true,
                };
                let observed = match built.outputs.get(&target_key) {
                    Some(existing_output) => match existing_output.content.as_ref() {
                        Some(snapshot) => Observed::Present(snapshot.hash.as_str()),
                        None => Observed::Absent,
                    },
                    None => existing
                        .as_ref()
                        .map_or(Observed::Absent, |s| Observed::Present(s.hash.as_str())),
                };
                let observed_hash = match observed {
                    Observed::Present(h) => Some(h.to_owned()),
                    _ => None,
                };
                let observed = match (&observed, observed_hash.as_deref()) {
                    (Observed::Present(_), Some(h)) => Observed::Present(h),
                    (Observed::Absent, _) => Observed::Absent,
                    _ => Observed::Unobserved,
                };
                built.combine(output, key.project, observed, &[])?;
                file_owners.insert(target_key, key);
                count += 1;
            }
            if let Some(expect) = &operation.expect
                && count != expect.files
            {
                return Err(conflict(
                    &target,
                    crate::messages::format(
                        "engine.files.file_operations.file_operation_expected_arg0_files_found_arg1",
                        &[
                            ("ARG0", format!("{}", expect.files)),
                            ("ARG1", format!("{count}")),
                        ],
                    ),
                ));
            }
            if count == 0 {
                built.notices.push(json!({"code":"W10","modId":project.config.id,"patchId":patch.config.id,"path":target,"reason":crate::messages::text("engine.files.file_operations.file_removal_has_no_files_left_to")}));
            }
            continue;
        }
        let source = operation.source.as_ref().unwrap();
        let source_path = paths::relative(&resolve_path_template(&source.path, variables)?)?;
        let destination = paths::game_relative(&resolve_path_template(
            operation.destination.as_ref().unwrap(),
            variables,
        )?)?;
        let source_root = match source.root.as_str() {
            "patch" => patch.root.clone(),
            "mod" => project.config_root.clone(),
            "game" => plan.context.game.clone(),
            "exampleAssets" => plan
                .context
                .game
                .parent()
                .unwrap_or(&plan.context.game)
                .join("ExampleAssets"),
            _ => unreachable!(),
        };
        let absolute = paths::resolve(&source_root, &source_path)?;
        let mut sources: BTreeMap<String, String> = BTreeMap::new();
        let game = source.root == "game";
        if game {
            paths::game_relative(&source_path)?;
            for file in game_files(built, &source_path)? {
                let suffix = paths::strip_prefix(Path::new(&source_path), Path::new(&file))
                    .map(|rest| rest.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                sources.insert(suffix, file);
            }
        } else if absolute.is_file() {
            sources.insert(String::new(), source_path.clone());
        } else if absolute.is_dir() {
            for file in paths::walk(&absolute, true)? {
                let suffix = file
                    .strip_prefix(&absolute)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                let relative = file
                    .strip_prefix(&source_root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                sources.insert(suffix, relative);
            }
        }
        if sources.is_empty() {
            return Err(missing(&source_path));
        }
        if let Some(expect) = &operation.expect
            && expect.files != sources.len()
        {
            return Err(conflict(
                &source_path,
                crate::messages::format(
                    "engine.files.file_operations.file_operation_expected_arg0_files_found_arg1",
                    &[
                        ("ARG0", format!("{}", expect.files)),
                        ("ARG1", format!("{}", sources.len())),
                    ],
                ),
            ));
        }
        for (suffix, source_path) in sources {
            let target = if suffix.is_empty() {
                destination.clone()
            } else {
                paths::game_relative(&format!("{destination}/{suffix}"))?
            };
            let target_key = paths::key(&target);
            check_file_owner(plan, file_owners, key, &target)?;
            let existing = built.visible(&target, key.project)?;

            if operation.op == "add" && existing.is_some() {
                return Err(conflict(
                    &target,
                    crate::messages::text(
                        "engine.files.file_operations.add_requires_an_absent_destination",
                    ),
                ));
            }
            if operation.op == "replace" && existing.is_none() {
                return Err(missing(&target));
            }
            let input = if game {
                built
                    .original(&source_path)?
                    .ok_or_else(|| missing(&source_path))?
            } else {
                let path = paths::resolve(&source_root, &source_path)?;
                built
                    .overlay(&path)
                    .cloned()
                    .map_or_else(|| built.store.capture(&path, kind(&source_path)), Ok)?
            };
            let snapshot = template_snapshot(
                &built.store,
                &input,
                &target,
                variables,
                !matches!(source.root.as_str(), "game" | "exampleAssets")
                    && (template_file(&source_path) || is_ndf(&target)),
            )?;
            built.combine(
                Output {
                    target: target.clone(),
                    content: Some(snapshot),
                    contributors: vec![contributor(project, Some(patch), None)],
                    source_type: "file".into(),
                    preserve: matches!(source.root.as_str(), "game" | "exampleAssets")
                        || !(template_file(&source_path) || is_ndf(&target)),
                },
                key.project,
                existing
                    .as_ref()
                    .map_or(Observed::Absent, |s| Observed::Present(s.hash.as_str())),
                &[],
            )?;
            file_owners.insert(target_key, key);
        }
    }
    Ok(())
}
pub(super) fn check_file_owner(
    plan: &Plan,
    owners: &HashMap<String, PatchRef>,
    key: PatchRef,
    target: &str,
) -> Result<()> {
    if let Some(previous) = owners.get(&paths::key(target))
        && *previous != key
        && !patch_after(plan, key, *previous)
    {
        return Err(conflict(
            target,
            crate::messages::text(
                "engine.files.check_file_owner.patches_changing_the_same_file_need_an",
            ),
        ));
    }
    Ok(())
}
pub(super) fn game_files(
    built: &mut Materialized<'_>,
    target: &str,
) -> Result<std::collections::BTreeSet<String>> {
    let path = built.plan.context.target(target)?;
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    let added: HashSet<String> = built
        .manifest
        .entries
        .iter()
        .filter(|entry| !entry.original_exists)
        .map(|entry| paths::key(&entry.target_relative_path))
        .collect();
    if path.is_file() {
        let key = paths::key(target);
        if !added.contains(&key) {
            files.insert(key, target.to_owned());
        }
    } else if path.is_dir() {
        for file in paths::walk(&path, true)? {
            let relative = file
                .strip_prefix(&built.plan.context.game)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let key = paths::key(&relative);
            if !added.contains(&key) {
                files.insert(key, relative);
            }
        }
    }
    let target_key = paths::key(target);
    let prefix = format!("{target_key}/");
    for entry in &built.manifest.entries {
        let relative = &entry.target_relative_path;
        let key = paths::key(relative);
        if entry.original_exists && (key == target_key || key.starts_with(&prefix)) {
            files.entry(key).or_insert_with(|| relative.clone());
        }
    }
    Ok(files.into_values().collect())
}

fn find_references_in_source(source: &str, wanted: &[String]) -> Vec<String> {
    if !wanted.iter().any(|name| source.contains(name.as_str())) {
        return Vec::new();
    }
    let mut found = HashSet::new();
    let mut lexer = ndf::lexer::Lexer::new(source, 0);
    let Ok(mut token) = lexer.next_token() else {
        return Vec::new();
    };
    let mut prev_is_template = false;
    while token.kind != ndf::lexer::Kind::Eof && found.len() != wanted.len() {
        let Ok(next) = lexer.next_token() else {
            break;
        };
        if token.kind == ndf::lexer::Kind::Word
            && !prev_is_template
            && !matches!(next.text, "is" | "=" | ":")
        {
            for name in wanted {
                if token.text == name || token.text.split('/').any(|part| part == name) {
                    found.insert(name.clone());
                }
            }
        }
        prev_is_template = token.kind == ndf::lexer::Kind::Word && token.text == "template";
        token = next;
    }
    found.into_iter().collect()
}

pub(super) fn check_references(
    built: &mut Materialized<'_>,
    removed: &HashMap<PatchRef, String>,
) -> Result<()> {
    let mut wanted = BTreeMap::new();
    let mut declaring_targets = HashSet::new();
    for key in &built.plan.patches {
        if removed.contains_key(key) {
            continue;
        }
        let variables = built.variables(key.project, Some(key.patch))?;
        for target in &built.plan.patch(*key).config.targets {
            if let Some(expect) = &target.expect {
                if !expect.referenced.is_empty() {
                    declaring_targets
                        .insert(paths::key(resolve_path_template(&target.file, &variables)?));
                }
                for name in &expect.referenced {
                    wanted.insert(resolve_path_template(name, &variables)?, *key);
                }
            }
        }
    }
    if wanted.is_empty() {
        return Ok(());
    }
    let mut found = HashSet::new();
    let mut output_candidates = BTreeMap::new();
    for output in built.outputs.values() {
        if is_ndf(&output.target)
            && let Some(snapshot) = output.content.clone()
        {
            output_candidates.insert(
                (
                    !declaring_targets.contains(&paths::key(&output.target)),
                    paths::key(&output.target),
                ),
                snapshot,
            );
        }
    }
    for snapshot in output_candidates.into_values() {
        if found.len() == wanted.len() {
            break;
        }
        let remaining: Vec<String> = wanted
            .keys()
            .filter(|name| !found.contains(*name))
            .cloned()
            .collect();
        let source = snapshot.text()?;
        found.extend(find_references_in_source(&source, &remaining));
    }
    if found.len() < wanted.len() {
        let remaining: Vec<String> = wanted
            .keys()
            .filter(|name| !found.contains(*name))
            .cloned()
            .collect();
        let mut disk_candidates = BTreeMap::new();
        for root in ["GameData", "CommonData"] {
            for file in paths::walk(&built.plan.context.game.join(root), true)? {
                let relative = file
                    .strip_prefix(&built.plan.context.game)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                let key = paths::key(&relative);
                if is_ndf(&relative) && !built.outputs.contains_key(&key) {
                    disk_candidates.insert(key, relative);
                }
            }
        }
        let mut scan_files: Vec<(PathBuf, Option<String>, usize)> = Vec::new();
        for (key, target) in disk_candidates {
            if let Some(&index) = built.manifest_index.get(&key) {
                let entry = &built.manifest.entries[index];
                if !entry.original_exists {
                    continue;
                }
                let path = paths::resolve(
                    &built.plan.context.state.join("originals"),
                    &entry.backup_file_name,
                )?;
                if let Ok(meta) = std::fs::metadata(&path)
                    && meta.is_file()
                {
                    scan_files.push((
                        path,
                        entry.original_content_hash.clone(),
                        meta.len() as usize,
                    ));
                }
            } else {
                let path = built.plan.context.target(&target)?;
                if let Ok(meta) = std::fs::metadata(&path)
                    && meta.is_file()
                {
                    scan_files.push((path, None, meta.len() as usize));
                }
            }
        }
        let hits = parallel::map(
            &scan_files,
            built.plan.context.config.settings.parallel_limits(),
            |(_, _, bytes)| parallel::Cost {
                memory_bytes: (*bytes).saturating_mul(2).max(64 << 10),
                work_bytes: *bytes,
            },
            |(path, expected_hash, _)| -> Result<Vec<String>> {
                let Ok(bytes) = paths::read_limited(path, 64 << 20) else {
                    return Ok(Vec::new());
                };
                if let Some(expected) = expected_hash
                    && hash(&bytes) != *expected
                {
                    return Err(state::recovery(
                        path,
                        crate::messages::text(
                            "state.mod.original_backup.original_backup_checksum_does_not_match",
                        ),
                    ));
                }
                let Ok(text) = String::from_utf8(bytes) else {
                    return Ok(Vec::new());
                };
                Ok(find_references_in_source(&text, &remaining))
            },
        );
        for batch in hits {
            found.extend(batch?);
        }
    }
    let errors = wanted
        .into_iter()
        .filter(|(name, _)| !found.contains(name))
        .map(|(name, key)| {
            *attach(
                Diagnostic::new(
                    "SelectorError",
                    crate::messages::format(
                        "engine.files.check_references.no_finished_ndf_file_references_name",
                        &[("NAME", name)],
                    ),
                    crate::messages::text(
                        "engine.files.check_references.update_the_block_that_should_reference_it",
                    ),
                )
                .at(&built.plan.patch(key).config_path),
                &built.plan.projects[key.project],
                Some(built.plan.patch(key)),
            )
        })
        .collect();
    match Diagnostic::group(errors) {
        Some(error) => Err(error),
        None => Ok(()),
    }
}
