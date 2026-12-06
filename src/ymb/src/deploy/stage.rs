use super::*;

pub(super) fn carry_engine(previous: &Path, next: &Path) -> Result<()> {
    let engine = previous.join(".ymb/engine");
    paths::assert_no_links(previous, &engine)?;
    if !engine.is_dir() {
        return Ok(());
    }
    if engine.join("lock").exists() {
        return Err(error(crate::messages::text(
            "deploy.stage.carry_engine.a_rust_installation_is_active_wait_for",
        )));
    }
    for entry in fs::read_dir(&engine).map_err(|cause| Diagnostic::io(&engine, cause))? {
        let entry = entry.map_err(|cause| Diagnostic::io(&engine, cause))?;
        let name = entry.file_name();
        if name
            .to_str()
            .and_then(|name| name.strip_suffix("-windows-x64"))
            .is_some_and(|version| semver::Version::parse(version).is_ok())
        {
            paths::copy_tree_volatile(&entry.path(), &next.join(".ymb/engine").join(name))?;
        }
    }
    Ok(())
}

pub(super) fn carry_user_data(previous: &Path, next: &Path, projects: &[Project]) -> Result<()> {
    carry_user_files(previous, next, projects)?;
    check_preserved_layout(next)
}

pub(super) fn carry_user_files(previous: &Path, next: &Path, projects: &[Project]) -> Result<()> {
    let mut settings = json!({});
    let defaults = serde_json::to_value(config::BuilderConfig::default()).unwrap();
    for name in [layout::CONFIG, layout::LOCAL_CONFIG] {
        let path = previous.join(name);
        paths::assert_no_links(previous, &path)?;
        if path.try_exists().map_err(|e| Diagnostic::io(&path, e))? {
            let source = String::from_utf8(paths::read_limited(&path, 16 << 20)?)
                .map_err(|e| error(e.to_string()))?;
            let source = migrate_config(&source, u64::from(ymb_core::metadata::CONFIG_VERSION));
            let mut document = config::yaml(&source, &path)?;
            let _: config::BuilderConfig = config::decode(&document, &path)?;
            if name == layout::CONFIG
                && let Some(root) = document.value.as_object_mut()
            {
                for section in ["paths", "settings"] {
                    if let (Some(fields), Some(default_fields)) = (
                        root.get_mut(section).and_then(Value::as_object_mut),
                        defaults.get(section).and_then(Value::as_object),
                    ) {
                        fields.retain(|k, v| default_fields.get(k) != Some(v));
                        if fields.is_empty() {
                            root.remove(section);
                        }
                    }
                }
            }
            ymb_core::templates::merge(&mut settings, &document.value);
        }
    }
    if let Some(mods) = settings.get_mut("mods").and_then(Value::as_object_mut) {
        mods.retain(|id, _| {
            projects
                .iter()
                .any(|project| paths::key(&project.id) == paths::key(id))
        });
    }
    let has_custom = settings.as_object().is_some_and(|map| {
        map.iter().any(|(key, value)| match key.as_str() {
            "version" => false,
            "variables" | "mods" | "paths" | "settings" => {
                value.as_object().is_none_or(|fields| !fields.is_empty())
            }
            _ => true,
        })
    });
    if has_custom {
        config::write(&next.join(layout::LOCAL_CONFIG), &settings)?;
    }
    let mods = previous.join("mods");
    let mut roots = HashMap::new();
    paths::assert_no_links(previous, &mods)?;
    if mods.is_dir() {
        for entry in fs::read_dir(&mods).map_err(|cause| Diagnostic::io(&mods, cause))? {
            let entry = entry.map_err(|cause| Diagnostic::io(&mods, cause))?;
            if !entry
                .file_type()
                .map_err(|cause| Diagnostic::io(&entry.path(), cause))?
                .is_dir()
            {
                continue;
            }
            let root = entry.path().join("config");
            let path = root.join("ymb.mod.yaml");
            paths::assert_no_links(&mods, &path)?;
            if !path.is_file() {
                continue;
            }
            let source = String::from_utf8(paths::read_limited(&path, 16 << 20)?)
                .map_err(|cause| config::config_error(&path, cause.to_string()))?;
            let document = config::yaml(&source, &path)?;
            if let Some(project) = projects
                .iter()
                .find(|project| document.value["id"] == project.id)
                && let Some(previous) = roots.insert(project.id.clone(), root)
            {
                return Err(config::config_error(
                    &path,
                    crate::messages::format(
                        "config.project.discover.project_id_arg0_is_also_used_by",
                        &[
                            ("ARG0", project.id.clone()),
                            ("ARG1", paths::display(previous.join("ymb.mod.yaml"))),
                        ],
                    ),
                ));
            }
        }
    }
    for project in projects {
        let root = if let Some(root) = roots.remove(&project.id) {
            root
        } else {
            let root = mods.join(&project.name).join("config");
            let config = root.join("ymb.mod.yaml");
            // Older installations without a project ID can only be matched by folder name.
            if config
                .try_exists()
                .map_err(|e| Diagnostic::io(&config, e))?
            {
                continue;
            }
            root
        };
        let source = ymb_core::storage::persistent(&root)?;
        let target = paths::resolve(next, &format!("mods/{}/config/.ymb", project.name))?;
        if source
            .try_exists()
            .map_err(|e| Diagnostic::io(&source, e))?
        {
            if source.is_dir() {
                // Never carry compiled generator binaries or stale distribution scratch across updates.
                copy_tree_volatile(
                    &source,
                    &target,
                    &["g", "dist-stage", "dist.previous", "dist.lock"],
                )?;
            } else {
                paths::copy_atomic_volatile(&source, &target)?;
            }
        }
    }
    Ok(())
}

fn check_preserved_layout(next: &Path) -> Result<()> {
    let report = doctor(next)?;
    check_update_paths(next, &report)?;
    check_game_root(next.parent().unwrap(), &report)?;
    for (key, expected) in [
        ("sourceMods", next.join("mods")),
        ("workRoot", next.join(".ymb/build")),
        ("cacheRoot", next.join(".ymb/cache")),
    ] {
        if report[key]
            .as_str()
            .map(|p| paths::canonical_missing(Path::new(p)))
            .transpose()?
            != Some(paths::canonical_missing(&expected)?)
        {
            return Err(error(crate::messages::text(
                "deploy.stage.check_preserved_layout.preserving_user_data_requires_the_default_sourcemods",
            )));
        }
    }
    Ok(())
}

fn doctor(builder: &Path) -> Result<Value> {
    let bytes = execute(
        Command::new(builder_executable(builder))
            .arg("doctor")
            .arg("--ymb-path")
            .arg(builder)
            .arg("--json"),
    )?;
    let mut report: Value = serde_json::from_slice(&bytes).map_err(|e| error(e.to_string()))?;
    Ok(report["data"].take())
}

pub(super) fn check_game_root(root: &Path, report: &Value) -> Result<()> {
    if report["gameRoot"]
        .as_str()
        .map(|path| paths::canonical_missing(Path::new(path)))
        .transpose()?
        != Some(paths::canonical_missing(root)?)
    {
        return Err(error(crate::messages::text(
            "deploy.stage.restore_live.ymb_points_at_another_warno_mod_folder",
        )));
    }
    Ok(())
}

pub(super) fn check_update_paths(builder: &Path, report: &Value) -> Result<PathBuf> {
    let configured = report["operationLockRoot"]
        .as_str()
        .ok_or_else(|| error(crate::messages::text("deploy.stage.check_update_paths.the_builder_needs_to_report_operationlockroot_download")))?;
    if paths::canonical_missing(Path::new(configured))?
        != paths::canonical_missing(&builder_lock_root(builder))?
        || report["pendingTransaction"] != false
    {
        return Err(error(crate::messages::text(
            "deploy.stage.check_update_paths.finish_pending_operations_and_use_the_default",
        )));
    }
    let recovery = report["recoveryRoot"].as_str().ok_or_else(|| {
        error(crate::messages::text(
            "deploy.stage.check_update_paths.the_builder_did_not_report_recoveryroot",
        ))
    })?;
    let recovery = paths::canonical_missing(Path::new(recovery))?;
    if recovery != paths::canonical_missing(&builder.join(".ymb/state"))? {
        return Err(error(crate::messages::text(
            "deploy.stage.check_update_paths.this_installation_has_a_custom_recoveryroot_recover",
        )));
    }
    Ok(recovery)
}

fn update_recovery(root: &Path, builder: &Path) -> Result<PathBuf> {
    let report = doctor(builder)?;
    check_game_root(root, &report)?;
    check_update_paths(builder, &report)
}

pub(super) fn allow_builder_version(builder: &Path, projects: &[(Project, PathBuf)]) -> Result<()> {
    let manifest: Value = serde_json::from_slice(&paths::read_limited(
        &builder.join("release-manifest.json"),
        64 << 20,
    )?)
    .map_err(|cause| error(cause.to_string()))?;
    let version = manifest["version"].as_str().ok_or_else(|| {
        error(crate::messages::text(
            "deploy.stage.allow_builder_version.the_builder_manifest_has_no_version",
        ))
    })?;
    let config_version = manifest
        .get("configVersion")
        .and_then(Value::as_u64)
        .unwrap_or(u64::from(ymb_core::metadata::CONFIG_VERSION));
    let parsed = semver::Version::parse(version).map_err(|cause| error(cause.to_string()))?;
    let local = builder.join(layout::LOCAL_CONFIG);
    paths::assert_no_links(builder, &local)?;
    let mut settings = if local.exists() {
        let bytes = paths::read_limited(&local, 16 << 20)?;
        let text = std::str::from_utf8(&bytes).map_err(|e| error(e.to_string()).at(&local))?;
        let document = config::yaml(text, &local)?;
        if !document.value.is_object() {
            return Err(error("Local builder configuration must be a YAML mapping.").at(&local));
        }
        document.value
    } else {
        json!({"version": config_version})
    };
    let mut changed = false;
    for (project, _) in projects {
        let path = builder
            .join("mods")
            .join(&project.name)
            .join("config/ymb.mod.yaml");
        let bytes = paths::read_limited(&path, 16 << 20)?;
        let text = std::str::from_utf8(&bytes).map_err(|e| error(e.to_string()).at(&path))?;
        let document = config::yaml(text, &path)?;
        if let Some(required) = document.value.get("requires").and_then(Value::as_str) {
            let req =
                semver::VersionReq::parse(required).map_err(|cause| error(cause.to_string()))?;
            if !crate::version::matches(&req, &parsed, !parsed.pre.is_empty()) {
                let key = settings
                    .get("mods")
                    .and_then(Value::as_object)
                    .and_then(|mods| {
                        mods.keys()
                            .find(|existing| paths::key(existing) == paths::key(&project.id))
                            .cloned()
                    })
                    .unwrap_or_else(|| project.id.clone());
                settings["mods"][key]["allowUnsupportedYmb"] = json!(version);
                changed = true;
            }
        }
    }
    if changed {
        config::write(&local, &settings)?;
    }
    Ok(())
}

pub fn stage(
    root: &Path,
    work: &Path,
    builder: &Path,
    projects: &[(Project, PathBuf)],
    unsupported: bool,
) -> Result<PathBuf> {
    let unpacked_builder = work.join("builder");
    remove(work, &unpacked_builder)?;
    let unpacked_builder = extract_builder(builder, &unpacked_builder)?;
    if !builder_executable(&unpacked_builder).is_file()
        || !unpacked_builder.join(layout::EXECUTABLE).is_file()
        || !unpacked_builder.join(layout::CONFIG).is_file()
        || unpacked_builder.join(layout::LOCAL_CONFIG).exists()
    {
        return Err(error(crate::messages::text(
            "deploy.stage.stage.the_builder_package_needs_its_executable_and",
        )));
    }
    let next = transaction::prepare_next(root, work)?;
    copy_tree_volatile(&unpacked_builder, &next, &[])?;
    for (project, source) in projects {
        copy_tree_volatile(source, &next.join("mods").join(&project.name), &[])?;
    }
    if unsupported {
        allow_builder_version(&next, projects)?;
    }
    update_recovery(root, &next)?;
    let report = execute(&mut project_command(
        &next,
        "list",
        &["--json"],
        projects.iter().map(|(project, _)| project),
    ))?;
    let report: Value = serde_json::from_slice(&report).map_err(|e| error(e.to_string()))?;
    if report["status"] != "ok"
        || report["data"]["unmatchedFilters"]
            .as_array()
            .is_some_and(|filters| !filters.is_empty())
    {
        return Err(error(crate::messages::text(
            "deploy.stage.stage.the_staged_builder_rejected_the_projects_the",
        )));
    }
    Ok(next)
}

pub(super) fn validate_build(
    root: &Path,
    next: &Path,
    previous: Option<&Path>,
    projects: &[Project],
) -> Result<()> {
    let validate = || execute(&mut project_command(next, "validate", &[], projects)).map(|_| ());
    let Some(previous) = previous else {
        return validate();
    };
    let originals = update_recovery(root, previous)?;
    if !originals
        .try_exists()
        .map_err(|e| Diagnostic::io(&originals, e))?
    {
        return validate();
    }
    let staged = update_recovery(root, next)?;
    let relative = paths::strip_prefix(&paths::canonical_missing(next)?, &staged)
        .and_then(Path::to_str)
        .ok_or_else(|| {
            error(crate::messages::text(
                "deploy.stage.check_update_paths.this_installation_has_a_custom_recoveryroot_recover",
            ))
        })?;
    with_work(next, relative, |copy| {
        copy_tree_volatile(&originals, copy, &[])?;
        validate()
    })
}

pub(super) fn restore_live(root: &Path) -> Result<OperationLock> {
    let builder = root.join("YMB");
    files(&builder, &[])?;
    update_recovery(root, &builder)?;
    // No project filter: replacing YMB also discards every project's saved originals.
    execute(
        Command::new(builder_executable(&builder))
            .arg("recover")
            .arg("--ymb-path")
            .arg(&builder)
            .args(["--yes", "--reset-changed"]),
    )?;
    let lock = lock_builder(&builder)?;
    let report = doctor(&builder)?;
    if report["trackedFiles"]
        .as_object()
        .is_none_or(|files| !files.is_empty())
    {
        return Err(error(crate::messages::text(
            "deploy.stage.restore_live.another_command_synced_files_during_recovery_close",
        )));
    }
    Ok(lock)
}
