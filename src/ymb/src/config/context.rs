use super::*;

#[derive(Clone, Debug)]
pub struct Context {
    pub root: PathBuf,
    pub config_path: PathBuf,
    pub config: BuilderConfig,
    pub game: PathBuf,
    pub mods: PathBuf,
    pub work: PathBuf,
    pub output: PathBuf,
    pub cache: PathBuf,
    pub conflicts: PathBuf,
    pub state: PathBuf,
    pub lock: PathBuf,
    pub journal: PathBuf,
}
impl Context {
    pub fn resolve(input: Option<&Path>) -> Result<Self> {
        Self::resolve_mode(input, false, true)
    }
    pub fn resolve_recovery(input: Option<&Path>) -> Result<Self> {
        Self::resolve_mode(input, true, false)
    }
    pub fn resolve_release(input: Option<&Path>) -> Result<Self> {
        Self::resolve_mode(input, false, false)
    }
    fn resolve_mode(input: Option<&Path>, legacy_paths: bool, require_game: bool) -> Result<Self> {
        use ymb_core::layout;
        let candidate =
            paths::absolute(input.unwrap_or(
                &std::env::current_dir().map_err(|e| Diagnostic::io(Path::new("."), e))?,
            ))?;
        let root = if input.is_some() {
            candidate
        } else {
            let is_root = |parent: &&Path| {
                parent.join(layout::CONFIG).is_file()
                    || parent.join(layout::LOCAL_CONFIG).is_file()
                    || parent.join("release-manifest.json").is_file()
                    || parent.join("src/ymb/Cargo.toml").is_file()
            };
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.ancestors().find(is_root).map(Path::to_owned))
                .or_else(|| candidate.ancestors().find(is_root).map(Path::to_owned))
                .unwrap_or(candidate)
        };
        let root = paths::canonical_missing(&root)?;
        let mut config_path = root.join(layout::CONFIG);
        let mut config = BuilderConfig::default();
        let mut origins: BTreeMap<String, PathBuf> = BTreeMap::new();
        for name in [layout::CONFIG, layout::LOCAL_CONFIG] {
            let path = root.join(name);
            paths::assert_no_links(&root, &path)?;
            if !path.try_exists().map_err(|e| Diagnostic::io(&path, e))? {
                continue;
            }
            let source = String::from_utf8(paths::read_limited(&path, 16 << 20)?)
                .map_err(|e| config_error(&path, e.to_string()))?;
            let document = yaml(&source, &path)?;
            let _: BuilderConfig = decode(&document, &path)?;
            if let Some(map) = document.value.as_object() {
                for section in ["paths", "settings"] {
                    if let Some(fields) = map.get(section).and_then(Value::as_object) {
                        for key in fields.keys() {
                            origins.insert(format!("{section}.{key}"), path.clone());
                        }
                    }
                }
                if map.contains_key("variables") {
                    origins.insert("variables".into(), path.clone());
                }
                if let Some(mods) = map.get("mods").and_then(Value::as_object) {
                    for (id, value) in mods {
                        origins.insert(format!("mods.{}", paths::key(id)), path.clone());
                        if let Some(patches) = value.get("patches").and_then(Value::as_object) {
                            for patch in patches.keys() {
                                origins.insert(
                                    format!(
                                        "mods.{}.patches.{}",
                                        paths::key(id),
                                        paths::key(patch)
                                    ),
                                    path.clone(),
                                );
                            }
                        }
                    }
                }
            }
            let mut incoming = document.value;
            if let Some(mods) = incoming.get("mods").and_then(Value::as_object) {
                let mut file_mods = std::collections::HashSet::new();
                for (id, value) in mods {
                    let mod_key = paths::key(id);
                    if !file_mods.insert(mod_key) {
                        return Err(config_error(
                            &path,
                            crate::messages::format(
                                "config.context.resolve_mode.duplicate_customization_key",
                                &[("KEY", id.as_str())],
                            ),
                        ));
                    }
                    if let Some(patches) = value.get("patches").and_then(Value::as_object) {
                        let mut file_patches = std::collections::HashSet::new();
                        for patch in patches.keys() {
                            if !file_patches.insert(paths::key(patch)) {
                                return Err(config_error(
                                    &path,
                                    crate::messages::format(
                                        "config.context.resolve_mode.duplicate_customization_key",
                                        &[("KEY", format!("{id}.{patch}"))],
                                    ),
                                ));
                            }
                        }
                    }
                }
            }
            let mut merged = serde_json::to_value(&config).unwrap();
            align_case_insensitive_keys(&merged, &mut incoming);
            templates::merge(&mut merged, &incoming);
            config = decode(
                &YamlDocument {
                    value: merged,
                    lines: document.lines,
                    source: document.source,
                },
                &path,
            )?;
            config_path = path;
        }
        let path_for = |field: &str| -> &Path {
            origins
                .get(field)
                .map(PathBuf::as_path)
                .unwrap_or(&config_path)
        };
        let resolve = |field: &str, path: &str| -> Result<PathBuf> {
            if path.trim().is_empty() {
                return Err(config_error(
                    path_for(field),
                    crate::messages::text(
                        "config.context.resolve_mode.configured_roots_must_not_be_empty",
                    ),
                ));
            }
            paths::canonical_missing(&root.join(path))
        };
        let game = resolve("paths.gameRoot", &config.paths.game_root)?;
        let mods = resolve("paths.sourceMods", &config.paths.source_mods)?;
        let work = resolve("paths.workRoot", &config.paths.work_root)?;
        let cache = resolve("paths.cacheRoot", &config.paths.cache_root)?;
        let state = resolve("paths.recoveryRoot", &config.paths.recovery_root)?;
        let lock = resolve("paths.operationLockRoot", &config.paths.operation_lock_root)?;
        let journal = resolve(
            "paths.stateTransactionRoot",
            &config.paths.state_transaction_root,
        )?;
        let data = [game.join("GameData"), game.join("CommonData")];
        let roots = [
            ("paths.sourceMods", &mods),
            ("paths.workRoot", &work),
            ("paths.cacheRoot", &cache),
            ("paths.recoveryRoot", &state),
            ("paths.operationLockRoot", &lock),
            ("paths.stateTransactionRoot", &journal),
        ];
        for (i, (name, path)) in roots.iter().enumerate() {
            if path.parent().is_none()
                || path.is_file()
                || (*name != "paths.sourceMods"
                    && (!legacy_paths || *path == &work || *path == &cache)
                    && [
                        ".git",
                        ".github",
                        ".cargo",
                        ".agents",
                        "src",
                        layout::SDK,
                        "resources",
                        "docs",
                        "licenses",
                    ]
                    .iter()
                    .any(|dir| paths::strip_prefix(&root.join(dir), path).is_some()))
            {
                return Err(config_error(
                    path_for(name),
                    crate::messages::format(
                        "config.context.resolve_mode.choose_separate_folder",
                        &[("NAME", name.to_string()), ("PATH", paths::display(path))],
                    ),
                ));
            }
            if [layout::CONFIG, layout::LOCAL_CONFIG]
                .iter()
                .any(|file| paths::overlaps(path, &root.join(file)).unwrap_or(true))
            {
                return Err(config_error(
                    path_for(name),
                    crate::messages::format(
                        "config.context.resolve_mode.name_contains_the_installation_settings_file",
                        &[("NAME", name.to_string())],
                    ),
                ));
            }
            if !legacy_paths {
                for reserved in [
                    "dist",
                    ".ymb/dist-stage",
                    ".ymb/dist.previous",
                    ".ymb/dist.lock",
                ] {
                    if paths::overlaps(path, &root.join(reserved))? {
                        return Err(config_error(
                            path_for(name),
                            crate::messages::format(
                                "config.context.resolve_mode.name_overlaps_reserved_distribution_storage",
                                &[("NAME", name.to_string())],
                            ),
                        ));
                    }
                }
            }
            if paths::overlaps(path, &root.join(".ymb/target"))?
                || paths::overlaps(path, &root.join(".ymb/dev-target"))?
                || paths::overlaps(path, &root.join(".ymb/stale"))?
                || paths::overlaps(path, &root.join(".ymb/g"))?
                || paths::overlaps(path, &root.join(".ymb/mods"))?
                || paths::overlaps(path, &root.join(".ymb/releases"))?
                || paths::overlaps(path, &root.join(".ymb/engine"))?
            {
                return Err(config_error(
                    path_for(name),
                    crate::messages::format(
                        "config.context.resolve_mode.name_overlaps_reserved_compiler_or_rust_engine",
                        &[("NAME", name.to_string())],
                    ),
                ));
            }
            for (other_name, other) in &roots[i + 1..] {
                if paths::overlaps(path, other)? {
                    return Err(config_error(
                        path_for(name),
                        crate::messages::format(
                            "config.context.resolve_mode.name_overlaps_other_name",
                            &[
                                ("NAME", name.to_string()),
                                ("OTHER_NAME", other_name.to_string()),
                            ],
                        ),
                    ));
                }
            }
            if paths::overlaps(path, &root)?
                && !paths::key(path.to_string_lossy())
                    .starts_with(&format!("{}/", paths::key(root.to_string_lossy())))
            {
                return Err(config_error(
                    path_for(name),
                    crate::messages::format(
                        "config.context.resolve_mode.name_cannot_contain_the_builder_root",
                        &[("NAME", name.to_string())],
                    ),
                ));
            }
            for data in &data {
                if paths::overlaps(path, data)? {
                    return Err(config_error(
                        path_for(name),
                        crate::messages::format(
                            "config.context.resolve_mode.name_overlaps_live_game_data",
                            &[("NAME", name.to_string())],
                        ),
                    ));
                }
            }
            if paths::overlaps(path, &game)?
                && !paths::key(path.to_string_lossy())
                    .starts_with(&format!("{}/", paths::key(game.to_string_lossy())))
            {
                return Err(config_error(
                    path_for(name),
                    crate::messages::format(
                        "config.context.resolve_mode.name_must_not_contain_the_warno_mod",
                        &[("NAME", name.to_string())],
                    ),
                ));
            }
        }
        if !legacy_paths && paths::strip_prefix(&root.join(".ymb"), &cache).is_none() {
            return Err(config_error(
                path_for("paths.cacheRoot"),
                crate::messages::text(
                    "config.context.resolve_mode.paths_cacheroot_must_stay_inside_this_builder",
                ),
            ));
        }
        for path in &data {
            if !path.is_dir() && (require_game || path.exists()) {
                return Err(Diagnostic::new(
                    "LayoutError",
                    crate::messages::text(
                        "config.context.resolve_mode.the_warno_mod_folder_needs_gamedata_and",
                    ),
                    crate::messages::text(
                        "config.context.resolve_mode.create_a_mod_with_warno_s_tools",
                    ),
                )
                .at(path));
            }
        }
        config.settings.validate(path_for)?;
        if !config.variables.is_object() {
            return Err(config_error(
                path_for("variables"),
                crate::messages::text("config.context.resolve_mode.variables_must_be_a_mapping"),
            ));
        }
        let mut seen_mods = std::collections::HashSet::new();
        for (id, custom) in &config.mods {
            let mod_key = paths::key(id);
            if !seen_mods.insert(mod_key.clone()) {
                return Err(config_error(
                    path_for(&format!("mods.{mod_key}")),
                    crate::messages::format(
                        "config.context.resolve_mode.duplicate_customization_key",
                        &[("KEY", id.as_str())],
                    ),
                ));
            }
            let mut seen_patches = std::collections::HashSet::new();
            for patch in custom.patches.keys() {
                let patch_key = paths::key(patch);
                if !seen_patches.insert(patch_key.clone()) {
                    return Err(config_error(
                        path_for(&format!("mods.{mod_key}.patches.{patch_key}")),
                        crate::messages::format(
                            "config.context.resolve_mode.duplicate_customization_key",
                            &[("KEY", format!("{id}.{patch}"))],
                        ),
                    ));
                }
            }
            for (origin_key, field, variables) in std::iter::once((
                format!("mods.{mod_key}"),
                format!("mods.{id}.variables"),
                &custom.variables,
            ))
            .chain(custom.patches.iter().map(|(patch, custom)| {
                (
                    format!("mods.{mod_key}.patches.{}", paths::key(patch)),
                    format!("mods.{id}.patches.{patch}.variables"),
                    &custom.variables,
                )
            })) {
                if !variables.is_object() {
                    return Err(config_error(
                        path_for(&origin_key),
                        crate::messages::format(
                            "config.context.resolve_mode.field_must_be_a_mapping",
                            &[("FIELD", field)],
                        ),
                    ));
                }
            }
        }
        Ok(Self {
            root,
            config_path,
            output: work.join("output"),
            cache,
            conflicts: work.join("conflicts"),
            config,
            game,
            mods,
            work,
            state,
            lock,
            journal,
        })
    }
    pub fn target(&self, path: &str) -> Result<PathBuf> {
        paths::resolve(&self.game, &paths::game_relative(path)?)
    }
}

fn align_case_insensitive_keys(base: &Value, incoming: &mut Value) {
    let Some(base_mods) = base.get("mods").and_then(Value::as_object) else {
        return;
    };
    let Some(incoming_mods) = incoming.get_mut("mods").and_then(Value::as_object_mut) else {
        return;
    };
    let existing_mods: std::collections::HashMap<String, String> = base_mods
        .keys()
        .map(|key| (paths::key(key), key.clone()))
        .collect();
    let old = std::mem::take(incoming_mods);
    for (id, mut value) in old {
        let canonical_id = existing_mods.get(&paths::key(&id)).cloned().unwrap_or(id);
        if let Some(base_patches) = base_mods
            .get(&canonical_id)
            .and_then(|m| m.get("patches"))
            .and_then(Value::as_object)
            && let Some(incoming_patches) = value.get_mut("patches").and_then(Value::as_object_mut)
        {
            let existing_patches: std::collections::HashMap<String, String> = base_patches
                .keys()
                .map(|key| (paths::key(key), key.clone()))
                .collect();
            let old_patches = std::mem::take(incoming_patches);
            for (patch_id, patch_value) in old_patches {
                let canonical_patch = existing_patches
                    .get(&paths::key(&patch_id))
                    .cloned()
                    .unwrap_or(patch_id);
                incoming_patches.insert(canonical_patch, patch_value);
            }
        }
        incoming_mods.insert(canonical_id, value);
    }
}
