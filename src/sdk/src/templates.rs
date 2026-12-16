use std::{
    collections::{HashMap, HashSet},
    io::Write,
    mem::size_of,
};

use serde_json::{Map, Value, json};

use crate::{Diagnostic, Result, t};

const MAX_BYTES: usize = 256 * 1024 * 1024;

pub(crate) struct Budget {
    remaining: usize,
}
impl Default for Budget {
    fn default() -> Self {
        Self {
            remaining: MAX_BYTES,
        }
    }
}
impl Budget {
    pub(crate) fn reserve(&mut self, bytes: usize) -> Result<()> {
        if bytes > self.remaining {
            return Err(budget_error());
        }
        self.remaining -= bytes;
        Ok(())
    }
    pub(crate) fn copy(&mut self, value: &Value) -> Result<Value> {
        self.reserve(value_bytes(value)?)?;
        Ok(value.clone())
    }
    fn stringify(&mut self, value: &Value) -> Result<String> {
        match value {
            Value::String(text) => {
                self.reserve(text.len())?;
                Ok(text.clone())
            }
            Value::Array(_) | Value::Object(_) => {
                struct Bounded<'a> {
                    budget: &'a mut Budget,
                    out: Vec<u8>,
                }
                impl Write for Bounded<'_> {
                    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                        self.budget
                            .reserve(bytes.len())
                            .map_err(|_| std::io::ErrorKind::OutOfMemory)?;
                        self.out.extend_from_slice(bytes);
                        Ok(bytes.len())
                    }
                    fn flush(&mut self) -> std::io::Result<()> {
                        Ok(())
                    }
                }
                let mut w = Bounded {
                    budget: self,
                    out: Vec::new(),
                };
                serde_json::to_writer(&mut w, value).map_err(|_| budget_error())?;
                String::from_utf8(w.out).map_err(|_| budget_error())
            }
            _ => {
                let text = stringify(value);
                self.reserve(text.len())?;
                Ok(text)
            }
        }
    }
}

fn array_bytes(count: usize) -> usize {
    count.saturating_mul(size_of::<Value>())
}
pub(crate) fn map_bytes(count: usize) -> usize {
    count.saturating_mul(2 * (size_of::<(String, Value)>() + 2 * size_of::<usize>()))
}
fn path_bytes(path: &[String]) -> usize {
    path.iter().fold(
        path.len().saturating_mul(size_of::<String>()) + 2 * size_of::<(Vec<String>, Value)>(),
        |b, k| b.saturating_add(k.len()),
    )
}
fn value_bytes(value: &Value) -> Result<usize> {
    if let Value::String(text) = value {
        return Ok(text.len());
    }
    if !value.is_array() && !value.is_object() {
        return Ok(0);
    }
    let mut bytes = 0usize;
    let mut pending = vec![(value, 0usize)];
    while let Some((val, depth)) = pending.pop() {
        if depth > 128 {
            return Err(error(t!(templates_nesting_limit)));
        }
        match val {
            Value::String(s) => bytes = bytes.saturating_add(s.len()),
            Value::Array(arr) => {
                bytes = bytes.saturating_add(array_bytes(arr.len()));
                if bytes > MAX_BYTES {
                    return Ok(bytes);
                }
                pending.extend(arr.iter().map(|v| (v, depth + 1)));
            }
            Value::Object(map) => {
                bytes = bytes.saturating_add(map_bytes(map.len()));
                for k in map.keys() {
                    bytes = bytes.saturating_add(k.len());
                }
                if bytes > MAX_BYTES {
                    return Ok(bytes);
                }
                pending.extend(map.values().map(|v| (v, depth + 1)));
            }
            _ => (),
        }
    }
    Ok(bytes)
}

fn budget_error() -> Box<Diagnostic> {
    Diagnostic::new(
        "ConfigError",
        t!(templates_budget_exceeded),
        t!(templates_budget_hint),
    )
    .code("E28")
}
fn error(reason: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::new("ConfigError", reason, t!(templates_hint))
}

pub fn resolve(value: &Value, variables: &Value) -> Result<Value> {
    Resolver::new(variables).resolve(value)
}
pub fn resolve_resolved(value: &Value, variables: &Value) -> Result<Value> {
    Resolver::resolved(variables).resolve(value)
}
pub fn resolve_with_literals(
    value: &Value,
    variables: &Value,
    literals: HashSet<String>,
) -> Result<Value> {
    Resolver::with_literals(variables, literals).resolve(value)
}
pub(crate) fn resolve_in_budget_with_scope(
    value: &Value,
    variables: &Value,
    scope: &[(&str, &Value)],
    resolved_variables: bool,
    budget: &mut Budget,
) -> Result<Value> {
    let mut resolver = if resolved_variables {
        Resolver::resolved(variables)
    } else {
        Resolver::new(variables)
    };
    resolver.scope = scope;
    std::mem::swap(&mut resolver.budget, budget);
    let result = resolver.resolve(value);
    std::mem::swap(&mut resolver.budget, budget);
    result
}

pub fn merge(base: &mut Value, next: &Value) {
    merge_at(base, next, 0);
}

fn merge_at(base: &mut Value, next: &Value, depth: usize) {
    if let (Value::Object(base), Value::Object(next)) = (&mut *base, next)
        && depth < 128
    {
        for (key, value) in next {
            match base.get_mut(key) {
                Some(prev) => merge_at(prev, value, depth + 1),
                None => {
                    base.insert(key.clone(), value.clone());
                }
            }
        }
    } else {
        // Beyond the nesting limit the overlay replaces the base wholesale.
        *base = next.clone();
    }
}

pub fn stringify(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) if n.is_f64() => {
            let v = n.as_f64().unwrap();
            if v.fract() == 0.0 && v.abs() <= 9_007_199_254_740_991.0 {
                (v as i64).to_string()
            } else {
                n.to_string()
            }
        }
        _ => value.to_string(),
    }
}

pub fn numeric(value: &Value) -> Result<f64> {
    value
        .as_f64()
        .filter(|v| v.is_finite())
        .ok_or_else(|| error(t!(templates_finite_number)))
}

pub(crate) fn round(value: f64) -> f64 {
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

pub fn number(value: f64) -> Result<Value> {
    if !value.is_finite() {
        return Err(error(t!(templates_non_finite)));
    }
    if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
        Ok(json!(value as i64))
    } else {
        Ok(json!(value))
    }
}

fn integer(value: &Value, minimum: i64) -> Result<i64> {
    let v = numeric(value)?;
    if v.fract() != 0.0 || v.abs() > 9_007_199_254_740_991.0 || v < minimum as f64 {
        return Err(error(t!(templates_int_range)));
    }
    Ok(v as i64)
}

fn array(value: &Value) -> Result<&[Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| error(t!(templates_expected_array)))
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

pub fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| equal(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(k, v)| b.get(k).is_some_and(|w| equal(v, w)))
        }
        _ => a == b,
    }
}

fn compare(a: &Value, b: &Value) -> Result<Option<std::cmp::Ordering>> {
    match (a, b) {
        (Value::String(a), Value::String(b)) => Ok(Some(a.encode_utf16().cmp(b.encode_utf16()))),
        _ if (a.is_number() || a.is_string()) && (b.is_number() || b.is_string()) => {
            let n = |v: &Value| {
                v.as_f64()
                    .or_else(|| {
                        v.as_str().and_then(|s| {
                            if s.trim().is_empty() {
                                Some(0.0)
                            } else {
                                s.trim().parse().ok()
                            }
                        })
                    })
                    .filter(|n| n.is_finite())
            };
            Ok(n(a).zip(n(b)).and_then(|(a, b)| a.partial_cmp(&b)))
        }
        _ => Err(error(t!(templates_compare_types))),
    }
}

fn is_name(value: &str) -> bool {
    let mut b = value.bytes();
    b.next()
        .is_some_and(|v| v.is_ascii_alphabetic() || b"_$".contains(&v))
        && b.all(|v| v.is_ascii_alphanumeric() || b"_$".contains(&v))
}

fn helper_name(name: &str) -> bool {
    matches!(
        name,
        "csv"
            | "round"
            | "decimal"
            | "join"
            | "repeat"
            | "len"
            | "concat"
            | "pluck"
            | "numbers"
            | "integers"
            | "nonNegativeNumbers"
            | "range"
            | "sum"
            | "cartesian"
            | "majorMinor"
            | "split"
            | "slice"
            | "replace"
            | "trim"
            | "lower"
            | "upper"
    )
}

fn slice_bound(index: i64, len: usize) -> usize {
    let len_i128 = len as i128;
    let resolved = if index < 0 {
        len_i128 + index as i128
    } else {
        index as i128
    };
    resolved.clamp(0, len_i128) as usize
}

fn raw_step<'a>(value: &'a Value, segment: &str, numeric_key: bool) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map.get(segment),
        Value::Array(arr) if numeric_key => arr.get(segment.parse::<usize>().ok()?),
        _ => None,
    }
}

fn raw_member<'a>(mut value: &'a Value, path: &[String]) -> Option<&'a Value> {
    for seg in path {
        value = match value {
            Value::Object(map) => map.get(seg)?,
            Value::Array(arr) => arr.get(seg.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(value)
}

fn member_key(value: &Value) -> Result<String> {
    match value {
        Value::String(v) => Ok(v.clone()),
        Value::Number(n) if n.as_f64().is_some_and(|v| v.fract() == 0.0) => Ok(stringify(value)),
        _ => Err(error(t!(templates_member_key))),
    }
}

fn read_member(value: &Value, key: &Value, budget: &mut Budget) -> Result<Value> {
    match value {
        Value::Object(map) => {
            budget.reserve(value_bytes(key)?)?;
            budget.copy(
                map.get(&member_key(key)?)
                    .ok_or_else(|| error(t!(templates_member_missing)))?,
            )
        }
        Value::Array(values) => {
            let idx =
                usize::try_from(integer(key, 0)?).map_err(|_| error(t!(templates_array_oob)))?;
            values
                .get(idx)
                .ok_or_else(|| error(t!(templates_array_oob)))
                .and_then(|v| budget.copy(v))
        }
        Value::String(s) => {
            let idx =
                usize::try_from(integer(key, 0)?).map_err(|_| error(t!(templates_string_oob)))?;
            let unit = s
                .encode_utf16()
                .nth(idx)
                .ok_or_else(|| error(t!(templates_string_oob)))?;
            let ch =
                char::from_u32(unit as u32).ok_or_else(|| error(t!(templates_surrogate_split)))?;
            budget.reserve(ch.len_utf8())?;
            Ok(Value::String(ch.to_string()))
        }
        _ => Err(error(t!(templates_member_target))),
    }
}

pub struct Resolver<'a> {
    variables: &'a Value,
    scope: &'a [(&'a str, &'a Value)],
    resolved_variables: bool,
    literals: HashSet<String>,
    active: HashSet<Vec<String>>,
    cache: HashMap<Vec<String>, Value>,
    depth: usize,
    eval_depth: usize,
    budget: Budget,
}

impl<'a> Resolver<'a> {
    pub fn new(variables: &'a Value) -> Self {
        Self::with_literals(variables, HashSet::from(["config".to_owned()]))
    }
    pub fn resolved(variables: &'a Value) -> Self {
        Self {
            resolved_variables: true,
            ..Self::with_literals(variables, HashSet::new())
        }
    }
    pub fn with_literals(variables: &'a Value, literals: HashSet<String>) -> Self {
        Self {
            variables,
            scope: &[],
            resolved_variables: false,
            literals,
            active: HashSet::new(),
            cache: HashMap::new(),
            depth: 0,
            eval_depth: 0,
            budget: Budget::default(),
        }
    }

    fn is_literal_path(&self, path: &[String]) -> bool {
        if self.literals.is_empty() {
            return false;
        }
        if let Some(first) = path.first()
            && self.literals.contains(first)
        {
            return true;
        }
        if path.len() > 1 {
            let mut joined = String::new();
            for (i, seg) in path.iter().enumerate() {
                if i > 0 {
                    joined.push('.');
                }
                joined.push_str(seg);
                if self.literals.contains(&joined) {
                    return true;
                }
            }
        }
        false
    }

    fn lookup_root(&self, name: &str) -> Option<(&'a Value, bool)> {
        for &(k, v) in self.scope.iter().rev() {
            if k == name {
                return Some((v, true));
            }
        }
        self.variables
            .get(name)
            .map(|v| (v, self.resolved_variables || self.literals.contains(name)))
    }

    fn lookup_raw(&self, path: &[String]) -> Option<(&'a Value, bool)> {
        let (first, rest) = path.split_first()?;
        let (root, is_lit) = self.lookup_root(first)?;
        let is_lit = is_lit || self.is_literal_path(path);
        raw_member(root, rest).map(|v| (v, is_lit))
    }

    pub fn resolve(&mut self, value: &Value) -> Result<Value> {
        if self.literals.iter().any(|name| {
            self.variables
                .get(name)
                .is_some_and(|lit| std::ptr::eq(lit, value))
        }) {
            return self.budget.copy(value);
        }
        if self.depth >= 128 {
            return Err(error(t!(templates_nesting_limit)));
        }
        let is_root = std::ptr::eq(self.variables, value);
        self.depth += 1;
        let result = (|| match value {
            Value::String(text) => self.interpolate(text),
            Value::Array(values) => {
                self.budget.reserve(array_bytes(values.len()))?;
                let mut out = Vec::with_capacity(values.len());
                for v in values {
                    out.push(self.resolve(v)?);
                }
                Ok(Value::Array(out))
            }
            Value::Object(values) => {
                self.budget.reserve(
                    values
                        .keys()
                        .fold(map_bytes(values.len()), |n, k| n.saturating_add(k.len())),
                )?;
                let mut out = Map::with_capacity(values.len());
                for (k, v) in values {
                    let next = if is_root && self.literals.contains(k) {
                        self.budget.copy(v)?
                    } else {
                        self.resolve(v)?
                    };
                    out.insert(k.clone(), next);
                }
                Ok(Value::Object(out))
            }
            v => self.budget.copy(v),
        })();
        self.depth -= 1;
        result
    }

    pub fn expression(&mut self, source: &str) -> Result<Value> {
        let source = source.trim();
        // `true`, `false`, and `null` are always literals, exactly as inside expressions.
        if source.len() <= 1_048_576
            && is_name(source)
            && !matches!(source, "true" | "false" | "null")
        {
            self.budget.reserve(source.len())?;
            return self.resolve_path(&[source.to_owned()]);
        }
        let ast = ExprParser::new(source)?.parse()?;
        self.evaluate(&ast)
    }

    pub fn resolve_path(&mut self, path: &[String]) -> Result<Value> {
        if let Some(val) = self.cache.get(path) {
            return self.budget.copy(val);
        }
        self.budget.reserve(path_bytes(path))?;
        if !self.active.insert(path.to_vec()) {
            return Err(error(t!(templates_circular_ref, path = path.join("."))));
        }
        let result = (|| {
            if self.active.len() > 128 {
                return Err(error(t!(templates_nesting_limit)));
            }
            let (raw, is_lit) = self
                .lookup_raw(path)
                .ok_or_else(|| error(t!(templates_unknown_var, path = path.join("."))))?;
            if is_lit {
                return self.budget.copy(raw);
            }
            let value = match raw {
                Value::Object(values) => {
                    self.budget.reserve(
                        values
                            .keys()
                            .fold(map_bytes(values.len()), |n, k| n.saturating_add(k.len())),
                    )?;
                    let mut out = Map::with_capacity(values.len());
                    for k in values.keys() {
                        let nested = self.child_path(path, k)?;
                        out.insert(k.clone(), self.resolve_path(&nested)?);
                    }
                    Value::Object(out)
                }
                Value::Array(values) => {
                    self.budget.reserve(array_bytes(values.len()))?;
                    let mut out = Vec::with_capacity(values.len());
                    for idx in 0..values.len() {
                        let key = idx.to_string();
                        self.budget.reserve(key.len())?;
                        let nested = self.child_path(path, &key)?;
                        out.push(self.resolve_path(&nested)?);
                    }
                    Value::Array(out)
                }
                _ => self.resolve(raw)?,
            };
            self.budget.reserve(path_bytes(path))?;
            self.cache.insert(path.to_vec(), self.budget.copy(&value)?);
            Ok(value)
        })();
        self.active.remove(path);
        result
    }

    fn child_path(&mut self, path: &[String], key: &str) -> Result<Vec<String>> {
        self.budget.reserve(
            path_bytes(path)
                .saturating_add(size_of::<String>())
                .saturating_add(key.len()),
        )?;
        let mut nested = Vec::with_capacity(path.len() + 1);
        nested.extend(path.iter().cloned());
        nested.push(key.to_owned());
        Ok(nested)
    }

    fn interpolate(&mut self, text: &str) -> Result<Value> {
        let (mut cursor, mut out) = (0, String::new());
        while let Some(rel) = text[cursor..].find("${") {
            let start = cursor + rel;
            self.budget.reserve(start - cursor)?;
            out.push_str(&text[cursor..start]);
            let (mut at, mut quote, mut escaped, mut end) = (start + 2, None, false, None);
            for ch in text[at..].chars() {
                if escaped {
                    escaped = false;
                } else if quote.is_some() && ch == '\\' {
                    escaped = true;
                } else if quote == Some(ch) {
                    quote = None;
                } else if quote.is_none() && matches!(ch, '\'' | '"') {
                    quote = Some(ch);
                } else if quote.is_none() && ch == '}' {
                    end = Some(at);
                    break;
                }
                at += ch.len_utf8();
            }
            let end = end.ok_or_else(|| error(t!(templates_unterminated)))?;
            let val = self.expression(&text[start + 2..end])?;
            if start == 0 && end + 1 == text.len() {
                return Ok(val);
            }
            let rendered = self.budget.stringify(&val)?;
            self.budget.reserve(rendered.len())?;
            out.push_str(&rendered);
            cursor = end + 1;
        }
        self.budget.reserve(text.len() - cursor)?;
        out.push_str(&text[cursor..]);
        Ok(Value::String(out))
    }

    fn evaluate(&mut self, node: &Expr<'_>) -> Result<Value> {
        if self.eval_depth >= 128 {
            return Err(error(t!(templates_nesting_limit)));
        }
        self.eval_depth += 1;
        let res = self.eval_inner(node);
        self.eval_depth -= 1;
        res
    }

    fn eval_member_chain(&mut self, node: &Expr<'_>) -> Result<Value> {
        let mut props = Vec::new();
        let mut root = node;
        while let Expr::Member(obj, prop) = root {
            props.push(prop.as_ref());
            root = obj.as_ref();
        }
        props.reverse();
        if let Expr::Name(name) = root
            && let Some((mut current_raw, _)) = self.lookup_root(name)
        {
            let name_owned = (*name).to_owned();
            self.budget
                .reserve(path_bytes(std::slice::from_ref(&name_owned)))?;
            let mut path = vec![name_owned];
            let mut cursor = 0usize;
            let mut eval_keys: Vec<Value> = Vec::with_capacity(props.len());
            for prop in &props {
                let key = self.evaluate(prop)?;
                if cursor == eval_keys.len()
                    && let Ok(seg) = member_key(&key)
                    && let Some(next_raw) = raw_step(current_raw, &seg, key.is_number())
                {
                    self.budget
                        .reserve(value_bytes(&key)?.saturating_add(2 * size_of::<String>()))?;
                    path.push(seg);
                    current_raw = next_raw;
                    cursor += 1;
                }
                eval_keys.push(key);
            }
            let mut current = self.resolve_path(&path)?;
            for key in &eval_keys[cursor..] {
                current = read_member(&current, key, &mut self.budget)?;
            }
            return Ok(current);
        }
        let mut current = self.evaluate(root)?;
        for prop in props {
            let key = self.evaluate(prop)?;
            current = read_member(&current, &key, &mut self.budget)?;
        }
        Ok(current)
    }

    fn eval_inner(&mut self, node: &Expr<'_>) -> Result<Value> {
        match node {
            Expr::Literal(v) => self.budget.copy(v),
            Expr::Name(name) => self.resolve_path(&[(*name).to_owned()]),
            Expr::Array(vals) => {
                self.budget.reserve(array_bytes(vals.len()))?;
                vals.iter()
                    .map(|v| self.evaluate(v))
                    .collect::<Result<Vec<_>>>()
                    .map(Value::Array)
            }
            Expr::Unary(op, val) => {
                let v = self.evaluate(val)?;
                match op {
                    UnaryOp::Not => Ok(Value::Bool(!truthy(&v))),
                    UnaryOp::Pos => number(numeric(&v)?),
                    UnaryOp::Neg => number(-numeric(&v)?),
                }
            }
            Expr::Binary(op, lhs, rhs) => {
                let left = self.evaluate(lhs)?;
                if (*op == BinOp::And && !truthy(&left)) || (*op == BinOp::Or && truthy(&left)) {
                    return Ok(left);
                }
                let right = self.evaluate(rhs)?;
                match op {
                    BinOp::And | BinOp::Or => Ok(right),
                    BinOp::Add if left.is_string() || right.is_string() => {
                        let l = self.budget.stringify(&left)?;
                        let r = self.budget.stringify(&right)?;
                        self.budget.reserve(l.len().saturating_add(r.len()))?;
                        Ok(Value::String(l + &r))
                    }
                    BinOp::Add => number(numeric(&left)? + numeric(&right)?),
                    BinOp::Sub => number(numeric(&left)? - numeric(&right)?),
                    BinOp::Mul => number(numeric(&left)? * numeric(&right)?),
                    BinOp::Div | BinOp::Rem => {
                        let (a, b) = (numeric(&left)?, numeric(&right)?);
                        if b == 0.0 {
                            return Err(error(t!(templates_div_zero)));
                        }
                        number(if *op == BinOp::Div { a / b } else { a % b })
                    }
                    BinOp::Eq => Ok(Value::Bool(equal(&left, &right))),
                    BinOp::Ne => Ok(Value::Bool(!equal(&left, &right))),
                    BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                        let cmp = compare(&left, &right)?;
                        Ok(Value::Bool(match op {
                            BinOp::Lt => cmp.is_some_and(|o| o.is_lt()),
                            BinOp::Le => cmp.is_some_and(|o| o.is_le()),
                            BinOp::Gt => cmp.is_some_and(|o| o.is_gt()),
                            _ => cmp.is_some_and(|o| o.is_ge()),
                        }))
                    }
                }
            }
            Expr::Conditional(cond, yes, no) => {
                let c = self.evaluate(cond)?;
                self.evaluate(if truthy(&c) { yes } else { no })
            }
            Expr::Member(_, _) => self.eval_member_chain(node),
            Expr::Call(name, args) => {
                self.budget.reserve(array_bytes(args.len()))?;
                let vals = args
                    .iter()
                    .map(|a| self.evaluate(a))
                    .collect::<Result<Vec<_>>>()?;
                call_helper(name, &vals, &mut self.budget)
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UnaryOp {
    Not,
    Pos,
    Neg,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BinOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

enum Expr<'a> {
    Literal(Value),
    Name(&'a str),
    Array(Vec<Expr<'a>>),
    Unary(UnaryOp, Box<Expr<'a>>),
    Binary(BinOp, Box<Expr<'a>>, Box<Expr<'a>>),
    Conditional(Box<Expr<'a>>, Box<Expr<'a>>, Box<Expr<'a>>),
    Member(Box<Expr<'a>>, Box<Expr<'a>>),
    Call(&'a str, Vec<Expr<'a>>),
}

struct Tok<'a> {
    text: &'a str,
    literal: Option<Value>,
    name: bool,
}

struct ExprParser<'a> {
    tokens: Vec<Tok<'a>>,
    cursor: usize,
    depth: usize,
}

impl<'a> ExprParser<'a> {
    fn new(source: &'a str) -> Result<Self> {
        if source.len() > 1_048_576 {
            return Err(error(t!(templates_expr_too_large)));
        }
        let mut tokens = Vec::new();
        let mut cursor = 0;
        let bytes = source.as_bytes();
        while cursor < bytes.len() {
            let ch = source[cursor..].chars().next().unwrap();
            if ch.is_whitespace() {
                cursor += ch.len_utf8();
                continue;
            }
            let start = cursor;
            if ch == '\'' || ch == '"' {
                cursor += 1;
                let mut val = String::new();
                let mut closed = false;
                while cursor < bytes.len() {
                    let cur = source[cursor..].chars().next().unwrap();
                    cursor += cur.len_utf8();
                    if cur == ch {
                        closed = true;
                        break;
                    }
                    if cur == '\\' {
                        let esc = source[cursor..]
                            .chars()
                            .next()
                            .ok_or_else(|| error(t!(templates_unclosed_escape)))?;
                        cursor += esc.len_utf8();
                        match esc {
                            'n' => val.push('\n'),
                            'r' => val.push('\r'),
                            't' => val.push('\t'),
                            'b' => val.push('\u{8}'),
                            'f' => val.push('\u{c}'),
                            'u' => {
                                let end = cursor + 4;
                                let digits = source
                                    .get(cursor..end)
                                    .filter(|d| d.bytes().all(|b| b.is_ascii_hexdigit()))
                                    .ok_or_else(|| error(t!(templates_bad_unicode)))?;
                                let code = u32::from_str_radix(digits, 16)
                                    .ok()
                                    .and_then(char::from_u32)
                                    .ok_or_else(|| error(t!(templates_bad_unicode)))?;
                                val.push(code);
                                cursor = end;
                            }
                            other => val.push(other),
                        }
                    } else {
                        val.push(cur);
                    }
                }
                if !closed {
                    return Err(error(t!(templates_unclosed_str)));
                }
                tokens.push(Tok {
                    text: &source[start..cursor],
                    literal: Some(Value::String(val)),
                    name: false,
                });
            } else if ch.is_ascii_digit()
                || (ch == '.' && bytes.get(cursor + 1).is_some_and(u8::is_ascii_digit))
            {
                cursor += 1;
                while bytes
                    .get(cursor)
                    .is_some_and(|b| b.is_ascii_digit() || *b == b'.')
                {
                    cursor += 1;
                }
                if bytes.get(cursor - 1) == Some(&b'.') {
                    return Err(error(t!(templates_dangling_dot)));
                }
                if matches!(bytes.get(cursor), Some(b'e' | b'E')) {
                    cursor += 1;
                    if matches!(bytes.get(cursor), Some(b'+' | b'-')) {
                        cursor += 1;
                    }
                    while bytes.get(cursor).is_some_and(u8::is_ascii_digit) {
                        cursor += 1;
                    }
                }
                let val: f64 = source[start..cursor]
                    .parse()
                    .map_err(|_| error(t!(templates_bad_number)))?;
                tokens.push(Tok {
                    text: &source[start..cursor],
                    literal: Some(number(val)?),
                    name: false,
                });
            } else if ch.is_ascii_alphabetic() || ch == '_' || ch == '$' {
                cursor += 1;
                while bytes
                    .get(cursor)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || b"_$".contains(b))
                {
                    cursor += 1;
                }
                tokens.push(Tok {
                    text: &source[start..cursor],
                    literal: None,
                    name: true,
                });
            } else {
                cursor += ch.len_utf8();
                if ["&&", "||", "==", "!=", "<=", ">="]
                    .iter()
                    .any(|s| source[start..].starts_with(s))
                {
                    cursor = start + 2;
                }
                let text = &source[start..cursor];
                if !matches!(
                    text,
                    "+" | "-"
                        | "*"
                        | "/"
                        | "%"
                        | "!"
                        | "&&"
                        | "||"
                        | "=="
                        | "!="
                        | "<"
                        | ">"
                        | "<="
                        | ">="
                        | "?"
                        | ":"
                        | "("
                        | ")"
                        | "["
                        | "]"
                        | "."
                        | ","
                ) {
                    return Err(error(t!(templates_bad_token, token = text)));
                }
                tokens.push(Tok {
                    text,
                    literal: None,
                    name: false,
                });
            }
        }
        tokens.push(Tok {
            text: "",
            literal: None,
            name: false,
        });
        Ok(Self {
            tokens,
            cursor: 0,
            depth: 0,
        })
    }

    fn peek(&self) -> &'a str {
        self.tokens[self.cursor].text
    }
    fn take(&mut self, text: &str) -> bool {
        if self.peek() == text {
            self.cursor += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, expected: &str) -> Result<()> {
        if !self.take(expected) {
            return Err(error(t!(
                templates_expected_found,
                expected = expected,
                found = self.peek()
            )));
        }
        Ok(())
    }
    fn parse(mut self) -> Result<Expr<'a>> {
        let (node, _) = self.expr(0)?;
        if !self.peek().is_empty() {
            return Err(error(t!(
                templates_expected_found,
                expected = "end of expression",
                found = self.peek()
            )));
        }
        Ok(node)
    }

    fn expr(&mut self, min_prec: u8) -> Result<(Expr<'a>, usize)> {
        self.depth += 1;
        if self.depth > 128 {
            return Err(error(t!(templates_nesting_limit)));
        }
        let (mut node, mut tree_depth) = match self.peek() {
            "+" | "-" | "!" => {
                let op = match self.peek() {
                    "!" => UnaryOp::Not,
                    "+" => UnaryOp::Pos,
                    _ => UnaryOp::Neg,
                };
                self.cursor += 1;
                let (val, d) = self.expr(8)?;
                (Expr::Unary(op, Box::new(val)), d + 1)
            }
            "(" => {
                self.cursor += 1;
                let inner = self.expr(0)?;
                self.expect(")")?;
                inner
            }
            "[" => {
                self.cursor += 1;
                let (mut vals, mut d) = (Vec::new(), 1usize);
                if self.peek() != "]" {
                    loop {
                        let (v, vd) = self.expr(0)?;
                        d = d.max(vd + 1);
                        vals.push(v);
                        if !self.take(",") {
                            break;
                        }
                        if self.peek() == "]" {
                            return Err(error(t!(templates_trailing_comma)));
                        }
                    }
                }
                self.expect("]")?;
                (Expr::Array(vals), d)
            }
            _ => {
                let tok = &mut self.tokens[self.cursor];
                if let Some(lit) = tok.literal.take() {
                    self.cursor += 1;
                    (Expr::Literal(lit), 1)
                } else if tok.name {
                    let text = tok.text;
                    self.cursor += 1;
                    let expr = match text {
                        "true" => Expr::Literal(Value::Bool(true)),
                        "false" => Expr::Literal(Value::Bool(false)),
                        "null" => Expr::Literal(Value::Null),
                        _ => Expr::Name(text),
                    };
                    (expr, 1)
                } else {
                    return Err(error(t!(templates_expected_expr, found = tok.text)));
                }
            }
        };
        loop {
            if tree_depth > 128 {
                return Err(error(t!(templates_nesting_limit)));
            }
            if self.take(".") {
                if !self.tokens[self.cursor].name {
                    return Err(error(t!(templates_expected_member_name)));
                }
                let member = self.tokens[self.cursor].text;
                self.cursor += 1;
                node = Expr::Member(
                    Box::new(node),
                    Box::new(Expr::Literal(Value::String(member.to_owned()))),
                );
                tree_depth += 1;
                continue;
            }
            if self.take("[") {
                let (member, d) = self.expr(0)?;
                self.expect("]")?;
                node = Expr::Member(Box::new(node), Box::new(member));
                tree_depth = tree_depth.max(d) + 1;
                continue;
            }
            if self.peek() == "(" {
                let Expr::Name(name) = node else {
                    break;
                };
                self.cursor += 1;
                let mut args = Vec::new();
                if self.peek() != ")" {
                    loop {
                        let (arg, d) = self.expr(0)?;
                        tree_depth = tree_depth.max(d + 1);
                        args.push(arg);
                        if !self.take(",") {
                            break;
                        }
                    }
                }
                self.expect(")")?;
                if !helper_name(name) {
                    return Err(error(t!(templates_unknown_helper, name = name)));
                }
                node = Expr::Call(name, args);
                continue;
            }
            let (op, prec) = match self.peek() {
                "||" => (BinOp::Or, 1),
                "&&" => (BinOp::And, 2),
                "==" => (BinOp::Eq, 3),
                "!=" => (BinOp::Ne, 3),
                "<" => (BinOp::Lt, 4),
                "<=" => (BinOp::Le, 4),
                ">" => (BinOp::Gt, 4),
                ">=" => (BinOp::Ge, 4),
                "+" => (BinOp::Add, 5),
                "-" => (BinOp::Sub, 5),
                "*" => (BinOp::Mul, 6),
                "/" => (BinOp::Div, 6),
                "%" => (BinOp::Rem, 6),
                _ => break,
            };
            if prec < min_prec {
                break;
            }
            self.cursor += 1;
            let (rhs, d) = self.expr(prec + 1)?;
            node = Expr::Binary(op, Box::new(node), Box::new(rhs));
            tree_depth = tree_depth.max(d) + 1;
        }
        if min_prec == 0 && self.take("?") {
            let (yes, yd) = self.expr(0)?;
            self.expect(":")?;
            let (no, nd) = self.expr(0)?;
            node = Expr::Conditional(Box::new(node), Box::new(yes), Box::new(no));
            tree_depth = tree_depth.max(yd).max(nd) + 1;
        }
        if tree_depth > 128 {
            return Err(error(t!(templates_nesting_limit)));
        }
        self.depth -= 1;
        Ok((node, tree_depth))
    }
}

fn call_helper(name: &str, args: &[Value], budget: &mut Budget) -> Result<Value> {
    let arity = |min: usize, max: Option<usize>| -> Result<()> {
        if args.len() < min {
            return Err(error(t!(
                templates_missing_arg,
                index = args.len() + 1,
                name = name
            )));
        }
        if let Some(max) = max
            && args.len() > max
        {
            return Err(error(t!(
                templates_too_many_args,
                name = name,
                max = max,
                got = args.len()
            )));
        }
        Ok(())
    };
    let arg = |i: usize| {
        args.get(i)
            .ok_or_else(|| error(t!(templates_missing_arg, index = i + 1, name = name)))
    };
    match name {
        "csv" => {
            arity(1, Some(1))?;
            let val = budget.stringify(arg(0)?)?;
            let esc = val.len().saturating_add(
                val.bytes()
                    .filter(|b| matches!(b, b'"' | b'\r' | b'\n'))
                    .count(),
            );
            budget.reserve(esc.saturating_mul(3).saturating_add(2))?;
            Ok(Value::String(crate::text::csv_cell(&val)))
        }
        "round" => {
            arity(1, Some(1))?;
            number(round(numeric(arg(0)?)?))
        }
        "decimal" => {
            arity(1, Some(1))?;
            let mut val = number(numeric(arg(0)?)?)?.to_string();
            if !val.contains(['.', 'e', 'E']) {
                val.push_str(".0");
            }
            budget.reserve(val.len())?;
            Ok(Value::String(val))
        }
        "len" => {
            arity(1, Some(1))?;
            number(match arg(0)? {
                Value::String(v) => v.encode_utf16().count(),
                Value::Array(v) => v.len(),
                Value::Object(v) => v.len(),
                _ => return Err(error(t!(templates_len_type))),
            } as f64)
        }
        "join" => {
            arity(1, Some(2))?;
            let sep = args
                .get(1)
                .map_or_else(|| Ok(",".into()), |v| budget.stringify(v))?;
            let vals = array(arg(0)?)?;
            budget.reserve(vals.len().saturating_mul(size_of::<String>()))?;
            let strs = vals
                .iter()
                .map(|v| budget.stringify(v))
                .collect::<Result<Vec<_>>>()?;
            let bytes = strs.iter().fold(
                sep.len().saturating_mul(strs.len().saturating_sub(1)),
                |b, s| b.saturating_add(s.len()),
            );
            budget.reserve(bytes)?;
            Ok(Value::String(strs.join(&sep)))
        }
        "repeat" => {
            arity(2, Some(2))?;
            let count = usize::try_from(integer(arg(1)?, 0)?)
                .map_err(|_| error(t!(templates_int_range)))?;
            if count == 0 {
                return Ok(Value::Array(Vec::new()));
            }
            budget.reserve(
                array_bytes(count).saturating_add(value_bytes(arg(0)?)?.saturating_mul(count)),
            )?;
            Ok(Value::Array(vec![arg(0)?.clone(); count]))
        }
        "concat" => {
            let bytes = args.iter().try_fold(0usize, |b, v| {
                array(v)?;
                Ok::<_, Box<Diagnostic>>(b.saturating_add(value_bytes(v)?))
            })?;
            budget.reserve(bytes)?;
            Ok(Value::Array(
                args.iter()
                    .flat_map(|a| a.as_array().unwrap().iter().cloned())
                    .collect(),
            ))
        }
        "pluck" => {
            arity(2, Some(2))?;
            let key = arg(1)?
                .as_str()
                .ok_or_else(|| error(t!(templates_pluck_key)))?;
            let vals = array(arg(0)?)?;
            budget.reserve(array_bytes(vals.len()))?;
            let mut out = Vec::with_capacity(vals.len());
            for v in vals {
                let field = v
                    .as_object()
                    .and_then(|m| m.get(key))
                    .ok_or_else(|| error(t!(templates_pluck_missing, key = key)))?;
                out.push(budget.copy(field)?);
            }
            Ok(Value::Array(out))
        }
        "numbers" | "integers" | "nonNegativeNumbers" => {
            arity(1, Some(1))?;
            let mut out = Vec::new();
            for v in array(arg(0)?)? {
                let n = numeric(v)?;
                if name == "numbers"
                    || (name == "integers" && n.fract() == 0.0)
                    || (name == "nonNegativeNumbers" && n >= 0.0)
                {
                    budget.reserve(2 * size_of::<Value>())?;
                    out.push(number(n)?);
                }
            }
            Ok(Value::Array(out))
        }
        "sum" => {
            arity(1, Some(1))?;
            number(
                array(arg(0)?)?
                    .iter()
                    .try_fold(0.0, |acc, v| Ok::<_, Box<Diagnostic>>(acc + numeric(v)?))?,
            )
        }
        "range" => {
            if !(1..=3).contains(&args.len()) {
                return Err(error(t!(templates_range_arity)));
            }
            let (start, end, step) = if args.len() == 1 {
                (0, integer(arg(0)?, i64::MIN)?, 1)
            } else {
                (
                    integer(arg(0)?, i64::MIN)?,
                    integer(arg(1)?, i64::MIN)?,
                    if args.len() == 3 {
                        integer(arg(2)?, i64::MIN)?
                    } else {
                        1
                    },
                )
            };
            if step == 0 {
                return Err(error(t!(templates_range_zero)));
            }
            let dist = if step > 0 { end - start } else { start - end };
            let count = usize::try_from((dist.max(0) as u64).div_ceil(step.unsigned_abs()))
                .map_err(|_| error(t!(templates_int_range)))?;
            budget.reserve(array_bytes(count))?;
            Ok(Value::Array(
                (0..count).map(|i| json!(start + i as i64 * step)).collect(),
            ))
        }
        "cartesian" => {
            arity(2, Some(3))?;
            // Borrow array inputs and represent numeric axes by their lengths.
            // In particular, an empty product never materializes either axis.
            let axis_len = |v: &Value| -> Result<usize> {
                if let Value::Array(arr) = v {
                    Ok(arr.len())
                } else {
                    usize::try_from(integer(v, 0)?).map_err(|_| error(t!(templates_int_range)))
                }
            };
            let left = axis_len(&args[0])?;
            let right = axis_len(&args[1])?;
            let count = left.saturating_mul(right);
            if count == 0 {
                return Ok(Value::Array(Vec::new()));
            }
            budget.reserve(array_bytes(count))?;
            let template = args
                .get(2)
                .map_or_else(|| Ok("[{left}, {right}]".into()), |v| budget.stringify(v))?;
            let mut occurrences = [0usize; 5];
            let mut parts = Vec::new();
            let mut lit_bytes = template.len();
            let mut cursor = 0;
            for (open, _) in template.match_indices('{') {
                if open < cursor {
                    continue;
                }
                let tail = &template[open + 1..];
                let slot = ["left}", "right}", "leftIndex}", "rightIndex}", "index}"]
                    .into_iter()
                    .enumerate()
                    .find(|(_, pat)| tail.starts_with(pat));
                if let Some((idx, pat)) = slot {
                    budget.reserve(2 * size_of::<(&str, usize)>())?;
                    parts.push((&template[cursor..open], idx));
                    occurrences[idx] += 1;
                    cursor = open + 1 + pat.len();
                    lit_bytes -= 1 + pat.len();
                }
            }
            // Render every axis value and index once: O(left + right), not O(left * right).
            let mut axis = |slot: usize, len: usize| -> Result<Vec<String>> {
                if occurrences[slot] == 0 {
                    return Ok(Vec::new());
                }
                if slot < 2
                    && let Some(items) = args[slot].as_array()
                {
                    return items.iter().map(|v| budget.stringify(v)).collect();
                }
                (0..len)
                    .map(|i| {
                        let text = i.to_string();
                        budget.reserve(text.len())?;
                        Ok(text)
                    })
                    .collect()
            };
            let rendered_axes = [
                axis(0, left)?,
                axis(1, right)?,
                axis(2, left)?,
                axis(3, right)?,
            ];
            let mut out = Vec::with_capacity(count);
            for li in 0..left {
                for ri in 0..right {
                    let index = if occurrences[4] > 0 {
                        out.len().to_string()
                    } else {
                        String::new()
                    };
                    let value = |slot: usize| match slot {
                        0 | 2 => rendered_axes[slot][li].as_str(),
                        1 | 3 => rendered_axes[slot][ri].as_str(),
                        _ => index.as_str(),
                    };
                    let bytes = parts.iter().fold(lit_bytes, |b, &(_, slot)| {
                        b.saturating_add(value(slot).len())
                    });
                    // Bound substitution work even when every slot renders empty.
                    budget.reserve(bytes.max(parts.len()))?;
                    let mut rendered = String::with_capacity(bytes);
                    for &(literal, slot) in &parts {
                        rendered.push_str(literal);
                        rendered.push_str(value(slot));
                    }
                    rendered.push_str(&template[cursor..]);
                    out.push(Value::String(rendered));
                }
            }
            Ok(Value::Array(out))
        }
        "majorMinor" => {
            arity(1, Some(1))?;
            let raw = arg(0)?
                .as_str()
                .ok_or_else(|| error("majorMinor() expects a version string."))?;
            let trimmed = raw.trim();
            let stripped = trimmed.strip_prefix(['v', 'V']).unwrap_or(trimmed);
            let core = match stripped.find(['-', '+']) {
                Some(idx) if idx + 1 < stripped.len() => &stripped[..idx],
                Some(_) => {
                    return Err(error(format!(
                        "majorMinor() received invalid version '{raw}'."
                    )));
                }
                None => stripped,
            };
            let mut parts = core.split('.');
            let major = parts.next().unwrap_or("");
            let minor = parts.next().unwrap_or("");
            let is_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
            if !is_digits(major) || !is_digits(minor) || !parts.all(is_digits) {
                return Err(error(format!(
                    "majorMinor() received invalid version '{raw}'."
                )));
            }
            let out = format!("{major}.{minor}");
            budget.reserve(out.len())?;
            Ok(Value::String(out))
        }
        "split" => {
            arity(2, Some(2))?;
            let text = budget.stringify(arg(0)?)?;
            let sep = budget.stringify(arg(1)?)?;
            if sep.is_empty() {
                let count = text.chars().count();
                budget.reserve(array_bytes(count).saturating_add(text.len()))?;
                Ok(Value::Array(
                    text.chars()
                        .map(|ch| Value::String(ch.to_string()))
                        .collect(),
                ))
            } else {
                let mut out = Vec::new();
                for part in text.split(&sep) {
                    budget.reserve(size_of::<Value>().saturating_add(part.len()))?;
                    out.push(Value::String(part.to_owned()));
                }
                Ok(Value::Array(out))
            }
        }
        "slice" => {
            arity(2, Some(3))?;
            let start = integer(arg(1)?, i64::MIN)?;
            let end = args.get(2).map(|v| integer(v, i64::MIN)).transpose()?;
            match arg(0)? {
                Value::Array(items) => {
                    let len = items.len();
                    let s = slice_bound(start, len);
                    let e = end.map_or(len, |n| slice_bound(n, len));
                    if s >= e {
                        return Ok(Value::Array(Vec::new()));
                    }
                    let sub = &items[s..e];
                    budget.reserve(array_bytes(sub.len()))?;
                    let mut out = Vec::with_capacity(sub.len());
                    for item in sub {
                        out.push(budget.copy(item)?);
                    }
                    Ok(Value::Array(out))
                }
                Value::String(text) => {
                    let len = text.chars().count();
                    let s = slice_bound(start, len);
                    let e = end.map_or(len, |n| slice_bound(n, len));
                    if s >= e {
                        return Ok(Value::String(String::new()));
                    }
                    let start_byte = text.char_indices().nth(s).map_or(text.len(), |(i, _)| i);
                    let end_byte = text[start_byte..]
                        .char_indices()
                        .nth(e - s)
                        .map_or(text.len(), |(i, _)| start_byte + i);
                    let piece = &text[start_byte..end_byte];
                    budget.reserve(piece.len())?;
                    Ok(Value::String(piece.to_owned()))
                }
                _ => Err(error("slice() expects a string or array.")),
            }
        }
        "replace" => {
            arity(3, Some(3))?;
            let text = budget.stringify(arg(0)?)?;
            let from = budget.stringify(arg(1)?)?;
            let to = budget.stringify(arg(2)?)?;
            let out_len = if from.is_empty() {
                let inserts = text
                    .chars()
                    .count()
                    .checked_add(1)
                    .ok_or_else(budget_error)?;
                let added = inserts.checked_mul(to.len()).ok_or_else(budget_error)?;
                text.len().checked_add(added).ok_or_else(budget_error)?
            } else {
                let count = text.matches(&from).count();
                let removed = count.saturating_mul(from.len());
                let added = count.checked_mul(to.len()).ok_or_else(budget_error)?;
                (text.len() - removed)
                    .checked_add(added)
                    .ok_or_else(budget_error)?
            };
            budget.reserve(out_len)?;
            Ok(Value::String(text.replace(&from, &to)))
        }
        "trim" => {
            arity(1, Some(1))?;
            let text = budget.stringify(arg(0)?)?;
            let trimmed = text.trim();
            budget.reserve(trimmed.len())?;
            Ok(Value::String(trimmed.to_owned()))
        }
        "lower" => {
            arity(1, Some(1))?;
            let text = budget.stringify(arg(0)?)?;
            budget.reserve(text.len())?;
            let out = text.to_lowercase();
            if out.len() > text.len() {
                budget.reserve(out.len() - text.len())?;
            }
            Ok(Value::String(out))
        }
        "upper" => {
            arity(1, Some(1))?;
            let text = budget.stringify(arg(0)?)?;
            budget.reserve(text.len())?;
            let out = text.to_uppercase();
            if out.len() > text.len() {
                budget.reserve(out.len() - text.len())?;
            }
            Ok(Value::String(out))
        }
        _ => Err(error(t!(templates_unknown_helper, name = name))),
    }
}
