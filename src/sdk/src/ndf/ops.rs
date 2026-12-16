use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::{
    Diagnostic, Result, t,
    templates::{self, Budget, map_bytes},
};

fn present<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}
fn one() -> usize {
    1
}
fn all_str() -> String {
    "all".into()
}
fn end_str() -> String {
    "end".into()
}
fn notice_code() -> String {
    "W8".into()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selector {
    pub kind: String,
    pub by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#where: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Destination {
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Position {
    pub mode: String,
    #[serde(default)]
    pub anchor: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Comment {
    Text(String),
    Lines(Vec<String>),
}

impl Comment {
    pub fn lines(&self) -> Vec<&str> {
        match self {
            Self::Text(s) => s.lines().collect(),
            Self::Lines(v) => v.iter().flat_map(|l| l.lines()).collect(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub enum Operation {
    Copy {
        selector: Selector,
        destination: Destination,
        #[serde(default)]
        reidentify: bool,
        #[serde(default, rename = "leadingComment")]
        leading_comment: Option<Comment>,
        #[serde(default, rename = "allowNoChange")]
        allow_no_change: Option<String>,
    },
    Modify {
        selector: Selector,
        #[serde(
            default,
            deserialize_with = "present",
            skip_serializing_if = "Option::is_none"
        )]
        value: Option<Value>,
        #[serde(default)]
        changes: Option<Map<String, Value>>,
        #[serde(default, rename = "leadingComment")]
        leading_comment: Option<Comment>,
        #[serde(default, rename = "allowNoChange")]
        allow_no_change: Option<String>,
    },
    Add {
        #[serde(default)]
        selector: Option<Selector>,
        value: Value,
        #[serde(default)]
        position: Option<Position>,
        #[serde(default, rename = "leadingComment")]
        leading_comment: Option<Comment>,
        #[serde(default, rename = "allowNoChange")]
        allow_no_change: Option<String>,
    },
    Remove {
        selector: Selector,
        #[serde(default, rename = "leadingComment")]
        leading_comment: Option<Comment>,
        #[serde(default, rename = "allowNoChange")]
        allow_no_change: Option<String>,
    },
    Bulk {
        r#match: BulkMatch,
        edits: Vec<BulkEdit>,
        #[serde(default)]
        recursive: bool,
        #[serde(default)]
        expect: BulkExpectation,
        #[serde(default, rename = "leadingComment")]
        leading_comment: Option<Comment>,
        #[serde(default, rename = "allowNoChange")]
        allow_no_change: Option<String>,
        #[serde(default, rename = "allowAlreadySatisfied")]
        allow_already_satisfied: bool,
        #[serde(default, rename = "strictNoChange")]
        strict_no_change: bool,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BulkExpectation {
    #[serde(default = "one")]
    pub min_blocks: usize,
}
impl Default for BulkExpectation {
    fn default() -> Self {
        Self { min_blocks: 1 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BulkMatch {
    #[serde(default = "all_str")]
    pub mode: String,
    pub conditions: Vec<Condition>,
    /// A block never matches when any of these conditions holds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<Condition>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    pub on: String,
    #[serde(default)]
    pub field: Option<String>,
    pub is: String,
    pub value: Alternatives,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Alternatives {
    One(String),
    Many(Vec<String>),
}
impl Alternatives {
    pub fn as_slice(&self) -> &[String] {
        match self {
            Self::One(v) => std::slice::from_ref(v),
            Self::Many(v) => v.as_slice(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BulkEdit {
    #[serde(default)]
    pub field: Option<String>,
    #[serde(default)]
    pub map_entry: Option<String>,
    #[serde(default)]
    pub list: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub set: Option<Value>,
    #[serde(default)]
    pub multiply: Option<f64>,
    #[serde(default)]
    pub insert: Option<Insert>,
    #[serde(default)]
    pub remove_entry: Option<String>,
    #[serde(default)]
    pub set_entry: Option<SetEntry>,
    #[serde(default)]
    pub trailing_comment: Option<Comment>,
    #[serde(default)]
    pub min_changes: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Insert {
    pub value: Value,
    #[serde(default = "end_str")]
    pub position: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetEntry {
    pub index: i64,
    pub value: Value,
}

/// Declarative WARNO CSV localisation target supported natively by YMB patches.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LocalisationTarget {
    pub file: String,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub create_if_missing: Option<bool>,
    #[serde(default)]
    pub update_existing_only: bool,
    #[serde(default)]
    pub require_together: Vec<Vec<String>>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub rows: BTreeMap<String, String>,
}

impl Operation {
    pub fn no_change_reason(&self) -> Option<&str> {
        match self {
            Self::Copy {
                allow_no_change, ..
            }
            | Self::Modify {
                allow_no_change, ..
            }
            | Self::Add {
                allow_no_change, ..
            }
            | Self::Remove {
                allow_no_change, ..
            }
            | Self::Bulk {
                allow_no_change, ..
            } => allow_no_change.as_deref(),
        }
    }

    pub fn from_value(value: Value) -> Result<Self> {
        let op: Self = serde_json::from_value(value).map_err(|e| invalid(e.to_string()))?;
        if op
            .no_change_reason()
            .is_some_and(|r| r.trim().is_empty() || r.len() > 1024)
        {
            return Err(invalid(t!(ndf_op_allow_no_change)));
        }
        match &op {
            Self::Copy {
                selector,
                destination,
                ..
            } => {
                check_selector(selector)?;
                if selector.kind != "object" || !super::values::is_identifier(&destination.name) {
                    return Err(invalid(t!(ndf_op_copy_shape)));
                }
            }
            Self::Modify {
                selector,
                value,
                changes,
                leading_comment,
                ..
            } => {
                check_selector(selector)?;
                let ok = match selector.kind.as_str() {
                    "field" => value.is_some() && changes.is_none() && leading_comment.is_none(),
                    "object" => changes.as_ref().is_some_and(|m| !m.is_empty()) && value.is_none(),
                    _ => false,
                };
                if !ok {
                    return Err(invalid(t!(ndf_op_modify_shape)));
                }
            }
            Self::Add {
                selector,
                position,
                leading_comment,
                ..
            } => {
                if let Some(sel) = selector {
                    check_selector(sel)?;
                    if !matches!(sel.kind.as_str(), "field" | "collection") {
                        return Err(invalid(t!(ndf_op_add_top_shape)));
                    }
                    if sel.kind == "field" && (position.is_some() || leading_comment.is_some()) {
                        return Err(invalid(t!(ndf_op_add_field_shape)));
                    }
                }
                if let Some(pos) = position {
                    check_position(pos)?;
                }
            }
            Self::Remove {
                selector,
                leading_comment,
                ..
            } => {
                check_selector(selector)?;
                if !matches!(selector.kind.as_str(), "object" | "field")
                    || (selector.kind == "field" && leading_comment.is_some())
                {
                    return Err(invalid(t!(ndf_op_remove_shape)));
                }
            }
            Self::Bulk { r#match, edits, .. } => {
                if !matches!(r#match.mode.as_str(), "all" | "any")
                    || r#match.conditions.is_empty()
                    || edits.is_empty()
                {
                    return Err(invalid(t!(ndf_op_bulk_shape)));
                }
                for cond in r#match.conditions.iter().chain(&r#match.exclude) {
                    check_condition(cond)?;
                }
                for edit in edits {
                    let targets = usize::from(edit.field.is_some())
                        + usize::from(edit.map_entry.is_some())
                        + usize::from(edit.list.is_some());
                    let actions = usize::from(edit.set.is_some())
                        + usize::from(edit.multiply.is_some())
                        + usize::from(edit.insert.is_some())
                        + usize::from(edit.remove_entry.is_some())
                        + usize::from(edit.set_entry.is_some());
                    let is_list = edit.insert.is_some()
                        || edit.remove_entry.is_some()
                        || edit.set_entry.is_some();
                    if [&edit.field, &edit.map_entry, &edit.list, &edit.remove_entry]
                        .iter()
                        .any(|v| v.as_ref().is_some_and(|s| s.trim().is_empty()))
                    {
                        return Err(invalid(t!(ndf_op_bulk_names)));
                    }
                    if targets != 1
                        || actions != 1
                        || (edit.list.is_some() != is_list)
                        || (edit.list.is_some() && edit.trailing_comment.is_some())
                        || edit.multiply.is_some_and(|n| !n.is_finite())
                    {
                        return Err(invalid(t!(ndf_op_bulk_edit)));
                    }
                    if let Some(ins) = &edit.insert
                        && !matches!(ins.position.as_str(), "start" | "end")
                    {
                        return Err(invalid(t!(ndf_op_bulk_insert_pos)));
                    }
                }
            }
        }
        Ok(op)
    }
}

fn check_selector(sel: &Selector) -> Result<()> {
    let ok = match (sel.kind.as_str(), sel.by.as_str()) {
        ("field" | "collection", "path") | ("object", "name") => {
            sel.value
                .as_ref()
                .is_some_and(|v| v.as_str().is_some_and(|s| !s.trim().is_empty()))
                && sel.r#where.is_none()
        }
        ("object", "index") => {
            sel.value.as_ref().is_some_and(|v| v.as_u64().is_some()) && sel.r#where.is_none()
        }
        ("object", "match") => {
            sel.r#where.as_ref().is_some_and(|m| {
                !m.is_empty()
                    && m.values()
                        .all(|v| v.is_string() || v.is_number() || v.is_boolean())
            }) && sel.value.is_none()
        }
        _ => false,
    };
    if !ok {
        return Err(invalid(t!(ndf_unsupported_selector)));
    }
    Ok(())
}

fn check_condition(cond: &Condition) -> Result<()> {
    if !matches!(cond.on.as_str(), "name" | "type" | "text" | "field")
        || !matches!(
            cond.is.as_str(),
            "startsWith"
                | "endsWith"
                | "contains"
                | "notContains"
                | "equals"
                | "notEquals"
                | "hasEntry"
                | "lacksEntry"
        )
        || ((cond.on == "field") != cond.field.is_some())
        || (matches!(cond.is.as_str(), "hasEntry" | "lacksEntry") && cond.on != "field")
        || cond.field.as_ref().is_some_and(|f| f.trim().is_empty())
        || cond.value.as_slice().is_empty()
        || cond.value.as_slice().iter().any(String::is_empty)
    {
        return Err(invalid(t!(ndf_op_bulk_condition)));
    }
    Ok(())
}

fn check_position(pos: &Position) -> Result<()> {
    let anchored = matches!(pos.mode.as_str(), "before" | "after");
    if !(anchored || matches!(pos.mode.as_str(), "start" | "end"))
        || anchored != pos.anchor.is_some()
        || pos.anchor.as_ref().is_some_and(|s| s.trim().is_empty())
    {
        return Err(invalid(t!(ndf_op_position_anchor)));
    }
    Ok(())
}

fn invalid(reason: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::new("ConfigError", reason, t!(ndf_op_hint))
}

pub fn expand(authored: &[Value], variables: &Value) -> Result<Vec<(Operation, usize)>> {
    expand_mode(authored, variables, false)
}

pub fn expand_resolved(authored: &[Value], variables: &Value) -> Result<Vec<(Operation, usize)>> {
    expand_mode(authored, variables, true)
}

fn expand_mode(
    authored: &[Value],
    variables: &Value,
    resolved_vars: bool,
) -> Result<Vec<(Operation, usize)>> {
    let mut out = Vec::new();
    let mut budget = Budget::default();
    for (idx, val) in authored.iter().enumerate() {
        expand_one(
            val,
            variables,
            &[],
            resolved_vars,
            idx,
            0,
            &mut out,
            &mut budget,
        )?;
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn expand_one(
    value: &Value,
    variables: &Value,
    scope: &[(&str, &Value)],
    resolved_vars: bool,
    origin: usize,
    depth: usize,
    out: &mut Vec<(Operation, usize)>,
    budget: &mut Budget,
) -> Result<()> {
    if depth > 64 {
        return Err(invalid(t!(ndf_foreach_depth)));
    }
    if let Some(items) = value.get("forEach") {
        if !variables.is_object() {
            return Err(invalid(t!(ndf_foreach_vars)));
        }
        let obj = value.as_object().unwrap();
        if obj
            .keys()
            .any(|k| !matches!(k.as_str(), "forEach" | "as" | "do"))
        {
            return Err(invalid(t!(ndf_foreach_unknown)));
        }
        let binding = value
            .get("as")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid(t!(ndf_foreach_as)))?;
        if !binding
            .bytes()
            .enumerate()
            .all(|(i, b)| b.is_ascii_alphabetic() || b == b'_' || (i > 0 && b.is_ascii_digit()))
        {
            return Err(invalid(t!(ndf_foreach_as_ident)));
        }
        let ops = value
            .get("do")
            .and_then(Value::as_array)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| invalid(t!(ndf_foreach_do)))?;
        let items = templates::resolve_in_budget_with_scope(
            items,
            variables,
            scope,
            resolved_vars,
            budget,
        )?;
        let items = items
            .as_array()
            .ok_or_else(|| invalid(t!(ndf_foreach_list)))?;
        let idx_name = format!("{binding}Index");
        for (idx, item) in items.iter().enumerate() {
            budget.reserve(map_bytes(2).saturating_add(binding.len().saturating_mul(2) + 5))?;
            let idx_val = serde_json::json!(idx);
            let mut next_scope = Vec::with_capacity(scope.len() + 2);
            next_scope.extend_from_slice(scope);
            next_scope.push((binding, item));
            next_scope.push((idx_name.as_str(), &idx_val));
            for op in ops {
                expand_one(
                    op,
                    variables,
                    &next_scope,
                    resolved_vars,
                    origin,
                    depth + 1,
                    out,
                    budget,
                )?;
            }
        }
    } else {
        budget.reserve(size_of::<(Operation, usize)>())?;
        let resolved = templates::resolve_in_budget_with_scope(
            value,
            variables,
            scope,
            resolved_vars,
            budget,
        )?;
        out.push((Operation::from_value(resolved)?, origin));
    }
    Ok(())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub mod_id: String,
    pub mod_name: String,
    pub patch_id: String,
    pub path: String,
    #[serde(default)]
    pub patch_config_path: Option<String>,
    #[serde(default)]
    pub operation_lines: Vec<usize>,
}

impl Identity {
    pub fn attach(&self, mut error: Box<Diagnostic>, index: usize) -> Box<Diagnostic> {
        error = error
            .at(&self.path)
            .with("modId", &self.mod_id)
            .with("modName", &self.mod_name)
            .with("patchId", &self.patch_id)
            .with("operationIndex", index);
        if let Some(p) = &self.patch_config_path {
            error = error.with("patchConfigPath", p);
        }
        if let Some(line) = self.operation_lines.get(index) {
            error = error.with("operationLine", line);
        }
        error
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    #[serde(default = "notice_code")]
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<Selector>,
    pub path: String,
    pub mod_id: String,
    pub mod_name: String,
    pub patch_id: String,
    pub operation_index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation_line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub patch_config_path: Option<String>,
    pub reason: String,
    pub suggestion: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub already_satisfied: bool,
}

impl Notice {
    pub fn new(identity: &Identity, index: usize, reason: impl Into<String>) -> Self {
        Self::with_code(identity, index, "W8", reason)
    }
    pub fn absent(identity: &Identity, index: usize, reason: impl Into<String>) -> Self {
        Self::with_code(identity, index, "W9", reason)
    }
    fn with_code(identity: &Identity, index: usize, code: &str, reason: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            selector: None,
            path: identity.path.clone(),
            mod_id: identity.mod_id.clone(),
            mod_name: identity.mod_name.clone(),
            patch_id: identity.patch_id.clone(),
            operation_index: index,
            operation_line: identity.operation_lines.get(index).copied(),
            patch_config_path: identity.patch_config_path.clone(),
            reason: reason.into(),
            expected: None,
            already_satisfied: false,
            suggestion: t!(ndf_notice_hint).into(),
        }
    }
}
