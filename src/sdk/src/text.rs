use serde::{Deserialize, Serialize};
use similar::{Algorithm, DiffOp, capture_diff_slices};

use crate::{Diagnostic, Result, t};

#[derive(Clone, Copy, Debug)]
pub struct DiffBudget {
    pub max_work: u64,
    pub max_side_bytes: usize,
    pub max_combined_bytes: usize,
}

impl Default for DiffBudget {
    fn default() -> Self {
        Self {
            max_work: 50_000_000,
            max_side_bytes: 4_000_000,
            max_combined_bytes: 6_000_000,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextEdit {
    pub start: usize,
    pub end: usize,
    pub replacement: String,
}

pub fn changes(before: &str, after: &str, budget: DiffBudget) -> Result<Vec<TextEdit>> {
    if before == after {
        return Ok(Vec::new());
    }
    let common = before
        .bytes()
        .zip(after.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let prefix_byte = before.as_bytes()[..common]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |at| at + 1);
    let prefix = before.as_bytes()[..prefix_byte]
        .iter()
        .filter(|&&b| b == b'\n')
        .count();
    let common_suffix = before.as_bytes()[prefix_byte..]
        .iter()
        .rev()
        .zip(after.as_bytes()[prefix_byte..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let suf_before = before.len() - common_suffix;
    let suf_after = after.len() - common_suffix;
    let on_boundary = |bytes: &[u8], at: usize| at == prefix_byte || bytes[at - 1] == b'\n';
    let suffix =
        if on_boundary(before.as_bytes(), suf_before) && on_boundary(after.as_bytes(), suf_after) {
            common_suffix
        } else {
            before.as_bytes()[suf_before..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(0, |at| common_suffix - at - 1)
        };
    let left = &before[prefix_byte..before.len() - suffix];
    let right = &after[prefix_byte..after.len() - suffix];
    if left.len().max(right.len()) > budget.max_side_bytes
        || left.len().saturating_add(right.len()) > budget.max_combined_bytes
    {
        return Err(budget_error());
    }
    let a: Vec<&str> = left.split_inclusive('\n').collect();
    let b: Vec<&str> = right.split_inclusive('\n').collect();
    if (a.len() as u64).saturating_mul(b.len() as u64) > budget.max_work {
        return Err(budget_error());
    }
    let mut edits = Vec::new();
    for op in capture_diff_slices(Algorithm::Myers, &a, &b) {
        match op {
            DiffOp::Equal { .. } => (),
            DiffOp::Delete {
                old_index, old_len, ..
            } => edits.push(TextEdit {
                start: prefix + old_index,
                end: prefix + old_index + old_len,
                replacement: String::new(),
            }),
            DiffOp::Insert {
                old_index,
                new_index,
                new_len,
            } => edits.push(TextEdit {
                start: prefix + old_index,
                end: prefix + old_index,
                replacement: b[new_index..new_index + new_len].concat(),
            }),
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => edits.push(TextEdit {
                start: prefix + old_index,
                end: prefix + old_index + old_len,
                replacement: b[new_index..new_index + new_len].concat(),
            }),
        }
    }
    Ok(edits)
}

pub fn apply(before: &str, edits: &[TextEdit]) -> Result<String> {
    let mut lines = before.split_inclusive('\n');
    let mut out = String::with_capacity(before.len());
    let mut cursor = 0;
    let invalid = || conflict(t!(text_apply_overlap));
    for edit in edits {
        if edit.start < cursor || edit.start > edit.end {
            return Err(invalid());
        }
        for _ in cursor..edit.start {
            out.push_str(lines.next().ok_or_else(invalid)?);
        }
        if edit.end > edit.start {
            lines.nth(edit.end - edit.start - 1).ok_or_else(invalid)?;
        }
        out.push_str(&edit.replacement);
        cursor = edit.end;
    }
    out.extend(lines);
    Ok(out)
}

pub fn merge(before: &str, contributions: &[&str], budget: DiffBudget) -> Result<String> {
    let mut combined: Vec<TextEdit> = Vec::new();
    for contribution in contributions {
        for edit in changes(before, contribution, budget)? {
            let mut inherited = false;
            for existing in &mut combined {
                if *existing == edit {
                    inherited = true;
                    break;
                }
                if overlaps(existing, &edit) {
                    if existing.start == existing.end
                        && edit.start == edit.end
                        && existing.start == edit.start
                    {
                        let a = &existing.replacement;
                        let b = &edit.replacement;
                        if (b.ends_with('\n') && a.starts_with(b))
                            || (a.ends_with('\n') && b.starts_with(a))
                        {
                            if b.len() > a.len() {
                                *existing = edit.clone();
                            }
                            inherited = true;
                            break;
                        }
                    }
                    return Err(conflict(t!(text_merge_overlap, line = edit.start + 1)));
                }
            }
            if !inherited {
                combined.push(edit);
            }
        }
    }
    combined.sort_by_key(|e| (e.start, e.end));
    apply(before, &combined)
}

fn overlaps(a: &TextEdit, b: &TextEdit) -> bool {
    match (a.start == a.end, b.start == b.end) {
        (true, true) => a.start == b.start,
        (true, false) => a.start > b.start && a.start < b.end,
        (false, true) => b.start > a.start && b.start < a.end,
        _ => a.start.max(b.start) < a.end.min(b.end),
    }
}

fn budget_error() -> Box<Diagnostic> {
    Diagnostic::new(
        "ConflictError",
        t!(text_diff_budget),
        t!(text_diff_budget_hint),
    )
    .code("E27")
}

fn conflict(reason: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::new("ConflictError", reason, t!(common_conflict_hint))
}

#[cfg(feature = "regex")]
pub fn escape_regex(value: &str) -> String {
    regex::escape(value)
}

pub fn csv_cell(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str("\\n");
            }
            '\n' => out.push_str("\\n"),
            '"' => out.push_str("\"\""),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

pub mod generated {
    use crate::{Diagnostic, Result, t, text::DiffBudget};
    use std::{
        collections::{BTreeMap, BTreeSet, HashSet},
        ops::Range,
    };

    #[derive(Clone, Debug)]
    pub struct Region<'a> {
        pub id: &'a str,
        pub source_path: Option<&'a str>,
        pub full: Range<usize>,
        pub inner: Range<usize>,
    }

    pub fn regions(source: &str) -> Result<Vec<Region<'_>>> {
        let mut result = Vec::new();
        let mut active: Option<(&str, usize, usize, Option<&str>, bool)> = None;
        let content = source.strip_prefix('\u{feff}').unwrap_or(source);
        let mut offset = source.len() - content.len();
        let mut ids = HashSet::new();
        for line in content.split_inclusive('\n') {
            let text = line.trim();
            if let Some(id) = text.strip_prefix("// YMB GENERATED BLOCK START | ") {
                if active.is_some() || !ids.insert(id) {
                    return Err(error(t!(text_region_duplicate)));
                }
                active = Some((id, offset, offset + line.len(), None, true));
            } else if let Some(id) = text.strip_prefix("// YMB GENERATED BLOCK END | ") {
                let Some((owner, start, inner_start, source_path, _)) = active.take() else {
                    return Err(error(t!(text_region_end_orphan)));
                };
                if id != owner {
                    return Err(error(t!(text_region_mismatch)));
                }
                result.push(Region {
                    id: owner,
                    source_path,
                    full: start..offset + line.len(),
                    inner: inner_start..offset,
                });
            } else if text == "//" || text.starts_with("// ") {
                if let Some(path) = text.strip_prefix("// Source: ")
                    && let Some(active) = active.as_mut()
                    && active.4
                    && active.3.is_none()
                {
                    active.3 = Some(path);
                }
            } else if let Some(active) = active.as_mut() {
                active.4 = false;
            }
            offset += line.len();
        }
        if active.is_some() {
            return Err(error(t!(text_region_start_orphan)));
        }
        Ok(result)
    }

    pub fn markers(owner: &str) -> Result<(String, String)> {
        if owner.is_empty() || owner.trim() != owner || owner.contains(['\r', '\n']) {
            return Err(error(t!(text_region_owner_invalid)));
        }
        Ok((
            format!("// YMB GENERATED BLOCK START | {owner}"),
            format!("// YMB GENERATED BLOCK END | {owner}"),
        ))
    }

    pub fn render(
        owner: &str,
        blocks: &[String],
        title: Option<&str>,
        source_path: Option<&str>,
    ) -> Result<String> {
        let (start, end) = markers(owner)?;
        let mut text = format!("{start}\n");
        if let Some(title) = title {
            for line in title.lines() {
                if line.contains("GENERATED BLOCK START | ")
                    || line.contains("GENERATED BLOCK END | ")
                    || line.trim_start().starts_with("Source: ")
                {
                    return Err(error(t!(text_region_duplicate)));
                }
                text.push_str(&format!("// {line}\n"));
            }
        }
        if let Some(path) = source_path {
            if path.contains(['\r', '\n'])
                || path.contains("GENERATED BLOCK START | ")
                || path.contains("GENERATED BLOCK END | ")
            {
                return Err(error(t!(text_region_source_invalid)));
            }
            text.push_str(&format!("// Source: {path}\n"));
        }
        text.push('\n');
        for block in blocks {
            for line in block.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with("// ")
                    && (trimmed.contains("GENERATED BLOCK START | ")
                        || trimmed.contains("GENERATED BLOCK END | "))
                {
                    return Err(error(t!(text_region_duplicate)));
                }
            }
            text.push_str(block);
            if !block.ends_with('\n') {
                text.push('\n');
            }
        }
        text.push_str(&end);
        text.push('\n');
        Ok(text)
    }

    fn strip_with_regions(source: &str, list: &[Region<'_>]) -> String {
        let mut out = String::with_capacity(source.len());
        let mut cursor = 0;
        for r in list {
            out.push_str(&source[cursor..r.full.start]);
            cursor = r.full.end;
        }
        out.push_str(&source[cursor..]);
        out
    }

    pub fn strip(source: &str) -> Result<String> {
        Ok(strip_with_regions(source, &regions(source)?))
    }

    pub fn upsert(source: &str, generated: &str, owner: &str) -> Result<String> {
        let supplied = regions(generated)?;
        if supplied.len() != 1 || supplied[0].id != owner {
            return Err(error(t!(text_region_upsert_invalid)));
        }
        let list = regions(source)?;
        if let Some(region) = list.iter().find(|r| r.id == owner) {
            let tail = &source[region.full.end..];
            let mut out = String::with_capacity(source.len() + generated.len() + 1);
            out.push_str(&source[..region.full.start]);
            out.push_str(generated);
            if !tail.is_empty() && !generated.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(tail);
            Ok(out)
        } else {
            let sep = if source.is_empty() || source.ends_with('\n') {
                ""
            } else {
                "\n"
            };
            Ok(format!("{source}{sep}{generated}"))
        }
    }

    pub fn merge(
        base: &str,
        current: &str,
        next: &str,
        owners: &[String],
        budget: DiffBudget,
    ) -> Result<Option<String>> {
        let original = regions(base)?;
        let existing = regions(current)?;
        let incoming = regions(next)?;
        let base_plain = strip_with_regions(base, &original);
        let next_plain = strip_with_regions(next, &incoming);
        if next_plain != base_plain
            && !(!base_plain.ends_with('\n') && next_plain == format!("{base_plain}\n"))
        {
            return Ok(None);
        }
        let orig_map: BTreeMap<_, _> = original.iter().map(|r| (r.id, r)).collect();
        let cur_map: BTreeMap<_, _> = existing.iter().map(|r| (r.id, r)).collect();
        let next_map: BTreeMap<_, _> = incoming.iter().map(|r| (r.id, r)).collect();
        let ids: BTreeSet<_> = orig_map.keys().chain(next_map.keys()).copied().collect();
        let current_plain = strip_with_regions(current, &existing);
        let mut edits: BTreeMap<(usize, usize), String> = BTreeMap::new();
        let mut additions = Vec::new();
        let same = |a: Option<&str>, b: Option<&str>| match (a, b) {
            (Some(a), Some(b)) => {
                a.trim_end_matches(['\r', '\n']) == b.trim_end_matches(['\r', '\n'])
            }
            (None, None) => true,
            _ => false,
        };
        for id in ids {
            let (before, after, present) = (orig_map.get(id), next_map.get(id), cur_map.get(id));
            let old_text = before.map(|r| &base[r.full.clone()]);
            let next_text = after.map(|r| &next[r.full.clone()]);
            let cur_text = present.map(|r| &current[r.full.clone()]);
            if same(old_text, next_text) {
                continue;
            }
            let owned = owners.iter().any(|o| {
                id == o
                    || id.starts_with(&format!("{o} |"))
                    || before.is_some_and(|r| r.source_path == Some(o.as_str()))
                    || (before.is_none()
                        && after.is_some_and(|r| r.source_path == Some(o.as_str())))
            });
            if !owned {
                return Err(error(t!(text_region_foreign, id = id)));
            }
            if !same(cur_text, old_text) && !same(cur_text, next_text) {
                return Err(error(t!(text_region_conflict, id = id)));
            }
            if same(cur_text, next_text) {
                continue;
            }
            if let Some(present) = present {
                edits.insert(
                    (present.full.start, present.full.end),
                    next_text.unwrap_or("").to_owned(),
                );
            } else if let Some(after) = after {
                additions.push((after.full.start, *after));
            }
        }
        additions.sort_by_key(|(start, _)| *start);
        let mut plain_changes = None;
        let same_plain = current_plain == base_plain;
        let mut preceding = incoming.iter().peekable();
        let mut skipped = 0;
        for (_, region) in additions {
            while let Some(item) = preceding.next_if(|item| item.full.end <= region.full.start) {
                skipped += item.full.len();
            }
            let offset = (region.full.start - skipped).min(base_plain.len());
            let at = if offset == base_plain.len() {
                current.len()
            } else {
                let target = if same_plain {
                    offset
                } else {
                    if plain_changes.is_none() {
                        plain_changes =
                            Some(crate::text::changes(&base_plain, &current_plain, budget)?);
                    }
                    let line = base_plain[..offset].bytes().filter(|&b| b == b'\n').count();
                    let mut shifted = line as isize;
                    for edit in plain_changes.as_ref().unwrap() {
                        if edit.start < line && line < edit.end {
                            return Err(error(t!(text_region_insert_overlap)));
                        }
                        if edit.end <= line {
                            shifted += edit.replacement.split_inclusive('\n').count() as isize
                                - (edit.end - edit.start) as isize;
                        }
                    }
                    current_plain
                        .split_inclusive('\n')
                        .take(shifted.max(0) as usize)
                        .map(str::len)
                        .sum::<usize>()
                        .max(
                            current_plain.len()
                                - current_plain.trim_start_matches('\u{feff}').len(),
                        )
                };
                let (mut left, mut cursor, mut location) = (target, 0, None);
                for ex in &existing {
                    let gap = ex.full.start - cursor;
                    if left < gap {
                        location = Some(cursor + left);
                        break;
                    }
                    left -= gap;
                    cursor = ex.full.end;
                }
                location.unwrap_or(cursor + left)
            };
            let text = edits.entry((at, at)).or_default();
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&next[region.full.clone()]);
        }
        let mut out = String::with_capacity(current.len() + next.len());
        let mut cursor = 0;
        for ((start, end), replacement) in edits {
            if start < cursor || end > current.len() {
                return Err(error(t!(text_region_edit_overlap)));
            }
            out.push_str(&current[cursor..start]);
            if start == end
                && !replacement.is_empty()
                && out != "\u{feff}"
                && out.as_bytes().last().is_some_and(|&b| b != b'\n')
            {
                out.push('\n');
            }
            out.push_str(&replacement);
            if !replacement.is_empty() && !replacement.ends_with('\n') && end < current.len() {
                out.push('\n');
            }
            cursor = end;
        }
        out.push_str(&current[cursor..]);
        Ok(Some(out))
    }

    fn error(reason: impl Into<String>) -> Box<Diagnostic> {
        Diagnostic::new("ConflictError", reason, t!(text_region_hint))
    }
}

pub mod localisation {
    pub use crate::text::csv_cell as cell;
    use crate::{Diagnostic, Result, t};
    use std::collections::{BTreeMap, HashMap, HashSet};

    fn parts(line: &str) -> (&str, &str, &str) {
        let record = line.strip_prefix('\u{feff}').unwrap_or(line);
        let body = record
            .strip_suffix("\r\n")
            .or_else(|| record.strip_suffix('\n'))
            .unwrap_or(record);
        (
            &line[..line.len() - record.len()],
            body,
            &record[body.len()..],
        )
    }

    fn parse_quoted_field(s: &str) -> Option<(String, &str)> {
        let rest = s.strip_prefix('"')?;
        let mut out = String::new();
        let mut chars = rest.char_indices().peekable();
        while let Some((idx, ch)) = chars.next() {
            if ch == '\r' || ch == '\n' {
                return None;
            }
            if ch == '"' {
                if chars.peek().is_some_and(|&(_, next)| next == '"') {
                    chars.next();
                    out.push('"');
                } else {
                    return Some((out, &rest[idx + 1..]));
                }
            } else {
                out.push(ch);
            }
        }
        None
    }

    pub fn row(line: &str) -> Option<(String, String)> {
        let (_, body, _) = parts(line);
        let (first, after) = parse_quoted_field(body)?;
        let after = after.strip_prefix(';')?;
        let (second, tail) = parse_quoted_field(after)?;
        tail.is_empty().then_some((first, second))
    }

    pub fn replace_row(line: &str, token: &str, text: &str) -> String {
        let (prefix, _, ending) = parts(line);
        format!("{prefix}{};{}{ending}", cell(token), cell(text))
    }

    pub fn validate_token(token: &str) -> Result<()> {
        if token == "TOKEN" {
            return Err(Diagnostic::new(
                "ConfigError",
                t!(text_loc_token_reserved),
                t!(text_loc_token_hint),
            ));
        }
        if token.trim().is_empty()
            || token.trim() != token
            || token.encode_utf16().count() > 10
            || token.chars().any(char::is_control)
            || token.contains(['"', ';'])
        {
            return Err(Diagnostic::new(
                "ConfigError",
                t!(text_loc_token_invalid, token = token),
                t!(text_loc_token_hint),
            ));
        }
        Ok(())
    }

    /// Mutable WARNO `;`-delimited localisation CSV preserving BOM, CRLF/LF, and untouched rows.
    pub struct Dictionary {
        lines: Vec<String>,
        newline: &'static str,
        bom: bool,
        index: HashMap<String, Vec<usize>>,
    }

    impl Dictionary {
        pub fn parse(content: &str) -> Self {
            let bom = content.starts_with('\u{feff}');
            let rest = content.strip_prefix('\u{feff}').unwrap_or(content);
            let mut lines: Vec<String> = rest.split_inclusive('\n').map(str::to_owned).collect();
            if lines.is_empty() {
                lines.push("\"TOKEN\";\"REFTEXT\"\n".into());
            }
            let newline = if lines[0].ends_with("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            let index = Self::build_index(&lines);
            Self {
                lines,
                newline,
                bom,
                index,
            }
        }

        fn build_index(lines: &[String]) -> HashMap<String, Vec<usize>> {
            let mut index = HashMap::new();
            for (pos, line) in lines.iter().enumerate() {
                if let Some((token, _)) = row(line) {
                    index.entry(token).or_insert_with(Vec::new).push(pos);
                }
            }
            index
        }

        pub fn upsert(&mut self, token: &str, text: &str) {
            if let Some(positions) = self.index.get_mut(token) {
                let first = positions[0];
                self.lines[first] = replace_row(&self.lines[first], token, text);
                for dup in positions.drain(1..) {
                    self.lines[dup].clear();
                }
                return;
            }
            let mut ending = self.newline;
            if let Some(last) = self.lines.iter_mut().rev().find(|l| !l.is_empty())
                && !last.ends_with('\n')
            {
                last.push_str(self.newline);
                ending = "";
            }
            self.index.insert(token.to_owned(), vec![self.lines.len()]);
            self.lines.push(replace_row(ending, token, text));
        }

        pub fn remove(&mut self, tokens: &HashSet<String>) {
            for token in tokens {
                if let Some(positions) = self.index.remove(token) {
                    for pos in positions {
                        self.lines[pos].clear();
                    }
                }
            }
        }

        pub fn contains(&self, token: &str) -> bool {
            self.index.contains_key(token)
        }

        pub fn tokens(&self) -> impl Iterator<Item = &str> {
            self.index.keys().map(String::as_str)
        }

        pub fn merge_csv(&mut self, csv_source: &str, mod_tag: Option<&str>) -> Result<()> {
            let mut seen = HashSet::new();
            for line in csv_source.lines() {
                if line.trim().is_empty() {
                    continue;
                }
                let (mut token, mut text) = row(line).ok_or_else(|| {
                    Diagnostic::new(
                        "ConfigError",
                        t!(text_loc_row_invalid, line = line),
                        t!(text_loc_row_hint),
                    )
                })?;
                if let Some(tag) = mod_tag {
                    token = token.replace("${modTag}", tag);
                    text = text.replace("${modTag}", tag);
                }
                if token == "TOKEN" && text == "REFTEXT" {
                    continue;
                }
                validate_token(&token)?;
                if !seen.insert(token.clone()) {
                    return Err(Diagnostic::new(
                        "ConfigError",
                        t!(text_loc_duplicate, token = token),
                        t!(common_fix_config),
                    ));
                }
                self.upsert(&token, &text);
            }
            Ok(())
        }

        /// Update only already-present tokens (returns `None` if nothing matched or changed).
        pub fn update_existing(
            content: &str,
            replacements: &BTreeMap<String, String>,
            require_together: &[Vec<String>],
        ) -> Result<Option<String>> {
            let mut seen = HashSet::new();
            let mut out = String::with_capacity(content.len());
            for line in content.split_inclusive('\n') {
                if let Some((token, _)) = row(line)
                    && let Some(text) = replacements.get(&token)
                {
                    if !seen.insert(token.clone()) {
                        return Err(Diagnostic::new(
                            "ConflictError",
                            t!(text_loc_duplicate, token = token),
                            t!(common_fix_config),
                        ));
                    }
                    out.push_str(&replace_row(line, &token, text));
                } else {
                    out.push_str(line);
                }
            }
            if seen.is_empty() {
                return Ok(None);
            }
            for group in require_together {
                let matched = group.iter().filter(|k| seen.contains(*k)).count();
                if matched > 0 && matched != group.len() {
                    return Err(Diagnostic::new(
                        "ConflictError",
                        t!(text_loc_incomplete_group),
                        t!(text_loc_group_hint),
                    ));
                }
            }
            Ok((out != content).then_some(out))
        }

        pub fn render(&self) -> String {
            let bom = if self.bom { "\u{feff}" } else { "" };
            let len = self.lines.iter().map(String::len).sum::<usize>() + bom.len();
            let mut out = String::with_capacity(len);
            out.push_str(bom);
            for line in &self.lines {
                out.push_str(line);
            }
            out
        }
    }
}
