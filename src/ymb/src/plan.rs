use crate::config::{Context, ModProject, Patch, config_error};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use ymb_sdk::{Diagnostic, Result, paths};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Selection {
    pub scope: String,
    pub mod_filters: Vec<String>,
    pub patch_filters: Vec<String>,
    pub dry_run: bool,
    pub verbose: bool,
    pub use_cache: bool,
    pub require_all: bool,
    pub reset_changed: bool,
    #[serde(skip)]
    pub yes: bool,
    #[serde(skip)]
    pub interactive: bool,
}

impl Default for Selection {
    fn default() -> Self {
        Self {
            scope: "prod".into(),
            mod_filters: Vec::new(),
            patch_filters: Vec::new(),
            dry_run: false,
            verbose: false,
            use_cache: true,
            require_all: false,
            reset_changed: false,
            yes: false,
            interactive: false,
        }
    }
}

impl Selection {
    pub fn progress(&self) -> bool {
        self.interactive || self.verbose
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PatchRef {
    pub project: usize,
    pub patch: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Explanation {
    pub mod_id: String,
    pub patch_id: String,
    pub included: bool,
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnmatchedFilter {
    pub option: String,
    pub value: String,
    pub available_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedPatch {
    pub mod_id: String,
    pub mod_name: String,
    pub patch_id: String,
    pub reason: String,
}

pub struct Plan {
    pub context: Context,
    pub selection: Selection,
    pub projects: Vec<ModProject>,
    pub mods: Vec<usize>,
    pub patches: Vec<PatchRef>,
    pub explanations: Vec<Explanation>,
    pub unmatched: Vec<UnmatchedFilter>,
    pub mod_dependencies: HashMap<usize, HashSet<usize>>,
    pub patch_dependencies: HashMap<PatchRef, Vec<PatchRef>>,
    pub(crate) generators: HashMap<String, crate::plugin::Prepared>,
    pub(crate) compiler: Option<crate::compiler::Toolchain>,
    pub(crate) check_only: bool,
}

pub fn matches(filters: &[String], id: &str, name: &str) -> bool {
    filters.is_empty()
        || filters
            .iter()
            .any(|f| f.eq_ignore_ascii_case(id) || f.eq_ignore_ascii_case(name))
}

pub fn matches_patch(filters: &[String], project: &str, id: &str, name: &str) -> bool {
    matches(filters, id, name)
        || filters.iter().any(|f| {
            f.split_once(':').is_some_and(|(owner, patch)| {
                owner.eq_ignore_ascii_case(project) && patch.eq_ignore_ascii_case(id)
            })
        })
}

/// Generic priority topological sort shared by both mod ordering and patch ordering.
fn topo_sort<T, K>(
    items: impl IntoIterator<Item = T>,
    deps: impl Fn(T) -> Vec<T>,
    order_key: impl Fn(T) -> K,
    cycle_err: impl Fn(T) -> Box<Diagnostic>,
) -> Result<Vec<T>>
where
    T: Copy + Ord + std::hash::Hash,
    K: Ord,
{
    let nodes: Vec<T> = items.into_iter().collect();
    let set: HashSet<T> = nodes.iter().copied().collect();
    let mut indegree: HashMap<T, usize> = nodes.iter().map(|&n| (n, 0)).collect();
    let mut edges: HashMap<T, Vec<T>> = HashMap::new();
    for &n in &nodes {
        let mut seen = HashSet::new();
        for d in deps(n) {
            if set.contains(&d) && seen.insert(d) {
                edges.entry(d).or_default().push(n);
                *indegree.get_mut(&n).unwrap() += 1;
            }
        }
    }
    // Maintain priority order incrementally as dependencies become ready.
    let mut ready: BTreeSet<_> = nodes
        .iter()
        .filter(|n| indegree[n] == 0)
        .map(|&n| (order_key(n), n))
        .collect();
    let mut out = Vec::with_capacity(nodes.len());
    while let Some((_, next)) = ready.pop_first() {
        out.push(next);
        if let Some(children) = edges.get(&next) {
            for &c in children {
                let deg = indegree.get_mut(&c).unwrap();
                *deg -= 1;
                if *deg == 0 {
                    ready.insert((order_key(c), c));
                }
            }
        }
    }
    if out.len() != nodes.len() {
        let stuck = nodes.into_iter().find(|n| indegree[n] > 0).unwrap();
        return Err(cycle_err(stuck));
    }
    Ok(out)
}

fn expand_mods(
    projects: &[ModProject],
    by_id: &HashMap<String, usize>,
    mods: &mut BTreeSet<usize>,
    mod_deps: &mut HashMap<usize, HashSet<usize>>,
) -> Result<()> {
    let mut pending: Vec<usize> = mods.iter().copied().collect();
    let mut cursor = 0;
    while cursor < pending.len() {
        let idx = pending[cursor];
        cursor += 1;
        let proj = &projects[idx];
        for dep_id in &proj.config.depends_on {
            let &dep = by_id.get(&paths::key(dep_id)).ok_or_else(|| {
                config_error(
                    &proj.config_path,
                    format!("Unknown project dependency '{dep_id}'."),
                )
            })?;
            if dep == idx {
                return Err(config_error(
                    &proj.config_path,
                    "A mod project cannot depend on itself.",
                ));
            }
            if !projects[dep].config.enabled {
                return Err(config_error(
                    &proj.config_path,
                    format!("Required project dependency '{dep_id}' is disabled."),
                ));
            }
            if proj.config.priority < projects[dep].config.priority {
                return Err(config_error(
                    &proj.config_path,
                    format!(
                        "Project '{}' (priority {}) depends on '{}' with higher priority ({}).",
                        proj.config.id, proj.config.priority, dep_id, projects[dep].config.priority
                    ),
                ));
            }
            mod_deps.entry(idx).or_default().insert(dep);
            if mods.insert(dep) {
                pending.push(dep);
            }
        }
    }
    Ok(())
}

fn resolve_patch(projects: &[ModProject], owner: usize, reference: &str) -> Result<PatchRef> {
    let (target_proj, patch_id) = match reference.split_once(':') {
        Some((mod_id, pid)) => {
            let idx = projects
                .iter()
                .position(|p| paths::key(&p.config.id) == paths::key(mod_id))
                .ok_or_else(|| {
                    config_error(
                        &projects[owner].config_path,
                        format!("Unknown project '{mod_id}' in patch dependency '{reference}'."),
                    )
                })?;
            (idx, pid)
        }
        None => (owner, reference),
    };
    let patch_idx = projects[target_proj]
        .patches
        .iter()
        .position(|p| paths::key(&p.config.id) == paths::key(patch_id))
        .ok_or_else(|| {
            config_error(
                &projects[owner].config_path,
                format!("Unknown patch dependency '{reference}'."),
            )
        })?;
    Ok(PatchRef {
        project: target_proj,
        patch: patch_idx,
    })
}

impl Plan {
    pub fn new(context: Context, selection: Selection, projects: Vec<ModProject>) -> Result<Self> {
        let by_id: HashMap<_, _> = projects
            .iter()
            .enumerate()
            .map(|(i, p)| (paths::key(&p.config.id), i))
            .collect();
        let mut mods: BTreeSet<usize> = projects
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                p.config.enabled && matches(&selection.mod_filters, &p.config.id, &p.config.name)
            })
            .map(|(i, _)| i)
            .collect();
        let mut mod_deps = HashMap::new();
        expand_mods(&projects, &by_id, &mut mods, &mut mod_deps)?;

        let mut patches: BTreeSet<PatchRef> = BTreeSet::new();
        let mut explanations = Vec::new();
        for (i, proj) in projects.iter().enumerate() {
            let by_filter = matches(&selection.mod_filters, &proj.config.id, &proj.config.name);
            for (j, patch) in proj.patches.iter().enumerate() {
                let key = PatchRef {
                    project: i,
                    patch: j,
                };
                let mut reasons = Vec::new();
                if !proj.config.enabled {
                    reasons.push("Mod project is disabled.".into());
                }
                if !mods.contains(&i) {
                    reasons.push("Excluded by --mod filter.".into());
                }
                if !patch.config.enabled {
                    reasons.push("Patch is disabled.".into());
                }
                if selection.scope != "dev" && patch.config.scope != "prod" {
                    reasons.push("Excluded by scope.".into());
                }
                if !matches_patch(
                    &selection.patch_filters,
                    &proj.config.id,
                    &patch.config.id,
                    &patch.config.name,
                ) {
                    reasons.push("Excluded by --patch filter.".into());
                }
                let included = reasons.is_empty();
                if included {
                    patches.insert(key);
                    reasons.push(if by_filter {
                        "Included by scope and filters.".into()
                    } else {
                        "Included as a required dependency.".into()
                    });
                }
                explanations.push((
                    key,
                    Explanation {
                        mod_id: proj.config.id.clone(),
                        patch_id: patch.config.id.clone(),
                        included,
                        reasons,
                    },
                ));
            }
        }

        let mut patch_deps = HashMap::new();
        let mut pending: Vec<_> = patches.iter().copied().collect();
        let mut cursor = 0;
        loop {
            while cursor < pending.len() {
                let key = pending[cursor];
                cursor += 1;
                let proj = &projects[key.project];
                let patch = &proj.patches[key.patch];
                let mut deps = Vec::new();
                for reference in &patch.config.depends_on {
                    let dep = resolve_patch(&projects, key.project, reference)?;
                    let owner = &projects[dep.project];
                    let target = &owner.patches[dep.patch];
                    if !owner.config.enabled || !target.config.enabled {
                        return Err(config_error(
                            &patch.config_path,
                            format!("Required patch '{reference}' is disabled."),
                        ));
                    }
                    if selection.scope != "dev" && target.config.scope != "prod" {
                        return Err(config_error(
                            &patch.config_path,
                            format!(
                                "Required patch '{reference}' has scope '{}' outside '{}'.",
                                target.config.scope, selection.scope
                            ),
                        ));
                    }
                    if proj.config.priority < owner.config.priority {
                        return Err(config_error(
                            &patch.config_path,
                            format!(
                                "Patch dependency '{reference}' belongs to a higher-priority project."
                            ),
                        ));
                    }
                    deps.push(dep);
                    if patches.insert(dep) {
                        pending.push(dep);
                    }
                    mods.insert(dep.project);
                }
                patch_deps.insert(key, deps);
            }
            let prev = mods.clone();
            expand_mods(&projects, &by_id, &mut mods, &mut mod_deps)?;
            for proj in mods.difference(&prev).copied() {
                for (j, p) in projects[proj].patches.iter().enumerate() {
                    if p.config.enabled
                        && (selection.scope == "dev" || p.config.scope == "prod")
                        && matches_patch(
                            &selection.patch_filters,
                            &projects[proj].config.id,
                            &p.config.id,
                            &p.config.name,
                        )
                    {
                        let key = PatchRef {
                            project: proj,
                            patch: j,
                        };
                        if patches.insert(key) {
                            pending.push(key);
                        }
                    }
                }
            }
            if cursor == pending.len() {
                break;
            }
        }
        for (key, deps) in &patch_deps {
            for dep in deps {
                if key.project != dep.project {
                    mod_deps.entry(key.project).or_default().insert(dep.project);
                }
            }
        }

        let ordered_mods = topo_sort(
            mods.iter().copied(),
            |m| {
                mod_deps
                    .get(&m)
                    .map_or_else(Vec::new, |s| s.iter().copied().collect())
            },
            |m| (projects[m].config.priority, projects[m].config.id.as_str()),
            |m| {
                config_error(
                    &projects[m].config_path,
                    "Circular project dependency detected.",
                )
            },
        )?;
        let mod_rank: HashMap<_, _> = ordered_mods
            .iter()
            .enumerate()
            .map(|(r, &id)| (id, r))
            .collect();
        let ordered_patches = topo_sort(
            patches.iter().copied(),
            |k| patch_deps.get(&k).cloned().unwrap_or_default(),
            |k| {
                (
                    mod_rank[&k.project],
                    projects[k.project].patches[k.patch].config.id.as_str(),
                )
            },
            |k| {
                config_error(
                    &projects[k.project].patches[k.patch].config_path,
                    "Circular patch dependency detected.",
                )
            },
        )?;

        let explanations = explanations
            .into_iter()
            .map(|(k, mut ex)| {
                if !ex.included && patches.contains(&k) {
                    ex.included = true;
                    ex.reasons = vec!["Included as a required dependency.".into()];
                }
                ex
            })
            .collect();

        let mut unmatched = Vec::new();
        for f in &selection.mod_filters {
            if !projects
                .iter()
                .any(|p| matches(std::slice::from_ref(f), &p.config.id, &p.config.name))
            {
                unmatched.push(UnmatchedFilter {
                    option: "--mod".into(),
                    value: f.clone(),
                    available_ids: projects.iter().map(|p| p.config.id.clone()).collect(),
                });
            }
        }
        let patch_projects = || {
            projects.iter().enumerate().filter(|(i, p)| {
                ordered_mods.contains(i)
                    || matches(&selection.mod_filters, &p.config.id, &p.config.name)
            })
        };
        for f in &selection.patch_filters {
            if !patch_projects().any(|(_, p)| {
                p.patches.iter().any(|patch| {
                    matches_patch(
                        std::slice::from_ref(f),
                        &p.config.id,
                        &patch.config.id,
                        &patch.config.name,
                    )
                })
            }) {
                unmatched.push(UnmatchedFilter {
                    option: "--patch".into(),
                    value: f.clone(),
                    available_ids: patch_projects()
                        .flat_map(|(_, p)| {
                            p.patches
                                .iter()
                                .map(|patch| format!("{}:{}", p.config.id, patch.config.id))
                        })
                        .collect(),
                });
            }
        }

        Ok(Self {
            context,
            selection,
            projects,
            mods: ordered_mods,
            patches: ordered_patches,
            explanations,
            unmatched,
            mod_dependencies: mod_deps,
            patch_dependencies: patch_deps,
            generators: HashMap::new(),
            compiler: None,
            check_only: false,
        })
    }

    pub fn require_matches(&self) -> Result<()> {
        if self.unmatched.is_empty() {
            return Ok(());
        }
        let list = self
            .unmatched
            .iter()
            .map(|f| format!("{} '{}'", f.option, f.value))
            .collect::<Vec<_>>()
            .join(", ");
        let mut hints = Vec::new();
        for f in &self.unmatched {
            let cands: Vec<&str> = f.available_ids.iter().map(String::as_str).collect();
            for m in crate::diagnostics::fuzzy_matches(&f.value, &cands, 2, 0.45, true)
                .into_iter()
                .take(3)
            {
                if !hints.contains(&m) {
                    hints.push(m);
                }
            }
        }
        let suggestion = if hints.is_empty() {
            "Run 'YMB list' to inspect available projects and patches.".to_owned()
        } else {
            let did = hints
                .iter()
                .map(|s| format!("'{s}'"))
                .collect::<Vec<_>>()
                .join(", ");
            format!("Did you mean {did}? Run 'YMB list' to inspect available projects and patches.")
        };
        Err(Diagnostic::new(
            "CommandError",
            format!("Selection filters matched nothing: {list}."),
            suggestion,
        )
        .with("unmatchedFilters", &self.unmatched))
    }

    pub fn override_warnings(&self) -> Vec<serde_json::Value> {
        let mut out: Vec<serde_json::Value> = self
            .projects
            .iter()
            .flat_map(|p| {
                self.context
                    .config
                    .mod_customization(&p.config.id)
                    .into_iter()
                    .flat_map(move |custom| {
                        custom
                            .patches
                            .keys()
                            .filter(|id| {
                                !p.patches
                                    .iter()
                                    .any(|patch| paths::key(&patch.config.id) == paths::key(id))
                            })
                            .map(|id| {
                                serde_json::json!({
                                    "code": "W3",
                                    "reason": "Unknown patch override ignored.",
                                    "modId": p.config.id,
                                    "patchId": id
                                })
                            })
                    })
            })
            .collect();
        if let Some(legacy) = &self.context.ignored_legacy_local {
            out.push(serde_json::json!({
                "code": "W7",
                "reason": "Legacy ymb.local.yaml was ignored because .ymb/config.yaml exists.",
                "suggestion": "Merge any needed settings into .ymb/config.yaml and remove ymb.local.yaml.",
                "path": paths::display(legacy)
            }));
        }
        out
    }

    pub fn patch(&self, key: PatchRef) -> &Patch {
        &self.projects[key.project].patches[key.patch]
    }

    pub fn qualified(&self, key: PatchRef) -> String {
        format!(
            "{}:{}",
            self.projects[key.project].config.id,
            self.patch(key).config.id
        )
    }

    pub fn ordered_after(&self, later: usize, earlier: usize) -> bool {
        if self.projects[later].config.priority > self.projects[earlier].config.priority {
            return true;
        }
        let (mut pending, mut seen) = (vec![later], HashSet::new());
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            if let Some(deps) = self.mod_dependencies.get(&id) {
                if deps.contains(&earlier) {
                    return true;
                }
                pending.extend(deps.iter().copied());
            }
        }
        false
    }

    pub fn can_layer(&self, later: usize, earlier: usize) -> bool {
        later != earlier
            && self.projects[later].config.allow_write_to_modified_files
            && self.ordered_after(later, earlier)
    }

    pub fn drop_optional(
        &self,
        removed: &mut HashMap<PatchRef, String>,
        failures: &[Diagnostic],
    ) -> bool {
        if self.selection.require_all {
            return false;
        }
        let before = removed.len();
        for f in failures {
            if !matches!(f.code.as_deref(), Some("E16" | "E8")) {
                continue;
            }
            let mod_id = f.context.get("modId").and_then(serde_json::Value::as_str);
            let patch_id = f.context.get("patchId").and_then(serde_json::Value::as_str);
            for &key in &self.patches {
                if self.patch(key).config.optional
                    && Some(self.projects[key.project].config.id.as_str()) == mod_id
                    && Some(self.patch(key).config.id.as_str()) == patch_id
                {
                    removed.insert(key, f.reason.clone());
                }
            }
        }
        // Dependencies precede their consumers in topological order.
        for &key in &self.patches {
            if removed.contains_key(&key) {
                continue;
            }
            if let Some(dep) = self
                .patch_dependencies
                .get(&key)
                .and_then(|deps| deps.iter().find(|d| removed.contains_key(d)))
            {
                removed.insert(
                    key,
                    format!("Depends on skipped patch '{}'.", self.qualified(*dep)),
                );
            }
        }
        removed.len() > before
    }
}
