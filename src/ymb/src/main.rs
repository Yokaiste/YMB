mod commands;
mod deploy;
use ymb::{arguments, config, diagnostics, messages, platform, ui, version};
mod engine;
mod init;
mod plan;
mod plugin;
mod release;
mod rust;
mod state;
mod store;
use clap::{ArgMatches, CommandFactory, FromArgMatches, Parser, Subcommand, parser::ValueSource};
use serde_json::{Value, json};
use std::{io::IsTerminal, path::PathBuf, time::Instant};
use ymb_core::{Diagnostic, Result, metadata};
const BUILD_ID: &str = include!(concat!(env!("OUT_DIR"), "/build-id.rs"));
const PROJECT_FILTER_OPTIONS: [&str; 3] = ["mods", "patches", "scope"];

#[cfg(test)]
#[allow(dead_code)]
#[path = "../../core/build.rs"]
mod build_metadata;

#[derive(Clone, Parser)]
#[command(name="ymb",version=metadata::VERSION,about=crate::messages::text("main.shared.build_and_manage_your_warno_mod"),infer_subcommands=true,infer_long_args=true,next_line_help=false,after_help=crate::messages::text("main.shared.open_the_menu_ymb_exe_start_a"))]
struct Cli {
    #[arg(help = crate::messages::text("main.shared.option_json"))]
    #[arg(long, global = true)]
    json: bool,
    #[arg(help = crate::messages::text("main.shared.option_ymb_path"))]
    #[arg(long, global = true, value_name = "PATH")]
    ymb_path: Option<PathBuf>,
    #[arg(help = crate::messages::text("main.shared.option_scope"))]
    #[arg(long,default_value="prod",value_parser=["prod","dev"],hide_possible_values=true)]
    scope: String,
    #[arg(help = crate::messages::text("main.shared.option_mods"))]
    #[arg(long = "mod", value_name = "ID_OR_NAME")]
    mods: Vec<String>,
    #[arg(help = crate::messages::text("main.shared.option_patches"))]
    #[arg(long = "patch", value_name = "ID_OR_NAME")]
    patches: Vec<String>,
    #[arg(help = crate::messages::text("main.shared.option_verbose"))]
    #[arg(long, global = true)]
    verbose: bool,
    #[arg(help = crate::messages::text("main.shared.option_dry_run"))]
    #[arg(long)]
    dry_run: bool,
    #[arg(help = crate::messages::text("main.shared.option_no_cache"))]
    #[arg(long)]
    no_cache: bool,
    #[arg(help = crate::messages::text("main.shared.option_require_all"))]
    #[arg(long)]
    require_all: bool,
    #[arg(help = crate::messages::text("main.shared.option_reset_changed"))]
    #[arg(long, conflicts_with = "dry_run")]
    reset_changed: bool,
    #[arg(help = crate::messages::text("main.shared.option_yes"))]
    #[arg(long)]
    yes: bool,
    #[arg(help = crate::messages::text("main.shared.option_install_rust"))]
    #[arg(long)]
    install_rust: bool,
    #[command(subcommand)]
    command: Option<Action>,
}
#[derive(Clone, Subcommand)]
enum Action {
    #[command(about = crate::messages::text("main.shared.action_installrust"))]
    InstallRust,
    #[command(about = crate::messages::text("main.shared.action_init"))]
    Init {
        #[arg(help = crate::messages::text("main.shared.init_example"))]
        #[arg(long)]
        example: Option<String>,
        #[arg(help = crate::messages::text("main.shared.init_id"))]
        #[arg(long)]
        id: Option<String>,
        #[arg(help = crate::messages::text("main.shared.init_name"))]
        #[arg(long)]
        name: Option<String>,
        #[arg(help = crate::messages::text("main.shared.init_description"))]
        #[arg(long, default_value = "")]
        description: String,
    },
    #[command(about = crate::messages::text("main.shared.action_doctor"))]
    Doctor,
    #[command(about = crate::messages::text("main.shared.action_list"))]
    List,
    #[command(about = crate::messages::text("main.shared.action_explain"))]
    Explain,
    #[command(about = crate::messages::text("main.shared.action_find"))]
    Find {
        #[arg(help = crate::messages::text("main.shared.find_files"))]
        #[arg(long = "file")]
        files: Vec<String>,
        #[arg(help = crate::messages::text("main.shared.find_name"))]
        #[arg(long)]
        name: Option<String>,
        #[arg(help = crate::messages::text("main.shared.find_type_name"))]
        #[arg(long = "type")]
        type_name: Option<String>,
        #[arg(help = crate::messages::text("main.shared.find_field"))]
        #[arg(long)]
        field: Option<String>,
        #[arg(help = crate::messages::text("main.shared.find_limit"))]
        #[arg(long,default_value="50",value_parser=positive)]
        limit: usize,
    },
    #[command(about = crate::messages::text("main.shared.action_validate"))]
    Validate,
    #[command(about = crate::messages::text("main.shared.action_build"))]
    Build,
    #[command(about = crate::messages::text("main.shared.action_release"))]
    Release {
        #[arg(help = crate::messages::text("main.shared.release_prerelease"))]
        #[arg(long)]
        prerelease: bool,
    },
    #[command(about = crate::messages::text("main.shared.action_generators"))]
    Generators,
    #[command(about = crate::messages::text("main.shared.action_sync"))]
    Sync,
    #[command(about = crate::messages::text("main.shared.action_recover"))]
    Recover,
    #[command(about = crate::messages::text("main.shared.action_cleanup"))]
    Cleanup {
        #[arg(help = crate::messages::text("main.shared.cleanup_all"))]
        #[arg(long)]
        all: bool,
    },
}
fn positive(value: &str) -> std::result::Result<usize, String> {
    value
        .parse::<usize>()
        .ok()
        .filter(|v| *v > 0)
        .ok_or_else(|| crate::messages::text("main.positive.expected_a_positive_integer").into())
}
impl Action {
    fn name(&self) -> &'static str {
        match self {
            Self::InstallRust => "install-rust",
            Self::Init { .. } => "init",
            Self::Doctor => "doctor",
            Self::List => "list",
            Self::Explain => "explain",
            Self::Find { .. } => "find",
            Self::Validate => "validate",
            Self::Build => "build",
            Self::Release { .. } => "release",
            Self::Generators => "generators",
            Self::Sync => "sync",
            Self::Recover => "recover",
            Self::Cleanup { .. } => "cleanup",
        }
    }
}

fn supports_option(command: &str, option: &str) -> bool {
    let builds = matches!(command, "build" | "validate" | "sync");
    let selects = builds || matches!(command, "cleanup" | "list" | "explain" | "find");
    match option {
        "mods" => selects || matches!(command, "recover" | "release" | "generators"),
        "patches" => selects || command == "recover",
        "scope" => selects,
        "dry_run" => builds || matches!(command, "recover" | "cleanup" | "release" | "generators"),
        "no_cache" | "require_all" => builds,
        "reset_changed" => matches!(command, "recover" | "sync"),
        "yes" => matches!(command, "recover" | "sync" | "cleanup"),
        "install_rust" => builds || matches!(command, "install-rust" | "release"),
        _ => true,
    }
}

fn cli_command() -> clap::Command {
    let parser = Cli::command();
    let options: Vec<_> = parser
        .get_arguments()
        .filter(|arg| !arg.is_global_set())
        .cloned()
        .collect();
    parser.mut_subcommands(|command| {
        let accepted: Vec<_> = options
            .iter()
            .filter(|arg| supports_option(command.get_name(), arg.get_id().as_str()))
            .cloned()
            .collect();
        command.args(accepted)
    })
}

fn option_supplied(matches: &ArgMatches, id: &str) -> bool {
    matches.try_contains_id(id).unwrap_or(false)
        && matches.value_source(id) == Some(ValueSource::CommandLine)
}

fn first_action_option(matches: &ArgMatches) -> Option<String> {
    Cli::command().get_arguments().find_map(|arg| {
        let id = arg.get_id().as_str();
        (!arg.is_global_set() && option_supplied(matches, id))
            .then(|| arg.get_long().unwrap().to_owned())
    })
}

fn read_cli(matches: &ArgMatches) -> std::result::Result<Cli, clap::Error> {
    let mut cli = Cli::from_arg_matches(matches)?;
    if let Some((_, local)) = matches.subcommand() {
        for (id, values) in [("mods", &mut cli.mods), ("patches", &mut cli.patches)] {
            if let Ok(Some(after_command)) = local.try_get_many::<String>(id) {
                values.extend(after_command.cloned());
            }
        }
        if option_supplied(local, "scope") {
            cli.scope = local.get_one::<String>("scope").unwrap().clone();
        }
        for (id, enabled) in [
            ("dry_run", &mut cli.dry_run),
            ("no_cache", &mut cli.no_cache),
            ("require_all", &mut cli.require_all),
            ("reset_changed", &mut cli.reset_changed),
            ("yes", &mut cli.yes),
            ("install_rust", &mut cli.install_rust),
        ] {
            *enabled |= option_supplied(local, id);
        }
    }
    if cli.command.is_none() && cli.install_rust {
        cli.command = Some(Action::InstallRust);
    }
    if let Some(action) = &cli.command {
        let mut parser = Cli::command();
        let unsupported = parser.get_arguments().find_map(|arg| {
            let id = arg.get_id().as_str();
            (option_supplied(matches, id) && !supports_option(action.name(), id))
                .then(|| arg.get_long().unwrap().to_owned())
        });
        if let Some(option) = unsupported {
            return Err(parser.error(
                clap::error::ErrorKind::ArgumentConflict,
                crate::messages::format(
                    "main.read_cli.option_does_not_apply_to_command",
                    &[("OPTION", option), ("COMMAND", action.name().into())],
                ),
            ));
        }
        if matches!(action, Action::Find { files, .. } if !files.is_empty())
            && PROJECT_FILTER_OPTIONS.into_iter().any(|id| {
                option_supplied(matches, id)
                    || matches
                        .subcommand()
                        .is_some_and(|(_, local)| option_supplied(local, id))
            })
        {
            return Err(parser.error(
                clap::error::ErrorKind::ArgumentConflict,
                crate::messages::text("main.read_cli.find_file_conflicts_with_selection"),
            ));
        }
        if let Action::Find {
            field: Some(field), ..
        } = action
            && commands::parse_field_filter(field).is_none()
        {
            return Err(parser.error(
                clap::error::ErrorKind::ValueValidation,
                crate::messages::text(
                    "commands.inspect.find.field_needs_a_nonempty_name_value_pair",
                ),
            ));
        }
    }
    // Options can appear on either side of the command.
    if cli.dry_run && cli.reset_changed {
        return Err(Cli::command().error(
            clap::error::ErrorKind::ArgumentConflict,
            crate::messages::text("main.check_cli.reset_changed_cannot_be_used_with_dry"),
        ));
    }
    Ok(cli)
}

fn main() {
    let started = Instant::now();
    let args: Vec<_> = std::env::args_os().collect();
    let mut parser = cli_command();
    let wants_json = arguments::flag_requested(parser.clone(), &args, "json");
    match std::env::current_exe()
        .map_err(|error| error.to_string())
        .and_then(|path| deploy::payload::read(&path).map_err(|error| error.to_string()))
    {
        Ok(Some(installer)) => {
            deploy::main(installer);
            return;
        }
        Ok(None) => {}
        Err(error) => {
            if wants_json {
                let diagnostic = Diagnostic::new(
                    "DeploymentError",
                    error,
                    crate::messages::text(
                        "release.mod.portable_builder.extract_the_complete_ymb_archive_and_run",
                    ),
                );
                let mut value = envelope("startup");
                value["status"] = json!("error");
                value["exitCode"] = json!(1);
                value["durationMs"] = json!(started.elapsed().as_secs_f64() * 1000.0);
                value["errors"] = json!([diagnostic]);
                diagnostics::attach(&mut value);
                println!("{}", serde_json::to_string(&value).unwrap());
            } else {
                eprintln!("{error}");
            }
            std::process::exit(1);
        }
    }
    ui::configure(wants_json, false);
    let (matches, cli) = match parser
        .clone()
        .try_get_matches_from(&args)
        .and_then(|matches| read_cli(&matches).map(|cli| (matches, cli)))
    {
        Ok(parsed) => parsed,
        Err(error) => {
            let help = matches!(
                error.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            );
            let version = matches!(error.kind(), clap::error::ErrorKind::DisplayVersion);
            let code = if help { 0 } else { 2 };
            let diagnostic = arguments::diagnostic(&error, parser.clone(), &args);
            if wants_json {
                let text = error.to_string();
                let mut value = envelope(if version {
                    "version"
                } else if help {
                    "help"
                } else {
                    "parse"
                });
                value["status"] = json!(if help { "ok" } else { "error" });
                value["exitCode"] = json!(code);
                value["durationMs"] = json!(started.elapsed().as_secs_f64() * 1000.0);
                value["text"] = json!(text);
                if version {
                    value["data"] = json!({
                        "version": metadata::VERSION,
                        "text": value["text"],
                        "notices": [{"code":"I9","reason":crate::messages::text("main.main.version_requested")}]
                    });
                } else if help {
                    value["data"] = json!({
                        "text": value["text"],
                        "notices": [{"code":"I8","reason":crate::messages::text("main.main.command_help_requested")}]
                    });
                } else {
                    value["errors"] = json!([diagnostic]);
                }
                diagnostics::attach(&mut value);
                println!("{}", serde_json::to_string(&value).unwrap());
            } else {
                if help {
                    if version {
                        print!("{error}");
                    } else {
                        print!("{}", ui::help(&error.to_string()));
                    }
                } else {
                    eprint!(
                        "{}",
                        ui::Ui::stderr().error(
                            &diagnostic,
                            arguments::flag_requested(parser, &args, "verbose")
                        )
                    );
                }
            }
            std::process::exit(code);
        }
    };
    ui::configure(cli.json, cli.verbose);
    if cli.command.is_none()
        && !cli.json
        && std::io::stdin().is_terminal()
        && std::io::stderr().is_terminal()
    {
        if let Some(option) = first_action_option(&matches)
            .filter(|opt| !matches!(opt.as_str(), "mod" | "scope" | "dry-run"))
        {
            let diagnostic = Diagnostic::new(
                "CommandError",
                crate::messages::format(
                    "main.read_cli.option_requires_command",
                    &[("OPTION", option.clone())],
                ),
                crate::messages::text("main.read_cli.pass_a_command"),
            )
            .with("input", format!("--{option}"));
            eprint!("{}", ui::Ui::stderr().error(&diagnostic, cli.verbose));
            std::process::exit(2);
        }
        if let Err(error) = menu(&cli) {
            eprint!("{}", ui::Ui::stderr().error(&error, cli.verbose));
            std::process::exit(1);
        }
        return;
    }
    let Some(action) = cli.command.as_ref() else {
        if let Some(option) = first_action_option(&matches) {
            let diagnostic = Diagnostic::new(
                "CommandError",
                crate::messages::format(
                    "main.read_cli.option_requires_command",
                    &[("OPTION", option.clone())],
                ),
                crate::messages::text("main.read_cli.pass_a_command"),
            )
            .with("input", format!("--{option}"));
            if cli.json {
                let mut value = envelope("parse");
                value["status"] = json!("error");
                value["exitCode"] = json!(2);
                value["durationMs"] = json!(started.elapsed().as_secs_f64() * 1000.0);
                value["errors"] = json!([diagnostic]);
                diagnostics::attach(&mut value);
                println!("{}", serde_json::to_string(&value).unwrap());
            } else {
                eprint!("{}", ui::Ui::stderr().error(&diagnostic, cli.verbose));
            }
            std::process::exit(2);
        }
        let help = parser.render_help().to_string();
        if cli.json {
            let mut value = envelope("help");
            value["status"] = json!("ok");
            value["exitCode"] = json!(0);
            value["durationMs"] = json!(started.elapsed().as_secs_f64() * 1000.0);
            value["text"] = json!(help);
            value["data"] = json!({
                "text": value["text"],
                "notices": [{"code":"I8","reason":crate::messages::text("main.main.command_help_requested")}]
            });
            diagnostics::attach(&mut value);
            println!("{value}");
        } else {
            print!("{}", ui::help(&help));
        }
        return;
    };
    let command = action.name();
    let interactive =
        !cli.json && std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    if !cli.json {
        eprint!("{}", ui::Ui::stderr().banner(command));
    }
    let report = execute(&cli, action, interactive, started);
    print_report(&report, &cli);
    let code = report["exitCode"].as_i64().unwrap_or(0) as i32;
    if code != 0 {
        std::process::exit(code);
    }
}

fn selection(cli: &Cli, interactive: bool) -> plan::Selection {
    plan::Selection {
        scope: cli.scope.clone(),
        mod_filters: cli.mods.clone(),
        patch_filters: cli.patches.clone(),
        dry_run: cli.dry_run,
        verbose: cli.verbose,
        use_cache: !cli.no_cache,
        require_all: cli.require_all,
        reset_changed: cli.reset_changed,
        yes: cli.yes,
        interactive,
    }
}

fn execute(cli: &Cli, action: &Action, interactive: bool, started: Instant) -> Value {
    let mut selection = selection(cli, interactive);
    if matches!(action, Action::Release { .. } | Action::Generators) {
        selection.scope = "dev".into();
    }
    let result = run(cli, action, selection.clone(), interactive);
    let mut report = envelope(action.name());
    report["durationMs"] = json!(started.elapsed().as_secs_f64() * 1000.0);
    report["selection"] = serde_json::to_value(selection).unwrap();
    match result {
        Ok(value) => {
            report["status"] = json!("ok");
            report["exitCode"] = json!(0);
            report["data"] = value;
        }
        Err(error) => {
            report["status"] = json!("error");
            report["exitCode"] = json!(1);
            report["errors"] = if error.related.is_empty() {
                json!([error])
            } else {
                json!(error.related)
            };
        }
    }
    diagnostics::attach(&mut report);
    report
}

fn print_report(report: &Value, cli: &Cli) {
    if cli.json {
        println!("{report}");
        return;
    }
    let ui = ui::Ui::stderr();
    if report["status"] == "ok" {
        print!("{}", ui::Ui::stdout().report(&report["data"], cli.verbose));
    } else {
        let errors = report["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| serde_json::from_value::<Diagnostic>(error.clone()).unwrap())
            .collect::<Vec<_>>();
        if errors.len() == 1 {
            eprint!("{}", ui.error(&errors[0], cli.verbose));
        } else {
            eprint!("{}", ui.errors(&errors, cli.verbose));
        }
    }
    let elapsed =
        std::time::Duration::from_secs_f64(report["durationMs"].as_f64().unwrap_or(0.0) / 1000.0);
    eprint!(
        "{}",
        ui.label(
            crate::messages::text("common.shared.elapsed"),
            &ui::elapsed(elapsed)
        )
    );
}
fn envelope(command: &str) -> Value {
    json!({"schemaVersion":metadata::JSON_VERSION,"ymbVersion":metadata::VERSION,"command":command,"formats":{"config":metadata::CONFIG_VERSION,"plugin":metadata::PLUGIN_VERSION,"cache":metadata::CACHE_VERSION,"state":metadata::STATE_VERSION,"journal":metadata::JOURNAL_VERSION},"sourceCompilerRequirement":metadata::RUST_VERSION})
}
fn run(
    cli: &Cli,
    action: &Action,
    mut selection: plan::Selection,
    interactive: bool,
) -> Result<Value> {
    let mut attempted_version: Option<semver::Version> = None;
    loop {
        let result = run_once(cli, action, selection.clone(), interactive);
        let Err(error) = result else {
            return result;
        };
        if error.code.as_deref() != Some("E38") {
            return Err(error);
        }
        // A paused interactive sync has already passed its confirmation.
        if interactive && matches!(action, Action::Sync) {
            selection.yes = true;
        }
        let minimum = error
            .context
            .get("requiredVersion")
            .and_then(Value::as_str)
            .unwrap_or(metadata::RUST_VERSION);
        let requested = semver::Version::parse(minimum)
            .unwrap_or_else(|_| semver::Version::parse(metadata::RUST_VERSION).unwrap());
        let context = config::Context::resolve_recovery(cli.ymb_path.as_deref())?;
        if selection.dry_run {
            return Err(error);
        }
        if cli.install_rust
            && attempted_version
                .as_ref()
                .is_none_or(|previous| requested > *previous)
        {
            rust::install(&context, minimum)?;
            attempted_version = Some(requested);
        } else if interactive && !cli.install_rust {
            rust::setup(&context, minimum)?;
        } else {
            return Err(error);
        }
    }
}

fn run_once(
    cli: &Cli,
    action: &Action,
    selection: plan::Selection,
    interactive: bool,
) -> Result<Value> {
    let context = if matches!(action, Action::Release { .. } | Action::Generators) {
        config::Context::resolve_release(cli.ymb_path.as_deref())?
    } else if matches!(
        action,
        Action::Recover | Action::Doctor | Action::InstallRust
    ) {
        config::Context::resolve_recovery(cli.ymb_path.as_deref())?
    } else {
        config::Context::resolve(cli.ymb_path.as_deref())?
    };
    let needs_yes = matches!(
        action,
        Action::Sync | Action::Recover | Action::Cleanup { .. }
    ) && !selection.dry_run;
    if needs_yes && !selection.yes && !interactive {
        return Err(Diagnostic::new(
            "CommandError",
            crate::messages::text("main.run_once.this_command_needs_yes_in_a_noninteractive"),
            crate::messages::text("main.run_once.review_a_dry_run_first_then_repeat"),
        ));
    }
    if needs_yes
        && !selection.yes
        && !ui::confirm(&confirmation_items(&context, action, &selection))?
    {
        return Err(Diagnostic::new(
            "CommandError",
            crate::messages::format(
                "main.run_once.arg0_cancelled_no_work_started",
                &[("ARG0", action.name().to_string())],
            ),
            crate::messages::text("main.run_once.run_the_command_again_when_ready"),
        )
        .code("I2"));
    }
    let _input = platform::InputBlock::new(
        interactive && !matches!(action, Action::Init { .. } | Action::InstallRust),
    );
    match action {
        Action::InstallRust => {
            if interactive && !cli.install_rust {
                let (toolchain, installed) =
                    rust::check_or_setup(&context, metadata::RUST_VERSION)?;
                Ok(
                    json!({"summary":crate::messages::text("common.shared.rust_is_ready"),"toolchain":toolchain,"installed":installed}),
                )
            } else {
                rust::install(&context, metadata::RUST_VERSION)
            }
        }
        Action::Init {
            example,
            id,
            name,
            description,
        } => {
            let example = init::choose(&context, example.as_deref(), interactive)?;
            let id = match id {
                Some(id) => id.clone(),
                None if interactive => {
                    ui::prompt(crate::messages::text("main.run_once.permanent_project_id"))?
                }
                _ => {
                    return Err(Diagnostic::new(
                        "CommandError",
                        crate::messages::text("main.run_once.init_needs_id"),
                        crate::messages::text("main.run_once.supply_id_and_name"),
                    ));
                }
            };
            let name = match name {
                Some(name) => name.clone(),
                None if interactive => {
                    ui::prompt(crate::messages::text("main.run_once.project_name"))?
                }
                _ => {
                    return Err(Diagnostic::new(
                        "CommandError",
                        crate::messages::text("main.run_once.init_needs_name"),
                        crate::messages::text("main.run_once.supply_id_and_name"),
                    ));
                }
            };
            let _input = platform::InputBlock::new(interactive);
            let _progress = ui::Progress::start(vec![
                crate::messages::text("main.run_once.check_project_destination").into(),
                crate::messages::text("main.run_once.write_the_starter_project").into(),
            ]);
            let _lock = state::OperationLock::acquire(&context, "init")?;
            let recovered = state::recover_pending(&context)?;
            let mut result = init::create(&context, &id, &name, description, &example)?;
            result["recoveredInterruptedOperation"] = json!(recovered);
            Ok(result)
        }
        Action::Validate | Action::Build | Action::Sync => {
            commands::build(context, selection, action.name())
        }
        Action::Release { prerelease } => {
            release::run(context, selection, cli.install_rust, *prerelease)
        }
        Action::Generators => plugin::sync_all(context, selection),
        Action::Recover => commands::recover(context, selection),
        Action::Doctor | Action::List | Action::Explain => {
            commands::inspect(context, selection, action.name())
        }
        Action::Cleanup { all } => commands::cleanup(context, selection, *all),
        Action::Find {
            files,
            name,
            type_name,
            field,
            limit,
        } => commands::find(
            context,
            selection,
            commands::FindOptions {
                files: files.clone(),
                name: name.clone(),
                type_name: type_name.clone(),
                field: field.clone(),
                limit: *limit,
            },
        ),
    }
}
fn confirmation_items(
    context: &config::Context,
    action: &Action,
    selection: &plan::Selection,
) -> Vec<String> {
    let mut items = match action {
        Action::Sync => vec![
            crate::messages::format(
                "main.confirmation_items.build_this_selection_and_replace_the_preview",
                &[("ARG0", ymb_core::paths::display(&context.output))],
            ),
            crate::messages::format(
                "main.confirmation_items.apply_its_files_and_removals_to_arg0",
                &[("ARG0", ymb_core::paths::display(&context.game))],
            ),
        ],
        Action::Recover => vec![
            crate::messages::format(
                "main.confirmation_items.restore_selected_whole_files_in_arg0_from",
                &[("ARG0", ymb_core::paths::display(&context.game))],
            ),
            crate::messages::text(
                "main.confirmation_items.restore_all_contributions_to_each_selected_file",
            )
            .into(),
        ],
        Action::Cleanup { all } => {
            let mut paths_list = Vec::new();
            if *all || selection.mod_filters.is_empty() {
                paths_list.push(crate::messages::format(
                    "main.confirmation_items.delete_build_work_at_arg0",
                    &[("ARG0", ymb_core::paths::display(&context.work))],
                ));
                paths_list.push(crate::messages::format(
                    "main.confirmation_items.delete_result_caches_at_arg0",
                    &[("ARG0", ymb_core::paths::display(&context.cache))],
                ));
            }
            paths_list.push(
                crate::messages::text(
                    "main.confirmation_items.delete_unprotected_temporary_paths_configured_by_the",
                )
                .into(),
            );
            if *all {
                paths_list.push(crate::messages::format(
                    "main.confirmation_items.also_delete_unused_recovery_data_at_arg0",
                    &[("ARG0", ymb_core::paths::display(&context.state))],
                ));
            }
            paths_list
        }
        _ => Vec::new(),
    };
    items.push(crate::messages::format(
        "main.confirmation_items.projects_and_patches",
        &[
            (
                "ARG0",
                (if selection.mod_filters.is_empty() {
                    "all".into()
                } else {
                    selection.mod_filters.join(", ")
                }),
            ),
            (
                "ARG1",
                (if selection.patch_filters.is_empty() {
                    "all".into()
                } else {
                    selection.patch_filters.join(", ")
                }),
            ),
        ],
    ));
    if supports_option(action.name(), "scope") {
        items.push(crate::messages::format(
            "main.confirmation_items.scope",
            &[("SCOPE", selection.scope.clone())],
        ));
    }
    if selection.reset_changed {
        items.push(
            crate::messages::text(
                "main.confirmation_items.discard_external_edits_to_tracked_files_when",
            )
            .into(),
        );
    }
    if context.journal.exists() {
        items.push(
            crate::messages::text(
                "main.confirmation_items.finish_rolling_back_the_interrupted_operation_first",
            )
            .into(),
        );
    }
    items
}
#[cfg(test)]
mod tests {
    use super::*;

    fn parse<const N: usize>(args: [&str; N]) -> std::result::Result<Cli, clap::Error> {
        cli_command()
            .try_get_matches_from(args)
            .and_then(|matches| read_cli(&matches))
    }

    #[test]
    fn application_commands_do_not_offer_publication_or_upload_options() {
        for action in ["publish", "upload", "push"] {
            assert!(parse(["ymb", action]).is_err());
            assert!(parse(["ymb", "release", &format!("--{action}")]).is_err());
        }
    }
    #[test]
    fn unsafe_dry_run_combinations_do_not_start_work() {
        assert!(parse(["ymb", "recover", "--dry-run", "--reset-changed"]).is_err());
        assert!(parse(["ymb", "init", "--dry-run"]).is_err());
        assert!(parse(["ymb", "--dry-run", "init"]).is_err());
        assert!(parse(["ymb", "--dry-run", "--install-rust"]).is_err());
    }
    #[test]
    fn cli_accepts_repeated_filters_and_json_everywhere() {
        for (key, name) in "123456789A".chars().zip([
            "build", "sync", "validate", "recover", "list", "explain", "find", "doctor", "init",
            "cleanup",
        ]) {
            assert_eq!(menu_action(name).unwrap().name(), name);
            assert_eq!(menu_action(&key.to_string()).unwrap().name(), name);
        }
        assert!(menu_action("unknown").is_none());
        let cli = parse([
            "ymb", "--mod", "a", "--patch", "p", "--scope", "dev", "sync", "--mod", "b", "--patch",
            "q", "--yes", "--json",
        ])
        .unwrap();
        assert_eq!(cli.mods, ["a", "b"]);
        assert_eq!(cli.patches, ["p", "q"]);
        assert_eq!(cli.scope, "dev");
        assert!(cli.json);
        assert!(parse(["ymb", "find", "--limit", "0"]).is_err());
        assert!(matches!(
            parse(["ymb", "b"]).unwrap().command,
            Some(Action::Build)
        ));
        assert!(matches!(
            parse(["ymb", "release"]).unwrap().command,
            Some(Action::Release { prerelease: false })
        ));
        assert!(matches!(
            parse(["ymb", "release", "--prerelease"]).unwrap().command,
            Some(Action::Release { prerelease: true })
        ));
    }

    #[test]
    fn partial_options_and_parse_suggestions_use_the_active_command() {
        let cli = parse(["ymb", "bu", "--mo", "a", "--pa", "x", "--sc", "dev", "--j"]).unwrap();
        assert_eq!(cli.mods, ["a"]);
        assert_eq!(cli.patches, ["x"]);
        assert_eq!(cli.scope, "dev");
        assert!(cli.json);
        assert!(parse(["ymb", "build", "--re"]).unwrap().require_all);
        for (tokens, wanted) in [
            (vec!["ymb", "buid"], vec!["build"]),
            (vec!["ymb", "find", "--naem", "a"], vec!["--name"]),
            (
                vec!["ymb", "sync", "--re"],
                vec!["--require-all", "--reset-changed"],
            ),
        ] {
            let args: Vec<std::ffi::OsString> = tokens.iter().map(Into::into).collect();
            let error = cli_command().try_get_matches_from(&args).err().unwrap();
            let diagnostic = arguments::diagnostic(&error, cli_command(), &args);
            let suggestions = diagnostic.context["suggestions"].as_array().unwrap();
            for candidate in wanted {
                assert!(suggestions.contains(&json!(candidate)), "{diagnostic:?}");
            }
        }
        let args: Vec<std::ffi::OsString> = ["ymb", "--mod", "find", "build", "--naem", "a"]
            .iter()
            .map(Into::into)
            .collect();
        let error = cli_command().try_get_matches_from(&args).err().unwrap();
        let diagnostic = arguments::diagnostic(&error, cli_command(), &args);
        assert!(
            !diagnostic.context["suggestions"]
                .as_array()
                .unwrap()
                .contains(&json!("--name"))
        );
        assert!(parse(["ymb", "find", "--field", "bad"]).is_err());
        assert!(parse(["ymb", "find", "--field", "MaxDamages = 10"]).is_ok());
        let matches = cli_command()
            .try_get_matches_from(["ymb", "--mod", "foo", "--json"])
            .unwrap();
        assert_eq!(first_action_option(&matches).as_deref(), Some("mod"));
        let matches = cli_command()
            .try_get_matches_from(["ymb", "--json"])
            .unwrap();
        assert!(first_action_option(&matches).is_none());
        let help_json: Vec<std::ffi::OsString> =
            ["ymb", "help", "--json"].iter().map(Into::into).collect();
        assert!(arguments::flag_requested(cli_command(), &help_json, "json"));
    }
}

#[cfg(test)]
mod integration;

mod menu;
use menu::*;
