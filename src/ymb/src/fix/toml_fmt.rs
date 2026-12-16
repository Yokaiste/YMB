use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::Path,
};

use ymb_sdk::{Diagnostic, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TomlKind {
    Workspace,
    Crate,
    ManagedGenerator,
}

#[derive(Debug, Default)]
pub struct TomlFixOutcome {
    pub content: String,
    pub changed: bool,
    pub removed_keys: Vec<String>,
}

struct Section {
    header: Option<String>,
    leading_comments: Vec<String>,
    body_lines: Vec<String>,
}

fn section_rank(kind: TomlKind, header: Option<&str>) -> (usize, String) {
    let Some(h) = header else {
        return (0, String::new());
    };
    let name = h
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    let rank = match kind {
        TomlKind::Workspace => match name {
            "workspace" => 1,
            "workspace.package" => 2,
            s if s.starts_with("workspace.metadata") => 3,
            "workspace.dependencies" => 4,
            s if s.starts_with("workspace.lints.rust") => 5,
            s if s.starts_with("workspace.lints") => 6,
            s if s.starts_with("profile.") => 7,
            _ => 8,
        },
        TomlKind::Crate | TomlKind::ManagedGenerator => match name {
            "package" => 1,
            "lib" => 2,
            "bin" => 3,
            "test" => 4,
            "features" => 5,
            "dependencies" => 6,
            "dev-dependencies" => 7,
            "build-dependencies" => 8,
            s if s.starts_with("target.") => 9,
            s if s.starts_with("lints") => 10,
            s if s.starts_with("profile.") => 11,
            _ => 12,
        },
    };
    (rank, name.to_owned())
}

fn should_sort_section_keys(header: Option<&str>) -> bool {
    let Some(h) = header else { return false };
    let name = h
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    matches!(
        name,
        "workspace.dependencies"
            | "dependencies"
            | "dev-dependencies"
            | "build-dependencies"
            | "workspace.lints.rust"
            | "workspace.lints.clippy"
    )
}

fn is_inherited_managed_key(header: Option<&str>, key: &str) -> bool {
    let Some(h) = header else { return false };
    let name = h
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    name == "package"
        && matches!(
            key,
            "version" | "edition" | "rust-version" | "license" | "license-file" | "repository"
        )
}

fn toml_key_of(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
        return None;
    }
    let eq = trimmed.find('=')?;
    let key = trimmed[..eq].trim().trim_matches('"').trim_matches('\'');
    (!key.is_empty()).then_some(key)
}

fn clean_lines(lines: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(lines.len());
    let mut prev_blank = false;
    for raw in lines {
        let l = raw.trim_end_matches([' ', '\t']).to_owned();
        let blank = l.is_empty();
        if blank && prev_blank {
            continue;
        }
        prev_blank = blank;
        out.push(l);
    }
    while out.first().is_some_and(String::is_empty) {
        out.remove(0);
    }
    while out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    out
}

fn sort_key_entries(lines: Vec<String>) -> Vec<String> {
    struct KeyBlock {
        key: String,
        comments: Vec<String>,
        lines: Vec<String>,
    }

    let mut blocks: Vec<KeyBlock> = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    let mut bracket_depth: i32 = 0;

    for raw in lines {
        let trimmed = raw.trim();
        if bracket_depth > 0 {
            for b in trimmed.bytes() {
                match b {
                    b'[' | b'{' => bracket_depth += 1,
                    b']' | b'}' => bracket_depth -= 1,
                    _ => {}
                }
            }
            if let Some(last) = blocks.last_mut() {
                last.lines.push(raw);
            }
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            if !trimmed.is_empty() {
                pending.push(raw);
            }
            continue;
        }
        if let Some(key) = toml_key_of(&raw) {
            let mut delta = 0i32;
            let mut in_str = false;
            let mut esc = false;
            for b in trimmed.bytes() {
                if esc {
                    esc = false;
                    continue;
                }
                if b == b'\\' && in_str {
                    esc = true;
                    continue;
                }
                if b == b'"' {
                    in_str = !in_str;
                    continue;
                }
                if !in_str {
                    match b {
                        b'[' | b'{' => delta += 1,
                        b']' | b'}' => delta -= 1,
                        _ => {}
                    }
                }
            }
            bracket_depth = delta.max(0);
            blocks.push(KeyBlock {
                key: key.to_ascii_lowercase(),
                comments: std::mem::take(&mut pending),
                lines: vec![raw],
            });
        } else if let Some(last) = blocks.last_mut() {
            last.lines.push(raw);
        } else {
            pending.push(raw);
        }
    }

    blocks.sort_by(|a, b| a.key.cmp(&b.key));
    let mut out = Vec::new();
    for b in blocks {
        out.extend(b.comments);
        out.extend(b.lines);
    }
    out.extend(pending);
    out
}

pub fn organize_toml(
    path: &Path,
    source: &str,
    kind: TomlKind,
    prune_useless: bool,
) -> Result<TomlFixOutcome> {
    // Validate original TOML first.
    let _: toml::Value = toml::from_str(source).map_err(|e| {
        Diagnostic::new("ConfigError", format!("TOML syntax error: {e}"), "").at(path)
    })?;

    let normalized = source.replace("\r\n", "\n");
    let mut sections: Vec<Section> = Vec::new();
    let mut pending_comments: Vec<String> = Vec::new();
    let mut preamble: Vec<String> = Vec::new();
    let mut saw_header = false;

    for raw in normalized.lines() {
        let line = raw.trim_end_matches([' ', '\t']);
        let trimmed = line.trim();
        let is_header = trimmed.starts_with('[')
            && trimmed.ends_with(']')
            && !trimmed.contains('=')
            && !trimmed.starts_with("[\"");
        if is_header {
            if !saw_header {
                if let Some(last_blank) = pending_comments.iter().rposition(String::is_empty) {
                    preamble.extend(pending_comments[..last_blank].iter().cloned());
                    pending_comments = pending_comments[last_blank + 1..].to_vec();
                }
                saw_header = true;
            }
            let leading = clean_lines(std::mem::take(&mut pending_comments));
            sections.push(Section {
                header: Some(trimmed.to_owned()),
                leading_comments: leading,
                body_lines: Vec::new(),
            });
        } else if !saw_header || trimmed.starts_with('#') || trimmed.is_empty() {
            pending_comments.push(line.to_owned());
        } else if let Some(last) = sections.last_mut() {
            if !pending_comments.is_empty() {
                last.body_lines
                    .extend(std::mem::take(&mut pending_comments));
            }
            last.body_lines.push(line.to_owned());
        }
    }

    let trailing = clean_lines(pending_comments);
    let preamble = clean_lines(preamble);

    let mut removed_keys = Vec::new();
    let mut processed: Vec<(usize, Section)> = Vec::with_capacity(sections.len());
    for (idx, mut sec) in sections.into_iter().enumerate() {
        let mut body = clean_lines(sec.body_lines);
        if prune_useless && kind == TomlKind::ManagedGenerator {
            let mut filtered = Vec::with_capacity(body.len());
            for line in body {
                if let Some(k) = toml_key_of(&line)
                    && !line.contains('#')
                    && is_inherited_managed_key(sec.header.as_deref(), k)
                {
                    removed_keys.push(k.to_owned());
                    continue;
                }
                filtered.push(line);
            }
            body = clean_lines(filtered);
            if body.is_empty() && sec.leading_comments.is_empty() {
                if let Some(h) = &sec.header {
                    removed_keys.push(h.clone());
                }
                continue;
            }
        }
        if should_sort_section_keys(sec.header.as_deref()) {
            body = sort_key_entries(body);
        }
        sec.body_lines = body;
        processed.push((idx, sec));
    }

    processed.sort_by(|(ia, a), (ib, b)| {
        section_rank(kind, a.header.as_deref())
            .cmp(&section_rank(kind, b.header.as_deref()))
            .then_with(|| ia.cmp(ib))
    });

    let mut out: Vec<String> = Vec::new();
    if !preamble.is_empty() {
        out.extend(preamble);
    }
    for (_, sec) in processed {
        if !out.is_empty() {
            out.push(String::new());
        }
        out.extend(sec.leading_comments);
        if let Some(h) = sec.header {
            out.push(h);
        }
        out.extend(sec.body_lines);
    }
    if !trailing.is_empty() {
        if !out.is_empty() {
            out.push(String::new());
        }
        out.extend(trailing);
    }

    let content = if out.is_empty() {
        String::new()
    } else {
        format!("{}\n", out.join("\n"))
    };

    // Safety gate: verify resulting TOML parses cleanly.
    if toml::from_str::<toml::Value>(&content).is_err() {
        return Ok(TomlFixOutcome {
            content: source.to_owned(),
            changed: false,
            removed_keys: Vec::new(),
        });
    }

    Ok(TomlFixOutcome {
        changed: content != source,
        content,
        removed_keys,
    })
}

/// Scans `[workspace.dependencies]` in root `Cargo.toml` against all workspace member `Cargo.toml`
/// files and returns any workspace dependency key that no member references.
pub fn find_unused_workspace_deps(root: &Path) -> Vec<String> {
    let root_toml = root.join("Cargo.toml");
    let Ok(text) = fs::read_to_string(&root_toml) else {
        return Vec::new();
    };
    let Ok(val) = toml::from_str::<toml::Value>(&text) else {
        return Vec::new();
    };
    let Some(ws) = val.get("workspace").and_then(toml::Value::as_table) else {
        return Vec::new();
    };
    let declared: BTreeSet<String> = ws
        .get("dependencies")
        .and_then(toml::Value::as_table)
        .map(|t| t.keys().cloned().collect())
        .unwrap_or_default();
    if declared.is_empty() {
        return Vec::new();
    }
    let members: Vec<String> = ws
        .get("members")
        .and_then(toml::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();

    let mut used = HashSet::new();
    for m in members {
        let member_toml = root.join(&m).join("Cargo.toml");
        let Ok(mtxt) = fs::read_to_string(&member_toml) else {
            continue;
        };
        let Ok(mval) = toml::from_str::<toml::Value>(&mtxt) else {
            continue;
        };
        collect_used_dep_keys(&mval, &mut used);
    }

    declared.into_iter().filter(|k| !used.contains(k)).collect()
}

fn collect_used_dep_keys(val: &toml::Value, used: &mut HashSet<String>) {
    let Some(tbl) = val.as_table() else { return };
    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(deps) = tbl.get(section).and_then(toml::Value::as_table) {
            for (k, v) in deps {
                used.insert(k.clone());
                if let Some(pkg) = v
                    .as_table()
                    .and_then(|t| t.get("package"))
                    .and_then(toml::Value::as_str)
                {
                    used.insert(pkg.to_owned());
                }
            }
        }
    }
    if let Some(targets) = tbl.get("target").and_then(toml::Value::as_table) {
        for tv in targets.values() {
            collect_used_dep_keys(tv, used);
        }
    }
}
