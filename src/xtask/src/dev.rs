use std::{ffi::OsString, io::IsTerminal, path::Path, process::Command, time::Instant};
use ymb::{
    diagnostics,
    ui::{self, MenuItem, MenuOutcome, MenuSection, Tone, Ui},
};
use ymb_sdk::{Diagnostic, Result, paths};

const COMMANDS: &[(&str, &str, &str)] = &[
    ("1", "run", "Open YMB menu from source"),
    ("2", "build", "Build optimized dist/YMB.exe"),
    ("3", "check", "Type-check the workspace"),
    ("4", "test", "Run all workspace tests"),
    ("5", "lint", "Clippy (-D warnings) & fmt"),
    ("6", "format", "Format all Rust files"),
    ("7", "fix", "Auto-fix lints & format"),
    ("8", "release", "Build & verify dist/YMB.zip"),
    ("9", "verify", "Test dist/YMB.zip in sandbox"),
    ("A", "bench", "Benchmark a cold build"),
    ("B", "clean", "Remove dist/ & build caches"),
    ("H", "help", "Show dev command guide"),
    ("0", "exit", "Close developer console"),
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

fn parse_mod_flags(extra: &[String]) -> Vec<String> {
    let mut mods = Vec::new();
    let mut i = 0;
    while i < extra.len() {
        if extra[i] == "--mod" && i + 1 < extra.len() {
            mods.push(extra[i + 1].clone());
            i += 2;
        } else if let Some(val) = extra[i].strip_prefix("--mod=") {
            mods.push(val.to_owned());
            i += 1;
        } else {
            i += 1;
        }
    }
    mods
}

fn run_action(root: &Path, name: &str, yes: bool, extra: &[String]) -> Result<()> {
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
            Ok(())
        }
        "build" => crate::build(root),
        "check" => run_cargo(
            root,
            &["check", "--workspace", "--all-targets", "--locked"],
            "cargo check",
        ),
        "test" => run_cargo(
            root,
            &["test", "--workspace", "--all-targets", "--locked"],
            "cargo test",
        ),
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
            )
        }
        "format" => run_cargo(root, &["fmt", "--all"], "cargo fmt"),
        "fix" => {
            run_cargo(root, &["fmt", "--all"], "cargo fmt")?;
            run_cargo(
                root,
                &[
                    "clippy",
                    "--fix",
                    "--workspace",
                    "--all-targets",
                    "--locked",
                    "--allow-dirty",
                    "--allow-staged",
                    "--allow-no-vcs",
                    "--",
                    "-D",
                    "warnings",
                ],
                "cargo clippy --fix",
            )?;
            run_cargo(root, &["fmt", "--all"], "cargo fmt")
        }
        "release" => crate::package_release(root, false),
        "verify" => crate::verify::verify_release(root),
        "bench" => {
            let mods = parse_mod_flags(extra);
            crate::bench(root, &mods)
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
                    "Remove dist/, target/, .ymb/build, .ymb/cache, .ymb/target, and .ymb/mods."
                        .into(),
                    "Keeps mods/, .ymb/config.yaml, and .ymb/state/ originals.".into(),
                ])? {
                    return Err(Diagnostic::new(
                        "CommandError",
                        "clean cancelled — no files removed.",
                        "Run clean again when ready.",
                    )
                    .code("I2"));
                }
            }
            crate::clean(root)
        }
        other => Err(Diagnostic::new(
            "CommandError",
            format!("Unknown developer command '{other}'."),
            "Run 'Dev.bat help' for available commands.",
        )),
    }
}

fn split_dev_args(args: &[String]) -> Result<Option<(&'static str, bool, Vec<String>)>> {
    let first_pos = args.iter().position(|a| !a.starts_with('-'));
    let leading = first_pos.map_or(args, |p| &args[..p]);
    if leading
        .iter()
        .any(|a| matches!(a.as_str(), "-h" | "--help" | "-?"))
    {
        return Ok(Some(("help", false, Vec::new())));
    }
    let Some(pos) = first_pos else {
        return Ok(None);
    };
    let cmd = resolve_dev_command(&args[pos])?.unwrap_or("help");
    if cmd == "run" {
        return Ok(Some((cmd, false, args[pos + 1..].to_vec())));
    }
    if args[pos + 1..]
        .iter()
        .any(|a| matches!(a.as_str(), "-h" | "--help" | "-?"))
    {
        return Ok(Some(("help", false, Vec::new())));
    }
    let yes = args.iter().any(|a| a == "--yes" || a == "-y");
    let extra = args[pos + 1..]
        .iter()
        .filter(|a| *a != "--yes" && *a != "-y")
        .cloned()
        .collect();
    Ok(Some((cmd, yes, extra)))
}

pub fn run(root: &Path, args: &[String]) -> Result<()> {
    ui::init_terminal();
    let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();

    if let Some((cmd, yes, extra)) = split_dev_args(args)? {
        if cmd == "exit" {
            return Ok(());
        }
        if cmd == "help" {
            show_help(&Ui::stderr());
            return Ok(());
        }
        let ui = Ui::stderr();
        eprint!("{}", ui.banner(&format!("dev: {cmd}")));
        let started = Instant::now();
        run_action(root, cmd, yes, &extra)?;
        eprint!(
            "{}",
            ui.label(
                "Done",
                &format!("{cmd} completed in {}", ui::elapsed(started.elapsed()))
            )
        );
        return Ok(());
    }

    let yes = args.iter().any(|a| a == "--yes" || a == "-y");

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
                &["release", "verify", "clean", "help", "exit"],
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
        let (cmd, cmd_yes, extra) = match split_dev_args(&tokens) {
            Ok(Some((c, y, e))) => (c, yes || y, e),
            Ok(None) => continue,
            Err(err) => {
                eprint!("{}", ui.error(&err, true));
                let _ = ui::wait("Press Enter to return");
                ui::clear_screen();
                continue;
            }
        };
        if cmd == "exit" {
            return Ok(());
        }
        if cmd == "help" {
            show_help(&ui);
            let _ = ui::wait("Press Enter to return");
            ui::clear_screen();
            continue;
        }
        eprint!("{}", ui.rule(cmd));
        let started = Instant::now();
        match run_action(root, cmd, cmd_yes, &extra) {
            Ok(()) => {
                let dur = ui::elapsed(started.elapsed());
                last = format!("{cmd} ok / {dur}");
                eprintln!(
                    "\n  {} {} ({dur})",
                    ui.paint(ui.glyphs().check, Tone::Good),
                    ui.paint(&format!("{cmd} completed"), Tone::Strong)
                );
            }
            Err(err) if err.code.as_deref() == Some("I2") => {
                last = format!("{cmd} cancelled");
                eprint!("{}", ui.error(&err, false));
            }
            Err(err) => {
                let dur = ui::elapsed(started.elapsed());
                last = format!("{cmd} failed / {dur}");
                eprint!("{}", ui.error(&err, true));
            }
        }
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
            "Dev.bat [command] [--yes]   (or run with no args for the interactive menu)"
        )
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_aliases_help_flags_and_mod_args() {
        assert_eq!(resolve_dev_command("--help").unwrap(), Some("help"));
        assert_eq!(resolve_dev_command("-h").unwrap(), Some("help"));
        assert_eq!(
            resolve_dev_command("verify-release").unwrap(),
            Some("verify")
        );
        assert_eq!(resolve_dev_command("h").unwrap(), Some("help"));
        assert_eq!(resolve_dev_command("8").unwrap(), Some("release"));
        assert_eq!(
            parse_mod_flags(&["--mod".into(), "wto".into(), "--mod=ysm".into()]),
            vec!["wto", "ysm"]
        );
        let (cmd, yes, extra) =
            split_dev_args(&["run".into(), "sync".into(), "--yes".into(), "--help".into()])
                .unwrap()
                .unwrap();
        assert_eq!(cmd, "run");
        assert!(!yes);
        assert_eq!(extra, vec!["sync", "--yes", "--help"]);
    }
}
