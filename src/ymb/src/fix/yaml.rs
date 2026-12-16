use std::path::Path;

use serde_json::Value;
use ymb_sdk::Result;

use crate::config;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YamlKind {
    Mod,
    Patch,
    Builder,
}

#[derive(Debug, Default)]
pub struct YamlFixOutcome {
    pub content: String,
    pub changed: bool,
    pub reordered: bool,
    pub removed_keys: Vec<String>,
}

struct Entry {
    key: String,
    leading_comments: Vec<String>,
    body_lines: Vec<String>,
    has_inline_comment: bool,
}

const MOD_GROUPS: &[&[&str]] = &[
    &["configVersion"],
    &[
        "id",
        "name",
        "version",
        "description",
        "repository",
        "ymbVersion",
    ],
    &["enabled", "priority", "allowLayering", "buildAfter"],
    &["localisation", "generators", "tempPaths"],
    &["release"],
    &["readValues", "variables"],
];

const PATCH_GROUPS: &[&[&str]] = &[
    &["configVersion"],
    &["id", "name", "description"],
    &["enabled", "scope", "optional", "buildAfter"],
    &[
        "targets",
        "files",
        "localisation",
        "generators",
        "tempPaths",
    ],
    &["readValues", "variables"],
];

const BUILDER_GROUPS: &[&[&str]] = &[
    &["configVersion"],
    &["paths", "settings"],
    &["mods"],
    &["variables"],
];

fn groups_for(kind: YamlKind) -> &'static [&'static [&'static str]] {
    match kind {
        YamlKind::Mod => MOD_GROUPS,
        YamlKind::Patch => PATCH_GROUPS,
        YamlKind::Builder => BUILDER_GROUPS,
    }
}

fn group_slot(kind: YamlKind, key: &str) -> (usize, usize) {
    let groups = groups_for(kind);
    for (gi, group) in groups.iter().enumerate() {
        if let Some(ki) = group.iter().position(|k| *k == key) {
            return (gi, ki);
        }
    }
    (groups.len(), usize::MAX)
}

fn is_useless_default(kind: YamlKind, key: &str, val: &Value) -> bool {
    let empty_str = val.as_str().is_some_and(|s| s.trim().is_empty());
    let empty_arr = val.as_array().is_some_and(Vec::is_empty);
    let empty_obj = val.as_object().is_some_and(|m| m.is_empty());
    match kind {
        YamlKind::Mod => match key {
            "version" | "description" | "repository" => empty_str || val.is_null(),
            "ymbVersion" => empty_str || val.is_null(),
            "buildAfter" | "localisation" | "generators" | "tempPaths" => {
                empty_arr || val.is_null()
            }
            "release" | "variables" | "readValues" => empty_obj || val.is_null(),
            "priority" => val.as_i64() == Some(0),
            "allowLayering" => val.as_bool() == Some(false),
            _ => false,
        },
        YamlKind::Patch => match key {
            "description" => empty_str || val.is_null(),
            "optional" => val.as_bool() == Some(false),
            "buildAfter" | "localisation" | "generators" | "tempPaths" | "files" => {
                empty_arr || val.is_null()
            }
            "variables" | "readValues" => empty_obj || val.is_null(),
            _ => false,
        },
        YamlKind::Builder => match key {
            "variables" | "mods" | "paths" | "settings" => empty_obj || val.is_null(),
            _ => false,
        },
    }
}

/// Checks if a column-0 line introduces a top-level YAML mapping key, returning `(key, has_inline_comment)`.
fn parse_top_level_key(line: &str) -> Option<(String, bool)> {
    if line.is_empty()
        || line.starts_with(' ')
        || line.starts_with('\t')
        || line.starts_with('#')
        || line.starts_with('-')
        || line.starts_with("---")
        || line.starts_with("...")
    {
        return None;
    }
    let bytes = line.as_bytes();
    let (key, rest_idx) = if bytes[0] == b'"' || bytes[0] == b'\'' {
        let q = bytes[0];
        let mut i = 1;
        while i < bytes.len() {
            if bytes[i] == q {
                if q == b'\'' && bytes.get(i + 1) == Some(&b'\'') {
                    i += 2;
                    continue;
                }
                break;
            }
            if q == b'"' && bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            i += 1;
        }
        let colon = line.get(i + 1..)?.trim_start();
        if !colon.starts_with(':') {
            return None;
        }
        let after_colon_off = line.len() - colon.len() + 1;
        if let Some(next) = line.as_bytes().get(after_colon_off)
            && !matches!(next, b' ' | b'\t')
        {
            return None;
        }
        (line[1..i].to_owned(), after_colon_off)
    } else {
        let mut colon_pos = None;
        for (i, b) in bytes.iter().enumerate() {
            if *b == b':' && matches!(bytes.get(i + 1), None | Some(b' ' | b'\t')) {
                colon_pos = Some(i);
                break;
            }
        }
        let pos = colon_pos?;
        let key = line[..pos].trim();
        if key.is_empty() {
            return None;
        }
        (key.to_owned(), pos + 1)
    };
    let rest = line.get(rest_idx..).unwrap_or("");
    let has_inline_comment = has_unquoted_hash(rest);
    Some((key, has_inline_comment))
}

fn has_unquoted_hash(s: &str) -> bool {
    let mut quote = None;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) => {
                if b == q {
                    if q == b'\'' && bytes.get(i + 1) == Some(&b'\'') {
                        i += 2;
                        continue;
                    }
                    quote = None;
                } else if q == b'"' && b == b'\\' {
                    i += 2;
                    continue;
                }
            }
            None => {
                if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'#' && (i == 0 || matches!(bytes[i - 1], b' ' | b'\t')) {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

/// Checks if a YAML line opens a literal/folded block scalar (`|`, `|-`, `|+`, `>`, `>-`, `>+`).
fn opens_block_scalar(line: &str) -> bool {
    let trimmed = strip_unquoted_comment(line).trim_end();
    let Some(last) = trimmed.split_whitespace().last() else {
        return false;
    };
    if !last.starts_with('|') && !last.starts_with('>') {
        return false;
    }
    let rest = &last[1..];
    rest.bytes().all(|b| matches!(b, b'-' | b'+' | b'1'..=b'9'))
}

fn strip_unquoted_comment(s: &str) -> &str {
    let mut quote = None;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) => {
                if b == q {
                    if q == b'\'' && bytes.get(i + 1) == Some(&b'\'') {
                        i += 2;
                        continue;
                    }
                    quote = None;
                } else if q == b'"' && b == b'\\' {
                    i += 2;
                    continue;
                }
            }
            None => {
                if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'#' && (i == 0 || matches!(bytes[i - 1], b' ' | b'\t')) {
                    return &s[..i];
                }
            }
        }
        i += 1;
    }
    s
}

fn indent_of(line: &str) -> usize {
    line.bytes().take_while(|b| *b == b' ').count()
}

fn clean_body_lines(lines: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(lines.len());
    let mut prev_blank = false;
    for raw in lines {
        let line = raw.trim_end_matches([' ', '\t']).to_owned();
        let blank = line.is_empty();
        if blank && prev_blank {
            continue;
        }
        prev_blank = blank;
        out.push(line);
    }
    while out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    out
}

/// Organizes a YMB YAML config file:
/// - Places key groups in canonical priority order separated by blank lines.
/// - Preserves file header comments, per-key comments, inline comments, and block scalars.
/// - Optionally prunes useless/redundant empty or default uncommented keys.
/// - Re-parses the result and verifies surviving semantics match before returning.
pub fn organize_yaml(
    path: &Path,
    source: &str,
    kind: YamlKind,
    prune_useless: bool,
) -> Result<YamlFixOutcome> {
    let has_placeholders = source.contains("@CONFIG_VERSION@")
        || source.contains("@MOD_VERSION@")
        || source.contains("@YMB_VERSION@");
    let parsed_orig = if has_placeholders {
        None
    } else {
        Some(config::parse_yaml_str(path, source)?)
    };

    let normalized = source.replace("\r\n", "\n");
    let raw_lines: Vec<&str> = normalized.split('\n').collect();
    let line_count = if normalized.ends_with('\n') && raw_lines.last() == Some(&"") {
        raw_lines.len() - 1
    } else {
        raw_lines.len()
    };

    let mut header: Vec<String> = Vec::new();
    let mut entries: Vec<Entry> = Vec::new();
    let mut pending_comments: Vec<String> = Vec::new();
    let mut saw_first_key = false;
    let mut in_block_scalar: Option<usize> = None;

    let mut i = 0;
    while i < line_count {
        let line = raw_lines[i];
        let trimmed_end = line.trim_end_matches([' ', '\t']);

        if let Some(parent_indent) = in_block_scalar {
            if trimmed_end.is_empty() || indent_of(line) > parent_indent {
                if let Some(last) = entries.last_mut() {
                    last.body_lines.push(trimmed_end.to_owned());
                }
                i += 1;
                continue;
            }
            in_block_scalar = None;
        }

        if let Some((key, has_inline)) = parse_top_level_key(trimmed_end) {
            if !saw_first_key {
                // Separate file header comments (before a blank line) from key-attached comments.
                if let Some(last_blank) = pending_comments.iter().rposition(String::is_empty) {
                    header.extend(pending_comments[..last_blank].iter().cloned());
                    pending_comments = pending_comments[last_blank + 1..].to_vec();
                } else if kind == YamlKind::Builder && !pending_comments.is_empty() {
                    header.append(&mut pending_comments);
                }
                saw_first_key = true;
            }
            let leading = pending_comments
                .drain(..)
                .skip_while(String::is_empty)
                .collect::<Vec<_>>();
            entries.push(Entry {
                key,
                leading_comments: leading,
                body_lines: vec![trimmed_end.to_owned()],
                has_inline_comment: has_inline,
            });
            if opens_block_scalar(trimmed_end) {
                in_block_scalar = Some(0);
            }
            i += 1;
            continue;
        }

        if !saw_first_key {
            pending_comments.push(trimmed_end.to_owned());
            i += 1;
            continue;
        }

        // Column-0 comment or blank line after a key: could belong to next key or be trailing footer.
        if trimmed_end.is_empty() || trimmed_end.starts_with('#') {
            // Peek ahead to see if this is a top-level comment attached to a future top-level key
            // or a comment nested inside the current entry.
            let mut j = i;
            while j < line_count {
                let peek = raw_lines[j].trim_end_matches([' ', '\t']);
                if peek.is_empty() || peek.starts_with('#') {
                    j += 1;
                } else {
                    break;
                }
            }
            let next_is_top_key = j < line_count
                && parse_top_level_key(raw_lines[j].trim_end_matches([' ', '\t'])).is_some();
            if next_is_top_key || j == line_count {
                pending_comments.push(trimmed_end.to_owned());
            } else if let Some(last) = entries.last_mut() {
                last.body_lines.push(trimmed_end.to_owned());
            }
            i += 1;
            continue;
        }

        if let Some(last) = entries.last_mut() {
            last.body_lines.push(trimmed_end.to_owned());
            if opens_block_scalar(trimmed_end) {
                in_block_scalar = Some(indent_of(line));
            }
        }
        i += 1;
    }

    // Preserve any trailing comment block at EOF as footer (e.g., commented examples in ymb.yaml).
    let trailing_footer: Vec<String> = pending_comments
        .into_iter()
        .skip_while(String::is_empty)
        .collect();

    if entries.is_empty() {
        let mut out = clean_body_lines(header);
        if !trailing_footer.is_empty() {
            if !out.is_empty() {
                out.push(String::new());
            }
            out.extend(clean_body_lines(trailing_footer));
        }
        let content = if out.is_empty() {
            String::new()
        } else {
            format!("{}\n", out.join("\n"))
        };
        return Ok(YamlFixOutcome {
            changed: content != source,
            content,
            reordered: false,
            removed_keys: Vec::new(),
        });
    }

    let orig_order: Vec<String> = entries.iter().map(|e| e.key.clone()).collect();
    let mut removed_keys = Vec::new();
    let orig_map = parsed_orig.as_ref().and_then(Value::as_object);

    // Prune useless/default top-level keys only when uncommented.
    let mut kept = Vec::with_capacity(entries.len());
    for mut entry in entries {
        entry.body_lines = clean_body_lines(entry.body_lines);
        let has_comments = !entry.leading_comments.is_empty()
            || entry.has_inline_comment
            || entry
                .body_lines
                .iter()
                .skip(1)
                .any(|l| l.trim_start().starts_with('#') || has_unquoted_hash(l));
        if prune_useless
            && !has_comments
            && let Some(map) = orig_map
            && let Some(val) = map.get(&entry.key)
            && is_useless_default(kind, &entry.key, val)
        {
            removed_keys.push(entry.key);
            continue;
        }
        kept.push(entry);
    }

    // Stable sort by (group, key priority within group), preserving original order for unknown keys.
    let mut indexed: Vec<(usize, Entry)> = kept.into_iter().enumerate().collect();
    indexed.sort_by_key(|(orig_idx, e)| {
        let (g, k) = group_slot(kind, &e.key);
        (g, k, *orig_idx)
    });

    let new_order: Vec<String> = indexed.iter().map(|(_, e)| e.key.clone()).collect();
    let orig_kept: Vec<String> = orig_order
        .into_iter()
        .filter(|k| !removed_keys.contains(k))
        .collect();
    let reordered = new_order != orig_kept;

    // Reassemble with blank-line separation between distinct groups, multi-line sections, and commented entries.
    let mut out_lines: Vec<String> = clean_body_lines(header);
    let mut prev_group: Option<usize> = None;
    let mut prev_multiline = false;
    for (_, entry) in indexed {
        let (group, _) = group_slot(kind, &entry.key);
        let is_multiline = entry.body_lines.len() > 1;
        let need_blank = match prev_group {
            None => false,
            Some(pg) => {
                pg != group
                    || !entry.leading_comments.is_empty()
                    || (prev_multiline && is_multiline)
            }
        };
        if need_blank && !out_lines.is_empty() {
            out_lines.push(String::new());
        } else if prev_group.is_none() && !out_lines.is_empty() {
            // Keep header comments snug above `configVersion:` unless header ends with blank line.
            if kind != YamlKind::Builder && !entry.leading_comments.is_empty() {
                out_lines.push(String::new());
            }
        }
        out_lines.extend(clean_body_lines(entry.leading_comments));
        out_lines.extend(entry.body_lines);
        prev_group = Some(group);
        prev_multiline = is_multiline;
    }

    let footer = clean_body_lines(trailing_footer);
    if !footer.is_empty() {
        if !out_lines.is_empty() {
            out_lines.push(String::new());
        }
        out_lines.extend(footer);
    }

    let content = format!("{}\n", out_lines.join("\n"));

    // Safety gate: re-parse and verify every surviving key preserves exact semantics.
    if let Some(orig_val) = &parsed_orig {
        let next_val = config::parse_yaml_str(path, &content)?;
        if let (Some(om), Some(nm)) = (orig_val.as_object(), next_val.as_object()) {
            for (k, v) in om {
                if removed_keys.contains(k) {
                    continue;
                }
                if nm.get(k) != Some(v) {
                    // Abort rewrite safely if anything diverged semantically.
                    return Ok(YamlFixOutcome {
                        content: source.to_owned(),
                        changed: false,
                        reordered: false,
                        removed_keys: Vec::new(),
                    });
                }
            }
        }
    }

    Ok(YamlFixOutcome {
        changed: content != source,
        content,
        reordered,
        removed_keys,
    })
}
