use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ops::Range,
};

use serde_json::{Map, Value, json};

use super::{
    Block, BlockKind, Document, Kind, Lexer,
    ops::*,
    read, scan, token_texts,
    values::{Scalar, format_value, parse_scalar, strip_comments},
};
use crate::{Diagnostic, Result, t, templates};

#[derive(Clone, Debug)]
pub struct Edit {
    pub range: Range<usize>,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct PatchResult {
    pub text: String,
    pub notices: Vec<Notice>,
}

pub fn apply(
    source: &str,
    operations: &[(Operation, usize)],
    identity: &Identity,
) -> Result<PatchResult> {
    let mut doc = Document::new(source).map_err(|e| e.at(&identity.path))?;
    let mut notices = Vec::new();
    for (op, index) in operations {
        apply_operation(&mut doc, op, identity, *index, &mut notices)
            .map_err(|e| identity.attach(e, *index))?;
    }
    // Every inserted or replaced block is parsed by `Document`, and the text
    // between blocks is preserved verbatim, so no full-document re-parse is needed.
    let text = doc.render();
    let expected_noop = operations.iter().all(|(op, _)| {
        matches!(op, Operation::Bulk { expect, .. } if expect.min_blocks == 0)
            || matches!(
                op,
                Operation::Bulk { edits, .. } if edits.iter().all(|e| e.multiply == Some(1.0))
            )
    });
    if text == source && notices.is_empty() && !expected_noop {
        notices.push(Notice::new(identity, 0, t!(ndf_noop_target)));
    }
    Ok(PatchResult { text, notices })
}

pub fn apply_operation(
    doc: &mut Document<'_>,
    op: &Operation,
    identity: &Identity,
    index: usize,
    notices: &mut Vec<Notice>,
) -> Result<()> {
    let first = notices.len();
    match op {
        Operation::Copy {
            selector,
            destination,
            reidentify,
            leading_comment,
            ..
        } => apply_copy(
            doc,
            selector,
            destination,
            *reidentify,
            leading_comment.as_ref(),
            identity,
            index,
            notices,
        )?,
        Operation::Modify {
            selector,
            value,
            changes,
            leading_comment,
            ..
        } => {
            if selector.kind == "field" {
                apply_modify_field(doc, selector, value.as_ref(), identity, index, notices)?;
            } else {
                apply_modify_object(
                    doc,
                    selector,
                    changes.as_ref(),
                    leading_comment.as_ref(),
                    identity,
                    index,
                    notices,
                )?;
            }
        }
        Operation::Add {
            selector,
            value,
            position,
            leading_comment,
            ..
        } => {
            let formatted = format_value(value)?;
            if let Some(sel) = selector {
                if sel.kind == "collection" {
                    apply_add_collection(
                        doc,
                        sel,
                        &formatted,
                        position.as_ref(),
                        leading_comment.as_ref(),
                        identity,
                        index,
                        notices,
                    )?;
                } else {
                    apply_add_field(doc, sel, value, &formatted, identity, index, notices)?;
                }
            } else {
                apply_add_top_level(
                    doc,
                    &formatted,
                    position.as_ref(),
                    leading_comment.as_ref(),
                    identity,
                    index,
                    notices,
                )?;
            }
        }
        Operation::Remove {
            selector,
            leading_comment,
            ..
        } => apply_remove(
            doc,
            selector,
            leading_comment.as_ref(),
            identity,
            index,
            notices,
        )?,
        Operation::Bulk {
            r#match,
            edits,
            recursive,
            expect,
            leading_comment,
            ..
        } => bulk(
            doc,
            r#match,
            edits,
            *recursive,
            expect.min_blocks,
            leading_comment.as_ref(),
            identity,
            index,
            notices,
        )?,
    }
    for notice in &mut notices[first..] {
        notice.selector = match op {
            Operation::Copy { selector, .. }
            | Operation::Modify { selector, .. }
            | Operation::Remove { selector, .. } => Some(selector.clone()),
            Operation::Add { selector, .. } => selector.clone(),
            Operation::Bulk { .. } => None,
        };
        if let Some(reason) = op.no_change_reason() {
            notice.code = "I4".into();
            notice.expected = Some(reason.to_owned());
            notice.suggestion = t!(ndf_compat_hint).into();
        }
    }
    if let Operation::Bulk {
        strict_no_change: true,
        allow_already_satisfied,
        ..
    } = op
    {
        let mut errors = Vec::new();
        for notice in &notices[first..] {
            if notice.expected.is_none() && !(*allow_already_satisfied && notice.already_satisfied)
            {
                let code = match notice.code.as_str() {
                    "W8" => "E18",
                    "W9" => "E19",
                    other => other,
                };
                errors.push(
                    *Diagnostic::new(
                        "SelectorError",
                        &notice.reason,
                        t!(ndf_strict_no_change_hint),
                    )
                    .code(code)
                    .at(&notice.path)
                    .with("operationIndex", notice.operation_index),
                );
            }
        }
        if let Some(err) = Diagnostic::group(errors) {
            return Err(err);
        }
    }
    Ok(())
}

/// Apply `BulkEdit`s directly to a single NDF object block string (used by generators such as WTO).
pub fn apply_bulk_edits(source: &str, edits: &[BulkEdit]) -> Result<(String, usize, usize)> {
    let (splices, per_edit) = BulkPlan::new(edits).collect(source)?;
    let changed = per_edit.iter().map(|(c, _)| *c).sum();
    let already = per_edit.iter().map(|(_, a)| *a).sum();
    let out = if splices.is_empty() {
        source.to_owned()
    } else {
        splice(source, splices)?
    };
    Ok((out, changed, already))
}

/// Clone an NDF block under `new_name`, renaming any nested named declarations and deterministically
/// re-identifying all `DescriptorId` GUIDs under `namespace`.
pub fn clone_block(source: &str, new_name: &str, namespace: &str) -> Result<String> {
    let block = scan(source)?
        .into_iter()
        .next()
        .ok_or_else(|| read::selector(t!(ndf_no_object_body)))?;
    let body = block
        .body
        .ok_or_else(|| read::selector(t!(ndf_no_object_body)))?;
    let mut rendered = format!(
        "export {new_name} is {}{}\n",
        block.type_name, &source[body]
    );
    let mut edits = Vec::new();
    let mut used: HashMap<String, usize> = HashMap::new();
    for nested in read::objects(&rendered)? {
        if nested.span.start == 0 {
            continue;
        }
        let Some(inner_name) = nested.name else {
            continue;
        };
        let mut lexer = Lexer::new(&rendered, nested.span.start);
        let mut name = lexer.next_token()?;
        while super::modifier(name.text) {
            name = lexer.next_token()?;
        }
        if name.text != inner_name {
            return Err(read::selector(t!(ndf_expected_name)));
        }
        let count = used.entry(inner_name.to_owned()).or_insert(0);
        *count += 1;
        let replacement = if *count == 1 {
            format!("{new_name}_{inner_name}")
        } else {
            format!("{new_name}_{inner_name}_{count}")
        };
        edits.push(Edit {
            range: name.start..name.end,
            text: replacement,
        });
    }
    if !edits.is_empty() {
        rendered = splice(&rendered, edits)?;
    }
    reidentify_ids(&rendered, namespace)
}

fn selector_path(sel: &Selector) -> Result<&str> {
    sel.value
        .as_ref()
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| read::selector(t!(ndf_unsupported_selector)))
}

fn rename_identifier(source: &str, old_name: &str, new_name: &str) -> Result<String> {
    let mut lexer = Lexer::new(source, 0);
    let mut edits = Vec::new();
    let suffix = format!("/{old_name}");
    loop {
        let tok = lexer.next_token()?;
        if tok.kind == Kind::Eof {
            break;
        }
        if tok.kind == Kind::Word {
            if tok.text == old_name {
                edits.push(Edit {
                    range: tok.start..tok.end,
                    text: new_name.to_owned(),
                });
            } else if let Some(prefix) = tok.text.strip_suffix(&suffix) {
                edits.push(Edit {
                    range: tok.start..tok.end,
                    text: format!("{prefix}/{new_name}"),
                });
            }
        }
    }
    if edits.is_empty() {
        Ok(source.to_owned())
    } else {
        splice(source, edits)
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_copy(
    doc: &mut Document<'_>,
    sel: &Selector,
    dest: &Destination,
    reidentify: bool,
    leading: Option<&Comment>,
    identity: &Identity,
    index: usize,
    notices: &mut Vec<Notice>,
) -> Result<()> {
    let id = doc.select(sel)?;
    let node = doc.node(id);
    let name = node
        .name
        .as_ref()
        .ok_or_else(|| read::selector(t!(ndf_copy_named)))?;
    let mut text = rename_identifier(&node.text, name, &dest.name)?;
    if reidentify {
        let ns = json!([
            identity.mod_id,
            identity.patch_id,
            identity.path.replace('\\', "/"),
            dest.name
        ])
        .to_string();
        text = reidentify_ids(&text, &ns)?;
    }
    match doc.named(&dest.name) {
        Ok(existing) => {
            if equivalent(&doc.node(existing).text, &text) {
                notices.push(Notice::new(
                    identity,
                    index,
                    t!(ndf_copy_unchanged, name = dest.name),
                ));
                return Ok(());
            }
            return Err(conflict(t!(ndf_copy_conflict, name = dest.name)));
        }
        Err(e) if e.code.as_deref() == Some("E16") => (),
        Err(e) => return Err(e),
    }
    doc.insert(
        mark("copy", &text, None, "", identity, index, leading),
        doc.order_len(),
    )?;
    Ok(())
}

fn apply_modify_field(
    doc: &mut Document<'_>,
    sel: &Selector,
    value: Option<&Value>,
    identity: &Identity,
    index: usize,
    notices: &mut Vec<Notice>,
) -> Result<()> {
    let path = selector_path(sel)?;
    let value = value.ok_or_else(|| read::selector(t!(ndf_op_modify_shape)))?;
    let parts = read::split_path(path)?;
    let id = doc.reference(&parts[0])?;
    let source = &doc.node(id).text;
    let formatted = format_value(value)?;
    let selected = match selection(source, &parts[1..]) {
        Ok(s) => s,
        Err(err) if err.code.as_deref() == Some("E16") => {
            let parents = &parts[1..parts.len() - 1];
            let range = if parents.is_empty() {
                0..source.len()
            } else {
                read::path_segments(source, parents)?
            };
            let parent = &source[range.clone()];
            let name = parts
                .last()
                .ok_or_else(|| read::selector(t!(ndf_field_needs_name)))?;
            if name.starts_with('[') {
                return Err(err);
            }
            if read::first_body(parent)?.is_none() {
                return Err(read::selector(t!(ndf_missing_field_parent)));
            }
            let line = format!("{name} = {formatted}");
            let replacement = insert_member(parent, |indent| {
                mark("modify", &line, None, indent, identity, index, None)
            })?;
            doc.replace(
                id,
                splice(
                    source,
                    vec![Edit {
                        range,
                        text: replacement,
                    }],
                )?,
            )?;
            return Ok(());
        }
        Err(err) => return Err(err),
    };
    if selected.entry {
        return Err(read::selector(t!(ndf_modify_entry_field)));
    }
    if same_assigned_value(&source[selected.value.clone()], &formatted, Some(value)) {
        notices.push(Notice::new(
            identity,
            index,
            t!(ndf_value_unchanged, target = path),
        ));
        return Ok(());
    }
    let text = replace_field_with_marker(source, &selected, &formatted, identity, index, "modify")?;
    doc.replace(id, text)
}

fn apply_modify_object(
    doc: &mut Document<'_>,
    sel: &Selector,
    changes: Option<&Map<String, Value>>,
    leading: Option<&Comment>,
    identity: &Identity,
    index: usize,
    notices: &mut Vec<Notice>,
) -> Result<()> {
    let changes = changes.ok_or_else(|| read::selector(t!(ndf_op_modify_shape)))?;
    let id = doc.select(sel)?;
    let original = doc.node(id).text.to_string();
    let fields = read::direct_fields(&original)?;
    let (mut edits, mut additions) = (Vec::new(), Vec::new());
    for (name, value) in changes {
        let formatted = format_value(value)?;
        let found: Vec<_> = fields.iter().filter(|f| f.name == name).collect();
        match found.as_slice() {
            [f] => {
                if same_assigned_value(&original[f.value.clone()], &formatted, Some(value)) {
                    notices.push(Notice::new(
                        identity,
                        index,
                        t!(ndf_value_unchanged, target = name),
                    ));
                } else {
                    edits.push(Edit {
                        range: f.value.clone(),
                        text: formatted,
                    });
                }
            }
            [] => additions.push((name.as_str(), formatted)),
            _ => return Err(read::ambiguous(t!(ndf_field_ambiguous, name = name))),
        }
    }
    let mut text = if edits.is_empty() {
        original.clone()
    } else {
        splice(&original, edits)?
    };
    for (name, formatted) in additions {
        text = insert_field(&text, name, &formatted)?;
    }
    if text != original {
        doc.replace(
            id,
            mark(
                "modify",
                &text,
                Some(&original),
                "",
                identity,
                index,
                leading,
            ),
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn apply_add_collection(
    doc: &mut Document<'_>,
    sel: &Selector,
    formatted: &str,
    pos: Option<&Position>,
    leading: Option<&Comment>,
    identity: &Identity,
    index: usize,
    notices: &mut Vec<Notice>,
) -> Result<()> {
    let path = selector_path(sel)?;
    let parts = read::split_path(path)?;
    let id = doc.reference(&parts[0])?;
    let source = &doc.node(id).text;
    let range = if parts.len() == 1 {
        0..source.len()
    } else {
        read::path_segments(source, &parts[1..])?
    };
    let collection = &source[range.clone()];
    let added = mark("add", formatted, None, "", identity, index, leading);
    let replacement = insert_collection(collection, &added, pos)?;
    if replacement == collection {
        notices.push(Notice::new(
            identity,
            index,
            t!(ndf_collection_unchanged, path = path),
        ));
        return Ok(());
    }
    doc.replace(
        id,
        splice(
            source,
            vec![Edit {
                range,
                text: replacement,
            }],
        )?,
    )
}

fn apply_add_field(
    doc: &mut Document<'_>,
    sel: &Selector,
    value: &Value,
    formatted: &str,
    identity: &Identity,
    index: usize,
    notices: &mut Vec<Notice>,
) -> Result<()> {
    let path = selector_path(sel)?;
    let parts = read::split_path(path)?;
    if parts.len() < 2 {
        return Err(read::selector(t!(ndf_field_add_path)));
    }
    let id = doc.reference(&parts[0])?;
    let source = &doc.node(id).text;
    let parent_parts = &parts[1..parts.len() - 1];
    let parent_range = if parent_parts.is_empty() {
        0..source.len()
    } else {
        read::path_segments(source, parent_parts)?
    };
    let parent = &source[parent_range.clone()];
    let name = parts.last().unwrap();
    let fields = read::direct_fields(parent)?;
    let found: Vec<_> = fields.iter().filter(|f| f.name == name).collect();
    match found.as_slice() {
        [f] => {
            if same_assigned_value(&parent[f.value.clone()], formatted, Some(value)) {
                notices.push(Notice::new(
                    identity,
                    index,
                    t!(ndf_field_exists_same, path = path),
                ));
                return Ok(());
            }
            return Err(conflict(t!(ndf_field_exists_diff, path = path)));
        }
        [] => (),
        _ => return Err(read::ambiguous(t!(ndf_field_ambiguous, name = name))),
    }
    let replacement = insert_field(parent, name, formatted)?;
    doc.replace(
        id,
        splice(
            source,
            vec![Edit {
                range: parent_range,
                text: replacement,
            }],
        )?,
    )
}

fn apply_add_top_level(
    doc: &mut Document<'_>,
    formatted: &str,
    pos: Option<&Position>,
    leading: Option<&Comment>,
    identity: &Identity,
    index: usize,
    notices: &mut Vec<Notice>,
) -> Result<()> {
    let blocks = scan(formatted)?;
    if blocks.is_empty() {
        return Err(read::selector(t!(ndf_add_needs_block)));
    }
    let (mut names, mut existing) = (HashSet::new(), 0usize);
    for block in &blocks {
        if let Some(name) = block.name {
            if !names.insert(name) {
                return Err(conflict(t!(ndf_add_repeat_name, name = name)));
            }
            match doc.named(name) {
                Ok(ex) => {
                    if equivalent(&doc.node(ex).text, &formatted[block.span.clone()]) {
                        existing += 1;
                    } else {
                        return Err(conflict(t!(ndf_block_exists_diff, name = name)));
                    }
                }
                Err(e) if e.code.as_deref() == Some("E16") => (),
                Err(e) => return Err(e),
            }
        }
    }
    if existing == blocks.len() {
        notices.push(Notice::new(identity, index, t!(ndf_add_all_exist)));
        return Ok(());
    }
    if existing > 0 {
        return Err(conflict(t!(ndf_add_some_exist)));
    }
    let loc = match pos.map(|p| p.mode.as_str()).unwrap_or("end") {
        "start" => 0,
        "end" => doc.order_len(),
        mode => {
            let anchor = pos
                .and_then(|p| p.anchor.as_deref())
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| read::selector(t!(ndf_op_position_anchor)))?;
            if blocks.iter().any(|b| b.name == Some(anchor)) {
                return Err(read::selector(t!(ndf_self_anchor)));
            }
            let id = doc.named(anchor)?;
            let at = doc
                .position(id)
                .ok_or_else(|| read::missing(t!(ndf_block_not_found, name = anchor)))?;
            at + usize::from(mode == "after")
        }
    };
    doc.insert(
        mark("add", formatted, None, "", identity, index, leading),
        loc,
    )?;
    Ok(())
}

fn apply_remove(
    doc: &mut Document<'_>,
    sel: &Selector,
    leading: Option<&Comment>,
    identity: &Identity,
    index: usize,
    notices: &mut Vec<Notice>,
) -> Result<()> {
    let res = (|| -> Result<()> {
        if sel.kind == "object" {
            let id = doc.select(sel)?;
            let old = &doc.node(id).text;
            let text = mark("remove", "", Some(old), "", identity, index, leading);
            doc.replace(id, text)?;
        } else {
            let path = selector_path(sel)?;
            let parts = read::split_path(path)?;
            let id = doc.reference(&parts[0])?;
            let source = &doc.node(id).text;
            let sel_span = selection(source, &parts[1..])?;
            let text = if sel_span.entry {
                splice(
                    source,
                    vec![Edit {
                        range: sel_span.whole,
                        text: String::new(),
                    }],
                )?
            } else {
                replace_field_with_marker(source, &sel_span, "", identity, index, "remove")?
            };
            doc.replace(id, text)?;
        }
        Ok(())
    })();
    if let Err(err) = res {
        if err.code.as_deref() == Some("E16") {
            notices.push(Notice::absent(identity, index, t!(common_already_absent)));
        } else {
            return Err(err);
        }
    }
    Ok(())
}

// --- Bulk Matching & Edits ---

pub fn matches(
    text: &str,
    name: Option<&str>,
    type_name: &str,
    matcher: &BulkMatch,
) -> Result<bool> {
    matches_tracked(text, name, type_name, matcher, None)
}

struct Subjects<'a, 'm> {
    text: &'a str,
    name: Option<&'a str>,
    type_name: &'a str,
    matcher: &'m BulkMatch,
    fields: Option<HashMap<&'a str, &'a str>>,
}

impl<'a> Subjects<'a, '_> {
    fn get(&mut self, cond: &Condition) -> Result<Option<&'a str>> {
        Ok(match cond.on.as_str() {
            "name" => Some(self.name.unwrap_or("")),
            "type" => Some(self.type_name),
            "text" => Some(self.text),
            _ => {
                let fname = cond
                    .field
                    .as_deref()
                    .ok_or_else(|| read::selector(t!(ndf_op_bulk_condition)))?;
                if self.fields.is_none() {
                    // One lexing pass serves every field condition, including exclusions.
                    let wanted: HashSet<&str> = self
                        .matcher
                        .conditions
                        .iter()
                        .chain(&self.matcher.exclude)
                        .filter_map(|c| c.field.as_deref())
                        .collect();
                    let text = self.text;
                    let mut found = HashMap::new();
                    for f in read::edit_targets(text, |n| wanted.contains(n), false)?.fields {
                        found.entry(f.name).or_insert(&text[f.value]);
                    }
                    self.fields = Some(found);
                }
                self.fields.as_ref().and_then(|m| m.get(fname).copied())
            }
        })
    }
}

/// Evaluate one condition, reporting which alternatives matched via `hit`.
fn condition_holds<'c>(
    cond: &'c Condition,
    subject: Option<&str>,
    mut hit: impl FnMut(&'c str),
) -> Result<bool> {
    let entries = if matches!(cond.is.as_str(), "hasEntry" | "lacksEntry") {
        subject.map(read::entries).transpose()?
    } else {
        None
    };
    let mut any = false;
    for expected in cond.value.as_slice() {
        let pos = subject.is_some_and(|subj| match cond.is.as_str() {
            "equals" | "notEquals" => {
                if cond.on == "field" {
                    matches_condition_value(subj, expected)
                } else {
                    subj == expected
                }
            }
            "startsWith" => subj.starts_with(expected.as_str()),
            "endsWith" => subj.ends_with(expected.as_str()),
            "hasEntry" | "lacksEntry" => entries.as_ref().is_some_and(|list| {
                list.iter()
                    .any(|e| matches_condition_value(e.text, expected))
            }),
            _ => subj.contains(expected.as_str()),
        });
        if pos {
            any = true;
            hit(expected.as_str());
        }
    }
    Ok(
        (subject.is_some() || matches!(cond.is.as_str(), "notContains" | "lacksEntry"))
            && if matches!(cond.is.as_str(), "notEquals" | "notContains" | "lacksEntry") {
                !any
            } else {
                any
            },
    )
}

fn matches_tracked(
    text: &str,
    name: Option<&str>,
    type_name: &str,
    matcher: &BulkMatch,
    unreached: Option<&mut Vec<BTreeSet<String>>>,
) -> Result<bool> {
    let all = matcher.mode == "all";
    let mut result = all;
    let mut reached: Vec<(usize, &str)> = Vec::new();
    let mut subjects = Subjects {
        text,
        name,
        type_name,
        matcher,
        fields: None,
    };
    let conds = &matcher.conditions;
    // Cheap name/type/text subjects run first so `all` can short-circuit field scans.
    let order = (0..conds.len())
        .filter(|&i| conds[i].on != "field")
        .chain((0..conds.len()).filter(|&i| conds[i].on == "field"));
    for idx in order {
        let cond = &conds[idx];
        let subject = subjects.get(cond)?;
        let matched = condition_holds(cond, subject, |exp| {
            if unreached.is_some() {
                reached.push((idx, exp));
            }
        })?;
        if all {
            result &= matched;
            if !result {
                break;
            }
        } else {
            result |= matched;
        }
    }
    if !result {
        return Ok(false);
    }
    for cond in &matcher.exclude {
        let subject = subjects.get(cond)?;
        if condition_holds(cond, subject, |_| ())? {
            return Ok(false);
        }
    }
    if let Some(unreached) = unreached {
        for (idx, exp) in reached {
            unreached[idx].remove(exp);
        }
    }
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
fn bulk(
    doc: &mut Document<'_>,
    matcher: &BulkMatch,
    edits: &[BulkEdit],
    recursive: bool,
    min_blocks: usize,
    leading: Option<&Comment>,
    identity: &Identity,
    index: usize,
    notices: &mut Vec<Notice>,
) -> Result<()> {
    let mut unreached: Vec<BTreeSet<String>> = matcher
        .conditions
        .iter()
        .map(|c| {
            if min_blocks > 0
                && !matches!(c.is.as_str(), "notContains" | "notEquals" | "lacksEntry")
            {
                c.value.as_slice().iter().cloned().collect()
            } else {
                BTreeSet::new()
            }
        })
        .collect();
    let mut changes = vec![0usize; edits.len()];
    let mut already = vec![0usize; edits.len()];
    let mut satisfied_blocks = vec![0usize; edits.len()];
    let mut matched_blocks = 0usize;
    let mut rewrites = Vec::new();
    let plan = BulkPlan::new(edits);
    for id in doc.object_ids() {
        let node = doc.node(id);
        let candidates = if recursive {
            read::objects(&node.text)?
        } else {
            vec![Block {
                name: node.name.as_deref(),
                type_name: &node.type_name,
                span: 0..node.text.len(),
                body: None,
                kind: BlockKind::Object,
            }]
        };
        let mut local = Vec::new();
        let mut prev_end = 0;
        for cand in candidates {
            let text = &node.text[cand.span.clone()];
            if !matches_tracked(
                text,
                cand.name,
                cand.type_name,
                matcher,
                Some(&mut unreached),
            )? {
                continue;
            }
            if cand.span.start < prev_end {
                return Err(read::selector(t!(ndf_bulk_overlap)));
            }
            prev_end = cand.span.end;
            matched_blocks += 1;
            let (splices, per_edit) = plan.collect(text)?;
            for (ei, (c, a)) in per_edit.into_iter().enumerate() {
                changes[ei] += c;
                already[ei] += a;
                satisfied_blocks[ei] += usize::from(a > 0);
            }
            if !splices.is_empty() {
                let mut changed = splice(text, splices)?;
                if let Some(comment) = leading {
                    let lines: String = comment
                        .lines()
                        .into_iter()
                        .map(|l| format!("// {l}\n"))
                        .collect();
                    if let Some(body) = read::first_body(&changed)? {
                        changed.insert_str(body.start, &format!("\n{lines}"));
                    }
                }
                local.push(Edit {
                    range: cand.span,
                    text: changed,
                });
            }
        }
        if !local.is_empty() {
            rewrites.push((id, splice(&node.text, local)?));
        }
    }
    if matched_blocks < min_blocks {
        return Err(read::missing(t!(
            ndf_bulk_min_blocks,
            matched = matched_blocks,
            min = min_blocks
        )));
    }
    if matched_blocks == 0 {
        return Ok(());
    }
    for set in unreached {
        for val in set {
            notices.push(Notice::new(
                identity,
                index,
                t!(ndf_bulk_unreached, value = val),
            ));
        }
    }
    for (ei, edit) in edits.iter().enumerate() {
        let count = changes[ei] + already[ei];
        if count < edit.min_changes {
            return Err(read::missing(t!(
                ndf_bulk_min_changes,
                index = ei + 1,
                count = count,
                min = edit.min_changes
            )));
        }
        if changes[ei] == 0 && edit.multiply != Some(1.0) {
            let mut notice = Notice::new(
                identity,
                index,
                if count == 0 {
                    t!(ndf_bulk_no_values, index = ei + 1)
                } else {
                    t!(ndf_bulk_already, index = ei + 1)
                },
            );
            notice.already_satisfied = satisfied_blocks[ei] == matched_blocks;
            notices.push(notice);
        }
    }
    for (id, text) in rewrites {
        doc.replace(id, text)?;
    }
    Ok(())
}

type BulkStats = Vec<(usize, usize)>;

struct BulkPlan<'a> {
    edits: &'a [BulkEdit],
    fields: HashSet<&'a str>,
    include_pairs: bool,
}

impl<'a> BulkPlan<'a> {
    fn new(edits: &'a [BulkEdit]) -> Self {
        Self {
            edits,
            fields: edits
                .iter()
                .filter_map(|e| e.field.as_deref().or(e.list.as_deref()))
                .collect(),
            include_pairs: edits.iter().any(|e| e.map_entry.is_some()),
        }
    }

    fn collect(&self, source: &str) -> Result<(Vec<Edit>, BulkStats)> {
        let targets = read::edit_targets(
            source,
            |name| self.fields.contains(name),
            self.include_pairs,
        )?;
        let mut splices = Vec::new();
        let mut lists: HashMap<&str, Vec<(Range<usize>, String)>> = HashMap::new();
        let mut stats = Vec::with_capacity(self.edits.len());
        for edit in self.edits {
            let (res, c, a) = if let Some(list) = edit.list.as_deref() {
                let entries = lists.entry(list).or_insert_with(|| {
                    targets
                        .fields
                        .iter()
                        .filter(|f| f.name == list)
                        .map(|f| (f.value.clone(), source[f.value.clone()].to_owned()))
                        .collect()
                });
                let (mut tc, mut ta) = (0, 0);
                for (_, cur) in entries.iter_mut() {
                    let (r, c, a) = bulk_list_edits(cur, edit)?;
                    if !r.is_empty() {
                        *cur = splice(cur, r)?;
                    }
                    tc += c;
                    ta += a;
                }
                (Vec::new(), tc, ta)
            } else {
                bulk_edits(source, edit, &targets)?
            };
            stats.push((c, a));
            splices.extend(res);
        }
        for items in lists.into_values() {
            for (range, val) in items {
                if source[range.clone()] != val {
                    splices.push(Edit { range, text: val });
                }
            }
        }
        Ok((splices, stats))
    }
}

fn bulk_list_edits(collection: &str, edit: &BulkEdit) -> Result<(Vec<Edit>, usize, usize)> {
    if let Some(ins) = &edit.insert {
        let val = format_value(&ins.value)?;
        let pos = Position {
            mode: ins.position.clone(),
            anchor: None,
        };
        let next = insert_collection(collection, &val, Some(&pos))?;
        return Ok(if next == collection {
            (Vec::new(), 0, 1)
        } else {
            (
                vec![Edit {
                    range: 0..collection.len(),
                    text: next,
                }],
                1,
                0,
            )
        });
    }
    let entries = read::entries(collection)?;
    if let Some(remove) = &edit.remove_entry {
        let changes: Vec<_> = entries
            .iter()
            .filter(|e| matches_condition_value(e.text, remove))
            .map(|e| Edit {
                range: e.span.start..e.separator_end,
                text: String::new(),
            })
            .collect();
        let count = changes.len();
        // An existing list without the entry already satisfies the removal.
        return Ok((changes, count, usize::from(count == 0)));
    }
    if let Some(set) = &edit.set_entry {
        let idx = if set.index < 0 {
            entries.len() as i64 + set.index
        } else {
            set.index
        };
        if idx < 0 || idx as usize >= entries.len() {
            return Ok((Vec::new(), 0, 0));
        }
        let entry = &entries[idx as usize];
        let val = format_value(&set.value)?;
        return Ok(if same_assigned_value(entry.text, &val, Some(&set.value)) {
            (Vec::new(), 0, 1)
        } else {
            (
                vec![Edit {
                    range: entry.span.clone(),
                    text: val,
                }],
                1,
                0,
            )
        });
    }
    Ok((Vec::new(), 0, 0))
}

fn bulk_edits(
    source: &str,
    edit: &BulkEdit,
    targets: &read::EditTargets<'_>,
) -> Result<(Vec<Edit>, usize, usize)> {
    let ranges: Vec<_> = if let Some(field) = &edit.field {
        targets
            .fields
            .iter()
            .filter(|f| f.name == field)
            .map(|f| f.value.clone())
            .collect()
    } else if let Some(key) = edit.map_entry.as_deref() {
        targets
            .pairs
            .iter()
            .filter(|(name, _)| matches_condition_value(name, key))
            .map(|(_, range)| range.clone())
            .collect()
    } else {
        return Err(read::selector(t!(ndf_op_bulk_edit)));
    };
    let (mut result, mut changed, mut already) = (Vec::new(), 0, 0);
    for range in ranges {
        let old = &source[range.clone()];
        let next = if let Some(mult) = edit.multiply {
            let scalar = parse_scalar(old);
            if !matches!(scalar.kind.as_str(), "int" | "float") {
                continue;
            }
            if mult == 1.0 {
                already += 1;
                continue;
            }
            let raw_val = templates::numeric(&scalar.value)? * mult;
            let val = if scalar.kind == "int" {
                templates::round(raw_val)
            } else {
                raw_val
            };
            let number = templates::number(val)?;
            let stripped = strip_comments(old);
            let stripped = stripped.trim();
            if scalar.kind == "float" && !stripped.contains(['e', 'E']) && val.abs() < 1e21 {
                let decimals = stripped
                    .split_once('.')
                    .map_or(1, |(_, f)| f.len())
                    .clamp(1, 6);
                // `{:.N}` rounds ties to even on the exact binary value. A decimal
                // tie `x.5 * 10^-N` is exact in binary only when it is a multiple of
                // 2^-(N+1); in that case nudge one ULP away from zero so ties round
                // half away from zero, matching the integer `round` helper.
                let half = val.abs() * (1u32 << (decimals + 1)) as f64;
                let rounded = if half.fract() == 0.0 && half % 2.0 == 1.0 {
                    val.abs().next_up().copysign(val)
                } else if val == 0.0 {
                    0.0
                } else {
                    val
                };
                format!("{rounded:.decimals$}")
            } else {
                let mut txt = number.to_string();
                if scalar.kind == "float" && !txt.contains(['.', 'e', 'E']) {
                    txt.push_str(".0");
                }
                txt
            }
        } else {
            let set = edit
                .set
                .as_ref()
                .ok_or_else(|| read::selector(t!(ndf_op_bulk_edit)))?;
            format_value(set)?
        };
        if same_assigned_value(old, &next, edit.set.as_ref()) {
            already += 1;
            continue;
        }
        changed += 1;
        let mut text = next;
        if let Some(comment) = &edit.trailing_comment {
            let comment = comment.lines().join(" | ");
            let summary = old
                .trim()
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            text.push_str(&format!(" // {comment} (was {summary})"));
            let tail = &source[range.end..];
            let to_nl = tail.find('\n').map_or(tail, |n| &tail[..n]);
            if !to_nl.trim().is_empty() {
                text.push('\n');
                text.push_str(line_indent(source, range.start));
            }
        }
        result.push(Edit { range, text });
    }
    Ok((result, changed, already))
}

// --- Low-Level Editing, Markers, Collections & GUID Reidentification ---

struct Selection {
    value: Range<usize>,
    whole: Range<usize>,
    entry: bool,
}

fn selection(source: &str, parts: &[String]) -> Result<Selection> {
    let Some(last) = parts.last() else {
        return Err(read::selector(t!(ndf_field_needs_name)));
    };
    let parent = if parts.len() == 1 {
        0..source.len()
    } else {
        read::path_segments(source, &parts[..parts.len() - 1])?
    };
    let text = &source[parent.clone()];
    if last.starts_with('[') {
        let entry = read::select_entry(text, last)?;
        Ok(Selection {
            value: (parent.start + entry.span.start)..(parent.start + entry.span.end),
            whole: (parent.start + entry.span.start)..(parent.start + entry.separator_end),
            entry: true,
        })
    } else {
        let fields = read::direct_fields(text)?;
        let matches: Vec<_> = fields.into_iter().filter(|f| f.name == last).collect();
        match matches.as_slice() {
            [f] => Ok(Selection {
                value: (parent.start + f.value.start)..(parent.start + f.value.end),
                whole: (parent.start + f.span.start)..(parent.start + f.span.end),
                entry: false,
            }),
            [] => Err(read::missing(t!(ndf_field_not_found, name = last))),
            _ => Err(read::ambiguous(t!(ndf_field_ambiguous, name = last))),
        }
    }
}

fn insert_field(source: &str, name: &str, value: &str) -> Result<String> {
    insert_member(source, |indent| format!("{indent}{name} = {value}\n"))
}

/// Insert a rendered member line before the closing parenthesis of the first object body.
fn insert_member(source: &str, render: impl FnOnce(&str) -> String) -> Result<String> {
    let body = read::first_body(source)?.ok_or_else(|| read::selector(t!(ndf_no_object_body)))?;
    let close = body.end - 1;
    let line_start = source[..close].rfind('\n').map_or(close, |n| n + 1);
    let insertion = if source[line_start..close].trim().is_empty() {
        line_start
    } else {
        close
    };
    let indent = format!("{}    ", line_indent(source, body.start));
    let prefix = if insertion > 0 && !source[..insertion].ends_with('\n') {
        "\n"
    } else {
        ""
    };
    splice(
        source,
        vec![Edit {
            range: insertion..insertion,
            text: format!("{prefix}{}", render(&indent)),
        }],
    )
}

fn replace_field_with_marker(
    source: &str,
    sel: &Selection,
    replacement: &str,
    identity: &Identity,
    index: usize,
    op: &str,
) -> Result<String> {
    if sel.entry {
        return splice(
            source,
            vec![Edit {
                range: sel.value.clone(),
                text: replacement.into(),
            }],
        );
    }
    let start = source[..sel.whole.start].rfind('\n').map_or(0, |n| n + 1);
    let indent = &source[start..sel.whole.start];
    if !indent.trim().is_empty() {
        return Err(read::selector(t!(ndf_marker_own_line)));
    }
    let mut end = sel.whole.end;
    let line_end = source[end..].find('\n').map_or(source.len(), |n| end + n);
    if source[end..line_end].trim_start().starts_with("//") {
        end = line_end;
    }
    let original = &source[sel.whole.start..end];
    let content = if op == "remove" {
        String::new()
    } else {
        format!(
            "{}{}{}",
            &source[sel.whole.start..sel.value.start],
            replacement,
            &source[sel.value.end..end]
        )
    };
    let mut marked = mark(op, &content, Some(original), indent, identity, index, None);
    // The marker block ends with its own newline; consume the original line
    // terminator so no blank line is left behind.
    let rest = &source[end..];
    if rest.starts_with("\r\n") {
        end += 2;
        marked.insert(marked.len() - 1, '\r');
    } else if rest.starts_with('\n') {
        end += 1;
    }
    splice(
        source,
        vec![Edit {
            range: start..end,
            text: marked,
        }],
    )
}

fn mark(
    op: &str,
    text: &str,
    original: Option<&str>,
    indent: &str,
    identity: &Identity,
    index: usize,
    comment: Option<&Comment>,
) -> String {
    let seed = format!(
        "{op}|{}|{}|{}|{index}",
        identity.mod_id, identity.patch_id, identity.path
    );
    let payload = json!({"id": &crate::hash(seed)[..12], "patchId": identity.patch_id}).to_string();
    let label = op.to_uppercase();
    let mut out = format!("{indent}// YMB-{label}-START {payload}\n");
    if let Some(comment) = comment {
        for line in comment.lines() {
            out.push_str(&format!("{indent}// {line}\n"));
        }
    }
    if let Some(orig) = original {
        out.push_str(&format!("{indent}// YMB-ORIGINAL\n"));
        for line in orig.trim_end_matches(['\r', '\n']).lines() {
            out.push_str(&format!("{indent}// {}\n", line.trim_end_matches('\r')));
        }
    }
    if !text.is_empty() {
        out.push_str(indent);
        out.push_str(text);
        if !text.ends_with('\n') {
            out.push('\n');
        }
    }
    out.push_str(&format!("{indent}// YMB-{label}-END {payload}\n"));
    out
}

fn line_indent(source: &str, at: usize) -> &str {
    let start = source[..at].rfind('\n').map_or(0, |n| n + 1);
    let line = &source[start..at];
    let len = line
        .bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count();
    &line[..len]
}

fn normalize_indent(text: &str, indent: &str) -> String {
    let lines: Vec<_> = text.trim_matches(['\r', '\n']).lines().collect();
    let common = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count())
        .min()
        .unwrap_or(0);
    lines
        .iter()
        .map(|l| {
            let strip = l
                .bytes()
                .take_while(|b| matches!(b, b' ' | b'\t'))
                .count()
                .min(common);
            format!("{indent}{}", &l[strip..])
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn insert_collection(source: &str, value: &str, position: Option<&Position>) -> Result<String> {
    let range =
        read::first_collection(source)?.ok_or_else(|| read::selector(t!(ndf_not_collection)))?;
    if Lexer::new(source, range.end).next_token()?.kind != Kind::Eof {
        return Err(read::selector(t!(ndf_collection_trailing)));
    }
    let entries = read::entries(source)?;
    let wrapped = format!("[\n{value}\n]");
    let supplied = read::entries(&wrapped)?;
    if supplied.is_empty() {
        return Err(read::selector(t!(ndf_add_empty)));
    }
    // Compare values semantically so `'Tank'` matches `"Tank"` and `1` matches `1.0`.
    let existing: Vec<Scalar> = entries.iter().map(|e| parse_scalar(e.text)).collect();
    let already = supplied
        .iter()
        .map(|e| parse_scalar(e.text))
        .filter(|s| existing.iter().any(|e| e.raw == s.raw || same_scalar(e, s)))
        .count();
    if already == supplied.len() {
        return Ok(source.to_owned());
    }
    if already > 0 {
        return Err(conflict(t!(ndf_some_entries_exist)));
    }
    let base_indent = line_indent(source, range.start);
    let indent = entries
        .first()
        .map(|e| line_indent(source, e.span.start))
        .filter(|s| !s.is_empty())
        .map_or_else(|| format!("{base_indent}    "), str::to_owned);
    let mode = position.map(|p| p.mode.as_str()).unwrap_or("end");
    let (mut location, mut before) = (range.end - 1, false);
    if mode == "start" {
        location = range.start + 1;
        before = true;
    } else if matches!(mode, "before" | "after") {
        let name = position.and_then(|p| p.anchor.as_deref()).unwrap_or("");
        let mut anchors = entries.iter().filter(|e| {
            !name.is_empty()
                && strip_comments(&source[e.span.start..e.separator_end]).contains(name)
        });
        let anchor = anchors
            .next()
            .ok_or_else(|| read::missing(t!(ndf_anchor_missing, anchor = name)))?;
        if anchors.next().is_some() {
            return Err(read::ambiguous(t!(ndf_anchor_ambiguous, anchor = name)));
        }
        location = if mode == "before" {
            anchor.span.start
        } else {
            anchor.separator_end
        };
        before = mode == "before";
    }
    let mut edits = Vec::new();
    if !before
        && let Some(prev) = entries.iter().rev().find(|e| e.span.end <= location)
        && prev.separator_end == prev.span.end
    {
        edits.push(Edit {
            range: prev.span.end..prev.span.end,
            text: ",".into(),
        });
    }
    let mut rendered = normalize_indent(value, &indent);
    let mut lexer = Lexer::new(&rendered, 0);
    let mut last = None;
    loop {
        let tok = lexer.next_token()?;
        if tok.kind == Kind::Eof {
            break;
        }
        last = Some((tok.text == ",", tok.end));
    }
    if let Some((false, end)) = last {
        rendered.insert(end, ',');
    }
    let line_start = source[..location].rfind('\n').map_or(0, |n| n + 1);
    let line_end = source[location..]
        .find('\n')
        .map_or(source.len(), |n| location + n);
    let after = source[location..line_end].trim();
    let addition = if source[line_start..location].trim().is_empty() {
        // The insertion point starts its line: add whole lines before it.
        location = line_start;
        format!("{rendered}\n")
    } else if (after.is_empty() || after.starts_with("//")) && line_end < source.len() {
        // The insertion point ends its line: append new lines after any comment.
        location = line_end - usize::from(source[..line_end].ends_with('\r'));
        format!("\n{rendered}")
    } else {
        // Single-line collection: break the remainder onto its own line.
        let next = if after.starts_with(']') {
            base_indent
        } else {
            indent.as_str()
        };
        format!("\n{rendered}\n{next}")
    };
    if let Some(ex) = edits.last_mut().filter(|e| e.range == (location..location)) {
        ex.text.push_str(&addition);
    } else {
        edits.push(Edit {
            range: location..location,
            text: addition,
        });
    }
    splice(source, edits)
}

pub fn splice(source: &str, mut edits: Vec<Edit>) -> Result<String> {
    edits.sort_by_key(|e| (e.range.start, e.range.end));
    let (mut cursor, mut prev_point, mut out) = (0, None, String::with_capacity(source.len()));
    for edit in edits {
        if edit.range.start < cursor
            || edit.range.start > edit.range.end
            || edit.range.end > source.len()
            || !source.is_char_boundary(edit.range.start)
            || !source.is_char_boundary(edit.range.end)
            || prev_point == Some(edit.range.start)
        {
            return Err(conflict(t!(ndf_splice_overlap)));
        }
        out.push_str(&source[cursor..edit.range.start]);
        out.push_str(&edit.text);
        cursor = edit.range.end;
        prev_point = edit.range.is_empty().then_some(edit.range.start);
    }
    out.push_str(&source[cursor..]);
    Ok(out)
}

fn value_tokens(source: &str) -> Result<Vec<&str>> {
    let mut res = token_texts(source)?;
    if res.last() == Some(&",") {
        res.pop();
    }
    Ok(res)
}

fn equivalent(a: &str, b: &str) -> bool {
    value_tokens(a)
        .ok()
        .zip(value_tokens(b).ok())
        .is_some_and(|(a, b)| a == b)
}

pub(crate) fn same_value(a: &str, b: &str) -> bool {
    a == b || same_scalar(&parse_scalar(a), &parse_scalar(b))
}

fn same_scalar(sa: &Scalar, sb: &Scalar) -> bool {
    if sa.kind == "raw" && sb.kind == "raw" {
        return equivalent(&sa.raw, &sb.raw);
    }
    let numeric =
        matches!(sa.kind.as_str(), "int" | "float") && matches!(sb.kind.as_str(), "int" | "float");
    (numeric || sa.kind == sb.kind) && templates::equal(&sa.value, &sb.value)
}

fn matches_condition_value(subject: &str, expected: &str) -> bool {
    if subject == expected {
        return true;
    }
    let (sa, sb) = (parse_scalar(subject), parse_scalar(expected));
    same_scalar(&sa, &sb)
        || (sa.kind == "string" && sb.kind == "reference" && templates::equal(&sa.value, &sb.value))
}

fn same_written_value(a: &str, b: &str) -> bool {
    let (sa, sb) = (parse_scalar(a), parse_scalar(b));
    sa.kind == sb.kind && same_scalar(&sa, &sb)
}

fn same_assigned_value(existing: &str, formatted: &str, requested: Option<&Value>) -> bool {
    let explicit_raw = requested
        .and_then(Value::as_object)
        .is_some_and(|m| m.len() == 1 && m.contains_key("$raw"));
    if explicit_raw {
        same_written_value(existing, formatted)
    } else {
        same_value(existing, formatted)
    }
}

fn conflict(reason: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::new("ConflictError", reason, t!(common_conflict_hint))
}

fn parse_guid_inner(trimmed: &str) -> Option<String> {
    if !trimmed.starts_with("GUID") || super::guid_end(trimmed, 0) != Some(trimmed.len()) {
        return None;
    }
    let inner = trimmed.split_once('{')?.1.strip_suffix('}')?;
    let ib = inner.as_bytes();
    if ib.len() != 36 || ib[8] != b'-' || ib[13] != b'-' || ib[18] != b'-' || ib[23] != b'-' {
        return None;
    }
    if ib
        .iter()
        .enumerate()
        .all(|(i, &b)| matches!(i, 8 | 13 | 18 | 23) || b.is_ascii_alphanumeric())
    {
        Some(inner.to_ascii_lowercase())
    } else {
        None
    }
}

pub fn reidentify_ids(source: &str, namespace: &str) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut occurrences = HashMap::<String, usize>::new();
    let mut edits = Vec::new();
    for field in read::deep_fields(source, "DescriptorId")? {
        let literal = strip_comments(&source[field.value.clone()]);
        let Some(original) = parse_guid_inner(literal.trim()) else {
            continue;
        };
        let occ = occurrences.entry(original.clone()).or_default();
        let input = json!([namespace, original, *occ]).to_string();
        *occ += 1;
        let mut digest = Sha256::digest(input.as_bytes());
        digest[6] = (digest[6] & 0x0f) | 0x80;
        digest[8] = (digest[8] & 0x3f) | 0x80;
        let hex = crate::hex(&digest[..16]);
        let guid = format!(
            "{}-{}-{}-{}-{}",
            &hex[..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..]
        );
        edits.push(Edit {
            range: field.value,
            text: format!("GUID:{{{guid}}}"),
        });
    }
    splice(source, edits)
}
