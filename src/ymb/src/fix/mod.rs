pub mod rust;
pub mod toml_fmt;
pub mod yaml;

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};
use toml_fmt::TomlKind;
use yaml::YamlKind;
use ymb_sdk::{Diagnostic, Result, paths};

use crate::{
    compiler::{self, SdkTarget},
    config::{self, Context},
    plan::Selection,
    ui::{self, CheckItem, MultiOutcome},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixScope {
    Mods,
    Workspace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixOptions {
    pub manifests: bool,
    pub rust_lint: bool,
    pub dead_code: bool,
    pub rust_format: bool,
    pub configs: bool,
    pub whitespace: bool,
}

impl Default for FixOptions {
    fn default() -> Self {
        Self::all()
    }
}

impl FixOptions {
    pub const fn all() -> Self {
        Self {
            manifests: true,
            rust_lint: true,
            dead_code: true,
            rust_format: true,
            configs: true,
            whitespace: true,
        }
    }

    pub const fn none() -> Self {
        Self {
            manifests: false,
            rust_lint: false,
            dead_code: false,
            rust_format: false,
            configs: false,
            whitespace: false,
        }
    }

    pub fn any(self) -> bool {
        self.manifests
            || self.rust_lint
            || self.dead_code
            || self.rust_format
            || self.configs
            || self.whitespace
    }

    pub fn set_named(&mut self, name: &str, value: bool) -> Result<()> {
        match name.trim().to_ascii_lowercase().as_str() {
            "manifests" | "manifest" => self.manifests = value,
            "lint" | "rust-lint" | "clippy" => self.rust_lint = value,
            "dead-code" | "deadcode" | "unused" => self.dead_code = value,
            "format" | "rust-format" | "imports" | "fmt" => self.rust_format = value,
            "configs" | "config" | "yaml" => self.configs = value,
            "whitespace" | "cleanup" | "hygiene" => self.whitespace = value,
            other => {
                return Err(Diagnostic::new(
                    "CommandError",
                    format!("Unknown fix option '{other}'."),
                    "Valid options: configs, manifests, rust-lint, dead-code, rust-format, whitespace.",
                ));
            }
        }
        Ok(())
    }

    pub fn from_filters(only: &[String], skip: &[String], scope: FixScope) -> Result<Self> {
        let mut opts = if only.is_empty() {
            Self::all()
        } else {
            Self::none()
        };
        if scope == FixScope::Workspace && only.is_empty() {
            opts.manifests = false;
        }
        for raw in only {
            for part in raw.split(',').filter(|s| !s.trim().is_empty()) {
                opts.set_named(part, true)?;
            }
        }
        for raw in skip {
            for part in raw.split(',').filter(|s| !s.trim().is_empty()) {
                opts.set_named(part, false)?;
            }
        }
        Ok(opts)
    }

    pub fn selected_names(self, scope: FixScope) -> Vec<&'static str> {
        let mut names = Vec::new();
        if self.configs {
            names.push("configs");
        }
        if scope == FixScope::Mods && self.manifests {
            names.push("manifests");
        }
        if self.dead_code {
            names.push("dead-code");
        }
        if self.rust_lint {
            names.push("rust-lint");
        }
        if self.rust_format {
            names.push("rust-format");
        }
        if self.whitespace {
            names.push("whitespace");
        }
        names
    }
}

/// Interactive checklist letting the user pick which fix passes to run (all enabled by default).
pub fn prompt_options(scope: FixScope, initial: FixOptions) -> Result<Option<FixOptions>> {
    let title = match scope {
        FixScope::Mods => "Select mod fix actions",
        FixScope::Workspace => "Select YMB fix actions",
    };
    let mut keys: Vec<&'static str> = Vec::new();
    let mut items: Vec<CheckItem> = Vec::new();

    let mut add = |key: &'static str, label: &str, detail: &str, checked: bool| {
        keys.push(key);
        items.push(CheckItem {
            label: label.into(),
            detail: detail.into(),
            checked,
            disabled: false,
        });
    };

    match scope {
        FixScope::Mods => {
            add(
                "configs",
                "Organize & clean configs",
                "Order keys by priority, group sections, remove useless defaults (YAML & generator.toml)",
                initial.configs,
            );
            add(
                "manifests",
                "Sync generator manifests",
                "Regenerate managed Cargo.toml manifests for mod Rust generators",
                initial.manifests,
            );
            add(
                "dead-code",
                "Remove unused & dead code",
                "Auto-remove unused imports/variables and report remaining dead code",
                initial.dead_code,
            );
            add(
                "rust-lint",
                "Lint & modernize Rust",
                "Run cargo clippy --fix with modern Rust 2024 lints",
                initial.rust_lint,
            );
            add(
                "rust-format",
                "Organize imports & format",
                "Group/sort use imports (std / external / crate) and run cargo fmt",
                initial.rust_format,
            );
            add(
                "whitespace",
                "Normalize line endings",
                "Enforce LF/CRLF, trim trailing spaces, and remove leftover .tmp files",
                initial.whitespace,
            );
        }
        FixScope::Workspace => {
            add(
                "configs",
                "Organize configs & TOML",
                "Sort workspace/crate Cargo.toml deps, group ymb.yaml & welcome examples",
                initial.configs,
            );
            add(
                "dead-code",
                "Remove unused & dead code",
                "Auto-remove unused imports/vars, flag dead code & unused workspace deps",
                initial.dead_code,
            );
            add(
                "rust-lint",
                "Lint & modernize Rust",
                "Run cargo clippy --fix across the workspace with modern Rust 2024 lints",
                initial.rust_lint,
            );
            add(
                "rust-format",
                "Organize imports & format",
                "Group/sort use imports (std / external / crate) and run cargo fmt --all",
                initial.rust_format,
            );
            add(
                "whitespace",
                "Normalize line endings",
                "Enforce LF on source/docs and CRLF on Dev.bat, trim trailing spaces",
                initial.whitespace,
            );
        }
    }

    match ui::multi_select(title, &mut items)? {
        MultiOutcome::Confirmed => {
            let mut chosen = FixOptions::none();
            for (k, item) in keys.iter().zip(items.iter()) {
                if item.checked {
                    chosen.set_named(k, true)?;
                }
            }
            Ok(Some(chosen))
        }
        MultiOutcome::Cancelled => Ok(None),
        MultiOutcome::Unavailable => Ok(Some(initial)),
    }
}

#[derive(Debug, Default)]
pub struct FixSummary {
    pub files_changed: Vec<String>,
    pub removed_keys: Vec<String>,
    pub steps_run: Vec<String>,
    pub warnings: Vec<String>,
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

fn normalize_text_file(path: &Path, crlf: bool, dry_run: bool) -> Result<bool> {
    let Ok(bytes) = fs::read(path) else {
        return Ok(false);
    };
    let Ok(orig) = std::str::from_utf8(&bytes) else {
        return Ok(false);
    };
    let (bom, body) = match orig.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", orig),
    };
    let lf = body.replace("\r\n", "\n");
    let mut lines: Vec<&str> = lf
        .lines()
        .map(|l| l.trim_end_matches([' ', '\t']))
        .collect();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    let sep = if crlf { "\r\n" } else { "\n" };
    let next = if lines.is_empty() {
        bom.to_owned()
    } else {
        format!("{bom}{}{sep}", lines.join(sep))
    };
    if next == orig {
        return Ok(false);
    }
    if !dry_run {
        paths::write_atomic(path, &next)?;
    }
    Ok(true)
}

fn normalize_tree_whitespace(
    root: &Path,
    skip_dirs: &[&str],
    dry_run: bool,
    summary: &mut FixSummary,
) -> Result<()> {
    fn walk(dir: &Path, skip_dirs: &[&str], dry_run: bool, summary: &mut FixSummary) -> Result<()> {
        let Ok(entries) = fs::read_dir(dir) else {
            return Ok(());
        };
        let mut list: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|d| d.path())).collect();
        list.sort();
        for p in list {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default();
            if p.is_dir() {
                if skip_dirs.iter().any(|s| name.eq_ignore_ascii_case(s)) {
                    continue;
                }
                walk(&p, skip_dirs, dry_run, summary)?;
                continue;
            }
            if name.ends_with(".ymb.tmp") || name.ends_with(".tmp") {
                if !dry_run {
                    let _ = fs::remove_file(&p);
                }
                push_unique(&mut summary.files_changed, paths::display(&p));
                continue;
            }
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let crlf = match ext.as_str() {
                "bat" => true,
                "rs" | "toml" | "yaml" | "yml" | "md" | "ndf" | "csv" => false,
                _ => continue,
            };
            if normalize_text_file(&p, crlf, dry_run)? {
                push_unique(&mut summary.files_changed, paths::display(&p));
            }
        }
        Ok(())
    }
    walk(root, skip_dirs, dry_run, summary)
}

fn progress_steps(scope: FixScope, options: FixOptions) -> Vec<String> {
    let mut steps = Vec::new();
    if options.configs {
        steps.push("Organize & clean configs".into());
    }
    if scope == FixScope::Mods && options.manifests {
        steps.push("Sync generator manifests".into());
    }
    if options.dead_code {
        steps.push("Remove unused & dead code".into());
    }
    if options.rust_lint {
        steps.push("Lint & modernize Rust".into());
    }
    if options.rust_format {
        steps.push("Organize imports & format".into());
    }
    if options.whitespace {
        steps.push("Normalize line endings".into());
    }
    steps
}

fn run_step<T>(idx: &mut usize, f: impl FnOnce() -> Result<T>) -> Result<T> {
    let cur = *idx;
    ui::step(cur);
    match f() {
        Ok(val) => {
            *idx += 1;
            Ok(val)
        }
        Err(err) => {
            ui::failed_step(cur);
            Err(err)
        }
    }
}

fn merge_cargo_outcome(summary: &mut FixSummary, outcome: rust::CargoStepOutcome) {
    for f in outcome.files_changed {
        push_unique(&mut summary.files_changed, paths::display(&f));
    }
    for s in outcome.steps_run {
        push_unique(&mut summary.steps_run, s);
    }
    for w in outcome.warnings {
        push_unique(&mut summary.warnings, w);
    }
}

fn build_fix_report(
    scope: FixScope,
    options: FixOptions,
    dry_run: bool,
    summary_text: String,
    mod_ids: Vec<String>,
    summary: FixSummary,
) -> Value {
    let warning_objs: Vec<Value> = summary
        .warnings
        .iter()
        .map(|w| json!({"code": "W7", "reason": w}))
        .collect();
    let mut obj = json!({
        "summary": summary_text,
        "dryRun": dry_run,
        "options": options.selected_names(scope),
        "filesChanged": summary.files_changed,
        "removedKeys": summary.removed_keys,
        "steps": summary.steps_run,
        "warnings": warning_objs,
    });
    if scope == FixScope::Mods {
        obj["mods"] = json!(mod_ids);
    }
    obj
}

/// Runs `YMB fix` across selected mod projects under `mods/`.
/// Never touches YMB workspace internals, live WARNO `GameData/`/`CommonData/`, or `.ymb/decks/*.store.json`.
pub fn run_mods(
    context: Context,
    selection: Selection,
    options: FixOptions,
    auto_install_rust: bool,
) -> Result<Value> {
    if !options.any() {
        return Ok(build_fix_report(
            FixScope::Mods,
            options,
            selection.dry_run,
            "No fix actions selected.".into(),
            Vec::new(),
            FixSummary::default(),
        ));
    }

    let projects = config::discover(&context)?;
    let selected: Vec<&config::ModProject> = projects
        .iter()
        .filter(|p| {
            selection.mod_filters.is_empty()
                || crate::plan::matches(&selection.mod_filters, &p.config.id, &p.config.name)
        })
        .collect();

    if selected.is_empty() {
        return Err(Diagnostic::new(
            "CommandError",
            "No mod projects matched the selection.",
            "Check --mod filters or create a project with 'YMB init'.",
        ));
    }

    let _progress = ui::Progress::start(progress_steps(FixScope::Mods, options));
    let mut step_idx = 0usize;
    let mut summary = FixSummary::default();
    let mod_ids: Vec<String> = selected.iter().map(|p| p.config.id.clone()).collect();
    let dry_run = selection.dry_run;

    // Resolve all unique Rust generator specs up front per mod
    struct ModGen<'a> {
        mod_id: &'a str,
        meta: crate::compiler::ModMetadata,
        spec: crate::compiler::GeneratorProject,
    }
    let mut all_gens: Vec<ModGen<'_>> = Vec::new();
    for proj in &selected {
        let meta = proj.generator_metadata();
        let mut seen_gen = HashSet::new();
        for (owner, g) in proj.generators() {
            let Some(pref) = &g.project else { continue };
            let spec = compiler::resolve_project(owner, pref)?;
            if seen_gen.insert(paths::key(spec.manifest.to_string_lossy())) {
                all_gens.push(ModGen {
                    mod_id: &proj.config.id,
                    meta: meta.clone(),
                    spec,
                });
            }
        }
    }

    // 1. Organize & clean YAML configs + generator.toml
    if options.configs {
        run_step(&mut step_idx, || {
            for proj in &selected {
                ui::phase(format!("{}: organize configs", proj.config.id));
                let mod_src = fs::read_to_string(&proj.config_path)
                    .map_err(|e| Diagnostic::io(&proj.config_path, e))?;
                let res = yaml::organize_yaml(&proj.config_path, &mod_src, YamlKind::Mod, true)?;
                if res.changed {
                    if !dry_run {
                        paths::write_atomic(&proj.config_path, &res.content)?;
                    }
                    push_unique(
                        &mut summary.files_changed,
                        paths::display(&proj.config_path),
                    );
                    for k in res.removed_keys {
                        summary
                            .removed_keys
                            .push(format!("{}: {k}", paths::display(&proj.config_path)));
                    }
                }
                for patch in &proj.patches {
                    let psrc = fs::read_to_string(&patch.config_path)
                        .map_err(|e| Diagnostic::io(&patch.config_path, e))?;
                    let pres =
                        yaml::organize_yaml(&patch.config_path, &psrc, YamlKind::Patch, true)?;
                    if pres.changed {
                        if !dry_run {
                            paths::write_atomic(&patch.config_path, &pres.content)?;
                        }
                        push_unique(
                            &mut summary.files_changed,
                            paths::display(&patch.config_path),
                        );
                        for k in pres.removed_keys {
                            summary
                                .removed_keys
                                .push(format!("{}: {k}", paths::display(&patch.config_path)));
                        }
                    }
                }
            }
            for mg in &all_gens {
                if let Some(managed) = &mg.spec.template {
                    let raw =
                        fs::read_to_string(managed).map_err(|e| Diagnostic::io(managed, e))?;
                    let tres =
                        toml_fmt::organize_toml(managed, &raw, TomlKind::ManagedGenerator, true)?;
                    if tres.changed {
                        if !dry_run {
                            paths::write_atomic(managed, &tres.content)?;
                        }
                        push_unique(&mut summary.files_changed, paths::display(managed));
                        for k in tres.removed_keys {
                            summary
                                .removed_keys
                                .push(format!("{}: {k}", paths::display(managed)));
                        }
                    }
                }
            }
            push_unique(&mut summary.steps_run, "configs".into());
            Ok(())
        })?;
    }

    // 2. Sync managed Cargo.toml manifests
    if options.manifests {
        run_step(&mut step_idx, || {
            for mg in &all_gens {
                if mg.spec.is_managed() {
                    ui::phase(format!("{}: sync Cargo.toml", mg.mod_id));
                    if compiler::sync_manifest(
                        &context.root,
                        &mg.spec,
                        &mg.meta,
                        SdkTarget::Live,
                        dry_run,
                    )? {
                        push_unique(
                            &mut summary.files_changed,
                            paths::display(&mg.spec.manifest),
                        );
                    }
                    push_unique(&mut summary.steps_run, "manifests".into());
                }
            }
            Ok(())
        })?;
    }

    // Prepare Rust generator contexts (ensuring manifests, toolchains & before-snapshots once)
    let wants_rust = options.dead_code || options.rust_lint || options.rust_format;
    struct ReadyGen<'a> {
        mod_id: &'a str,
        spec: &'a crate::compiler::GeneratorProject,
        src_roots: [PathBuf; 1],
        tc: compiler::Toolchain,
        lock_path: PathBuf,
        lock_before: Option<Vec<u8>>,
        rs_before: std::collections::BTreeMap<PathBuf, String>,
    }
    let mut ready_gens: Vec<ReadyGen<'_>> = Vec::new();
    let target_dir = compiler::cargo_target_dir(&context.root);
    if wants_rust && !all_gens.is_empty() {
        for mg in &all_gens {
            if !mg.spec.manifest.is_file() && mg.spec.is_managed() && !dry_run {
                compiler::sync_manifest(&context.root, &mg.spec, &mg.meta, SdkTarget::Live, false)?;
            }
            if !mg.spec.manifest.is_file() {
                summary.warnings.push(format!(
                    "Skipped Rust checks for '{}' (missing Cargo.toml; run with manifests enabled).",
                    paths::display(&mg.spec.dir)
                ));
                continue;
            }
            let msrv = compiler::project_msrv(&mg.spec.manifest)?;
            let tc = compiler::ensure(&context, &msrv, auto_install_rust)?;
            let src_roots = [mg.spec.dir.join("src")];
            let lock_path = mg.spec.dir.join("Cargo.lock");
            let lock_before = (!dry_run && lock_path.is_file())
                .then(|| fs::read(&lock_path).ok())
                .flatten();
            let rs_before = if dry_run {
                std::collections::BTreeMap::new()
            } else {
                rust::snapshot_rs_hashes(&src_roots)
            };
            ready_gens.push(ReadyGen {
                mod_id: mg.mod_id,
                spec: &mg.spec,
                src_roots,
                tc,
                lock_path,
                lock_before,
                rs_before,
            });
        }
    }

    impl<'a> ReadyGen<'a> {
        fn target(&self, target_dir: &'a Path, dry_run: bool) -> rust::CargoTarget<'_> {
            rust::CargoTarget {
                label: self.mod_id,
                workdir: &self.spec.dir,
                manifest: Some(&self.spec.manifest),
                workspace: false,
                target_dir: Some(target_dir),
                src_roots: &self.src_roots,
                locked: dry_run && self.lock_path.is_file(),
                dry_run,
            }
        }
    }

    // 3. Remove unused & dead code
    if options.dead_code {
        run_step(&mut step_idx, || {
            for rg in &ready_gens {
                let target = rg.target(&target_dir, dry_run);
                let out = rust::run_dead_code_fix(Some(&rg.tc), &target)?;
                merge_cargo_outcome(&mut summary, out);
                for w in rust::collect_dead_code_warnings(Some(&rg.tc), &target)? {
                    push_unique(&mut summary.warnings, w);
                }
            }
            Ok(())
        })?;
    }

    // 4. Lint & modernize Rust
    if options.rust_lint {
        run_step(&mut step_idx, || {
            for rg in &ready_gens {
                let target = rg.target(&target_dir, dry_run);
                let out = rust::run_clippy_step(Some(&rg.tc), &target)?;
                merge_cargo_outcome(&mut summary, out);
            }
            Ok(())
        })?;
    }

    // 5. Organize imports & format
    if options.rust_format {
        run_step(&mut step_idx, || {
            for rg in &ready_gens {
                let target = rg.target(&target_dir, dry_run);
                let out = rust::run_format_step(Some(&rg.tc), &target)?;
                merge_cargo_outcome(&mut summary, out);
            }
            Ok(())
        })?;
    }

    // Record all changed .rs / Cargo.lock files
    if wants_rust && !dry_run {
        for rg in &ready_gens {
            for f in rust::diff_rs_hashes(&rg.rs_before, &rg.src_roots) {
                push_unique(&mut summary.files_changed, paths::display(&f));
            }
            if rg.lock_path.is_file()
                && let Ok(after) = fs::read(&rg.lock_path)
                && rg.lock_before.as_deref() != Some(after.as_slice())
            {
                push_unique(&mut summary.files_changed, paths::display(&rg.lock_path));
            }
        }
    }

    // 6. Normalize whitespace & line endings (never touch `.ymb/` persistent stores or `.git/`)
    if options.whitespace {
        run_step(&mut step_idx, || {
            for proj in &selected {
                ui::phase(format!("{}: normalize line endings", proj.config.id));
                normalize_tree_whitespace(
                    &proj.root,
                    &[".git", ".ymb", "dist", "target", "publish"],
                    dry_run,
                    &mut summary,
                )?;
            }
            push_unique(&mut summary.steps_run, "whitespace".into());
            Ok(())
        })?;
    }

    let action = if dry_run { "Would update" } else { "Updated" };
    let summary_text = format!(
        "{action} {} across {}.",
        ui::count(summary.files_changed.len(), "file", "files"),
        ui::count(mod_ids.len(), "project", "projects")
    );
    Ok(build_fix_report(
        FixScope::Mods,
        options,
        dry_run,
        summary_text,
        mod_ids,
        summary,
    ))
}

/// Runs `Dev.bat fix` on the YMB workspace itself ONLY (never touches `mods/*` or live WARNO files).
/// Uses the exact same multi-step progress bar and report schema as `YMB fix`.
pub fn run_workspace(root: &Path, options: FixOptions, dry_run: bool) -> Result<Value> {
    if !options.any() {
        return Ok(build_fix_report(
            FixScope::Workspace,
            options,
            dry_run,
            "No fix actions selected.".into(),
            Vec::new(),
            FixSummary::default(),
        ));
    }

    let _progress = ui::Progress::start(progress_steps(FixScope::Workspace, options));
    let mut step_idx = 0usize;
    let mut summary = FixSummary::default();

    // 1. Organize YMB's own Cargo.toml, crate manifests, ymb.yaml, and welcome example
    if options.configs {
        run_step(&mut step_idx, || {
            ui::phase("Cargo.toml & crate manifests".into());
            let root_toml = root.join("Cargo.toml");
            if root_toml.is_file() {
                let raw =
                    fs::read_to_string(&root_toml).map_err(|e| Diagnostic::io(&root_toml, e))?;
                let tres = toml_fmt::organize_toml(&root_toml, &raw, TomlKind::Workspace, false)?;
                if tres.changed {
                    if !dry_run {
                        paths::write_atomic(&root_toml, &tres.content)?;
                    }
                    push_unique(&mut summary.files_changed, paths::display(&root_toml));
                }
            }
            for member in [
                "src/sdk/Cargo.toml",
                "src/ymb/Cargo.toml",
                "src/xtask/Cargo.toml",
            ] {
                let p = root.join(member);
                if p.is_file() {
                    let raw = fs::read_to_string(&p).map_err(|e| Diagnostic::io(&p, e))?;
                    let tres = toml_fmt::organize_toml(&p, &raw, TomlKind::Crate, false)?;
                    if tres.changed {
                        if !dry_run {
                            paths::write_atomic(&p, &tres.content)?;
                        }
                        push_unique(&mut summary.files_changed, paths::display(&p));
                    }
                }
            }
            ui::phase("ymb.yaml & welcome example".into());
            let builder_cfg = root.join(crate::layout::CONFIG);
            if builder_cfg.is_file() {
                let raw = fs::read_to_string(&builder_cfg)
                    .map_err(|e| Diagnostic::io(&builder_cfg, e))?;
                let yres = yaml::organize_yaml(&builder_cfg, &raw, YamlKind::Builder, true)?;
                if yres.changed {
                    if !dry_run {
                        paths::write_atomic(&builder_cfg, &yres.content)?;
                    }
                    push_unique(&mut summary.files_changed, paths::display(&builder_cfg));
                }
            }
            for (rel, kind) in [
                ("resources/examples/welcome/config/mod.yaml", YamlKind::Mod),
                (
                    "resources/examples/welcome/config/patch/welcome.patch.yaml",
                    YamlKind::Patch,
                ),
            ] {
                let p = root.join(rel);
                if p.is_file() {
                    let raw = fs::read_to_string(&p).map_err(|e| Diagnostic::io(&p, e))?;
                    let yres = yaml::organize_yaml(&p, &raw, kind, true)?;
                    if yres.changed {
                        if !dry_run {
                            paths::write_atomic(&p, &yres.content)?;
                        }
                        push_unique(&mut summary.files_changed, paths::display(&p));
                    }
                }
            }
            push_unique(&mut summary.steps_run, "configs".into());
            Ok(())
        })?;
    }

    let src_roots = [root.join("src")];
    let wants_rust = options.dead_code || options.rust_lint || options.rust_format;
    let rs_before = if wants_rust && !dry_run {
        rust::snapshot_rs_hashes(&src_roots)
    } else {
        std::collections::BTreeMap::new()
    };
    let target = rust::CargoTarget {
        label: "workspace",
        workdir: root,
        manifest: None,
        workspace: true,
        target_dir: None,
        src_roots: &src_roots,
        locked: dry_run,
        dry_run,
    };

    // 2. Unused workspace deps + cargo fix + remaining dead_code check
    if options.dead_code {
        run_step(&mut step_idx, || {
            ui::phase("workspace: check unused dependencies".into());
            for dep in toml_fmt::find_unused_workspace_deps(root) {
                summary.warnings.push(format!(
                    "[unused-dep] Cargo.toml: workspace dependency '{dep}' is not referenced by any member crate."
                ));
            }
            let out = rust::run_dead_code_fix(None, &target)?;
            merge_cargo_outcome(&mut summary, out);
            for w in rust::collect_dead_code_warnings(None, &target)? {
                push_unique(&mut summary.warnings, w);
            }
            Ok(())
        })?;
    }

    // 3. Modern Rust 2024 clippy auto-fixes
    if options.rust_lint {
        run_step(&mut step_idx, || {
            let out = rust::run_clippy_step(None, &target)?;
            merge_cargo_outcome(&mut summary, out);
            Ok(())
        })?;
    }

    // 4. Import organizer + cargo fmt
    if options.rust_format {
        run_step(&mut step_idx, || {
            let out = rust::run_format_step(None, &target)?;
            merge_cargo_outcome(&mut summary, out);
            Ok(())
        })?;
    }

    if wants_rust && !dry_run {
        for f in rust::diff_rs_hashes(&rs_before, &src_roots) {
            push_unique(&mut summary.files_changed, paths::display(&f));
        }
    }

    // 5. Normalize whitespace & line endings on YMB files ONLY (strictly skip `mods/`, `.ymb/`, `dist/`, `.git/`)
    if options.whitespace {
        run_step(&mut step_idx, || {
            ui::phase("workspace: normalize line endings".into());
            normalize_tree_whitespace(
                root,
                &[".git", ".ymb", "dist", "mods", "target"],
                dry_run,
                &mut summary,
            )?;
            push_unique(&mut summary.steps_run, "whitespace".into());
            Ok(())
        })?;
    }

    let action = if dry_run { "Would update" } else { "Updated" };
    let summary_text = format!(
        "{action} {} in YMB workspace.",
        ui::count(summary.files_changed.len(), "file", "files")
    );
    Ok(build_fix_report(
        FixScope::Workspace,
        options,
        dry_run,
        summary_text,
        Vec::new(),
        summary,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml_organizer_groups_keys_preserves_comments_block_scalars_and_prunes_useless_defaults() {
        let raw = "\
# File header comment

# Release note
release:
  url: https://example.com/Demo-config.zip
priority: 0
allowLayering: false
buildAfter: []
# Keep this commented empty description
description: \"\"
variables:
  title: |
    Hello
    World
id: demo
configVersion: 4
name: Demo Mod
version: \"1.0.0\"
ymbVersion: \">=3.1.0, <4\"
generators:
  - id: gen1
localisation:
  - file: GameData/Localisation/DEMO/UI.csv
    rows:
      TOK: \"Val\"
";
        let path = Path::new("mod.yaml");
        let res = yaml::organize_yaml(path, raw, YamlKind::Mod, true).unwrap();
        assert!(res.changed);
        assert!(res.reordered);
        assert!(res.removed_keys.contains(&"priority".to_owned()));
        assert!(res.removed_keys.contains(&"allowLayering".to_owned()));
        assert!(res.removed_keys.contains(&"buildAfter".to_owned()));
        assert!(
            !res.removed_keys.contains(&"description".to_owned()),
            "commented default must be preserved"
        );
        assert!(
            res.content.starts_with(
                "# File header comment\nconfigVersion: 4\n\nid: demo\nname: Demo Mod\nversion: \"1.0.0\"\n"
            ),
            "unexpected header/order:\n{}",
            res.content
        );
        assert!(
            res.content.contains("# Release note\nrelease:\n"),
            "key comment must move with its key:\n{}",
            res.content
        );
        let idx_release = res.content.find("release:\n").unwrap();
        let idx_vars = res.content.find("variables:\n").unwrap();
        assert!(
            idx_release < idx_vars,
            "release must appear before variables:\n{}",
            res.content
        );
        assert!(res.content.contains("Hello\n    World"));
        assert!(res.content.contains("localisation:\n"));
        assert!(
            res.content.contains("TOK: \"Val\"\n\ngenerators:\n"),
            "multi-line blocks must be separated by a blank line:\n{}",
            res.content
        );
        // Second pass must be idempotent
        let second = yaml::organize_yaml(path, &res.content, YamlKind::Mod, true).unwrap();
        assert!(!second.changed);
    }

    #[test]
    fn toml_organizer_sorts_sections_deps_prunes_inherited_and_detects_unused_workspace_deps() {
        let managed = "\
[package]
edition = \"2024\"
version = \"1.0.0\"
rust-version = \"1.100.1\"

[dependencies]
serde.workspace = true
anyhow = \"1\"
indexmap = { version = \"2\", features = [\"serde\"] }
";
        let res = toml_fmt::organize_toml(
            Path::new("generator.toml"),
            managed,
            TomlKind::ManagedGenerator,
            true,
        )
        .unwrap();
        assert!(res.changed);
        assert!(res.removed_keys.iter().any(|k| k.contains("edition")));
        assert!(res.removed_keys.iter().any(|k| k.contains("version")));
        let idx_anyhow = res.content.find("anyhow").unwrap();
        let idx_indexmap = res.content.find("indexmap").unwrap();
        let idx_serde = res.content.find("serde").unwrap();
        assert!(idx_anyhow < idx_indexmap && idx_indexmap < idx_serde);

        let tmp = tempfile::tempdir().unwrap();
        fs::write(
            tmp.path().join("Cargo.toml"),
            "[workspace]\nmembers = [\"src/a\"]\n[workspace.dependencies]\nused = \"1\"\nunused_crate = \"2\"\n",
        )
        .unwrap();
        fs::create_dir_all(tmp.path().join("src/a")).unwrap();
        fs::write(
            tmp.path().join("src/a/Cargo.toml"),
            "[package]\nname = \"a\"\n[dependencies]\nused.workspace = true\n",
        )
        .unwrap();
        assert_eq!(
            toml_fmt::find_unused_workspace_deps(tmp.path()),
            vec!["unused_crate".to_owned()]
        );
    }

    #[test]
    fn rust_import_organizer_groups_sorts_dedups_and_matches_rustfmt_local_order() {
        let src = "\
//! Module docs
#![forbid(unsafe_code)]

use std::path::Path;

use anyhow::Result;
use serde_json::Value;

use self::local;
use super::alpha;
use crate::zeta;

#[cfg(test)]
use crate::test_only;
pub use super::PublicType;
";
        let out = rust::organize_rust_imports(src);
        let expected = "\
//! Module docs
#![forbid(unsafe_code)]

use std::path::Path;

use anyhow::Result;
use serde_json::Value;

use self::local;
use super::alpha;
use crate::zeta;

#[cfg(test)]
use crate::test_only;
pub use super::PublicType;
";
        assert_eq!(out, expected);
        assert_eq!(rust::organize_rust_imports(&out), expected);
    }

    #[test]
    fn fix_options_filters_and_end_to_end_mod_fix_dry_run_and_apply() {
        let opts =
            FixOptions::from_filters(&["configs,whitespace".into()], &[], FixScope::Mods).unwrap();
        assert!(opts.configs && opts.whitespace);
        assert!(!opts.manifests && !opts.rust_lint && !opts.dead_code && !opts.rust_format);

        let skipped =
            FixOptions::from_filters(&[], &["rust-lint".into()], FixScope::Workspace).unwrap();
        assert!(skipped.configs && skipped.dead_code && skipped.rust_format && skipped.whitespace);
        assert!(!skipped.rust_lint && !skipped.manifests);

        assert!(FixOptions::from_filters(&["bogus".into()], &[], FixScope::Mods).is_err());

        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path().join("game");
        let root = game.join("YMB");
        fs::create_dir_all(game.join("GameData")).unwrap();
        fs::create_dir_all(game.join("CommonData")).unwrap();
        let mod_cfg = root.join("mods/demo/config");
        fs::create_dir_all(mod_cfg.join("patch")).unwrap();
        let mod_yaml = mod_cfg.join("mod.yaml");
        fs::write(
            &mod_yaml,
            "priority: 0\r\nname: Demo\r\nid: demo\r\nconfigVersion: 4\r\n",
        )
        .unwrap();
        let patch_yaml = mod_cfg.join("patch/sample.patch.yaml");
        fs::write(
            &patch_yaml,
            "optional: false\nscope: prod\nid: demo.p1\nname: P1\nconfigVersion: 4\nlocalisation:\n  - file: GameData/Localisation/DEMO/UI.csv\n    rows:\n      TOK: \"Hi\"\n",
        )
        .unwrap();
        let stray_tmp = mod_cfg.join("leftover.ymb.tmp");
        fs::write(&stray_tmp, "junk").unwrap();

        let ctx = Context::resolve(Some(&root)).unwrap();
        let mut sel = Selection {
            dry_run: true,
            ..Selection::default()
        };
        let dry = run_mods(ctx.clone(), sel.clone(), opts, false).unwrap();
        assert_eq!(dry["dryRun"], true);
        assert!(dry["filesChanged"].as_array().unwrap().len() >= 3);
        assert!(stray_tmp.exists(), "dry-run must not delete stray .tmp");

        sel.dry_run = false;
        let applied = run_mods(ctx.clone(), sel.clone(), opts, false).unwrap();
        assert_eq!(applied["dryRun"], false);
        assert!(!stray_tmp.exists(), "apply must remove leftover .ymb.tmp");
        let cleaned = fs::read_to_string(&mod_yaml).unwrap();
        assert!(!cleaned.contains('\r'));
        assert!(!cleaned.contains("priority: 0"));
        assert!(cleaned.starts_with("configVersion: 4\n\nid: demo\nname: Demo\n"));

        // Second dry-run must report 0 changes (idempotent)
        sel.dry_run = true;
        let second = run_mods(ctx, sel, opts, false).unwrap();
        assert_eq!(second["filesChanged"].as_array().unwrap().len(), 0);
    }
}
