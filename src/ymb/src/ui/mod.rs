use std::{
    io::IsTerminal,
    sync::atomic::{AtomicBool, Ordering},
};

mod diagnostics;
mod progress;
mod prompt;
mod report;
mod theme;

pub(crate) static HUMAN: AtomicBool = AtomicBool::new(true);
pub(crate) static SHOW_PROGRESS: AtomicBool = AtomicBool::new(true);

pub use progress::{Progress, extend_steps, failed_step, phase, step, stop_progress};
pub use prompt::{
    CheckItem, MenuItem, MenuOutcome, MenuSection, MultiOutcome, SelectItem, confirm, menu_select,
    multi_select, prompt, select, select_with_header, wait,
};
pub use theme::{
    Tone, Ui, accepted, clean, command, display_width, elapsed, help, short_duration, shorten,
    size, wrap,
};

pub fn configure(json: bool, verbose: bool) {
    HUMAN.store(!json, Ordering::Relaxed);
    SHOW_PROGRESS.store(!json || verbose, Ordering::Relaxed);
    if !json {
        ymb_core::terminal::enable_ansi();
    }
}

pub fn prepare_screen(min_cols: u16, min_rows: u16) {
    let ui = Ui::stderr();
    if ui.rich && std::io::stdin().is_terminal() && std::io::stderr().is_terminal() {
        ymb_core::terminal::ensure_minimum_size(min_cols, min_rows);
        ymb_core::terminal::clear_screen();
    }
}

pub fn clear_screen() {
    Ui::stderr().clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use progress::{ProgressEvent, ProgressView};
    use std::time::Duration;
    use ymb_core::Diagnostic;

    #[test]
    fn compact_reports_hide_inventories_and_keep_a_short_outcome() {
        let ui = Ui::plain(79);
        let data = serde_json::json!({
            "summary":"Synced 1 file.","applied":true,"changedFiles":0,"previewPublished":true,"previewPath":"D:/private/preview",
            "outputs":[{"targetRelativePath":"GameData/A.ndf","state":"present","bytes":1024,"fileBytes":4096}],
            "notices":[
                {"code":"E19","reason":"Removal target is already absent.","path":"GameData/A.ndf","selector":{"value":"OldA"},"patchConfigPath":"mods/example/patch.yaml","operationLine":12},
                {"code":"E19","reason":"Removal target is already absent.","path":"GameData/A.ndf","selector":{"value":"OldB"}}
            ],
            "metrics":{"cacheHits":3},"tests":[]
        });
        let compact = ui.report(&data, false);
        for text in [
            "[I1] Synced 1 file.",
            "[E19] Removal target is already absent. (2 occurrences)",
            "2 errors",
            "0 files",
            "[D]",
            "before running GenerateMod.bat",
            "patch.yaml:12",
            "D:/private/preview",
            "+1 more",
        ] {
            assert!(compact.contains(text), "Missing {text} in:\n{compact}");
        }
        for text in [
            "[I10]",
            "Prepared",
            "GameData/A.ndf",
            "OldA",
            "OldB",
            "cacheHits",
            "0 warnings",
        ] {
            assert!(!compact.contains(text), "Unexpected detail: {text}");
        }
        assert_eq!(compact.matches("patch.yaml").count(), 1);
        let detailed = ui.report(&data, true);
        for text in [
            "[I10]",
            "GameData/A.ndf",
            "OldA",
            "OldB",
            "patch.yaml:12",
            "D:/private/preview",
            "cacheHits",
            "4.0 KiB",
        ] {
            assert!(detailed.contains(text), "Missing detail: {text}");
        }
    }

    #[test]
    fn dry_runs_show_affected_paths_without_dumping_unbounded_inventories() {
        let ui = Ui::plain(79);
        let paths: Vec<_> = (0..12)
            .map(|index| format!("GameData/planned-{index}.ndf"))
            .collect();
        for key in ["paths", "files", "restoreOriginals", "removeAdditions"] {
            let data = serde_json::json!({"summary":"Plan ready.","dryRun":true,key:paths,"protectedPaths":["private/identities"]});
            let compact = ui.report(&data, false);
            assert!(compact.contains(&paths[0]) && compact.contains(&paths[7]));
            assert!(!compact.contains(&paths[8]) && !compact.contains("private/identities"));
            assert!(compact.contains("--verbose"));
            assert!(ui.report(&data, true).contains(&paths[11]));
        }
        let data = serde_json::json!({"summary":"Plan ready.","dryRun":true,"outputs":[{"targetRelativePath":paths[0],"state":"present"},{"targetRelativePath":paths[1],"state":"absent"}]});
        let compact = ui.report(&data, false);
        assert!(compact.contains(&paths[0]) && compact.contains(&paths[1]));
    }

    #[test]
    fn compact_diagnostics_show_inline_source_excerpts_and_filter_suggestions() {
        let ui = Ui::plain(79);
        let located = Diagnostic::new(
            "NdfSyntaxError",
            "Expected a value.",
            "Add a value after '='.",
        )
        .at("GameData/A.ndf")
        .located("A is T(\n    X = \n)\n", 14);
        let compact = ui.error(&located, false);
        assert!(compact.contains("GameData/A.ndf:2"), "{compact}");
        assert!(compact.contains("2 |     X ="), "{compact}");
        assert!(compact.contains("^"), "{compact}");

        let typo = Diagnostic::new("CommandError", "Unknown filter.", "Check filters.").with(
            "unmatchedFilters",
            serde_json::json!([{"option":"--mod","value":"yms","availableIds":["ysm","wto"]}]),
        );
        let rendered = ui.error(&typo, false);
        assert!(rendered.contains("Did you mean"), "{rendered}");
        assert!(rendered.contains("'ysm'"), "{rendered}");
    }

    #[test]
    fn compact_diagnostics_are_bounded_and_failures_keep_a_location() {
        let ui = Ui::plain(79);
        let notices: Vec<_> = (0..8)
            .map(|index| serde_json::json!({"code":"E19","reason":format!("Issue {index}")}))
            .collect();
        let data = serde_json::json!({"summary":"Built 0 files.","notices":notices});
        let compact = ui.report(&data, false);
        assert_eq!(compact.matches("[E19]").count(), 5);
        assert!(compact.contains("+3 more"));
        assert!(compact.contains("8 errors") && compact.contains("[D]"));
        assert_eq!(ui.report(&data, true).matches("[E19]").count(), 8);
        let errors = [
            *Diagnostic::new("ConfigError", "Invalid option.", "Correct the option.")
                .at("a.yaml")
                .detail("Private excerpt"),
            *Diagnostic::new("ConfigError", "Invalid option.", "Correct the option.").at("b.yaml"),
        ];
        let compact = ui.errors(&errors, false);
        assert!(compact.contains("a.yaml") && compact.contains("Correct the option."));
        assert!(!compact.contains("b.yaml") && !compact.contains("Private excerpt"));
        assert!(compact.contains("+1 more"));
        let detailed = ui.errors(&errors, true);
        assert!(
            detailed.contains("a.yaml")
                && detailed.contains("b.yaml")
                && detailed.contains("Private excerpt")
        );
    }

    #[test]
    fn compact_reports_keep_explicitly_requested_results() {
        let ui = Ui::plain(79);
        let projects = serde_json::json!({"summary":"1 project and 1 patch selected.","projects":[{"id":"example","name":"Example project","priority":4,"generators":[{"id":"seed"}],"patches":[{"id":"patch","name":"Patch detail","generators":[{"id":"output"}]}]}]});
        let listed = ui.report(&projects, false);
        assert!(listed.contains("example  Example project (1 patch)"));
        assert!(listed.contains("--verbose"));
        assert!(!listed.contains("Priority"));
        for requested in ["patch", "Patch detail"] {
            assert!(listed.contains(requested), "{listed}");
        }
        assert!(!listed.contains("Generator:"));
        let detailed = ui.report(&projects, true);
        for requested in ["Generator: seed", "Generator: output"] {
            assert!(detailed.contains(requested), "{detailed}");
        }
        let conflict =
            Diagnostic::new("ConflictError", "Shared file.", "Include its contributors.")
                .at("GameData/shared.ndf")
                .with(
                    "contributors",
                    serde_json::json!([{"modId":"alpha","patchId":"health"},{"modId":"beta"}]),
                );
        let report = ui.error(&conflict, false);
        for required in ["GameData/shared.ndf", "alpha:health", "beta"] {
            assert!(report.contains(required), "{report}");
        }
        let structured_conflict = Diagnostic::new("ConflictError", "Overlap.", "Order mods.")
            .at("GameData/shared.ndf")
            .with(
                "contributors",
                serde_json::json!({"current":[{"modId":"alpha","patchId":"a"}],"incoming":[{"modId":"beta","patchId":"b"}]}),
            );
        let rendered = ui.error(&structured_conflict, false);
        assert!(rendered.contains("Current") && rendered.contains("alpha:a"));
        assert!(rendered.contains("Incoming") && rendered.contains("beta:b"));
    }

    #[test]
    fn input_frames_separate_prompts_and_clear_the_background() {
        let ui = Ui {
            rich: true,
            color: true,
            width: 79,
            height: 30,
        };
        assert!(
            ui.input_start("Command")
                .starts_with("\x1b[0m\n\x1b[30;46m")
        );
        assert_eq!(ui.paint("x", Tone::Accent), "\x1b[36mx\x1b[0m");
        assert_eq!(ui.paint("x", Tone::Highlight), "\x1b[30;46mx\x1b[0m");
        assert_eq!(ui.input_end(), "\x1b[0m\x1b[K");
        let plain = Ui { color: false, ..ui };
        assert_eq!(plain.input_start("Command"), "\n  Command: ");
        assert_eq!(plain.input_end(), "");
    }

    #[test]
    fn progress_renders_bar_timeline_and_resets_retries() {
        let ui = Ui::plain(64);
        let mut view = ProgressView::new(vec![
            "Check".into(),
            "Unvisited".into(),
            "Build".into(),
            "Save".into(),
        ]);
        view.update(ProgressEvent::Step(2));
        assert!(view.completed.contains(&0));
        assert!(!view.completed.contains(&1));
        view.update(ProgressEvent::Failed(2));
        view.update(ProgressEvent::Step(3));
        assert!(!view.completed.contains(&2));
        view.update(ProgressEvent::Detail("Writing preview".into()));
        let text = view.lines(&ui, Duration::from_secs(65), 0).join("\n");
        assert!(text.contains("[4/4]  Elapsed 01:05"), "{text}");
        assert!(text.contains("[ ] Unvisited"), "{text}");
        assert!(text.contains("[!] Build"), "{text}");
        assert!(text.contains("Writing preview"), "{text}");
        assert!(
            view.lines(&ui, Duration::from_secs(65), 0)
                .iter()
                .all(|line| display_width(line) <= ui.width)
        );
        view.update(ProgressEvent::Step(1));
        assert!(view.failed.is_empty());
        assert_eq!(view.completed, [0].into_iter().collect());
    }

    #[test]
    fn unicode_display_width_keeps_wrapping_and_shortening_within_bounds() {
        let ui = Ui::plain(36);
        let text = ui.label("Mod", "日本語の長い説明テキストとASCIIの混在テストです");
        assert!(
            text.lines().all(|line| display_width(line) <= ui.width),
            "{text}"
        );
        assert!(display_width(&shorten("日本語タイトルテスト", 10)) <= 10);
    }

    #[test]
    fn option_columns_align_across_groups() {
        let ui = Ui::plain(88);
        let preferences = ui.rows(
            &[("B", "projects", "all projects"), ("C", "scope", "normal")],
            Tone::Accent,
        );
        let lines: Vec<_> = preferences.lines().collect();
        assert_eq!(lines[0].find("all projects"), lines[1].find("normal"));
        assert!(lines[1].starts_with("  [C] scope"));
        let commands = [
            ("5", "list"),
            ("6", "explain"),
            ("7", "find"),
            ("8", "doctor"),
            ("9", "init"),
            ("A", "cleanup"),
        ];
        for width in [36, 44, 88] {
            let ui = Ui::plain(width);
            let actions = ui.actions(&commands);
            for (key, name) in commands {
                assert_eq!(actions.matches(&format!("[{key}]")).count(), 1);
                assert!(actions.contains(name));
            }
            assert!(
                actions
                    .lines()
                    .all(|line| line.starts_with("  ") && display_width(line) <= width)
            );
        }
    }

    #[test]
    fn responsive_menu_fits_standard_consoles_without_scrolling() {
        let make_sections = |counts: &[usize]| -> Vec<MenuSection> {
            let mut n = 0usize;
            counts
                .iter()
                .enumerate()
                .map(|(s, &count)| MenuSection {
                    title: format!("Section {s}"),
                    items: (0..count)
                        .map(|_| {
                            n += 1;
                            MenuItem {
                                key: "1",
                                name: "command",
                                description: "Apply mods to WARNO".into(),
                                tone: Tone::Muted,
                            }
                        })
                        .collect(),
                })
                .collect()
        };
        let ymb_sections = make_sections(&[4, 8, 4, 3]);
        let dev_sections = make_sections(&[2, 5, 2, 7]);
        for (width, height) in [(108, 30), (96, 28), (80, 25)] {
            let ui = Ui {
                rich: true,
                color: false,
                width,
                height,
            };
            let expected_full_width = 2 + ui.content_width();
            let header = ui.card(
                "Yokaiste's Mod Builder 2.1.0",
                &[
                    ("WARNO mod", "D:/WARNO/Mods/YSM".into()),
                    ("Selection", "1 project · 11 patches · 96 files".into()),
                    ("Next", "Build a preview or sync to WARNO".into()),
                ],
                Tone::Accent,
            );
            // Every border line in card() and every full-width rule() must align identically.
            for card_line in header.lines() {
                assert_eq!(
                    display_width(card_line),
                    expected_full_width,
                    "Card line width mismatch at {width}x{height}: {card_line:?}"
                );
            }
            for title in ["Build", "Build & play", "Preferences", "Maintain"] {
                let rule = ui.rule(title);
                assert_eq!(
                    display_width(rule.trim_end_matches('\n')),
                    expected_full_width,
                    "Rule '{title}' must span full width at {width}x{height}: {rule:?}"
                );
            }
            assert_eq!(
                display_width(ui.divider().trim_end_matches('\n')),
                expected_full_width
            );
            for sections in [&ymb_sections, &dev_sections] {
                let layout = prompt::layout_menu(&ui, &header, sections, 0);
                assert!(
                    layout.columns >= 2,
                    "Expected multi-column layout at {width}x{height}"
                );
                assert!(
                    layout.lines.len() <= height,
                    "Menu overflowed {width}x{height}: {} lines",
                    layout.lines.len()
                );
                assert!(
                    !layout.lines.iter().any(|l| l.contains("more below")),
                    "Main menu should fit without scrolling at {width}x{height}:\n{}",
                    layout.lines.join("\n")
                );
                if width >= 96 {
                    assert!(
                        !layout.lines.iter().any(|l| l.contains("...")),
                        "Descriptions should not truncate at {width}x{height}:\n{}",
                        layout.lines.join("\n")
                    );
                }
                assert!(
                    layout.lines.iter().any(|l| l.contains("Type command")),
                    "Footer must prominently display command input cue:\n{}",
                    layout.lines.join("\n")
                );
            }
        }
        // Extreme short terminal still never exceeds terminal height.
        let tiny = Ui {
            rich: true,
            color: false,
            width: 80,
            height: 16,
        };
        let layout = prompt::layout_menu(&tiny, "Header", &ymb_sections, 10);
        assert!(layout.lines.len() <= 16);
    }

    #[test]
    fn real_ymb_and_dev_menus_align_full_width_without_truncating_descriptions() {
        let ymb_json: serde_json::Value =
            serde_json::from_str(include_str!("../../../../resources/messages/en/ymb.json"))
                .unwrap();
        let dev_json: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../resources/messages/en/development.json"
        ))
        .unwrap();
        let ymb_desc = |k: &str| ymb_json["menu"]["shared"][k].as_str().unwrap().to_owned();
        let dev_desc = |k: &str| dev_json["dev"]["shared"][k].as_str().unwrap().to_owned();

        let ymb_sections = vec![
            MenuSection {
                title: "Build & play".into(),
                items: vec![
                    MenuItem {
                        key: "1",
                        name: "build",
                        description: ymb_desc("save_a_fresh_preview_for_review"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "2",
                        name: "sync",
                        description: ymb_desc("build_and_apply_this_selection_to_warno"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "3",
                        name: "validate",
                        description: ymb_desc("check_this_selection_without_saving_output"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "4",
                        name: "recover",
                        description: ymb_desc("restore_whole_files_from_saved_originals"),
                        tone: Tone::Muted,
                    },
                ],
            },
            MenuSection {
                title: "Tools".into(),
                items: vec![
                    MenuItem {
                        key: "5",
                        name: "list",
                        description: ymb_desc("show_selected_projects_and_patches"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "6",
                        name: "explain",
                        description: ymb_desc("show_why_each_patch_is_included_or"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "7",
                        name: "find",
                        description: ymb_desc("search_game_objects_by_name_type_or"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "8",
                        name: "doctor",
                        description: ymb_desc("check_installation_and_recovery_records"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "9",
                        name: "init",
                        description: ymb_desc("create_a_starter_mod_project"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "A",
                        name: "cleanup",
                        description: ymb_desc("remove_build_work_and_disposable_caches"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "F",
                        name: "release",
                        description: ymb_desc("prepare_project_archives_and_deploy_installers"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "R",
                        name: "install-rust",
                        description:
                            ymb_json["common"]["shared"]["rust_is_required_for_some_actions"]
                                .as_str()
                                .unwrap()
                                .to_owned(),
                        tone: Tone::Muted,
                    },
                ],
            },
            MenuSection {
                title: "Preferences".into(),
                items: vec![
                    MenuItem {
                        key: "B",
                        name: "projects",
                        description: "all projects".into(),
                        tone: Tone::Accent,
                    },
                    MenuItem {
                        key: "C",
                        name: "scope",
                        description: "normal".into(),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "D",
                        name: "details",
                        description: "off".into(),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "T",
                        name: "dry-run",
                        description: "off".into(),
                        tone: Tone::Muted,
                    },
                ],
            },
            MenuSection {
                title: "More".into(),
                items: vec![
                    MenuItem {
                        key: "E",
                        name: "settings",
                        description: ymb_desc("show_settings_files_and_storage_paths"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "H",
                        name: "help",
                        description: ymb_desc("read_the_workflow_and_command_guide"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "0",
                        name: "exit",
                        description: ymb_desc("close_ymb"),
                        tone: Tone::Muted,
                    },
                ],
            },
        ];

        let dev_sections = vec![
            MenuSection {
                title: "Build".into(),
                items: vec![
                    MenuItem {
                        key: "1",
                        name: "run",
                        description: dev_desc("open_the_ymb_menu_from_source"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "2",
                        name: "build",
                        description: dev_desc("build_only_the_optimized_dist_ymb_exe"),
                        tone: Tone::Muted,
                    },
                ],
            },
            MenuSection {
                title: "Check".into(),
                items: vec![
                    MenuItem {
                        key: "3",
                        name: "check",
                        description: dev_desc("check_rust_types_in_the_builder"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "4",
                        name: "test",
                        description: dev_desc("run_builder_tests"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "5",
                        name: "lint",
                        description: dev_desc("run_clippy_with_warnings_treated_as_errors"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "6",
                        name: "format",
                        description: dev_desc("format_rust_source"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "7",
                        name: "fix",
                        description: dev_desc("format_cargo_clippy_fix"),
                        tone: Tone::Muted,
                    },
                ],
            },
            MenuSection {
                title: "Release".into(),
                items: vec![
                    MenuItem {
                        key: "8",
                        name: "release",
                        description: dev_desc("prepare_and_verify_the_full_ymb_archive"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "9",
                        name: "verify",
                        description: dev_desc("verify_the_portable_builder_archive"),
                        tone: Tone::Muted,
                    },
                ],
            },
            MenuSection {
                title: "Maintain".into(),
                items: vec![
                    MenuItem {
                        key: "A",
                        name: "update",
                        description: dev_desc("engine_deps_check"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "B",
                        name: "engine",
                        description: dev_desc("update_the_stable_rust_compiler_and_tools"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "C",
                        name: "deps",
                        description: dev_desc("update_cargo_dependencies_within_their_constraints"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "D",
                        name: "pull",
                        description: dev_desc("pull_this_checkout_with_git_pull_ff"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "E",
                        name: "clean",
                        description: dev_desc("cargo_xtask_clean_cargo_clean"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "F",
                        name: "help",
                        description: dev_desc("read_the_development_command_guide"),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "0",
                        name: "exit",
                        description: dev_desc("close_this_menu"),
                        tone: Tone::Muted,
                    },
                ],
            },
        ];

        for (width, height) in [(107, 30), (95, 28)] {
            let ui = Ui {
                rich: true,
                color: false,
                width,
                height,
            };
            let full_w = 2 + ui.content_width();
            for (label, header, sections) in [
                (
                    "YMB",
                    ui.card(
                        "Yokaiste's Mod Builder 2.1.0",
                        &[
                            (
                                "WARNO mod",
                                "D:/SteamLibrary/steamapps/common/WARNO/Mods/YSM".into(),
                            ),
                            (
                                "Selection",
                                "2 projects · 34 patches  ·  96 tracked files · preview ready"
                                    .into(),
                            ),
                            (
                                "Next",
                                "Preview ready — run sync to apply, then run GenerateMod.bat."
                                    .into(),
                            ),
                        ],
                        Tone::Accent,
                    ),
                    &ymb_sections,
                ),
                (
                    "Dev.bat",
                    ui.card(
                        "YMB development",
                        &[(
                            "Folder",
                            "D:/SteamLibrary/steamapps/common/WARNO/Mods/YSM/YMB  ·  dist/".into(),
                        )],
                        Tone::Accent,
                    ),
                    &dev_sections,
                ),
            ] {
                let layout = prompt::layout_menu(&ui, &header, sections, 0);
                let rendered = layout.lines.join("\n");
                assert!(
                    layout.lines.len() <= height,
                    "{label} overflowed {width}x{height} ({} lines):\n{rendered}",
                    layout.lines.len()
                );
                assert!(
                    !rendered.contains("..."),
                    "{label} truncated text at {width}x{height}:\n{rendered}"
                );
                assert!(
                    !rendered.contains("more below"),
                    "{label} needed scrolling at {width}x{height}:\n{rendered}"
                );
                // Every card border, section rule, divider, and footer keybar aligns identically.
                for line in &layout.lines {
                    let trimmed = line.trim();
                    if trimmed.starts_with('╭')
                        || trimmed.starts_with('╰')
                        || trimmed.starts_with('│')
                        || trimmed.ends_with("──")
                        || trimmed.contains("Type command")
                    {
                        assert_eq!(
                            display_width(line),
                            full_w,
                            "{label} misaligned line at {width}x{height} (expected {full_w}, got {}):\n{line}",
                            display_width(line)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn help_and_plain_reports_stay_clean() {
        let help =
            help("Options:\n      --json  JSON\n\n  --mod <ID>  Project\n  -h, --help  Help\n");
        assert!(!help.contains("JSON\n\n"));
        let ui = Ui::plain(72);
        let error = Diagnostic::new("TestError", "Bad \x1b[31minput", "Correct the input.")
            .at("config/test.yaml");
        let rendered = ui.error(&error, false);
        assert!(rendered.contains("config/test.yaml") && rendered.contains("Correct the input."));
        assert!(!rendered.contains('\x1b'));
        assert_eq!(clean(r"\\?\D:\YMB"), r"D:\YMB");
        assert_eq!(clean(r"\\?\UNC\server\YMB"), r"\\server\YMB");
        assert_eq!(size(1024 * 1024 * 1024), "1.0 GiB");
    }

    #[test]
    fn clip_viewport_never_exceeds_budget_and_keeps_focus_visible() {
        let ui = Ui::plain(80);
        for len in 0..=20 {
            let body: Vec<String> = (0..len).map(|i| format!("row-{i}")).collect();
            for budget in 0..=12 {
                for focus in 0..len.max(1) {
                    let out = prompt::clip_viewport(&ui, &body, focus, budget);
                    assert!(
                        out.len() <= budget,
                        "len={len} budget={budget} focus={focus} produced {} lines",
                        out.len()
                    );
                    if budget > 0 && len > 0 {
                        let expected = format!("row-{}", focus.min(len - 1));
                        assert!(
                            out.iter().any(|l| l == &expected),
                            "missing {expected} for len={len} budget={budget} focus={focus}: {out:?}"
                        );
                    }
                }
            }
        }
    }
}
