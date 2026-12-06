use super::*;

impl<'a> Materialized<'a> {
    pub fn base_target(&mut self, path: &str) -> Result<Option<Snapshot>> {
        match self.project_base.get(&paths::key(path)) {
            Some(output) => Ok(output.content.clone()),
            None => self.original(path),
        }
    }
    pub fn new(plan: &'a Plan) -> Result<Self> {
        let built = Self::inspection(plan)?;
        built.manifest.validate_backups(&plan.context)?;
        Ok(built)
    }
    pub fn inspection(plan: &'a Plan) -> Result<Self> {
        let manifest = Manifest::load(&plan.context)?;
        let manifest_index = manifest
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| (paths::key(&entry.target_relative_path), index))
            .collect();

        Ok(Self {
            plan,
            store: Store::new(&plan.context)?,
            cache: Cache::new(&plan.context, plan.selection.use_cache),
            generator_caches: HashMap::new(),
            manifest,
            manifest_index,
            originals: BTreeMap::new(),
            outputs: BTreeMap::new(),
            project_base: BTreeMap::new(),
            owned: BTreeMap::new(),
            owned_originals: BTreeMap::new(),
            replace_catalog: HashMap::new(),
            replace_targets: HashMap::new(),
            read_values_cache: HashMap::new(),
            variables_cache: HashMap::new(),
            notices: Vec::new(),
            tests: Vec::new(),
            skipped: Vec::new(),
            metrics: Metrics::default(),
            compiled: HashMap::new(),
        })
    }
    pub fn original(&mut self, target: &str) -> Result<Option<Snapshot>> {
        let target = paths::game_relative(target)?;
        let key = paths::key(&target);
        if let Some(snapshot) = self.originals.get(&key) {
            return Ok(snapshot.clone());
        }
        let snapshot = if let Some(&index) = self.manifest_index.get(&key) {
            let entry = &self.manifest.entries[index];
            if entry.original_exists {
                let backup = paths::resolve(
                    &self.plan.context.state.join("originals"),
                    &entry.backup_file_name,
                )?;
                if !backup.is_file() {
                    return Err(state::recovery(
                        &backup,
                        crate::messages::format(
                            "state.mod.original_backup.original_backup_is_missing_for_arg0",
                            &[("ARG0", entry.target_relative_path.to_string())],
                        ),
                    ));
                }
                let captured = self.store.capture(&backup, kind(&target))?;
                if let Some(expected) = &entry.original_content_hash
                    && captured.hash != *expected
                {
                    return Err(state::recovery(
                        &backup,
                        crate::messages::text(
                            "state.mod.original_backup.original_backup_checksum_does_not_match",
                        ),
                    ));
                }
                Some(captured)
            } else {
                None
            }
        } else {
            let path = self.plan.context.target(&target)?;
            match std::fs::symlink_metadata(&path) {
                Ok(metadata) => {
                    if !metadata.is_file() || paths::is_link_at(&path, &metadata) {
                        return Err(state::recovery(
                            &path,
                            crate::messages::text("common.shared.input_is_not_a_regular_file"),
                        ));
                    }
                    let snapshot = self.store.capture(&path, kind(&target))?;
                    if state::comment_style(&target).is_some() {
                        use std::io::Read;
                        let mut prefix = [0; 512];
                        let count = std::fs::File::open(&snapshot.path)
                            .and_then(|mut file| file.read(&mut prefix))
                            .map_err(|e| Diagnostic::io(&path, e))?;
                        if state::has_marker_header(&prefix[..count], &target) {
                            return Err(state::recovery(
                                &path,
                                crate::messages::text(
                                    "engine.materialized.original.a_ymb_marked_file_has_no_saved",
                                ),
                            ));
                        }
                    }
                    Some(snapshot)
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(Diagnostic::io(&path, error)),
            }
        };
        self.originals.insert(key, snapshot.clone());
        Ok(snapshot)
    }
    pub fn visible(&mut self, target: &str, project: usize) -> Result<Option<Snapshot>> {
        let key = paths::key(target);
        if let Some(output) = self.outputs.get(&key) {
            let visible = output.contributors.iter().all(|owner| {
                self.project_id(&owner.mod_id).is_some_and(|earlier| {
                    earlier == project || self.plan.can_layer(project, earlier)
                })
            });
            if visible {
                return Ok(output.content.clone());
            }
        }
        if !self.replace_targets.contains_key(&project) {
            let replace = self.plan.projects[project].config_root.join("replace");
            let sources = self.replacement_sources(project)?;
            let mut map = HashMap::new();
            if !sources.is_empty() {
                let variables = self.variables(project, None)?;
                for source in sources {
                    let relative = paths::strip_prefix(&replace, &source)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/");
                    let resolved = resolve_path_template(&relative, &variables)?;
                    let resolved_key = paths::key(&resolved);
                    if map.insert(resolved_key, source).is_some() {
                        return Err(conflict(
                            &resolved,
                            crate::messages::text(
                                "engine.pipeline.materialize_project.a_mod_wide_replacement_collides_with_a",
                            ),
                        ));
                    }
                }
            }
            self.replace_targets.insert(project, map);
        }
        if let Some(source) = self
            .replace_targets
            .get(&project)
            .and_then(|map| map.get(&key))
            .cloned()
        {
            let variables = self.variables(project, None)?;
            let input = if let Some(snapshot) = self.overlay(&source) {
                snapshot.clone()
            } else {
                self.store.capture(&source, kind(target))?
            };
            return template_snapshot(
                &self.store,
                &input,
                target,
                &variables,
                template_file(&source.to_string_lossy()) || is_ndf(target),
            )
            .map(Some);
        }
        self.original(target)
    }
    fn project_id(&self, id: &str) -> Option<usize> {
        self.plan.projects.iter().position(|p| p.config.id == id)
    }
    pub(super) fn replacement_sources(&mut self, project: usize) -> Result<Vec<PathBuf>> {
        let replace = self.plan.projects[project].config_root.join("replace");
        if let std::collections::hash_map::Entry::Vacant(entry) =
            self.replace_catalog.entry(project)
        {
            entry.insert(paths::walk(&replace, true)?.into_iter().collect());
        }
        let mut sources: BTreeMap<_, _> = self.replace_catalog[&project]
            .iter()
            .map(|path| (paths::key(path.to_string_lossy()), path.clone()))
            .collect();
        sources.extend(
            self.owned
                .iter()
                .filter(|(_, (path, _))| paths::strip_prefix(&replace, path).is_some())
                .map(|(key, (path, _))| (key.clone(), path.clone())),
        );
        Ok(sources.into_values().collect())
    }
    pub fn overlay(&self, path: &Path) -> Option<&Snapshot> {
        let key = paths::key(path.to_string_lossy());
        self.owned.get(&key).map(|(_, snapshot)| snapshot)
    }
    pub fn stage_owned(&mut self, path: &Path, snapshot: Snapshot) {
        let key = paths::key(path.to_string_lossy());
        let path = self
            .owned
            .get(&key)
            .map(|(existing, _)| existing.clone())
            .unwrap_or_else(|| path.to_owned());
        self.owned.insert(key, (path, snapshot));
        self.replace_targets.clear();
    }
    pub fn owned_hash(&self, path: &Path) -> Result<Option<String>> {
        if let Some(snapshot) = self.overlay(path) {
            return Ok(Some(snapshot.hash.clone()));
        }
        state::file_hash(path)
    }
    pub fn owned_read(&mut self, path: &Path) -> Result<Option<Snapshot>> {
        if let Some(snapshot) = self.overlay(path) {
            return Ok(Some(snapshot.clone()));
        }
        let key = paths::key(path.to_string_lossy());
        let snapshot = match std::fs::symlink_metadata(path) {
            Ok(metadata) => {
                if !metadata.is_file() || paths::is_link_at(path, &metadata) {
                    return Err(state::recovery(
                        path,
                        crate::messages::text(
                            "state.mod.file_hash.a_protected_target_is_not_a_regular",
                        ),
                    ));
                }
                Some(self.store.capture(path, ContentKind::Text)?)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(Diagnostic::io(path, error)),
        };
        self.owned_originals
            .entry(key)
            .or_insert_with(|| (path.to_owned(), snapshot.as_ref().map(|s| s.hash.clone())));
        Ok(snapshot)
    }
    pub fn variables(&mut self, project: usize, patch: Option<usize>) -> Result<Value> {
        if let Some(cached) = self.variables_cache.get(&(project, patch)) {
            return Ok(cached.clone());
        }
        let owner = &self.plan.projects[project];
        let mut reads = self.read_values(&owner.config.read_values)?;
        let patch_ref = patch.map(|id| &owner.patches[id]);
        if let Some(patch_ref) = patch_ref {
            templates::merge(
                &mut reads,
                &self.read_values(&patch_ref.config.read_values)?,
            );
        }
        let raw = config::variables(&self.plan.context, owner, patch_ref, &reads)?;
        let mut literals: HashSet<String> = [
            "config",
            "modPersistentRoot",
            "modSessionRoot",
            "modRootName",
            "modId",
            "modName",
            "modDescription",
            "patchId",
            "patchName",
            "patchDescription",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        if let Some(read_map) = reads.as_object() {
            let mod_custom = self.plan.context.config.mod_customization(&owner.config.id);
            let patch_custom = patch_ref.and_then(|p| {
                mod_custom.and_then(|custom| custom.patch_customization(&p.config.id))
            });
            for key in read_map.keys() {
                let overridden = owner.config.variables.get(key).is_some()
                    || patch_ref.is_some_and(|p| p.config.variables.get(key).is_some())
                    || self.plan.context.config.variables.get(key).is_some()
                    || mod_custom.is_some_and(|c| c.variables.get(key).is_some())
                    || patch_custom.is_some_and(|c| c.variables.get(key).is_some());
                if !overridden {
                    literals.insert(key.clone());
                }
            }
        }
        let resolved = templates::resolve_with_literals(&raw, &raw, literals)?;
        self.variables_cache
            .insert((project, patch), resolved.clone());
        Ok(resolved)
    }
    fn read_values(&mut self, requests: &BTreeMap<String, ReadValue>) -> Result<Value> {
        let mut values = json!({});
        for (name, request) in requests {
            let candidates = std::iter::once(&request.path)
                .chain(&request.fallback_paths)
                .cloned()
                .collect();
            let key = (paths::key(&request.file), candidates);
            if let Some(value) = self.read_values_cache.get(&key) {
                values[name] = value.clone();
                continue;
            }
            let input = self
                .original(&request.file)?
                .ok_or_else(|| missing(&request.file))?;
            let source = input.text().map_err(|error| error.at(&request.file))?;
            let parts =
                ndf::read::split_path(&request.path).map_err(|error| error.at(&request.file))?;
            let mut result = read_value(&source, &parts, &request.file);
            if result
                .as_ref()
                .is_err_and(|error| error.code.as_deref() == Some("E16"))
            {
                for path in &request.fallback_paths {
                    let parts =
                        ndf::read::split_path(path).map_err(|error| error.at(&request.file))?;
                    match read_value(&source, &parts, &request.file) {
                        Err(error) if error.code.as_deref() == Some("E16") => continue,
                        alternative => {
                            result = alternative;
                            break;
                        }
                    }
                }
            }
            let value = result.map_err(|error| {
                let error = error.at(&request.file);
                if request.fallback_paths.is_empty() {
                    error
                } else {
                    error.with("fallbackPaths", &request.fallback_paths)
                }
            })?;
            self.read_values_cache.insert(key, value.clone());
            values[name] = value;
        }
        Ok(values)
    }
    pub fn combine(
        &mut self,
        next: Output,
        project: usize,
        observed: Observed<'_>,
        owners: &[String],
    ) -> Result<()> {
        let key = paths::key(&next.target);
        let Some(previous) = self.outputs.get(&key).cloned() else {
            let overlap = key
                .match_indices('/')
                .find_map(|(end, _)| self.outputs.get(&key[..end]))
                .or_else(|| {
                    let prefix = format!("{key}/");
                    let (child, output) = self.outputs.range(prefix.clone()..).next()?;
                    child.starts_with(&prefix).then_some(output)
                });
            if let Some(existing) = overlap {
                return Err(conflict(
                    &next.target,
                    crate::messages::text(
                        "engine.materialized.combine.a_file_target_overlaps_another_output_s",
                    ),
                )
                .with("otherTarget", &existing.target));
            }
            self.outputs.insert(key, next);
            return Ok(());
        };
        let mut contributors = previous.contributors.clone();
        for owner in &next.contributors {
            if !contributors.contains(owner) {
                contributors.push(owner.clone());
            }
        }
        let permitted = previous.contributors.iter().all(|owner| {
            self.project_id(&owner.mod_id)
                .is_some_and(|earlier| earlier == project || self.plan.can_layer(project, earlier))
        });
        let merged = (|| -> Result<(Option<Snapshot>, bool)> {
            Ok(match (&previous.content, &next.content) {
                (None, None) => (None, previous.preserve && next.preserve),
                (Some(a), Some(b)) if a.hash == b.hash => {
                    (Some(a.clone()), previous.preserve && next.preserve)
                }
                (Some(a), Some(b)) => {
                    if !owners.is_empty() {
                        let current = a.text()?;
                        let proposed = b.text()?;
                        let original =
                            if permitted && observed == Observed::Present(a.hash.as_str()) {
                                current.clone()
                            } else {
                                self.original(&next.target)?
                                    .map(|s| s.text())
                                    .transpose()?
                                    .unwrap_or_default()
                            };
                        let merged = generated::merge(
                            &original,
                            &current,
                            &proposed,
                            owners,
                            self.plan.context.config.settings.diff_budget(),
                        )?
                        .ok_or_else(|| {
                            conflict(
                                &next.target,
                                crate::messages::text("engine.materialized.combine.generated_output_changes_text_outside_its_declared"),
                            )
                        })?;
                        (Some(self.store.put(merged, ContentKind::Text)?), false)
                    } else if permitted
                        && (observed == Observed::Present(a.hash.as_str())
                            || next.source_type == "replace")
                    {
                        (Some(b.clone()), next.preserve)
                    } else {
                        if previous.preserve || next.preserve {
                            return Err(conflict(
                                &next.target,
                                crate::messages::text(
                                    "engine.materialized.combine.independent_byte_exact_outputs_contain_different_data",
                                ),
                            ));
                        }
                        let base=self.original(&next.target)?.ok_or_else(||conflict(&next.target,crate::messages::text("engine.materialized.combine.independent_outputs_create_different_versions_of_the")))?.text()?;
                        let merged = text::merge(
                            &base,
                            &[&a.text()?, &b.text()?],
                            self.plan.context.config.settings.diff_budget(),
                        )
                        .map_err(|e| e.at(&next.target).with("contributors", &contributors))?;
                        (Some(self.store.put(merged, ContentKind::Text)?), false)
                    }
                }
                (previous_content, _)
                    if permitted
                        && (match (previous_content, observed) {
                            (Some(a), Observed::Present(h)) => a.hash == h,
                            (None, Observed::Absent) => true,
                            _ => next.source_type == "replace",
                        }) =>
                {
                    (next.content.clone(), next.preserve)
                }
                _ => {
                    return Err(conflict(
                        &next.target,
                        crate::messages::text(
                            "engine.materialized.combine.a_deletion_conflicts_with_another_contribution",
                        ),
                    ));
                }
            })
        })();
        let (content, preserve) = match merged {
            Ok(result) => result,
            Err(error) => {
                return self.report_conflict(&previous, &next, error);
            }
        };
        self.outputs.insert(
            key,
            Output {
                content,
                contributors,
                preserve,
                ..next
            },
        );
        Ok(())
    }
    fn report_conflict(
        &mut self,
        previous: &Output,
        next: &Output,
        error: Box<Diagnostic>,
    ) -> Result<()> {
        let error = error.with(
            "contributors",
            json!({"current": previous.contributors, "incoming": next.contributors}),
        );
        if self.plan.check_only {
            return Err(error);
        }
        let directory = self.plan.context.conflicts.join(hash(&next.target));
        paths::assert_no_links(&self.plan.context.work, &directory)?;
        if directory.exists() {
            paths::remove_tree(&self.plan.context.work, &directory)?;
        }
        if let Some(base) = self.original(&next.target)? {
            paths::copy_atomic_volatile(&base.path, &directory.join("original.bin"))?;
        }
        for (name, output) in [("current", previous), ("incoming", next)] {
            if let Some(snapshot) = &output.content {
                paths::copy_atomic_volatile(
                    &snapshot.path,
                    &directory.join(format!("{name}.bin")),
                )?;
            }
            paths::write_atomic_volatile(
                &directory.join(format!("{name}.json")),
                serde_json::to_vec_pretty(&json!({
                    "target": output.target,
                    "deleted": output.content.is_none(),
                    "contributors": output.contributors
                }))
                .unwrap(),
            )?;
        }
        Err(error.with("conflictPreviewPath", &directory).detail(
            crate::messages::text("engine.materialized.report_conflict.compare_original_current_and_incoming_files_in"),
        ))
    }
}

fn numeric_path(parts: &[String]) -> bool {
    matches!(parts, [name] if !name.starts_with('@'))
}

fn read_value(source: &str, parts: &[String], file: &str) -> Result<Value> {
    if numeric_path(parts) {
        return ndf::read::numeric_definition(source, &parts[0])?.ok_or_else(|| {
            config::config_error(
                Path::new(file),
                crate::messages::format(
                    "engine.materialized.read_values.definition_arg0_is_not_numeric",
                    &[("ARG0", parts[0].clone())],
                ),
            )
        });
    }
    let range = ndf::read::path_segments(source, parts)?;
    let raw = source[range].trim();
    raw.parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
        .map_or_else(|| Ok(json!(raw)), templates::number)
}
