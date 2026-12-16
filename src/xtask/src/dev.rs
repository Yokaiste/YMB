use std::{
    ffi::OsString,
    io::IsTerminal,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

use serde_json::Value;
use ymb::{
    diagnostics,
    fix::{self, FixOptions, FixScope},
    ui::{self, MenuItem, MenuOutcome, MenuSection, Tone, Ui},
};
use ymb_sdk::{Diagnostic, Result, paths};

const COMMANDS: &[(&str, &str, &str)] = &[
    ("R", "run", "Open YMB menu from source"),
    ("B", "build", "Build optimized dist/YMB.exe"),
    ("M", "bench", "Benchmark a cold build"),
    ("K", "check", "Type-check the workspace"),
    ("T", "test", "Run all workspace tests"),
    ("L", "lint", "Clippy (-D warnings) & fmt"),
    ("F", "format", "Format all Rust files"),
    ("X", "fix", "Format, lint & clean YMB"),
    ("P", "release", "Build & verify dist/YMB.zip"),
    ("V", "verify", "Test dist/YMB.zip in sandbox"),
    ("U", "update", "Update Rust, deps & CI actions"),
    ("C", "clean", "Remove dist/ & build caches"),
    ("H", "help", "Show dev command guide"),
    ("Q", "exit", "Close developer console"),
];

fn entry(name: &str) -> (&'static str, &'static str, &'static str) {
    COMMANDS
        .iter()
        .copied()
        .find(|(_, cmd, _)| *cmd == name)
        .expect("unknown dev command")
}

fn cargo_program() -> OsString {
    std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"))
}

fn resolve_dev_command(raw: &str) -> Result<Option<&'static str>> {
    let trimmed = raw.trim();
    if matches!(trimmed, "-h" | "--help" | "-?" | "?") {
        return Ok(Some("help"));
    }
    if trimmed.eq_ignore_ascii_case("verify-release") {
        return Ok(Some("verify"));
    }
    ui::resolve_command(trimmed, COMMANDS)
}

fn run_cargo(root: &Path, args: &[&str], label: &str) -> Result<()> {
    let status = Command::new(cargo_program())
        .current_dir(root)
        .args(args)
        .status()
        .map_err(|e| Diagnostic::io(root, e))?;
    if status.success() {
        return Ok(());
    }
    Err(Diagnostic::new(
        "DevelopmentError",
        format!("{label} failed (exit {}).", status.code().unwrap_or(1)),
        "Fix the reported error and retry.",
    ))
}

fn parse_flag_values(extra: &[String], flag: &str) -> Vec<String> {
    let mut vals = Vec::new();
    let eq_prefix = format!("{flag}=");
    let mut i = 0;
    while i < extra.len() {
        if extra[i] == flag && i + 1 < extra.len() {
            vals.push(extra[i + 1].clone());
            i += 2;
        } else if let Some(val) = extra[i].strip_prefix(&eq_prefix) {
            vals.push(val.to_owned());
            i += 1;
        } else {
            i += 1;
        }
    }
    vals
}

fn has_flag(extra: &[String], flag: &str) -> bool {
    extra.iter().any(|a| a == flag)
}

fn parse_mod_flags(extra: &[String]) -> Vec<String> {
    let mut mods = parse_flag_values(extra, "--mod");
    mods.extend(parse_flag_values(extra, "-m"));
    mods
}

enum DevOutcome {
    Report(Value),
    Summary(String),
}

fn render_outcome(
    ui: &Ui,
    outcome: DevOutcome,
    verbose: bool,
    elapsed: Duration,
    in_menu: bool,
) -> String {
    match outcome {
        DevOutcome::Report(data) => {
            let summary = data["summary"].as_str().unwrap_or("Completed").to_owned();
            eprint!("{}", ui.report_with(&data, verbose, Some(elapsed), in_menu));
            summary
        }
        DevOutcome::Summary(text) => {
            let dur = ui::elapsed(elapsed);
            let headline = match text.strip_suffix('.') {
                Some(stem) => format!("{stem} ({dur})."),
                None => format!("{text} ({dur})"),
            };
            eprintln!(
                "\n  {} {}",
                ui.paint(ui.glyphs().check, Tone::Good),
                ui.paint(&headline, Tone::Strong)
            );
            text
        }
    }
}

fn run_action(root: &Path, name: &str, yes: bool, extra: &[String]) -> Result<DevOutcome> {
    let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    match name {
        "run" => {
            let mut cmd = Command::new(cargo_program());
            cmd.current_dir(root)
                .args(["run", "--locked", "--package", "ymb", "--"]);
            for a in extra {
                if a != "--" {
                    cmd.arg(a);
                }
            }
            let st = cmd.status().map_err(|e| Diagnostic::io(root, e))?;
            if !st.success() {
                return Err(Diagnostic::new(
                    "DevelopmentError",
                    format!("YMB exited with code {}.", st.code().unwrap_or(1)),
                    "",
                ));
            }
            Ok(DevOutcome::Summary("YMB session finished.".into()))
        }
        "build" => {
            crate::build(root)?;
            Ok(DevOutcome::Summary("Built release dist/YMB.exe.".into()))
        }
        "check" => {
            run_cargo(
                root,
                &["check", "--workspace", "--all-targets", "--locked"],
                "cargo check",
            )?;
            Ok(DevOutcome::Summary("Workspace type-check passed.".into()))
        }
        "test" => {
            run_cargo(
                root,
                &["test", "--workspace", "--all-targets", "--locked"],
                "cargo test",
            )?;
            Ok(DevOutcome::Summary("All workspace tests passed.".into()))
        }
        "lint" => {
            run_cargo(root, &["fmt", "--all", "--check"], "cargo fmt --check")?;
            run_cargo(
                root,
                &[
                    "clippy",
                    "--workspace",
                    "--all-targets",
                    "--locked",
                    "--",
                    "-D",
                    "warnings",
                ],
                "cargo clippy",
            )?;
            Ok(DevOutcome::Summary(
                "Format and clippy checks passed.".into(),
            ))
        }
        "format" => {
            run_cargo(root, &["fmt", "--all"], "cargo fmt")?;
            Ok(DevOutcome::Summary("Formatted all Rust files.".into()))
        }
        "fix" => {
            let only = parse_flag_values(extra, "--only");
            let skip = parse_flag_values(extra, "--skip");
            let dry_run = has_flag(extra, "--dry-run") || has_flag(extra, "-n");
            let mut opts = FixOptions::from_filters(&only, &skip, FixScope::Workspace)?;
            if only.is_empty() && skip.is_empty() && !yes && interactive {
                match fix::prompt_options(FixScope::Workspace, opts)? {
                    Some(chosen) => opts = chosen,
                    None => {
                        return Err(Diagnostic::new(
                            "CommandError",
                            "fix cancelled — no changes made.",
                            "Run fix again when ready.",
                        )
                        .code("I2"));
                    }
                }
            }
            let report = fix::run_workspace(root, opts, dry_run)?;
            Ok(DevOutcome::Report(report))
        }
        "update" => {
            let dry_run = has_flag(extra, "--dry-run") || has_flag(extra, "-n");
            let compatible_only = has_flag(extra, "--compatible-only");
            let summary = crate::update::run(root, yes, dry_run, compatible_only)?;
            Ok(DevOutcome::Summary(summary))
        }
        "release" => {
            crate::package_release(root, false)?;
            Ok(DevOutcome::Summary(
                "Packaged and verified dist/YMB.zip.".into(),
            ))
        }
        "verify" => {
            crate::verify::verify_release(root)?;
            Ok(DevOutcome::Summary(
                "Verified portable dist/YMB.zip.".into(),
            ))
        }
        "bench" => {
            let mods = parse_mod_flags(extra);
            crate::bench(root, &mods)?;
            Ok(DevOutcome::Summary(
                "Cold preview benchmark completed.".into(),
            ))
        }
        "clean" => {
            if !yes {
                if !interactive {
                    return Err(Diagnostic::new(
                        "CommandError",
                        "Confirmation required in non-interactive mode.",
                        "Re-run with --yes to confirm clean.",
                    ));
                }
                if !ui::confirm(&[
                    "Remove dist/, target/, .ymb/build, .ymb/cache, .ymb/target, and .ymb/sessions."
                        .into(),
                    "Keeps mods/, .ymb/config.yaml, and .ymb/backups/ originals.".into(),
                ])? {
                    return Err(Diagnostic::new(
                        "CommandError",
                        "clean cancelled — no files removed.",
                        "Run clean again when ready.",
                    )
                    .code("I2"));
                }
            }
            crate::clean(root)?;
            Ok(DevOutcome::Summary(
                "Cleaned disposable build artifacts.".into(),
            ))
        }
        other => Err(Diagnostic::new(
            "CommandError",
            format!("Unknown developer command '{other}'."),
            "Run 'Dev.bat help' for available commands.",
        )),
    }
}

struct DevInvocation {
    cmd: &'static str,
    yes: bool,
    verbose: bool,
    extra: Vec<String>,
}

fn split_dev_args(args: &[String]) -> Result<Option<DevInvocation>> {
    let first_pos = args.iter().position(|a| !a.starts_with('-'));
    let leading = first_pos.map_or(args, |p| &args[..p]);
    if leading
        .iter()
        .any(|a| matches!(a.as_str(), "-h" | "--help" | "-?"))
    {
        return Ok(Some(DevInvocation {
            cmd: "help",
            yes: false,
            verbose: false,
            extra: Vec::new(),
        }));
    }
    let Some(pos) = first_pos else {
        return Ok(None);
    };
    let cmd = resolve_dev_command(&args[pos])?.unwrap_or("help");
    if cmd == "run" {
        return Ok(Some(DevInvocation {
            cmd,
            yes: false,
            verbose: false,
            extra: args[pos + 1..].to_vec(),
        }));
    }
    if args[pos + 1..]
        .iter()
        .any(|a| matches!(a.as_str(), "-h" | "--help" | "-?"))
    {
        return Ok(Some(DevInvocation {
            cmd: "help",
            yes: false,
            verbose: false,
            extra: Vec::new(),
        }));
    }
    let yes = args.iter().any(|a| a == "--yes" || a == "-y");
    let verbose = args.iter().any(|a| a == "--verbose" || a == "-v");
    let extra = args[pos + 1..]
        .iter()
        .filter(|a| !matches!(a.as_str(), "--yes" | "-y" | "--verbose" | "-v"))
        .cloned()
        .collect();
    Ok(Some(DevInvocation {
        cmd,
        yes,
        verbose,
        extra,
    }))
}

pub fn run(root: &Path, args: &[String]) -> Result<()> {
    ui::init_terminal();
    let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();

    if let Some(inv) = split_dev_args(args)? {
        if inv.cmd == "exit" {
            return Ok(());
        }
        if inv.cmd == "help" {
            show_help(&Ui::stderr());
            return Ok(());
        }
        ui::configure(false, inv.verbose);
        let ui = Ui::stderr();
        eprint!("{}", ui.banner(&format!("dev: {}", inv.cmd)));
        let started = Instant::now();
        let outcome = run_action(root, inv.cmd, inv.yes, &inv.extra)?;
        render_outcome(&ui, outcome, inv.verbose, started.elapsed(), false);
        return Ok(());
    }

    let yes = args.iter().any(|a| a == "--yes" || a == "-y");
    let verbose = args.iter().any(|a| a == "--verbose" || a == "-v");
    ui::configure(false, verbose);

    if !interactive {
        show_help(&Ui::stderr());
        return Ok(());
    }

    ui::prepare_screen(112, 28);
    let mut cursor = 0usize;
    let mut last = String::new();
    let folder = paths::display(root);

    loop {
        let section = |title: &str, names: &[&str]| MenuSection {
            title: title.into(),
            items: names
                .iter()
                .map(|n| {
                    let (key, name, desc) = entry(n);
                    MenuItem {
                        key,
                        name,
                        description: desc.into(),
                        tone: Tone::Muted,
                    }
                })
                .collect(),
        };
        let sections = vec![
            section("Build & run", &["run", "build", "bench"]),
            section(
                "Quality checks",
                &["check", "test", "lint", "format", "fix"],
            ),
            section(
                "Release & maintain",
                &["release", "verify", "update", "clean", "help", "exit"],
            ),
        ];

        let line = match ui::menu_select(
            |cur_ui| {
                let lim = cur_ui.content_width().saturating_sub(18).max(16);
                let mut rows = vec![(
                    "Workspace",
                    ui::shorten(&format!("{folder}  ·  dist/"), lim),
                )];
                if !last.is_empty() {
                    rows.push(("Last", ui::shorten(&last, lim)));
                }
                cur_ui.card("YMB Developer Console", &rows, Tone::Accent)
            },
            &sections,
            &mut cursor,
            "Dev",
        )? {
            MenuOutcome::Exit => return Ok(()),
            MenuOutcome::Command(s) => s,
        };

        let ui = Ui::stderr();
        let tokens = match diagnostics::split_args(&line) {
            Ok(t) => t,
            Err(err) => {
                eprint!("{}", ui.error(&err, true));
                let _ = ui::wait("Press Enter to return");
                ui::clear_screen();
                continue;
            }
        };
        let inv = match split_dev_args(&tokens) {
            Ok(Some(inv)) => inv,
            Ok(None) => continue,
            Err(err) => {
                eprint!("{}", ui.error(&err, true));
                let _ = ui::wait("Press Enter to return");
                ui::clear_screen();
                continue;
            }
        };
        if inv.cmd == "exit" {
            return Ok(());
        }
        if inv.cmd == "help" {
            show_help(&ui);
            let _ = ui::wait("Press Enter to return");
            ui::clear_screen();
            continue;
        }
        let cmd_verbose = verbose || inv.verbose;
        ui::configure(false, cmd_verbose);
        eprint!("{}", ui.rule(inv.cmd));
        let started = Instant::now();
        match run_action(root, inv.cmd, yes || inv.yes, &inv.extra) {
            Ok(outcome) => {
                let elapsed = started.elapsed();
                let summary_line = render_outcome(&ui, outcome, cmd_verbose, elapsed, true);
                last = format!("{summary_line} / {}", ui::elapsed(elapsed));
            }
            Err(err) if err.code.as_deref() == Some("I2") => {
                last = format!("{} cancelled", inv.cmd);
                eprint!("{}", ui.error_with(&err, false, true));
            }
            Err(err) => {
                let dur = ui::elapsed(started.elapsed());
                last = format!("{} failed / {dur}", inv.cmd);
                eprint!("{}", ui.error_with(&err, true, true));
            }
        }
        ui::configure(false, verbose);
        let _ = ui::wait("Press Enter to return");
        ui::clear_screen();
    }
}

fn show_help(ui: &Ui) {
    eprint!("{}", ui.rule("YMB developer commands"));
    eprintln!();
    eprint!("{}", ui.rows(COMMANDS, Tone::Muted));
    eprintln!();
    eprint!(
        "{}",
        ui.label(
            "Usage",
            "Dev.bat [command|key] [-y|--yes] [-n|--dry-run] [-v|--verbose] [--only <steps>] [--skip <steps>] [--compatible-only]"
        )
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_shortcuts_help_flags_and_mod_args() {
        let mut seen = std::collections::HashSet::new();
        for (k, cmd, _) in COMMANDS {
            assert!(
                seen.insert(k.to_ascii_uppercase()),
                "duplicate dev shortcut '{k}' on '{cmd}'"
            );
        }
        assert_eq!(resolve_dev_command("--help").unwrap(), Some("help"));
        assert_eq!(resolve_dev_command("-h").unwrap(), Some("help"));
        assert_eq!(
            resolve_dev_command("verify-release").unwrap(),
            Some("verify")
        );
        assert_eq!(resolve_dev_command("h").unwrap(), Some("help"));
        assert_eq!(resolve_dev_command("b").unwrap(), Some("build"));
        assert_eq!(resolve_dev_command("t").unwrap(), Some("test"));
        assert_eq!(resolve_dev_command("x").unwrap(), Some("fix"));
        assert_eq!(resolve_dev_command("p").unwrap(), Some("release"));
        assert_eq!(resolve_dev_command("v").unwrap(), Some("verify"));
        assert_eq!(resolve_dev_command("u").unwrap(), Some("update"));
        assert_eq!(resolve_dev_command("c").unwrap(), Some("clean"));
        assert_eq!(resolve_dev_command("q").unwrap(), Some("exit"));
        assert_eq!(
            parse_mod_flags(&[
                "--mod".into(),
                "wto".into(),
                "-m".into(),
                "ysm".into(),
                "--mod=demo".into()
            ]),
            vec!["wto", "demo", "ysm"]
        );
        let inv = split_dev_args(&["run".into(), "sync".into(), "--yes".into(), "--help".into()])
            .unwrap()
            .unwrap();
        assert_eq!(inv.cmd, "run");
        assert!(!inv.yes);
        assert_eq!(inv.extra, vec!["sync", "--yes", "--help"]);
    }
}
