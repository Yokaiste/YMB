pub mod ops;
pub mod patch;
pub mod read;

use std::{borrow::Cow, collections::HashMap, ops::Range};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Diagnostic, Result, t};

// --- Lexer ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Word,
    Literal,
    Symbol,
    Eof,
}

#[derive(Clone, Copy, Debug)]
pub struct Token<'a> {
    pub text: &'a str,
    pub start: usize,
    pub end: usize,
    pub kind: Kind,
}

#[derive(Clone)]
pub struct Lexer<'a> {
    pub source: &'a str,
    pub cursor: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(source: &'a str, cursor: usize) -> Self {
        Self { source, cursor }
    }

    pub fn next_token(&mut self) -> Result<Token<'a>> {
        if self.cursor > self.source.len() || !self.source.is_char_boundary(self.cursor) {
            return Err(parse_err(
                self.source,
                self.cursor,
                "E34",
                t!(ndf_invalid_offset),
                t!(ndf_offset_hint),
            ));
        }
        let bytes = self.source.as_bytes();
        while self.cursor < bytes.len() {
            let at = self.cursor;
            if bytes[at].is_ascii_whitespace() {
                self.cursor += 1;
                continue;
            }
            if bytes[at] >= 128 {
                let c = self.source[at..].chars().next().unwrap();
                if c.is_whitespace() || c == '\u{feff}' {
                    self.cursor += c.len_utf8();
                    continue;
                }
            }
            if bytes[at] == b'/' && bytes.get(at + 1) == Some(&b'/') {
                self.cursor = self.source[at..]
                    .find('\n')
                    .map_or(bytes.len(), |n| at + n + 1);
                continue;
            }
            if bytes[at] == b'/' && bytes.get(at + 1) == Some(&b'*') {
                let Some(end) = self.source[at + 2..].find("*/") else {
                    return Err(parse_err(
                        self.source,
                        at,
                        "E35",
                        t!(ndf_unclosed_comment),
                        t!(ndf_unclosed_comment_hint),
                    ));
                };
                self.cursor = at + end + 4;
                continue;
            }
            break;
        }
        let start = self.cursor;
        if start == bytes.len() {
            return Ok(Token {
                text: "",
                start,
                end: start,
                kind: Kind::Eof,
            });
        }
        let first = bytes[start];
        let kind = if matches!(first, b'\'' | b'"') {
            self.cursor += 1;
            let mut closed = false;
            while self.cursor < bytes.len() {
                let cur = bytes[self.cursor];
                self.cursor += 1;
                if cur == b'\\' {
                    // Skip the whole escaped character, even when it is multi-byte.
                    if let Some(escaped) = self.source[self.cursor..].chars().next() {
                        self.cursor += escaped.len_utf8();
                    }
                } else if cur == first {
                    closed = true;
                    break;
                }
            }
            if !closed {
                return Err(parse_err(
                    self.source,
                    start,
                    "E36",
                    t!(ndf_unclosed_string),
                    t!(ndf_unclosed_string_hint),
                ));
            }
            Kind::Literal
        } else if first == b'G'
            && self.source[start..].starts_with("GUID")
            && let Some(end) = guid_end(self.source, start)
        {
            self.cursor = end;
            Kind::Literal
        } else if matches!(first, b'$' | b'~') && bytes.get(start + 1) == Some(&b'/') {
            self.cursor += 1;
            while self.cursor < bytes.len() {
                let b = bytes[self.cursor];
                if identifier_byte(b)
                    || b"@.-".contains(&b)
                    || (b == b'/' && !matches!(bytes.get(self.cursor + 1), Some(b'/' | b'*')))
                {
                    self.cursor += 1;
                } else {
                    break;
                }
            }
            Kind::Word
        } else if first.is_ascii_digit()
            || (first == b'.' && bytes.get(start + 1).is_some_and(u8::is_ascii_digit))
        {
            self.cursor = number_end(bytes, start);
            Kind::Literal
        } else if first.is_ascii_alphabetic() || first == b'_' {
            self.cursor += 1;
            while self.cursor < bytes.len() && identifier_byte(bytes[self.cursor]) {
                self.cursor += 1;
            }
            while bytes.get(self.cursor) == Some(&b'/')
                && bytes
                    .get(self.cursor + 1)
                    .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
            {
                self.cursor += 1;
                while self.cursor < bytes.len() && identifier_byte(bytes[self.cursor]) {
                    self.cursor += 1;
                }
            }
            Kind::Word
        } else {
            self.cursor += self.source[start..].chars().next().unwrap().len_utf8();
            if b"=!<>".contains(&first) && bytes.get(self.cursor) == Some(&b'=') {
                self.cursor += 1;
            }
            Kind::Symbol
        };
        Ok(Token {
            text: &self.source[start..self.cursor],
            start,
            end: self.cursor,
            kind,
        })
    }
}

pub(crate) fn token_texts(source: &str) -> Result<Vec<&str>> {
    let mut lexer = Lexer::new(source, 0);
    let mut tokens = Vec::new();
    loop {
        let tok = lexer.next_token()?;
        if tok.kind == Kind::Eof {
            return Ok(tokens);
        }
        tokens.push(tok.text);
    }
}

pub fn identifier_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

pub(crate) fn guid_end(source: &str, start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut cursor = start + 4;
    while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b':') {
        return None;
    }
    cursor += 1;
    while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'{') {
        return None;
    }
    cursor += 1;
    let content = cursor;
    while bytes
        .get(cursor)
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'-')
    {
        cursor += 1;
    }
    (cursor > content && bytes.get(cursor) == Some(&b'}')).then_some(cursor + 1)
}

fn number_end(bytes: &[u8], mut cursor: usize) -> usize {
    if bytes[cursor] == b'0'
        && matches!(bytes.get(cursor + 1), Some(b'x' | b'X'))
        && bytes.get(cursor + 2).is_some_and(u8::is_ascii_hexdigit)
    {
        cursor += 2;
        while bytes.get(cursor).is_some_and(u8::is_ascii_hexdigit) {
            cursor += 1;
        }
        return cursor;
    }
    while bytes.get(cursor).is_some_and(u8::is_ascii_digit) {
        cursor += 1;
    }
    if bytes.get(cursor) == Some(&b'.') {
        cursor += 1;
        while bytes.get(cursor).is_some_and(u8::is_ascii_digit) {
            cursor += 1;
        }
    }
    if matches!(bytes.get(cursor), Some(b'e' | b'E')) {
        let exp = cursor;
        cursor += 1;
        if matches!(bytes.get(cursor), Some(b'+' | b'-')) {
            cursor += 1;
        }
        let digits = cursor;
        while bytes.get(cursor).is_some_and(u8::is_ascii_digit) {
            cursor += 1;
        }
        if digits == cursor {
            cursor = exp;
        }
    }
    cursor
}

pub fn parse_err(
    source: &str,
    at: usize,
    code: &str,
    reason: impl Into<String>,
    suggestion: impl Into<String>,
) -> Box<Diagnostic> {
    Diagnostic::new("ParserError", reason, suggestion)
        .code(code)
        .located(source, at)
}

// --- Parser ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockKind {
    Object,
    Template,
    Bare,
}

#[derive(Clone, Debug)]
pub struct Block<'a> {
    pub name: Option<&'a str>,
    pub type_name: &'a str,
    pub span: Range<usize>,
    pub body: Option<Range<usize>>,
    pub kind: BlockKind,
}

#[derive(Clone, Debug)]
pub struct Field<'a> {
    pub name: &'a str,
    pub span: Range<usize>,
    pub value: Range<usize>,
}

#[derive(Clone, Default)]
struct ExprInfo<'a> {
    declared: bool,
    name: Option<&'a str>,
    type_name: &'a str,
    body: Option<Range<usize>>,
}

pub struct Parser<'a> {
    pub lexer: Lexer<'a>,
    pub token: Token<'a>,
    pub previous_end: usize,
    depth: usize,
    objects: Option<Vec<Block<'a>>>,
    fields: Option<Vec<Field<'a>>>,
}

impl<'a> Parser<'a> {
    pub fn new(source: &'a str, from: usize) -> Result<Self> {
        let mut lexer = Lexer::new(source, from);
        let token = lexer.next_token()?;
        Ok(Self {
            lexer,
            token,
            previous_end: from,
            depth: 0,
            objects: None,
            fields: None,
        })
    }
    pub fn source(&self) -> &'a str {
        self.lexer.source
    }
    pub fn advance(&mut self) -> Result<Token<'a>> {
        let old = self.token;
        self.previous_end = old.end;
        self.token = self.lexer.next_token()?;
        Ok(old)
    }
    pub fn take(&mut self, text: &str) -> Result<bool> {
        if self.token.text == text {
            self.advance()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
    pub fn expect(&mut self, text: &str, suggestion: &str) -> Result<()> {
        if !self.take(text)? {
            return Err(parse_err(
                self.source(),
                self.token.start,
                "E14",
                t!(ndf_expected_token, text = text),
                suggestion,
            ));
        }
        Ok(())
    }
    pub fn identifier(&mut self) -> Result<Token<'a>> {
        if self.token.kind != Kind::Word {
            return Err(parse_err(
                self.source(),
                self.token.start,
                "E14",
                t!(ndf_expected_name),
                t!(ndf_name_hint),
            ));
        }
        self.advance()
    }
    fn enter(&mut self) -> Result<()> {
        self.depth += 1;
        if self.depth > 256 {
            return Err(parse_err(
                self.source(),
                self.token.start,
                "E14",
                t!(ndf_nesting_limit),
                t!(ndf_nesting_hint),
            ));
        }
        Ok(())
    }

    pub fn document(&mut self, collect: bool) -> Result<Vec<Block<'a>>> {
        let mut blocks = Vec::new();
        let mut first = true;
        while self.token.kind != Kind::Eof {
            let start = self.token.start;
            while modifier(self.token.text) {
                self.advance()?;
            }
            let (value, kind) = if self.take("template")? {
                let name = self.identifier()?.text;
                self.expect("[", t!(ndf_expect_open_template))?;
                while self.token.text != "]" {
                    self.identifier()?;
                    if self.take(":")? {
                        self.type_value()?;
                    }
                    if self.take("=")? {
                        self.expression()?;
                    }
                    if !self.separator("]")? {
                        break;
                    }
                }
                self.expect("]", t!(ndf_expect_close_template))?;
                self.expect("is", t!(ndf_expect_template_is))?;
                let mut v = self.expression()?;
                v.name = Some(name);
                v.declared = true;
                (v, BlockKind::Template)
            } else if self.take("unnamed")? {
                let mut v = self.expression()?;
                v.declared = true;
                (v, BlockKind::Object)
            } else {
                let v = self.expression()?;
                let k = if v.body.is_some() {
                    BlockKind::Object
                } else {
                    BlockKind::Bare
                };
                (v, k)
            };
            if !value.declared && (!first || self.token.kind != Kind::Eof) {
                return Err(parse_err(
                    self.source(),
                    self.token.start,
                    "E14",
                    t!(ndf_expected_declaration),
                    t!(ndf_declaration_hint),
                ));
            }
            if collect {
                blocks.push(Block {
                    name: value.name,
                    type_name: value.type_name,
                    span: start..self.previous_end,
                    body: value.body,
                    kind,
                });
            }
            first = false;
        }
        Ok(blocks)
    }

    pub fn member(&mut self) -> Result<(Token<'a>, Option<Range<usize>>)> {
        let decl_start = self.token.start;
        while modifier(self.token.text) {
            self.advance()?;
        }
        let name = self.identifier()?;
        let typed = self.take(":")?;
        if typed {
            self.type_value()?;
        }
        let declaration = if self.take("=")? {
            false
        } else if self.take("is")? {
            true
        } else {
            if typed {
                return Ok((name, None));
            }
            return Err(parse_err(
                self.source(),
                self.token.start,
                "E14",
                t!(ndf_expected_member),
                t!(ndf_member_hint),
            ));
        };
        let start = self.token.start;
        let value = self.expression()?;
        if declaration {
            self.name_object(&value, decl_start, name.text);
        } else if let Some(fields) = &mut self.fields {
            fields.push(Field {
                name: name.text,
                span: name.start..self.previous_end,
                value: start..self.previous_end,
            });
        }
        Ok((name, Some(start..self.previous_end)))
    }

    fn type_value(&mut self) -> Result<()> {
        self.enter()?;
        self.identifier()?;
        if self.take("<")? {
            self.type_value()?;
            while self.take(",")? {
                self.type_value()?;
            }
            self.expect(">", t!(ndf_expect_close_type))?;
        }
        if self.take("[")? {
            while self.token.text != "]" {
                if matches!(self.token.text, "<" | ">" | "<=" | ">=" | "==" | "!=") {
                    self.advance()?;
                    self.expression()?;
                } else {
                    self.identifier()?;
                    if self.take("=")? {
                        self.expression()?;
                    }
                }
                if !self.separator("]")? {
                    break;
                }
            }
            self.expect("]", t!(ndf_expect_close_attrs))?;
        }
        self.depth -= 1;
        Ok(())
    }

    fn expression(&mut self) -> Result<ExprInfo<'a>> {
        self.enter()?;
        let value = self.atom()?;
        while operator(self.token.text) {
            self.advance()?;
            self.atom()?;
        }
        if self.take("?")? {
            self.expression()?;
            self.expect(":", t!(ndf_expect_ternary_colon))?;
            self.expression()?;
        }
        self.depth -= 1;
        Ok(value)
    }

    pub fn value_end(&mut self) -> Result<usize> {
        Ok(self.value_end_and_type()?.0)
    }
    pub(crate) fn value_end_and_type(&mut self) -> Result<(usize, Option<&'a str>)> {
        let v = self.expression()?;
        Ok((self.previous_end, v.body.map(|_| v.type_name)))
    }

    fn atom(&mut self) -> Result<ExprInfo<'a>> {
        while matches!(self.token.text, "+" | "-" | "!") {
            self.advance()?;
        }
        let obj_start = self.token.start;
        let mut value = ExprInfo::default();
        if self.take("<")? {
            self.identifier()?;
            self.expect(">", t!(ndf_expect_close_ref))?;
        } else if self.token.kind == Kind::Literal {
            self.advance()?;
        } else if self.token.kind == Kind::Word {
            while modifier(self.token.text) {
                let mut look = self.lexer.clone();
                if let Ok(next) = look.next_token()
                    && next.kind == Kind::Word
                    && (modifier(next.text)
                        || next.text == "unnamed"
                        || look.next_token().is_ok_and(|after| after.text == "is"))
                {
                    self.advance()?;
                } else {
                    break;
                }
            }
            // `unnamed Type(...)` declares an anonymous object, also inside collections.
            if self.token.text == "unnamed"
                && self
                    .lexer
                    .clone()
                    .next_token()
                    .is_ok_and(|next| next.kind == Kind::Word)
            {
                self.advance()?;
                return self.atom();
            }
            let word = self.identifier()?.text;
            if self.take("is")? {
                value = self.expression()?;
                self.name_object(&value, obj_start, word);
                value.name = Some(word);
                value.declared = true;
                return Ok(value);
            }
            value.type_name = word;
            if self.take("meta")? {
                self.expect("(", t!(ndf_expect_open_meta))?;
                while self.token.text != ")" {
                    self.member()?;
                    if !self.separator(")")? {
                        break;
                    }
                }
                self.expect(")", t!(ndf_expect_close_meta))?;
                if self.token.text != "(" {
                    self.expect("(", t!(ndf_expect_meta_body))?;
                }
            }
            if self.token.text == "(" {
                let start = self.advance()?.start;
                while self.token.text != ")" {
                    if matches!(self.token.text, "" | "]" | "}") {
                        self.expect(")", t!(ndf_expect_close_object))?;
                    }
                    self.member()?;
                }
                let end = self.advance()?.end;
                value.body = Some(start..end);
                if let Some(objects) = &mut self.objects {
                    objects.push(Block {
                        name: None,
                        type_name: word,
                        span: obj_start..end,
                        body: value.body.clone(),
                        kind: BlockKind::Object,
                    });
                }
            }
        } else if self.take("[")? {
            self.collection("]")?;
        } else if self.take("(")? {
            while self.token.text != ")" {
                self.expression()?;
                if !self.separator(")")? {
                    break;
                }
            }
            self.expect(")", t!(ndf_expect_close_tuple))?;
        } else {
            return Err(parse_err(
                self.source(),
                self.token.start,
                "E14",
                t!(ndf_expected_value),
                t!(ndf_value_hint),
            ));
        }
        while matches!(self.token.text, "[" | ".") {
            if self.take(".")? {
                self.identifier()?;
            } else {
                self.advance()?;
                self.collection("]")?;
            }
        }
        Ok(value)
    }

    fn name_object(&mut self, value: &ExprInfo<'a>, start: usize, name: &'a str) {
        if let Some(body) = &value.body
            && let Some(objects) = &mut self.objects
            && let Some(block) = objects
                .iter_mut()
                .rev()
                .find(|b| b.body.as_ref() == Some(body))
        {
            block.name = Some(name);
            block.span.start = start;
        }
    }

    fn collection(&mut self, close: &str) -> Result<()> {
        while self.token.text != close {
            self.expression()?;
            if !self.separator(close)? {
                break;
            }
        }
        self.expect(close, t!(ndf_expect_close_collection))
    }

    fn separator(&mut self, close: &str) -> Result<bool> {
        if self.token.text == close {
            return Ok(false);
        }
        self.expect(",", t!(ndf_expect_comma))?;
        Ok(true)
    }
}

pub fn modifier(text: &str) -> bool {
    matches!(text, "export" | "private" | "public")
}

fn operator(text: &str) -> bool {
    matches!(
        text,
        "+" | "-"
            | "*"
            | "/"
            | "%"
            | "&"
            | "|"
            | "^"
            | "=="
            | "!="
            | "<"
            | ">"
            | "<="
            | ">="
            | "div"
            | "mod"
            | "and"
            | "or"
            | "xor"
            | "in"
    )
}

pub fn validate(source: &str) -> Result<()> {
    Parser::new(source, 0)?.document(false).map(|_| ())
}

pub fn scan(source: &str) -> Result<Vec<Block<'_>>> {
    Parser::new(source, 0)?.document(true)
}

pub fn fields(source: &str) -> Result<Vec<Field<'_>>> {
    let mut parser = Parser::new(source, 0)?;
    parser.fields = Some(Vec::new());
    parser.document(false)?;
    let mut out = parser.fields.take().unwrap();
    out.sort_unstable_by_key(|f| f.span.start);
    Ok(out)
}

pub fn objects(source: &str) -> Result<Vec<Block<'_>>> {
    let mut parser = Parser::new(source, 0)?;
    parser.objects = Some(Vec::new());
    let top: HashMap<_, _> = parser
        .document(true)?
        .into_iter()
        .filter_map(|b| Some((b.body.as_ref()?.start, b)))
        .collect();
    let mut out = parser.objects.take().unwrap();
    out.retain_mut(|block| {
        if let Some(top) = block.body.as_ref().and_then(|body| top.get(&body.start)) {
            if top.kind != BlockKind::Object {
                return false;
            }
            *block = top.clone();
        }
        true
    });
    out.sort_by_key(|b| b.span.start);
    Ok(out)
}

// --- Document ---

pub struct Node<'a> {
    pub prefix: Cow<'a, str>,
    pub text: Cow<'a, str>,
    pub name: Option<String>,
    pub type_name: String,
    pub kind: BlockKind,
    pub active: bool,
}

pub struct Document<'a> {
    bom: &'static str,
    nodes: Vec<Node<'a>>,
    order: Vec<usize>,
    names: HashMap<String, Vec<usize>>,
    tail: Cow<'a, str>,
}

impl<'a> Document<'a> {
    pub fn new(source: &'a str) -> Result<Self> {
        let blocks = scan(source)?;
        let mut nodes = Vec::with_capacity(blocks.len());
        let mut order = Vec::with_capacity(blocks.len());
        let mut names: HashMap<String, Vec<usize>> = HashMap::new();
        // A leading BOM belongs to the file, even when inserting a block
        // before the original first declaration.
        let bom = if source.starts_with('\u{feff}') {
            "\u{feff}"
        } else {
            ""
        };
        let mut cursor = bom.len();
        for block in blocks {
            let id = nodes.len();
            if let Some(name) = block.name {
                names.entry(name.into()).or_default().push(id);
            }
            nodes.push(Node {
                prefix: Cow::Borrowed(&source[cursor..block.span.start]),
                text: Cow::Borrowed(&source[block.span.clone()]),
                name: block.name.map(str::to_owned),
                type_name: block.type_name.into(),
                kind: block.kind,
                active: true,
            });
            order.push(id);
            cursor = block.span.end;
        }
        Ok(Self {
            bom,
            nodes,
            order,
            names,
            tail: Cow::Borrowed(&source[cursor..]),
        })
    }

    pub fn ids(&self) -> impl Iterator<Item = usize> + '_ {
        self.order
            .iter()
            .copied()
            .filter(|id| self.nodes[*id].active)
    }
    pub fn object_ids(&self) -> impl Iterator<Item = usize> + '_ {
        self.ids()
            .filter(|id| self.nodes[*id].kind == BlockKind::Object)
    }
    pub fn node(&self, id: usize) -> &Node<'a> {
        &self.nodes[id]
    }
    pub fn position(&self, id: usize) -> Option<usize> {
        self.order.iter().position(|&cand| cand == id)
    }
    pub fn order_len(&self) -> usize {
        self.order.len()
    }

    pub fn named(&self, name: &str) -> Result<usize> {
        match self.names.get(name).map(Vec::as_slice).unwrap_or(&[]) {
            [id] if self.nodes[*id].active => Ok(*id),
            [] => Err(read::missing(t!(ndf_block_not_found, name = name))),
            _ => Err(read::ambiguous(t!(ndf_block_ambiguous, name = name))),
        }
    }

    pub fn reference(&self, reference: &str) -> Result<usize> {
        if let Some(ty) = reference.strip_prefix("@type:") {
            let found: Vec<_> = self
                .object_ids()
                .filter(|id| self.nodes[*id].type_name == ty)
                .collect();
            return match found.as_slice() {
                [id] => Ok(*id),
                [] => Err(read::missing(t!(ndf_type_not_found, name = ty))),
                _ => Err(read::ambiguous(t!(ndf_type_ambiguous, name = ty))),
            };
        }
        if let Some(index) = reference
            .strip_prefix('@')
            .and_then(|s| s.parse::<usize>().ok())
        {
            return self
                .object_ids()
                .nth(index)
                .ok_or_else(|| read::missing(t!(ndf_index_not_found, index = index)));
        }
        self.named(reference)
    }

    pub fn select(&self, sel: &ops::Selector) -> Result<usize> {
        match sel.by.as_str() {
            "name" => self.named(sel.value.as_ref().and_then(Value::as_str).unwrap_or("")),
            "index" => {
                let index = sel
                    .value
                    .as_ref()
                    .and_then(Value::as_u64)
                    .and_then(|v| usize::try_from(v).ok())
                    .ok_or_else(|| read::missing(t!(ndf_index_oob)))?;
                self.object_ids()
                    .nth(index)
                    .ok_or_else(|| read::missing(t!(ndf_index_not_found, index = index)))
            }
            "match" => {
                let Some(preds) = sel.r#where.as_ref().filter(|m| !m.is_empty()) else {
                    return Err(read::selector(t!(ndf_unsupported_selector)));
                };
                let expected: Vec<(&str, &Value, String)> = preds
                    .iter()
                    .map(|(k, v)| values::format_value(v).map(|f| (k.as_str(), v, f)))
                    .collect::<Result<_>>()?;
                let mut found = Vec::new();
                for id in self.object_ids() {
                    let node = &self.nodes[id];
                    let fields = read::direct_fields(&node.text)?;
                    let ok = expected.iter().all(|(k, raw, exp)| {
                        fields.iter().find(|f| f.name == *k).is_some_and(|f| {
                            let actual = &node.text[f.value.clone()];
                            if patch::same_value(actual, exp) {
                                return true;
                            }
                            if let Value::String(text) = raw {
                                let p = values::parse_scalar(actual);
                                return p.kind == "string"
                                    && p.value.as_str() == Some(text.as_str());
                            }
                            false
                        })
                    });
                    if ok {
                        found.push(id);
                    }
                }
                match found.as_slice() {
                    [id] => Ok(*id),
                    [] => Err(read::missing(t!(ndf_no_object_match))),
                    _ => Err(read::ambiguous(t!(ndf_many_object_match))),
                }
            }
            _ => Err(read::selector(t!(ndf_unsupported_selector))),
        }
    }

    pub fn replace(&mut self, id: usize, text: String) -> Result<()> {
        let blocks = scan(&text)?;
        if blocks.len() > 1 {
            return Err(read::selector(t!(ndf_multi_block_edit)));
        }
        let next = blocks.first();
        let old_name = self.nodes[id].name.clone();
        let next_name = next.and_then(|b| b.name).map(str::to_owned);
        if old_name != next_name {
            if let Some(name) = &old_name
                && let Some(ids) = self.names.get_mut(name)
            {
                ids.retain(|&cand| cand != id);
                if ids.is_empty() {
                    self.names.remove(name);
                }
            }
            if let Some(name) = &next_name {
                self.names.entry(name.clone()).or_default().push(id);
            }
        }
        let node = &mut self.nodes[id];
        node.active = next.is_some();
        node.name = next_name;
        if let Some(next) = next {
            node.kind = next.kind;
            node.type_name = next.type_name.into();
        }
        node.text = Cow::Owned(text);
        Ok(())
    }

    pub fn insert(&mut self, text: String, position: usize) -> Result<usize> {
        let blocks = scan(&text)?;
        if blocks.is_empty() {
            return Err(read::selector(t!(ndf_add_needs_block)));
        }
        let first = self.nodes.len();
        let insert_at = position.min(self.order.len());
        let mut leading_prefix = if insert_at == 0 {
            Cow::Borrowed("")
        } else {
            Cow::Borrowed("\n\n")
        };
        if insert_at == self.order.len() && insert_at > 0 && !self.tail.is_empty() {
            let line_end = self.tail.find('\n').map_or(self.tail.len(), |n| n + 1);
            let head = &self.tail[..line_end];
            // Keep a trailing same-line comment with the previous block, but never
            // split a block comment that continues on later lines.
            if !head.trim_start().is_empty() && !self.tail.starts_with('\n') && !head.contains("/*")
            {
                let tail_owned = self.tail.to_string();
                let (line_tail, rest) = tail_owned.split_at(line_end);
                if let Some(&prev_id) = self.order.last() {
                    self.nodes[prev_id].text.to_mut().push_str(line_tail);
                }
                self.tail = Cow::Owned(rest.to_owned());
                if line_tail.ends_with('\n') {
                    leading_prefix = Cow::Borrowed("\n");
                }
            }
        }
        let mut cursor = 0;
        for (idx, block) in blocks.iter().enumerate() {
            let id = self.nodes.len();
            let name = block.name.map(str::to_owned);
            if let Some(name) = &name {
                self.names.entry(name.clone()).or_default().push(id);
            }
            let prefix = if idx == 0 {
                leading_prefix.clone()
            } else {
                Cow::Owned(text[cursor..block.span.start].to_owned())
            };
            let start = if idx == 0 { 0 } else { block.span.start };
            let end = if idx + 1 == blocks.len() {
                text.len()
            } else {
                block.span.end
            };
            self.nodes.push(Node {
                prefix,
                text: Cow::Owned(text[start..end].to_owned()),
                name,
                type_name: block.type_name.into(),
                kind: block.kind,
                active: true,
            });
            self.order.insert(insert_at + idx, id);
            cursor = block.span.end;
        }
        let next_pos = insert_at + blocks.len();
        if let Some(&next_id) = self.order.get(next_pos) {
            let next_node = &mut self.nodes[next_id];
            if !next_node.prefix.starts_with('\n') && !text.ends_with('\n') {
                next_node.prefix = Cow::Owned(format!("\n\n{}", next_node.prefix));
            }
        } else if !self.tail.is_empty() && !self.tail.starts_with('\n') && !text.ends_with('\n') {
            self.tail = Cow::Owned(format!("\n\n{}", self.tail));
        }
        Ok(first)
    }

    pub fn render(&self) -> String {
        let len = self.bom.len()
            + self.tail.len()
            + self
                .order
                .iter()
                .map(|id| self.nodes[*id].prefix.len() + self.nodes[*id].text.len())
                .sum::<usize>();
        let mut out = String::with_capacity(len);
        out.push_str(self.bom);
        for id in &self.order {
            out.push_str(&self.nodes[*id].prefix);
            out.push_str(&self.nodes[*id].text);
        }
        out.push_str(&self.tail);
        out
    }
}

// --- Values ---

pub mod values {
    use super::*;

    #[derive(Clone, Debug, Serialize, Deserialize)]
    pub struct Scalar {
        pub kind: String,
        pub value: Value,
        pub raw: String,
    }

    pub fn strip_comments(source: &str) -> String {
        let bytes = source.as_bytes();
        let mut out = String::with_capacity(source.len());
        let (mut at, mut quote) = (0, None);
        while at < bytes.len() {
            let ch = source[at..].chars().next().unwrap();
            if let Some(delim) = quote {
                out.push(ch);
                at += ch.len_utf8();
                if ch == '\\' {
                    if let Some(next) = source[at..].chars().next() {
                        out.push(next);
                        at += next.len_utf8();
                    }
                } else if ch == delim {
                    quote = None;
                }
                continue;
            }
            if matches!(ch, '\'' | '"') {
                quote = Some(ch);
                out.push(ch);
                at += 1;
            } else if bytes[at..].starts_with(b"//") {
                at = source[at..].find('\n').map_or(source.len(), |n| at + n);
            } else if bytes[at..].starts_with(b"/*") {
                let end = source[at + 2..]
                    .find("*/")
                    .map_or(source.len(), |n| at + n + 4);
                for c in source[at..end].chars() {
                    if c == '\n' {
                        out.push('\n');
                    }
                }
                out.push(' ');
                at = end;
            } else {
                out.push(ch);
                at += ch.len_utf8();
            }
        }
        out
    }

    pub fn is_nil(source: &str) -> bool {
        strip_comments(source).trim().eq_ignore_ascii_case("nil")
    }

    pub fn parse_scalar(source: &str) -> Scalar {
        let raw = source.trim().to_owned();
        let stripped = strip_comments(&raw);
        let code = stripped.trim();
        let (kind, value) =
            if code.eq_ignore_ascii_case("true") || code.eq_ignore_ascii_case("false") {
                ("bool", json!(code.eq_ignore_ascii_case("true")))
            } else if let Some(v) = unquote(code) {
                ("string", Value::String(v))
            } else if let Some(hex) = code
                .strip_prefix("0x")
                .or_else(|| code.strip_prefix("0X"))
                .and_then(|d| i64::from_str_radix(d, 16).ok())
            {
                if hex.unsigned_abs() <= 9_007_199_254_740_991 {
                    ("int", json!(hex))
                } else {
                    ("raw", Value::String(raw.clone()))
                }
            } else if let Ok(v) = code.parse::<i64>() {
                if v.unsigned_abs() <= 9_007_199_254_740_991 {
                    ("int", json!(v))
                } else {
                    ("raw", Value::String(raw.clone()))
                }
            } else if let Ok(v) = code.parse::<f64>() {
                if v.is_finite() && code.contains(['.', 'e', 'E']) {
                    ("float", json!(v))
                } else {
                    ("raw", Value::String(raw.clone()))
                }
            } else if is_valid_reference(code) || token_like(code) {
                ("reference", Value::String(code.into()))
            } else {
                ("raw", Value::String(raw.clone()))
            };
        Scalar {
            kind: kind.into(),
            value,
            raw,
        }
    }

    pub fn unquote(value: &str) -> Option<String> {
        let quote = value.chars().next()?;
        if !matches!(quote, '\'' | '"') || !value.ends_with(quote) || value.len() < 2 {
            return None;
        }
        let mut out = String::new();
        let mut chars = value[1..value.len() - 1].chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == quote {
                return None;
            }
            if ch == '\\' {
                match chars.peek().copied() {
                    None => return None,
                    Some('\'' | '"' | '\\') => out.push(chars.next().unwrap()),
                    Some(_) => out.push(ch),
                }
            } else {
                out.push(ch);
            }
        }
        Some(out)
    }

    pub fn format_value(value: &Value) -> Result<String> {
        match value {
            Value::Object(map) if map.len() == 1 && map.contains_key("$raw") => {
                let raw = &map["$raw"];
                if raw.is_null() || raw.is_array() || raw.is_object() {
                    return Err(Diagnostic::new(
                        "ConfigError",
                        t!(ndf_raw_invalid),
                        t!(ndf_raw_hint),
                    ));
                }
                Ok(strip_comments(&crate::templates::stringify(raw)))
            }
            Value::Object(map) if map.len() == 1 && map.contains_key("$string") => {
                map["$string"].as_str().map(quote).ok_or_else(|| {
                    Diagnostic::new("ConfigError", t!(ndf_string_invalid), t!(ndf_string_hint))
                })
            }
            Value::Null => Ok("Nil".into()),
            Value::Bool(v) => Ok(if *v { "True" } else { "False" }.into()),
            Value::Number(_) => Ok(crate::templates::stringify(value)),
            Value::String(s) => Ok(
                if is_valid_reference(s) || token_like(s) || is_generated_block(s) {
                    s.clone()
                } else {
                    quote(s)
                },
            ),
            Value::Array(vals) => Ok(format!(
                "[{}]",
                vals.iter()
                    .map(format_value)
                    .collect::<Result<Vec<_>>>()?
                    .join(", ")
            )),
            Value::Object(map) => {
                let mut lines = Vec::with_capacity(map.len());
                for (k, v) in map {
                    if !is_identifier(k) {
                        return Err(Diagnostic::new(
                            "ConfigError",
                            t!(ndf_expected_name),
                            t!(ndf_name_hint),
                        ));
                    }
                    lines.push(format!("    {k} = {}", format_value(v)?));
                }
                Ok(format!("(\n{}\n)", lines.join("\n")))
            }
        }
    }

    pub fn quote(value: &str) -> String {
        let delim = if value.contains('\'') && !value.contains('"') {
            '"'
        } else {
            '\''
        };
        let esc = value
            .replace('\\', "\\\\")
            .replace(delim, &format!("\\{delim}"));
        format!("{delim}{esc}{delim}")
    }

    pub(crate) fn is_identifier(s: &str) -> bool {
        let mut b = s.bytes();
        b.next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
            && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
    }

    fn is_valid_reference(s: &str) -> bool {
        if s.starts_with("GUID") {
            return guid_end(s, 0) == Some(s.len());
        }
        let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix("$/")) else {
            return false;
        };
        !rest.is_empty()
            && !s.contains("//")
            && !s.contains("/*")
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_/@.-".contains(&b))
    }

    fn is_generated_block(s: &str) -> bool {
        s.starts_with("// YMB GENERATED BLOCK START | ")
            && crate::generated::regions(s).is_ok_and(|r| r.len() == 1 && r[0].full == (0..s.len()))
    }

    fn token_like(s: &str) -> bool {
        if s.is_empty()
            || s.contains("//")
            || s.contains("/*")
            || (s.contains('/') && s.contains('.'))
        {
            return false;
        }
        if s.contains('/') {
            s.split('/').all(is_identifier)
        } else if s.contains('.') {
            s.split('.').all(is_identifier)
        } else {
            is_identifier(s)
        }
    }

    pub fn parse_list(source: &str) -> Result<Vec<Scalar>> {
        Ok(read::entries(source)?
            .iter()
            .map(|e| parse_scalar(e.text))
            .collect())
    }
}
