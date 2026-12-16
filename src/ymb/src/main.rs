mod menu;

use std::{
    io::{self, IsTerminal},
    path::PathBuf,
    process::ExitCode,
    time::Instant,
};

use clap::{CommandFactory, Parser, Subcommand};
use serde_json::Value;
use ymb::{
    commands::{self, FindOptions},
    compiler,
    config::Context,
    deploy, diagnostics,
    fix::{self, FixOptions, FixScope},
    plan::Selection,
    release,
    ui::{self, Ui},
};
use ymb_sdk::{Diagnostic, Result, metadata, t};

#[derive(Clone, Debug, Parser)]
#[command(
    name = "YMB",
    version = metadata::VERSION,
    about = "Yokaiste's Mod Builder — build, sync, and manage WARNO mods",
    infer_subcommands = true,
    infer_long_args = true,
    after_help = "Run 'YMB.exe' with no arguments in a terminal to open the interactive menu.\nDocumentation: docs/README.md"
)]
pub struct Cli {
    /// Output machine-readable JSON (schema v6)
    #[arg(long, short = 'j', global = true)]
    pub json: bool,
    /// Override YMB workspace root folder
    #[arg(long = "root", short = 'r', global = true, value_name = "DIR")]
    pub root: Option<PathBuf>,
    /// Build scope (prod or dev)
    #[arg(long, short = 's', global = true, default_value = "prod", value_parser = ["prod", "dev"])]
    pub scope: String,
    /// Filter to specific mod ID(s) or name(s)
    #[arg(long = "mod", short = 'm', global = true, value_name = "ID_OR_NAME")]
    pub mods: Vec<String>,
    /// Filter to specific patch ID(s)
    #[arg(long = "patch", short = 'p', global = true, value_name = "ID_OR_NAME")]
    pub patches: Vec<String>,
    /// Preview actions without writing files
    #[arg(long, short = 'n', global = true)]
    pub dry_run: bool,
    /// Show detailed diagnostic output
    #[arg(long, short = 'v', global = true)]
    pub verbose: bool,
    /// Disable persistent patch & generator caches
    #[arg(long, global = true)]
    pub no_cache: bool,
    /// Fail instead of skipping optional patches on missing targets
    #[arg(long, global = true)]
    pub require_all: bool,
    /// Overwrite or restore externally edited live WARNO files
    #[arg(
        long = "force-overwrite",
        short = 'f',
        global = true,
        conflicts_with = "dry_run"
    )]
    pub force_overwrite: bool,
    /// Skip interactive confirmation prompts
    #[arg(long, short = 'y', global = true)]
    pub yes: bool,
    /// Automatically install portable Rust if missing
    #[arg(long, global = true)]
    pub install_rust: bool,

    #[command(subcommand)]
    pub command: Option<Cmd>,
}

#[derive(Clone, Debug, Subcommand)]
pub enum Cmd {
    /// Build a safe preview without touching WARNO
    Build,
    /// Build, back up originals, and apply to WARNO
    Sync,
    /// Verify rules & syntax without writing files
    Validate,
    /// Restore tracked files back to vanilla
    Restore,
    /// List selected projects and patches
    List,
    /// Show why each patch runs or is skipped
    Explain,
    /// Search WARNO NDF objects and fields
    Find {
        /// Optional quick search term (matches object name or type)
        query: Option<String>,
        /// Filter to specific GameData/ or CommonData/ file(s)
        #[arg(long = "file", value_name = "PATH")]
        files: Vec<String>,
        /// Match objects whose name contains this text
        #[arg(long)]
        name: Option<String>,
        /// Match objects whose NDF type contains this text
        #[arg(long = "type", short = 't')]
        type_name: Option<String>,
        /// Match objects containing a direct field (`Name = Value`)
        #[arg(long)]
        field: Option<String>,
        /// Maximum matches to show
        #[arg(long, short = 'l', default_value_t = 50)]
        limit: usize,
    },
    /// Check paths, backups, and recovery status
    Doctor,
    /// Create a new starter mod project
    Init {
        /// Permanent project ID (folder name & mod id)
        id_pos: Option<String>,
        /// Permanent project ID (flag form)
        #[arg(long)]
        id: Option<String>,
        /// Display name for the mod
        #[arg(long)]
        name: Option<String>,
        /// Short description for the mod
        #[arg(long, short = 'd', default_value = "")]
        description: String,
        /// Starter example name under resources/examples/
        #[arg(long, short = 'e')]
        example: Option<String>,
        /// Also scaffold a managed Rust generator project
        #[arg(long, short = 'g')]
        generator: bool,
    },
    /// Remove disposable preview and cache files
    Clean {
        /// Also remove empty backup directory and session folders
        #[arg(long, short = 'a')]
        all: bool,
    },
    /// Sync managed Rust generator Cargo.toml manifests
    Generators,
    /// Format, lint, organize configs, and clean unused code in mod projects
    Fix {
        /// Run only these steps (configs, manifests, dead-code, rust-lint, rust-format, whitespace)
        #[arg(long, value_delimiter = ',', value_name = "STEP")]
        only: Vec<String>,
        /// Skip these steps (comma-separated)
        #[arg(long, value_delimiter = ',', value_name = "STEP")]
        skip: Vec<String>,
    },
    /// Package a mod ZIP and Deploy installer
    Release {
        #[arg(long)]
        prerelease: bool,
        #[arg(long)]
        fetch_deps: bool,
    },
    /// Install or verify the portable Rust toolchain
    InstallRust {
        #[arg(long, default_value = metadata::RUST_VERSION)]
        version: String,
    },
}

const SUBCOMMANDS: &[&str] = &[
    "build",
    "sync",
    "validate",
    "restore",
    "list",
    "explain",
    "find",
    "doctor",
    "init",
    "clean",
    "generators",
    "fix",
    "release",
    "install-rust",
];

pub fn takes_value_flag(tok: &str) -> bool {
    !tok.contains('=')
        && matches!(
            tok,
            "--root"
                | "-r"
                | "--scope"
                | "-s"
                | "--mod"
                | "-m"
                | "--patch"
                | "-p"
                | "--file"
                | "--name"
                | "--type"
                | "-t"
                | "--field"
                | "--limit"
                | "-l"
                | "--id"
                | "--description"
                | "-d"
                | "--example"
                | "-e"
                | "--version"
                | "--only"
                | "--skip"
        )
}

pub fn format_clap_error(err: &clap::Error, hint: &str) -> Box<Diagnostic> {
    let raw = err.to_string();
    let mut reason = raw
        .lines()
        .next()
        .unwrap_or(t!(cli_invalid_args))
        .trim_start_matches("error: ")
        .to_owned();
    for line in raw.lines().skip(1) {
        let trimmed = line.trim();
        if trimmed.starts_with("[possible values:") || trimmed.starts_with("tip:") {
            reason.push(' ');
            reason.push_str(trimmed);
        }
    }
    let mut diag = Diagnostic::new("CommandError", reason, hint).detail(raw);
    if let Some(sub) = err.get(clap::error::ContextKind::InvalidSubcommand) {
        let token = sub.to_string();
        if !token.starts_with('-') {
            diag = diagnostics::suggest_diagnostic(diag, &token, SUBCOMMANDS);
        }
    }
    diag
}

impl Cli {
    pub fn selection(&self, interactive: bool) -> Selection {
        Selection {
            scope: self.scope.clone(),
            mod_filters: self.mods.clone(),
            patch_filters: self.patches.clone(),
            dry_run: self.dry_run,
            verbose: self.verbose,
            use_cache: !self.no_cache,
            require_all: self.require_all,
            force_overwrite: self.force_overwrite,
            yes: self.yes,
            interactive,
        }
    }

    pub fn command_name(&self) -> &'static str {
        match self.command.as_ref() {
            Some(Cmd::Build) => "build",
            Some(Cmd::Sync) => "sync",
            Some(Cmd::Validate) => "validate",
            Some(Cmd::Restore) => "restore",
            Some(Cmd::List) => "list",
            Some(Cmd::Explain) => "explain",
            Some(Cmd::Find { .. }) => "find",
            Some(Cmd::Doctor) => "doctor",
            Some(Cmd::Init { .. }) => "init",
            Some(Cmd::Clean { .. }) => "clean",
            Some(Cmd::Generators) => "generators",
            Some(Cmd::Fix { .. }) => "fix",
            Some(Cmd::Release { .. }) => "release",
            Some(Cmd::InstallRust { .. }) => "install-rust",
            None => "help",
        }
    }
}

fn main() -> ExitCode {
    let started = Instant::now();
    ui::init_terminal();

    // Auto-dispatch Deploy-<Mod>.exe when binary carries a YMB-DEPLOY-V1 trailer
    if let Ok(exe) = std::env::current_exe() {
        match deploy::read_payload(&exe) {
            Ok(Some(installer)) => {
                return match deploy::run_installer(installer) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(err) => {
                        eprint!("{}", Ui::stderr().error(&err, true));
                        ExitCode::from(ui::exit_code(&err) as u8)
                    }
                };
            }
            Err(err) => {
                eprint!("{}", Ui::stderr().error(&err, true));
                return ExitCode::from(ui::exit_code(&err) as u8);
            }
            Ok(None) => {}
        }
    }

    let args: Vec<String> = std::env::args().collect();
    let wants_json =
        has_standalone_flag(&args[1..], "--json") || has_standalone_flag(&args[1..], "-j");
    let wants_verbose =
        has_standalone_flag(&args[1..], "--verbose") || has_standalone_flag(&args[1..], "-v");

    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(err) => {
            if matches!(
                err.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) {
                let text = err.to_string();
                if wants_json {
                    let kind = if matches!(err.kind(), clap::error::ErrorKind::DisplayVersion) {
                        "version"
                    } else {
                        "help"
                    };
                    let report = ui::envelope_ok(
                        kind,
                        serde_json::json!({
                            "text": text,
                            "version": metadata::VERSION,
                        }),
                        started.elapsed().as_secs_f64() * 1000.0,
                    );
                    println!("{}", serde_json::to_string_pretty(&report).unwrap());
                } else if matches!(err.kind(), clap::error::ErrorKind::DisplayVersion) {
                    print!("{text}");
                } else {
                    print!("{}", ui::help(&text));
                }
                return ExitCode::SUCCESS;
            }
            let diag = format_clap_error(&err, t!(cli_help_hint));
            if wants_json {
                let report =
                    ui::envelope_err("parse", &diag, started.elapsed().as_secs_f64() * 1000.0);
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            } else {
                eprint!("{}", Ui::stderr().error(&diag, wants_verbose));
            }
            return ExitCode::from(2);
        }
    };

    ui::configure(cli.json, cli.verbose);

    let interactive = !cli.json && io::stdin().is_terminal() && io::stderr().is_terminal();
    let mut cli = cli;
    if cli.command.is_none() && cli.install_rust {
        cli.command = Some(Cmd::InstallRust {
            version: metadata::RUST_VERSION.to_owned(),
        });
    }
    if cli.command.is_none() {
        if interactive {
            return match menu::run(&cli) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprint!("{}", Ui::stderr().error(&err, cli.verbose));
                    ExitCode::from(ui::exit_code(&err) as u8)
                }
            };
        }
        let help_txt = Cli::command().render_help().to_string();
        if cli.json {
            let report = ui::envelope_ok(
                "help",
                serde_json::json!({"text": help_txt}),
                started.elapsed().as_secs_f64() * 1000.0,
            );
            println!("{}", serde_json::to_string_pretty(&report).unwrap());
        } else {
            print!("{}", ui::help(&help_txt));
        }
        return ExitCode::SUCCESS;
    }

    let cmd_name = cli.command_name();
    let result = dispatch(&cli, interactive);
    let exit = match &result {
        Ok(_) => ExitCode::SUCCESS,
        Err(err) => ExitCode::from(ui::exit_code(err) as u8),
    };
    let _ = execute_and_print(&cli, cmd_name, result, started, false);
    exit
}

pub fn execute_and_print(
    cli: &Cli,
    cmd_name: &str,
    result: Result<Value>,
    started: Instant,
    in_menu: bool,
) -> String {
    let elapsed = started.elapsed();
    let duration_ms = elapsed.as_secs_f64() * 1000.0;
    match result {
        Ok(data) => {
            let summary = data["summary"].as_str().unwrap_or("Completed").to_owned();
            if cli.json {
                let report = ui::envelope_ok(cmd_name, data, duration_ms);
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            } else {
                print!(
                    "{}",
                    Ui::stdout().report_with(&data, cli.verbose, Some(elapsed), in_menu)
                );
            }
            summary
        }
        Err(err) => {
            let reason = err.reason.clone();
            if cli.json {
                let report = ui::envelope_err(cmd_name, &err, duration_ms);
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            } else {
                eprint!("{}", Ui::stderr().error_with(&err, cli.verbose, in_menu));
            }
            reason
        }
    }
}

pub fn dispatch(cli: &Cli, interactive: bool) -> Result<Value> {
    let ctx = Context::resolve(cli.root.as_deref())?;
    let mut sel = cli.selection(interactive);
    let cmd = cli.command.as_ref().unwrap();
    if matches!(cmd, Cmd::Release { .. } | Cmd::Generators) {
        sel.scope = "dev".into();
    }

    // Confirm before destructive write commands unless --dry-run or --yes
    let (needs_yes, cleanup_all) = match cmd {
        Cmd::Sync | Cmd::Restore => (!sel.dry_run, false),
        Cmd::Clean { all } => (!sel.dry_run, *all),
        _ => (false, false),
    };
    if needs_yes && !sel.yes {
        if !interactive {
            return Err(Diagnostic::new(
                "CommandError",
                t!(cli_yes_required),
                t!(cli_yes_hint),
            ));
        }
        let items = commands::confirmation_items(&ctx, cli.command_name(), &sel, cleanup_all);
        if !ui::confirm(&items)? {
            return Err(Diagnostic::new(
                "CommandError",
                t!(cli_cmd_cancelled, command = cli.command_name()),
                t!(cli_cmd_cancelled_hint),
            )
            .code("I2"));
        }
    }

    let fix_opts = match cmd {
        Cmd::Fix { only, skip } => {
            let opts = FixOptions::from_filters(only, skip, FixScope::Mods)?;
            if only.is_empty() && skip.is_empty() && !sel.yes && !cli.json && interactive {
                match fix::prompt_options(FixScope::Mods, opts)? {
                    Some(chosen) => Some(chosen),
                    None => {
                        return Err(Diagnostic::new(
                            "CommandError",
                            t!(cli_cmd_cancelled, command = "fix"),
                            t!(cli_cmd_cancelled_hint),
                        )
                        .code("I2"));
                    }
                }
            } else {
                Some(opts)
            }
        }
        _ => None,
    };

    let run_once = || -> Result<Value> {
        match cmd {
            Cmd::Build => commands::build(ctx.clone(), sel.clone(), "build", false),
            Cmd::Sync => commands::build(ctx.clone(), sel.clone(), "sync", false),
            Cmd::Validate => commands::build(ctx.clone(), sel.clone(), "validate", false),
            Cmd::Restore => commands::restore(ctx.clone(), sel.clone()),
            Cmd::List => commands::list(ctx.clone(), sel.clone()),
            Cmd::Explain => commands::explain(ctx.clone(), sel.clone()),
            Cmd::Find {
                query,
                files,
                name,
                type_name,
                field,
                limit,
            } => commands::find(
                ctx.clone(),
                sel.clone(),
                FindOptions {
                    query: query.clone(),
                    files: files.clone(),
                    name: name.clone(),
                    type_name: type_name.clone(),
                    field: field.clone(),
                    limit: *limit,
                },
            ),
            Cmd::Doctor => commands::doctor(ctx.clone(), sel.clone()),
            Cmd::Init {
                id_pos,
                id,
                name,
                description,
                example,
                generator,
            } => {
                if id.is_some() && id_pos.is_some() {
                    return Err(Diagnostic::new(
                        "CommandError",
                        t!(cli_init_both_ids),
                        t!(cli_init_id_example),
                    ));
                }
                let id_val = match id.as_deref().or(id_pos.as_deref()) {
                    Some(v) => v.to_owned(),
                    None if interactive => ui::prompt(t!(cli_init_prompt_id))?,
                    None => {
                        return Err(Diagnostic::new(
                            "CommandError",
                            t!(cli_init_needs_id),
                            t!(cli_init_id_example),
                        ));
                    }
                };
                let chosen_example = commands::choose_example(
                    &ctx,
                    example.as_deref(),
                    interactive && id.is_none() && id_pos.is_none(),
                )?;
                let name_val = match name.as_deref() {
                    Some(v) => v.to_owned(),
                    None if interactive && id.is_none() && id_pos.is_none() => {
                        ui::prompt(t!(cli_init_prompt_name))?
                    }
                    None => id_val.clone(),
                };
                let desc_val =
                    if description.is_empty() && interactive && id.is_none() && id_pos.is_none() {
                        ui::prompt(t!(cli_init_prompt_desc))?
                    } else {
                        description.clone()
                    };
                commands::init(
                    ctx.clone(),
                    &id_val,
                    &name_val,
                    &desc_val,
                    chosen_example.as_deref(),
                    *generator,
                    sel.dry_run,
                )
            }
            Cmd::Clean { all } => commands::clean(ctx.clone(), sel.clone(), *all),
            Cmd::Generators => commands::generators(ctx.clone(), sel.clone()),
            Cmd::Fix { .. } => fix::run_mods(
                ctx.clone(),
                sel.clone(),
                fix_opts.unwrap(),
                cli.install_rust,
            ),
            Cmd::Release {
                prerelease,
                fetch_deps,
            } => release::release_mods(ctx.clone(), sel.clone(), *prerelease, *fetch_deps, false),
            Cmd::InstallRust { version } => {
                if sel.dry_run {
                    return Ok(serde_json::json!({
                        "summary": t!(cli_install_rust_dry, version = version),
                        "dryRun": true,
                        "version": version
                    }));
                }
                compiler::install(&ctx, version)
            }
        }
    };

    // Handle RustRequired AFTER any active Progress bar has cleanly dropped!
    // Loop in case multiple selected mods require escalating MSRVs; never let --yes silently install Rust.
    let mut installed_versions = std::collections::HashSet::new();
    loop {
        match run_once() {
            Err(err) if err.category == "RustRequired" && !sel.dry_run => {
                let req = err
                    .context
                    .get("requiredVersion")
                    .and_then(|v| v.as_str())
                    .unwrap_or(metadata::RUST_VERSION)
                    .to_owned();
                if !installed_versions.insert(req.clone()) {
                    return Err(err);
                }
                let should_install = if cli.install_rust {
                    true
                } else if interactive && !cli.json {
                    ui::confirm(&[
                        t!(cli_rust_prompt_needed, version = req),
                        t!(cli_rust_prompt_install, version = req),
                    ])?
                } else {
                    false
                };
                if !should_install {
                    return Err(err);
                }
                compiler::install(&ctx, &req)?;
            }
            other => return other,
        }
    }
}

fn has_standalone_flag(args: &[String], flag: &str) -> bool {
    let mut i = 0;
    while i < args.len() {
        let tok = args[i].as_str();
        if tok == "--" {
            return false;
        }
        if tok == flag {
            return true;
        }
        if takes_value_flag(tok) {
            i += 2;
        } else {
            i += 1;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clap_errors_preserve_possible_values_and_never_suggest_valid_subcommand() {
        let bad_val = Cli::try_parse_from(["YMB", "find", "--limit", "abc"])
            .err()
            .unwrap();
        let diag = format_clap_error(&bad_val, t!(cli_help_hint));
        assert!(!diag.suggestion.contains("Did you mean 'find'"));
        assert!(diag.suggestion.contains("--help"));

        let bad_scope = Cli::try_parse_from(["YMB", "build", "--scope", "staging"])
            .err()
            .unwrap();
        let diag = format_clap_error(&bad_scope, t!(cli_help_hint));
        assert!(diag.reason.contains("prod") && diag.reason.contains("dev"));

        let bad_sub = Cli::try_parse_from(["YMB", "buidl"]).err().unwrap();
        let diag = format_clap_error(&bad_sub, t!(cli_help_hint));
        assert!(diag.suggestion.contains("'build'"));
    }
}
