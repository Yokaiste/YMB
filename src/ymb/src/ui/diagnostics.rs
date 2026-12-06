use serde_json::Value;
use std::fmt::Write as _;
use ymb_core::Diagnostic;

use super::theme::{Tone, Ui, clean, size};

pub(crate) fn file_bytes(output: &Value) -> Option<u64> {
    output["fileBytes"]
        .as_u64()
        .or_else(|| output["bytes"].as_u64())
}

impl Ui {
    pub fn errors(&self, errors: &[Diagnostic], verbose: bool) -> String {
        let groups = crate::diagnostics::errors(errors);
        let mut out = self.messages(&groups, verbose, if verbose { usize::MAX } else { 1 });
        out.push_str(&self.findings(&groups, verbose));
        if !verbose
            && groups
                .as_object()
                .unwrap()
                .values()
                .any(|group| group["severity"] == "error")
        {
            out.push_str(&self.label(
                crate::messages::text("common.shared.details"),
                crate::messages::text("common.shared.details_hint"),
            ));
        }
        out
    }

    pub fn error(&self, error: &Diagnostic, verbose: bool) -> String {
        self.errors(std::slice::from_ref(error), verbose)
    }

    pub(crate) fn contributors(&self, contributors: &Value) -> String {
        let format_list = |items: &[Value]| -> String {
            items
                .iter()
                .map(|owner| {
                    let id = owner["modId"].as_str().unwrap_or("");
                    owner["patchId"]
                        .as_str()
                        .map_or_else(|| id.to_owned(), |patch| format!("{id}:{patch}"))
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        if let Some(items) = contributors.as_array().filter(|items| !items.is_empty()) {
            return self.label(
                crate::messages::text("ui.messages.contributors"),
                &format_list(items),
            );
        }
        if let Some(map) = contributors.as_object() {
            let mut out = String::new();
            for (key, label_key) in [
                ("current", "ui.messages.current"),
                ("incoming", "ui.messages.incoming"),
            ] {
                if let Some(items) = map
                    .get(key)
                    .and_then(Value::as_array)
                    .filter(|i| !i.is_empty())
                {
                    out.push_str(
                        &self.label(crate::messages::text(label_key), &format_list(items)),
                    );
                }
            }
            return out;
        }
        String::new()
    }

    pub(crate) fn findings(&self, groups: &Value, verbose: bool) -> String {
        let parts = ["error", "warning"]
            .into_iter()
            .filter_map(|severity| {
                let count = groups
                    .as_object()
                    .unwrap()
                    .values()
                    .filter(|group| group["severity"] == severity)
                    .filter_map(|group| group["count"].as_u64())
                    .sum::<u64>();
                (verbose || count != 0).then(|| {
                    crate::messages::quantity(
                        if severity == "error" {
                            "ui.findings.errors"
                        } else {
                            "ui.findings.warnings"
                        },
                        count as usize,
                        &[],
                    )
                })
            })
            .collect::<Vec<_>>();
        if parts.is_empty() {
            String::new()
        } else {
            self.label(
                crate::messages::text("ui.findings.findings"),
                &parts.join(" / "),
            )
        }
    }

    pub(crate) fn messages(&self, groups: &Value, verbose: bool, target_limit: usize) -> String {
        let mut out = String::new();
        let Some(groups) = groups.as_object() else {
            return out;
        };
        let total_messages: usize = ["error", "warning", "info"]
            .into_iter()
            .flat_map(|severity| {
                groups
                    .values()
                    .filter(move |group| group["severity"] == severity)
                    .filter_map(|group| group["messages"].as_array().map(Vec::len))
            })
            .sum();
        let mut shown = 0usize;
        for (severity, tone) in [
            ("error", Tone::Bad),
            ("warning", Tone::Warn),
            ("info", Tone::Muted),
        ] {
            for (code, group) in groups
                .iter()
                .filter(|(_, group)| group["severity"] == severity)
            {
                for message in group["messages"].as_array().unwrap() {
                    if !verbose && shown == 5 {
                        let remaining = total_messages.saturating_sub(shown);
                        if remaining > 0 {
                            out.push_str(&self.block(
                                "  ",
                                &crate::messages::quantity(
                                    "ui.messages.more_items",
                                    remaining,
                                    &[],
                                ),
                                Tone::Muted,
                            ));
                        }
                        return out;
                    }
                    shown += 1;
                    let heading_tone = if code == "I1" { Tone::Good } else { tone };
                    let text = message["message"].as_str().unwrap_or("");
                    let count = message["count"].as_u64().unwrap_or(1);
                    let heading = if count > 1 {
                        crate::messages::format(
                            "ui.messages.text_count_occurrences",
                            &[("TEXT", text.to_string()), ("COUNT", count.to_string())],
                        )
                    } else {
                        text.to_owned()
                    };
                    out.push('\n');
                    out.push_str(&self.block(&format!("  [{code}] "), &heading, heading_tone));
                    let targets = message["targets"].as_array().unwrap();
                    for target in targets.iter().take(target_limit) {
                        if !verbose {
                            let source = target["patchConfigPath"]
                                .as_str()
                                .or_else(|| target["path"].as_str());
                            let line = if target["patchConfigPath"].is_string() {
                                target["operationLine"].as_u64()
                            } else {
                                target["line"].as_u64()
                            };
                            if let Some(source) = source {
                                let line = line.map_or(String::new(), |line| format!(":{line}"));
                                out.push_str(&self.block(
                                    "    ",
                                    &format!("{source}{line}"),
                                    Tone::Muted,
                                ));
                            } else if let Some(owner) = target["modName"]
                                .as_str()
                                .or_else(|| target["modId"].as_str())
                            {
                                let feature = target["patchId"].as_str().map_or_else(
                                    || owner.to_owned(),
                                    |patch| format!("{owner}: {patch}"),
                                );
                                out.push_str(&self.block("    ", &feature, Tone::Muted));
                            }
                            out.push_str(&self.contributors(&target["contributors"]));
                        } else {
                            let mut parts = Vec::new();
                            if let Some(path) = target["path"].as_str() {
                                let mut path = clean(path);
                                for key in ["line", "column"] {
                                    if let Some(number) = target[key].as_u64() {
                                        let _ = write!(path, ":{number}");
                                    }
                                }
                                parts.push(path);
                            }
                            let selector = &target["selector"];
                            if let Some(value) = selector["value"].as_str() {
                                parts.push(clean(value));
                            } else if let Some(value) = selector["where"].as_object() {
                                parts.push(clean(&serde_json::to_string(value).unwrap()));
                            }
                            let owners = ["modId", "patchId", "generatorId"]
                                .iter()
                                .filter_map(|key| target[*key].as_str())
                                .collect::<Vec<_>>();
                            if !owners.is_empty() {
                                parts.push(owners.join(":"));
                            }
                            if let Some(index) = target["operationIndex"].as_u64() {
                                parts.push(crate::messages::format(
                                    "ui.messages.operation_arg0",
                                    &[("ARG0", (index + 1).to_string())],
                                ));
                            }
                            if let Some(option) = target["filter"]["option"].as_str() {
                                parts.push(format!(
                                    "{option} {}",
                                    clean(target["filter"]["value"].as_str().unwrap_or(""))
                                ));
                            }
                            if let Some(cache) = target["cacheRoot"].as_str() {
                                parts.push(clean(cache));
                            }
                            if let Some(bytes) = file_bytes(target) {
                                parts.push(size(bytes));
                            }
                            if !parts.is_empty() {
                                out.push_str(&self.block(
                                    "    - ",
                                    &parts.join(" / "),
                                    Tone::Strong,
                                ));
                            }
                            if let Some(source) = target["patchConfigPath"].as_str() {
                                let line = target["operationLine"]
                                    .as_u64()
                                    .map_or(String::new(), |n| format!(":{n}"));
                                out.push_str(&self.block(
                                    "      ",
                                    &format!("{}{line}", clean(source)),
                                    Tone::Muted,
                                ));
                            }
                        }
                        // Always show inline source snippets (with ^ caret) so users can see the exact bad line!
                        if let Some(excerpt) = target["excerpt"].as_str() {
                            out.push_str(&self.render_excerpt(excerpt, tone));
                        }
                        // Fuzzy "Did you mean ...?" hints for unmatched --mod / --patch filters.
                        out.push_str(&self.render_filter_hints(target));
                        for (key, label) in [
                            ("cause", crate::messages::text("ui.messages.cause")),
                            ("expected", crate::messages::text("ui.messages.intentional")),
                            (
                                "conflictPreviewPath",
                                crate::messages::text("ui.messages.compare"),
                            ),
                        ] {
                            let value = target[key].as_str().or_else(|| {
                                (key == "cause")
                                    .then(|| target[key]["reason"].as_str())
                                    .flatten()
                            });
                            if let Some(value) = value {
                                out.push_str(&self.label(label, value));
                            }
                        }
                        if verbose && let Some(details) = target["details"].as_array() {
                            for detail in details.iter().filter_map(Value::as_str) {
                                for line in detail.lines() {
                                    out.push_str(&self.block("      ", line, Tone::Muted));
                                }
                            }
                        }
                    }
                    if !verbose && target_limit > 0 && targets.len() > target_limit {
                        let extra = targets.len() - target_limit;
                        out.push_str(&self.block(
                            "    ",
                            &crate::messages::quantity("ui.messages.more_items", extra, &[]),
                            Tone::Muted,
                        ));
                    }
                    if !verbose && target_limit == 0 {
                        continue;
                    }
                    for suggestion in message["suggestions"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter_map(Value::as_str)
                        .take(if verbose { usize::MAX } else { 1 })
                    {
                        out.push_str(&self.label(
                            if severity == "error" {
                                crate::messages::text("ui.messages.fix")
                            } else {
                                crate::messages::text("ui.messages.review")
                            },
                            suggestion,
                        ));
                    }
                }
            }
        }
        out
    }

    fn render_excerpt(&self, excerpt: &str, tone: Tone) -> String {
        let mut out = String::new();
        for line in excerpt.lines() {
            let is_caret = line.trim_end().ends_with('^')
                && line
                    .split_once('|')
                    .is_some_and(|(gutter, rest)| gutter.trim().is_empty() && rest.trim() == "^");
            let line_tone = if is_caret { tone } else { Tone::Strong };
            // Render excerpt and caret lines without whitespace-trimming word wrap so the `^`
            // indicator always stays aligned beneath its offending column.
            let text = super::theme::clean(line);
            out.push_str(&format!("    {}\n", self.paint(&text, line_tone)));
        }
        out
    }

    fn render_filter_hints(&self, target: &Value) -> String {
        let mut items: Vec<&Value> = Vec::new();
        if let Some(filters) = target["unmatchedFilters"].as_array() {
            items.extend(filters.iter());
        } else if target["filter"].is_object() {
            items.push(&target["filter"]);
        }
        let mut suggestions = Vec::new();
        for filter in items {
            let Some(query) = filter["value"].as_str() else {
                continue;
            };
            let Some(available) = filter["availableIds"].as_array() else {
                continue;
            };
            let candidates: Vec<&str> = available.iter().filter_map(Value::as_str).collect();
            let ranked = crate::arguments::fuzzy_matches(query, &candidates, 2, 0.45, true);
            for name in ranked.into_iter().take(3) {
                if !suggestions.contains(&name) {
                    suggestions.push(name);
                }
            }
        }
        if suggestions.is_empty() {
            return String::new();
        }
        self.label(
            crate::messages::text("ui.messages.did_you_mean"),
            &suggestions
                .iter()
                .map(|s| format!("'{s}'"))
                .collect::<Vec<_>>()
                .join(", "),
        )
    }
}
