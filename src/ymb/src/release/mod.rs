use crate::{
    config::{self, Context, GeneratorRoot},
    deploy::{self, Installer, Project},
    plan::{Plan, Selection},
    plugin,
    state::OperationLock,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use ymb_core::{Diagnostic, Result, layout, metadata, paths};
use ymb_sdk::{compiler, distribution::*};

pub fn run(
    context: Context,
    mut selection: Selection,
    install_rust: bool,
    prerelease: bool,
) -> Result<Value> {
    let _progress = crate::ui::Progress::start(vec![
        crate::messages::text("release.mod.progress_steps.plan_project_releases").into(),
    ]);
    let _lock = OperationLock::acquire(&context, "release")?;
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
    let mut plan = Plan::new(context, selection, projects)?;
    plan.require_matches()?;
    if plan.mods.is_empty() {
        return Err(error(crate::messages::text(
            "release.mod.run.no_mod_projects_are_available_to_release",
        )));
    }
    let wants_installer = plan
        .mods
        .iter()
        .any(|index| plan.projects[*index].config.release.url.is_some());
    let has_portable = plan.context.root.join("release-manifest.json").is_file()
        && plan.context.root.join(layout::EXECUTABLE).is_file()
        && plan.context.root.join("THIRD_PARTY_NOTICES.md").is_file()
        && plan
            .context
            .root
            .join("licenses/rust-standard-library.html")
            .is_file();
    let rust = if wants_installer && !has_portable {
        match crate::rust::discover(&plan.context.root).and_then(|toolchain| {
            crate::rust::verify(&plan.context.root, &toolchain).map(|()| toolchain)
        }) {
            Ok(toolchain) => Some(toolchain),
            Err(error) if install_rust && !plan.selection.dry_run => return Err(error),
            Err(_) => None,
        }
    } else {
        None
    };
    let can_deploy = has_portable || rust.is_some();
    let projects = plan
        .mods
        .iter()
        .map(|index| {
            (
                plan.projects[*index].config.name.clone(),
                plan.projects[*index].config.release.url.is_some() && can_deploy,
            )
        })
        .collect::<Vec<_>>();
    let generators = plan
        .mods
        .iter()
        .any(|index| !plan.projects[*index].config.generators.is_empty())
        || plan
            .patches
            .iter()
            .any(|patch| !plan.patch(*patch).config.generators.is_empty());
    let runtime = projects.iter().any(|(_, deploy)| *deploy);
    if !plan.selection.dry_run {
        crate::ui::extend_steps(progress_steps(&projects, generators));
    }
    if !plan.selection.dry_run && generators {
        crate::ui::step(1);
        if let Err(error) = plugin::prepare_release(&mut plan) {
            crate::ui::failed_step(1);
            return Err(error);
        }
    }
    let release_projects = |portable: Option<&Path>| -> Result<Value> {
        let mut results = Vec::new();
        let mut warnings = Vec::new();
        let mut next_step = 1 + usize::from(generators) + usize::from(runtime);
        for index in &plan.mods {
            let project = &plan.projects[*index];
            let name = project.root.file_name().unwrap().to_string_lossy();
            let installer = Installer::from_config(&name, &project.config, prerelease)?;
            let deploy = project.config.release.url.is_some() && can_deploy;
            if !plan.selection.dry_run {
                let prepare_step = next_step;
                let archive_step = prepare_step + 1;
                let verify_step = archive_step + 1 + usize::from(deploy);
                let save_step = verify_step + 1;
                next_step = save_step + 1;
                crate::ui::step(prepare_step);
                let work_root = ymb_core::storage::session(&plan.context.root, &project.config.id)?
                    .join("release");
                with_dist(&project.config_root, |dist| {
                    with_work(&work_root, "package", |work| {
                        let stage = work.join("stage");
                        let staged = stage.join(name.as_ref());
                        let config_relative =
                            paths::strip_prefix(&project.root, &project.config_root).unwrap();
                        let mut compiled = BTreeMap::new();
                        let mut precompiled_in_g = Vec::new();
                        let mut excluded = vec![
                            ".git".to_owned(),
                            "dist".into(),
                            "target".into(),
                            "tests".into(),
                            ".ymb/g".into(),
                            ".ymb/dist-stage".into(),
                            ".ymb/dist.previous".into(),
                            ".ymb/dist.lock".into(),
                        ];
                        for (owner, generator) in project
                            .config
                            .generators
                            .iter()
                            .map(|generator| (&project.config_root, generator))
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
                            let root = match generator.root {
                                GeneratorRoot::Owner => owner,
                                GeneratorRoot::Mod => &project.config_root,
                            };
                            let Some(source) = &generator.project else {
                                if let Some(rel_exec) = &generator.executable {
                                    let resolved = paths::resolve(root, rel_exec)?;
                                    let rel = paths::strip_prefix(
                                        &project.config_root.join(".ymb/g"),
                                        &resolved,
                                    )
                                    .and_then(|_| {
                                        paths::strip_prefix(&project.config_root, &resolved)
                                    })
                                    .map(Path::to_path_buf);
                                    if let Some(rel) = rel {
                                        precompiled_in_g.push((resolved, rel));
                                    }
                                }
                                continue;
                            };
                            let gen_project = compiler::resolve_project(root, source)?;
                            let relative = paths::strip_prefix(
                                &project.config_root,
                                &gen_project.manifest,
                            )
                            .ok_or_else(|| {
                                error(crate::messages::text(
                                    "release.mod.run.generator_source_must_stay_inside_its_mod",
                                ))
                            })?;
                            let generator_dir = relative.parent().unwrap();
                            for sub in ["target", "tests"] {
                                excluded.push(
                                    generator_dir.join(sub).to_string_lossy().replace('\\', "/"),
                                );
                            }
                            if let std::collections::btree_map::Entry::Vacant(entry) = compiled
                                .entry((
                                    gen_project.manifest.clone(),
                                    gen_project.is_managed(),
                                    generator.binary.clone(),
                                ))
                            {
                                entry.insert(plugin::release_executable(&plan, root, generator)?);
                            }
                        }
                        copy_tree_volatile(
                            &project.config_root,
                            &staged.join(config_relative),
                            &excluded.iter().map(String::as_str).collect::<Vec<_>>(),
                        )?;
                        for relative in &project.config.release.include {
                            let source = paths::resolve(&project.root, relative)?;
                            if paths::overlaps(&source, &project.config_root)?
                                || paths::overlaps(&source, &project.root.join(".ymb"))?
                                || paths::overlaps(&source, &project.root.join("dist"))?
                            {
                                return Err(config::config_error(
                                    &project.config_path,
                                    crate::messages::text(
                                        "release.mod.run.release_include_must_name_extra_files_outside",
                                    ),
                                ));
                            }
                            let target = paths::resolve(&staged, relative)?;
                            if source.is_dir() {
                                copy_tree_volatile(
                                    &source,
                                    &target,
                                    &[".git", "dist", "target", ".ymb"],
                                )?;
                            } else {
                                paths::copy_atomic_volatile(&source, &target)?;
                            }
                        }
                        let staged_config = staged.join(config_relative);
                        let staged_meta = project.generator_metadata_at(&staged, &staged_config);
                        for ((manifest, managed, binary), executable) in &compiled {
                            let relative = paths::strip_prefix(&project.root, manifest).unwrap();
                            let target_manifest = staged.join(relative);
                            let staged_dir = target_manifest.parent().unwrap().to_owned();
                            let staged_project = compiler::GeneratorProject {
                                dir: staged_dir.clone(),
                                template: managed
                                    .then(|| staged_dir.join(layout::GENERATOR_MANIFEST)),
                                manifest: target_manifest.clone(),
                            };
                            if staged_project.is_managed() {
                                let portable = compiler::render_manifest(
                                    &plan.context.root,
                                    &staged_project,
                                    &staged_meta,
                                    compiler::SdkTarget::Portable(&staged),
                                )?;
                                paths::write_atomic_volatile(&target_manifest, &portable.text)?;
                            } else {
                                let text = fs::read_to_string(&target_manifest)
                                    .map_err(|e| Diagnostic::io(&target_manifest, e))?;
                                let mut cargo: toml::Value =
                                    toml::from_str(&text).map_err(|e| error(e.to_string()))?;
                                rewrite_sdk(
                                    &mut cargo,
                                    &format!(
                                        "{}sdk/src/sdk",
                                        "../".repeat(
                                            2 + relative.parent().unwrap().components().count()
                                        )
                                    ),
                                );
                                paths::write_atomic_volatile(
                                    &target_manifest,
                                    toml::to_string_pretty(&cargo)
                                        .map_err(|e| error(e.to_string()))?,
                                )?;
                            }
                            let target = ymb_core::storage::generator(
                                &staged_config,
                                &target_manifest,
                                binary.as_deref(),
                            )?;
                            paths::copy_atomic_volatile(executable, &target)?;
                            let exec_hash = paths::hash_file(executable)?;
                            let src_licenses = executable
                                .parent()
                                .unwrap()
                                .join("licenses")
                                .join(&exec_hash);
                            if src_licenses.is_dir() {
                                copy_tree_volatile(
                                    &src_licenses,
                                    &target.parent().unwrap().join("licenses").join(&exec_hash),
                                    &[],
                                )?;
                            }
                            compiler::stamp_executable_for(
                                &plan.context.root,
                                &staged_project,
                                Some(&staged_meta),
                                binary.as_deref(),
                                &target,
                            )?;
                        }
                        for (source_exec, rel_exec) in &precompiled_in_g {
                            let target = staged_config.join(rel_exec);
                            paths::copy_atomic_volatile(source_exec, &target)?;
                            let exec_hash = paths::hash_file(source_exec)?;
                            let src_licenses = source_exec
                                .parent()
                                .unwrap()
                                .join("licenses")
                                .join(&exec_hash);
                            if src_licenses.is_dir() {
                                copy_tree_volatile(
                                    &src_licenses,
                                    &target.parent().unwrap().join("licenses").join(&exec_hash),
                                    &[],
                                )?;
                            }
                        }
                        crate::ui::step(archive_step);
                        manifest(&staged, "package-manifest.json", &installer.version)?;
                        let archive = dist.join(format!("{name}-config.zip"));
                        zip_directory(&stage, &archive)?;
                        if deploy {
                            crate::ui::step(archive_step + 1);
                            let portable = portable.unwrap();
                            let executable = dist.join(format!("Deploy-{name}.exe"));
                            deploy::payload::write(
                                &portable.join(layout::EXECUTABLE),
                                &executable,
                                &installer,
                            )?;
                            paths::write_atomic(
                                &checksum_path(&executable),
                                format!("{}  Deploy-{name}.exe\n", paths::hash_file(&executable)?),
                            )?;
                            let notices_path = portable.join("THIRD_PARTY_NOTICES.md");
                            let notices = fs::read_to_string(&notices_path)
                                .map_err(|e| Diagnostic::io(&notices_path, e))?;
                            paths::write_atomic(
                                &dist.join("THIRD_PARTY_NOTICES.md"),
                                notices.replace(
                                    "licenses/rust-standard-library.html",
                                    "rust-standard-library.html",
                                ),
                            )?;
                            paths::copy_atomic(
                                &portable.join("licenses/rust-standard-library.html"),
                                &dist.join("rust-standard-library.html"),
                            )?;
                        }
                        crate::ui::step(verify_step);
                        if deploy {
                            verify::verify_installer(dist, portable.unwrap(), &installer)?;
                        }
                        with_work(work, "verify", |unpacked| {
                            extract(&archive, unpacked)?;
                            verify_package(&unpacked.join(name.as_ref()), "package-manifest.json")?;
                            Ok(())
                        })?;
                        Ok(())
                    })?;
                    crate::ui::step(save_step);
                    Ok(())
                })?;
            }
            let skipped_reason = (project.config.release.url.is_some() && !deploy)
                .then(|| crate::messages::text("release.mod.run.rust_is_not_available"));
            if let Some(reason) = skipped_reason {
                warnings.push(json!({"code":"W2","reason":reason,"modId":project.config.id}));
            }
            results.push(json!({"modId":project.config.id,"version":installer.version,"prerelease":installer.prerelease,"dist":project.config_root.join("dist"),"archive":project.config_root.join("dist").join(format!("{name}-config.zip")),"deploy":if deploy {Some(project.config_root.join("dist").join(format!("Deploy-{name}.exe")))}else{None},"deploySkippedReason":skipped_reason}));
        }
        let summary = crate::messages::quantity(
            if plan.selection.dry_run {
                "release.mod.run.summary.plan"
            } else {
                "release.mod.run.summary.prepare"
            },
            results.len(),
            &[],
        );
        Ok(
            json!({"summary":summary, "releases":results, "warnings":warnings, "dryRun":plan.selection.dry_run}),
        )
    };
    if !plan.selection.dry_run && runtime {
        with_work(
            &plan.context.root.join(".ymb/releases"),
            "builder",
            |work| {
                crate::ui::step(1 + usize::from(generators));
                let portable = portable_builder(&plan.context.root, work, rust.as_ref())?;
                release_projects(Some(&portable))
            },
        )
    } else {
        release_projects(None)
    }
}

fn progress_steps(projects: &[(String, bool)], generators: bool) -> Vec<String> {
    let mut steps = Vec::new();
    if generators {
        steps.push(
            crate::messages::text("release.mod.progress_steps.check_generator_registrations")
                .into(),
        );
    }
    if projects.iter().any(|(_, deploy)| *deploy) {
        steps.push(
            crate::messages::text("release.mod.progress_steps.prepare_installer_files").into(),
        );
    }
    for (name, deploy) in projects {
        steps.push(crate::messages::format(
            "release.mod.progress_steps.stage_name_files",
            &[("NAME", name.to_string())],
        ));
        steps.push(crate::messages::format(
            "release.mod.progress_steps.create_name_archive",
            &[("NAME", name.to_string())],
        ));
        if *deploy {
            steps.push(crate::messages::format(
                "release.mod.progress_steps.create_name_deploy_installer",
                &[("NAME", name.to_string())],
            ));
        }
        steps.push(crate::messages::format(
            "release.mod.progress_steps.verify_name_release",
            &[("NAME", name.to_string())],
        ));
        steps.push(crate::messages::format(
            "release.mod.progress_steps.save_name_files_in_dist",
            &[("NAME", name.to_string())],
        ));
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_progress_lists_only_work_that_will_run() {
        let projects = [("Linked".into(), true), ("Archive".into(), false)];
        let steps = progress_steps(&projects, true);
        assert_eq!(steps.len(), 11);
        assert_eq!(
            steps[1],
            crate::messages::text("release.mod.progress_steps.prepare_installer_files")
        );
        assert_eq!(
            steps[6],
            crate::messages::format(
                "release.mod.progress_steps.save_name_files_in_dist",
                &[("NAME", "Linked")]
            )
        );
        assert_eq!(
            steps[10],
            crate::messages::format(
                "release.mod.progress_steps.save_name_files_in_dist",
                &[("NAME", "Archive")]
            )
        );
        let archive_only = progress_steps(&[("Archive".into(), false)], false);
        assert_eq!(archive_only.len(), 4);
        assert!(
            !archive_only
                .iter()
                .any(|step| step.to_ascii_lowercase().contains("generator")
                    || step.to_ascii_lowercase().contains("toolchain"))
        );
        assert!(
            !archive_only
                .iter()
                .any(|step| step.to_ascii_lowercase().contains("deploy"))
        );
    }

    #[test]
    fn portable_runtime_staging_copies_verified_payload_without_authored_mods_or_caches() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("YMB");
        paths::write_atomic(&root.join("YMB.exe"), "compiled builder").unwrap();
        paths::write_atomic(&root.join("sdk/Cargo.toml"), "portable SDK").unwrap();
        manifest(&root, "release-manifest.json", metadata::VERSION).unwrap();
        paths::write_atomic(
            &root.join("mods/Authored/config/ymb.mod.yaml"),
            "authored project",
        )
        .unwrap();
        paths::write_atomic(&root.join(".ymb/config.yaml"), "private settings").unwrap();
        let stage = portable_builder(&root, &root.join(".ymb/releases/fixture"), None).unwrap();
        verify_package(&stage, "release-manifest.json").unwrap();
        assert!(!stage.join("mods").exists());
        assert!(!stage.join(".ymb").exists());
        assert_eq!(
            fs::read_to_string(root.join(".ymb/config.yaml")).unwrap(),
            "private settings"
        );
    }
}

fn portable_builder(
    root: &Path,
    work: &Path,
    toolchain: Option<&compiler::Toolchain>,
) -> Result<PathBuf> {
    if root.join("release-manifest.json").is_file() {
        let manifest = verify_manifest(root, "release-manifest.json")?;
        let stage = work.join("YMB");
        for relative in std::iter::once("release-manifest.json").chain(
            manifest["files"]
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str),
        ) {
            paths::copy_atomic_volatile(&root.join(relative), &stage.join(relative))?;
        }
        verify_manifest(&stage, "release-manifest.json")?;
        return Ok(stage);
    }
    let Some(toolchain) = toolchain.filter(|_| root.join("src/ymb/Cargo.toml").is_file()) else {
        return Err(Diagnostic::new(
            "DeploymentError",
            crate::messages::text(
                "release.mod.portable_builder.cannot_create_the_deploy_installer_ymb_s",
            ),
            crate::messages::text(
                "release.mod.portable_builder.extract_the_complete_ymb_archive_and_run",
            ),
        )
        .at(root));
    };
    let (executable, packages) = builder::build(root, toolchain)?;
    let stage = work.join("YMB");
    builder::stage(root, &stage, &executable, &packages, toolchain)?;
    Ok(stage)
}

fn rewrite_sdk(value: &mut toml::Value, path: &str) {
    if let Some(table) = value.as_table_mut() {
        for (name, value) in table {
            if (name == "ymb-sdk"
                || value.get("package").and_then(toml::Value::as_str) == Some("ymb-sdk"))
                && value.get("path").is_some()
            {
                value["path"] = toml::Value::String(path.into());
            } else {
                rewrite_sdk(value, path);
            }
        }
    }
}

pub(crate) mod licenses;
mod verify;
