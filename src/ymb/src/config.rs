use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use saphyr::{LoadableYamlNode, MarkedYaml, Scalar as YamlScalar, YamlData};
use semver::{BuildMetadata, Comparator, Op, Version, VersionReq};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use ymb_sdk::{
    Diagnostic, Result, metadata, ndf::ops::LocalisationTarget, parallel, paths, t, templates, text,
};

use crate::{compiler::ModMetadata, layout, storage};

const MAX_CONFIG_BYTES: u64 = 16 * 1024 * 1024;

fn yes() -> bool {
    true
}
fn obj() -> Value {
    json!({})
}
fn before_str() -> String {
    "before".into()
}
fn prod_str() -> String {
    "prod".into()
}

const RESERVED_ROOT_VARS: &[&str] = &["ymb", "mod", "patch", "config"];

fn check_reserved_vars(vars: &Value, path: &Path) -> Result<()> {
    let Some(map) = vars.as_object() else {
        return Ok(());
    };
    for &k in RESERVED_ROOT_VARS {
        if map.contains_key(k) {
            return Err(config_error(
                path,
                format!("'{k}' is a reserved built-in variable namespace."),
            ));
        }
    }
    Ok(())
}

// --- Schemas ---

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PatchCustomization {
    pub enabled: Option<bool>,
    #[serde(default = "obj")]
    pub variables: Value,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ModCustomization {
    pub enabled: Option<bool>,
    pub priority: Option<i64>,
    pub allow_layering: Option<bool>,
    pub allow_unsupported_ymb: Option<String>,
    #[serde(default)]
    pub ignore_unknown_patches: bool,
    #[serde(default)]
    pub patches: BTreeMap<String, PatchCustomization>,
    #[serde(default = "obj")]
    pub variables: Value,
}

impl ModCustomization {
    pub fn patch_customization(&self, id: &str) -> Option<&PatchCustomization> {
        let wanted = paths::key(id);
        self.patches.get(id).or_else(|| {
            self.patches
                .iter()
                .find(|(k, _)| paths::key(k) == wanted)
                .map(|(_, v)| v)
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct ConfigPaths {
    pub game_dir: String,
    pub base_sources: Vec<String>,
    pub mods_dir: String,
    pub work_dir: String,
    pub cache_dir: String,
    pub backup_dir: String,
    pub lock_dir: String,
    pub journal_dir: String,
}

impl Default for ConfigPaths {
    fn default() -> Self {
        Self {
            game_dir: "..".into(),
            base_sources: vec!["base".into(), "base.zip".into()],
            mods_dir: "mods".into(),
            work_dir: ".ymb/build".into(),
            cache_dir: ".ymb/cache".into(),
            backup_dir: ".ymb/backups".into(),
            lock_dir: ".ymb/lock".into(),
            journal_dir: ".ymb/journal".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct CacheSettings {
    pub max_entries: usize,
    pub max_bytes: u64,
}

impl Default for CacheSettings {
    fn default() -> Self {
        Self {
            max_entries: 512,
            max_bytes: 1 << 30,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct GeneratorSettings {
    pub timeout_seconds: u64,
    pub cache_max_entries: usize,
    pub cache_max_bytes: u64,
}

impl Default for GeneratorSettings {
    fn default() -> Self {
        Self {
            timeout_seconds: 120,
            cache_max_entries: 4,
            cache_max_bytes: 256 << 20,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct MergeSettings {
    pub max_diff_work: u64,
    pub max_side_bytes: usize,
    pub max_combined_bytes: usize,
}

impl Default for MergeSettings {
    fn default() -> Self {
        Self {
            max_diff_work: 50_000_000,
            max_side_bytes: 4_000_000,
            max_combined_bytes: 6_000_000,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Settings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker_threads: Option<usize>,
    pub memory_budget_mib: usize,
    pub cache: CacheSettings,
    pub generator: GeneratorSettings,
    pub merge: MergeSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            worker_threads: None,
            memory_budget_mib: 512,
            cache: CacheSettings::default(),
            generator: GeneratorSettings::default(),
            merge: MergeSettings::default(),
        }
    }
}

impl Settings {
    pub fn parallel_limits(&self) -> parallel::Limits {
        let avail = parallel::Limits::default().threads;
        parallel::Limits {
            threads: self.worker_threads.unwrap_or(avail).min(avail).max(1),
            memory_bytes: self.memory_budget_mib.saturating_mul(1 << 20),
        }
    }

    pub fn diff_budget(&self) -> text::DiffBudget {
        text::DiffBudget {
            max_work: self.merge.max_diff_work,
            max_side_bytes: self.merge.max_side_bytes,
            max_combined_bytes: self.merge.max_combined_bytes,
        }
    }

    pub fn validate(&self, path: &Path) -> Result<()> {
        for (name, val) in [
            ("workerThreads", self.worker_threads.unwrap_or(1) as u64),
            ("memoryBudgetMib", self.memory_budget_mib as u64),
            ("cache.maxEntries", self.cache.max_entries as u64),
            ("cache.maxBytes", self.cache.max_bytes),
            ("generator.timeoutSeconds", self.generator.timeout_seconds),
            (
                "generator.cacheMaxEntries",
                self.generator.cache_max_entries as u64,
            ),
            ("generator.cacheMaxBytes", self.generator.cache_max_bytes),
            ("merge.maxDiffWork", self.merge.max_diff_work),
            ("merge.maxSideBytes", self.merge.max_side_bytes as u64),
            (
                "merge.maxCombinedBytes",
                self.merge.max_combined_bytes as u64,
            ),
        ] {
            if val == 0 {
                return Err(config_error(
                    path,
                    format!("settings.{name} must be a positive integer."),
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BuilderConfig {
    pub config_version: u32,
    #[serde(default)]
    pub paths: ConfigPaths,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub mods: BTreeMap<String, ModCustomization>,
    #[serde(default = "obj")]
    pub variables: Value,
}

impl Default for BuilderConfig {
    fn default() -> Self {
        Self {
            config_version: metadata::CONFIG_VERSION,
            paths: ConfigPaths::default(),
            settings: Settings::default(),
            mods: BTreeMap::new(),
            variables: obj(),
        }
    }
}

impl BuilderConfig {
    pub fn mod_customization(&self, id: &str) -> Option<&ModCustomization> {
        let wanted = paths::key(id);
        self.mods.get(id).or_else(|| {
            self.mods
                .iter()
                .find(|(k, _)| paths::key(k) == wanted)
                .map(|(_, v)| v)
        })
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Release {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub prerelease_url: Option<String>,
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub dependencies: Vec<Dependency>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Dependency {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prerelease_url: Option<String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ModConfig {
    pub config_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default)]
    pub ymb_version: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub priority: i64,
    #[serde(default)]
    pub allow_layering: bool,
    #[serde(default)]
    pub build_after: Vec<String>,
    #[serde(default)]
    pub localisation: Vec<LocalisationTarget>,
    #[serde(default)]
    pub generators: Vec<Generator>,
    #[serde(default)]
    pub temp_paths: Vec<TempPath>,
    #[serde(default)]
    pub release: Release,
    #[serde(default)]
    pub read_values: BTreeMap<String, ReadValue>,
    #[serde(default = "obj")]
    pub variables: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PatchConfig {
    pub config_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default = "prod_str")]
    pub scope: String,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub build_after: Vec<String>,
    #[serde(default)]
    pub targets: Vec<Target>,
    #[serde(default)]
    pub files: Vec<FileOperation>,
    #[serde(default)]
    pub localisation: Vec<LocalisationTarget>,
    #[serde(default)]
    pub generators: Vec<Generator>,
    #[serde(default)]
    pub temp_paths: Vec<TempPath>,
    #[serde(default)]
    pub read_values: BTreeMap<String, ReadValue>,
    #[serde(default = "obj")]
    pub variables: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ReadValue {
    pub file: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback_paths: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub file: String,
    pub operations: Vec<Value>,
    #[serde(default)]
    pub expect: Option<ReferenceExpectation>,
    #[serde(skip)]
    pub operation_lines: Vec<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceExpectation {
    pub referenced: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileSource {
    pub root: String,
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileExpectation {
    pub files: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileOperation {
    pub op: String,
    #[serde(default)]
    pub source: Option<FileSource>,
    #[serde(default)]
    pub destination: Option<String>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub expect: Option<FileExpectation>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum TempPath {
    Path(String),
    Config {
        path: String,
        #[serde(default)]
        protected: bool,
    },
}
impl TempPath {
    pub fn path(&self) -> &str {
        match self {
            Self::Path(p) | Self::Config { path: p, .. } => p,
        }
    }
    pub fn protected(&self) -> bool {
        matches!(
            self,
            Self::Config {
                protected: true,
                ..
            }
        )
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GeneratorRoot {
    #[default]
    Owner,
    Mod,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Generator {
    #[serde(default)]
    pub root: GeneratorRoot,
    pub id: String,
    #[serde(default)]
    pub executable: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub binary: Option<String>,
    #[serde(default)]
    pub entry: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub tests: Vec<GeneratorTest>,
}
impl Generator {
    pub fn entry(&self) -> &str {
        self.entry.as_deref().unwrap_or(&self.id)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum GeneratorTest {
    Id(String),
    Config {
        id: String,
        #[serde(default = "before_str")]
        when: String,
    },
}
impl GeneratorTest {
    pub fn id(&self) -> &str {
        match self {
            Self::Id(id) | Self::Config { id, .. } => id,
        }
    }
    pub fn when(&self) -> &str {
        match self {
            Self::Id(_) => "before",
            Self::Config { when, .. } => when,
        }
    }
}

// --- YAML Loading with Line Map ---

#[derive(Debug)]
pub struct YamlDoc {
    pub source: String,
    pub value: Value,
    pub lines: BTreeMap<Vec<String>, usize>,
}

pub fn load_yaml(path: &Path) -> Result<YamlDoc> {
    load_yaml_inner(path, LineMode::None)
}

pub fn parse_yaml_str(path: &Path, source: &str) -> Result<Value> {
    let docs = MarkedYaml::load_from_str(source).map_err(|e| {
        let mut diag = config_error(path, format!("YAML syntax error: {e}"));
        let char_idx = e.marker().index();
        let byte_idx = source
            .char_indices()
            .nth(char_idx)
            .map_or(source.len(), |(b, _)| b);
        diag = diag.located(source, byte_idx);
        diag
    })?;
    if docs.len() > 1 {
        return Err(config_error(
            path,
            "Configuration file must contain one YAML document.",
        ));
    }
    let mut lines = BTreeMap::new();
    let mut budget = 1_000_000usize;
    match docs.into_iter().next() {
        Some(doc) => yaml_to_json(
            &doc,
            &mut Vec::new(),
            &mut lines,
            LineMode::None,
            path,
            0,
            &mut budget,
        ),
        None => Ok(Value::Null),
    }
}

#[derive(Clone, Copy)]
enum LineMode {
    None,
    PatchOpsOnly,
    All,
}

fn load_yaml_inner(path: &Path, mode: LineMode) -> Result<YamlDoc> {
    let bytes = paths::read_limited(path, MAX_CONFIG_BYTES)?;
    let source = String::from_utf8(bytes)
        .map_err(|_| config_error(path, "Configuration file must be valid UTF-8."))?;
    let docs = MarkedYaml::load_from_str(&source).map_err(|e| {
        let mut diag = config_error(path, format!("YAML syntax error: {e}"));
        let char_idx = e.marker().index();
        let byte_idx = source
            .char_indices()
            .nth(char_idx)
            .map_or(source.len(), |(b, _)| b);
        diag = diag.located(&source, byte_idx);
        diag
    })?;
    if docs.len() > 1 {
        return Err(config_error(
            path,
            "Configuration file must contain one YAML document.",
        ));
    }
    let mut lines = BTreeMap::new();
    let mut budget = 1_000_000usize;
    let value = match docs.into_iter().next() {
        Some(doc) => yaml_to_json(
            &doc,
            &mut Vec::new(),
            &mut lines,
            mode,
            path,
            0,
            &mut budget,
        )?,
        None => Value::Object(Map::new()),
    };
    Ok(YamlDoc {
        source,
        value,
        lines,
    })
}

fn find_yaml_line(source: &str, path: &Path, segs: &[String]) -> Option<usize> {
    let docs = MarkedYaml::load_from_str(source).ok()?;
    let doc = docs.into_iter().next()?;
    let mut lines = BTreeMap::new();
    let mut budget = 1_000_000usize;
    yaml_to_json(
        &doc,
        &mut Vec::new(),
        &mut lines,
        LineMode::All,
        path,
        0,
        &mut budget,
    )
    .ok()?;
    lines.get(segs).copied()
}

fn yaml_to_json(
    node: &MarkedYaml<'_>,
    key_path: &mut Vec<String>,
    lines: &mut BTreeMap<Vec<String>, usize>,
    mode: LineMode,
    file: &Path,
    depth: usize,
    budget: &mut usize,
) -> Result<Value> {
    if depth > 128 {
        return Err(config_error(
            file,
            "YAML nesting depth exceeds limit (128).",
        ));
    }
    if *budget == 0 {
        return Err(config_error(file, "YAML node count exceeds limit."));
    }
    *budget -= 1;
    let record = match mode {
        LineMode::None => false,
        LineMode::All => true,
        LineMode::PatchOpsOnly => {
            key_path.len() == 4 && key_path[0] == "targets" && key_path[2] == "operations"
        }
    };
    if record {
        lines.insert(key_path.clone(), node.span.start.line());
    }
    let track_path = !matches!(mode, LineMode::None);
    Ok(match &node.data {
        YamlData::Representation(raw, style, tag) => {
            match YamlScalar::parse_from_cow_and_metadata(raw.clone(), *style, tag.as_ref()) {
                Some(YamlScalar::Null) => Value::Null,
                Some(YamlScalar::Boolean(b)) => Value::Bool(b),
                Some(YamlScalar::Integer(i)) => json!(i),
                Some(YamlScalar::FloatingPoint(f)) => {
                    let v = f.into_inner();
                    if !v.is_finite() {
                        return Err(config_error(
                            file,
                            "Non-finite YAML float is not supported.",
                        ));
                    }
                    json!(v)
                }
                Some(YamlScalar::String(s)) => Value::String(s.into_owned()),
                None => Value::String(raw.to_string()),
            }
        }
        YamlData::Value(scalar) => match scalar {
            YamlScalar::Null => Value::Null,
            YamlScalar::Boolean(b) => Value::Bool(*b),
            YamlScalar::Integer(i) => json!(i),
            YamlScalar::FloatingPoint(f) => {
                let v = f.into_inner();
                if !v.is_finite() {
                    return Err(config_error(
                        file,
                        "Non-finite YAML float is not supported.",
                    ));
                }
                json!(v)
            }
            YamlScalar::String(s) => Value::String(s.to_string()),
        },
        YamlData::Sequence(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (idx, item) in items.iter().enumerate() {
                if track_path {
                    key_path.push(idx.to_string());
                }
                out.push(yaml_to_json(
                    item,
                    key_path,
                    lines,
                    mode,
                    file,
                    depth + 1,
                    budget,
                )?);
                if track_path {
                    key_path.pop();
                }
            }
            Value::Array(out)
        }
        YamlData::Mapping(entries) => {
            let mut map = Map::with_capacity(entries.len());
            for (k, v) in entries {
                let key = match &k.data {
                    YamlData::Representation(s, _, _) => s.to_string(),
                    YamlData::Value(YamlScalar::String(s)) => s.to_string(),
                    YamlData::Value(YamlScalar::Integer(i)) => i.to_string(),
                    YamlData::Value(YamlScalar::Boolean(b)) => b.to_string(),
                    _ => {
                        return Err(config_error(
                            file,
                            "YAML mapping keys must be scalar strings.",
                        ));
                    }
                };
                if map.contains_key(&key) {
                    return Err(config_error(file, format!("Duplicate YAML key '{key}'.")));
                }
                if track_path {
                    key_path.push(key.clone());
                }
                let val = yaml_to_json(v, key_path, lines, mode, file, depth + 1, budget)?;
                if track_path {
                    key_path.pop();
                }
                map.insert(key, val);
            }
            Value::Object(map)
        }
        YamlData::Alias(_) => {
            return Err(config_error(
                file,
                "YAML anchors and aliases are not supported in YMB configuration files.",
            ));
        }
        YamlData::BadValue => {
            return Err(config_error(file, "Invalid YAML value."));
        }
        _ => Value::Null,
    })
}

fn deserialize_doc<T: DeserializeOwned>(value: &Value, doc: &YamlDoc, path: &Path) -> Result<T> {
    serde_path_to_error::deserialize(value).map_err(|e| {
        let mut diag = config_error(
            path,
            format!("Invalid configuration at {}: {}", e.path(), e.inner()),
        );
        let segs: Vec<String> = e
            .path()
            .iter()
            .filter_map(|seg| match seg {
                serde_path_to_error::Segment::Map { key } => Some(key.clone()),
                serde_path_to_error::Segment::Seq { index } => Some(index.to_string()),
                _ => None,
            })
            .collect();
        let line = doc
            .lines
            .get(&segs)
            .copied()
            .or_else(|| find_yaml_line(&doc.source, path, &segs));
        if let Some(line) = line {
            let byte = doc
                .source
                .split_inclusive('\n')
                .take(line.saturating_sub(1))
                .map(str::len)
                .sum();
            diag = diag.located(&doc.source, byte);
        }
        diag
    })
}

fn check_version(val: &Value, path: &Path) -> Result<()> {
    let ver = val.get("configVersion").and_then(Value::as_u64);
    if ver == Some(metadata::CONFIG_VERSION as u64) {
        return Ok(());
    }
    if val.get("configVersion").is_none()
        && let Some(old_ver) = val.get("version").and_then(Value::as_u64)
    {
        return Err(config_error(
            path,
            format!(
                "Missing 'configVersion' (found legacy 'version: {old_ver}'). Config schema v{} requires 'configVersion: {}'.",
                metadata::CONFIG_VERSION,
                metadata::CONFIG_VERSION
            ),
        ));
    }
    Err(config_error(
        path,
        format!(
            "Unsupported configVersion {:?} (expected configVersion: {}).",
            ver,
            metadata::CONFIG_VERSION
        ),
    ))
}

fn key_expr(prefix: &str, key: &str) -> String {
    format!("{prefix}[{}]", serde_json::to_string(key).unwrap())
}

fn resolve_builder_value<'a>(
    merged: &mut Value,
    section_owner: impl Fn(&str) -> &'a Path,
) -> Result<()> {
    let Some(root) = merged.as_object() else {
        return Ok(());
    };
    let ws_vars = match root.get("variables") {
        Some(v) if v.is_object() => {
            check_reserved_vars(v, section_owner("variables"))?;
            v.clone()
        }
        Some(_) => {
            return Err(config_error(
                section_owner("variables"),
                "variables must be a YAML mapping.",
            ));
        }
        None => obj(),
    };

    let mut config_ymb = serde_json::to_value(BuilderConfig::default()).unwrap();
    merge_ci_mods(&mut config_ymb, merged);

    // Resolve workspace-level `paths` and `settings`.
    let mut env = ws_vars.clone();
    templates::merge(
        &mut env,
        &json!({
            "ymb": { "version": metadata::VERSION },
            "config": { "ymb": config_ymb },
        }),
    );
    let mut resolver = templates::Resolver::with_literals(&env, HashSet::from(["ymb".into()]));
    let resolved_paths = if merged.get("paths").is_some() {
        Some(
            resolver
                .resolve_path(&["config".into(), "ymb".into(), "paths".into()])
                .map_err(|e| e.at(section_owner("paths")))?,
        )
    } else {
        None
    };
    let resolved_settings = if merged.get("settings").is_some() {
        Some(
            resolver
                .resolve_path(&["config".into(), "ymb".into(), "settings".into()])
                .map_err(|e| e.at(section_owner("settings")))?,
        )
    } else {
        None
    };

    if let Some(p) = resolved_paths {
        merged["paths"] = p;
    }
    if let Some(s) = resolved_settings {
        merged["settings"] = s;
    }

    // Resolve `mods.<id>` non-variable fields and `mods.<id>.patches.<pid>` non-variable fields.
    let mods_owner = section_owner("mods");
    let Some(raw_mods) = merged.get("mods").and_then(Value::as_object).cloned() else {
        return Ok(());
    };
    let mut resolved_mods = Map::with_capacity(raw_mods.len());
    for (mod_id, mod_val) in raw_mods {
        let Some(mod_obj) = mod_val.as_object() else {
            resolved_mods.insert(mod_id, mod_val);
            continue;
        };
        let mod_vars = match mod_obj.get("variables") {
            Some(v) if v.is_object() => {
                check_reserved_vars(v, mods_owner)?;
                v.clone()
            }
            Some(_) => {
                return Err(config_error(
                    mods_owner,
                    format!("mods.{mod_id}.variables must be a YAML mapping."),
                ));
            }
            None => obj(),
        };
        let mut base_mod_vars = ws_vars.clone();
        templates::merge(&mut base_mod_vars, &mod_vars);
        check_reserved_vars(&base_mod_vars, mods_owner)?;

        let mut mod_env = base_mod_vars.clone();
        templates::merge(
            &mut mod_env,
            &json!({
                "ymb": { "version": metadata::VERSION },
                "config": { "ymb": merged },
            }),
        );
        let mut mod_resolver =
            templates::Resolver::with_literals(&mod_env, HashSet::from(["ymb".into()]));
        let mut next_mod = Map::with_capacity(mod_obj.len());
        for (k, v) in mod_obj {
            if k == "variables" {
                next_mod.insert(k.clone(), v.clone());
            } else if k == "patches" {
                if let Some(patches_map) = v.as_object() {
                    let mut next_patches = Map::with_capacity(patches_map.len());
                    for (pid, pval) in patches_map {
                        let Some(pobj) = pval.as_object() else {
                            next_patches.insert(pid.clone(), pval.clone());
                            continue;
                        };
                        let pvars = match pobj.get("variables") {
                            Some(pv) if pv.is_object() => {
                                check_reserved_vars(pv, mods_owner)?;
                                pv.clone()
                            }
                            Some(_) => {
                                return Err(config_error(
                                    mods_owner,
                                    format!(
                                        "mods.{mod_id}.patches.{pid}.variables must be a YAML mapping."
                                    ),
                                ));
                            }
                            None => obj(),
                        };
                        let mut p_env = base_mod_vars.clone();
                        templates::merge(&mut p_env, &pvars);
                        check_reserved_vars(&p_env, mods_owner)?;
                        templates::merge(
                            &mut p_env,
                            &json!({
                                "ymb": { "version": metadata::VERSION },
                                "config": { "ymb": merged },
                            }),
                        );
                        let mut p_resolver = templates::Resolver::with_literals(
                            &p_env,
                            HashSet::from(["ymb".into()]),
                        );
                        let mut next_patch = Map::with_capacity(pobj.len());
                        for (pk, pv) in pobj {
                            if pk == "variables" {
                                next_patch.insert(pk.clone(), pv.clone());
                            } else {
                                let resolved = p_resolver
                                    .resolve_path(&[
                                        "config".into(),
                                        "ymb".into(),
                                        "mods".into(),
                                        mod_id.clone(),
                                        "patches".into(),
                                        pid.clone(),
                                        pk.clone(),
                                    ])
                                    .map_err(|e| e.at(mods_owner))?;
                                next_patch.insert(pk.clone(), resolved);
                            }
                        }
                        next_patches.insert(pid.clone(), Value::Object(next_patch));
                    }
                    next_mod.insert(k.clone(), Value::Object(next_patches));
                } else {
                    next_mod.insert(k.clone(), v.clone());
                }
            } else {
                let resolved = mod_resolver
                    .resolve_path(&[
                        "config".into(),
                        "ymb".into(),
                        "mods".into(),
                        mod_id.clone(),
                        k.clone(),
                    ])
                    .map_err(|e| e.at(mods_owner))?;
                next_mod.insert(k.clone(), resolved);
            }
        }
        resolved_mods.insert(mod_id, Value::Object(next_mod));
    }
    merged["mods"] = Value::Object(resolved_mods);
    Ok(())
}

// --- Runtime Context & Project Discovery ---

#[derive(Clone, Debug)]
pub struct Context {
    pub root: PathBuf,
    pub config_path: PathBuf,
    pub config: BuilderConfig,
    pub game: PathBuf,
    pub(crate) bases: crate::base::BaseSources,
    pub mods: PathBuf,
    pub work: PathBuf,
    pub output: PathBuf,
    pub cache: PathBuf,
    pub conflicts: PathBuf,
    pub backups: PathBuf,
    pub lock: PathBuf,
    pub journal: PathBuf,
}

impl Context {
    pub fn resolve(explicit_root: Option<&Path>) -> Result<Self> {
        let root = match explicit_root {
            Some(p) => paths::canonical_missing(p)?,
            None => detect_root()?,
        };
        let config_path = root.join(layout::CONFIG);
        let local_path = root.join(layout::LOCAL_CONFIG);

        let mut merged = if config_path.is_file() {
            paths::assert_no_links(&root, &config_path)?;
            let doc = load_yaml(&config_path)?;
            check_version(&doc.value, &config_path)?;
            doc.value
        } else {
            serde_json::to_value(BuilderConfig::default()).unwrap()
        };

        let active_local = local_path.is_file().then_some(local_path);
        let mut local_val = None;
        if let Some(lp) = &active_local {
            paths::assert_no_links(&root, lp)?;
            let doc = load_yaml(lp)?;
            check_version(&doc.value, lp)?;
            merge_ci_mods(&mut merged, &doc.value);
            local_val = Some(doc.value);
        }
        let section_owner = |key: &str| -> &Path {
            if let (Some(lp), Some(lv)) = (&active_local, &local_val)
                && lv.get(key).is_some()
            {
                lp.as_path()
            } else {
                config_path.as_path()
            }
        };
        resolve_builder_value(&mut merged, section_owner)?;
        let config: BuilderConfig = serde_path_to_error::deserialize(&merged).map_err(|e| {
            let top = e.path().iter().find_map(|s| match s {
                serde_path_to_error::Segment::Map { key } => Some(key.as_str()),
                _ => None,
            });
            let owner = top.map_or(
                active_local.as_deref().unwrap_or(&config_path),
                section_owner,
            );
            config_error(owner, format!("{}: {}", e.path(), e.inner()))
        })?;
        config.settings.validate(section_owner("settings"))?;
        if !config.variables.is_object() {
            return Err(config_error(
                section_owner("variables"),
                "variables must be a YAML mapping.",
            ));
        }
        check_reserved_vars(&config.variables, section_owner("variables"))?;
        let mods_owner = section_owner("mods");
        check_ci_unique_keys(&config.mods, mods_owner, "mods")?;
        for (mod_id, custom) in &config.mods {
            if !custom.variables.is_object() {
                return Err(config_error(
                    mods_owner,
                    format!("mods.{mod_id}.variables must be a YAML mapping."),
                ));
            }
            check_reserved_vars(&custom.variables, mods_owner)?;
            check_ci_unique_keys(
                &custom.patches,
                mods_owner,
                &format!("mods.{mod_id}.patches"),
            )?;
            for (pid, pcustom) in &custom.patches {
                if !pcustom.variables.is_object() {
                    return Err(config_error(
                        mods_owner,
                        format!("mods.{mod_id}.patches.{pid}.variables must be a YAML mapping."),
                    ));
                }
                check_reserved_vars(&pcustom.variables, mods_owner)?;
            }
        }

        let paths_owner = section_owner("paths");
        let resolve_dir = |name: &str, raw: &str| -> Result<PathBuf> {
            let invalid =
                || config_error(paths_owner, t!(cli_root_invalid, name = name, path = raw));
            if raw.trim().is_empty() {
                return Err(invalid());
            }
            let path = paths::canonical_missing(&root.join(raw))?;
            if path.parent().is_none()
                || (path.try_exists().map_err(|e| Diagnostic::io(&path, e))? && !path.is_dir())
            {
                return Err(invalid());
            }
            Ok(path)
        };
        let game = resolve_dir("gameDir", &config.paths.game_dir)?;
        let bases = crate::base::BaseSources::new(&game, &config.paths.base_sources)?;
        let mods = resolve_dir("modsDir", &config.paths.mods_dir)?;
        let work = resolve_dir("workDir", &config.paths.work_dir)?;
        let cache = resolve_dir("cacheDir", &config.paths.cache_dir)?;
        let backups = resolve_dir("backupDir", &config.paths.backup_dir)?;
        let lock = resolve_dir("lockDir", &config.paths.lock_dir)?;
        let journal = resolve_dir("journalDir", &config.paths.journal_dir)?;
        let output = work.join("output");
        let conflicts = work.join("conflicts");
        let context = Self {
            root,
            config_path: active_local.unwrap_or(config_path),
            config,
            game,
            bases,
            mods,
            work,
            output,
            cache,
            conflicts,
            backups,
            lock,
            journal,
        };
        context.validate_roots()?;
        Ok(context)
    }

    fn validate_roots(&self) -> Result<()> {
        let meta = paths::resolve(&self.root, ".ymb")?;
        if paths::strip_prefix(&meta, &self.cache).is_none_or(|rel| rel.as_os_str().is_empty()) {
            return Err(config_error(&self.config_path, t!(cli_root_cache)));
        }
        let roots = [
            ("modsDir", &self.mods),
            ("workDir", &self.work),
            ("cacheDir", &self.cache),
            ("backupDir", &self.backups),
            ("lockDir", &self.lock),
            ("journalDir", &self.journal),
        ];
        // Canonicalize once per protected path, including not-yet-created
        // directories. Clean can remove an entire configured subtree.
        let reserved = [
            layout::CONFIG,
            layout::LOCAL_CONFIG,
            "dist",
            ".ymb/dist-stage",
            ".ymb/dist.previous",
            ".ymb/dist.lock",
            ".ymb/target",
            ".ymb/dev-target",
            ".ymb/stale",
            ".ymb/generators",
            ".ymb/sessions",
            ".ymb/releases",
            ".ymb/rust",
        ]
        .into_iter()
        .map(|p| self.root.join(p))
        .chain(["GameData", "CommonData", "base"].map(|p| self.game.join(p)))
        .chain(self.bases.paths().map(Path::to_path_buf))
        .map(|p| paths::canonical_missing(&p))
        .collect::<Result<Vec<_>>>()?;
        let authored = [
            ".git",
            ".github",
            ".cargo",
            ".agents",
            "src",
            "sdk",
            "resources",
            "locales",
            "docs",
            "licenses",
        ]
        .into_iter()
        .map(|p| paths::canonical_missing(&self.root.join(p)))
        .collect::<Result<Vec<_>>>()?;
        let overlaps = |a: &Path, b: &Path| {
            paths::strip_prefix(a, b).is_some() || paths::strip_prefix(b, a).is_some()
        };
        for (idx, &(name, path)) in roots.iter().enumerate() {
            // modsDir may point to an authored examples directory.
            let mut protected = reserved
                .iter()
                .chain(authored.iter().filter(|_| name != "modsDir"));
            if let Some(other) = protected.find(|other| overlaps(path, other)) {
                return Err(config_error(
                    &self.config_path,
                    t!(
                        cli_root_protected,
                        name = name,
                        path = paths::display(other)
                    ),
                ));
            }
            for &(other, next) in &roots[idx + 1..] {
                if overlaps(path, next) {
                    return Err(config_error(
                        &self.config_path,
                        t!(cli_roots_overlap, first = name, second = other),
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn target(&self, relative: &str) -> Result<PathBuf> {
        let rel = paths::game_relative(relative)?;
        paths::resolve(&self.game, &rel)
    }

    pub fn builder_info(&self) -> ymb_sdk::protocol::BuilderInfo {
        ymb_sdk::protocol::BuilderInfo {
            root_dir: self.root.clone(),
            config_path: self.config_path.clone(),
            version: metadata::VERSION.into(),
            game_dir: self.game.clone(),
            game_data_dir: self.game.join("GameData"),
            common_data_dir: self.game.join("CommonData"),
            mods_dir: self.mods.clone(),
            work_dir: self.work.clone(),
            output_dir: self.output.clone(),
            cache_dir: self.cache.clone(),
            conflicts_dir: self.conflicts.clone(),
            backup_dir: self.backups.clone(),
            lock_dir: self.lock.clone(),
            journal_dir: self.journal.clone(),
        }
    }
}

fn detect_root() -> Result<PathBuf> {
    let is_root = |p: &Path| {
        p.join(layout::CONFIG).is_file()
            || p.join(layout::LOCAL_CONFIG).is_file()
            || p.join("release-manifest.json").is_file()
    };
    let exe = std::env::current_exe().ok();
    // Portable installs keep YMB.exe directly inside the workspace root.
    if let Some(parent) = exe.as_deref().and_then(Path::parent)
        && is_root(parent)
    {
        return paths::canonical_missing(parent);
    }
    let cwd = std::env::current_dir().map_err(|e| Diagnostic::io(Path::new("."), e))?;
    if let Some(found) = cwd.ancestors().find(|p| is_root(p)) {
        return paths::canonical_missing(found);
    }
    if is_root(&cwd.join("YMB")) {
        return paths::canonical_missing(&cwd.join("YMB"));
    }
    if let Some(found) = exe
        .as_deref()
        .and_then(|e| e.ancestors().skip(2).find(|p| is_root(p)))
    {
        return paths::canonical_missing(found);
    }
    paths::canonical_missing(&cwd)
}

fn merge_ci_section(
    base: &mut Value,
    overlay: &Value,
    section: &str,
    merge_child: fn(&mut Value, &Value),
) {
    let (Some(b), Some(o)) = (base.as_object_mut(), overlay.as_object()) else {
        *base = overlay.clone();
        return;
    };
    for (k, v) in o {
        if k == section
            && let (Some(bm), Some(om)) = (
                b.get_mut(section).and_then(Value::as_object_mut),
                v.as_object(),
            )
        {
            for (mk, mv) in om {
                let existing = bm
                    .keys()
                    .find(|ek| paths::key(ek) == paths::key(mk))
                    .cloned();
                if let Some(ek) = existing {
                    merge_child(bm.get_mut(&ek).unwrap(), mv);
                } else {
                    bm.insert(mk.clone(), mv.clone());
                }
            }
        } else if let Some(prev) = b.get_mut(k) {
            templates::merge(prev, v);
        } else {
            b.insert(k.clone(), v.clone());
        }
    }
}

fn merge_ci_mods(base: &mut Value, overlay: &Value) {
    merge_ci_section(base, overlay, "mods", |b, o| {
        merge_ci_section(b, o, "patches", templates::merge);
    });
}

fn check_ci_unique_keys<V>(map: &BTreeMap<String, V>, path: &Path, label: &str) -> Result<()> {
    let mut seen = HashSet::new();
    for k in map.keys() {
        if !seen.insert(paths::key(k)) {
            return Err(config_error(
                path,
                format!("Duplicate case-insensitive key '{k}' in {label}."),
            ));
        }
    }
    Ok(())
}

// --- Project & Patch Discovery (supports BOTH flat *.patch.yaml AND nested **/patch.yaml) ---

#[derive(Clone, Debug)]
pub struct Patch {
    pub config: PatchConfig,
    pub root: PathBuf,
    pub config_path: PathBuf,
}

#[derive(Clone, Debug)]
pub struct ModProject {
    pub config: ModConfig,
    pub root: PathBuf,
    pub config_root: PathBuf,
    pub config_path: PathBuf,
    pub patches: Vec<Patch>,
}

impl ModProject {
    /// Resolve code ownership consistently for manifest sync and release staging.
    pub fn generators(&self) -> impl Iterator<Item = (&Path, &Generator)> {
        let root = self.config_root.as_path();
        self.config
            .generators
            .iter()
            .map(move |g| (root, g))
            .chain(self.patches.iter().flat_map(move |p| {
                p.config.generators.iter().map(move |g| {
                    let dir = match g.root {
                        GeneratorRoot::Owner => p.root.as_path(),
                        GeneratorRoot::Mod => root,
                    };
                    (dir, g)
                })
            }))
    }

    pub fn generator_metadata(&self) -> ModMetadata {
        self.generator_metadata_at(&self.root, &self.config_root)
    }

    pub fn generator_metadata_at(&self, mod_root: &Path, config_root: &Path) -> ModMetadata {
        let repository = self.config.repository.clone().or_else(|| {
            self.config
                .release
                .url
                .as_deref()
                .and_then(crate::compiler::derive_github_repository)
        });
        let description =
            (!self.config.description.trim().is_empty()).then(|| self.config.description.clone());
        let license_file =
            crate::compiler::find_license_file(mod_root, config_root, &self.config.release.include);
        ModMetadata {
            id: self.config.id.clone(),
            version: if self.config.version.is_empty() {
                "0.1.0".into()
            } else {
                self.config.version.clone()
            },
            description,
            repository,
            license_file,
            config_root: Some(config_root.to_owned()),
        }
    }
}

pub fn is_patch_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == layout::PATCH_CONFIG || n.ends_with(".patch.yaml"))
}

fn mod_folder_name(context: Option<&Context>) -> String {
    context
        .and_then(|c| c.game.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn load_resolved_mod_config(path: &Path, context: Option<&Context>) -> Result<ModConfig> {
    let doc = load_yaml_inner(path, LineMode::None)?;
    check_version(&doc.value, path)?;
    let raw_obj = doc
        .value
        .as_object()
        .ok_or_else(|| config_error(path, "Mod configuration must be a YAML mapping."))?;
    let id = raw_obj
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| config_error(path, "Invalid configuration at id: expected a string."))?;
    paths::identifier(id).map_err(|e| e.at(path))?;

    let raw_vars = match raw_obj.get("variables") {
        Some(v) if v.is_object() => {
            check_reserved_vars(v, path)?;
            v.clone()
        }
        Some(_) => return Err(config_error(path, "variables must be a YAML mapping.")),
        None => obj(),
    };
    if let Some(rv) = raw_obj.get("readValues") {
        if !rv.is_object() {
            return Err(config_error(path, "readValues must be a YAML mapping."));
        }
        check_reserved_vars(rv, path)?;
    }

    let mut env = obj();
    templates::merge(&mut env, &raw_vars);
    if let Some(ctx) = context {
        templates::merge(&mut env, &ctx.config.variables);
        if let Some(custom) = ctx.config.mod_customization(id) {
            templates::merge(&mut env, &custom.variables);
        }
    }
    check_reserved_vars(&env, path)?;

    let config_root = path.parent().unwrap_or_else(|| Path::new("."));
    let data_dir = storage::data_dir(config_root)
        .map(|p| paths::display(&p))
        .unwrap_or_default();
    let session_dir = match context {
        Some(ctx) => paths::display(storage::session_dir(&ctx.root, id)?),
        None => String::new(),
    };
    let field_ref = |key: &str| -> Value {
        match raw_obj.get(key) {
            Some(v) if !v.is_null() => {
                Value::String(format!("${{{}}}", key_expr("config.mod", key)))
            }
            _ => Value::String(String::new()),
        }
    };
    let builder_val = context
        .map(|c| serde_json::to_value(&c.config).unwrap())
        .unwrap_or_else(|| serde_json::to_value(BuilderConfig::default()).unwrap());
    templates::merge(
        &mut env,
        &json!({
            "ymb": { "version": metadata::VERSION },
            "mod": {
                "id": id,
                "name": field_ref("name"),
                "version": field_ref("version"),
                "description": field_ref("description"),
                "repository": field_ref("repository"),
                "folder": mod_folder_name(context),
                "dataDir": data_dir,
                "sessionDir": session_dir,
            },
            "patch": {
                "id": "",
                "name": "",
                "description": "",
            },
            "config": {
                "ymb": builder_val,
                "mod": doc.value,
                "patch": Value::Null,
            },
        }),
    );

    let mut resolver = templates::Resolver::with_literals(
        &env,
        HashSet::from([
            "ymb".into(),
            "mod.id".into(),
            "mod.folder".into(),
            "mod.dataDir".into(),
            "mod.sessionDir".into(),
            "patch".into(),
            "config.ymb".into(),
        ]),
    );
    let mut resolved = Map::with_capacity(raw_obj.len());
    for (k, v) in raw_obj {
        if matches!(
            k.as_str(),
            "configVersion" | "id" | "variables" | "readValues" | "localisation"
        ) {
            resolved.insert(k.clone(), v.clone());
        } else {
            let val = resolver
                .resolve_path(&["config".into(), "mod".into(), k.clone()])
                .map_err(|e| e.at(path))?;
            resolved.insert(k.clone(), val);
        }
    }

    let cfg: ModConfig = deserialize_doc(&Value::Object(resolved), &doc, path)?;
    validate_release(&cfg, path)?;
    check_common(&cfg.id, &cfg.name, &cfg.variables, &cfg.generators, path)?;
    Ok(cfg)
}

fn load_resolved_patch_config(
    path: &Path,
    context: &Context,
    mod_cfg: &ModConfig,
    mod_config_root: &Path,
    builder_val: &Value,
    mod_val: &Value,
) -> Result<(PatchConfig, YamlDoc)> {
    let doc = load_yaml_inner(path, LineMode::PatchOpsOnly)?;
    check_version(&doc.value, path)?;
    let raw_obj = doc
        .value
        .as_object()
        .ok_or_else(|| config_error(path, "Patch configuration must be a YAML mapping."))?;
    let id = raw_obj
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| config_error(path, "Invalid configuration at id: expected a string."))?;
    paths::identifier(id).map_err(|e| e.at(path))?;

    let raw_vars = match raw_obj.get("variables") {
        Some(v) if v.is_object() => {
            check_reserved_vars(v, path)?;
            v.clone()
        }
        Some(_) => return Err(config_error(path, "variables must be a YAML mapping.")),
        None => obj(),
    };
    if let Some(rv) = raw_obj.get("readValues") {
        if !rv.is_object() {
            return Err(config_error(path, "readValues must be a YAML mapping."));
        }
        check_reserved_vars(rv, path)?;
    }

    let mut env = obj();
    templates::merge(&mut env, &mod_cfg.variables);
    templates::merge(&mut env, &raw_vars);
    templates::merge(&mut env, &context.config.variables);
    if let Some(custom) = context.config.mod_customization(&mod_cfg.id) {
        templates::merge(&mut env, &custom.variables);
        if let Some(pc) = custom.patch_customization(id) {
            templates::merge(&mut env, &pc.variables);
        }
    }
    check_reserved_vars(&env, path)?;

    let data_dir = paths::display(storage::data_dir(mod_config_root)?);
    let session_dir = paths::display(storage::session_dir(&context.root, &mod_cfg.id)?);
    let field_ref = |key: &str| -> Value {
        match raw_obj.get(key) {
            Some(v) if !v.is_null() => {
                Value::String(format!("${{{}}}", key_expr("config.patch", key)))
            }
            _ => Value::String(String::new()),
        }
    };
    templates::merge(
        &mut env,
        &json!({
            "ymb": { "version": metadata::VERSION },
            "mod": {
                "id": mod_cfg.id,
                "name": mod_cfg.name,
                "version": mod_cfg.version,
                "description": mod_cfg.description,
                "repository": mod_cfg.repository.as_deref().unwrap_or(""),
                "folder": mod_folder_name(Some(context)),
                "dataDir": data_dir,
                "sessionDir": session_dir,
            },
            "patch": {
                "id": id,
                "name": field_ref("name"),
                "description": field_ref("description"),
            },
            "config": {
                "ymb": builder_val,
                "mod": mod_val,
                "patch": doc.value,
            },
        }),
    );

    let mut resolver = templates::Resolver::with_literals(
        &env,
        HashSet::from([
            "ymb".into(),
            "mod".into(),
            "patch.id".into(),
            "config.ymb".into(),
            "config.mod".into(),
        ]),
    );
    let mut resolved = Map::with_capacity(raw_obj.len());
    for (k, v) in raw_obj {
        if matches!(
            k.as_str(),
            "configVersion"
                | "id"
                | "targets"
                | "files"
                | "localisation"
                | "readValues"
                | "variables"
        ) {
            resolved.insert(k.clone(), v.clone());
        } else {
            let val = resolver
                .resolve_path(&["config".into(), "patch".into(), k.clone()])
                .map_err(|e| e.at(path))?;
            resolved.insert(k.clone(), val);
        }
    }

    let patch: PatchConfig = deserialize_doc(&Value::Object(resolved), &doc, path)?;
    Ok((patch, doc))
}

pub fn discover(context: &Context) -> Result<Vec<ModProject>> {
    let mut projects = Vec::new();
    let mut errors = Vec::new();
    let mut ids = BTreeMap::new();
    if !context
        .mods
        .try_exists()
        .map_err(|e| Diagnostic::io(&context.mods, e))?
    {
        return Ok(projects);
    }
    let builder_val = serde_json::to_value(&context.config).unwrap();
    for entry in fs::read_dir(&context.mods).map_err(|e| Diagnostic::io(&context.mods, e))? {
        let entry = entry.map_err(|e| Diagnostic::io(&context.mods, e))?;
        if !entry
            .file_type()
            .map_err(|e| Diagnostic::io(&entry.path(), e))?
            .is_dir()
        {
            continue;
        }
        let root = entry.path();
        let config_root = root.join("config");
        let config_path = config_root.join(layout::MOD_CONFIG);
        if !config_path.is_file() {
            continue;
        }
        let res = (|| -> Result<ModProject> {
            paths::assert_no_links(&context.mods, &config_path)?;
            let mut cfg = load_resolved_mod_config(&config_path, Some(context))?;
            if let Some(req) = &cfg.ymb_version {
                check_requirement(
                    req,
                    &config_path,
                    context
                        .config
                        .mod_customization(&cfg.id)
                        .and_then(|c| c.allow_unsupported_ymb.as_deref()),
                )?;
            }
            if let Some(custom) = context.config.mod_customization(&cfg.id) {
                if let Some(v) = custom.enabled {
                    cfg.enabled = v;
                }
                if let Some(v) = custom.priority {
                    cfg.priority = v;
                }
                if let Some(v) = custom.allow_layering {
                    cfg.allow_layering = v;
                }
            }
            paths::assert_no_links(&root, &config_root.join("replace"))?;
            let mod_val = serde_json::to_value(&cfg).unwrap();
            let patch_root = config_root.join("patch");
            let mut patches = Vec::new();
            let mut patch_ids = HashSet::new();
            for path in paths::walk(&patch_root, true)?
                .into_iter()
                .filter(|p| is_patch_file(p))
            {
                let (mut patch, doc) = load_resolved_patch_config(
                    &path,
                    context,
                    &cfg,
                    &config_root,
                    &builder_val,
                    &mod_val,
                )?;
                check_common(
                    &patch.id,
                    &patch.name,
                    &patch.variables,
                    &patch.generators,
                    &path,
                )?;
                if !patch_ids.insert(paths::key(&patch.id)) {
                    return Err(config_error(
                        &path,
                        format!("Duplicate patch id '{}'.", patch.id),
                    ));
                }
                if !matches!(patch.scope.as_str(), "prod" | "dev") {
                    return Err(config_error(&path, "Patch scope must be 'prod' or 'dev'."));
                }
                if patch.targets.is_empty()
                    && patch.files.is_empty()
                    && patch.generators.is_empty()
                    && patch.localisation.is_empty()
                {
                    return Err(config_error(
                        &path,
                        "A patch needs targets, files, localisation, or generators.",
                    ));
                }
                if patch.optional && patch.targets.is_empty() && patch.files.is_empty() {
                    return Err(config_error(
                        &path,
                        "optional patches require NDF targets or file operations.",
                    ));
                }
                for (ti, target) in patch.targets.iter_mut().enumerate() {
                    if target.file.trim().is_empty() || target.operations.is_empty() {
                        return Err(config_error(
                            &path,
                            "A target needs a non-empty file and operations list.",
                        ));
                    }
                    target.operation_lines = (0..target.operations.len())
                        .map(|oi| {
                            doc.lines
                                .get(&vec![
                                    "targets".into(),
                                    ti.to_string(),
                                    "operations".into(),
                                    oi.to_string(),
                                ])
                                .copied()
                                .unwrap_or(1)
                        })
                        .collect();
                }
                for file_op in &patch.files {
                    check_file_op(file_op, &path)?;
                }
                if let Some(enabled) = context
                    .config
                    .mod_customization(&cfg.id)
                    .and_then(|c| c.patch_customization(&patch.id))
                    .and_then(|c| c.enabled)
                {
                    patch.enabled = enabled;
                }
                patches.push(Patch {
                    config: patch,
                    root: path.parent().unwrap().to_owned(),
                    config_path: path,
                });
            }
            patches.sort_by(|a, b| a.config.id.cmp(&b.config.id));
            if let Some(custom) = context.config.mod_customization(&cfg.id) {
                for id in custom.patches.keys() {
                    if !custom.ignore_unknown_patches
                        && !patches
                            .iter()
                            .any(|p| paths::key(&p.config.id) == paths::key(id))
                    {
                        return Err(config_error(
                            &context.config_path,
                            format!("Customization names unknown patch '{id}'."),
                        ));
                    }
                }
            }
            Ok(ModProject {
                config: cfg,
                root,
                config_root,
                config_path,
                patches,
            })
        })();
        match res {
            Ok(proj) => {
                let k = paths::key(&proj.config.id);
                if let Some(prev) = ids.insert(k, proj.config_path.clone()) {
                    errors.push(*config_error(
                        &proj.config_path,
                        format!(
                            "Project id '{}' is already used by {}.",
                            proj.config.id,
                            paths::display(&prev)
                        ),
                    ));
                } else {
                    projects.push(proj);
                }
            }
            Err(err) => errors.push(*err),
        }
    }
    for id in context.config.mods.keys() {
        if !projects
            .iter()
            .any(|p| paths::key(&p.config.id) == paths::key(id))
        {
            errors.push(*config_error(
                &context.config_path,
                format!("Customization names unknown project '{id}'."),
            ));
        }
    }
    if let Some(err) = Diagnostic::group(errors) {
        return Err(err);
    }
    projects.sort_by(|a, b| a.config.id.cmp(&b.config.id));
    Ok(projects)
}

fn validate_release(cfg: &ModConfig, path: &Path) -> Result<()> {
    if !cfg.version.is_empty() {
        Version::parse(&cfg.version)
            .map_err(|e| config_error(path, format!("Invalid version: {e}")))?;
    }
    if cfg.release.prerelease_url.is_some() && cfg.release.url.is_none() {
        return Err(config_error(
            path,
            "release.prereleaseUrl requires release.url to be set.",
        ));
    }
    for (label, url) in [
        ("release.url", cfg.release.url.as_deref()),
        (
            "release.prereleaseUrl",
            cfg.release.prerelease_url.as_deref(),
        ),
    ] {
        if let Some(u) = url {
            validate_archive_url(u, label, path)?;
        }
    }
    let mut dep_names = HashSet::new();
    for dep in &cfg.release.dependencies {
        validate_archive_url(&dep.url, "release.dependencies[].url", path)?;
        let dn = paths::key(download_name(&dep.url)?);
        if !dep_names.insert(dn) {
            return Err(config_error(
                path,
                format!("Duplicate dependency download name for '{}'.", dep.url),
            ));
        }
        if let Some(u) = &dep.prerelease_url {
            validate_archive_url(u, "release.dependencies[].prereleaseUrl", path)?;
        }
    }
    Ok(())
}

pub fn download_name(url: &str) -> Result<&str> {
    let without_query = url.split(['?', '#']).next().unwrap_or("");
    let file = without_query.rsplit('/').next().unwrap_or("");
    let name = file
        .strip_suffix("-config.zip")
        .or_else(|| file.strip_suffix(".zip"))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            Diagnostic::new(
                "ConfigError",
                format!("Download URL '{url}' must end with a .zip filename."),
                t!(common_fix_config),
            )
        })?;
    paths::identifier(name)?;
    Ok(name)
}

pub fn validate_archive_url(url: &str, label: &str, path: &Path) -> Result<()> {
    let lower = url.to_ascii_lowercase();
    let without_query = lower.split(['?', '#']).next().unwrap_or("");
    if !lower.starts_with("https://") || !without_query.ends_with(".zip") {
        return Err(config_error(
            path,
            format!("{label} must be a direct https:// URL ending in .zip."),
        ));
    }
    download_name(url).map_err(|e| e.at(path))?;
    Ok(())
}

fn check_common(
    id: &str,
    name: &str,
    vars: &Value,
    generators: &[Generator],
    path: &Path,
) -> Result<()> {
    paths::identifier(id).map_err(|e| e.at(path))?;
    if name.trim().is_empty() || !vars.is_object() {
        return Err(config_error(
            path,
            "name must be non-empty text and variables must be an object.",
        ));
    }
    let mut ids = HashSet::new();
    for g in generators {
        paths::identifier(&g.id).map_err(|e| e.at(path))?;
        if let Some(bin) = &g.binary {
            paths::identifier(bin).map_err(|e| e.at(path))?;
        }
        if !ids.insert(paths::key(&g.id)) {
            return Err(config_error(
                path,
                format!("Duplicate generator id '{}'.", g.id),
            ));
        }
        if g.executable.is_none() && g.project.is_none() {
            return Err(config_error(
                path,
                "A generator requires 'executable', 'project', or both.",
            ));
        }
        for test in &g.tests {
            if test.id().trim().is_empty() || !matches!(test.when(), "before" | "after") {
                return Err(config_error(
                    path,
                    "Generator tests require a non-empty id and when: before|after.",
                ));
            }
        }
    }
    Ok(())
}

fn check_file_op(op: &FileOperation, path: &Path) -> Result<()> {
    let valid = match op.op.as_str() {
        "add" | "copy" | "replace" => {
            op.source.is_some()
                && op
                    .destination
                    .as_ref()
                    .is_some_and(|s| !s.trim().is_empty())
                && op.target.is_none()
        }
        "remove" => {
            op.target.as_ref().is_some_and(|s| !s.trim().is_empty())
                && op.source.is_none()
                && op.destination.is_none()
        }
        _ => false,
    };
    if !valid || op.expect.as_ref().is_some_and(|e| e.files == 0) {
        return Err(config_error(
            path,
            "Invalid file operation shape or expected count.",
        ));
    }
    if let Some(src) = &op.source
        && (!matches!(
            src.root.as_str(),
            "patch" | "mod" | "game" | "exampleAssets"
        ) || src.path.trim().is_empty())
    {
        return Err(config_error(
            path,
            "Invalid file operation source root or path.",
        ));
    }
    Ok(())
}

pub fn check_requirement(req_str: &str, path: &Path, allowed: Option<&str>) -> Result<()> {
    let req = VersionReq::parse(req_str).map_err(|e| config_error(path, e.to_string()))?;
    let ver = Version::parse(metadata::VERSION).unwrap();
    if let Some(a) = allowed {
        Version::parse(a)
            .map_err(|e| config_error(path, format!("Invalid allowUnsupportedYmb version: {e}")))?;
    }
    if !version_matches(&req, &ver, !ver.pre.is_empty()) && allowed != Some(metadata::VERSION) {
        return Err(config_error(
            path,
            format!("Project requires YMB {req}, found {ver}."),
        ));
    }
    Ok(())
}

pub struct ProjectConfigCache {
    ymb: Value,
    project: Value,
    data_dir: String,
    session_dir: String,
    mod_folder: String,
}

impl ProjectConfigCache {
    pub fn new(context: &Context, project: &ModProject) -> Result<Self> {
        Ok(Self {
            ymb: serde_json::to_value(&context.config).unwrap(),
            project: serde_json::to_value(&project.config).unwrap(),
            data_dir: paths::display(storage::data_dir(&project.config_root)?),
            session_dir: paths::display(storage::session_dir(&context.root, &project.config.id)?),
            mod_folder: mod_folder_name(Some(context)),
        })
    }
}

pub fn variables(
    context: &Context,
    project: &ModProject,
    patch: Option<&Patch>,
    read_values: &Value,
) -> Result<Value> {
    let cached = ProjectConfigCache::new(context, project)?;
    variables_cached(context, project, patch, read_values, &cached)
}

pub fn variables_cached(
    context: &Context,
    project: &ModProject,
    patch: Option<&Patch>,
    read_values: &Value,
    cached: &ProjectConfigCache,
) -> Result<Value> {
    let mut vals = obj();
    templates::merge(&mut vals, read_values);
    templates::merge(&mut vals, &project.config.variables);
    if let Some(p) = patch {
        templates::merge(&mut vals, &p.config.variables);
    }
    templates::merge(&mut vals, &context.config.variables);
    if let Some(custom) = context.config.mod_customization(&project.config.id) {
        templates::merge(&mut vals, &custom.variables);
        if let Some(p) = patch
            && let Some(pc) = custom.patch_customization(&p.config.id)
        {
            templates::merge(&mut vals, &pc.variables);
        }
    }
    check_reserved_vars(&vals, &project.config_path)?;
    let builtins = json!({
        "ymb": {
            "version": metadata::VERSION,
        },
        "mod": {
            "id": project.config.id,
            "name": project.config.name,
            "version": project.config.version,
            "description": project.config.description,
            "repository": project.config.repository.as_deref().unwrap_or(""),
            "folder": cached.mod_folder,
            "dataDir": cached.data_dir,
            "sessionDir": cached.session_dir,
        },
        "patch": {
            "id": patch.map_or("", |p| p.config.id.as_str()),
            "name": patch.map_or("", |p| p.config.name.as_str()),
            "description": patch.map_or("", |p| p.config.description.as_str()),
        },
        "config": {
            "ymb": cached.ymb,
            "mod": cached.project,
            "patch": patch.map(|p| &p.config),
        },
    });
    templates::merge(&mut vals, &builtins);
    Ok(vals)
}

pub fn config_error(path: &Path, reason: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::new("ConfigError", reason, t!(common_fix_config)).at(path)
}

// --- SemVer Prerelease Matching ---

pub fn allows_prerelease(req: &VersionReq) -> bool {
    req.comparators.iter().any(|c| !c.pre.is_empty())
}

pub fn version_matches(req: &VersionReq, ver: &Version, allow_pre: bool) -> bool {
    if ver.pre.is_empty() {
        return req.matches(ver);
    }
    if !allow_pre && !allows_prerelease(req) {
        return false;
    }
    req.comparators.iter().all(|c| comp_matches_pre(c, ver))
}

fn comp_matches_pre(comp: &Comparator, ver: &Version) -> bool {
    let v = Version {
        major: ver.major,
        minor: ver.minor,
        patch: ver.patch,
        pre: ver.pre.clone(),
        build: BuildMetadata::EMPTY,
    };
    let lower = Version {
        major: comp.major,
        minor: comp.minor.unwrap_or(0),
        patch: comp.patch.unwrap_or(0),
        pre: comp.pre.clone(),
        build: BuildMetadata::EMPTY,
    };
    match comp.op {
        Op::Wildcard => {
            ver.major == comp.major
                && comp.minor.is_none_or(|m| ver.minor == m)
                && comp.patch.is_none_or(|p| ver.patch == p)
        }
        Op::Exact => {
            if comp.patch.is_some() {
                v == lower
            } else if let Some(m) = comp.minor {
                ver.major == comp.major && ver.minor == m && v >= lower
            } else {
                ver.major == comp.major && v >= lower
            }
        }
        Op::Greater => {
            if comp.patch.is_some() {
                v > lower
            } else if let Some(m) = comp.minor {
                (ver.major, ver.minor) > (comp.major, m)
            } else {
                ver.major > comp.major
            }
        }
        Op::GreaterEq => v >= lower,
        Op::Less => {
            if !comp.pre.is_empty() {
                v < lower
            } else {
                (ver.major, ver.minor, ver.patch)
                    < (comp.major, comp.minor.unwrap_or(0), comp.patch.unwrap_or(0))
            }
        }
        Op::LessEq => {
            if comp.patch.is_some() {
                v <= lower
            } else if let Some(m) = comp.minor {
                (ver.major, ver.minor) <= (comp.major, m)
            } else {
                ver.major <= comp.major
            }
        }
        Op::Tilde => {
            v >= lower && ver.major == comp.major && comp.minor.is_none_or(|m| ver.minor == m)
        }
        Op::Caret => {
            let upper_ok = if comp.major > 0 {
                ver.major == comp.major
            } else if let Some(m) = comp.minor {
                if m > 0 {
                    ver.major == 0 && ver.minor == m
                } else {
                    ver.major == 0 && ver.minor == 0 && comp.patch.is_none_or(|p| ver.patch == p)
                }
            } else {
                ver.major == 0
            };
            v >= lower && upper_ok
        }
        _ => comp.matches(ver),
    }
}

#[cfg(test)]
mod root_tests {
    use super::*;

    fn resolve(root: &Path, overrides: &str) -> Result<Context> {
        paths::write_atomic(
            &root.join(layout::LOCAL_CONFIG),
            format!(
                "configVersion: {}\npaths:\n  {overrides}\n",
                metadata::CONFIG_VERSION
            ),
        )?;
        Context::resolve(Some(root))
    }

    #[test]
    fn rejects_protected_and_overlapping_storage_before_cleanup() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Game/YMB");
        paths::write_atomic(&root.join("personal.txt"), "keep").unwrap();
        for overrides in [
            "gameDir: '  '",
            "modsDir: ../base/GameData",
            "workDir: personal.txt",
            "workDir: src",
            "workDir: .git",
            "workDir: scratch/../sdk/lib",
            "workDir: dist",
            "workDir: ../CommonData",
            "backupDir: ../GameData/new",
            "lockDir: ../BASE/new",
            "journalDir: .ymb/sessions/demo",
            "cacheDir: .ymb/rust/toolchain",
            "cacheDir: .ymb/target",
            "cacheDir: .ymb",
            "cacheDir: external",
            "workDir: temp\n  backupDir: TEMP/sub",
            "workDir: .\n  modsDir: ../elsewhere",
        ] {
            let err = resolve(&root, overrides).unwrap_err();
            assert_eq!(err.category, "ConfigError", "{overrides}: {err}");
            assert!(err.reason.contains("paths."), "{overrides}: {err}");
        }
    }

    #[test]
    fn permits_sibling_paths_and_authored_examples_without_creating_data_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Game/YMB");
        let ctx = resolve(
            &root,
            "workDir: ../base-work\n  cacheDir: .ymb/target-cache\n  modsDir: resources/examples",
        )
        .unwrap();
        assert!(ctx.mods.ends_with("resources/examples"));
        assert!(ctx.work.ends_with("Game/base-work"));
        assert!(!ctx.work.exists());
        assert!(!ctx.game.join("GameData").exists());
    }
}
