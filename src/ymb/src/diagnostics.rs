use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};
use ymb_sdk::{Diagnostic, Result, diagnostic::error_code, paths};

pub fn severity(code: &str) -> &'static str {
    match code.as_bytes().first() {
        Some(b'E') => "error",
        Some(b'W') => "warning",
        Some(b'I') => "info",
        _ => "error",
    }
}

pub fn errors(errors: &[Diagnostic]) -> Value {
    group(
        errors
            .iter()
            .map(|e| serde_json::to_value(e).unwrap())
            .collect(),
    )
}

pub fn data(data: &Value) -> Value {
    let mut items = Vec::new();
    if let Some(summary) = data["summary"].as_str() {
        items.push(json!({"code": "I1", "reason": summary}));
    }
    for (key, default) in [("errors", "E37"), ("warnings", "W7"), ("notices", "I7")] {
        if let Some(arr) = data[key].as_array() {
            items.extend(arr.iter().map(|entry| {
                let mut entry = entry.clone();
                if entry["code"].is_null() {
                    entry["code"] = json!(default);
                }
                entry
            }));
        }
    }
    if data["recoveredInterruptedOperation"] == true {
        items.push(json!({
            "code": "I6",
            "reason": "Rolled back an interrupted operation before starting."
        }));
    }
    if let Some(outputs) = data["outputs"].as_array() {
        for output in outputs {
            let mut item = output.clone();
            item["path"] = item["targetRelativePath"].take();
            let (code, reason) = if item["state"] == "absent" {
                ("I11", "Files prepared for removal.")
            } else {
                ("I10", "Files prepared for writing.")
            };
            item["code"] = json!(code);
            item["reason"] = json!(reason);
            items.push(item);
        }
    }
    group(items)
}

pub fn group(items: Vec<Value>) -> Value {
    fn append(
        mut item: Value,
        groups: &mut Map<String, Value>,
        indices: &mut HashMap<(String, String), usize>,
        seen: &mut HashSet<(String, String, String)>,
    ) {
        if let Some(related) = item["related"].as_array().filter(|r| !r.is_empty()) {
            for child in related {
                append(child.clone(), groups, indices, seen);
            }
            return;
        }
        let code = item["code"]
            .as_str()
            .unwrap_or_else(|| item["category"].as_str().map_or("I7", error_code))
            .to_owned();
        let Some(reason) = item["reason"].as_str().map(str::to_owned) else {
            return;
        };
        let suggestion = item["suggestion"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let entry = groups.entry(code.clone()).or_insert_with(|| {
            json!({
                "severity": severity(&code),
                "count": 0,
                "messages": []
            })
        });
        entry["count"] = json!(entry["count"].as_u64().unwrap() + 1);
        let messages = entry["messages"].as_array_mut().unwrap();
        let index = *indices
            .entry((code.clone(), reason.clone()))
            .or_insert_with(|| {
                messages.push(json!({
                    "message": reason,
                    "count": 0,
                    "targets": [],
                    "suggestions": []
                }));
                messages.len() - 1
            });
        let message = &mut messages[index];
        message["count"] = json!(message["count"].as_u64().unwrap() + 1);
        if let Some(suggestion) = suggestion {
            let suggestions = message["suggestions"].as_array_mut().unwrap();
            if !suggestions.contains(&json!(suggestion)) {
                suggestions.push(json!(suggestion));
            }
        }
        let target = item.as_object_mut().unwrap();
        for key in ["code", "reason", "suggestion", "related"] {
            target.remove(key);
        }
        target.retain(|_, v| !v.is_null());
        if !target.is_empty() {
            let targets = message["targets"].as_array_mut().unwrap();
            if seen.insert((code, reason, serde_json::to_string(&item).unwrap())) {
                targets.push(item);
            }
        }
    }

    let mut groups = Map::new();
    let mut indices = HashMap::new();
    let mut seen = HashSet::new();
    for item in items {
        append(item, &mut groups, &mut indices, &mut seen);
    }
    Value::Object(groups)
}

pub fn attach(report: &mut Value) {
    normalize_paths(report, false);
    report["diagnostics"] = if report["status"] != "ok"
        && let Some(errs) = report["errors"].as_array()
    {
        group(errs.clone())
    } else if report["data"].is_object() {
        data(&report["data"])
    } else {
        data(report)
    };
    let mut counts = json!({"error": 0, "warning": 0, "info": 0});
    if let Some(map) = report["diagnostics"].as_object() {
        for entry in map.values() {
            if let Some(sev) = entry["severity"].as_str() {
                counts[sev] =
                    json!(counts[sev].as_u64().unwrap_or(0) + entry["count"].as_u64().unwrap_or(0));
            }
        }
    }
    report["diagnosticCounts"] = counts;
}

fn normalize_paths(value: &mut Value, path_field: bool) {
    match value {
        Value::Object(fields) => {
            for (key, val) in fields {
                let is_path = key.ends_with("Path")
                    || key.ends_with("Paths")
                    || key.ends_with("Dir")
                    || key.ends_with("Dirs")
                    || matches!(
                        key.as_str(),
                        "path"
                            | "paths"
                            | "files"
                            | "baseSources"
                            | "project"
                            | "restoreOriginals"
                            | "removeAdditions"
                            | "dist"
                            | "archive"
                            | "deploy"
                            | "cargo"
                            | "rustc"
                            | "sysroot"
                            | "engine"
                            | "executable"
                            | "manifest"
                    );
                normalize_paths(val, is_path);
            }
        }
        Value::Array(items) => {
            for item in items {
                normalize_paths(item, path_field);
            }
        }
        Value::String(text) if path_field && (text.contains('\\') || text.starts_with("//?/")) => {
            *text = paths::display(&*text);
        }
        _ => {}
    }
}

/// Shell-like quote-preserving argument splitter for inline menu commands and prompts.
pub fn split_args(input: &str) -> Result<Vec<String>> {
    let mut args = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut started = false;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if quote == Some(ch) {
            if chars.peek() == Some(&ch) {
                word.push(chars.next().unwrap());
            } else {
                quote = None;
            }
        } else if quote.is_none() && matches!(ch, '\'' | '"') {
            quote = Some(ch);
            started = true;
        } else if quote.is_none() && ch.is_whitespace() {
            if started {
                args.push(std::mem::take(&mut word));
                started = false;
            }
        } else {
            word.push(ch);
            started = true;
        }
    }
    if quote.is_some() {
        return Err(Diagnostic::new(
            "CommandError",
            "A quoted argument is not closed.",
            "Close the matching single or double quote.",
        ));
    }
    if started {
        args.push(word);
    }
    Ok(args)
}

/// Ranked, deduplicated fuzzy candidate matcher for mistyped commands, flags, and mod/patch IDs.
pub fn fuzzy_matches(
    input: &str,
    candidates: impl IntoIterator<Item = impl AsRef<str>>,
    min_query_len: usize,
    min_score: f64,
    match_suffix: bool,
) -> Vec<String> {
    let query = input.trim_start_matches('-').to_ascii_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let query_chars = query.chars().count();
    let mut matches = Vec::new();
    for candidate in candidates {
        let candidate = candidate.as_ref();
        let name = candidate.trim_start_matches('-').to_ascii_lowercase();
        let short = if match_suffix {
            name.rsplit_once(':').map_or(name.as_str(), |(_, p)| p)
        } else {
            name.as_str()
        };
        let max_len = name.chars().count().max(short.chars().count());
        if query_chars > max_len.saturating_mul(2) {
            continue;
        }
        let mut score = strsim::normalized_damerau_levenshtein(&query, &name);
        if match_suffix && short != name {
            score = score.max(strsim::normalized_damerau_levenshtein(&query, short));
        }
        if name.contains(&query)
            || (match_suffix && short.contains(&query))
            || (query_chars >= min_query_len && score >= min_score)
        {
            let boost =
                f64::from(name.starts_with(&query) || (match_suffix && short.starts_with(&query)));
            matches.push((candidate.to_owned(), score + boost));
        }
    }
    matches.sort_by(|(a, l), (b, r)| r.total_cmp(l).then_with(|| a.cmp(b)));
    matches.dedup_by(|(a, _), (b, _)| a == b);
    matches.into_iter().map(|(name, _)| name).collect()
}

pub fn suggest_diagnostic(
    mut error: Box<Diagnostic>,
    input: &str,
    candidates: impl IntoIterator<Item = impl AsRef<str>>,
) -> Box<Diagnostic> {
    let suggestions = fuzzy_matches(input, candidates, 3, 0.5, false);
    if !suggestions.is_empty() {
        let list = suggestions
            .iter()
            .take(3)
            .map(|n| format!("'{n}'"))
            .collect::<Vec<_>>()
            .join(", ");
        error.suggestion = format!("Did you mean {list}?");
    }
    error.with("input", input).with("suggestions", suggestions)
}
