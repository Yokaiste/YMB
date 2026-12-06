use crate::config::{self, Dependency, ModConfig};
use crate::{
    platform,
    ui::{self, Progress, prompt},
};
use clap::{CommandFactory, Parser};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{IsTerminal, Read, Write},
    path::{Path, PathBuf},
    process::Command,
};
use ymb::operation_lock::OperationLock;
use ymb_core::{Diagnostic, Result, layout, paths};
use ymb_sdk::distribution::*;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Project {
    pub name: String,
    pub id: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prerelease_url: Option<String>,
    pub dependencies: Vec<Dependency>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Installer {
    pub project: Project,
    pub version: String,
    #[serde(default)]
    pub prerelease: bool,
}

#[derive(Parser)]
#[command(name = "deploy", infer_long_args = true, disable_help_flag = true, about = crate::messages::text("deploy.mod.options.about"))]
struct Options {
    #[arg(long, value_name = "FOLDER", help = crate::messages::text("deploy.mod.options.game"))]
    game: Option<PathBuf>,
    #[arg(long, value_name = "ZIP", help = crate::messages::text("deploy.mod.options.builder"))]
    builder: Option<PathBuf>,
    #[arg(long, value_name = "ZIP", help = crate::messages::text("deploy.mod.options.project"))]
    project: Vec<PathBuf>,
    #[arg(long, value_name = "NAME_OR_URL", help = crate::messages::text("deploy.mod.options.with"))]
    with: Vec<String>,
    #[arg(long, help = crate::messages::text("deploy.mod.options.yes"))]
    yes: bool,
    #[arg(long, help = crate::messages::text("deploy.mod.options.prerelease"))]
    prerelease: bool,
    #[arg(long, help = crate::messages::text("deploy.mod.options.try_latest_ymb"))]
    try_latest_ymb: bool,
    #[arg(long, help = crate::messages::text("deploy.mod.options.preserve_user_data"))]
    preserve_user_data: bool,
    #[arg(long, short = 'V', help = crate::messages::text("deploy.mod.options.version"))]
    version: bool,
    #[arg(long, short = 'h', help = crate::messages::text("deploy.mod.options.help"))]
    help: bool,
}

impl Installer {
    pub fn from_config(name: &str, config: &ModConfig, prerelease: bool) -> Result<Self> {
        paths::identifier(name)?;
        paths::identifier(&config.id)?;
        config::validate_release(config, Path::new("config/ymb.mod.yaml"))?;
        Ok(Self {
            project: Project {
                name: name.into(),
                id: config.id.clone(),
                url: config.release.url.clone().unwrap_or_default(),
                prerelease_url: config.release.prerelease_url.clone(),
                dependencies: config.dependencies.clone(),
            },
            prerelease: prerelease
                || is_prerelease_channel(&config.release.version, config.release.url.as_deref()),
            version: config.release.version.clone(),
        })
    }
}

fn installer_from_yaml(name: &str, path: &Path) -> Result<Installer> {
    paths::identifier(name)?;
    let bytes = paths::read_limited(path, 16 << 20)?;
    let source = std::str::from_utf8(&bytes).map_err(|e| error(e.to_string()).at(path))?;
    let document = config::yaml(source, path)?;
    let root = document
        .value
        .as_object()
        .ok_or_else(|| config::config_error(path, "Mod configuration must be a YAML mapping."))?;
    let id = root
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| config::config_error(path, "Mod configuration is missing 'id'."))?;
    paths::identifier(id).map_err(|e| e.at(path))?;
    let release = root.get("release").and_then(Value::as_object);
    let version = match release.and_then(|r| r.get("version")) {
        Some(value) => value
            .as_str()
            .ok_or_else(|| config::config_error(path, "release.version must be a string."))?
            .to_owned(),
        None => ymb_core::metadata::VERSION.into(),
    };
    semver::Version::parse(&version).map_err(|e| config::config_error(path, e.to_string()))?;
    let url = match release.and_then(|r| r.get("url")) {
        Some(Value::Null) | None => None,
        Some(value) => {
            let text = value
                .as_str()
                .ok_or_else(|| config::config_error(path, "release.url must be a string."))?;
            config::download_name(text).map_err(|e| e.at(path))?;
            Some(text.to_owned())
        }
    };
    let prerelease_url = match release.and_then(|r| r.get("prereleaseUrl")) {
        Some(Value::Null) | None => None,
        Some(value) => {
            let text = value.as_str().ok_or_else(|| {
                config::config_error(path, "release.prereleaseUrl must be a string.")
            })?;
            if url.is_none() {
                return Err(config::config_error(
                    path,
                    crate::messages::text(
                        "config.release.validate_release.prerelease_url_requires_url",
                    ),
                ));
            }
            config::download_name(text).map_err(|e| e.at(path))?;
            Some(text.to_owned())
        }
    };
    let dependencies: Vec<Dependency> = match root.get("dependencies") {
        Some(Value::Null) | None => Vec::new(),
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|e| config::config_error(path, e.to_string()))?,
    };
    config::validate_dependencies(&dependencies, path)?;
    Ok(Installer {
        project: Project {
            name: name.into(),
            id: id.into(),
            url: url.clone().unwrap_or_default(),
            prerelease_url,
            dependencies,
        },
        prerelease: is_prerelease_channel(&version, url.as_deref()),
        version,
    })
}

fn unpack_project(archive: &Path, unpacked: &Path) -> Result<(Installer, PathBuf)> {
    extract(archive, unpacked)?;
    let mut roots = fs::read_dir(unpacked).map_err(|e| Diagnostic::io(unpacked, e))?;
    let root = roots
        .next()
        .transpose()
        .map_err(|e| Diagnostic::io(unpacked, e))?
        .ok_or_else(|| {
            error(crate::messages::text(
                "deploy.mod.read_archive.the_mod_archive_is_empty",
            ))
        })?
        .path();
    if roots.next().is_some() || !root.is_dir() {
        return Err(error(crate::messages::text(
            "deploy.mod.read_archive.a_mod_archive_must_contain_one_project",
        )));
    }
    verify_package(&root, "package-manifest.json")?;
    let installer = installer_from_yaml(
        &root.file_name().unwrap().to_string_lossy(),
        &root.join("config/ymb.mod.yaml"),
    )?;
    Ok((installer, root))
}

fn is_interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

fn confirm(items: &[String], yes: bool) -> Result<bool> {
    if yes {
        return Ok(true);
    }
    if !is_interactive() {
        return Err(error(crate::messages::text(
            "deploy.mod.confirm.confirmation_requires_a_terminal_use_yes_to",
        )));
    }
    crate::ui::confirm(items)
}

fn builder_executable(builder: &Path) -> PathBuf {
    let path = builder.join(layout::EXECUTABLE);
    if path.is_file() {
        path
    } else {
        builder.join("dist/YMB.exe")
    }
}

fn project_command<'a>(
    builder: &Path,
    action: &str,
    options: &[&str],
    projects: impl IntoIterator<Item = &'a Project>,
) -> Command {
    let mut command = Command::new(builder_executable(builder));
    command
        .arg(action)
        .arg("--ymb-path")
        .arg(builder)
        .args(options);
    for project in projects {
        command.arg("--mod").arg(&project.id);
    }
    command
}
fn builder_lock_root(builder: &Path) -> PathBuf {
    builder.join(".ymb/lock")
}

pub fn placement(root: &Path, projects: &[Project]) -> Result<()> {
    for ancestor in root.ancestors() {
        paths::assert_no_links(ancestor, ancestor)?;
    }
    if root
        .parent()
        .and_then(Path::file_name)
        .is_none_or(|name| !name.eq_ignore_ascii_case("Mods"))
        || !root.join("GameData").is_dir()
        || !root.join("CommonData").is_dir()
        || !root.join("GenerateMod.bat").is_file()
    {
        return Err(error(crate::messages::text(
            "deploy.mod.placement.save_the_installer_in_a_warno_mod",
        )));
    }
    let mods = root.join("YMB/mods");
    let mut roots = vec![root.to_path_buf(), root.join("YMB")];
    roots.extend(projects.iter().map(|project| mods.join(&project.name)));
    if mods.is_dir() {
        for entry in fs::read_dir(&mods).map_err(|cause| Diagnostic::io(&mods, cause))? {
            roots.push(entry.map_err(|cause| Diagnostic::io(&mods, cause))?.path());
        }
    }
    for path in roots {
        if path.join(".git").exists() {
            return Err(error(crate::messages::format(
                "deploy.mod.placement.arg0_is_a_git_checkout_update_it",
                &[("ARG0", paths::display(&path))],
            )));
        }
    }
    if root.join("YMB/Cargo.toml").is_file() && root.join("YMB/src/ymb/src/main.rs").is_file() {
        return Err(error(crate::messages::text(
            "deploy.mod.placement.ymb_contains_builder_source_keep_this_checkout",
        )));
    }
    if root.join("YMB/.ymb/transaction").exists() {
        return Err(error(crate::messages::text(
            "deploy.mod.placement.a_previous_operation_is_pending_finish_recovery",
        )));
    }
    Ok(())
}

pub fn main(installer: Installer) {
    crate::ui::configure(false, false);
    let args: Vec<_> = std::env::args_os().collect();
    let informational = crate::arguments::flag_requested(Options::command(), &args, "help")
        || crate::arguments::flag_requested(Options::command(), &args, "version");
    let started = std::time::Instant::now();
    if !informational {
        eprint!(
            "{}",
            crate::ui::Ui::stderr().title(&crate::messages::format(
                "deploy.mod.main.deploy_arg0_arg1",
                &[
                    ("ARG0", installer.project.name.to_string()),
                    ("ARG1", installer.version.to_string())
                ]
            ))
        );
    }
    let result = run(installer);
    if let Err(error) = &result {
        eprint!("{}", crate::ui::Ui::stderr().error(error, true));
    }
    if !informational {
        eprint!(
            "{}",
            crate::ui::Ui::stderr().label(
                crate::messages::text("common.shared.elapsed"),
                &crate::ui::elapsed(started.elapsed())
            )
        );
    }
    if is_interactive()
        && !informational
        && !crate::arguments::flag_requested(Options::command(), &args, "yes")
    {
        let _ = crate::ui::wait(crate::messages::text(
            "deploy.mod.main.press_enter_to_close",
        ));
    }
    if let Err(error) = result {
        std::process::exit(if error.category == "CommandError" {
            2
        } else {
            1
        });
    }
}

fn dependency_matches_option(dependency: &Dependency, option: &str) -> Result<bool> {
    let name = config::download_name(&dependency.url)?;
    if option.eq_ignore_ascii_case(name) || option == dependency.url {
        return Ok(true);
    }
    if let Some(prerelease_url) = dependency.prerelease_url.as_deref() {
        let prerelease_name = config::download_name(prerelease_url)?;
        if option.eq_ignore_ascii_case(prerelease_name) || option == prerelease_url {
            return Ok(true);
        }
    }
    Ok(false)
}

fn dependency_choice(dependency: &Dependency, yes: bool, selected: &[String]) -> Result<bool> {
    let name = config::download_name(&dependency.url)?;
    if dependency.required {
        return Ok(true);
    }
    for value in selected {
        if dependency_matches_option(dependency, value)? {
            return Ok(true);
        }
    }
    if yes {
        return Ok(false);
    }
    if !is_interactive() {
        return Err(error(crate::messages::text(
            "deploy.mod.dependency_choice.optional_dependency_choices_need_a_terminal_use",
        )));
    }
    let reason = dependency
        .reason
        .as_ref()
        .map(|text| format!(" {text}"))
        .unwrap_or_default();
    Ok(crate::ui::accepted(&prompt(&crate::messages::format(
        "deploy.mod.dependency_choice.also_install_arg0_reason_y_n",
        &[("ARG0", name.to_string()), ("REASON", reason)],
    ))?))
}

fn run(installer: Installer) -> Result<()> {
    let primary = installer.project.clone();
    let args: Vec<_> = std::env::args_os().collect();
    let options = Options::try_parse_from(&args)
        .map_err(|error| crate::arguments::diagnostic(&error, Options::command(), &args))?;
    if options.version {
        println!("{} {}", primary.name, installer.version);
        return Ok(());
    }
    if options.help {
        print!(
            "{}",
            ui::help(
                &Options::command()
                    .name(format!("Deploy-{}.exe", primary.name))
                    .after_help(crate::messages::text("deploy.mod.options.instructions"))
                    .render_help()
                    .to_string()
            )
        );
        for dependency in &primary.dependencies {
            println!(
                "{}: {}{}",
                config::download_name(&dependency.url)?,
                if dependency.required {
                    crate::messages::text("deploy.mod.run.required")
                } else {
                    crate::messages::text("deploy.mod.run.optional")
                },
                dependency
                    .reason
                    .as_ref()
                    .map(|text| format!("; {text}"))
                    .unwrap_or_default()
            );
        }
        return Ok(());
    }
    config::download_name(&primary.url)?;
    if let Some(prerelease_url) = &primary.prerelease_url {
        config::download_name(prerelease_url)?;
    }
    let Options {
        game,
        builder,
        project: projects,
        with: selected_options,
        yes,
        prerelease: prerelease_flag,
        preserve_user_data,
        try_latest_ymb: try_latest,
        ..
    } = options;
    if builder.is_some() != !projects.is_empty() {
        return Err(error(crate::messages::text(
            "deploy.mod.run.offline_installation_needs_builder_and_project_zips",
        )));
    }
    let root = paths::absolute(
        &game.unwrap_or(
            std::env::current_exe()
                .map_err(|error| Diagnostic::io(Path::new("installer"), error))?
                .parent()
                .unwrap()
                .to_path_buf(),
        ),
    )?;
    placement(&root, std::slice::from_ref(&primary))?;
    let mut choices = HashMap::new();
    let mut planned = Vec::new();
    for dependency in &primary.dependencies {
        let include = dependency_choice(dependency, yes, &selected_options)?;
        choices.insert(dependency.url.clone(), include);
        if include {
            planned.push(config::download_name(&dependency.url)?.to_owned());
        }
    }
    planned.push(primary.name.clone());
    let mut confirmations = vec![crate::messages::format(
        "deploy.mod.run.install_and_sync_arg0_in_arg1",
        &[
            ("ARG0", planned.join(", ")),
            ("ARG1", paths::display(&root)),
        ],
    )];
    let work = root.join(".ymb-install");
    let confirmed_update = root.join("YMB").exists() || work.join("before").exists();
    if confirmed_update {
        confirmations.push(
            crate::messages::text(
                "deploy.mod.run.restore_all_tracked_live_files_including_external",
            )
            .into(),
        );
        confirmations.push(if preserve_user_data {
            crate::messages::text(
                "deploy.mod.run.replace_ymb_preserve_compatible_settings_and_declared",
            )
            .into()
        } else {
            crate::messages::text("deploy.mod.run.replace_the_entire_ymb_folder_including_settings")
                .into()
        });
    }
    if !confirm(&confirmations, yes)? {
        print!(
            "{}",
            crate::ui::Ui::stdout().block(
                "  [I2] ",
                crate::messages::text("deploy.mod.run.deployment_cancelled_no_work_started"),
                crate::ui::Tone::Muted
            )
        );
        return Ok(());
    }
    ui::phase(crate::messages::text("deploy.mod.run.check_interrupted_installation").into());
    let lock = lock_installation(&root, &work)?;
    let mut keep_work_for_recovery = false;
    let body = (|| -> Result<Option<Vec<u8>>> {
        recover(&root, &work)?;
        let updating = root.join("YMB").exists();
        if updating && !confirmed_update {
            return Err(error(crate::messages::text(
                "deploy.mod.run.installation_appeared",
            )));
        }
        let project_work = work.join("projects");
        remove(&work, &project_work)?;
        let interactive = is_interactive();
        let mut offline = Vec::new();
        if !projects.is_empty() {
            let _input = platform::InputBlock::new(interactive);
            let _progress = Progress::start(vec![
                crate::messages::text("deploy.mod.run.check_local_archives").into(),
            ]);
            for (index, archive) in projects.iter().enumerate() {
                let archive = local_archive(archive)?;
                offline.push(unpack_project(
                    &archive,
                    &project_work.join(format!("offline-{index}")),
                )?);
            }
        }
        let mut recognized = HashSet::new();
        let mut choose = |dependency: &Dependency| -> Result<bool> {
            for option in &selected_options {
                if dependency_matches_option(dependency, option)? {
                    recognized.insert(option.clone());
                }
            }
            if let Some(include) = choices.get(&dependency.url) {
                return Ok(*include);
            }
            let include = dependency_choice(dependency, yes, &selected_options)?;
            choices.insert(dependency.url.clone(), include);
            Ok(include)
        };
        let prefer_prerelease_downloads = prerelease_flag || installer.prerelease;
        let mut fetch = |target: &dependencies::Target| -> Result<(Installer, PathBuf)> {
            let name = config::download_name(&target.url)?;
            if builder.is_some() {
                let exact: Vec<_> = offline
                    .iter()
                    .filter(|(metadata, _)| {
                        metadata.project.url == target.url
                            || (prefer_prerelease_downloads
                                && target.prerelease_url.as_deref().is_some_and(|pre| {
                                    metadata.project.url == pre
                                        || metadata.project.prerelease_url.as_deref() == Some(pre)
                                }))
                    })
                    .collect();
                let found: Vec<_> = if exact.is_empty() {
                    let pre_name = target
                        .prerelease_url
                        .as_deref()
                        .and_then(|pre| config::download_name(pre).ok());
                    offline
                        .iter()
                        .filter(|(metadata, _)| {
                            metadata.project.name.eq_ignore_ascii_case(name)
                                || pre_name.is_some_and(|alt| {
                                    metadata.project.name.eq_ignore_ascii_case(alt)
                                })
                        })
                        .collect()
                } else {
                    exact
                };
                if found.len() != 1 {
                    return Err(error(crate::messages::format(
                        "deploy.mod.run.provide_one_project_zip_for_arg0",
                        &[("ARG0", name.to_string())],
                    )));
                }
                return Ok(found[0].clone());
            }
            let download_one = |url: &str| -> Result<(Installer, PathBuf)> {
                let item_name = config::download_name(url)?;
                let key = ymb_core::hash(url);
                let archive = work.join(format!("project-{key}.zip"));
                let unpacked = project_work.join(&key);
                remove(&work, &unpacked)?;
                let _input = platform::InputBlock::new(interactive);
                let _progress = Progress::start(vec![crate::messages::format(
                    "deploy.mod.run.download_project",
                    &[("NAME", item_name)],
                )]);
                download(url, &archive)?;
                unpack_project(&archive, &unpacked)
            };
            dependencies::fetch_target(
                target,
                prefer_prerelease_downloads,
                download_one,
                |_, _, _| {
                    eprint!(
                        "{}",
                        crate::ui::Ui::stderr().block(
                            "  [W2] ",
                            &crate::messages::format(
                                "deploy.mod.run.prerelease_fallback",
                                &[("NAME", name)],
                            ),
                            crate::ui::Tone::Warn,
                        )
                    );
                },
            )
        };
        let packages = dependencies::resolve(
            dependencies::Target {
                url: primary.url.clone(),
                prerelease_url: primary.prerelease_url.clone(),
            },
            &mut fetch,
            &mut choose,
        )?;
        if selected_options
            .iter()
            .any(|option| !recognized.contains(option))
        {
            return Err(error(crate::messages::text(
                "deploy.mod.run.unknown_optional_dependency_in_with_use_help",
            )));
        }
        if builder.is_some() && packages.len() != offline.len() {
            return Err(error(crate::messages::text(
                "deploy.mod.run.provide_project_zips_only_for_selected_projects",
            )));
        }
        if packages
            .last()
            .is_none_or(|(project, _)| project.id != primary.id || project.name != primary.name)
        {
            return Err(error(crate::messages::text(
                "deploy.mod.run.the_download_link_returned_a_different_primary",
            )));
        }
        let selected: Vec<_> = packages
            .iter()
            .map(|(project, _)| project.clone())
            .collect();
        placement(&root, &selected)?;
        let (builder, unsupported) = if let Some(builder) = builder {
            let _progress = Progress::start(vec![
                crate::messages::text("deploy.mod.run.check_local_builder").into(),
            ]);
            (local_archive(&builder)?, try_latest)
        } else {
            let archive = work.join("builder.zip");
            let reqs = requirements(&packages)?;
            let prefer_prerelease =
                prerelease_flag || installer.prerelease || wants_prerelease(&packages, &reqs)?;
            let Some(unsupported) =
                builder_asset(&reqs, prefer_prerelease, &work, &archive, try_latest)?
            else {
                return Ok(None);
            };
            (archive, unsupported)
        };
        let _input = platform::InputBlock::new(interactive);
        let mut steps = vec![
            crate::messages::text("deploy.mod.run.prepare_installation").into(),
            crate::messages::text("deploy.mod.run.check_project_build").into(),
        ];
        if updating {
            steps.push(crate::messages::text("deploy.mod.run.restore_saved_files").into());
        }
        steps.extend([
            crate::messages::text("deploy.mod.run.save_installation").into(),
            crate::messages::text("deploy.mod.run.apply_projects").into(),
        ]);
        let save_step = 2 + usize::from(updating);
        let progress = Progress::start(steps);
        let next = stage(&root, &work, &builder, &packages, unsupported)?;
        let previous = root.join("YMB");
        let validation_lock = updating.then(|| lock_builder(&previous)).transpose()?;
        stage::carry_engine(&previous, &next)?;
        if preserve_user_data && updating {
            stage::carry_user_data(&previous, &next, &selected)?;
            if unsupported {
                stage::allow_builder_version(&next, &packages)?;
            }
            execute(&mut project_command(&next, "list", &[], &selected)).map_err(|mut error| {
                error.reason = crate::messages::text(
                    "deploy.mod.run.preserved_configuration_was_rejected_before_recovery_the",
                )
                .into();
                error
            })?;
        }
        ui::step(1);
        stage::validate_build(
            &root,
            &next,
            updating.then_some(previous.as_path()),
            &selected,
        )
        .map_err(|mut error| {
            ui::failed_step(1);
            error.reason = crate::messages::text(if updating {
                "deploy.mod.run.update_build_failed"
            } else {
                "deploy.mod.run.fresh_build_failed"
            })
            .into();
            error
        })?;
        drop(validation_lock);
        let mut old_lock = if updating {
            ui::step(2);
            Some(stage::restore_live(&root)?)
        } else {
            None
        };
        ui::step(save_step);
        keep_work_for_recovery = true;
        install(&root, &work, &next, &mut old_lock)?;
        keep_work_for_recovery = false;
        ui::step(save_step + 1);
        let applied = execute(&mut project_command(
            &root.join("YMB"),
            "sync",
            &["--yes"],
            &selected,
        ))
        .map_err(|mut error| {
            ui::failed_step(save_step + 1);
            error.reason = crate::messages::text(
                "deploy.mod.run.the_projects_are_installed_but_applying_stopped",
            )
            .into();
            error
        })?;
        drop(progress);
        Ok(Some(applied))
    })();
    match body {
        Ok(Some(applied)) => {
            finish_installation(&work, lock)?;
            let ui = crate::ui::Ui::stdout();
            print!("{}", String::from_utf8_lossy(&applied));
            for (label, text) in [
                (
                    crate::messages::text("deploy.mod.run.edit"),
                    crate::messages::text("deploy.mod.run.change_ymb_ymb_config_yaml_or_your"),
                ),
                (
                    crate::messages::text("deploy.mod.run.docs"),
                    "YMB/docs/README.md",
                ),
                (
                    crate::messages::text("deploy.mod.run.help"),
                    "https://discord.gg/33Sqn6dTjf",
                ),
            ] {
                print!("{}", ui.label(label, text));
            }
            let guide = format!("YMB/mods/{}/GUIDE.md", primary.name);
            if root.join(&guide).is_file() {
                print!(
                    "{}",
                    ui.label(crate::messages::text("deploy.mod.run.guide"), &guide)
                );
            }
            Ok(())
        }
        Ok(None) => {
            finish_installation(&work, lock)?;
            print!(
                "{}",
                crate::ui::Ui::stdout().block(
                    "  [I2] ",
                    crate::messages::text(
                        "deploy.mod.run.deployment_cancelled_the_installation_is_unchanged"
                    ),
                    crate::ui::Tone::Muted
                )
            );
            Ok(())
        }
        Err(error) => {
            if !keep_work_for_recovery {
                let _ = remove(&root, &root.join(".ymb-install-next"));
                let _ = finish_installation(&work, lock);
            } else {
                drop(lock);
            }
            Err(error)
        }
    }
}

mod dependencies;
pub(crate) mod download;
mod lock;
pub mod payload;
mod stage;
mod transaction;
use download::*;
use lock::*;
use stage::stage;
use transaction::install;
pub use transaction::recover;
#[cfg(test)]
mod tests;
