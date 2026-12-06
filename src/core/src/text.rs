use crate::{Diagnostic, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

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
        .rposition(|b| *b == b'\n')
        .map_or(0, |at| at + 1);
    let prefix = before.as_bytes()[..prefix_byte]
        .iter()
        .filter(|b| **b == b'\n')
        .count();
    let common_suffix = before.as_bytes()[prefix_byte..]
        .iter()
        .rev()
        .zip(after.as_bytes()[prefix_byte..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let suffix_start_before = before.len() - common_suffix;
    let suffix_start_after = after.len() - common_suffix;
    let on_line_boundary = |bytes: &[u8], at: usize| at == prefix_byte || bytes[at - 1] == b'\n';
    let suffix = if on_line_boundary(before.as_bytes(), suffix_start_before)
        && on_line_boundary(after.as_bytes(), suffix_start_after)
    {
        common_suffix
    } else {
        before.as_bytes()[suffix_start_before..]
            .iter()
            .position(|b| *b == b'\n')
            .map_or(0, |at| common_suffix - at - 1)
    };
    let left = &before[prefix_byte..before.len() - suffix];
    let right = &after[prefix_byte..after.len() - suffix];
    if left.len().max(right.len()) > budget.max_side_bytes
        || left.len().saturating_add(right.len()) > budget.max_combined_bytes
    {
        return Err(budget_error());
    }
    let a: Vec<_> = left.split_inclusive('\n').collect();
    let b: Vec<_> = right.split_inclusive('\n').collect();
    if (a.len() as u64).saturating_mul(b.len() as u64) > budget.max_work {
        return Err(budget_error());
    }
    let mut intern: HashMap<&str, u32> = HashMap::with_capacity(a.len() + b.len());
    let mut next_id = 0u32;
    let mut a_ids = Vec::with_capacity(a.len());
    for &line in &a {
        let id = *intern.entry(line).or_insert_with(|| {
            let id = next_id;
            next_id += 1;
            id
        });
        a_ids.push(id);
    }
    let mut b_ids = Vec::with_capacity(b.len());
    for &line in &b {
        let id = *intern.entry(line).or_insert_with(|| {
            let id = next_id;
            next_id += 1;
            id
        });
        b_ids.push(id);
    }
    drop(intern);
    let mut matches = Vec::new();
    let mut scratch = Scratch::new(b_ids.len() + 1);
    lcs(&a_ids, &b_ids, prefix, prefix, &mut matches, &mut scratch);
    matches.push((prefix + a.len(), prefix + b.len()));
    let mut edits = Vec::new();
    let mut ai = prefix;
    let mut bi = prefix;
    for (a_at, b_at) in matches {
        if ai != a_at || bi != b_at {
            edits.push(TextEdit {
                start: ai,
                end: a_at,
                replacement: b[bi - prefix..b_at - prefix].concat(),
            });
        }
        ai = a_at + 1;
        bi = b_at + 1;
    }
    Ok(edits)
}

struct Scratch {
    prev: Vec<u32>,
    curr: Vec<u32>,
}

impl Scratch {
    fn new(cap: usize) -> Self {
        Self {
            prev: vec![0; cap],
            curr: vec![0; cap],
        }
    }

    fn row(&mut self, left: &[u32], right: &[u32], reverse: bool, out: &mut Vec<u32>) {
        let width = right.len() + 1;
        self.prev[..width].fill(0);
        self.curr[0] = 0;
        for i in 0..left.len() {
            let a = left[if reverse { left.len() - 1 - i } else { i }];
            for j in 0..right.len() {
                let b = right[if reverse { right.len() - 1 - j } else { j }];
                self.curr[j + 1] = if a == b {
                    self.prev[j] + 1
                } else {
                    self.prev[j + 1].max(self.curr[j])
                };
            }
            std::mem::swap(&mut self.curr, &mut self.prev);
            self.curr[0] = 0;
        }
        out.clear();
        out.extend_from_slice(&self.prev[..width]);
    }
}

fn lcs(
    left: &[u32],
    right: &[u32],
    a: usize,
    b: usize,
    out: &mut Vec<(usize, usize)>,
    scratch: &mut Scratch,
) {
    if left.is_empty() || right.is_empty() {
        return;
    }
    if left.len() == 1 {
        if let Some(index) = right.iter().position(|line| *line == left[0]) {
            out.push((a, b + index));
        }
        return;
    }
    let middle = left.len() / 2;
    let mut forward = Vec::with_capacity(right.len() + 1);
    let mut backward = Vec::with_capacity(right.len() + 1);
    scratch.row(&left[..middle], right, false, &mut forward);
    scratch.row(&left[middle..], right, true, &mut backward);
    let split = (0..=right.len())
        .max_by_key(|index| forward[*index] + backward[right.len() - *index])
        .unwrap();
    drop(forward);
    drop(backward);
    lcs(&left[..middle], &right[..split], a, b, out, scratch);
    lcs(
        &left[middle..],
        &right[split..],
        a + middle,
        b + split,
        out,
        scratch,
    );
}

pub fn apply(before: &str, edits: &[TextEdit]) -> Result<String> {
    let lines: Vec<_> = before.split_inclusive('\n').collect();
    let mut output = String::with_capacity(before.len());
    let mut cursor = 0;
    for edit in edits {
        if edit.start < cursor || edit.start > edit.end || edit.end > lines.len() {
            return Err(conflict(crate::messages::text(
                "text.apply.text_changes_overlap_or_use_an_invalid",
            )));
        }
        for line in &lines[cursor..edit.start] {
            output.push_str(line);
        }
        output.push_str(&edit.replacement);
        cursor = edit.end;
    }
    for line in &lines[cursor..] {
        output.push_str(line);
    }
    Ok(output)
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
                        let a: Vec<_> = existing.replacement.split_inclusive('\n').collect();
                        let b: Vec<_> = edit.replacement.split_inclusive('\n').collect();
                        if a.starts_with(&b) || b.starts_with(&a) {
                            if b.len() > a.len() {
                                *existing = edit.clone();
                            }
                            inherited = true;
                            break;
                        }
                    }
                    return Err(conflict(crate::messages::format(
                        "text.merge.contributors_change_overlapping_lines_near_arg0",
                        &[("ARG0", (edit.start + 1).to_string())],
                    )));
                }
            }
            if !inherited {
                combined.push(edit);
            }
        }
    }
    combined.sort_by_key(|edit| (edit.start, edit.end));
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
        crate::messages::text("text.budget_error.text_comparison_exceeds_its_configured_work_or"),
        crate::messages::text("text.budget_error.use_explicit_layering_or_adjust_the_named"),
    )
    .code("E27")
}

fn conflict(reason: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::new(
        "ConflictError",
        reason,
        crate::messages::text("text.conflict.keep_independent_edits_disjoint_or_explicitly_order"),
    )
}

pub fn escape_regex(value: &str) -> String {
    regex::escape(value)
}

pub fn csv_cell(value: &str) -> String {
    // WARNO localisation stores line breaks as literal \n inside a single CSV row.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_diff_reconstructs_varied_repeated_inputs() {
        for seed in 0..50 {
            let base = (0..30)
                .map(|i| format!("{}\r\n", (i * 7 + seed) % 9))
                .collect::<String>();
            let next = base.replacen("2\r\n", "other\r\nextra\r\n", 1);
            let edits = changes(&base, &next, DiffBudget::default()).unwrap();
            assert_eq!(apply(&base, &edits).unwrap(), next);
        }
        let base = "one\rcarriage\nnext";
        let next = "one\rcarriage\nchanged";
        assert_eq!(
            apply(base, &changes(base, next, DiffBudget::default()).unwrap()).unwrap(),
            next
        );
    }

    #[test]
    fn merges_disjoint_and_inherited_edits_but_rejects_conflicts() {
        let base = "A\nB\nC\n";
        assert_eq!(
            merge(base, &["X\nB\nC\n", "A\nB\nY\n"], DiffBudget::default()).unwrap(),
            "X\nB\nY\n"
        );
        assert!(merge(base, &["X\nB\nC\n", "Y\nB\nC\n"], DiffBudget::default()).is_err());
        assert_eq!(
            merge(
                base,
                &["A\nX\nB\nC\n", "A\nX\nY\nB\nC\n"],
                DiffBudget::default()
            )
            .unwrap(),
            "A\nX\nY\nB\nC\n"
        );
    }

    #[test]
    fn suffix_trimming_respects_line_boundaries_on_both_sides() {
        assert!(
            merge(
                "foo\nbar\n",
                &["xfoo\nbar\n", "baz\nbar\n"],
                DiffBudget::default()
            )
            .is_err()
        );
        assert!(merge("a\nfoo\n", &["abfoo\n", "a\nbar\n"], DiffBudget::default()).is_err());
    }

    #[test]
    fn budgets_are_finite_and_one_sided_insertions_skip_quadratic_work() {
        let budget = DiffBudget {
            max_work: 1,
            max_side_bytes: 10000,
            max_combined_bytes: 20000,
        };
        assert!(changes("a\nb\n", "x\ny\n", budget).is_err());
        assert!(changes("a\n", &format!("{}a\n", "x\n".repeat(1000)), budget).is_ok());
    }
}
