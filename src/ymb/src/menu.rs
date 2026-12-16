use std::time::Instant;

use ymb::{
    commands,
    config::{self, Context},
    diagnostics, layout, plan, state,
    ui::{self, CheckItem, MenuItem, MenuOutcome, MenuSection, MultiOutcome, Tone, Ui},
};
use ymb_sdk::{Diagnostic, Result, metadata, paths, t};

use crate::{Cli, Cmd, dispatch, execute_and_print, format_clap_error, takes_value_flag};

fn command_rows() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        ("B", "build", t!(cli_cmd_build)),
        ("S", "sync", t!(cli_cmd_sync)),
        ("V", "validate", t!(cli_cmd_validate)),
        ("R", "restore", t!(cli_cmd_restore)),
        ("L", "list", t!(cli_cmd_list)),
        ("E", "explain", t!(cli_cmd_explain)),
        ("F", "find", t!(cli_cmd_find)),
        ("D", "doctor", t!(cli_cmd_doctor)),
        ("I", "init", t!(cli_cmd_init)),
        ("C", "clean", t!(cli_cmd_clean)),
        ("X", "fix", t!(cli_cmd_fix)),
        ("G", "generators", t!(cli_cmd_generators)),
        ("P", "release", t!(cli_cmd_release)),
        ("T", "install-rust", t!(cli_cmd_install_rust)),
        ("1", "mods", t!(cli_pref_mods)),
        ("2", "scope", t!(cli_pref_scope)),
        ("3", "details", t!(cli_pref_verbose)),
        ("4", "dry-run", t!(cli_pref_dry_run)),
        ("O", "settings", t!(cli_more_settings)),
        ("H", "help", t!(cli_more_help)),
        ("Q", "exit", t!(cli_more_exit)),
    ]
}

fn entry(name: &str) -> (&'static str, &'static str, &'static str) {
    command_rows()
        .into_iter()
        .find(|(_, cmd, _)| *cmd == name)
        .expect("unknown menu command")
}

fn resolve_context<'a>(
    cli: &Cli,
    cached: Option<&'a Context>,
    owned: &'a mut Option<Context>,
) -> Result<&'a Context> {
    if let Some(c) = cached {
        return Ok(c);
    }
    *owned = Some(Context::resolve(cli.root.as_deref())?);
    Ok(owned.as_ref().unwrap())
}

struct Snapshot {
    context: Context,
    plan: Result<plan::Plan>,
    manifest: Result<state::Manifest>,
}

fn load_snapshot(cli: &Cli, defaults: &Cli) -> Result<Snapshot> {
    let _progress = ui::Progress::start(vec!["Read installation and projects".into()]);
    let context = Context::resolve(cli.root.as_deref())?;
    let plan = commands::prepare(context.clone(), defaults.selection(true));
    let manifest = state::Manifest::load(&context);
    Ok(Snapshot {
        context,
        plan,
        manifest,
    })
}

fn render_header(
    ui: &Ui,
    snapshot: &Result<Snapshot>,
    dry_run: bool,
    verbose: bool,
    last: &str,
) -> String {
    let mut out = String::new();
    let heading = format!("{} v{}", t!(cli_app_title), metadata::VERSION);
    match snapshot {
        Ok(state) => {
            let no_projects = state.plan.as_ref().is_ok_and(|p| p.projects.is_empty());
            let mut rows: Vec<(&str, String)> = Vec::new();
            let mut errors = String::new();
            let mut border = if dry_run { Tone::Warn } else { Tone::Accent };
            let val_limit = ui.content_width().saturating_sub(20).max(16);

            rows.push((
                "WARNO mod",
                ui::shorten(&paths::display(&state.context.game), val_limit),
            ));

            let sel_text = match &state.plan {
                Ok(p) => {
                    let prefix = if dry_run { "DRY-RUN · " } else { "" };
                    let projs = ui::count(p.mods.len(), "project", "projects");
                    let patches = ui::count(p.patches.len(), "patch", "patches");
                    Some(format!(
                        "{prefix}{projs}, {patches} ({})",
                        p.selection.scope
                    ))
                }
                Err(err) => {
                    border = Tone::Bad;
                    errors.push_str(&ui.error_with(err, verbose, true));
                    None
                }
            };
            let app_text = match &state.manifest {
                Ok(m) => {
                    let prev = if state.context.output.is_dir() {
                        "preview saved"
                    } else {
                        "no preview"
                    };
                    Some(format!("{} tracked · {prev}", m.entries.len()))
                }
                Err(err) => {
                    border = Tone::Bad;
                    errors.push_str(&ui.error_with(err, verbose, true));
                    None
                }
            };
            match (sel_text, app_text) {
                (Some(s), Some(a)) if ui.rich && ui.height <= 32 => {
                    rows.push(("Selection", ui::shorten(&format!("{s}  ·  {a}"), val_limit)));
                }
                (sel, app) => {
                    if let Some(s) = sel {
                        rows.push(("Selection", ui::shorten(&s, val_limit)));
                    }
                    if let Some(a) = app {
                        rows.push(("Applied", ui::shorten(&a, val_limit)));
                    }
                }
            }

            let next = if state.context.journal.exists() {
                border = Tone::Warn;
                t!(cli_menu_next_pending)
            } else if state::OperationLock::is_locked(&state.context.lock) {
                border = Tone::Warn;
                t!(cli_menu_next_locked)
            } else if no_projects {
                t!(cli_menu_next_init)
            } else if state.context.output.is_dir() {
                t!(cli_menu_next_sync)
            } else {
                t!(cli_menu_next_build)
            };
            rows.push(("Next", ui::shorten(next, val_limit)));
            if !last.is_empty() {
                rows.push(("Last", ui::shorten(last, val_limit)));
            }

            if ui.rich {
                out.push_str(&ui.card(&heading, &rows, border));
            } else {
                out.push_str(&ui.banner(""));
                for (k, v) in &rows {
                    out.push_str(&ui.label(k, v));
                }
            }
            out.push_str(&errors);
        }
        Err(err) => {
            out.push_str(&ui.banner(""));
            out.push_str(&ui.error_with(err, verbose, true));
            if !last.is_empty() {
                out.push_str(&ui.label("Last", last));
            }
        }
    }
    out
}

fn build_sections(mods: &[String], scope: &str, verbose: bool, dry_run: bool) -> Vec<MenuSection> {
    let item = |name: &str| {
        let (key, cmd, desc) = entry(name);
        MenuItem {
            key,
            name: cmd,
            description: desc.to_owned(),
            tone: Tone::Muted,
        }
    };
    let pref = |name: &str, value: String, active: bool| {
        let (key, cmd, _) = entry(name);
        MenuItem {
            key,
            name: cmd,
            description: value,
            tone: if active { Tone::Accent } else { Tone::Muted },
        }
    };
    let proj_val = if mods.is_empty() {
        "all projects".into()
    } else {
        mods.join(", ")
    };
    vec![
        MenuSection {
            title: t!(cli_section_build).into(),
            items: ["build", "sync", "validate", "restore"]
                .into_iter()
                .map(item)
                .collect(),
        },
        MenuSection {
            title: t!(cli_section_tools).into(),
            items: [
                "list",
                "explain",
                "find",
                "doctor",
                "init",
                "clean",
                "fix",
                "generators",
                "release",
                "install-rust",
            ]
            .into_iter()
            .map(item)
            .collect(),
        },
        MenuSection {
            title: t!(cli_section_prefs).into(),
            items: vec![
                pref("mods", proj_val, !mods.is_empty()),
                pref(
                    "scope",
                    if scope == "dev" {
                        "dev + prod".into()
                    } else {
                        "prod".into()
                    },
                    scope == "dev",
                ),
                pref(
                    "details",
                    if verbose { "on" } else { "off" }.into(),
                    verbose,
                ),
                pref(
                    "dry-run",
                    if dry_run { "on" } else { "off" }.into(),
                    dry_run,
                ),
            ],
        },
        MenuSection {
            title: t!(cli_section_more).into(),
            items: ["settings", "help", "exit"].into_iter().map(item).collect(),
        },
    ]
}

#[derive(Debug)]
enum MenuAction {
    Control(&'static str),
    Run {
        cli: Box<Cli>,
        interactive_prompt: bool,
    },
    Help(String),
}

fn subcommand_token_index(tokens: &[String]) -> Option<usize> {
    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if tok == "--" {
            return None;
        }
        if tok.starts_with('-') {
            if takes_value_flag(tok) {
                i += 2;
            } else {
                i += 1;
            }
        } else {
            return Some(i);
        }
    }
    None
}

fn parse_menu_input(defaults: &Cli, input: &str) -> Result<Option<MenuAction>> {
    let mut tokens = diagnostics::split_args(input)?;
    if tokens.is_empty() {
        return Ok(None);
    }
    let rows = command_rows();
    // Resolve the actual subcommand token (skipping flag values like `--mod f build`!)
    if let Some(pos) = subcommand_token_index(&tokens) {
        let resolved = ui::resolve_command(&tokens[pos], &rows)?;
        if let Some(name) = resolved {
            tokens[pos] = name.to_owned();
        }
    }
    if tokens.len() == 1
        && matches!(
            tokens[0].as_str(),
            "mods" | "scope" | "details" | "dry-run" | "settings" | "help" | "exit"
        )
    {
        let (_, static_name, _) = entry(&tokens[0]);
        return Ok(Some(MenuAction::Control(static_name)));
    }

    let interactive_prompt = tokens.len() == 1;
    // Inherit menu defaults unless overridden on the typed command line
    let mut argv = vec!["YMB".to_owned()];
    let has_flag = |f: &str| {
        tokens
            .iter()
            .any(|t| t == f || t.starts_with(&format!("{f}=")))
    };
    let explicit_force_overwrite = has_flag("--force-overwrite") || has_flag("-f");
    let explicit_dry_run = has_flag("--dry-run") || has_flag("-n");
    if defaults.verbose && !has_flag("--verbose") && !has_flag("-v") {
        argv.push("--verbose".into());
    }
    if defaults.dry_run && !explicit_dry_run && !explicit_force_overwrite {
        argv.push("--dry-run".into());
    }
    if defaults.no_cache && !has_flag("--no-cache") {
        argv.push("--no-cache".into());
    }
    if defaults.require_all && !has_flag("--require-all") {
        argv.push("--require-all".into());
    }
    if defaults.force_overwrite
        && !explicit_force_overwrite
        && !defaults.dry_run
        && !explicit_dry_run
    {
        argv.push("--force-overwrite".into());
    }
    if defaults.yes && !has_flag("--yes") && !has_flag("-y") {
        argv.push("--yes".into());
    }
    if defaults.install_rust && !has_flag("--install-rust") {
        argv.push("--install-rust".into());
    }
    if let Some(p) = &defaults.root
        && !has_flag("--root")
        && !has_flag("-r")
    {
        argv.push("--root".into());
        argv.push(p.to_string_lossy().into_owned());
    }
    if !has_flag("--scope") && !has_flag("-s") {
        argv.push("--scope".into());
        argv.push(defaults.scope.clone());
    }
    let is_find_with_file = tokens.iter().any(|t| t == "find") && has_flag("--file");
    if !is_find_with_file && !has_flag("--mod") && !has_flag("-m") {
        for m in &defaults.mods {
            argv.push("--mod".into());
            argv.push(m.clone());
        }
    }
    if !is_find_with_file && !has_flag("--patch") && !has_flag("-p") {
        for p in &defaults.patches {
            argv.push("--patch".into());
            argv.push(p.clone());
        }
    }
    argv.extend(tokens);

    match <Cli as clap::Parser>::try_parse_from(&argv) {
        Ok(cli) => {
            if cli.command.is_none() {
                return Err(Diagnostic::new(
                    "CommandError",
                    t!(cli_no_command),
                    t!(cli_no_command_hint),
                ));
            }
            Ok(Some(MenuAction::Run {
                cli: Box::new(cli),
                interactive_prompt,
            }))
        }
        Err(err)
            if matches!(
                err.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) =>
        {
            Ok(Some(MenuAction::Help(err.to_string())))
        }
        Err(err) => Err(format_clap_error(&err, t!(cli_menu_help_hint))),
    }
}

pub fn run(base: &Cli) -> Result<()> {
    ui::prepare_screen(112, 30);
    let mut mods = base.mods.clone();
    let mut scope = base.scope.clone();
    let mut verbose = base.verbose;
    let mut dry_run = base.dry_run;
    let mut last = String::new();
    let mut cursor = 0usize;
    let mut snapshot: Option<Result<Snapshot>> = None;

    loop {
        let mut defaults = base.clone();
        defaults.mods = mods.clone();
        defaults.scope = scope.clone();
        defaults.verbose = verbose;
        defaults.dry_run = dry_run;

        if snapshot.is_none() {
            let _block = ui::InputBlock::new(true);
            snapshot = Some(load_snapshot(base, &defaults));
        }
        let state = snapshot.as_ref().unwrap();
        let sections = build_sections(&mods, &scope, verbose, dry_run);

        let line = match ui::menu_select(
            |cur_ui| render_header(cur_ui, state, dry_run, verbose, &last),
            &sections,
            &mut cursor,
            "Command",
        )? {
            MenuOutcome::Exit => return Ok(()),
            MenuOutcome::Command(cmd) => cmd,
        };

        let ui = Ui::stderr();
        let action = match parse_menu_input(&defaults, &line) {
            Ok(Some(act)) => act,
            Ok(None) => continue,
            Err(err) => {
                eprint!("{}", ui.error_with(&err, verbose, true));
                pause()?;
                continue;
            }
        };

        match action {
            MenuAction::Help(text) => {
                eprint!("{}", ui::help(&text));
                pause()?;
                continue;
            }
            MenuAction::Control("exit") => return Ok(()),
            MenuAction::Control("scope") => {
                scope = if scope == "prod" { "dev" } else { "prod" }.into();
                refresh_plan(&mut snapshot, &defaults, &mods, &scope);
                continue;
            }
            MenuAction::Control("details") => {
                verbose = !verbose;
                continue;
            }
            MenuAction::Control("dry-run") => {
                dry_run = !dry_run;
                continue;
            }
            MenuAction::Control("mods") => {
                let cached = snapshot
                    .as_ref()
                    .and_then(|r| r.as_ref().ok())
                    .map(|s| &s.context);
                if let Err(err) = choose_projects(base, cached, &mut mods, &ui) {
                    eprint!("{}", ui.error_with(&err, verbose, true));
                    pause()?;
                } else {
                    refresh_plan(&mut snapshot, &defaults, &mods, &scope);
                }
                continue;
            }
            MenuAction::Control("settings") => {
                let cached = snapshot
                    .as_ref()
                    .and_then(|r| r.as_ref().ok())
                    .map(|s| &s.context);
                show_settings(base, cached, &ui, verbose);
                pause()?;
                continue;
            }
            MenuAction::Control("help") => {
                show_help(&ui);
                pause()?;
                continue;
            }
            MenuAction::Control(_) => continue,
            MenuAction::Run {
                mut cli,
                interactive_prompt,
            } => {
                if interactive_prompt
                    && let Some(Cmd::Find {
                        ref mut query,
                        ref mut files,
                        ref mut name,
                        ref mut type_name,
                        ref mut field,
                        ..
                    }) = cli.command
                {
                    eprint!("{}", ui.rule("Find WARNO NDF objects"));
                    eprintln!("  {}", t!(cli_menu_find_intro));
                    let quick = match ui::prompt(t!(cli_menu_find_quick)) {
                        Ok(v) => nonempty(v),
                        Err(err) if err.code.as_deref() == Some("I3") => continue,
                        Err(err) => {
                            eprint!("{}", ui.error_with(&err, verbose, true));
                            pause()?;
                            continue;
                        }
                    };
                    if quick.is_some() {
                        *query = quick;
                    } else {
                        let read_opt = |label: &str| -> Result<Option<Option<String>>> {
                            match ui::prompt(label) {
                                Ok(v) => Ok(Some(nonempty(v))),
                                Err(err) if err.code.as_deref() == Some("I3") => Ok(None),
                                Err(err) => Err(err),
                            }
                        };
                        let Some(n) = read_opt(t!(cli_menu_find_name))? else {
                            continue;
                        };
                        let Some(tname) = read_opt(t!(cli_menu_find_type))? else {
                            continue;
                        };
                        let Some(f) = read_opt(t!(cli_menu_find_field))? else {
                            continue;
                        };
                        let Some(file) = read_opt(t!(cli_menu_find_file))? else {
                            continue;
                        };
                        *name = n;
                        *type_name = tname;
                        *field = f;
                        if let Some(fp) = file {
                            files.push(fp);
                            cli.mods.clear();
                            cli.patches.clear();
                        }
                    }
                }

                let cmd_name = cli.command_name();
                if !cli.json {
                    eprint!("{}", ui.rule(cmd_name));
                }
                let started = Instant::now();
                ui::configure(cli.json, cli.verbose);
                let result = dispatch(&cli, true);
                let summary_line = execute_and_print(&cli, cmd_name, result, started, true);
                ui::configure(false, verbose);
                last = format!("{summary_line} / {}", ui::elapsed(started.elapsed()));
                snapshot = None;
                pause()?;
            }
        }
    }
}

fn refresh_plan(
    snapshot: &mut Option<Result<Snapshot>>,
    defaults: &Cli,
    mods: &[String],
    scope: &str,
) {
    if let Some(Ok(state)) = snapshot.as_mut() {
        let mut next = defaults.clone();
        next.mods = mods.to_vec();
        next.scope = scope.to_owned();
        state.plan = commands::prepare(state.context.clone(), next.selection(true));
    } else {
        *snapshot = None;
    }
}

fn choose_projects(
    cli: &Cli,
    cached: Option<&Context>,
    selected: &mut Vec<String>,
    ui: &Ui,
) -> Result<()> {
    let mut owned = None;
    let ctx = resolve_context(cli, cached, &mut owned)?;
    let projects = config::discover(ctx)?;
    if projects.is_empty() {
        eprint!("{}", ui.rule("Choose projects"));
        eprintln!("  {}", t!(cli_menu_no_projects));
        pause()?;
        return Ok(());
    }
    let mut items: Vec<CheckItem> = projects
        .iter()
        .map(|p| {
            let active = p.config.enabled && plan::matches(selected, &p.config.id, &p.config.name);
            let suffix = if p.config.enabled {
                ""
            } else {
                " [disabled in config]"
            };
            CheckItem {
                label: p.config.id.clone(),
                detail: format!(
                    "{} ({}){suffix}",
                    p.config.name,
                    ui::count(p.patches.len(), "patch", "patches")
                ),
                checked: active,
                disabled: !p.config.enabled,
            }
        })
        .collect();

    match ui::multi_select("Choose active mod projects", &mut items)? {
        MultiOutcome::Confirmed => {
            let enabled_count = projects.iter().filter(|p| p.config.enabled).count();
            let chosen: Vec<String> = projects
                .iter()
                .zip(&items)
                .filter(|(_, item)| !item.disabled && item.checked)
                .map(|(p, _)| p.config.id.clone())
                .collect();
            if chosen.is_empty() {
                return Err(Diagnostic::new(
                    "CommandError",
                    t!(cli_menu_no_project_selected),
                    t!(cli_menu_no_project_selected_hint),
                ));
            }
            if chosen.len() == enabled_count {
                selected.clear();
            } else {
                *selected = chosen;
            }
            Ok(())
        }
        MultiOutcome::Cancelled => Ok(()),
        MultiOutcome::Unavailable => {
            eprint!("{}", ui.rule("Choose projects"));
            for (idx, p) in projects.iter().enumerate() {
                let mark = if plan::matches(selected, &p.config.id, &p.config.name) {
                    "[+]"
                } else {
                    "[ ]"
                };
                eprintln!("  [{}] {mark} {} — {}", idx + 1, p.config.id, p.config.name);
            }
            let ans = ui::prompt(t!(cli_menu_projects_prompt))?;
            if ans.is_empty() {
                return Ok(());
            }
            if ans.eq_ignore_ascii_case("all") {
                selected.clear();
                return Ok(());
            }
            let mut next = Vec::new();
            for tok in ans.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                let proj = tok
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1).and_then(|i| projects.get(i)))
                    .or_else(|| {
                        projects.iter().find(|p| {
                            p.config.id.eq_ignore_ascii_case(tok)
                                || p.config.name.eq_ignore_ascii_case(tok)
                        })
                    })
                    .ok_or_else(|| {
                        Diagnostic::new(
                            "CommandError",
                            t!(cli_menu_unknown_project, value = tok),
                            t!(cli_menu_unknown_project_hint),
                        )
                    })?;
                if !proj.config.enabled {
                    return Err(Diagnostic::new(
                        "CommandError",
                        t!(cli_menu_disabled_project, id = proj.config.id),
                        t!(cli_menu_disabled_project_hint),
                    ));
                }
                if !next.contains(&proj.config.id) {
                    next.push(proj.config.id.clone());
                }
            }
            if !next.is_empty() {
                *selected = next;
            }
            Ok(())
        }
    }
}

fn show_settings(cli: &Cli, cached: Option<&Context>, ui: &Ui, verbose: bool) {
    let mut owned = None;
    match resolve_context(cli, cached, &mut owned) {
        Ok(ctx) => {
            let rows = vec![
                ("Builder", paths::display(&ctx.root)),
                ("WARNO mod", paths::display(&ctx.game)),
                ("Defaults", paths::display(ctx.root.join(layout::CONFIG))),
                (
                    "Overrides",
                    paths::display(ctx.root.join(layout::LOCAL_CONFIG)),
                ),
                ("Preview", paths::display(&ctx.output)),
                ("Cache", paths::display(&ctx.cache)),
                ("Backups", paths::display(&ctx.backups)),
                (
                    "Cache limit",
                    format!(
                        "{} / {} entries",
                        ui::size(ctx.config.settings.cache.max_bytes),
                        ctx.config.settings.cache.max_entries
                    ),
                ),
            ];
            eprint!(
                "{}",
                ui.card("Settings & Storage Paths", &rows, Tone::Accent)
            );
            eprintln!("  {}", t!(cli_menu_settings_tip1));
            eprintln!("  {}", t!(cli_menu_settings_tip2));
        }
        Err(err) => eprint!("{}", ui.error_with(&err, verbose, true)),
    }
}

fn show_help(ui: &Ui) {
    eprint!("{}", ui.rule("Workflow & shortcuts"));
    for line in [
        "1. Press [1] to pick mods, [2] for prod/dev scope, [3] for detailed output, [4] for dry-run.",
        "2. Press [B] build to save a safe preview under .ymb/build/output/ without touching WARNO.",
        "3. Press [S] sync to back up vanilla originals and apply your mods to GameData/ & CommonData/.",
        "4. Run GenerateMod.bat in your WARNO mod folder, then enable the mod in WARNO's Mod Center.",
        "5. Press [R] restore at any time to restore tracked files cleanly back to vanilla.",
        "6. Press ':' (or '/' or Tab) in the menu to run any CLI command with flags, e.g. 'build -m ysm -v'.",
    ] {
        eprint!("{}", ui.block("  ", line, Tone::Muted));
    }
    eprint!("{}", ui.rule("Commands"));
    let help_rows: Vec<_> = [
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
        "fix",
        "generators",
        "release",
        "install-rust",
    ]
    .into_iter()
    .map(entry)
    .collect();
    if ui.rich && ui.height <= 30 {
        let compact: Vec<_> = help_rows.iter().map(|(k, n, _)| (*k, *n)).collect();
        eprint!("{}", ui.actions(&compact));
    } else {
        eprint!("{}", ui.rows(&help_rows, Tone::Muted));
    }
    eprint!("{}", ui.label("Docs", "docs/README.md"));
    eprint!("{}", ui.label("Community", "https://discord.gg/33Sqn6dTjf"));
}

fn pause() -> Result<()> {
    let res = ui::wait(t!(cli_press_enter));
    ui::clear_screen();
    res
}

fn nonempty(s: String) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn menu_shortcuts_are_unique_intuitive_and_inherit_defaults() {
        let rows = command_rows();
        let mut seen_keys = std::collections::HashSet::new();
        for (k, cmd, _) in &rows {
            assert!(
                seen_keys.insert(k.to_ascii_uppercase()),
                "duplicate menu shortcut '{k}' on '{cmd}'"
            );
        }

        let mut defaults = Cli::try_parse_from(["YMB"]).unwrap();
        defaults.mods = vec!["ysm".into()];
        defaults.dry_run = true;

        // Mnemonic shortcuts: `f` -> find, `x` -> fix, `r` -> restore, `c` -> clean, `p` -> release, `1` -> mods
        let act = parse_menu_input(&defaults, "f").unwrap().unwrap();
        assert!(matches!(
            act,
            MenuAction::Run { ref cli, interactive_prompt: true }
                if matches!(cli.command, Some(Cmd::Find { .. }))
        ));

        let act = parse_menu_input(&defaults, "x").unwrap().unwrap();
        assert!(matches!(
            act,
            MenuAction::Run { ref cli, interactive_prompt: true }
                if matches!(cli.command, Some(Cmd::Fix { .. }))
        ));

        let act = parse_menu_input(&defaults, "r").unwrap().unwrap();
        assert!(matches!(
            act,
            MenuAction::Run { ref cli, interactive_prompt: true }
                if matches!(cli.command, Some(Cmd::Restore))
        ));

        let act = parse_menu_input(&defaults, "c").unwrap().unwrap();
        assert!(matches!(
            act,
            MenuAction::Run { ref cli, interactive_prompt: true }
                if matches!(cli.command, Some(Cmd::Clean { .. }))
        ));

        let act = parse_menu_input(&defaults, "1").unwrap().unwrap();
        assert!(matches!(act, MenuAction::Control("mods")));

        let act = parse_menu_input(&defaults, "f --name M1A1 --file TacticalUnits.ndf")
            .unwrap()
            .unwrap();
        match act {
            MenuAction::Run { cli, .. } => {
                assert!(matches!(cli.command, Some(Cmd::Find { .. })));
                assert!(cli.mods.is_empty(), "--file must strip inherited --mod");
            }
            other => panic!("unexpected action: {other:?}"),
        }

        // `p` resolves to `release`
        let act = parse_menu_input(&defaults, "p").unwrap().unwrap();
        assert!(matches!(
            act,
            MenuAction::Run { ref cli, .. }
                if matches!(cli.command, Some(Cmd::Release { .. }))
        ));

        // Explicit `-f` / `--force-overwrite` overrides inherited dry_run without clap conflict
        let act = parse_menu_input(&defaults, "s -f").unwrap().unwrap();
        match act {
            MenuAction::Run { cli, .. } => {
                assert!(matches!(cli.command, Some(Cmd::Sync)));
                assert!(cli.force_overwrite);
                assert!(!cli.dry_run);
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }
}
