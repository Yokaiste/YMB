use serde_json::Value;
use std::fmt::Write as _;

use super::{
    diagnostics::file_bytes,
    theme::{Tone, Ui, clean, size},
};

impl Ui {
    pub fn report(&self, data: &Value, verbose: bool) -> String {
        let mut groups = crate::diagnostics::data(data);
        let summary = groups.as_object_mut().unwrap().remove("I1");
        let dry_run = data["dryRun"] == true;
        if !verbose {
            groups.as_object_mut().unwrap().retain(|code, _| {
                code != "I4" && (dry_run || !matches!(code.as_str(), "I10" | "I11"))
            });
        }
        let mut out = self.messages(
            &groups,
            verbose,
            if verbose {
                usize::MAX
            } else if dry_run {
                8
            } else {
                1
            },
        );
        let mut next = None;
        if let Some(releases) = data["releases"].as_array() {
            for release in releases {
                out.push_str(
                    &self.rule(
                        release["modId"]
                            .as_str()
                            .unwrap_or(crate::messages::text("ui.report.release")),
                    ),
                );
                if let Some(path) = release["archive"].as_str() {
                    out.push_str(&self.label(crate::messages::text("ui.report.archive"), path));
                }
                if let Some(path) = release["deploy"].as_str() {
                    out.push_str(&self.label(crate::messages::text("ui.report.deploy"), path));
                }
                if let Some(reason) = release["deploySkippedReason"].as_str() {
                    out.push_str(&self.label(
                        crate::messages::text("ui.report.deploy"),
                        &crate::messages::format("ui.report.skipped_reason", &[("REASON", reason)]),
                    ));
                }
            }
        }
        if let Some(generators) = data["generators"]
            .as_array()
            .filter(|items| !items.is_empty())
        {
            out.push_str(&self.rule(crate::messages::text("ui.report.generators")));
            for item in generators {
                let status = if item["managed"] != true {
                    crate::messages::text("ui.report.generator_standalone")
                } else if item["updated"] == true {
                    if dry_run {
                        crate::messages::text("ui.report.generator_would_update")
                    } else {
                        crate::messages::text("ui.report.generator_updated")
                    }
                } else {
                    crate::messages::text("ui.report.generator_current")
                };
                out.push_str(&self.label(
                    item["modId"].as_str().unwrap_or(""),
                    &format!("{} ({status})", item["manifest"].as_str().unwrap_or("")),
                ));
            }
        }
        if let Some(outputs) = data["outputs"].as_array() {
            if verbose {
                let bytes = outputs.iter().filter_map(file_bytes).sum();
                let tests = data["tests"].as_array().map_or(0, Vec::len);
                out.push_str(&self.label(
                    crate::messages::text("ui.report.prepared"),
                    &crate::messages::format(
                        "ui.report.arg0_files_arg1_tests_checks",
                        &[
                            ("ARG0", outputs.len().to_string()),
                            ("ARG1", size(bytes)),
                            ("TESTS", tests.to_string()),
                        ],
                    ),
                ));
            }
            if data["previewPublished"] == true
                && let Some(path) = data["previewPath"].as_str()
            {
                out.push_str(&self.label(crate::messages::text("common.shared.preview"), path));
            }
            next = Some(
                if groups
                    .as_object()
                    .unwrap()
                    .values()
                    .any(|group| group["severity"] == "error")
                {
                    if data["applied"] == true {
                        crate::messages::text(
                            "ui.report.review_the_reported_issues_before_running_generatemod",
                        )
                    } else if data["previewPublished"] == true {
                        crate::messages::text(
                            "ui.report.review_the_reported_issues_and_preview_before",
                        )
                    } else {
                        crate::messages::text(
                            "ui.report.review_the_reported_issues_before_building_a",
                        )
                    }
                } else if data["applied"] == true {
                    crate::messages::text("ui.report.run_generatemod_bat_then_enable_the_mod")
                } else if data["previewPublished"] == true {
                    crate::messages::text("ui.report.review_the_preview_then_run_sync_to")
                } else if data["restoreOriginals"].is_array() {
                    crate::messages::text("ui.report.review_the_plan_then_run_sync")
                } else {
                    crate::messages::text("ui.report.run_build_to_save_a_preview_of")
                },
            );
        }
        if let Some(projects) = data["projects"].as_array()
            && !projects.is_empty()
            && (verbose || !data["explanations"].is_array())
        {
            out.push_str(&self.rule(crate::messages::text("common.shared.projects")));
            for project in projects {
                let patches = project["patches"].as_array().map_or(0, Vec::len);
                out.push_str(&self.block(
                    "  ",
                    &crate::messages::quantity(
                        "ui.report.project_patches",
                        patches,
                        &[
                            ("ID", project["id"].as_str().unwrap_or("").to_string()),
                            ("NAME", project["name"].as_str().unwrap_or("").to_string()),
                        ],
                    ),
                    Tone::Strong,
                ));
                if verbose {
                    out.push_str(&self.label(
                        crate::messages::text("ui.report.priority"),
                        &project["priority"].to_string(),
                    ));
                    out.push_str(&self.generators(&project["generators"], "    "));
                }
                if let Some(patches) = project["patches"].as_array() {
                    for patch in patches {
                        out.push_str(&self.block(
                            "    ",
                            &format!(
                                "{}  {}",
                                patch["id"].as_str().unwrap_or(""),
                                patch["name"].as_str().unwrap_or("")
                            ),
                            Tone::Muted,
                        ));
                        if verbose {
                            out.push_str(&self.generators(&patch["generators"], "      "));
                        }
                    }
                }
            }
        }
        if let Some(matches) = data["matches"].as_array().filter(|items| !items.is_empty()) {
            out.push_str(&self.rule(crate::messages::text("ui.report.matches")));
            for item in matches {
                let _ = writeln!(
                    out,
                    "  {}  {}",
                    self.paint(
                        item["name"]
                            .as_str()
                            .unwrap_or(crate::messages::text("ui.report.unnamed")),
                        Tone::Accent
                    ),
                    clean(item["type"].as_str().unwrap_or(""))
                );
                let _ = writeln!(
                    out,
                    "    {}:{}",
                    clean(item["file"].as_str().unwrap_or("")),
                    item["line"]
                );
            }
        }
        if let Some(items) = data["explanations"]
            .as_array()
            .filter(|items| !items.is_empty())
        {
            out.push_str(&self.rule(crate::messages::text("common.shared.selection")));
            for item in items {
                let included = item["included"] == true;
                let tag = self.paint(
                    if included {
                        crate::messages::text("ui.report.use")
                    } else {
                        crate::messages::text("ui.report.skip")
                    },
                    if included { Tone::Good } else { Tone::Muted },
                );
                let _ = writeln!(
                    out,
                    "  {tag}  {}:{}",
                    clean(item["modId"].as_str().unwrap_or("")),
                    clean(item["patchId"].as_str().unwrap_or(""))
                );
                if let Some(reasons) = item["reasons"].as_array() {
                    for reason in reasons {
                        if let Some(reason) = reason.as_str() {
                            let _ = writeln!(out, "        {}", clean(reason));
                        }
                    }
                }
            }
        }
        if data.get("trackedFiles").is_some() {
            let mut card_rows = Vec::new();
            for (key, label) in [
                (
                    "builderRoot",
                    crate::messages::text("common.shared.builder"),
                ),
                ("gameRoot", crate::messages::text("common.shared.warno_mod")),
                (
                    "configPath",
                    crate::messages::text("common.shared.settings"),
                ),
                (
                    "localConfigPath",
                    crate::messages::text("common.shared.overrides"),
                ),
                ("workRoot", crate::messages::text("ui.report.build_work")),
                ("cacheRoot", crate::messages::text("common.shared.cache")),
                ("recoveryRoot", crate::messages::text("ui.report.recovery")),
            ] {
                if !verbose && key != "gameRoot" {
                    continue;
                }
                if let Some(value) = data[key].as_str() {
                    card_rows.push((label, value.to_owned()));
                }
            }
            card_rows.push((
                crate::messages::text("ui.report.operation"),
                if data["operationLock"] == true {
                    crate::messages::text("ui.report.a_command_holds_the_operation_lock")
                } else {
                    crate::messages::text("ui.report.ready")
                }
                .to_owned(),
            ));
            card_rows.push((
                crate::messages::text("ui.report.recovery"),
                if data["pendingTransaction"] == true {
                    crate::messages::text("ui.report.an_interrupted_operation_needs_recovery")
                } else {
                    crate::messages::text("ui.report.no_pending_operation")
                }
                .to_owned(),
            ));
            let border = if data["pendingTransaction"] == true || data["operationLock"] == true {
                Tone::Warn
            } else {
                Tone::Accent
            };
            out.push_str(&self.card(
                crate::messages::text("ui.report.installation"),
                &card_rows,
                border,
            ));
            if let Some(files) = data["trackedFiles"].as_object() {
                let mut groups = std::collections::BTreeMap::<&str, Vec<&str>>::new();
                for (path, state) in files {
                    groups
                        .entry(state.as_str().unwrap_or("unknown"))
                        .or_default()
                        .push(path);
                }
                for (state, files) in groups {
                    out.push_str(&self.label(
                        state,
                        &crate::messages::format(
                            "ui.report.arg0_files",
                            &[("ARG0", files.len().to_string())],
                        ),
                    ));
                    if verbose {
                        for path in files {
                            let _ = writeln!(out, "    {}", clean(path));
                            out.push_str(&self.contributors(&data["trackedContributors"][path]));
                        }
                    }
                }
            }
        }
        let has_partitioned_recovery =
            data["restoreOriginals"].is_array() || data["removeAdditions"].is_array();
        for (key, label) in [
            (
                "paths",
                crate::messages::text("ui.report.files_and_folders"),
            ),
            (
                "files",
                crate::messages::text("ui.report.files_and_folders"),
            ),
            ("protectedPaths", crate::messages::text("ui.report.kept")),
            (
                "restoreOriginals",
                crate::messages::text("ui.report.restore_originals"),
            ),
            (
                "removeAdditions",
                crate::messages::text("ui.report.remove_additions"),
            ),
        ] {
            if key == "files" && has_partitioned_recovery {
                continue;
            }
            if let Some(paths) = data[key].as_array().filter(|paths| !paths.is_empty()) {
                if !verbose && (!dry_run || key == "protectedPaths") {
                    if key == "protectedPaths" {
                        out.push_str(&self.label(
                            crate::messages::text("ui.report.kept"),
                            &crate::messages::quantity(
                                "ui.report.protected_paths",
                                paths.len(),
                                &[],
                            ),
                        ));
                    }
                    continue;
                }
                out.push_str(&self.rule(label));
                let limit = if verbose { usize::MAX } else { 8 };
                for path in paths.iter().take(limit) {
                    if let Some(path) = path.as_str() {
                        out.push_str(&self.block("  ", path, Tone::Muted));
                    }
                }
                if paths.len() > limit {
                    out.push_str(&self.label(
                        crate::messages::text("common.shared.details"),
                        &crate::messages::quantity(
                            "ui.report.more_paths",
                            paths.len() - limit,
                            &[],
                        ),
                    ));
                }
            }
        }
        if let Some(path) = data["projectPath"].as_str() {
            out.push_str(&self.label(crate::messages::text("ui.report.project"), path));
        }
        if verbose && let Some(metrics) = data["metrics"].as_object() {
            out.push_str(&self.rule(crate::messages::text("ui.report.build_metrics")));
            for (key, value) in metrics {
                out.push_str(&self.label(key, &value.to_string()));
            }
        }
        if let Some(summary) = summary {
            out.push_str(&self.messages(&serde_json::json!({"I1":summary}), verbose, 0));
            if data["applied"] == true
                && let Some(changed) = data["changedFiles"].as_u64()
            {
                out.push_str(&self.label(
                    crate::messages::text("ui.report.changes"),
                    &crate::messages::quantity("ui.report.changed_files", changed as usize, &[]),
                ));
            }
            if !verbose
                && let Some(tests) = data["tests"].as_array().filter(|tests| !tests.is_empty())
            {
                out.push_str(&self.label(
                    crate::messages::text("ui.report.checks"),
                    &tests.len().to_string(),
                ));
            }
            out.push_str(&self.findings(&groups, verbose));
        }
        if let Some(next) = next {
            out.push_str(&self.label(crate::messages::text("common.shared.next"), next));
        }
        if !verbose
            && (["outputs", "projects", "files", "paths", "protectedPaths"]
                .iter()
                .any(|key| data[*key].as_array().is_some_and(|items| !items.is_empty()))
                || data["trackedFiles"].is_object()
                || groups.as_object().unwrap().values().any(|group| {
                    group["severity"] != "info"
                        || group["count"].as_u64().is_some_and(|count| count > 1)
                }))
        {
            out.push_str(&self.label(
                crate::messages::text("common.shared.details"),
                crate::messages::text("common.shared.details_hint"),
            ));
        }
        out
    }

    fn generators(&self, generators: &Value, prefix: &str) -> String {
        let mut out = String::new();
        if let Some(generators) = generators.as_array() {
            for generator in generators {
                out.push_str(&self.block(
                    prefix,
                    &crate::messages::format(
                        if generator["enabled"] == false {
                            "ui.generators.disabled"
                        } else {
                            "ui.generators.enabled"
                        },
                        &[("ID", generator["id"].as_str().unwrap_or(""))],
                    ),
                    Tone::Muted,
                ));
            }
        }
        out
    }
}
