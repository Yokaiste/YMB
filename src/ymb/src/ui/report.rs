use std::{collections::BTreeMap, fmt::Write as _, time::Duration};

use serde_json::Value;
use ymb_sdk::{Diagnostic, t};

use super::{Tone, Ui, clean, count, elapsed, size};

fn file_bytes(output: &Value) -> Option<u64> {
    output["fileBytes"]
        .as_u64()
        .or_else(|| output["bytes"].as_u64())
}

fn title_case(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn humanize_camel(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 6);
    for (i, ch) in key.chars().enumerate() {
        if i == 0 {
            for up in ch.to_uppercase() {
                out.push(up);
            }
        } else if ch.is_uppercase() {
            out.push(' ');
            for lo in ch.to_lowercase() {
                out.push(lo);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn format_summary_with_elapsed(summary: &str, duration: Option<Duration>) -> String {
    let text = clean(summary);
    let Some(dur) = duration else {
        return text;
    };
    let dur_str = elapsed(dur);
    if let Some(stem) = text.strip_suffix('.') {
        format!("{stem} ({dur_str}).")
    } else {
        format!("{text} ({dur_str})")
    }
}

impl Ui {
    pub fn report(&self, data: &Value, verbose: bool) -> String {
        self.report_with(data, verbose, None, false)
    }

    pub fn report_with(
        &self,
        data: &Value,
        verbose: bool,
        duration: Option<Duration>,
        in_menu: bool,
    ) -> String {
        let mut out = String::new();
        let groups = crate::diagnostics::data(data);
        let dry_run = data["dryRun"] == true;
        let summary = groups["I1"]["messages"][0]["message"].as_str();
        let mut truncated = false;

        // 1. Grouped errors/warnings/notices (excluding I1 summary which is printed at the end;
        //    hide I4 intentional compatibility notices and I10/I11 file lists unless --verbose).
        let mut non_summary = groups.clone();
        if let Some(map) = non_summary.as_object_mut() {
            map.remove("I1");
            if !verbose {
                map.remove("I4");
                map.remove("I10");
                map.remove("I11");
            }
        }
        let (msg_text, msg_trunc) =
            self.messages(&non_summary, verbose, if verbose { usize::MAX } else { 1 });
        truncated |= msg_trunc;
        out.push_str(&msg_text);

        // 2. Projects & patches (`list`)
        if let Some(projects) = data["projects"].as_array() {
            if !projects.is_empty() {
                out.push_str(&self.rule("Projects"));
            }
            for p in projects {
                let id = p["id"].as_str().unwrap_or("");
                let name = p["name"].as_str().unwrap_or("");
                let prio = p["priority"].as_i64().unwrap_or(0);
                let enabled = p["enabled"].as_bool().unwrap_or(true);
                let selected = p["selected"].as_bool().unwrap_or(true);
                let marker = if !enabled {
                    self.paint(self.glyphs().pending, Tone::Muted)
                } else if selected {
                    self.paint(self.glyphs().active, Tone::Accent)
                } else {
                    self.paint(self.glyphs().pending, Tone::Muted)
                };
                let prio_tag = if verbose || prio != 0 {
                    format!(
                        " {}",
                        self.paint(&format!("[priority {prio}]"), Tone::Muted)
                    )
                } else {
                    String::new()
                };
                let disabled_tag = if enabled {
                    String::new()
                } else {
                    format!(" {}", self.paint("[disabled]", Tone::Warn))
                };
                let _ = writeln!(
                    out,
                    "  {marker} {} {}{prio_tag}{disabled_tag}",
                    self.paint(id, if enabled { Tone::Strong } else { Tone::Muted }),
                    self.paint(&format!("— {name}"), Tone::Muted),
                );
                if let Some(gens) = p["generators"].as_array().filter(|g| !g.is_empty()) {
                    out.push_str(&self.render_generators(gens, "      "));
                }
                if let Some(patches) = p["patches"].as_array() {
                    for patch in patches {
                        let pid = patch["id"].as_str().unwrap_or("");
                        let scope = patch["scope"].as_str().unwrap_or("prod");
                        let penabled = patch["enabled"].as_bool().unwrap_or(true);
                        let psel = patch["selected"].as_bool().unwrap_or(true);
                        if !verbose && !psel {
                            truncated = true;
                            continue;
                        }
                        let mut tags = Vec::new();
                        if verbose || scope != "prod" {
                            tags.push(scope);
                        }
                        if patch["optional"] == true {
                            tags.push("optional");
                        }
                        if !penabled {
                            tags.push("disabled");
                        }
                        let badge = if psel {
                            self.paint("+", Tone::Accent)
                        } else {
                            self.paint("-", Tone::Muted)
                        };
                        if tags.is_empty() {
                            let _ = writeln!(
                                out,
                                "    {badge} {}",
                                self.paint(pid, if psel { Tone::Strong } else { Tone::Muted }),
                            );
                        } else {
                            let _ = writeln!(
                                out,
                                "    {badge} {} {}",
                                self.paint(pid, if psel { Tone::Strong } else { Tone::Muted }),
                                self.paint(&format!("({})", tags.join(", ")), Tone::Muted)
                            );
                        }
                        if verbose
                            && let Some(gens) =
                                patch["generators"].as_array().filter(|g| !g.is_empty())
                        {
                            out.push_str(&self.render_generators(gens, "        "));
                        }
                    }
                }
            }
        }

        // 3. Patch explanations (`explain`)
        if let Some(explanations) = data["explanations"].as_array() {
            if !explanations.is_empty() {
                out.push_str(&self.rule("Patch decisions"));
            }
            for ex in explanations {
                let included = ex["included"] == true;
                let badge = if included {
                    self.paint("USE ", Tone::Good)
                } else {
                    self.paint("SKIP", Tone::Muted)
                };
                let mod_id = ex["modId"].as_str().unwrap_or("");
                let patch_id = ex["patchId"].as_str().unwrap_or("");
                let _ = writeln!(
                    out,
                    "  {badge} {}",
                    self.paint(&format!("{mod_id}:{patch_id}"), Tone::Strong)
                );
                if let Some(reasons) = ex["reasons"].as_array() {
                    for reason in reasons.iter().filter_map(Value::as_str) {
                        let _ = writeln!(out, "       {}", self.paint(&clean(reason), Tone::Muted));
                    }
                }
            }
        }

        // 4. Search results (`find`)
        if let Some(matches) = data["matches"].as_array() {
            if !matches.is_empty() {
                out.push_str(&self.rule("Matches"));
            }
            let mut by_file: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
            for m in matches {
                by_file
                    .entry(m["file"].as_str().unwrap_or(""))
                    .or_default()
                    .push(m);
            }
            for (file, list) in by_file {
                let _ = writeln!(out, "  {}", self.paint(&clean(file), Tone::Accent));
                for m in list {
                    let line = m["line"].as_u64().unwrap_or(0);
                    let name = m["name"].as_str().unwrap_or("<unnamed>");
                    let ty = m["type"].as_str().unwrap_or("");
                    let _ = writeln!(
                        out,
                        "    {} {} {}",
                        self.paint(&format!(":{line:<6}"), Tone::Muted),
                        self.paint(name, Tone::Strong),
                        self.paint(&format!("({ty})"), Tone::Muted),
                    );
                }
            }
            if data["truncated"] == true {
                let total = data["totalMatches"]
                    .as_u64()
                    .unwrap_or(matches.len() as u64) as usize;
                out.push_str(&self.label(
                    "More",
                    &format!(
                        "Showing {} of {}. Pass --limit to see more.",
                        matches.len(),
                        count(total, "match", "matches")
                    ),
                ));
            }
        }

        // 5. Releases (`release`)
        if let Some(releases) = data["releases"].as_array() {
            if !releases.is_empty() {
                out.push_str(&self.rule("Releases"));
            }
            for r in releases {
                let id = r["modId"].as_str().unwrap_or("");
                let ver = r["version"].as_str().unwrap_or("");
                let _ = writeln!(
                    out,
                    "  {} {}",
                    self.paint(id, Tone::Strong),
                    self.paint(&format!("v{ver}"), Tone::Accent)
                );
                if let Some(archive) = r["archive"].as_str() {
                    out.push_str(&self.label("Archive", archive));
                }
                if let Some(deploy) = r["deploy"].as_str() {
                    out.push_str(&self.label("Deploy", deploy));
                } else if let Some(skip) = r["deploySkippedReason"].as_str() {
                    out.push_str(&self.label("Deploy", &format!("skipped — {skip}")));
                }
            }
        }

        // 6. Generator manifests (`generators`)
        if let Some(gens) = data["generators"].as_array() {
            if !gens.is_empty() {
                out.push_str(&self.rule("Generator manifests"));
            }
            for g in gens {
                let mod_id = g["modId"].as_str().unwrap_or("");
                let manifest = g["manifest"].as_str().unwrap_or("");
                let state = if g["updated"] == true {
                    self.paint("updated", Tone::Good)
                } else if g["managed"] == true {
                    self.paint("up to date", Tone::Muted)
                } else {
                    self.paint("unmanaged", Tone::Muted)
                };
                let _ = writeln!(
                    out,
                    "  {}  {}  [{}]",
                    self.paint(mod_id, Tone::Strong),
                    self.paint(&clean(manifest), Tone::Muted),
                    state
                );
            }
        }

        // 6b. Mod fix report (`fix`)
        if let Some(changed) = data["filesChanged"].as_array()
            && let Some(steps) = data["steps"].as_array()
        {
            if !steps.is_empty() {
                let step_names: Vec<&str> = steps.iter().filter_map(Value::as_str).collect();
                out.push_str(&self.label("Steps", &step_names.join(", ")));
            }
            if !changed.is_empty() {
                out.push_str(&self.rule(if dry_run {
                    "Files to update"
                } else {
                    "Updated files"
                }));
                let limit = if verbose { usize::MAX } else { 10 };
                for f in changed.iter().take(limit) {
                    if let Some(s) = f.as_str() {
                        out.push_str(&self.block("  ", s, Tone::Muted));
                    }
                }
                if changed.len() > limit {
                    truncated = true;
                    out.push_str(&self.label(
                        "More",
                        &format!("+{} more", count(changed.len() - limit, "file", "files")),
                    ));
                }
            }
            if let Some(removed) = data["removedKeys"].as_array().filter(|a| !a.is_empty()) {
                out.push_str(&self.rule(if dry_run {
                    "Useless keys to remove"
                } else {
                    "Removed useless keys"
                }));
                let limit = if verbose { usize::MAX } else { 8 };
                for item in removed.iter().take(limit) {
                    if let Some(s) = item.as_str() {
                        out.push_str(&self.block("  ", s, Tone::Muted));
                    }
                }
                if removed.len() > limit {
                    truncated = true;
                    out.push_str(&self.label(
                        "More",
                        &format!("+{} more", count(removed.len() - limit, "key", "keys")),
                    ));
                }
            }
        }

        // 7. Installation card (`doctor`)
        if let Some(files) = data["trackedFiles"].as_object() {
            let mut card_rows: Vec<(&str, String)> = Vec::new();
            for (key, label) in [
                ("builderDir", "Builder"),
                ("gameDir", "WARNO mod"),
                ("configPath", "Settings"),
                ("localConfigPath", "Overrides"),
                ("modsDir", "Mods"),
                ("workDir", "Build work"),
                ("cacheDir", "Cache"),
                ("backupDir", "Backups"),
            ] {
                if !verbose && key != "gameDir" {
                    continue;
                }
                if let Some(val) = data[key].as_str() {
                    card_rows.push((label, val.to_owned()));
                }
            }
            let preview_exists = data["previewExists"] == true;
            if preview_exists || verbose {
                card_rows.push((
                    "Preview",
                    if preview_exists { "Saved" } else { "None" }.into(),
                ));
            }
            let locked = data["operationLock"] == true;
            if locked || verbose {
                let op_status = if locked {
                    if let Some(owner) = data["operationLockOwner"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                    {
                        format!("Locked ({owner})")
                    } else {
                        "Locked by another running command".into()
                    }
                } else {
                    "Ready".into()
                };
                card_rows.push(("Operation", op_status));
            }
            let pending = data["pendingTransaction"] == true;
            if pending || verbose {
                card_rows.push((
                    "Recovery",
                    if pending {
                        "Interrupted operation needs rollback".into()
                    } else {
                        "Clean".into()
                    },
                ));
            }
            if let Some(ver) = data["rustVersion"].as_str() {
                card_rows.push(("Rust", ver.to_owned()));
            }
            let mut by_state: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
            for (path, st) in files {
                by_state
                    .entry(st.as_str().unwrap_or("unknown"))
                    .or_default()
                    .push(path);
            }
            if !verbose && !by_state.is_empty() {
                let summary_parts: Vec<String> = by_state
                    .iter()
                    .map(|(st, list)| format!("{} {st}", list.len()))
                    .collect();
                card_rows.push(("Tracked", summary_parts.join(", ")));
            }
            let border = if data["healthy"] == false || pending || locked {
                Tone::Warn
            } else {
                Tone::Accent
            };
            out.push_str(&self.card("Installation", &card_rows, border));
            if verbose {
                for (st, list) in by_state {
                    out.push_str(&self.label(&title_case(st), &count(list.len(), "file", "files")));
                    for path in list {
                        let _ = writeln!(out, "    {}", clean(path));
                        out.push_str(&self.contributors(&data["trackedContributors"][path]));
                    }
                }
            }
        }

        // 8. Affected paths (`restore` / `clean` / `sync` removals / `dryRun`)
        let has_partitioned =
            data["restoreOriginals"].is_array() || data["removeAdditions"].is_array();
        for (key, title) in [
            ("paths", "Files and folders"),
            ("files", "Files and folders"),
            ("protectedPaths", "Protected (kept)"),
            ("restoreOriginals", "Restore originals"),
            ("removeAdditions", "Remove additions"),
        ] {
            if key == "files" && has_partitioned {
                continue;
            }
            if let Some(paths) = data[key].as_array().filter(|a| !a.is_empty()) {
                if !verbose && (!dry_run || key == "protectedPaths") {
                    continue;
                }
                out.push_str(&self.rule(title));
                let limit = if verbose { usize::MAX } else { 8 };
                for p in paths.iter().take(limit) {
                    if let Some(s) = p.as_str() {
                        out.push_str(&self.block("  ", s, Tone::Muted));
                    }
                }
                if paths.len() > limit {
                    truncated = true;
                    out.push_str(&self.label(
                        "More",
                        &format!("+{} more", count(paths.len() - limit, "path", "paths")),
                    ));
                }
            }
        }

        if let Some(path) = data["projectPath"].as_str() {
            out.push_str(&self.label("Project", path));
        }
        if data["previewPublished"] == true
            && let Some(preview) = data["previewPath"].as_str()
        {
            out.push_str(&self.label("Preview", preview));
        }

        // 9. Metrics (verbose)
        if verbose && let Some(metrics) = data["metrics"].as_object() {
            out.push_str(&self.render_metrics(metrics));
        }

        // 10. Summary footer + findings + contextual Next guidance
        if let Some(summary_text) = summary {
            let icon = self.paint(self.glyphs().check, Tone::Good);
            let headline = format_summary_with_elapsed(summary_text, duration);
            if verbose {
                let _ = writeln!(
                    out,
                    "\n  {icon} {} {}",
                    self.paint("[I1]", Tone::Good),
                    self.paint(&headline, Tone::Strong)
                );
            } else {
                let _ = writeln!(out, "\n  {icon} {}", self.paint(&headline, Tone::Strong));
            }
            if !verbose && let Some(tests) = data["tests"].as_array().filter(|t| !t.is_empty()) {
                out.push_str(&self.label("Checks", &format!("{} passed", tests.len())));
            }
            out.push_str(&self.findings(&groups, verbose));
        }

        if let Some(next) = next_hint(data) {
            out.push_str(&self.label("Next", next));
        }

        let has_findings = non_summary
            .as_object()
            .is_some_and(|m| m.values().any(|g| g["severity"] != "info"));
        if !verbose && (truncated || has_findings) {
            out.push_str(&self.label(
                "Details",
                if in_menu {
                    t!(cli_details_hint_menu)
                } else {
                    t!(cli_details_hint_cli)
                },
            ));
        }

        out
    }

    pub fn errors(&self, errors: &[Diagnostic], verbose: bool) -> String {
        self.errors_with(errors, verbose, false)
    }

    pub fn errors_with(&self, errors: &[Diagnostic], verbose: bool, in_menu: bool) -> String {
        let groups = crate::diagnostics::errors(errors);
        let (mut out, _) = self.messages(&groups, verbose, if verbose { usize::MAX } else { 1 });
        out.push_str(&self.findings(&groups, verbose));
        if !verbose
            && groups
                .as_object()
                .is_some_and(|m| m.values().any(|g| g["severity"] == "error"))
        {
            out.push_str(&self.label(
                "Details",
                if in_menu {
                    t!(cli_details_hint_menu)
                } else {
                    t!(cli_details_hint_cli)
                },
            ));
        }
        out
    }

    pub fn error(&self, err: &Diagnostic, verbose: bool) -> String {
        self.errors_with(std::slice::from_ref(err), verbose, false)
    }

    pub fn error_with(&self, err: &Diagnostic, verbose: bool, in_menu: bool) -> String {
        self.errors_with(std::slice::from_ref(err), verbose, in_menu)
    }

    fn render_metrics(&self, metrics: &serde_json::Map<String, Value>) -> String {
        let mut out = self.rule("Build metrics");
        let patch_hits = metrics.get("patchCacheHits").and_then(Value::as_u64);
        let patch_misses = metrics.get("patchCacheMisses").and_then(Value::as_u64);
        if let (Some(h), Some(m)) = (patch_hits, patch_misses) {
            out.push_str(&self.label("Patch cache", &format!("{h} hits, {m} misses")));
        }
        let gen_hits = metrics.get("generatorCacheHits").and_then(Value::as_u64);
        let gen_misses = metrics.get("generatorCacheMisses").and_then(Value::as_u64);
        if let (Some(h), Some(m)) = (gen_hits, gen_misses) {
            out.push_str(&self.label("Generator cache", &format!("{h} hits, {m} misses")));
        }
        if let Some(bytes) = metrics.get("stagedBytes").and_then(Value::as_u64) {
            out.push_str(&self.label("Staged size", &size(bytes)));
        }
        if let Some(timings) = metrics.get("timingsMs").and_then(Value::as_object) {
            let formatted = timings
                .iter()
                .map(|(mk, mv)| {
                    let name = humanize_camel(mk).to_ascii_lowercase();
                    if let Some(ms) = mv.as_f64() {
                        format!("{name}: {ms:.1}ms")
                    } else {
                        format!("{name}: {mv}")
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            if !formatted.is_empty() {
                out.push_str(&self.label("Timings", &formatted));
            }
        }
        for (k, v) in metrics {
            if matches!(
                k.as_str(),
                "patchCacheHits"
                    | "patchCacheMisses"
                    | "generatorCacheHits"
                    | "generatorCacheMisses"
                    | "stagedBytes"
                    | "timingsMs"
            ) {
                continue;
            }
            let formatted = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            if !formatted.is_empty() {
                out.push_str(&self.label(&humanize_camel(k), &formatted));
            }
        }
        out
    }

    fn render_generators(&self, generators: &[Value], prefix: &str) -> String {
        let mut out = String::new();
        for g in generators {
            let id = g["id"].as_str().unwrap_or("");
            let status = if g["enabled"] == false {
                "disabled"
            } else {
                "enabled"
            };
            out.push_str(&self.block(prefix, &format!("generator {id} ({status})"), Tone::Muted));
        }
        out
    }

    fn contributors(&self, contributors: &Value) -> String {
        let fmt_list = |items: &[Value]| -> String {
            items
                .iter()
                .map(|o| {
                    let id = o["modId"].as_str().unwrap_or("");
                    o["patchId"]
                        .as_str()
                        .map_or_else(|| id.to_owned(), |p| format!("{id}:{p}"))
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        if let Some(items) = contributors.as_array().filter(|i| !i.is_empty()) {
            return self.label("Contributors", &fmt_list(items));
        }
        if let Some(map) = contributors.as_object() {
            let mut out = String::new();
            for (k, lbl) in [("current", "Current"), ("incoming", "Incoming")] {
                if let Some(items) = map
                    .get(k)
                    .and_then(Value::as_array)
                    .filter(|i| !i.is_empty())
                {
                    out.push_str(&self.label(lbl, &fmt_list(items)));
                }
            }
            return out;
        }
        String::new()
    }

    fn findings(&self, groups: &Value, verbose: bool) -> String {
        let Some(map) = groups.as_object() else {
            return String::new();
        };
        let parts: Vec<String> = [
            ("error", "error", "errors"),
            ("warning", "warning", "warnings"),
        ]
        .into_iter()
        .filter_map(|(sev, one, many)| {
            let n: usize = map
                .values()
                .filter(|g| g["severity"] == sev)
                .filter_map(|g| g["count"].as_u64())
                .sum::<u64>() as usize;
            (verbose || n > 0).then(|| count(n, one, many))
        })
        .collect();
        if parts.is_empty() {
            String::new()
        } else {
            self.label("Findings", &parts.join(" / "))
        }
    }

    fn messages(&self, groups: &Value, verbose: bool, target_limit: usize) -> (String, bool) {
        let mut out = String::new();
        let mut truncated = false;
        let Some(groups) = groups.as_object() else {
            return (out, false);
        };
        let total: usize = ["error", "warning", "info"]
            .into_iter()
            .flat_map(|sev| {
                groups
                    .values()
                    .filter(move |g| g["severity"] == sev)
                    .filter_map(|g| g["messages"].as_array().map(Vec::len))
            })
            .sum();
        let mut shown = 0usize;
        for (sev, tone) in [
            ("error", Tone::Bad),
            ("warning", Tone::Warn),
            ("info", Tone::Muted),
        ] {
            for (code, group) in groups.iter().filter(|(_, g)| g["severity"] == sev) {
                let Some(msgs) = group["messages"].as_array() else {
                    continue;
                };
                for msg in msgs {
                    if !verbose && shown == 5 {
                        let rem = total.saturating_sub(shown);
                        if rem > 0 {
                            truncated = true;
                            out.push_str(&self.block(
                                "  ",
                                &format!("+{} more", count(rem, "item", "items")),
                                Tone::Muted,
                            ));
                        }
                        return (out, truncated);
                    }
                    shown += 1;
                    let head_tone = if code == "I1" { Tone::Good } else { tone };
                    let text = msg["message"].as_str().unwrap_or("");
                    let occ = msg["count"].as_u64().unwrap_or(1);
                    let heading = if occ > 1 {
                        format!("{text} ({occ} occurrences)")
                    } else {
                        text.to_owned()
                    };
                    out.push('\n');
                    out.push_str(&self.block(&format!("  [{code}] "), &heading, head_tone));
                    let targets = msg["targets"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                    for target in targets.iter().take(target_limit) {
                        if !verbose {
                            let src = target["patchConfigPath"]
                                .as_str()
                                .or_else(|| target["path"].as_str());
                            let line = if target["patchConfigPath"].is_string() {
                                target["operationLine"].as_u64()
                            } else {
                                target["line"].as_u64()
                            };
                            if let Some(src) = src {
                                let suffix = line.map_or(String::new(), |l| format!(":{l}"));
                                out.push_str(&self.block(
                                    "    ",
                                    &format!("{src}{suffix}"),
                                    Tone::Muted,
                                ));
                            } else if let Some(owner) = target["modName"]
                                .as_str()
                                .or_else(|| target["modId"].as_str())
                            {
                                let feat = target["patchId"]
                                    .as_str()
                                    .map_or_else(|| owner.to_owned(), |p| format!("{owner}: {p}"));
                                out.push_str(&self.block("    ", &feat, Tone::Muted));
                            }
                            out.push_str(&self.contributors(&target["contributors"]));
                        } else {
                            let mut parts = Vec::new();
                            if let Some(p) = target["path"].as_str() {
                                let mut s = clean(p);
                                for k in ["line", "column"] {
                                    if let Some(n) = target[k].as_u64() {
                                        let _ = write!(s, ":{n}");
                                    }
                                }
                                parts.push(s);
                            }
                            if let Some(v) = target["selector"]["value"].as_str() {
                                parts.push(clean(v));
                            }
                            let owners: Vec<&str> = ["modId", "patchId", "generatorId"]
                                .iter()
                                .filter_map(|k| target[*k].as_str())
                                .collect();
                            if !owners.is_empty() {
                                parts.push(owners.join(":"));
                            }
                            if let Some(idx) = target["operationIndex"].as_u64() {
                                parts.push(format!("operation #{}", idx + 1));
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
                            if let Some(src) = target["patchConfigPath"].as_str() {
                                let l = target["operationLine"]
                                    .as_u64()
                                    .map_or(String::new(), |n| format!(":{n}"));
                                out.push_str(&self.block(
                                    "      ",
                                    &format!("{}{l}", clean(src)),
                                    Tone::Muted,
                                ));
                            }
                            out.push_str(&self.contributors(&target["contributors"]));
                        }

                        // Always render inline source code excerpts with ^ caret!
                        if let Some(excerpt) = target["excerpt"].as_str() {
                            out.push_str(&self.render_excerpt(excerpt, tone));
                        }
                        // Fuzzy "Did you mean '...'?" hints for unmatched --mod / --patch filters
                        out.push_str(&self.render_filter_hints(target));

                        for (key, lbl) in [
                            ("cause", "Cause"),
                            ("expected", "Intentional"),
                            ("conflictPreviewPath", "Compare"),
                        ] {
                            let val = target[key].as_str().or_else(|| {
                                (key == "cause")
                                    .then(|| target[key]["reason"].as_str())
                                    .flatten()
                            });
                            if let Some(v) = val {
                                out.push_str(&self.label(lbl, v));
                            }
                        }
                        if verbose && let Some(details) = target["details"].as_array() {
                            for d in details.iter().filter_map(Value::as_str) {
                                for line in d.lines().take(40) {
                                    out.push_str(&self.block("      ", line, Tone::Muted));
                                }
                            }
                        }
                    }
                    if !verbose && target_limit > 0 && targets.len() > target_limit {
                        truncated = true;
                        out.push_str(&self.block(
                            "    ",
                            &format!(
                                "+{} more",
                                count(targets.len() - target_limit, "target", "targets")
                            ),
                            Tone::Muted,
                        ));
                    }
                    if let Some(suggestions) = msg["suggestions"].as_array() {
                        for s in suggestions
                            .iter()
                            .filter_map(Value::as_str)
                            .take(if verbose { usize::MAX } else { 1 })
                        {
                            out.push_str(
                                &self.label(if sev == "error" { "Fix" } else { "Review" }, s),
                            );
                        }
                    }
                }
            }
        }
        (out, truncated)
    }

    fn render_excerpt(&self, excerpt: &str, tone: Tone) -> String {
        let mut out = String::new();
        for line in excerpt.lines() {
            let is_caret = line.trim_end().ends_with('^')
                && line
                    .split_once('|')
                    .is_some_and(|(g, rest)| g.trim().is_empty() && rest.trim() == "^");
            let line_tone = if is_caret { tone } else { Tone::Strong };
            let text = clean(line);
            let _ = writeln!(out, "    {}", self.paint(&text, line_tone));
        }
        out
    }

    fn render_filter_hints(&self, target: &Value) -> String {
        let mut items: Vec<&Value> = Vec::new();
        if let Some(arr) = target["unmatchedFilters"].as_array() {
            items.extend(arr.iter());
        } else if target["filter"].is_object() {
            items.push(&target["filter"]);
        }
        let mut suggestions = Vec::new();
        for f in items {
            let Some(query) = f["value"].as_str() else {
                continue;
            };
            let Some(avail) = f["availableIds"].as_array() else {
                continue;
            };
            let cands: Vec<&str> = avail.iter().filter_map(Value::as_str).collect();
            for name in crate::diagnostics::fuzzy_matches(query, &cands, 2, 0.45, true)
                .into_iter()
                .take(3)
            {
                if !suggestions.contains(&name) {
                    suggestions.push(name);
                }
            }
        }
        if suggestions.is_empty() {
            return String::new();
        }
        let formatted = suggestions
            .iter()
            .map(|s| format!("'{s}'"))
            .collect::<Vec<_>>()
            .join(", ");
        self.label("Hint", &t!(cli_did_you_mean, suggestion = formatted))
    }
}

fn next_hint(data: &Value) -> Option<&'static str> {
    if data["dryRun"] == true {
        return Some(t!(cli_next_dry_run));
    }
    if data["applied"] == true {
        return Some(t!(cli_next_synced));
    }
    if data["previewPublished"] == true {
        return Some(t!(cli_next_preview));
    }
    if data["pendingTransaction"] == true {
        return Some(t!(cli_next_pending));
    }
    if data["projectPath"].is_string() {
        return Some(t!(cli_next_init));
    }
    if data.get("restoredCount").is_some() {
        return Some(t!(cli_next_restored));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn error_report_renders_source_excerpt_caret_and_filter_suggestions() {
        let ui = Ui::plain(90);
        let err = Diagnostic::new("ParserError", "Unexpected token.", "Fix syntax.")
            .at("GameData/Sample.ndf")
            .code("E14")
            .located("Unit is TUnit(\n    Speed = ???\n)", 27);
        let rendered = ui.error(&err, false);
        assert!(rendered.contains("[E14]"));
        assert!(rendered.contains("2 |     Speed = ???"));
        assert!(rendered.contains("|             ^"));

        let filter_err = Diagnostic::new(
            "CommandError",
            "Selection filters matched nothing.",
            "Check IDs.",
        )
        .with(
            "unmatchedFilters",
            json!([{"option": "--mod", "value": "ysn", "availableIds": ["ysm", "wto"]}]),
        );
        let f_rendered = ui.error(&filter_err, false);
        assert!(f_rendered.contains("Did you mean"));
        assert!(f_rendered.contains("'ysm'"));
    }

    #[test]
    fn compact_report_hides_info_codes_noise_and_formats_verbose_metrics() {
        let ui = Ui::plain(100);
        let sync_data = json!({
            "summary": "Synced 1 file (1 changed).",
            "applied": true,
            "changedFiles": 1,
            "previewPublished": true,
            "previewPath": "D:/WARNO/YMB/.ymb/build/output",
            "outputs": [{"targetRelativePath": "GameData/A.ndf", "state": "present", "fileBytes": 120}],
            "notices": [{
                "code": "I4",
                "reason": "Target applied cleanly but changed no text.",
                "suggestion": "Intentional compatibility operation; keep its condition accurate.",
                "expected": "compatibility"
            }],
            "metrics": {
                "patchCacheHits": 3,
                "patchCacheMisses": 1,
                "stagedBytes": 2048,
                "timingsMs": {"resetWork": 1.25}
            }
        });
        let compact = ui.report_with(&sync_data, false, Some(Duration::from_millis(1250)), false);
        assert!(!compact.contains("[I1]"));
        assert!(!compact.contains("[I4]"));
        assert!(!compact.contains("Changes"));
        assert!(!compact.contains("--verbose"));
        assert!(compact.contains("Synced 1 file (1 changed) (1.25s)."));

        let verbose = ui.report_with(&sync_data, true, Some(Duration::from_millis(1250)), false);
        assert!(verbose.contains("[I1]"));
        assert!(verbose.contains("[I4]"));
        assert!(verbose.contains("Patch cache"));
        assert!(verbose.contains("3 hits, 1 misses"));
        assert!(verbose.contains("Staged size"));
        assert!(verbose.contains("2.0 KiB"));
        assert!(verbose.contains("reset work: 1.2ms") || verbose.contains("reset work: 1.3ms"));

        // Context-aware Details hint on warnings: CLI mentions --verbose, menu mentions [3]
        let warn_data = json!({
            "summary": "Built preview with 1 file.",
            "warnings": [{"code": "W2", "reason": "Optional patch skipped."}]
        });
        let cli_warn = ui.report_with(&warn_data, false, None, false);
        assert!(cli_warn.contains("--verbose"));
        assert!(!cli_warn.contains("[3]"));
        let menu_warn = ui.report_with(&warn_data, false, None, true);
        assert!(menu_warn.contains("[3]"));
        assert!(!menu_warn.contains("--verbose"));

        // Clean doctor omits Ready / Clean noise and includes Preview & Tracked
        let doc = json!({
            "summary": "Checked 1 tracked file (0 problems).",
            "healthy": true,
            "gameDir": "D:/WARNO/Mods/Demo",
            "previewExists": true,
            "operationLock": false,
            "pendingTransaction": false,
            "trackedFiles": {"GameData/A.ndf": "synced"},
            "trackedContributors": {}
        });
        let doc_compact = ui.report(&doc, false);
        assert!(!doc_compact.contains("Operation"));
        assert!(!doc_compact.contains("Recovery"));
        assert!(doc_compact.contains("Preview"));
        assert!(doc_compact.contains("Tracked"));
        assert!(doc_compact.contains("1 synced"));
        assert!(!doc_compact.contains("--verbose"));

        // List hides (prod) and [priority 0] in compact mode
        let list = json!({
            "summary": "Selected 1 project and 1 patch.",
            "projects": [{
                "id": "demo", "name": "Demo", "priority": 0, "enabled": true, "selected": true,
                "patches": [{"id": "p1", "scope": "prod", "enabled": true, "optional": false, "selected": true}]
            }]
        });
        let list_compact = ui.report(&list, false);
        assert!(!list_compact.contains("(prod)"));
        assert!(!list_compact.contains("[priority 0]"));
    }
}
