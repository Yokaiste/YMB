use super::{
    Block, BlockKind,
    lexer::{Kind, Lexer, token_texts},
    parser::Parser,
    scan,
};
use crate::{Diagnostic, Result};
use std::ops::Range;

pub use super::parser::{Field, fields, objects};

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
    let mut fields = Vec::new();
    while parser.token.start < body.end - 1 && parser.token.kind != Kind::Eof {
        let (name, value) = parser.member()?;
        if let Some(value) = value {
            fields.push(Field {
                name: name.text,
                span: name.start..value.end,
                value,
            });
        }
    }
    Ok(fields)
}

pub fn trailing_comment<'a>(source: &'a str, field: &Field<'_>) -> Option<&'a str> {
    let tail = source
        .get(field.value.end..)?
        .split('\n')
        .next()?
        .trim_start();
    tail.strip_prefix("//").map(str::trim)
}
pub fn deep_fields<'a>(source: &'a str, wanted: &str) -> Result<Vec<Field<'a>>> {
    #[derive(Clone, Copy, Eq, PartialEq)]
    enum Frame {
        Object,
        Meta,
        List,
    }
    let mut lexer = Lexer::new(source, 0);
    let mut fields = Vec::new();
    let mut stack: Vec<Frame> = Vec::new();
    let mut prev_word = "";
    loop {
        let token = lexer.next_token()?;
        if token.kind == Kind::Eof {
            break;
        }
        if token.text == "(" {
            stack.push(if prev_word == "meta" {
                Frame::Meta
            } else {
                Frame::Object
            });
            prev_word = "";
            continue;
        }
        if token.text == "[" {
            stack.push(Frame::List);
            prev_word = "";
            continue;
        }
        if token.text == ")" || token.text == "]" {
            stack.pop();
            prev_word = "";
            continue;
        }
        if stack.last() == Some(&Frame::Object) && token.kind == Kind::Word && token.text == wanted
        {
            let mut lookahead = lexer.clone();
            if lookahead.next_token().is_ok_and(|next| next.text == "=") {
                let mut parser = Parser::new(source, token.start)?;
                if let Ok((name, Some(value))) = parser.member() {
                    fields.push(Field {
                        name: name.text,
                        span: name.start..value.end,
                        value,
                    });
                }
            }
        }
        prev_word = if token.kind == Kind::Word {
            token.text
        } else {
            ""
        };
    }
    Ok(fields)
}

pub fn first_body(source: &str) -> Result<Option<Range<usize>>> {
    let mut lexer = Lexer::new(source, 0);
    let first = lexer.next_token()?;
    if first.text == "(" {
        let second = lexer.next_token()?;
        let is_object_body = if second.text == ")" {
            true
        } else if second.kind == Kind::Word {
            let third = lexer.next_token()?;
            matches!(third.text, "=" | "is")
                || (matches!(
                    second.text,
                    "export" | "private" | "public" | "unnamed" | "template"
                ) && third.kind == Kind::Word)
        } else {
            false
        };
        if is_object_body {
            return Ok(Some(first.start..matching_end(source, first.start)?));
        }
        return Ok(None);
    }
    Ok(scan(source)?.first().and_then(|block| block.body.clone()))
}
pub fn first_collection(source: &str) -> Result<Option<Range<usize>>> {
    let mut lexer = Lexer::new(source, 0);
    let mut prev: Option<(Kind, &str)> = None;
    loop {
        let token = lexer.next_token()?;
        if token.kind == Kind::Eof {
            return Ok(None);
        }
        if token.text == "[" {
            let is_attribute_or_index = match prev {
                Some((Kind::Symbol, ">" | "]" | ")")) => true,
                Some((Kind::Word, text)) => text != "MAP" && text != "is",
                _ => false,
            };
            if !is_attribute_or_index {
                return Ok(Some(token.start..matching_end(source, token.start)?));
            }
            let end = matching_end(source, token.start)?;
            lexer = Lexer::new(source, end);
            prev = Some((Kind::Symbol, "]"));
            continue;
        }
        prev = Some((token.kind, token.text));
    }
}

pub fn matching_end(source: &str, start: usize) -> Result<usize> {
    let mut lexer = Lexer::new(source, start);
    let first = lexer.next_token()?;
    let close = match first.text {
        "(" => ")",
        "[" => "]",
        "{" => "}",
        _ => {
            return Err(selector(crate::messages::text(
                "ndf.read.mod.matching_end.expected_an_opening_delimiter",
            )));
        }
    };
    let mut stack = vec![close];
    loop {
        let token = lexer.next_token()?;
        match token.text {
            "" => {
                return Err(selector(crate::messages::text(
                    "ndf.read.mod.matching_end.unclosed_ndf_delimiter",
                )));
            }
            "(" => stack.push(")"),
            "[" => stack.push("]"),
            "{" => stack.push("}"),
            ")" | "]" | "}" => {
                if stack.pop() != Some(token.text) {
                    return Err(selector(crate::messages::text(
                        "ndf.read.mod.matching_end.mismatched_ndf_delimiter",
                    )));
                }
                if stack.is_empty() {
                    return Ok(token.end);
                }
            }
            _ => (),
        }
    }
}

pub fn entries(source: &str) -> Result<Vec<Entry<'_>>> {
    read_entries(source, |entry, _| Ok(Some(entry)))
}

pub fn entries_of_type<'a>(source: &'a str, name: &str) -> Result<Vec<Entry<'a>>> {
    read_entries(source, |entry, object_type| {
        Ok((object_type == Some(name)).then_some(entry))
    })
}

fn read_entries<'a, T>(
    source: &'a str,
    mut entry_value: impl FnMut(Entry<'a>, Option<&'a str>) -> Result<Option<T>>,
) -> Result<Vec<T>> {
    let Some(range) = first_collection(source)? else {
        return Ok(Vec::new());
    };
    let mut parser = Parser::new(source, range.start + 1)?;
    let mut result = Vec::new();
    while parser.token.text != "]" {
        let start = parser.token.start;
        let kind = parser.token.kind;
        let type_name = if kind == Kind::Word {
            Some(parser.token.text)
        } else {
            None
        };
        let (end, object_type) = parser.value_end_and_type()?;
        let separator_end = if parser.token.text == "," {
            parser.advance()?.end
        } else {
            end
        };
        if let Some(value) = entry_value(
            Entry {
                span: start..end,
                separator_end,
                text: &source[start..end],
                type_name: type_name.filter(|_| object_type.is_some()),
            },
            object_type,
        )? {
            result.push(value);
        }
        if separator_end == end && parser.token.text != "]" {
            return Err(selector(crate::messages::text(
                "ndf.read.mod.entries.list_entries_need_commas",
            )));
        }
    }
    Ok(result)
}

pub fn split_path(path: &str) -> Result<Vec<String>> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    let mut quote = None;
    let mut escaped = false;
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
                depth = depth.checked_sub(1).ok_or_else(|| {
                    selector(crate::messages::text(
                        "ndf.read.mod.split_path.unbalanced_selector_brackets",
                    ))
                })?;
            }
            '.' if depth == 0 => {
                let part = path[start..at].trim();
                if part.is_empty() {
                    return Err(selector(crate::messages::text(
                        "ndf.read.mod.split_path.empty_selector_path_segment",
                    )));
                }
                parts.push(part.into());
                start = at + 1;
            }
            _ => (),
        }
    }
    if depth != 0 || quote.is_some() {
        return Err(selector(crate::messages::text(
            "ndf.read.mod.split_path.unclosed_selector_brackets_or_string",
        )));
    }
    let last = path[start..].trim();
    if start > 0 && last.is_empty() {
        return Err(selector(crate::messages::text(
            "ndf.read.mod.split_path.empty_selector_path_segment",
        )));
    }
    if !last.is_empty() {
        parts.push(last.into());
    }
    if parts.is_empty() {
        return Err(selector(crate::messages::text(
            "ndf.read.mod.split_path.selector_path_is_empty",
        )));
    }
    Ok(parts)
}

pub fn path_range(source: &str, path: &str) -> Result<Range<usize>> {
    let parts = split_path(path)?;
    path_segments(source, &parts)
}
pub fn path_segments(source: &str, parts: &[String]) -> Result<Range<usize>> {
    let mut view = 0..source.len();
    let mut cursor = 0;
    let blocks = scan(source);
    if let Some(first) = parts.first()
        && (first.starts_with('@')
            || blocks.as_ref().is_ok_and(|blocks| {
                blocks
                    .iter()
                    .any(|block| block.name == Some(first.as_str()))
            }))
    {
        let blocks = blocks?;
        let selected = select_block(&blocks, first)?;
        view = selected.span.clone();
        cursor = 1;
    }
    for part in &parts[cursor..] {
        let local = &source[view.clone()];
        let found = if part.starts_with('[') {
            select_entry(local, part)?.span
        } else {
            let fields = direct_fields(local)?;
            let matches: Vec<_> = fields.iter().filter(|field| field.name == part).collect();
            match matches.as_slice() {
                [field] => field.value.clone(),
                [] => {
                    return Err(missing(crate::messages::format(
                        "ndf.read.mod.path_segments.field_part_was_not_found",
                        &[("PART", part.to_string())],
                    )));
                }
                _ => {
                    return Err(ambiguous(crate::messages::format(
                        "ndf.read.mod.path_segments.field_part_matches_several_members",
                        &[("PART", part.to_string())],
                    )));
                }
            }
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
            .filter(|block| block.kind == BlockKind::Object)
            .nth(index)
            .ok_or_else(|| {
                missing(crate::messages::format(
                    "ndf.read.mod.select_block.top_level_block_index_index_was_not",
                    &[("INDEX", format!("{index}"))],
                ))
            });
    }
    let matches: Vec<_> = blocks
        .iter()
        .filter(|block| {
            if let Some(type_name) = reference.strip_prefix("@type:") {
                block.kind == BlockKind::Object && block.type_name == type_name
            } else {
                block.name == Some(reference)
            }
        })
        .collect();
    match matches.as_slice() {
        [block] => Ok(*block),
        [] => Err(missing(crate::messages::format(
            "ndf.read.mod.select_block.top_level_block_reference_was_not_found",
            &[("REFERENCE", reference.to_string())],
        ))),
        _ => Err(ambiguous(crate::messages::format(
            "ndf.read.mod.select_block.top_level_selector_reference_matches_several_blocks",
            &[("REFERENCE", reference.to_string())],
        ))),
    }
}

pub fn select_entry<'a>(source: &'a str, segment: &str) -> Result<Entry<'a>> {
    let body = segment
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .ok_or_else(|| {
            selector(crate::messages::text(
                "ndf.read.mod.select_entry.list_selector_must_be_enclosed_in_brackets",
            ))
        })?
        .trim();
    if let Some(raw_index) = body.strip_prefix("index:") {
        let index = raw_index.trim().parse::<usize>().map_err(|_| {
            selector(crate::messages::text(
                "ndf.read.mod.select_entry.invalid_type_occurrence_index",
            ))
        })?;
        return entries(source)?.into_iter().nth(index).ok_or_else(|| {
            missing(crate::messages::format(
                "ndf.read.mod.select_entry.list_entry_index_was_not_found",
                &[("INDEX", index.to_string())],
            ))
        });
    }
    if let Ok(index) = body.parse::<usize>() {
        return entries(source)?.into_iter().nth(index).ok_or_else(|| {
            missing(crate::messages::format(
                "ndf.read.mod.select_entry.list_entry_index_was_not_found",
                &[("INDEX", index.to_string())],
            ))
        });
    }
    let mut lexer = Lexer::new(body, 0);
    let mut depth = 0usize;
    let mut condition = None;
    let mut suffix = None;
    loop {
        let token = lexer.next_token()?;
        match token.text {
            "" => break,
            "[" | "(" | "{" => depth += 1,
            "]" | ")" | "}" => {
                depth = depth.checked_sub(1).ok_or_else(|| {
                    selector(crate::messages::text(
                        "ndf.read.mod.select_entry.unbalanced_entry_selector",
                    ))
                })?;
            }
            "=" if depth == 0 => {
                let field = &body[..token.start];
                let expected = body[token.end..].trim();
                let tokens = if field.ends_with('~') {
                    let mut parser = Parser::new(expected, 0)?;
                    parser.value_end()?;
                    if parser.token.kind != Kind::Eof {
                        return Err(selector(crate::messages::text(
                            "ndf.read.mod.select_entry.expected_one_predicate_value",
                        )));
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
            "#" if depth == 0 => suffix = Some(token.start),
            _ => (),
        }
    }
    let mut occurrence = None;
    let type_body = if condition.is_none() {
        if let Some(at) = suffix {
            occurrence = Some(body[at + 1..].trim().parse::<usize>().map_err(|_| {
                selector(crate::messages::text(
                    "ndf.read.mod.select_entry.invalid_type_occurrence_index",
                ))
            })?);
            &body[..at]
        } else {
            body
        }
    } else {
        body
    };
    let object_type = type_body.strip_prefix("object:");
    let type_body =
        object_type.unwrap_or_else(|| type_body.strip_prefix("type:").unwrap_or(type_body));
    let mut matches = read_entries(source, |entry, declared_type| {
        let matched = if let Some((field, expected, tokens)) = &condition {
            let actual = if *field == "value" {
                Some(entry.text)
            } else {
                match path_range(entry.text, field) {
                    Ok(span) => Some(&entry.text[span]),
                    Err(error) if error.code.as_deref() != Some("E16") => {
                        return Err(error);
                    }
                    Err(_) => None,
                }
            };
            match (actual, tokens) {
                (Some(actual), Some(tokens)) => matches_tokens(actual, tokens)?,
                (Some(actual), None) => actual.trim() == *expected,
                (None, _) => false,
            }
        } else {
            let entry_type = if object_type.is_some() {
                declared_type
            } else {
                entry.type_name
            };
            type_body
                .split('|')
                .any(|name| entry_type == Some(name.trim()))
        };
        Ok(matched.then_some(entry))
    })?;
    if let Some(index) = occurrence {
        return matches.into_iter().nth(index).ok_or_else(|| {
            missing(crate::messages::format(
                "ndf.read.mod.select_entry.list_type_occurrence_index_was_not_found",
                &[("INDEX", format!("{index}"))],
            ))
        });
    }
    match matches.len() {
        0 => Err(missing(crate::messages::format(
            "ndf.read.mod.select_entry.list_selector_segment_matched_nothing",
            &[("SEGMENT", segment.to_string())],
        ))),
        1 => Ok(matches.remove(0)),
        _ => Err(ambiguous(crate::messages::format(
            "ndf.read.mod.select_entry.list_selector_segment_matches_several_entries_use",
            &[("SEGMENT", segment.to_string())],
        ))),
    }
}

fn matches_tokens(source: &str, expected: &[&str]) -> Result<bool> {
    let mut lexer = Lexer::new(source, 0);
    for token in expected {
        if lexer.next_token()?.text != *token {
            return Ok(false);
        }
    }
    Ok(lexer.next_token()?.kind == Kind::Eof)
}

pub fn numeric_definitions(source: &str) -> Result<serde_json::Map<String, serde_json::Value>> {
    let mut values = serde_json::Map::new();
    for block in scan(source)? {
        if let Some(name) = block.name
            && let Some(value) = numeric_literal(&source[block.span], block.kind)?
        {
            values.insert(name.into(), value);
        }
    }
    Ok(values)
}

/// Return `E16` for an absent definition and `None` for a present nonnumeric definition.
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
        let token = lexer.next_token()?;
        if token.kind == Kind::Eof {
            break;
        }
        if token.text == "is" {
            last_is_end = Some(token.end);
        }
    }
    let Some(end) = last_is_end else {
        return Ok(None);
    };
    let scalar = super::values::parse_scalar(&source[end..]);
    scalar
        .value
        .as_f64()
        .map(crate::templates::number)
        .transpose()
}

pub fn selector(reason: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::new(
        "SelectorError",
        reason,
        crate::messages::text("ndf.read.mod.selector.use_find_to_check_the_object_field"),
    )
}
pub fn missing(reason: impl Into<String>) -> Box<Diagnostic> {
    selector(reason).code("E16")
}
pub fn ambiguous(reason: impl Into<String>) -> Box<Diagnostic> {
    selector(reason).code("E17")
}

#[cfg(test)]
mod tests;
