use std::ops::Range;

use super::{Block, BlockKind, Kind, Lexer, Parser, scan, token_texts, values};
use crate::{Diagnostic, Result, t};

pub use super::{Field, fields, objects};

#[derive(Clone, Debug)]
pub struct Entry<'a> {
    pub span: Range<usize>,
    pub separator_end: usize,
    pub text: &'a str,
    pub type_name: Option<&'a str>,
}

pub fn direct_fields(source: &str) -> Result<Vec<Field<'_>>> {
    let Some(body) = first_body(source)? else {
        return Ok(Vec::new());
    };
    let mut parser = Parser::new(source, body.start + 1)?;
    let mut out = Vec::new();
    while parser.token.start < body.end - 1 && parser.token.kind != Kind::Eof {
        let (name, value) = parser.member()?;
        if let Some(value) = value {
            out.push(Field {
                name: name.text,
                span: name.start..value.end,
                value,
            });
        }
    }
    Ok(out)
}

pub fn trailing_comment<'a>(source: &'a str, field: &Field<'_>) -> Option<&'a str> {
    source
        .get(field.value.end..)?
        .split('\n')
        .next()?
        .trim_start()
        .strip_prefix("//")
        .map(str::trim)
}

pub fn deep_fields<'a>(source: &'a str, wanted: &str) -> Result<Vec<Field<'a>>> {
    Ok(edit_targets(source, |name| name == wanted, false)?.fields)
}

#[derive(Default)]
pub(super) struct EditTargets<'a> {
    pub fields: Vec<Field<'a>>,
    pub pairs: Vec<(&'a str, Range<usize>)>,
}

fn tuple_pair(source: &str, start: usize) -> Result<Option<(&str, Range<usize>)>> {
    let mut parser = Parser::new(source, start)?;
    if parser.token.text == ")" {
        return Ok(None);
    }
    let key = parser.token.start..parser.value_end()?;
    if !parser.take(",")? || parser.token.text == ")" {
        return Ok(None);
    }
    let value = parser.token.start..parser.value_end()?;
    parser.take(",")?;
    Ok((parser.token.text == ")").then_some((&source[key], value)))
}

/// Index a block once for all edits. WARNO stores key/value pairs both in
/// explicit MAP literals and in ordinary lists of two-element tuples.
pub(super) fn edit_targets(
    source: &str,
    wanted: impl Fn(&str) -> bool,
    include_pairs: bool,
) -> Result<EditTargets<'_>> {
    #[derive(Clone, Copy, Eq, PartialEq)]
    enum Frame {
        Object,
        Meta,
        List,
    }
    let mut lexer = Lexer::new(source, 0);
    let mut out = EditTargets::default();
    let mut stack: Vec<Frame> = Vec::new();
    let mut previous = "";
    loop {
        let tok = lexer.next_token()?;
        if tok.kind == Kind::Eof {
            break;
        }
        // Everything nested inside `meta (...)` stays metadata, never an edit target.
        let in_meta = stack.last() == Some(&Frame::Meta);
        match tok.text {
            "(" => {
                if include_pairs
                    && stack.last() == Some(&Frame::List)
                    && matches!(previous, "[" | ",")
                    && let Some(pair) = tuple_pair(source, tok.end)?
                {
                    out.pairs.push(pair);
                }
                stack.push(if in_meta || previous == "meta" {
                    Frame::Meta
                } else {
                    Frame::Object
                });
            }
            "[" => stack.push(if in_meta { Frame::Meta } else { Frame::List }),
            ")" | "]" => {
                stack.pop();
            }
            _ if stack.last() == Some(&Frame::Object)
                && tok.kind == Kind::Word
                && wanted(tok.text)
                && matches!(lexer.clone().next_token()?.text, "=" | ":") =>
            {
                let mut parser = Parser::new(source, tok.start)?;
                if let Ok((name, Some(value))) = parser.member() {
                    out.fields.push(Field {
                        name: name.text,
                        span: name.start..value.end,
                        value,
                    });
                }
            }
            _ => (),
        }
        previous = tok.text;
    }
    Ok(out)
}

pub fn first_body(source: &str) -> Result<Option<Range<usize>>> {
    let mut lexer = Lexer::new(source, 0);
    let first = lexer.next_token()?;
    if first.text == "(" {
        let second = lexer.next_token()?;
        let is_obj = if second.text == ")" {
            true
        } else if second.kind == Kind::Word {
            let third = lexer.next_token()?;
            matches!(third.text, "=" | ":" | "is")
                || (matches!(
                    second.text,
                    "export" | "private" | "public" | "unnamed" | "template"
                ) && third.kind == Kind::Word)
        } else {
            false
        };
        return Ok(if is_obj {
            Some(first.start..matching_end(source, first.start)?)
        } else {
            None
        });
    }
    Ok(scan(source)?.first().and_then(|b| b.body.clone()))
}

pub fn first_collection(source: &str) -> Result<Option<Range<usize>>> {
    let mut lexer = Lexer::new(source, 0);
    let mut prev: Option<(Kind, &str)> = None;
    loop {
        let tok = lexer.next_token()?;
        if tok.kind == Kind::Eof {
            return Ok(None);
        }
        if tok.text == "[" {
            let is_attr = match prev {
                Some((Kind::Symbol, ">" | "]" | ")")) => true,
                Some((Kind::Word, text)) => text != "MAP" && text != "is",
                _ => false,
            };
            if !is_attr {
                return Ok(Some(tok.start..matching_end(source, tok.start)?));
            }
            let end = matching_end(source, tok.start)?;
            lexer = Lexer::new(source, end);
            prev = Some((Kind::Symbol, "]"));
            continue;
        }
        prev = Some((tok.kind, tok.text));
    }
}

pub fn matching_end(source: &str, start: usize) -> Result<usize> {
    let mut lexer = Lexer::new(source, start);
    let close = match lexer.next_token()?.text {
        "(" => ")",
        "[" => "]",
        "{" => "}",
        _ => return Err(selector(t!(ndf_delimiter_open))),
    };
    let mut stack = vec![close];
    loop {
        let tok = lexer.next_token()?;
        match tok.text {
            "" => return Err(selector(t!(ndf_delimiter_unclosed))),
            "(" => stack.push(")"),
            "[" => stack.push("]"),
            "{" => stack.push("}"),
            ")" | "]" | "}" => {
                if stack.pop() != Some(tok.text) {
                    return Err(selector(t!(ndf_delimiter_mismatch)));
                }
                if stack.is_empty() {
                    return Ok(tok.end);
                }
            }
            _ => (),
        }
    }
}

pub fn entries(source: &str) -> Result<Vec<Entry<'_>>> {
    collect_entries(source, None)
}

pub fn entries_of_type<'a>(source: &'a str, name: &str) -> Result<Vec<Entry<'a>>> {
    collect_entries(source, Some(name))
}

fn collect_entries<'a>(source: &'a str, name: Option<&str>) -> Result<Vec<Entry<'a>>> {
    let mut out = Vec::new();
    visit_entries(source, |entry| {
        if name.is_none() || name == entry.type_name {
            out.push(entry);
        }
        Ok(())
    })?;
    Ok(out)
}

fn visit_entries<'a>(
    source: &'a str,
    mut on_entry: impl FnMut(Entry<'a>) -> Result<()>,
) -> Result<()> {
    let Some(range) = first_collection(source)? else {
        return Ok(());
    };
    let mut parser = Parser::new(source, range.start + 1)?;
    while parser.token.text != "]" {
        let start = parser.token.start;
        let (end, type_name) = parser.value_end_and_type()?;
        let sep_end = if parser.token.text == "," {
            parser.advance()?.end
        } else {
            end
        };
        on_entry(Entry {
            span: start..end,
            separator_end: sep_end,
            text: &source[start..end],
            type_name,
        })?;
        if sep_end == end && parser.token.text != "]" {
            return Err(selector(t!(ndf_list_commas)));
        }
    }
    Ok(())
}

pub fn split_path(path: &str) -> Result<Vec<String>> {
    let (mut parts, mut start, mut depth, mut quote, mut escaped) =
        (Vec::new(), 0, 0usize, None, false);
    for (at, ch) in path.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if quote.is_some() && ch == '\\' {
            escaped = true;
            continue;
        }
        if quote == Some(ch) {
            quote = None;
            continue;
        }
        if quote.is_none() && matches!(ch, '\'' | '"') {
            quote = Some(ch);
            continue;
        }
        if quote.is_some() {
            continue;
        }
        match ch {
            '[' => depth += 1,
            ']' => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| selector(t!(ndf_path_brackets)))?;
            }
            '.' if depth == 0 => {
                let part = path[start..at].trim();
                if part.is_empty() {
                    return Err(selector(t!(ndf_path_empty_segment)));
                }
                parts.push(part.into());
                start = at + 1;
            }
            _ => (),
        }
    }
    if depth != 0 || quote.is_some() {
        return Err(selector(t!(ndf_path_unclosed)));
    }
    let last = path[start..].trim();
    if start > 0 && last.is_empty() {
        return Err(selector(t!(ndf_path_empty_segment)));
    }
    if !last.is_empty() {
        parts.push(last.into());
    }
    if parts.is_empty() {
        return Err(selector(t!(ndf_path_empty)));
    }
    Ok(parts)
}

pub fn path_range(source: &str, path: &str) -> Result<Range<usize>> {
    path_segments(source, &split_path(path)?)
}

pub fn path_segments(source: &str, parts: &[String]) -> Result<Range<usize>> {
    let mut view = 0..source.len();
    let mut cursor = 0;
    if let Some(first) = parts.first().filter(|p| !p.starts_with('[')) {
        let blocks = scan(source);
        if first.starts_with('@')
            || blocks
                .as_ref()
                .is_ok_and(|bs| bs.iter().any(|b| b.name == Some(first.as_str())))
        {
            view = select_block(&blocks?, first)?.span.clone();
            cursor = 1;
        }
    }
    for part in &parts[cursor..] {
        let local = &source[view.clone()];
        let found = if part.starts_with('[') {
            select_entry(local, part)?.span
        } else {
            let mut matches = direct_fields(local)?.into_iter().filter(|f| f.name == part);
            let field = matches
                .next()
                .ok_or_else(|| missing(t!(ndf_field_not_found, name = part)))?;
            if matches.next().is_some() {
                return Err(ambiguous(t!(ndf_field_ambiguous, name = part)));
            }
            field.value
        };
        view = (view.start + found.start)..(view.start + found.end);
    }
    Ok(view)
}

pub fn select_block<'a, 'b>(blocks: &'b [Block<'a>], reference: &str) -> Result<&'b Block<'a>> {
    if let Some(index) = reference
        .strip_prefix('@')
        .and_then(|s| s.parse::<usize>().ok())
    {
        return blocks
            .iter()
            .filter(|b| b.kind == BlockKind::Object)
            .nth(index)
            .ok_or_else(|| missing(t!(ndf_index_not_found, index = index)));
    }
    let by_type = reference.strip_prefix("@type:");
    let mut matches = blocks.iter().filter(|b| {
        if let Some(ty) = by_type {
            b.kind == BlockKind::Object && b.type_name == ty
        } else {
            b.name == Some(reference)
        }
    });
    let block = matches
        .next()
        .ok_or_else(|| missing(t!(ndf_block_not_found, name = reference)))?;
    if matches.next().is_some() {
        return Err(ambiguous(t!(ndf_block_ambiguous, name = reference)));
    }
    Ok(block)
}

// Keep one matching span while still validating every entry, including any
// malformed values after the requested index.
fn select_matching<'a>(
    source: &'a str,
    segment: &str,
    occurrence: Option<usize>,
    mut matches: impl FnMut(&Entry<'a>) -> Result<bool>,
) -> Result<Entry<'a>> {
    let mut selected = None;
    let mut count = 0;
    visit_entries(source, |entry| {
        if matches(&entry)? {
            if count == occurrence.unwrap_or(0) {
                selected = Some(entry);
            }
            count += 1;
        }
        Ok(())
    })?;
    match (selected, occurrence) {
        (None, Some(index)) => Err(missing(t!(ndf_entry_index_not_found, index = index))),
        (None, None) => Err(missing(t!(ndf_entry_not_found, segment = segment))),
        (Some(_), None) if count > 1 => Err(ambiguous(t!(ndf_entry_ambiguous, segment = segment))),
        (Some(entry), _) => Ok(entry),
    }
}

pub fn select_entry<'a>(source: &'a str, segment: &str) -> Result<Entry<'a>> {
    let body = segment
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .ok_or_else(|| selector(t!(ndf_list_brackets)))?
        .trim();
    let index = match body.strip_prefix("index:") {
        Some(raw) => Some(
            raw.trim()
                .parse()
                .map_err(|_| selector(t!(ndf_invalid_occurrence)))?,
        ),
        None => body.parse().ok(),
    };
    if index.is_some() {
        return select_matching(source, segment, index, |_| Ok(true));
    }
    let mut lexer = Lexer::new(body, 0);
    let (mut depth, mut condition, mut suffix) = (0usize, None, None);
    loop {
        let tok = lexer.next_token()?;
        match tok.text {
            "" => break,
            "[" | "(" | "{" => depth += 1,
            "]" | ")" | "}" => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| selector(t!(ndf_entry_unbalanced)))?;
            }
            "=" if depth == 0 => {
                let field = body[..tok.start].trim_end();
                let expected = body[tok.end..].trim();
                let tokens = if field.ends_with('~') {
                    let mut parser = Parser::new(expected, 0)?;
                    parser.value_end()?;
                    if parser.token.kind != Kind::Eof {
                        return Err(selector(t!(ndf_single_predicate)));
                    }
                    Some(token_texts(expected)?)
                } else {
                    None
                };
                condition = Some((
                    field.strip_suffix('~').unwrap_or(field).trim(),
                    expected,
                    tokens,
                ));
                break;
            }
            "#" if depth == 0 => suffix = Some(tok.start),
            _ => (),
        }
    }
    if depth != 0 {
        return Err(selector(t!(ndf_entry_unbalanced)));
    }
    let mut occurrence = None;
    let type_body = if condition.is_none()
        && let Some(at) = suffix
    {
        occurrence = Some(
            body[at + 1..]
                .trim()
                .parse::<usize>()
                .map_err(|_| selector(t!(ndf_invalid_occurrence)))?,
        );
        &body[..at]
    } else {
        body
    };
    // `type:` and `object:` are equivalent spellings of a type selector.
    let type_body = type_body
        .strip_prefix("object:")
        .or_else(|| type_body.strip_prefix("type:"))
        .unwrap_or(type_body);
    let mut field_path = None;
    select_matching(source, segment, occurrence, |entry| {
        let matched = if let Some((field, expected, tokens)) = &condition {
            let actual = if *field == "value" {
                Some(entry.text)
            } else {
                let path = match &field_path {
                    Some(parts) => parts,
                    None => field_path.insert(split_path(field)?),
                };
                match path_segments(entry.text, path) {
                    Ok(span) => Some(&entry.text[span]),
                    Err(err) if err.code.as_deref() != Some("E16") => return Err(err),
                    Err(_) => None,
                }
            };
            match (actual, tokens) {
                (Some(a), Some(toks)) => matches_tokens(a, toks)?,
                (Some(a), None) => a.trim() == *expected,
                (None, _) => false,
            }
        } else {
            type_body
                .split('|')
                .any(|name| entry.type_name == Some(name.trim()))
        };
        Ok(matched)
    })
}

fn matches_tokens(source: &str, expected: &[&str]) -> Result<bool> {
    let mut lexer = Lexer::new(source, 0);
    for &tok in expected {
        if lexer.next_token()?.text != tok {
            return Ok(false);
        }
    }
    Ok(lexer.next_token()?.kind == Kind::Eof)
}

pub fn numeric_definitions(source: &str) -> Result<serde_json::Map<String, serde_json::Value>> {
    let mut out = serde_json::Map::new();
    for block in scan(source)? {
        if let Some(name) = block.name
            && let Some(val) = numeric_literal(&source[block.span], block.kind)?
        {
            out.insert(name.into(), val);
        }
    }
    Ok(out)
}

pub fn numeric_definition(source: &str, name: &str) -> Result<Option<serde_json::Value>> {
    let blocks = scan(source)?;
    let block = select_block(&blocks, name)?;
    numeric_literal(&source[block.span.clone()], block.kind)
}

fn numeric_literal(source: &str, kind: BlockKind) -> Result<Option<serde_json::Value>> {
    if kind != BlockKind::Bare {
        return Ok(None);
    }
    let mut lexer = Lexer::new(source, 0);
    let mut last_is_end = None;
    loop {
        let tok = lexer.next_token()?;
        if tok.kind == Kind::Eof {
            break;
        }
        if tok.text == "is" {
            last_is_end = Some(tok.end);
        }
    }
    let Some(end) = last_is_end else {
        return Ok(None);
    };
    values::parse_scalar(&source[end..])
        .value
        .as_f64()
        .map(crate::templates::number)
        .transpose()
}

pub fn selector(reason: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::new("SelectorError", reason, t!(ndf_selector_hint))
}
pub fn missing(reason: impl Into<String>) -> Box<Diagnostic> {
    selector(reason).code("E16")
}
pub fn ambiguous(reason: impl Into<String>) -> Box<Diagnostic> {
    selector(reason).code("E17")
}
