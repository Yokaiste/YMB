use crate::{
    config::{Context, ModProject, Patch, ProjectConfigCache, ReadValue, Target, variables_cached},
    inputs,
    plan::{PatchRef, Plan, SkippedPatch},
    plugin,
    state::{self, Contributor, Manifest},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Instant, SystemTime},
};
use ymb_sdk::{
    Diagnostic, HashingWriter, Result, hash, metadata, ndf, parallel, paths,
    protocol::{ContentKind, Payload, TestResult},
    t, templates,
    text::{self, generated, localisation::Dictionary},
    unique_id,
};

// --- Content-Addressed Blob Store & LRU Cache ---

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub path: PathBuf,
    pub hash: String,
    pub bytes: u64,
    pub kind: ContentKind,
}

impl Snapshot {
    pub fn read(&self) -> Result<Vec<u8>> {
        paths::retry_windows(|| fs::read(&self.path)).map_err(|e| Diagnostic::io(&self.path, e))
    }

    pub fn text(&self) -> Result<String> {
        String::from_utf8(self.read()?).map_err(|_| {
            Diagnostic::new("InputError", t!(sdk_not_utf8), t!(sdk_binary_hint)).at(&self.path)
        })
    }

    pub fn payload(&self) -> Payload {
        Payload {
            token: String::new(),
            path: self.path.clone(),
            bytes: self.bytes,
            hash: self.hash.clone(),
            kind: self.kind,
        }
    }
}

pub struct Store {
    pub root: PathBuf,
    blobs: PathBuf,
    write_lock: Mutex<()>,
    validated: Mutex<HashSet<String>>,
    cleanup: bool,
}

impl Store {
    pub fn new(work_root: &Path) -> Result<Self> {
        let root = work_root.join(format!("run-{}", unique_id()));
        let blobs = root.join("blobs");
        fs::create_dir_all(&blobs).map_err(|e| Diagnostic::io(&blobs, e))?;
        Ok(Self {
            root,
            blobs,
            write_lock: Mutex::new(()),
            validated: Mutex::new(HashSet::new()),
            cleanup: true,
        })
    }

    pub fn put(&self, data: impl AsRef<[u8]>, kind: ContentKind) -> Result<Snapshot> {
        let bytes = data.as_ref();
        let digest = hash(bytes);
        let path = self.blobs.join(&digest);
        if !path.is_file() {
            let _g = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
            if !path.is_file() {
                paths::write_atomic_volatile(&path, bytes)?;
            }
        }
        Ok(Snapshot {
            path,
            hash: digest,
            bytes: bytes.len() as u64,
            kind,
        })
    }

    pub fn import_file(&self, src: &Path, kind: ContentKind) -> Result<Snapshot> {
        let meta = fs::symlink_metadata(src).map_err(|e| Diagnostic::io(src, e))?;
        if !meta.is_file() || paths::is_link_at(src, &meta) {
            return Err(Diagnostic::new(
                "InputError",
                t!(paths_not_regular_file),
                t!(paths_choose_file_hint),
            )
            .at(src));
        }
        self.import_source(&crate::base::DataFile::Disk(src.to_owned()), kind)
    }

    pub fn reference_file(&self, src: &Path, kind: ContentKind) -> Result<Snapshot> {
        let meta = fs::symlink_metadata(src).map_err(|e| Diagnostic::io(src, e))?;
        if !meta.is_file() || paths::is_link_at(src, &meta) {
            return Err(Diagnostic::new(
                "InputError",
                t!(paths_not_regular_file),
                t!(paths_choose_file_hint),
            )
            .at(src));
        }
        let mut file = fs::File::open(src).map_err(|e| Diagnostic::io(src, e))?;
        let mut sink = HashingWriter::new(io::sink());
        io::copy(&mut file, &mut sink).map_err(|e| Diagnostic::io(src, e))?;
        let (_, bytes, digest) = sink.into_inner();
        Ok(Snapshot {
            path: src.to_owned(),
            hash: digest,
            bytes,
            kind,
        })
    }

    fn import_source(
        &self,
        source: &crate::base::DataFile<'_>,
        kind: ContentKind,
    ) -> Result<Snapshot> {
        // Stage directly from either source. The digest must describe the
        // staged bytes, even if the original changed during the transfer.
        let mut tmp = tempfile::NamedTempFile::new_in(&self.blobs)
            .map_err(|e| Diagnostic::io(&self.blobs, e))?;
        let mut sink = HashingWriter::new(tmp.as_file_mut());
        source.copy_to(&mut sink)?;
        let (_, bytes, digest) = sink.into_inner();
        let path = self.blobs.join(&digest);
        if !path.is_file() {
            let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
            if !path.is_file() {
                tmp.persist_noclobber(&path)
                    .map_err(|e| Diagnostic::io(&path, e.error))?;
            }
        }
        Ok(Snapshot {
            path,
            hash: digest,
            bytes,
            kind,
        })
    }

    pub fn import_staged(
        &self,
        staged: &Path,
        kind: ContentKind,
        expected_hash: Option<&str>,
    ) -> Result<Snapshot> {
        let snap = self.import_file(staged, kind)?;
        if let Some(exp) = expected_hash
            && snap.hash != exp
        {
            return Err(Diagnostic::new(
                "GeneratorError",
                t!(sdk_payload_changed),
                t!(sdk_protocol_hint),
            )
            .code("E25"));
        }
        Ok(snap)
    }

    pub fn is_validated(&self, snap: &Snapshot) -> bool {
        self.validated.lock().unwrap().contains(&snap.hash)
    }

    pub fn mark_validated(&self, snap: &Snapshot) {
        self.validated.lock().unwrap().insert(snap.hash.clone());
    }

    pub fn validate_ndf(&self, snap: &Snapshot, target: &str) -> Result<()> {
        if self.is_validated(snap) {
            return Ok(());
        }
        let text = snap.text()?;
        ndf::validate(&text).map_err(|e| e.at(target))?;
        self.mark_validated(snap);
        Ok(())
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        if self.cleanup
            && let Some(parent) = self.root.parent()
            && self.root.exists()
        {
            let _ = paths::remove_tree(parent, &self.root);
        }
    }
}

pub struct Cache {
    root: PathBuf,
    enabled: bool,
    max_entries: usize,
    max_bytes: u64,
    per_ns_entries: usize,
    per_ns_bytes: u64,
}

impl Cache {
    pub fn global(context: &Context, enabled: bool) -> Self {
        Self {
            root: context.cache.clone(),
            enabled,
            max_entries: context.config.settings.cache_max_entries,
            max_bytes: context.config.settings.cache_max_bytes,
            per_ns_entries: context.config.settings.cache_max_entries,
            per_ns_bytes: context.config.settings.cache_max_bytes,
        }
    }

    pub fn at(context: &Context, root: PathBuf, enabled: bool) -> Self {
        Self {
            root,
            enabled,
            max_entries: context.config.settings.cache_max_entries,
            max_bytes: context.config.settings.cache_max_bytes,
            per_ns_entries: context
                .config
                .settings
                .generator_cache_max_entries_per_namespace,
            per_ns_bytes: context
                .config
                .settings
                .generator_cache_max_bytes_per_namespace,
        }
    }

    fn entry_path(&self, namespace: &str, key: &str) -> Result<PathBuf> {
        let ns = hash(namespace);
        let k = hash(key);
        paths::resolve(
            &self.root,
            &format!("v{}/{}/{k}.bin", metadata::CACHE_VERSION, &ns[..16]),
        )
    }

    pub fn entry_limit(&self) -> u64 {
        self.max_bytes.min(self.per_ns_bytes)
    }

    fn readable(&self, namespace: &str, key: &str) -> Result<Option<PathBuf>> {
        if !self.enabled {
            return Ok(None);
        }
        let p = self.entry_path(namespace, key)?;
        if !fs::metadata(&p).is_ok_and(|m| m.is_file() && m.len() <= self.entry_limit()) {
            return Ok(None);
        }
        // Refresh mtime on hit so prune() evicts least-recently-used entries.
        if let Ok(file) = fs::OpenOptions::new().write(true).open(&p) {
            let _ = file.set_modified(SystemTime::now());
        }
        Ok(Some(p))
    }

    pub fn read(&self, store: &Store, namespace: &str, key: &str) -> Result<Option<Snapshot>> {
        self.readable(namespace, key)?
            .map(|p| store.import_file(&p, ContentKind::Binary))
            .transpose()
    }

    pub fn read_bytes(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
        self.readable(namespace, key)?
            .map(|p| paths::read_limited(&p, self.entry_limit()))
            .transpose()
    }

    pub fn write(
        &self,
        _store: &Store,
        namespace: &str,
        key: &str,
        data: impl AsRef<[u8]>,
    ) -> Result<bool> {
        if !self.enabled {
            return Ok(false);
        }
        let bytes = data.as_ref();
        if bytes.len() as u64 > self.entry_limit() {
            return Ok(false);
        }
        let p = self.entry_path(namespace, key)?;
        paths::write_atomic_volatile(&p, bytes)?;
        Ok(true)
    }

    pub fn prune(&self) -> Result<()> {
        if !self.enabled || !self.root.is_dir() {
            return Ok(());
        }
        let ver_dir = paths::resolve(&self.root, &format!("v{}", metadata::CACHE_VERSION))?;
        if let Ok(entries) = fs::read_dir(&self.root) {
            for e in entries.flatten() {
                if e.path() != ver_dir
                    && e.file_name()
                        .to_str()
                        .and_then(|name| name.strip_prefix('v'))
                        .and_then(|v| v.parse::<u32>().ok())
                        .is_some()
                {
                    let _ = paths::remove_tree(&self.root, &e.path());
                }
            }
        }
        if !ver_dir.is_dir() {
            return Ok(());
        }
        let mut all = Vec::new();
        for ns in fs::read_dir(&ver_dir).map_err(|e| Diagnostic::io(&ver_dir, e))? {
            let ns = ns.map_err(|e| Diagnostic::io(&ver_dir, e))?;
            if !ns
                .file_name()
                .to_str()
                .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                continue;
            }
            paths::assert_no_links(&self.root, &ns.path())?;
            if !ns.path().is_dir() {
                continue;
            }
            let mut items = Vec::new();
            for f in fs::read_dir(ns.path()).map_err(|e| Diagnostic::io(&ns.path(), e))? {
                let f = f.map_err(|e| Diagnostic::io(&ns.path(), e))?;
                if f.path().extension().is_some_and(|x| x == "bin")
                    && let Ok(m) = f.metadata()
                    && m.is_file()
                {
                    items.push((
                        f.path(),
                        m.len(),
                        m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    ));
                }
            }
            items.sort_by_key(|a| std::cmp::Reverse(a.2));
            let mut ns_bytes = 0u64;
            for (idx, (p, len, mtime)) in items.into_iter().enumerate() {
                if idx >= self.per_ns_entries || len > self.per_ns_bytes - ns_bytes {
                    let _ = fs::remove_file(&p);
                } else {
                    ns_bytes += len;
                    all.push((p, len, mtime));
                }
            }
        }
        all.sort_by_key(|a| std::cmp::Reverse(a.2));
        let mut total = 0u64;
        for (idx, (p, len, _)) in all.into_iter().enumerate() {
            if idx >= self.max_entries || len > self.max_bytes - total {
                let _ = fs::remove_file(&p);
            } else {
                total += len;
            }
        }
        Ok(())
    }
}

// --- Materialized Build State ---

#[derive(Clone, Debug)]
pub struct Output {
    pub target: String,
    pub content: Option<Snapshot>,
    pub contributors: Vec<Contributor>,
    pub source_type: String,
    pub preserve: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum Observed<'a> {
    Present(&'a str),
    Absent,
    Unobserved,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Metrics {
    pub timings_ms: BTreeMap<String, f64>,
    pub patch_cache_hits: usize,
    pub patch_cache_misses: usize,
    pub generator_cpu_ms: u64,
    pub peak_generator_memory_bytes: u64,
    pub staged_bytes: u64,
}

impl Metrics {
    pub fn record(&mut self, name: &str, started: Instant) {
        *self.timings_ms.entry(name.into()).or_insert(0.0) +=
            started.elapsed().as_secs_f64() * 1000.0;
    }
}

struct InputSnapshot {
    data: Snapshot,
    from_base: bool,
}

pub struct Materialized<'a> {
    pub plan: &'a Plan,
    pub store: Store,
    pub cache: Cache,
    pub generator_caches: HashMap<usize, Arc<Cache>>,
    pub manifest: Manifest,
    manifest_index: HashMap<String, usize>,
    originals: HashMap<String, Option<InputSnapshot>>,
    pub outputs: BTreeMap<String, Output>,
    pub project_base: BTreeMap<String, Output>,
    pub owned: HashMap<String, Snapshot>,
    pub owned_originals: HashMap<String, (PathBuf, Option<String>)>,
    pub replace_targets: HashMap<String, usize>,
    pub expected_refs: Vec<(String, String, PathBuf)>,
    pub notices: Vec<Value>,
    pub tests: Vec<TestResult>,
    pub skipped: Vec<SkippedPatch>,
    pub metrics: Metrics,
}

impl<'a> Materialized<'a> {
    pub fn new(plan: &'a Plan) -> Result<Self> {
        let store = Store::new(&plan.context.work)?;
        let cache = Cache::global(&plan.context, plan.selection.use_cache);
        let manifest = Manifest::load(&plan.context)?;
        manifest.validate_backups(&plan.context)?;
        let manifest_index = manifest
            .entries
            .iter()
            .enumerate()
            .map(|(i, entry)| (paths::key(&entry.target_relative_path), i))
            .collect();
        Ok(Self {
            plan,
            store,
            cache,
            generator_caches: HashMap::new(),
            manifest,
            manifest_index,
            originals: HashMap::new(),
            outputs: BTreeMap::new(),
            project_base: BTreeMap::new(),
            owned: HashMap::new(),
            owned_originals: HashMap::new(),
            replace_targets: HashMap::new(),
            expected_refs: Vec::new(),
            notices: Vec::new(),
            tests: Vec::new(),
            skipped: Vec::new(),
            metrics: Metrics::default(),
        })
    }

    // Keep each input and its provenance together. Sync must never mistake
    // a fallback for a file that was present before the first sync.
    fn load_input(&mut self, target: &str) -> Result<Option<&InputSnapshot>> {
        let key = paths::key(target);
        let slot = self.originals.entry(key);
        let slot = match slot {
            std::collections::hash_map::Entry::Occupied(slot) => slot.into_mut(),
            std::collections::hash_map::Entry::Vacant(slot) => {
                let tracked = self
                    .manifest_index
                    .get(slot.key())
                    .map(|&i| &self.manifest.entries[i]);
                let Some(source) = inputs::lookup(&self.plan.context, target, tracked)? else {
                    slot.insert(None);
                    return Ok(None);
                };
                let kind = if is_text(target) {
                    ContentKind::Text
                } else {
                    ContentKind::Binary
                };
                let data = match &source.file {
                    crate::base::DataFile::Disk(path) if self.plan.check_only => {
                        self.store.reference_file(path, kind)?
                    }
                    _ => self.store.import_source(&source.file, kind)?,
                };
                if let Some(entry) = tracked.filter(|e| e.original_exists) {
                    if !entry.matches_original(&data.hash) {
                        return Err(state::recovery(
                            source.file.origin(),
                            t!(cli_backup_mismatch),
                        ));
                    }
                } else if state::comment_style(target).is_some() {
                    use std::io::Read;
                    let mut prefix = [0; 512];
                    let n = fs::File::open(&data.path)
                        .and_then(|mut f| f.read(&mut prefix))
                        .map_err(|e| Diagnostic::io(source.file.origin(), e))?;
                    if state::has_marker_header(&prefix[..n], target) {
                        return Err(state::recovery(
                            source.file.origin(),
                            t!(common_marked_input, target = target),
                        ));
                    }
                }
                slot.insert(Some(InputSnapshot {
                    data,
                    from_base: source.from_base,
                }))
            }
        };
        Ok(slot.as_ref())
    }

    fn input(&mut self, target: &str) -> Result<Option<Snapshot>> {
        Ok(self.load_input(target)?.map(|s| s.data.clone()))
    }

    pub fn live_original(&mut self, target: &str) -> Result<Option<Snapshot>> {
        Ok(self
            .load_input(target)?
            .filter(|s| !s.from_base)
            .map(|s| s.data.clone()))
    }

    fn can_read_output(&self, project: usize, output: &Output) -> bool {
        output.contributors.iter().all(|c| {
            self.plan
                .projects
                .iter()
                .position(|p| p.config.id == c.mod_id)
                .is_some_and(|prev| prev == project || self.plan.can_layer(project, prev))
        })
    }

    pub fn base_target(&mut self, target: &str, project: usize) -> Result<Option<Snapshot>> {
        if let Some(existing) = self.project_base.get(&paths::key(target))
            && self.can_read_output(project, existing)
        {
            return Ok(existing.content.clone());
        }
        self.input(target)
    }

    pub fn visible(&mut self, target: &str, project: usize) -> Result<Option<Snapshot>> {
        if let Some(existing) = self.outputs.get(&paths::key(target))
            && self.can_read_output(project, existing)
        {
            return Ok(existing.content.clone());
        }
        self.input(target)
    }

    pub fn overlay(&self, path: &Path) -> Option<&Snapshot> {
        self.owned.get(&paths::key(path.to_string_lossy()))
    }

    pub fn owned_read(&mut self, path: &Path) -> Result<Option<Snapshot>> {
        let key = paths::key(path.to_string_lossy());
        if let Some(s) = self.owned.get(&key) {
            return Ok(Some(s.clone()));
        }
        let snap = inputs::regular_file(path)?
            .then(|| self.store.import_file(path, ContentKind::Binary))
            .transpose()?;
        let digest = snap.as_ref().map(|s| s.hash.clone());
        let (_, first) = self
            .owned_originals
            .entry(key)
            .or_insert_with(|| (path.to_owned(), digest.clone()));
        if *first != digest {
            return Err(state::recovery(path, t!(common_base_entry_changed)));
        }
        Ok(snap)
    }

    pub fn owned_write(&mut self, path: PathBuf, snap: Snapshot) -> Result<bool> {
        let key = paths::key(path.to_string_lossy());
        if !self.owned_originals.contains_key(&key) {
            let prev = state::file_hash(&path)?;
            self.owned_originals.insert(key.clone(), (path, prev));
        }
        let previous = self
            .owned
            .get(&key)
            .map(|s| s.hash.as_str())
            .or_else(|| self.owned_originals[&key].1.as_deref());
        let changed = previous != Some(snap.hash.as_str());
        self.owned.insert(key, snap);
        Ok(changed)
    }

    pub fn combine(
        &mut self,
        incoming: Output,
        project: usize,
        observed: Observed<'_>,
        generated_blocks: &[String],
    ) -> Result<()> {
        let key = paths::key(&incoming.target);
        // Probe each ancestor and the first possible descendant. A sibling
        // such as "A.txt" can sort between "A" and "A/child".
        let prefix = format!("{key}/");
        let overlap = key
            .match_indices('/')
            .find_map(|(i, _)| self.outputs.get(&key[..i]))
            .or_else(|| {
                self.outputs
                    .range(prefix.clone()..)
                    .next()
                    .filter(|(candidate, _)| candidate.starts_with(&prefix))
                    .map(|(_, output)| output)
            });
        if let Some(existing) = overlap {
            return Err(conflict(
                &incoming.target,
                t!(
                    cli_target_overlap,
                    target = incoming.target,
                    existing = existing.target
                ),
            ));
        }
        let Some(existing) = self.outputs.get(&key).cloned() else {
            self.outputs.insert(key, incoming);
            return Ok(());
        };
        let same_content = match (&existing.content, &incoming.content) {
            (Some(a), Some(b)) => a.hash == b.hash,
            (None, None) => true,
            _ => false,
        };
        let mut contributors = existing.contributors.clone();
        for c in &incoming.contributors {
            if !contributors.contains(c) {
                contributors.push(c.clone());
            }
        }
        if same_content {
            self.outputs.insert(
                key,
                Output {
                    contributors,
                    preserve: existing.preserve && incoming.preserve,
                    ..existing
                },
            );
            return Ok(());
        }
        // Check if incoming observed existing's exact state (explicit sequential edit or allowed layer)
        let observed_existing = match (&existing.content, observed) {
            (Some(s), Observed::Present(h)) => s.hash == h,
            (None, Observed::Absent) => true,
            _ => false,
        };
        let sequential = observed_existing && self.can_read_output(project, &existing);
        if !generated_blocks.is_empty()
            && let (Some(current), Some(proposed)) = (&existing.content, &incoming.content)
        {
            // A sequential generator still owns only its declared regions.
            let current = current.text()?;
            let original = if sequential {
                None
            } else {
                Some(
                    self.input(&incoming.target)?
                        .map(|s| s.text())
                        .transpose()?
                        .unwrap_or_default(),
                )
            };
            let merged = generated::merge(
                original.as_deref().unwrap_or(&current),
                &current,
                &proposed.text()?,
                generated_blocks,
                self.plan.context.config.settings.diff_budget(),
            )?
            .ok_or_else(|| conflict(&incoming.target, t!(common_generated_outside)))?;
            self.outputs.insert(
                key,
                Output {
                    content: Some(self.store.put(merged, ContentKind::Text)?),
                    contributors,
                    preserve: false,
                    ..incoming
                },
            );
            return Ok(());
        }
        if sequential {
            self.outputs.insert(
                key,
                Output {
                    contributors,
                    ..incoming
                },
            );
            return Ok(());
        }
        // Byte-exact (preserve) files or independently created new files cannot be 3-way merged.
        if existing.preserve || incoming.preserve {
            return Err(conflict(
                &incoming.target,
                format!(
                    "Multiple contributors wrote conflicting byte-exact outputs to '{}'.",
                    incoming.target
                ),
            )
            .with(
                "contributors",
                json!({
                    "current": existing.contributors,
                    "incoming": incoming.contributors
                }),
            ));
        }
        // Try a token-aware dictionary merge for declarative localisation CSVs (including
        // two mods independently creating the same new CSV via createIfMissing: true).
        if existing.source_type == "localisation"
            && incoming.source_type == "localisation"
            && let (Some(cur_snap), Some(next_snap)) = (&existing.content, &incoming.content)
        {
            let orig_text = self
                .input(&incoming.target)?
                .map(|s| s.text())
                .transpose()?;
            let merged = merge_localisation_csv(
                orig_text.as_deref(),
                &cur_snap.text()?,
                &next_snap.text()?,
                &incoming.target,
                &existing.contributors,
                &incoming.contributors,
            )?;
            let snap = self.store.put(merged, ContentKind::Text)?;
            self.outputs.insert(
                key,
                Output {
                    content: Some(snap),
                    contributors,
                    preserve: false,
                    ..incoming
                },
            );
            return Ok(());
        }
        // Try a 3-way text merge for existing vanilla text files
        if let (Some(cur_snap), Some(next_snap)) = (&existing.content, &incoming.content)
            && cur_snap.kind == ContentKind::Text
            && next_snap.kind == ContentKind::Text
            && let Some(orig_snap) = self.input(&incoming.target)?
        {
            let base_text = orig_snap.text()?;
            let cur_text = cur_snap.text()?;
            let next_text = next_snap.text()?;
            let budget = self.plan.context.config.settings.diff_budget();
            let merged = match text::merge(&base_text, &[&cur_text, &next_text], budget) {
                Ok(m) => m,
                Err(err) => {
                    let preview =
                        self.dump_conflict(&incoming.target, &base_text, &cur_text, &next_text);
                    let mut diag = err.at(&incoming.target).with(
                        "contributors",
                        json!({
                            "current": existing.contributors,
                            "incoming": incoming.contributors
                        }),
                    );
                    if let Some(p) = preview {
                        diag = diag.with("conflictPreviewPath", paths::display(&p));
                    }
                    return Err(diag);
                }
            };
            let snap = self.store.put(merged, ContentKind::Text)?;
            self.outputs.insert(
                key,
                Output {
                    content: Some(snap),
                    contributors,
                    preserve: false,
                    ..incoming
                },
            );
            return Ok(());
        }
        Err(conflict(
            &incoming.target,
            format!(
                "Multiple contributors wrote conflicting changes to '{}'.",
                incoming.target
            ),
        )
        .with(
            "contributors",
            json!({
                "current": existing.contributors,
                "incoming": incoming.contributors
            }),
        ))
    }

    fn dump_conflict(
        &self,
        target: &str,
        base: &str,
        current: &str,
        next: &str,
    ) -> Option<PathBuf> {
        if self.plan.selection.dry_run || self.plan.check_only {
            return None;
        }
        let dir = self.plan.context.conflicts.join(&hash(target)[..12]);
        let _ = fs::create_dir_all(&dir);
        let _ = paths::write_atomic(&dir.join("base.txt"), base);
        let _ = paths::write_atomic(&dir.join("current.txt"), current);
        let _ = paths::write_atomic(&dir.join("incoming.txt"), next);
        Some(dir)
    }
}

pub fn is_ndf(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("ndf"))
}

pub fn is_text(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "ndf"
                    | "csv"
                    | "txt"
                    | "yaml"
                    | "yml"
                    | "json"
                    | "xml"
                    | "ini"
                    | "cfg"
                    | "md"
                    | "html"
            )
        })
}

pub fn missing(target: &str) -> Box<Diagnostic> {
    Diagnostic::new(
        "MissingTarget",
        t!(common_missing_target, target = target),
        t!(common_missing_target_hint),
    )
    .at(target)
    .code("E8")
}

pub fn conflict(target: &str, reason: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::new("ConflictError", reason, t!(common_conflict_hint)).at(target)
}

pub fn contributor(
    project: &ModProject,
    patch: Option<&Patch>,
    generator_id: Option<&str>,
) -> Contributor {
    Contributor {
        mod_id: project.config.id.clone(),
        mod_name: Some(project.config.name.clone()),
        patch_id: patch.map(|p| p.config.id.clone()),
        patch_name: patch.map(|p| p.config.name.clone()),
        generator_id: generator_id.map(str::to_owned),
    }
}

// --- Materialization Pipeline ---

pub fn materialize(plan: &Plan, first_project_step: usize) -> Result<Materialized<'_>> {
    let started = Instant::now();
    let mut built = Materialized::new(plan)?;
    built.metrics.record("inputsAndBackups", started);

    let mut removed = HashMap::new();
    loop {
        built.outputs.clear();
        built.owned.clear();
        built.owned_originals.clear();
        built.replace_targets.clear();
        built.expected_refs.clear();
        built.notices.clear();
        built.tests.clear();
        let timings = std::mem::take(&mut built.metrics.timings_ms);
        built.metrics = Metrics {
            timings_ms: timings,
            ..Default::default()
        };

        let mut failures = Vec::new();
        let mut failed_projects = HashSet::new();
        for (idx, &project) in plan.mods.iter().enumerate() {
            if failed_projects.iter().any(|failed| {
                plan.can_layer(project, *failed)
                    || plan
                        .mod_dependencies
                        .get(&project)
                        .is_some_and(|deps| deps.contains(failed))
            }) {
                failed_projects.insert(project);
                crate::ui::failed_step(first_project_step + idx);
                continue;
            }
            let step_idx = first_project_step + idx;
            crate::ui::step(step_idx);
            let keys: Vec<_> = plan
                .patches
                .iter()
                .copied()
                .filter(|k| k.project == project && !removed.contains_key(k))
                .collect();
            if plan.selection.progress() {
                crate::ui::phase(format!(
                    "{}: {} selected patches",
                    plan.projects[project].config.id,
                    keys.len()
                ));
            }
            let prev_outputs = built.outputs.clone();
            let prev_owned = built.owned.clone();
            let prev_owned_orig = built.owned_originals.clone();
            let prev_replace = built.replace_targets.clone();
            let prev_refs = built.expected_refs.len();
            let prev_notices = built.notices.len();
            let prev_tests = built.tests.len();
            if let Err(err) = materialize_project(&mut built, project, &keys) {
                built.outputs = prev_outputs;
                built.owned = prev_owned;
                built.owned_originals = prev_owned_orig;
                built.replace_targets = prev_replace;
                built.expected_refs.truncate(prev_refs);
                built.notices.truncate(prev_notices);
                built.tests.truncate(prev_tests);
                failed_projects.insert(project);
                crate::ui::failed_step(step_idx);
                if err.related.is_empty() {
                    failures.push(*err);
                } else {
                    failures.extend(err.related);
                }
            }
        }
        if failures.is_empty() {
            break;
        }
        if plan.drop_optional(&mut removed, &failures) {
            continue;
        }
        return Err(Diagnostic::group(failures).unwrap());
    }

    crate::ui::step(first_project_step + plan.mods.len());
    let started = Instant::now();
    check_references(&mut built)?;
    built.metrics.record("references", started);

    built.skipped = removed
        .into_iter()
        .map(|(k, reason)| SkippedPatch {
            mod_id: plan.projects[k.project].config.id.clone(),
            mod_name: plan.projects[k.project].config.name.clone(),
            patch_id: plan.patch(k).config.id.clone(),
            reason,
        })
        .collect();
    built
        .skipped
        .sort_by(|a, b| (&a.mod_id, &a.patch_id).cmp(&(&b.mod_id, &b.patch_id)));

    let started = Instant::now();
    let pending: Vec<_> = built
        .outputs
        .values()
        .filter_map(|o| {
            let s = o.content.as_ref()?;
            (is_ndf(&o.target) && !built.store.is_validated(s)).then_some((o.target.as_str(), s))
        })
        .collect();
    let val_errs: Vec<_> = parallel::map(
        &pending,
        plan.context.config.settings.parallel_limits(),
        |(_, s)| (s.bytes as usize).saturating_mul(2),
        |(t, s)| built.store.validate_ndf(s, t).map_err(|e| e.at(t)),
    )
    .into_iter()
    .filter_map(|r| r.err().map(|e| *e))
    .collect();
    built.metrics.record("finalValidation", started);
    if let Some(err) = Diagnostic::group(val_errs) {
        return Err(err);
    }

    // A sparse mod needs no live copy for an untouched vanilla file. Keep
    // explicit deletions visible to downstream patches until the plan is final.
    let unread: Vec<_> = built
        .outputs
        .iter()
        .filter(|(key, _)| !built.originals.contains_key(*key))
        .map(|(_, output)| output.target.clone())
        .collect();
    for target in unread {
        built.load_input(&target)?;
    }
    built.outputs.retain(|key, output| {
        let original = built.originals[key].as_ref();
        match &output.content {
            Some(data) => !original.is_some_and(|s| s.from_base && s.data.hash == data.hash),
            None => original.is_some_and(|s| !s.from_base),
        }
    });
    built.metrics.staged_bytes = built
        .outputs
        .values()
        .filter_map(|o| o.content.as_ref())
        .map(|s| s.bytes)
        .sum();
    let started = Instant::now();
    built.cache.prune()?;
    for gcache in built.generator_caches.values() {
        gcache.prune()?;
    }
    built.metrics.record("cacheMaintenance", started);
    Ok(built)
}

fn literal_var_names(reads: &Value) -> HashSet<String> {
    let mut literals: HashSet<String> = [
        "modPersistentRoot",
        "modSessionRoot",
        "modDescription",
        "patchDescription",
        "modName",
        "patchName",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    if let Some(obj) = reads.as_object() {
        literals.extend(obj.keys().cloned());
    }
    literals
}

fn materialize_project(
    built: &mut Materialized<'_>,
    project: usize,
    keys: &[PatchRef],
) -> Result<()> {
    let plan = built.plan;
    let proj = &plan.projects[project];
    built.project_base = built.outputs.clone();

    // 1. Project-level read_values and variables (cache serialized builder/mod config once per project)
    let cfg_cache = ProjectConfigCache::new(&plan.context, proj)?;
    let mod_reads = resolve_read_values(built, &proj.config.read_values)?;
    let raw_mod_vars = variables_cached(&plan.context, proj, None, &mod_reads, &cfg_cache)?;
    let mod_vars = templates::resolve_with_literals(
        &raw_mod_vars,
        &raw_mod_vars,
        literal_var_names(&mod_reads),
    )?;

    // 2. Patch-level file operations + collect all declarative NDF targets across patches
    let mut file_owners: HashMap<String, PatchRef> = HashMap::new();
    let mut patch_vars = Vec::with_capacity(keys.len());
    let mut grouped: BTreeMap<String, (String, Vec<PatchWork>)> = BTreeMap::new();
    let mut prep_errs = Vec::new();

    for &key in keys {
        let patch = plan.patch(key);
        let res = (|| -> Result<()> {
            let reads = resolve_read_values(built, &patch.config.read_values)?;
            let mut combined_reads = mod_reads.clone();
            templates::merge(&mut combined_reads, &reads);
            let raw_vars = variables_cached(
                &plan.context,
                proj,
                Some(patch),
                &combined_reads,
                &cfg_cache,
            )?;
            let vars = templates::resolve_with_literals(
                &raw_vars,
                &raw_vars,
                literal_var_names(&combined_reads),
            )?;
            apply_file_ops(built, key, &vars, &mut file_owners)?;
            let vars = Arc::new(vars);
            for target_cfg in &patch.config.targets {
                let rel = paths::game_relative(&resolve_str(&target_cfg.file, &vars)?)?;
                let fk = paths::key(&rel);
                if let Some(exp) = &target_cfg.expect {
                    for name in &exp.referenced {
                        built.expected_refs.push((
                            rel.clone(),
                            resolve_str(name, &vars)?,
                            patch.config_path.clone(),
                        ));
                    }
                }
                grouped
                    .entry(fk)
                    .or_insert_with(|| (rel, Vec::new()))
                    .1
                    .push(PatchWork {
                        key,
                        target: target_cfg,
                        variables: vars.clone(),
                    });
            }
            patch_vars.push((key, vars));
            Ok(())
        })();
        if let Err(err) = res {
            prep_errs.push(
                *err.with("modId", &proj.config.id)
                    .with("patchId", &patch.config.id),
            );
        }
    }
    if let Some(err) = Diagnostic::group(prep_errs) {
        return Err(err);
    }

    // 3. Apply all declarative NDF target files in parallel (one pass per target file)
    apply_ndf_targets(built, project, grouped, &file_owners)?;

    // 4. Localisation (project-level seed first, then patch-level overlays in plan order)
    apply_localisation(
        built,
        project,
        None,
        &proj.config.localisation,
        &proj.config_root,
        &mod_vars,
    )?;
    for (key, vars) in &patch_vars {
        let patch = plan.patch(*key);
        apply_localisation(
            built,
            project,
            Some(patch),
            &patch.config.localisation,
            &patch.root,
            vars,
        )
        .map_err(|e| {
            e.with("modId", &proj.config.id)
                .with("patchId", &patch.config.id)
        })?;
    }

    // 5. Generators (project-level first, then patch-level in plan order; all see finalized NDF + CSV)
    run_generators(built, project, None, &proj.config.generators, &mod_vars)?;
    for (key, vars) in &patch_vars {
        let patch = plan.patch(*key);
        run_generators(
            built,
            project,
            Some(key.patch),
            &patch.config.generators,
            vars,
        )?;
    }

    apply_replacements(built, project, &mod_vars)
}

fn apply_replacements(
    built: &mut Materialized<'_>,
    project: usize,
    mod_vars: &Value,
) -> Result<()> {
    let plan = built.plan;
    let proj = &plan.projects[project];
    let replace_root = paths::resolve(&proj.config_root, "replace")?;
    let mut sources: BTreeMap<_, _> = paths::walk(&replace_root, true)?
        .into_iter()
        .map(|path| (paths::key(path.to_string_lossy()), path))
        .collect();
    // Generator-owned files have not been committed to disk yet.
    for key in built.owned.keys() {
        let (path, _) = &built.owned_originals[key];
        if paths::strip_prefix(&replace_root, path).is_some() {
            sources.insert(key.clone(), path.clone());
        }
    }
    let mut seen_replace_keys = HashSet::new();
    for abs in sources.into_values() {
        let rel = resolve_str(
            &paths::strip_prefix(&replace_root, &abs)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/"),
            mod_vars,
        )?;
        let target = paths::game_relative(&rel)?;
        let target_key = paths::key(&target);
        if !seen_replace_keys.insert(target_key.clone()) {
            return Err(conflict(
                &target,
                format!("Multiple config/replace/ files resolve to '{target}'."),
            ));
        }
        if let Some(existing) = built.outputs.get(&target_key)
            && existing
                .contributors
                .iter()
                .any(|c| c.mod_id == proj.config.id)
        {
            return Err(conflict(
                &target,
                format!(
                    "Mod '{}' writes '{target}' via both config/replace/ and patches/generators.",
                    proj.config.id
                ),
            ));
        }
        let kind = if is_text(&target) {
            ContentKind::Text
        } else {
            ContentKind::Binary
        };
        let raw_snap = match built.overlay(&abs).cloned() {
            Some(ov) => ov,
            None => built.store.import_file(&abs, kind)?,
        };
        let do_template = is_ndf(&target)
            || Path::new(&target)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("csv"));
        let snap = template_snapshot(&built.store, &raw_snap, &target, mod_vars, do_template)?;
        if let Some(&prev) = built.replace_targets.get(&target_key)
            && !plan.can_layer(project, prev)
        {
            return Err(conflict(
                &target,
                format!("Multiple mods replace '{target}' via config/replace/."),
            ));
        }
        built.replace_targets.insert(target_key, project);
        let vis = built.visible(&target, project)?;
        let obs = match vis.as_ref() {
            Some(s) => Observed::Present(s.hash.as_str()),
            None => Observed::Absent,
        };
        built.combine(
            Output {
                target,
                content: Some(snap),
                contributors: vec![contributor(proj, None, None)],
                source_type: "replace".into(),
                preserve: !do_template,
            },
            project,
            obs,
            &[],
        )?;
    }
    Ok(())
}

fn run_generators(
    built: &mut Materialized<'_>,
    project: usize,
    patch: Option<usize>,
    generators: &[crate::config::Generator],
    vars: &Value,
) -> Result<()> {
    for gen_cfg in generators {
        if !gen_cfg.enabled {
            continue;
        }
        for test in gen_cfg.tests.iter().filter(|t| t.when() == "before") {
            plugin::execute(
                built,
                project,
                patch,
                gen_cfg,
                vars,
                plugin::Phase::BeforeTest,
                Some(test.id()),
            )?;
        }
        plugin::execute(
            built,
            project,
            patch,
            gen_cfg,
            vars,
            plugin::Phase::Generate,
            None,
        )?;
        for test in gen_cfg.tests.iter().filter(|t| t.when() == "after") {
            plugin::execute(
                built,
                project,
                patch,
                gen_cfg,
                vars,
                plugin::Phase::AfterTest,
                Some(test.id()),
            )?;
        }
    }
    Ok(())
}

fn resolve_read_values(
    built: &mut Materialized<'_>,
    specs: &BTreeMap<String, ReadValue>,
) -> Result<Value> {
    // Scan each requested file once, keeping only one source document in memory.
    let mut groups = BTreeMap::new();
    for (name, spec) in specs {
        let rel = paths::game_relative(&spec.file)?;
        groups
            .entry(rel)
            .or_insert_with(Vec::new)
            .push((name, spec));
    }
    let mut values = BTreeMap::new();
    for (rel, requests) in groups {
        let snap = built.input(&rel)?.ok_or_else(|| missing(&rel))?;
        let text = snap.text()?;
        let blocks = ndf::scan(&text).map_err(|e| e.at(&rel))?;
        for (name, spec) in requests {
            values.insert(name.clone(), read_value(&text, &blocks, &rel, name, spec)?);
        }
    }
    // Keep template object iteration in the original key order.
    Ok(Value::Object(values.into_iter().collect()))
}

fn read_value(
    text: &str,
    blocks: &[ndf::Block<'_>],
    rel: &str,
    name: &str,
    spec: &ReadValue,
) -> Result<Value> {
    for cand in
        std::iter::once(spec.path.as_str()).chain(spec.fallback_paths.iter().map(String::as_str))
    {
        let parts = ndf::read::split_path(cand).map_err(|e| e.at(rel))?;
        let Some((head, tail)) = parts.split_first() else {
            continue;
        };
        let block = match ndf::read::select_block(blocks, head) {
            Ok(b) => b,
            Err(e) if e.code.as_deref() == Some("E16") => continue,
            Err(e) => return Err(e.at(rel)),
        };
        if tail.is_empty() {
            let blk_src = &text[block.span.clone()];
            let mut lex = ndf::Lexer::new(blk_src, 0);
            let mut after_is = None;
            while let Ok(tok) = lex.next_token() {
                if tok.kind == ndf::Kind::Eof {
                    break;
                }
                if tok.kind == ndf::Kind::Word && tok.text == "is" {
                    after_is = Some(blk_src[tok.end..].trim());
                    break;
                }
            }
            return Ok(ndf::values::parse_scalar(after_is.unwrap_or(blk_src)).value);
        }
        let blk_src = &text[block.span.clone()];
        match ndf::read::path_segments(blk_src, tail) {
            Ok(r) => {
                return Ok(ndf::values::parse_scalar(&blk_src[r]).value);
            }
            Err(e) if e.code.as_deref() == Some("E16") => continue,
            Err(e) => return Err(e.at(rel)),
        }
    }
    Err(Diagnostic::new(
        "SelectorError",
        format!(
            "readValues.{name} could not find '{}' in '{rel}'.",
            spec.path
        ),
        t!(ndf_selector_hint),
    )
    .at(rel)
    .code("E16"))
}

fn resolve_str(raw: &str, vars: &Value) -> Result<String> {
    let v = templates::resolve_resolved(&json!(raw), vars)?;
    Ok(v.as_str().map_or_else(|| v.to_string(), str::to_owned))
}

fn merge_localisation_csv(
    base: Option<&str>,
    current: &str,
    incoming: &str,
    target: &str,
    current_contributors: &[Contributor],
    incoming_contributors: &[Contributor],
) -> Result<String> {
    let parse_rows = |src: &str| -> BTreeMap<String, String> {
        src.lines()
            .filter_map(text::localisation::row)
            .filter(|(k, _)| k != "TOKEN")
            .collect()
    };
    let base_rows = base.map(parse_rows).unwrap_or_default();
    let cur_rows = parse_rows(current);
    let mut dict = Dictionary::parse(current);
    for line in incoming.lines() {
        let Some((tok, inc_val)) = text::localisation::row(line) else {
            continue;
        };
        if tok == "TOKEN" {
            continue;
        }
        let base_val = base_rows.get(&tok);
        let cur_val = cur_rows.get(&tok);
        if base_val == Some(&inc_val) || cur_val == Some(&inc_val) {
            continue;
        }
        if cur_val != base_val {
            return Err(conflict(
                target,
                format!(
                    "Multiple contributors wrote conflicting localisation text for token '{tok}' in '{target}'."
                ),
            )
            .with(
                "contributors",
                json!({
                    "current": current_contributors,
                    "incoming": incoming_contributors
                }),
            ));
        }
        dict.upsert(&tok, &inc_val);
    }
    Ok(dict.render())
}

/// Declarative CSV localisation engine (native YMB feature replacing per-mod CSV boilerplate).
fn apply_localisation(
    built: &mut Materialized<'_>,
    project: usize,
    patch: Option<&Patch>,
    targets: &[ndf::ops::LocalisationTarget],
    owner_root: &Path,
    vars: &Value,
) -> Result<()> {
    let proj = &built.plan.projects[project];
    let mod_tag = vars.get("modTag").and_then(Value::as_str);
    for loc in targets {
        let rel = paths::game_relative(&resolve_str(&loc.file, vars)?)?;
        let existing = built.visible(&rel, project)?;
        let (source_text, obs_hash) = match &existing {
            Some(s) => (s.text()?, Some(s.hash.clone())),
            None if loc.create_if_missing.unwrap_or(false) => {
                ("\"TOKEN\";\"REFTEXT\"\n".to_owned(), None)
            }
            None if loc.optional => continue,
            None => return Err(missing(&rel)),
        };

        let csv_text = if let Some(src_path) = &loc.source {
            let resolved_src = resolve_str(src_path, vars)?;
            let abs = paths::resolve(owner_root, &resolved_src)?;
            let csv_bytes = paths::read_limited(&abs, 16 << 20)?;
            Some(String::from_utf8(csv_bytes).map_err(|_| {
                Diagnostic::new("InputError", t!(sdk_not_utf8), t!(common_fix_config)).at(&abs)
            })?)
        } else {
            None
        };

        let updated = if loc.update_existing_only {
            let mut rows = BTreeMap::new();
            if let Some(csv_text) = &csv_text {
                let mut parsed = Dictionary::parse("\"TOKEN\";\"REFTEXT\"\n");
                parsed.merge_csv(csv_text, mod_tag)?;
                for line in parsed.render().lines() {
                    if let Some((k, v)) = text::localisation::row(line)
                        && k != "TOKEN"
                    {
                        rows.insert(k, v);
                    }
                }
            }
            for (tok, txt) in &loc.rows {
                let rt = resolve_str(tok, vars)?;
                let rv = resolve_str(txt, vars)?;
                text::localisation::validate_token(&rt)?;
                rows.insert(rt, rv);
            }
            let groups: Vec<Vec<String>> = loc
                .require_together
                .iter()
                .map(|g| {
                    g.iter()
                        .map(|s| resolve_str(s, vars))
                        .collect::<Result<Vec<_>>>()
                })
                .collect::<Result<Vec<_>>>()?;
            Dictionary::update_existing(&source_text, &rows, &groups)?
        } else {
            let mut dict = Dictionary::parse(&source_text);
            if let Some(csv_text) = &csv_text {
                dict.merge_csv(csv_text, mod_tag)?;
            }
            for (tok, txt) in &loc.rows {
                let rt = resolve_str(tok, vars)?;
                let rv = resolve_str(txt, vars)?;
                text::localisation::validate_token(&rt)?;
                dict.upsert(&rt, &rv);
            }
            let rendered = dict.render();
            (rendered != source_text || existing.is_none()).then_some(rendered)
        };

        if let Some(next_text) = updated {
            let snap = built.store.put(next_text, ContentKind::Text)?;
            let obs = obs_hash
                .as_deref()
                .map_or(Observed::Absent, Observed::Present);
            built.combine(
                Output {
                    target: rel,
                    content: Some(snap),
                    contributors: vec![contributor(proj, patch, None)],
                    source_type: "localisation".into(),
                    preserve: false,
                },
                project,
                obs,
                &[],
            )?;
        }
    }
    Ok(())
}

// --- Declarative NDF Target Patching (Parallel + Cached) ---

struct PatchWork<'a> {
    key: PatchRef,
    target: &'a Target,
    variables: Arc<Value>,
}

#[derive(Serialize, Deserialize)]
struct CachedPatch {
    hash: String,
    notices: Vec<Value>,
}

fn apply_ndf_targets(
    built: &mut Materialized<'_>,
    project: usize,
    grouped: BTreeMap<String, (String, Vec<PatchWork>)>,
    file_owners: &HashMap<String, PatchRef>,
) -> Result<()> {
    if grouped.is_empty() {
        return Ok(());
    }
    let plan = built.plan;
    let proj = &plan.projects[project];

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct ExpandedWork<'a> {
        #[serde(skip)]
        key: PatchRef,
        patch: &'a str,
        patch_config_path: String,
        operation_lines: &'a [usize],
        ops: Vec<(ndf::ops::Operation, usize)>,
    }

    struct Job<'a> {
        target: String,
        base: Snapshot,
        works: Vec<ExpandedWork<'a>>,
        cache_key: String,
    }

    let mut jobs = Vec::with_capacity(grouped.len());
    let mut errs = Vec::new();
    let push_target_err = |errs: &mut Vec<Diagnostic>,
                           works: &[PatchWork<'_>],
                           make: &dyn Fn() -> Box<Diagnostic>| {
        let mut emitted = HashSet::new();
        // When optional skipping is active, report every optional patch in `works` so
        // `drop_optional` drops them in one pass; otherwise report a single clean error
        // (preserving E8 instead of wrapping duplicate missing-file errors in E37).
        if !plan.selection.require_all {
            for w in works {
                if plan.patch(w.key).config.optional && emitted.insert(w.key) {
                    let patch = plan.patch(w.key);
                    errs.push(
                        *make()
                            .with("modId", &proj.config.id)
                            .with("patchId", &patch.config.id),
                    );
                }
            }
        }
        if emitted.is_empty() {
            let patch = plan.patch(works[0].key);
            errs.push(
                *make()
                    .with("modId", &proj.config.id)
                    .with("patchId", &patch.config.id),
            );
        }
    };
    for (fk, (rel, works)) in grouped {
        if file_owners.contains_key(&fk) {
            push_target_err(&mut errs, &works, &|| {
                conflict(
                    &rel,
                    format!("File operations and NDF targets cannot both own '{rel}'."),
                )
            });
            continue;
        }
        let base = match built.visible(&rel, project) {
            Ok(Some(b)) => b,
            Ok(None) => {
                push_target_err(&mut errs, &works, &|| missing(&rel));
                continue;
            }
            Err(e) => {
                push_target_err(&mut errs, &works, &|| e.clone());
                continue;
            }
        };

        let mut expanded_works = Vec::with_capacity(works.len());
        let mut failed = false;
        for w in works {
            let patch = plan.patch(w.key);
            match ndf::ops::expand_resolved(&w.target.operations, &w.variables) {
                Ok(ops) => {
                    expanded_works.push(ExpandedWork {
                        key: w.key,
                        patch: &patch.config.id,
                        patch_config_path: paths::display(&patch.config_path),
                        operation_lines: &w.target.operation_lines,
                        ops,
                    });
                }
                Err(e) => {
                    errs.push(
                        *e.at(&patch.config_path)
                            .with("modId", &proj.config.id)
                            .with("patchId", &patch.config.id),
                    );
                    failed = true;
                    break;
                }
            }
        }
        if failed {
            continue;
        }
        let cache_key = if plan.selection.use_cache {
            // Hash borrowed operations directly, without a second JSON value tree.
            let mut hasher = ymb_sdk::HashingWriter::new(std::io::sink());
            serde_json::to_writer(
                &mut hasher,
                &(
                    metadata::BUILD_ID,
                    &base.hash,
                    &proj.config.id,
                    &proj.config.name,
                    &rel,
                    &expanded_works,
                ),
            )
            .unwrap();
            hasher.into_inner().2
        } else {
            String::new()
        };
        jobs.push(Job {
            target: rel,
            base,
            works: expanded_works,
            cache_key,
        });
    }
    if let Some(err) = Diagnostic::group(errs) {
        return Err(err);
    }

    type PatchJobOut = (String, Snapshot, String, Vec<PatchRef>, Vec<Value>, bool);
    let results: Vec<Result<PatchJobOut>> = parallel::map(
        &jobs,
        plan.context.config.settings.parallel_limits(),
        |j| (j.base.bytes as usize).saturating_mul(3),
        |j| {
            let keys: Vec<PatchRef> = j.works.iter().map(|w| w.key).collect();
            if let Some(raw) = built.cache.read_bytes("patch", &j.cache_key)?
                && let Some(nl) = raw.iter().position(|&b| b == b'\n')
                && let Ok(meta) = serde_json::from_slice::<CachedPatch>(&raw[..nl])
                && let body = &raw[nl + 1..]
                && hash(body) == meta.hash
            {
                let snap = built.store.put(body, ContentKind::Text)?;
                built.store.mark_validated(&snap);
                return Ok((
                    j.target.clone(),
                    snap,
                    j.base.hash.clone(),
                    keys,
                    meta.notices,
                    true,
                ));
            }
            let src = j.base.text()?;
            let mut doc = ndf::Document::new(&src).map_err(|e| e.at(&j.target))?;
            let mut all_notices = Vec::new();
            for w in &j.works {
                let identity = ndf::ops::Identity {
                    mod_id: proj.config.id.clone(),
                    mod_name: proj.config.name.clone(),
                    patch_id: w.patch.to_owned(),
                    path: j.target.clone(),
                    patch_config_path: Some(w.patch_config_path.clone()),
                    operation_lines: w.operation_lines.to_vec(),
                };
                for (op, idx) in &w.ops {
                    ndf::patch::apply_operation(&mut doc, op, &identity, *idx, &mut all_notices)
                        .map_err(|e| identity.attach(e, *idx))?;
                }
            }
            let rendered = doc.render();
            ndf::validate(&rendered).map_err(|e| e.at(&j.target))?;
            let snap = built.store.put(&rendered, ContentKind::Text)?;
            built.store.mark_validated(&snap);
            let notices: Vec<Value> = all_notices
                .into_iter()
                .map(|n| serde_json::to_value(n).unwrap())
                .collect();
            if built.cache.enabled {
                let mut entry = serde_json::to_vec(&CachedPatch {
                    hash: snap.hash.clone(),
                    notices: notices.clone(),
                })
                .unwrap();
                entry.push(b'\n');
                entry.extend_from_slice(rendered.as_bytes());
                let _ = built
                    .cache
                    .write(&built.store, "patch", &j.cache_key, entry);
            }
            Ok((
                j.target.clone(),
                snap,
                j.base.hash.clone(),
                keys,
                notices,
                false,
            ))
        },
    );

    let mut errs = Vec::new();
    for res in results {
        match res {
            Ok((target, snap, base_hash, keys, notices, hit)) => {
                if hit {
                    built.metrics.patch_cache_hits += 1;
                } else {
                    built.metrics.patch_cache_misses += 1;
                }
                built.notices.extend(notices);
                if snap.hash != base_hash {
                    let mut contributors = Vec::new();
                    for k in keys {
                        let c = contributor(proj, Some(plan.patch(k)), None);
                        if !contributors.contains(&c) {
                            contributors.push(c);
                        }
                    }
                    built.combine(
                        Output {
                            target,
                            content: Some(snap),
                            contributors,
                            source_type: "patch".into(),
                            preserve: false,
                        },
                        project,
                        Observed::Present(&base_hash),
                        &[],
                    )?;
                }
            }
            Err(e) => errs.push(*e),
        }
    }
    if let Some(err) = Diagnostic::group(errs) {
        return Err(err);
    }
    Ok(())
}

// --- Declarative File Operations ---

fn apply_file_ops(
    built: &mut Materialized<'_>,
    key: PatchRef,
    vars: &Value,
    owners: &mut HashMap<String, PatchRef>,
) -> Result<()> {
    let plan = built.plan;
    let proj = &plan.projects[key.project];
    let patch = plan.patch(key);

    for op in &patch.config.files {
        if op.op == "remove" {
            let target = paths::game_relative(&resolve_str(op.target.as_ref().unwrap(), vars)?)?;
            let mut candidates = inputs::files(&built.plan.context, &built.manifest, &target)?;
            for o in built.outputs.values() {
                if o.target.eq_ignore_ascii_case(&target)
                    || paths::key(&o.target).starts_with(&format!("{}/", paths::key(&target)))
                {
                    candidates
                        .entry(paths::key(&o.target))
                        .or_insert_with(|| o.target.clone());
                }
            }
            let mut count = 0;
            for (tk, t) in candidates {
                let existing = built.visible(&t, key.project)?;
                if existing.is_none() {
                    continue;
                }
                check_owner(plan, owners, key, &t)?;
                let obs_h = existing.map(|s| s.hash);
                let obs = obs_h.as_deref().map_or(Observed::Absent, Observed::Present);
                built.combine(
                    Output {
                        target: t,
                        content: None,
                        contributors: vec![contributor(proj, Some(patch), None)],
                        source_type: "file".into(),
                        preserve: true,
                    },
                    key.project,
                    obs,
                    &[],
                )?;
                owners.insert(tk, key);
                count += 1;
            }
            if let Some(exp) = &op.expect
                && count != exp.files
            {
                return Err(conflict(
                    &target,
                    format!(
                        "File operation expected {} files, found {count}.",
                        exp.files
                    ),
                ));
            }
            if count == 0 {
                built.notices.push(json!({
                    "code": "W10",
                    "modId": proj.config.id,
                    "patchId": patch.config.id,
                    "path": target,
                    "reason": t!(common_already_absent)
                }));
            }
            continue;
        }

        let src = op.source.as_ref().unwrap();
        let src_rel = paths::relative(&resolve_str(&src.path, vars)?)?;
        let dest = paths::game_relative(&resolve_str(op.destination.as_ref().unwrap(), vars)?)?;
        let entries: Vec<(Option<PathBuf>, Option<String>, String)> = if src.root == "game" {
            let rel_src = paths::game_relative(&src_rel)?;
            let found = inputs::files(&built.plan.context, &built.manifest, &rel_src)?;
            if found.is_empty() {
                return Err(missing(&rel_src)
                    .with("modId", &proj.config.id)
                    .with("patchId", &patch.config.id));
            }
            found
                .into_values()
                .map(|rel_file| {
                    let target_path = if paths::key(&rel_file) == paths::key(&rel_src) {
                        dest.clone()
                    } else {
                        let sub = paths::strip_prefix(Path::new(&rel_src), Path::new(&rel_file))
                            .ok_or_else(|| missing(&rel_file))?
                            .to_string_lossy()
                            .replace('\\', "/");
                        paths::game_relative(&format!("{dest}/{sub}"))?
                    };
                    Ok((None, Some(rel_file), target_path))
                })
                .collect::<Result<Vec<_>>>()?
        } else {
            let src_root = match src.root.as_str() {
                "patch" => patch.root.clone(),
                "mod" => proj.config_root.clone(),
                "exampleAssets" => plan
                    .context
                    .game
                    .parent()
                    .unwrap_or(&plan.context.game)
                    .join("ExampleAssets"),
                _ => unreachable!(),
            };
            let src_abs = paths::resolve(&src_root, &src_rel)?;
            if src_abs.is_file() {
                vec![(Some(src_abs), None, dest.clone())]
            } else if src_abs.is_dir() {
                paths::walk(&src_abs, true)?
                    .into_iter()
                    .map(|p| {
                        let sub = p
                            .strip_prefix(&src_abs)
                            .unwrap()
                            .to_string_lossy()
                            .replace('\\', "/");
                        Ok((
                            Some(p),
                            None,
                            paths::game_relative(&format!("{dest}/{sub}"))?,
                        ))
                    })
                    .collect::<Result<Vec<_>>>()?
            } else {
                return Err(missing(&src_rel)
                    .with("modId", &proj.config.id)
                    .with("patchId", &patch.config.id));
            }
        };

        if let Some(exp) = &op.expect
            && entries.len() != exp.files
        {
            return Err(conflict(
                &dest,
                format!(
                    "File operation expected {} files, found {}.",
                    exp.files,
                    entries.len()
                ),
            ));
        }

        for (file_path, game_rel, target) in entries {
            let existing = built.visible(&target, key.project)?;
            if op.op == "add" && existing.is_some() {
                return Err(conflict(
                    &target,
                    format!("File add target '{target}' already exists."),
                ));
            }
            if op.op == "replace" && existing.is_none() {
                return Err(missing(&target)
                    .with("modId", &proj.config.id)
                    .with("patchId", &patch.config.id));
            }
            check_owner(plan, owners, key, &target)?;
            let kind = if is_text(&target) {
                ContentKind::Text
            } else {
                ContentKind::Binary
            };
            let raw_snap = if let Some(rel_game) = game_rel {
                built.input(&rel_game)?.ok_or_else(|| missing(&rel_game))?
            } else {
                built.store.import_file(file_path.as_ref().unwrap(), kind)?
            };
            let do_template =
                !matches!(src.root.as_str(), "game" | "exampleAssets") && is_ndf(&target);
            let snap = template_snapshot(&built.store, &raw_snap, &target, vars, do_template)?;
            let obs_h = existing.map(|s| s.hash);
            let obs = obs_h.as_deref().map_or(Observed::Absent, Observed::Present);
            built.combine(
                Output {
                    target: target.clone(),
                    content: Some(snap),
                    contributors: vec![contributor(proj, Some(patch), None)],
                    source_type: "file".into(),
                    preserve: !do_template,
                },
                key.project,
                obs,
                &[],
            )?;
            owners.insert(paths::key(&target), key);
        }
    }
    Ok(())
}

fn template_snapshot(
    store: &Store,
    input: &Snapshot,
    target: &str,
    vars: &Value,
    template: bool,
) -> Result<Snapshot> {
    let output = if template {
        let text = resolve_str(&input.text()?, vars)?;
        store.put(text, ContentKind::Text)?
    } else {
        input.clone()
    };
    if is_ndf(target) {
        store.validate_ndf(&output, target)?;
    }
    Ok(output)
}

fn check_owner(
    plan: &Plan,
    owners: &HashMap<String, PatchRef>,
    cur: PatchRef,
    target: &str,
) -> Result<()> {
    let Some(&prev) = owners.get(&paths::key(target)) else {
        return Ok(());
    };
    if prev == cur || patch_after(plan, cur, prev) {
        return Ok(());
    }
    Err(conflict(
        target,
        format!("Multiple patches write file '{target}' without ordering."),
    ))
}

fn patch_after(plan: &Plan, later: PatchRef, earlier: PatchRef) -> bool {
    let (mut stack, mut seen) = (vec![later], HashSet::new());
    while let Some(k) = stack.pop() {
        if !seen.insert(k) {
            continue;
        }
        if let Some(deps) = plan.patch_dependencies.get(&k) {
            if deps.contains(&earlier) {
                return true;
            }
            stack.extend(deps);
        }
    }
    false
}

// Keep only unresolved expectations. A full-game scan can contain millions
// of unrelated identifiers, none of which need to be allocated.
fn collect_ndf_refs(text: &str, missing: &mut HashSet<&str>) -> Result<()> {
    let mut lex = ndf::Lexer::new(text, 0);
    let mut pending: Option<&str> = None;
    while !missing.is_empty() {
        let tok = lex.next_token()?;
        if let Some(word) = pending.take()
            && tok.text != "is"
            && tok.text != "="
        {
            missing.remove(word);
            if let Some(rest) = word.strip_prefix("~/") {
                missing.remove(rest);
            } else if let Some(rest) = word.strip_prefix("$/") {
                missing.remove(rest.rsplit('/').next().unwrap_or(rest));
            }
        }
        if tok.kind == ndf::Kind::Eof {
            break;
        }
        if tok.kind == ndf::Kind::Word
            && !matches!(tok.text, "export" | "private" | "unnamed" | "is")
        {
            pending = Some(tok.text);
        }
    }
    Ok(())
}

fn check_references(built: &mut Materialized<'_>) -> Result<()> {
    let required = std::mem::take(&mut built.expected_refs);
    let mut missing: HashSet<_> = required.iter().map(|(_, name, _)| name.as_str()).collect();
    if missing.is_empty() {
        return Ok(());
    }
    for out in built.outputs.values() {
        if let Some(s) = &out.content
            && is_ndf(&out.target)
        {
            collect_ndf_refs(&s.text()?, &mut missing)?;
            if missing.is_empty() {
                return Ok(());
            }
        }
    }
    let mut untouched = Vec::new();
    for folder in ["GameData", "CommonData"] {
        for (key, rel) in inputs::files(&built.plan.context, &built.manifest, folder)? {
            if is_ndf(&rel) && !built.outputs.contains_key(&key) {
                untouched.push((key, rel));
            }
        }
    }
    if !untouched.is_empty() {
        let limit =
            (built.plan.context.config.settings.memory_budget_mib as u64).saturating_mul(1 << 20);
        let remaining = Mutex::new(missing);
        let done = AtomicBool::new(false);
        let scan_errs: Vec<_> = parallel::map(
            &untouched,
            built.plan.context.config.settings.parallel_limits(),
            |_| 256 << 10,
            |(key, rel)| -> Result<()> {
                if done.load(Ordering::Acquire) {
                    return Ok(());
                }
                let tracked = built
                    .manifest_index
                    .get(key)
                    .map(|&i| &built.manifest.entries[i]);
                let Some(source) = inputs::lookup(&built.plan.context, rel, tracked)? else {
                    return Ok(());
                };
                let Ok(text) = String::from_utf8(source.file.read_limited(limit)?) else {
                    return Ok(());
                };
                let mut local: HashSet<&str> = {
                    let guard = remaining.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.is_empty() {
                        done.store(true, Ordering::Release);
                        return Ok(());
                    }
                    guard.iter().copied().collect()
                };
                let before = local.len();
                let _ = collect_ndf_refs(&text, &mut local);
                if local.len() < before {
                    let mut guard = remaining.lock().unwrap_or_else(|e| e.into_inner());
                    guard.retain(|name| local.contains(name));
                    if guard.is_empty() {
                        done.store(true, Ordering::Release);
                    }
                }
                Ok(())
            },
        )
        .into_iter()
        .filter_map(|r| r.err().map(|e| *e))
        .collect();
        if let Some(err) = Diagnostic::group(scan_errs) {
            return Err(err);
        }
        missing = remaining.into_inner().unwrap_or_else(|e| e.into_inner());
    }
    if missing.is_empty() {
        return Ok(());
    }
    let mut errs = Vec::new();
    for (file, name, patch_path) in &required {
        if missing.contains(name.as_str()) {
            errs.push(
                *Diagnostic::new(
                    "SelectorError",
                    format!("Expected NDF symbol '{name}' (from '{file}') to be referenced."),
                    "Ensure another file references this symbol or remove expect.referenced.",
                )
                .at(patch_path)
                .code("E15"),
            );
        }
    }
    if let Some(err) = Diagnostic::group(errs) {
        return Err(err);
    }
    Ok(())
}
