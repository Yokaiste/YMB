use super::*;
use crate::{
    config::{self, Context, ModProject},
    plan::{Plan, Selection},
    state::OperationLock,
};
use serde_json::json;
use std::collections::{BTreeSet, HashSet};
use ymb_core::layout;
use ymb_sdk::compiler::{self, GeneratorProject, ModMetadata, RenderedManifest, SdkTarget};

pub(crate) struct Prepared {
    executable: Option<PathBuf>,
    project: Option<GeneratorProject>,
    rendered: Option<RenderedManifest>,
    mod_meta: Option<ModMetadata>,
    release: bool,
}

fn normalized_project(project: Option<&str>) -> Option<String> {
    let raw = project?;
    let normalized = paths::relative(raw).unwrap_or_else(|_| raw.replace('\\', "/"));
    let lower = normalized.to_ascii_lowercase();
    for suffix in [
        format!("/{}", layout::GENERATOR_MANIFEST),
        "/cargo.toml".into(),
    ] {
        if lower.ends_with(&suffix) {
            return Some(normalized[..normalized.len() - suffix.len()].to_owned());
        }
    }
    if lower == layout::GENERATOR_MANIFEST || lower == "cargo.toml" {
        return Some(".".into());
    }
    Some(normalized)
}

fn key(root: &Path, generator: &Generator) -> String {
    hash(
        serde_json::to_vec(&(
            root,
            &generator.executable,
            normalized_project(generator.project.as_deref()),
            &generator.binary,
        ))
        .unwrap(),
    )
}

fn inspect(
    builder: &Path,
    owner: &ModProject,
    root: &Path,
    generator: &Generator,
    release: bool,
    check_only: bool,
) -> Result<Prepared> {
    let executable = generator
        .executable
        .as_ref()
        .map(|path| paths::resolve(root, path))
        .transpose()?;
    let project = generator
        .project
        .as_deref()
        .map(|path| compiler::resolve_project(root, path))
        .transpose()?;
    if let Some(project) = project {
        let mod_meta = owner.generator_metadata();
        let rendered = if project.is_managed() {
            if check_only {
                Some(compiler::render_manifest(
                    builder,
                    &project,
                    &mod_meta,
                    SdkTarget::Live,
                )?)
            } else {
                Some(compiler::sync_manifest(builder, &project, &mod_meta)?.rendered)
            }
        } else {
            None
        };
        let fingerprint = compiler::source_fingerprint_for(
            builder,
            &project,
            Some(&mod_meta),
            generator.binary.as_deref(),
        )?;
        let cached = ymb_core::storage::generator(
            &owner.config_root,
            &project.manifest,
            generator.binary.as_deref(),
        )?;
        for executable in std::iter::once(&cached).chain(executable.iter()) {
            if compiler::current_executable(executable, &fingerprint, generator.binary.as_deref())?
                && (!release || crate::release::licenses::available(executable)?)
            {
                if release {
                    crate::release::licenses::prune(executable)?;
                }
                return Ok(Prepared {
                    executable: Some(executable.clone()),
                    project: None,
                    rendered: None,
                    mod_meta: None,
                    release,
                });
            }
        }
        return Ok(Prepared {
            executable: None,
            project: Some(project),
            rendered,
            mod_meta: Some(mod_meta),
            release,
        });
    }
    let executable = executable.unwrap();
    if !executable.is_file() {
        return Err(Diagnostic::new(
            "GeneratorError",
            crate::messages::text("plugin.compile.inspect.the_generator_executable_is_missing"),
            crate::messages::text(
                "plugin.compile.inspect.restore_the_generator_executable_or_register_its",
            ),
        )
        .at(executable));
    }
    Ok(Prepared {
        executable: Some(executable),
        project: None,
        rendered: None,
        mod_meta: None,
        release,
    })
}

pub(crate) fn prepare(plan: &mut crate::plan::Plan) -> Result<()> {
    prepare_mode(plan, false)
}

pub(crate) fn prepare_release(plan: &mut crate::plan::Plan) -> Result<()> {
    prepare_mode(plan, true)
}

fn prepare_mode(plan: &mut crate::plan::Plan, release: bool) -> Result<()> {
    let mut generators = Vec::new();
    for project_index in &plan.mods {
        let owner = &plan.projects[*project_index];
        for (root, generator) in owner
            .config
            .generators
            .iter()
            .map(|generator| (&owner.config_root, generator))
            .chain(
                plan.patches
                    .iter()
                    .filter(|patch| patch.project == *project_index)
                    .flat_map(|patch| {
                        let patch = &owner.patches[patch.patch];
                        patch
                            .config
                            .generators
                            .iter()
                            .map(move |generator| (&patch.root, generator))
                    }),
            )
        {
            if generator.enabled {
                let root = match generator.root {
                    GeneratorRoot::Owner => root,
                    GeneratorRoot::Mod => &owner.config_root,
                };
                generators.push((*project_index, root.clone(), generator.clone()));
            }
        }
    }
    for (project_index, root, generator) in generators {
        let key = key(&root, &generator);
        if !plan.generators.contains_key(&key) {
            let owner = &plan.projects[project_index];
            let prepared = inspect(
                &plan.context.root,
                owner,
                &root,
                &generator,
                release,
                plan.check_only,
            )?;
            plan.generators.insert(key, prepared);
        }
    }
    if plan
        .generators
        .values()
        .any(|generator| generator.project.is_some())
    {
        let mut requirement = semver::Version::parse(metadata::RUST_VERSION).unwrap();
        for prepared in plan.generators.values() {
            let Some(project) = prepared.project.as_ref() else {
                continue;
            };
            let needed = if let Some(rendered) = prepared.rendered.as_ref() {
                compiler::project_requirement_from_manifest(&rendered.document, &project.manifest)?
            } else {
                compiler::project_requirement(&project.manifest)?
            };
            requirement = requirement.max(needed);
        }
        let toolchain = crate::rust::discover_for(&plan.context.root, &requirement.to_string())?;
        crate::rust::verify(&plan.context.root, &toolchain)?;
        plan.compiler = Some(toolchain);
    }
    Ok(())
}

fn stage_check_project(
    builder: &Path,
    mod_id: &str,
    key: &str,
    project: &GeneratorProject,
    rendered: &RenderedManifest,
) -> Result<(PathBuf, PathBuf)> {
    let session = ymb_core::storage::session(builder, mod_id)?;
    let staged = paths::resolve(&session, &format!("check/{}", &key[..16]))?;
    fs::create_dir_all(&staged).map_err(|error| Diagnostic::io(&staged, error))?;
    let skip = ["bin", "target", ".ymb", ".git", "dist"];
    let mut expected_files = HashSet::new();
    for source in paths::entries(&project.dir, &skip)? {
        let meta = fs::metadata(&source).map_err(|error| Diagnostic::io(&source, error))?;
        if !meta.is_file() {
            continue;
        }
        let relative = source
            .strip_prefix(&project.dir)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if relative.eq_ignore_ascii_case("Cargo.toml") {
            continue;
        }
        expected_files.insert(paths::key(&relative));
        let destination = paths::resolve(&staged, &relative)?;
        let bytes = fs::read(&source).map_err(|error| Diagnostic::io(&source, error))?;
        let same = destination.is_file() && fs::read(&destination).ok().as_deref() == Some(&bytes);
        if !same {
            paths::write_atomic_volatile(&destination, &bytes)?;
        }
    }
    expected_files.insert(paths::key("Cargo.toml"));
    let manifest_text = compiler::rebase_for_directory(&rendered.document, &project.dir, &staged)?;
    let staged_manifest = staged.join("Cargo.toml");
    let same_manifest = staged_manifest.is_file()
        && fs::read(&staged_manifest).ok().as_deref() == Some(manifest_text.as_bytes());
    if !same_manifest {
        paths::write_atomic_volatile(&staged_manifest, &manifest_text)?;
    }
    for existing in paths::walk(&staged, true)? {
        let relative = existing
            .strip_prefix(&staged)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if !expected_files.contains(&paths::key(&relative)) {
            let _ = fs::remove_file(&existing);
        }
    }
    Ok((staged, staged_manifest))
}

pub(super) fn resolve_executable(
    built: &mut Materialized<'_>,
    root: &Path,
    generator: &Generator,
) -> Result<Snapshot> {
    let key = key(root, generator);
    if let Some(snapshot) = built.compiled.get(&key) {
        return Ok(snapshot.clone());
    }
    let started = Instant::now();
    let executable = release_executable(built.plan, root, generator)?;
    let snapshot = capture_executable(built, key, &executable)?;
    built.metrics.record("compilation", started);
    Ok(snapshot)
}

pub(crate) fn release_executable(
    plan: &crate::plan::Plan,
    root: &Path,
    generator: &Generator,
) -> Result<PathBuf> {
    let key = key(root, generator);
    let prepared = plan.generators.get(&key).ok_or_else(|| {
        Diagnostic::new(
            "GeneratorError",
            crate::messages::text(
                "plugin.compile.release_executable.the_generator_was_not_prepared",
            ),
            crate::messages::text("plugin.compile.release_executable.retry_this_command"),
        )
    })?;
    if let Some(executable) = &prepared.executable {
        return Ok(executable.clone());
    }
    let project = prepared.project.as_ref().unwrap();
    let owner = plan
        .projects
        .iter()
        .find(|project| paths::strip_prefix(&project.config_root, root).is_some())
        .ok_or_else(|| {
            Diagnostic::new(
                "GeneratorError",
                crate::messages::text(
                    "plugin.compile.release_executable.generator_has_no_owning_mod_configuration",
                ),
                crate::messages::text(
                    "plugin.compile.release_executable.keep_generators_inside_their_mod_configuration_folder",
                ),
            )
        })?;
    let (compile_dir, compile_manifest) = if plan.check_only
        && let Some(rendered) = prepared.rendered.as_ref()
        && !(project.manifest.is_file()
            && fs::read(&project.manifest).ok().as_deref() == Some(rendered.text.as_bytes()))
    {
        stage_check_project(
            &plan.context.root,
            &owner.config.id,
            &key,
            project,
            rendered,
        )?
    } else {
        (root.to_owned(), project.manifest.clone())
    };
    let display_manifest = project.template.as_ref().unwrap_or(&project.manifest);
    let mut command = compiler::build_command(
        &plan.context.root,
        &owner.config.id,
        &compile_manifest,
        plan.compiler.as_ref().unwrap(),
    )?;
    if let Some(binary) = &generator.binary {
        command.args(["--bin", binary]);
    }
    if plan.check_only {
        command.arg("--locked");
    }
    command.current_dir(&compile_dir);
    if plan.selection.progress() {
        let display =
            paths::strip_prefix(&plan.context.mods, display_manifest).unwrap_or(display_manifest);
        crate::ui::phase(crate::messages::format(
            "plugin.compile.release_executable.preparing_generator_arg0",
            &[(
                "ARG0",
                if plan.selection.verbose {
                    display.display().to_string()
                } else {
                    owner.config.name.clone()
                },
            )],
        ));
    }
    let output = crate::platform::capture_stderr_progress(
        &mut command,
        Duration::from_secs(600.max(plan.context.config.settings.generator_timeout_seconds)),
        plan.selection.progress(),
    )
    .map_err(|error| {
        if error.category == "IoError" {
            Diagnostic::new(
                "GeneratorError",
                crate::messages::text(
                    "plugin.compile.release_executable.the_generator_compiler_could_not_start",
                ),
                crate::messages::text(
                    "plugin.compile.release_executable.check_the_compiler_installation_and_permissions",
                ),
            )
            .at(display_manifest)
            .detail(error.to_string())
        } else {
            error.at(display_manifest)
        }
    })?;
    let mut artifacts = Vec::new();
    let mut diagnostics = String::from_utf8_lossy(&output.stderr).into_owned();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if let Ok(message) = serde_json::from_str::<Value>(line) {
            if message["reason"] == "compiler-artifact"
                && let Some(executable) = message["executable"].as_str()
            {
                artifacts.push(PathBuf::from(executable));
            }
            if message["reason"] == "compiler-message"
                && diagnostics.len() < 1024 * 1024
                && let Some(rendered) = message["message"]["rendered"].as_str()
            {
                diagnostics.push_str(rendered);
            }
        }
    }
    if !output.status.success() {
        return Err(Diagnostic::new(
            "GeneratorError",
            crate::messages::text("plugin.compile.release_executable.generator_compilation_failed"),
            crate::messages::text(if plan.check_only {
                "plugin.compile.release_executable.check_the_generator_and_its_lockfile"
            } else {
                "plugin.compile.release_executable.fix_compiler_errors_in_the_owning_generator"
            }),
        )
        .at(display_manifest)
        .detail(diagnostics));
    }
    artifacts.sort();
    artifacts.dedup();
    if artifacts.len() != 1 {
        return Err(Diagnostic::new(
            "ConfigError",
            crate::messages::text(
                "plugin.compile.release_executable.the_generator_project_did_not_produce_exactly",
            ),
            crate::messages::text(
                "plugin.compile.release_executable.set_generator_binary_to_select_one_binary",
            ),
        )
        .at(display_manifest));
    }
    let artifact = artifacts.remove(0);
    if plan.check_only {
        return Ok(artifact);
    }
    let executable = ymb_core::storage::generator(
        &owner.config_root,
        &project.manifest,
        generator.binary.as_deref(),
    )?;
    paths::copy_atomic(&artifact, &executable)?;
    compiler::stamp_executable_for(
        &plan.context.root,
        project,
        prepared.mod_meta.as_ref(),
        generator.binary.as_deref(),
        &executable,
    )?;
    if prepared.release {
        crate::release::licenses::save(
            &executable,
            plan.compiler.as_ref().unwrap(),
            &output.stdout,
        )?;
    }
    Ok(executable)
}

pub(super) fn capture_executable(
    built: &mut Materialized<'_>,
    key: String,
    path: &Path,
) -> Result<Snapshot> {
    let snapshot = built.store.capture(path, ContentKind::Binary)?;
    let executable = built
        .store
        .root
        .join("executables")
        .join(&snapshot.hash)
        .join(path.file_name().unwrap());
    if !executable.exists() {
        paths::copy_atomic_volatile(&snapshot.path, &executable)?;
        #[cfg(unix)]
        fs::set_permissions(
            &executable,
            fs::metadata(path)
                .map_err(|e| Diagnostic::io(path, e))?
                .permissions(),
        )
        .map_err(|e| Diagnostic::io(&executable, e))?;
    }
    let snapshot = Snapshot {
        path: executable,
        ..snapshot
    };
    built.compiled.insert(key, snapshot.clone());
    Ok(snapshot)
}

pub(crate) fn sync_all(context: Context, mut selection: Selection) -> Result<Value> {
    let _progress = crate::ui::Progress::start(vec![
        crate::messages::text("plugin.compile.sync.step_plan").into(),
        crate::messages::text("plugin.compile.sync.step_sync").into(),
    ]);
    let _lock = OperationLock::acquire(&context, "generators")?;
    crate::state::prepare_pending(&context, true)?;
    let mut projects = config::discover(&context)?;
    for project in &mut projects {
        project.config.enabled = true;
        for generator in
            project
                .config
                .generators
                .iter_mut()
                .chain(project.patches.iter_mut().flat_map(|patch| {
                    patch.config.enabled = true;
                    &mut patch.config.generators
                }))
        {
            generator.enabled = true;
        }
    }
    selection.scope = "dev".into();
    let plan = Plan::new(context, selection, projects)?;
    plan.require_matches()?;
    crate::ui::step(1);
    let mut seen = BTreeSet::new();
    let mut items = Vec::new();
    for index in &plan.mods {
        let owner = &plan.projects[*index];
        let mod_meta = owner.generator_metadata();
        for (owner_root, generator) in owner
            .config
            .generators
            .iter()
            .map(|generator| (&owner.config_root, generator))
            .chain(
                plan.patches
                    .iter()
                    .filter(|key| key.project == *index)
                    .flat_map(|key| {
                        let patch = plan.patch(*key);
                        patch
                            .config
                            .generators
                            .iter()
                            .map(move |generator| (&patch.root, generator))
                    }),
            )
        {
            let Some(source) = &generator.project else {
                continue;
            };
            let root = match generator.root {
                GeneratorRoot::Owner => owner_root,
                GeneratorRoot::Mod => &owner.config_root,
            };
            let project = compiler::resolve_project(root, source)?;
            let canonical_key =
                paths::key(paths::canonical_missing(&project.manifest)?.to_string_lossy());
            if !seen.insert(canonical_key) {
                continue;
            }
            let (updated, rendered) = if project.is_managed() {
                if plan.selection.dry_run {
                    let rendered = compiler::render_manifest(
                        &plan.context.root,
                        &project,
                        &mod_meta,
                        SdkTarget::Live,
                    )?;
                    let unchanged = project.manifest.is_file()
                        && fs::read(&project.manifest).ok().as_deref()
                            == Some(rendered.text.as_bytes());
                    (!unchanged, rendered)
                } else {
                    let result = compiler::sync_manifest(&plan.context.root, &project, &mod_meta)?;
                    (result.updated, result.rendered)
                }
            } else {
                let rendered = compiler::render_manifest(
                    &plan.context.root,
                    &project,
                    &mod_meta,
                    SdkTarget::Live,
                )?;
                (false, rendered)
            };
            let rust_version =
                compiler::project_requirement_from_manifest(&rendered.document, &project.manifest)?
                    .to_string();
            items.push(json!({
                "modId": owner.config.id,
                "directory": paths::display(&project.dir),
                "manifest": paths::display(&project.manifest),
                "template": project.template.as_ref().map(paths::display),
                "managed": project.is_managed(),
                "updated": updated,
                "rustVersion": rust_version,
            }));
        }
    }
    let summary = crate::messages::quantity(
        if plan.selection.dry_run {
            "plugin.compile.sync.summary.dry_run"
        } else {
            "plugin.compile.sync.summary.synced"
        },
        items.len(),
        &[],
    );
    Ok(json!({
        "summary": summary,
        "generators": items,
        "dryRun": plan.selection.dry_run,
    }))
}
