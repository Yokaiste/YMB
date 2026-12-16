use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use serde_json::Value;
use ymb_sdk::{Diagnostic, Result, hash, paths};

use crate::{compiler::Toolchain, plugin, ui};

/// Returns the root path segment of a `use` statement and its canonical group:
/// 0 = `std` / `core` / `alloc`, 1 = external crates, 2 = `self` / `super` / `crate`.
fn import_key(stmt: &str) -> (usize, u8, &str) {
    let rest = stmt
        .trim_start()
        .strip_prefix("use")
        .map(str::trim_start)
        .unwrap_or("");
    let rest = rest.strip_prefix("::").unwrap_or(rest);
    let root = rest
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .next()
        .unwrap_or("");
    match root {
        "alloc" | "core" | "std" => (0, 0, stmt),
        // Match rustfmt's ordering: `self` < `super` < `crate`.
        "self" => (2, 0, stmt),
        "super" => (2, 1, stmt),
        "crate" => (2, 2, stmt),
        _ => (1, 0, stmt),
    }
}

fn is_plain_use_start(trimmed: &str) -> bool {
    trimmed.starts_with("use ") && !trimmed.contains("//")
}

/// Organizes contiguous top-level plain `use ...;` runs into 3 clean blank-line-separated groups:
/// `std/core/alloc`, external crates, and `crate/super/self`, sorting and deduplicating each group.
/// Never touches `pub use`, `#[cfg(...)] use`, commented imports, or nested module imports.
pub fn organize_rust_imports(source: &str) -> String {
    let normalized = source.replace("\r\n", "\n");
    let had_trailing_nl = normalized.ends_with('\n');
    let lines: Vec<&str> = normalized.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        let is_top_plain_use = !line.starts_with(' ')
            && !line.starts_with('\t')
            && is_plain_use_start(line.trim_end());

        // Never merge/reorder a `use` that immediately follows an attribute like `#[cfg(...)]`.
        let prev_is_attr = out
            .iter()
            .rev()
            .find(|l| !l.trim().is_empty())
            .is_some_and(|l| {
                let t = l.trim_start();
                t.starts_with("#[") && !t.starts_with("#![")
            });

        if !is_top_plain_use || prev_is_attr {
            out.push(line.trim_end_matches([' ', '\t']).to_owned());
            i += 1;
            continue;
        }

        // Collect a contiguous run of top-level plain `use ...;` statements (with blank lines between).
        let run_start = i;
        let mut stmts: Vec<String> = Vec::new();
        let mut aborted = false;

        while i < lines.len() {
            let cur = lines[i];
            let trimmed = cur.trim();
            if trimmed.is_empty() {
                // Only stay in run if the next non-blank line is also a plain top-level `use`.
                let mut peek = i + 1;
                while peek < lines.len() && lines[peek].trim().is_empty() {
                    peek += 1;
                }
                if peek < lines.len()
                    && !lines[peek].starts_with(' ')
                    && !lines[peek].starts_with('\t')
                    && is_plain_use_start(lines[peek].trim_end())
                {
                    i = peek;
                    continue;
                }
                break;
            }
            if cur.starts_with(' ') || cur.starts_with('\t') || !is_plain_use_start(cur.trim_end())
            {
                break;
            }
            let mut stmt_lines = vec![cur.trim_end_matches([' ', '\t']).to_owned()];
            let mut brace_depth = count_braces(cur);
            let mut ended = cur.trim_end().ends_with(';') && brace_depth == 0;
            i += 1;
            while !ended && i < lines.len() {
                let cont = lines[i];
                if cont.contains("//") || cont.contains("/*") {
                    aborted = true;
                    break;
                }
                brace_depth += count_braces(cont);
                stmt_lines.push(cont.trim_end_matches([' ', '\t']).to_owned());
                ended = cont.trim_end().ends_with(';') && brace_depth <= 0;
                i += 1;
            }
            if aborted || !ended {
                aborted = true;
                break;
            }
            stmts.push(stmt_lines.join("\n"));
        }

        if aborted || stmts.is_empty() {
            for raw in &lines[run_start..i] {
                out.push(raw.trim_end_matches([' ', '\t']).to_owned());
            }
            continue;
        }

        let mut groups: [BTreeSet<(u8, String)>; 3] = Default::default();
        for stmt in stmts {
            let (g, rank, _) = import_key(&stmt);
            groups[g].insert((rank, stmt));
        }

        let mut first_group = true;
        for g in groups {
            if g.is_empty() {
                continue;
            }
            if !first_group {
                out.push(String::new());
            }
            first_group = false;
            for (_, stmt) in g {
                for l in stmt.lines() {
                    out.push(l.to_owned());
                }
            }
        }
    }

    let mut result = out.join("\n");
    if had_trailing_nl || !result.is_empty() {
        result.push('\n');
    }
    result
}

fn count_braces(s: &str) -> i32 {
    let mut d = 0i32;
    for b in s.bytes() {
        match b {
            b'{' => d += 1,
            b'}' => d -= 1,
            _ => {}
        }
    }
    d
}

pub fn collect_rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths_list: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|d| d.path())).collect();
    paths_list.sort();
    for p in paths_list {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default();
        if matches!(name.as_ref(), "target" | ".git" | ".ymb" | "dist") {
            continue;
        }
        if p.is_dir() {
            collect_rust_files(&p, out);
        } else if p.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(p);
        }
    }
}

pub struct CargoTarget<'a> {
    pub label: &'a str,
    pub workdir: &'a Path,
    pub manifest: Option<&'a Path>,
    pub workspace: bool,
    pub target_dir: Option<&'a Path>,
    pub src_roots: &'a [PathBuf],
    pub locked: bool,
    pub dry_run: bool,
}

#[derive(Debug, Default)]
pub struct CargoStepOutcome {
    pub files_changed: Vec<PathBuf>,
    pub steps_run: Vec<String>,
    pub warnings: Vec<String>,
}

const MODERN_CLIPPY_ARGS: &[&str] = &[
    "-W",
    "clippy::all",
    "-W",
    "clippy::inefficient_to_string",
    "-W",
    "clippy::manual_let_else",
    "-W",
    "clippy::needless_pass_by_ref_mut",
    "-W",
    "clippy::redundant_clone",
    "-W",
    "clippy::semicolon_if_nothing_returned",
    "-W",
    "clippy::uninlined_format_args",
];

fn cargo_cmd(tc: Option<&Toolchain>) -> Command {
    match tc {
        Some(t) => t.command(&t.cargo),
        None => Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into())),
    }
}

fn push_scope_args(cmd: &mut Command, target: &CargoTarget<'_>) {
    if target.workspace {
        cmd.arg("--workspace");
    } else if let Some(m) = target.manifest {
        cmd.arg("--manifest-path").arg(m);
    }
    if let Some(td) = target.target_dir {
        cmd.arg("--target-dir").arg(td);
    }
}

fn has_cargo_subcommand(tc: Option<&Toolchain>, subcmd: &str) -> bool {
    let mut cmd = cargo_cmd(tc);
    cmd.args([subcmd, "--version"]);
    plugin::capture(&mut cmd, Duration::from_secs(15)).is_ok_and(|out| out.status.success())
}

pub fn snapshot_rs_hashes(roots: &[PathBuf]) -> BTreeMap<PathBuf, String> {
    let mut files = Vec::new();
    for r in roots {
        collect_rust_files(r, &mut files);
    }
    let mut map = BTreeMap::new();
    for f in files {
        if let Ok(bytes) = fs::read(&f) {
            map.insert(f, hash(&bytes));
        }
    }
    map
}

pub fn diff_rs_hashes(before: &BTreeMap<PathBuf, String>, roots: &[PathBuf]) -> Vec<PathBuf> {
    let after = snapshot_rs_hashes(roots);
    after
        .into_iter()
        .filter(|(path, next_hash)| before.get(path) != Some(next_hash))
        .map(|(path, _)| path)
        .collect()
}

fn collect_json_warnings(stdout: &str, only_unused: bool, out: &mut Vec<String>) {
    let mut seen: BTreeSet<String> = out.iter().cloned().collect();
    for line in stdout.lines() {
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if val["reason"] != "compiler-message" {
            continue;
        }
        let msg = &val["message"];
        if msg["level"] != "warning" {
            continue;
        }
        let code = msg["code"]["code"].as_str().unwrap_or("");
        if code.is_empty() {
            continue;
        }
        if only_unused
            && !matches!(
                code,
                "dead_code"
                    | "unused_imports"
                    | "unused_variables"
                    | "unused_mut"
                    | "unreachable_code"
            )
        {
            continue;
        }
        let rendered = msg["message"].as_str().unwrap_or("");
        let loc = msg["spans"]
            .as_array()
            .and_then(|s| s.first())
            .and_then(|sp| {
                Some(format!(
                    "{}:{}",
                    sp["file_name"].as_str()?,
                    sp["line_start"].as_u64()?
                ))
            })
            .unwrap_or_default();
        let note = if loc.is_empty() {
            format!("[{code}] {rendered}")
        } else {
            format!("[{code}] {loc}: {rendered}")
        };
        if seen.insert(note.clone()) {
            out.push(note);
        }
    }
}

/// Step A: auto-clean unused imports/variables/mut via `cargo fix` (if not dry-run).
pub fn run_dead_code_fix(
    tc: Option<&Toolchain>,
    target: &CargoTarget<'_>,
) -> Result<CargoStepOutcome> {
    let mut outcome = CargoStepOutcome::default();
    if target.dry_run {
        return Ok(outcome);
    }
    ui::phase(format!("{}: cargo fix", target.label));
    let mut cmd = cargo_cmd(tc);
    cmd.current_dir(target.workdir).args([
        "fix",
        "--all-targets",
        "--allow-dirty",
        "--allow-staged",
        "--allow-no-vcs",
    ]);
    if target.locked {
        cmd.arg("--locked");
    }
    push_scope_args(&mut cmd, target);
    let out = plugin::capture(&mut cmd, Duration::from_secs(300))?;
    if !out.status.success() {
        return Err(Diagnostic::new(
            "GeneratorError",
            "cargo fix failed while cleaning unused code.",
            "Fix the compiler error reported below and re-run fix.",
        )
        .detail(String::from_utf8_lossy(&out.stderr).trim()));
    }
    outcome.steps_run.push("cargo fix".into());
    Ok(outcome)
}

/// Step A2: collect remaining non-auto-fixable dead_code / unused warnings via `cargo check`.
pub fn collect_dead_code_warnings(
    tc: Option<&Toolchain>,
    target: &CargoTarget<'_>,
) -> Result<Vec<String>> {
    ui::phase(format!("{}: check dead code", target.label));
    let mut warnings = Vec::new();
    let mut cmd = cargo_cmd(tc);
    cmd.current_dir(target.workdir)
        .args(["check", "--all-targets", "--message-format=json"]);
    if target.locked {
        cmd.arg("--locked");
    }
    push_scope_args(&mut cmd, target);
    if let Ok(out) = plugin::capture(&mut cmd, Duration::from_secs(300)) {
        collect_json_warnings(&String::from_utf8_lossy(&out.stdout), true, &mut warnings);
    }
    Ok(warnings)
}

/// Step B: modern Rust 2024 lint auto-fixes via `cargo clippy --fix` (or JSON warning check on dry-run).
pub fn run_clippy_step(
    tc: Option<&Toolchain>,
    target: &CargoTarget<'_>,
) -> Result<CargoStepOutcome> {
    let mut outcome = CargoStepOutcome::default();
    if !has_cargo_subcommand(tc, "clippy") {
        outcome.warnings.push(
            "clippy component is not installed for this Rust toolchain; skipping rust-lint (install with 'rustup component add clippy')."
                .into(),
        );
        return Ok(outcome);
    }
    ui::phase(format!(
        "{}: {}",
        target.label,
        if target.dry_run {
            "cargo clippy (check)"
        } else {
            "cargo clippy --fix"
        }
    ));
    let mut cmd = cargo_cmd(tc);
    cmd.current_dir(target.workdir).arg("clippy");
    if !target.dry_run {
        cmd.args(["--fix", "--allow-dirty", "--allow-staged", "--allow-no-vcs"]);
    } else {
        cmd.arg("--message-format=json");
    }
    cmd.arg("--all-targets");
    if target.locked {
        cmd.arg("--locked");
    }
    push_scope_args(&mut cmd, target);
    cmd.arg("--").args(MODERN_CLIPPY_ARGS);
    let out = plugin::capture(&mut cmd, Duration::from_secs(300))?;
    if !out.status.success() {
        return Err(Diagnostic::new(
            "GeneratorError",
            "cargo clippy failed.",
            "Fix the reported clippy error and re-run fix.",
        )
        .detail(String::from_utf8_lossy(&out.stderr).trim()));
    }
    if target.dry_run {
        collect_json_warnings(
            &String::from_utf8_lossy(&out.stdout),
            false,
            &mut outcome.warnings,
        );
    }
    outcome.steps_run.push(if target.dry_run {
        "cargo clippy (check)".into()
    } else {
        "cargo clippy --fix".into()
    });
    Ok(outcome)
}

/// Step C: organize imports (`std/core/alloc` -> external -> `self/super/crate`) and run `cargo fmt`.
pub fn run_format_step(
    tc: Option<&Toolchain>,
    target: &CargoTarget<'_>,
) -> Result<CargoStepOutcome> {
    let mut outcome = CargoStepOutcome::default();
    ui::phase(format!("{}: organize imports", target.label));
    let import_changed = organize_imports_in(target.src_roots, target.dry_run)?;
    if target.dry_run {
        outcome.files_changed.extend(import_changed);
    }
    if !has_cargo_subcommand(tc, "fmt") {
        outcome.warnings.push(
            "rustfmt component is not installed for this Rust toolchain; skipping cargo fmt (install with 'rustup component add rustfmt')."
                .into(),
        );
        return Ok(outcome);
    }
    ui::phase(format!(
        "{}: {}",
        target.label,
        if target.dry_run {
            "cargo fmt --check"
        } else {
            "cargo fmt"
        }
    ));
    let mut cmd = cargo_cmd(tc);
    cmd.current_dir(target.workdir).arg("fmt");
    if target.workspace {
        cmd.arg("--all");
    } else if let Some(m) = target.manifest {
        cmd.arg("--manifest-path").arg(m);
    }
    if target.dry_run {
        cmd.arg("--check");
    }
    let out = plugin::capture(&mut cmd, Duration::from_secs(120))?;
    if !out.status.success() {
        if target.dry_run {
            outcome
                .warnings
                .push("Rust files need formatting (`cargo fmt`).".into());
        } else {
            return Err(Diagnostic::new(
                "GeneratorError",
                "cargo fmt failed.",
                "Install rustfmt or fix syntax errors and retry.",
            )
            .detail(String::from_utf8_lossy(&out.stderr).trim()));
        }
    }
    outcome.steps_run.push(if target.dry_run {
        "cargo fmt --check".into()
    } else {
        "cargo fmt".into()
    });
    Ok(outcome)
}

/// Organizes imports across every `.rs` file in `roots`, returning paths that changed (or would change).
pub fn organize_imports_in(roots: &[PathBuf], dry_run: bool) -> Result<Vec<PathBuf>> {
    let mut rs_files = Vec::new();
    for r in roots {
        collect_rust_files(r, &mut rs_files);
    }
    let mut changed = Vec::new();
    for file in rs_files {
        let Ok(orig) = fs::read_to_string(&file) else {
            continue;
        };
        let next = organize_rust_imports(&orig);
        if next != orig {
            if !dry_run {
                paths::write_atomic(&file, &next)?;
            }
            changed.push(file);
        }
    }
    Ok(changed)
}
