use crate::{
    config::Context,
    plan::{Selection, matches, matches_patch},
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
use ymb_sdk::{Diagnostic, Result, hash, is_sha256_hex, metadata, parallel, paths, t};

pub const MAX_METADATA_BYTES: usize = 64 * 1024 * 1024;

fn yes() -> bool {
    true
}
fn present_str() -> String {
    "present".into()
}

pub fn checked_metadata(bytes: Vec<u8>, path: &Path) -> Result<Vec<u8>> {
    if bytes.len() > MAX_METADATA_BYTES {
        return Err(Diagnostic::new(
            "InputError",
            "Recovery metadata exceeds the 64 MiB limit.",
            "Reduce selected output size or split projects.",
        )
        .at(path)
        .code("E26"));
    }
    Ok(bytes)
}

// --- Native Operation Lock (backed by std::fs::File::try_lock) ---

pub struct OperationLock {
    _guard: paths::FileLock,
}

impl OperationLock {
    pub fn acquire(context: &Context, command: &str) -> Result<Self> {
        let lock_file = context.lock.join("operation.lock");
        let note = format!("{} ({command})", std::process::id());
        let guard = paths::FileLock::try_acquire(&lock_file, &note)?;
        Ok(Self { _guard: guard })
    }

    pub fn is_locked(lock_dir: &Path) -> bool {
        let p = lock_dir.join("operation.lock");
        let Ok(file) = fs::OpenOptions::new().read(true).write(true).open(&p) else {
            return false;
        };
        match file.try_lock() {
            Ok(()) => {
                let _ = file.unlock();
                false
            }
            Err(_) => true,
        }
    }

    pub fn read_owner(lock_dir: &Path) -> Option<String> {
        if !Self::is_locked(lock_dir) {
            return None;
        }
        let owner_path = paths::FileLock::owner_file(&lock_dir.join("operation.lock"));
        let txt = fs::read_to_string(owner_path).ok()?;
        let t = txt.trim();
        (!t.is_empty()).then(|| t.to_owned())
    }
}

// --- Manifest & Originals ---

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Contributor {
    pub mod_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mod_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generator_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestEntry {
    pub target_relative_path: String,
    pub backup_file_name: String,
    #[serde(default = "yes")]
    pub original_exists: bool,
    #[serde(default = "present_str")]
    pub expected_state: String,
    #[serde(default)]
    pub original_content_hash: Option<String>,
    #[serde(default)]
    pub synced_content_hash: Option<String>,
    pub contributors: Vec<Contributor>,
}

impl ManifestEntry {
    pub(crate) fn matches_original(&self, digest: &str) -> bool {
        self.original_exists
            && match &self.original_content_hash {
                Some(expected) => digest == expected,
                // Legacy manifests bind the original checksum to its target in the filename.
                None => {
                    self.backup_file_name
                        == backup_name(
                            &self.target_relative_path,
                            digest,
                            self.backup_file_name.ends_with(".ndf"),
                        )
                }
            }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    pub entries: Vec<ManifestEntry>,
}

impl Manifest {
    pub fn load(context: &Context) -> Result<Self> {
        let path = context.state.join("manifest.json");
        paths::assert_no_links(&context.state, &path)?;
        if !path.try_exists().map_err(|e| Diagnostic::io(&path, e))? {
            let originals = context.state.join("originals");
            paths::assert_no_links(&context.state, &originals)?;
            let any = originals.is_dir()
                && fs::read_dir(&originals)
                    .map_err(|e| Diagnostic::io(&originals, e))?
                    .next()
                    .is_some();
            if any || context.state.join("manifest.json.bak").exists() {
                return Err(recovery(
                    &path,
                    "Recovery files exist but manifest.json is missing.",
                ));
            }
            return Ok(Self::default());
        }
        let bytes = paths::read_limited(&path, MAX_METADATA_BYTES as u64)?;
        let manifest: Self = serde_json::from_slice(&bytes)
            .map_err(|e| recovery(&path, format!("Cannot read recovery manifest: {e}")))?;
        if manifest.version.unwrap_or(1) != metadata::STATE_VERSION {
            return Err(recovery(&path, "Unsupported recovery state format."));
        }
        let mut seen = HashSet::new();
        for e in &manifest.entries {
            if paths::game_relative(&e.target_relative_path)
                .ok()
                .as_deref()
                != Some(e.target_relative_path.as_str())
                || !valid_backup_name(&e.backup_file_name)
                || !seen.insert(paths::key(&e.target_relative_path))
                || !matches!(e.expected_state.as_str(), "present" | "absent")
                || e.contributors.is_empty()
                || e.contributors.iter().any(|c| c.mod_id.trim().is_empty())
                || e.original_content_hash
                    .as_deref()
                    .is_some_and(|h| !is_sha256_hex(h))
                || e.synced_content_hash
                    .as_deref()
                    .is_some_and(|h| !is_sha256_hex(h))
            {
                return Err(recovery(
                    &path,
                    "Recovery manifest contains invalid or duplicate target.",
                ));
            }
        }
        Ok(manifest)
    }

    pub fn map(&self) -> BTreeMap<String, ManifestEntry> {
        self.entries
            .iter()
            .map(|e| (paths::key(&e.target_relative_path), e.clone()))
            .collect()
    }

    pub fn validate_backups(&self, context: &Context) -> Result<()> {
        self.check_originals(context, false)?;
        let entries: Vec<_> = self.entries.iter().filter(|e| e.original_exists).collect();
        for res in parallel::map(
            &entries,
            context.config.settings.parallel_limits(),
            |e| parallel::Cost {
                memory_bytes: 64 << 10,
                work_bytes: fs::metadata(context.state.join("originals").join(&e.backup_file_name))
                    .map_or(0, |m| m.len() as usize),
            },
            |e| original_backup(context, e),
        ) {
            res?;
        }
        Ok(())
    }

    pub fn validate_cleanup(&self, context: &Context) -> Result<()> {
        if !self.entries.is_empty() {
            return Err(Diagnostic::new(
                "CommandError",
                "Saved originals are still needed by synced files.",
                "Run 'YMB recover' before 'YMB cleanup --all'.",
            ));
        }
        if !context
            .state
            .try_exists()
            .map_err(|e| Diagnostic::io(&context.state, e))?
        {
            return Ok(());
        }
        for item in fs::read_dir(&context.state).map_err(|e| Diagnostic::io(&context.state, e))? {
            let item = item.map_err(|e| Diagnostic::io(&context.state, e))?;
            if item.file_name() != "manifest.json" && item.file_name() != "originals" {
                return Err(Diagnostic::new(
                    "CommandError",
                    "Unrecognized file inside recovery state directory.",
                    "Move or remove it manually before running cleanup --all.",
                )
                .at(item.path()));
            }
        }
        self.check_originals(context, true)
    }

    pub fn remove_empty_state(context: &Context) -> Result<()> {
        Self::load(context)?.validate_cleanup(context)?;
        for (path, is_dir) in [
            (context.state.join("originals"), true),
            (context.state.join("manifest.json"), false),
            (context.state.clone(), true),
        ] {
            let res = if is_dir {
                fs::remove_dir(&path)
            } else {
                fs::remove_file(&path)
            };
            if let Err(err) = res
                && err.kind() != std::io::ErrorKind::NotFound
            {
                return Err(Diagnostic::io(&path, err));
            }
        }
        Ok(())
    }

    fn check_originals(&self, context: &Context, removing: bool) -> Result<()> {
        let root = paths::resolve(&context.state, "originals")?;
        let files = match fs::read_dir(&root) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(Diagnostic::io(&root, e)),
        };
        let known: HashSet<_> = self
            .entries
            .iter()
            .filter(|e| e.original_exists)
            .map(|e| e.backup_file_name.as_str())
            .collect();
        for item in files {
            let item = item.map_err(|e| Diagnostic::io(&root, e))?;
            let name = item.file_name();
            if let Some(s) = name.to_str()
                && valid_backup_name(s)
            {
                if !known.contains(s) {
                    return Err(recovery(
                        &item.path(),
                        "Unlisted original backup file found.",
                    ));
                }
            } else if removing {
                return Err(Diagnostic::new(
                    "CommandError",
                    "Unrecognized file in originals/.",
                    "Inspect before cleanup --all.",
                )
                .at(item.path()));
            }
        }
        Ok(())
    }
}

pub fn selected(entry: &ManifestEntry, selection: &Selection) -> bool {
    entry
        .contributors
        .iter()
        .any(|c| contributor_selected(c, selection))
}

pub fn contributor_selected(owner: &Contributor, selection: &Selection) -> bool {
    let patch = owner.patch_id.as_deref().unwrap_or("");
    matches(
        &selection.mod_filters,
        &owner.mod_id,
        owner.mod_name.as_deref().unwrap_or(&owner.mod_id),
    ) && matches_patch(
        &selection.patch_filters,
        &owner.mod_id,
        patch,
        owner.patch_name.as_deref().unwrap_or(patch),
    )
}

pub fn original_backup(context: &Context, entry: &ManifestEntry) -> Result<PathBuf> {
    let root = context.state.join("originals");
    let path = paths::resolve(&root, &entry.backup_file_name)?;
    if !entry.original_exists {
        return Err(recovery(&path, t!(cli_backup_absent)));
    }
    match file_hash(&path)? {
        Some(actual) if entry.matches_original(&actual) => Ok(path),
        Some(_) => Err(recovery(&path, t!(cli_backup_mismatch))),
        // A damaged, unreadable or linked backup must never be hidden by a base file.
        None => context
            .bases
            .lookup_matching_by(&entry.target_relative_path, |actual| {
                entry.matches_original(actual)
            })?
            .ok_or_else(|| {
                recovery(
                    &path,
                    t!(cli_backup_missing, target = entry.target_relative_path),
                )
            }),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackedState {
    Synced,
    Original,
    Changed,
}

pub fn classify(
    context: &Context,
    entry: &ManifestEntry,
) -> Result<(TrackedState, Option<String>)> {
    let path = context.target(&entry.target_relative_path)?;
    let actual = file_hash(&path)?;
    if (entry.expected_state == "absent" && actual.is_none())
        || (entry.expected_state == "present"
            && actual
                .as_ref()
                .is_some_and(|h| Some(h) == entry.synced_content_hash.as_ref()))
    {
        return Ok((TrackedState::Synced, actual));
    }
    if entry.expected_state == "present" && entry.synced_content_hash.is_none() && actual.is_some()
    {
        let limit = (context.config.settings.memory_budget_mib as u64).saturating_mul(1 << 20);
        if let Ok(bytes) = paths::read_limited(&path, limit)
            && let Ok(src) = std::str::from_utf8(&bytes)
            && unwrap_marked(src, &entry.target_relative_path, &entry.contributors)
                .ok()
                .flatten()
                .is_some()
        {
            return Ok((TrackedState::Synced, actual));
        }
    }
    if (!entry.original_exists && actual.is_none())
        || actual.as_deref().is_some_and(|h| entry.matches_original(h))
    {
        return Ok((TrackedState::Original, actual));
    }
    Ok((TrackedState::Changed, actual))
}

pub fn file_hash(path: &Path) -> Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.is_file() || paths::is_link_at(path, &meta) {
                return Err(recovery(path, "Protected target is not a regular file."));
            }
            paths::hash_file(path).map(Some)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Diagnostic::io(path, e)),
    }
}

pub fn backup_name(path: &str, bytes_hash: &str, text: bool) -> String {
    format!(
        "{}.{}",
        hash(format!("{path}:{bytes_hash}")),
        if text { "ndf" } else { "bin" }
    )
}

fn valid_backup_name(value: &str) -> bool {
    value
        .strip_suffix(".ndf")
        .or_else(|| value.strip_suffix(".bin"))
        .is_some_and(is_sha256_hex)
}

pub fn recovery(path: &Path, reason: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::new(
        "RecoveryError",
        reason,
        "Restore the affected files from a trusted backup or verify recovery state.",
    )
    .at(path)
}

// --- File Markers ---

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Marker {
    marker_id: String,
    marker_hash: String,
    builder_id: String,
    contributors: Vec<Contributor>,
}

pub fn comment_style(path: &str) -> Option<(&'static str, &'static str)> {
    let ext = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "ndf" | "c" | "cc" | "cpp" | "cs" | "h" | "js" | "rs" => Some(("// ", "")),
        "yaml" | "yml" | "py" | "toml" | "sh" => Some(("# ", "")),
        "ini" | "cfg" => Some(("; ", "")),
        "xml" | "html" | "md" => Some(("<!-- ", " -->")),
        _ => None,
    }
}

fn prolog_end(text: &str) -> usize {
    let bom = if text.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let rest = &text[bom..];
    if rest.starts_with("<?xml") || rest.starts_with("#!") {
        bom + rest.find('\n').map_or(rest.len(), |i| i + 1)
    } else {
        bom
    }
}

pub fn has_marker_header(bytes: &[u8], path: &str) -> bool {
    let Some((open, _)) = comment_style(path) else {
        return false;
    };
    let text = match std::str::from_utf8(bytes) {
        Ok(t) => t,
        Err(e) => match std::str::from_utf8(&bytes[..e.valid_up_to()]) {
            Ok(t) => t,
            Err(_) => return false,
        },
    };
    let split = prolog_end(text);
    text[split..]
        .trim_start_matches('\u{feff}')
        .starts_with(&format!("{open}YMB-START "))
}

pub fn marked_bytes(
    content: &[u8],
    path: &str,
    contributors: &[Contributor],
    root: &Path,
) -> Result<Vec<u8>> {
    let Some((open, close)) = comment_style(path) else {
        return Ok(content.to_vec());
    };
    let Ok(text) = std::str::from_utf8(content) else {
        return Ok(content.to_vec());
    };
    let marker_hash = hash(content);
    let root_str = root.to_string_lossy();
    let root_str = root_str.strip_prefix(r"\\?\").unwrap_or(&root_str);
    let marker = Marker {
        marker_id: hash(format!("{path}:{marker_hash}")),
        marker_hash,
        builder_id: hash(root_str)[..16].into(),
        contributors: contributors.to_vec(),
    };
    let mut payload = serde_json::to_string(&marker).unwrap();
    if close == " -->" {
        payload = payload.replace("--", r"\u002d\u002d");
    }
    let header = format!("{open}YMB-START {payload}{close}\n");
    let footer = format!("{open}YMB-END {payload}{close}\n");
    let split = prolog_end(text);
    let (prolog, body) = (&text[..split], &text[split..]);
    let mut out = Vec::with_capacity(text.len() + header.len() + footer.len() + 2);
    out.extend_from_slice(prolog.as_bytes());
    if !prolog.trim_start_matches('\u{feff}').is_empty() && !prolog.ends_with('\n') {
        out.push(b'\n');
    }
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(body.as_bytes());
    if !body.ends_with('\n') {
        out.push(b'\n');
    }
    out.extend_from_slice(footer.as_bytes());
    Ok(out)
}

pub fn unwrap_marked<'a>(
    content: &'a str,
    path: &str,
    owners: &[Contributor],
) -> Result<Option<Cow<'a, str>>> {
    let Some((open, close)) = comment_style(path) else {
        return Ok(None);
    };
    let split = prolog_end(content);
    let (prolog, rest) = (&content[..split], &content[split..]);
    let prefix = format!("{open}YMB-START ");
    if !rest.starts_with(&prefix) {
        return Ok(None);
    }
    let first_end = rest
        .find('\n')
        .ok_or_else(|| recovery(Path::new(path), "Tracked marker header is incomplete."))?;
    let first = rest[prefix.len()..first_end]
        .trim_end_matches('\r')
        .strip_suffix(close)
        .unwrap_or(&rest[prefix.len()..first_end]);
    let marker: Marker = serde_json::from_str(first)
        .map_err(|_| recovery(Path::new(path), "Tracked marker header is invalid."))?;
    let tail = rest.trim_end_matches(['\r', '\n']);
    let last_start = tail.rfind('\n').map_or(0, |i| i + 1);
    let end_prefix = format!("{open}YMB-END ");
    let last_raw = tail[last_start..]
        .strip_prefix(&end_prefix)
        .ok_or_else(|| recovery(Path::new(path), "Tracked marker footer is missing."))?;
    let last_raw = last_raw.strip_suffix(close).unwrap_or(last_raw);
    let last: Marker = serde_json::from_str(last_raw)
        .map_err(|_| recovery(Path::new(path), "Tracked marker footer is invalid."))?;
    fn owner_ids(list: &[Contributor]) -> HashSet<(&str, Option<&str>, Option<&str>)> {
        list.iter()
            .map(|o| {
                (
                    o.mod_id.as_str(),
                    o.patch_id.as_deref(),
                    o.generator_id.as_deref(),
                )
            })
            .collect()
    }
    if marker != last || !is_sha256_hex(&marker.marker_hash) || !is_sha256_hex(&marker.marker_id) {
        return Err(recovery(
            Path::new(path),
            "Tracked marker header and footer disagree.",
        ));
    }
    if owner_ids(&marker.contributors) != owner_ids(owners) {
        return Err(recovery(
            Path::new(path),
            "Tracked marker owners disagree with manifest.",
        ));
    }
    let with_nl = &rest[first_end + 1..last_start];
    let no_nl = with_nl.strip_suffix('\n').unwrap_or(with_nl);
    let variants = [with_nl, no_nl, no_nl.strip_suffix('\r').unwrap_or(no_nl)];
    if hash(format!("{path}:{}", marker.marker_hash)) == marker.marker_id {
        if prolog.is_empty() {
            if let Some(body) = variants.into_iter().find(|t| hash(t) == marker.marker_hash) {
                return Ok(Some(Cow::Borrowed(body)));
            }
        } else {
            for p in [prolog, prolog.strip_suffix('\n').unwrap_or(prolog)] {
                for body in variants {
                    let combined = format!("{p}{body}");
                    if hash(&combined) == marker.marker_hash {
                        return Ok(Some(Cow::Owned(combined)));
                    }
                }
            }
        }
    }
    Err(recovery(
        Path::new(path),
        "Tracked marked output was edited externally.",
    ))
}

// --- Journaled Crash-Recoverable Transactions ---

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Root {
    Game,
    State,
    Mods,
    Work,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ProtectedFile {
    root: Root,
    path: String,
    existed: bool,
    snapshot: Option<String>,
    hash: Option<String>,
    #[serde(default)]
    postimages: Vec<Option<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct DirectorySwap {
    path: String,
    previous: String,
    existed: bool,
    previous_hash: Option<String>,
    published_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Journal {
    version: u32,
    command: String,
    roots: Vec<String>,
    committed: bool,
    files: Vec<ProtectedFile>,
    directories: Vec<DirectorySwap>,
}

pub struct Transaction {
    context: Context,
    journal: Journal,
}

impl Transaction {
    pub fn begin(context: &Context, command: &str) -> Result<Self> {
        if context
            .journal
            .try_exists()
            .map_err(|e| Diagnostic::io(&context.journal, e))?
        {
            return Err(recovery(&context.journal, t!(cli_pending_tx)));
        }
        let journal = Journal {
            version: metadata::JOURNAL_VERSION,
            command: command.into(),
            roots: root_identity(context),
            committed: false,
            files: Vec::new(),
            directories: Vec::new(),
        };
        let bytes = checked_metadata(
            serde_json::to_vec(&journal).unwrap(),
            &context.journal.join("transaction.json"),
        )?;
        let staged = paths::temporary_sibling(&context.journal);
        let setup = (|| -> Result<()> {
            fs::create_dir_all(staged.join("snapshots")).map_err(|e| Diagnostic::io(&staged, e))?;
            paths::write_atomic(&staged.join("transaction.json"), bytes)?;
            paths::rename(&staged, &context.journal)
                .map_err(|e| Diagnostic::io(&context.journal, e))
        })();
        if let Err(err) = setup {
            if let Some(p) = staged.parent()
                && staged.exists()
            {
                let _ = paths::remove_tree(p, &staged);
            }
            return Err(err);
        }
        Ok(Self {
            context: context.clone(),
            journal,
        })
    }

    fn save(&self) -> Result<()> {
        let p = self.context.journal.join("transaction.json");
        paths::write_atomic(
            &p,
            checked_metadata(serde_json::to_vec(&self.journal).unwrap(), &p)?,
        )
    }

    fn protect(
        &mut self,
        root: Root,
        path: &str,
        next: Option<String>,
        expected: Option<&Option<String>>,
    ) -> Result<Option<PathBuf>> {
        let rel = paths::relative(path)?;
        let abs = journal_path(&self.context, &root, &rel)?;
        let before = file_hash(&abs)?;
        if expected.is_some_and(|exp| *exp != before) {
            return Err(Diagnostic::new(
                "RecoveryError",
                "File changed on disk since pre-check.",
                "Retry after other writers finish.",
            )
            .at(&abs));
        }
        if let Some(file) = self
            .journal
            .files
            .iter_mut()
            .find(|f| f.root == root && paths::key(&f.path) == paths::key(&rel))
        {
            if before != file.hash && !file.postimages.contains(&before) {
                return Err(recovery(
                    &abs,
                    "Protected file changed outside this transaction.",
                ));
            }
            if before == next {
                return Ok(None);
            }
            if !file.postimages.contains(&next) {
                file.postimages.push(next);
                self.save()?;
            }
            return Ok(Some(abs));
        }
        if before == next {
            return Ok(None);
        }
        let snapshot = before
            .as_ref()
            .map(|_| format!("{}.bin", hash(format!("{root:?}:{rel}"))));
        if let Some(snap) = &snapshot {
            let dst = self.context.journal.join("snapshots").join(snap);
            if copy_atomic_hashed(&abs, &dst)? != *before.as_ref().unwrap() {
                return Err(recovery(&abs, "File changed while snapshotting preimage."));
            }
        }
        self.journal.files.push(ProtectedFile {
            root,
            path: rel,
            existed: before.is_some(),
            snapshot,
            hash: before,
            postimages: vec![next],
        });
        self.save()?;
        Ok(Some(abs))
    }

    pub fn write(&mut self, root: Root, path: &str, content: &[u8]) -> Result<()> {
        if let Some(abs) = self.protect(root, path, Some(hash(content)), None)? {
            paths::write_atomic(&abs, content)?;
        }
        Ok(())
    }

    pub fn set_file(
        &mut self,
        root: Root,
        path: &str,
        source: Option<&Path>,
        expected: Option<&Option<String>>,
    ) -> Result<Option<String>> {
        self.set_file_with_hash(root, path, source, None, expected)
    }

    pub fn set_file_with_hash(
        &mut self,
        root: Root,
        path: &str,
        source: Option<&Path>,
        source_hash: Option<&str>,
        expected: Option<&Option<String>>,
    ) -> Result<Option<String>> {
        let next = match (source, source_hash) {
            (Some(_), Some(h)) => Some(h.to_owned()),
            (Some(src), None) => Some(paths::hash_file(src)?),
            (None, _) => None,
        };
        if let Some(abs) = self.protect(root, path, next.clone(), expected)? {
            if let Some(src) = source {
                paths::copy_atomic(src, &abs)?;
            } else if let Err(e) = fs::remove_file(&abs)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(Diagnostic::io(&abs, e));
            }
        }
        Ok(next)
    }

    pub fn publish_preview(&mut self, staged: &Path) -> Result<()> {
        paths::assert_no_links(&self.context.work, staged)?;
        let dst = &self.context.output;
        let prev = paths::temporary_sibling(dst);
        let prev_name = prev.file_name().unwrap().to_string_lossy().into_owned();
        let existed = dst.try_exists().map_err(|e| Diagnostic::io(dst, e))?;
        let prev_hash = existed.then(|| tree_hash(dst, &self.context)).transpose()?;
        let pub_hash = tree_hash(staged, &self.context)?;
        self.journal.directories.push(DirectorySwap {
            path: "output".into(),
            previous: prev_name,
            existed,
            previous_hash: prev_hash,
            published_hash: pub_hash,
        });
        self.save()?;
        if existed {
            paths::rename(dst, &prev).map_err(|e| Diagnostic::io(dst, e))?;
        }
        paths::rename(staged, dst).map_err(|e| Diagnostic::io(dst, e))
    }

    pub fn complete(self, result: Result<()>) -> Result<()> {
        match result {
            Ok(()) => self.commit(),
            Err(err) => match self.rollback() {
                Ok(()) => Err(err),
                Err(rb) => {
                    let mut all = if err.related.is_empty() {
                        vec![*err]
                    } else {
                        err.related
                    };
                    all.push(*rb);
                    Err(Diagnostic::group(all).unwrap())
                }
            },
        }
    }

    pub fn commit(mut self) -> Result<()> {
        self.journal.committed = true;
        self.save()?;
        finish_journal(&self.context, &self.journal)
    }

    pub fn rollback(self) -> Result<()> {
        rollback_journal(&self.context, &self.journal)
    }
}

pub fn prepare_pending(context: &Context, read_only: bool) -> Result<bool> {
    if !context
        .journal
        .try_exists()
        .map_err(|e| Diagnostic::io(&context.journal, e))?
    {
        return Ok(false);
    }
    if read_only {
        return Err(
            Diagnostic::new("RecoveryError", t!(cli_pending_tx), t!(cli_pending_tx_hint))
                .at(&context.journal),
        );
    }
    recover_pending(context)
}

pub fn recover_pending(context: &Context) -> Result<bool> {
    if !context
        .journal
        .try_exists()
        .map_err(|e| Diagnostic::io(&context.journal, e))?
    {
        return Ok(false);
    }
    paths::assert_no_links(&context.journal, &context.journal)?;
    let jpath = context.journal.join("transaction.json");
    let bytes = paths::read_limited(&jpath, MAX_METADATA_BYTES as u64)?;
    let journal: Journal = serde_json::from_slice(&bytes)
        .map_err(|e| recovery(&jpath, format!("Corrupt transaction journal: {e}")))?;
    if journal.version != metadata::JOURNAL_VERSION || journal.roots != root_identity(context) {
        return Err(recovery(
            &jpath,
            "Transaction journal does not match this YMB installation.",
        ));
    }
    if journal.committed {
        finish_journal(context, &journal)?;
    } else {
        rollback_journal(context, &journal)?;
    }
    Ok(true)
}

fn finish_journal(context: &Context, journal: &Journal) -> Result<()> {
    for swap in &journal.directories {
        let p = paths::resolve(&context.work, &swap.previous)?;
        if p.exists() {
            paths::remove_tree(&context.work, &p)?;
        }
    }
    paths::remove_tree(
        context.journal.parent().unwrap_or(&context.root),
        &context.journal,
    )
}

fn rollback_journal(context: &Context, journal: &Journal) -> Result<()> {
    // Validate ALL snapshots before restoring anything!
    for f in &journal.files {
        let abs = journal_path(context, &f.root, &f.path)?;
        let cur = file_hash(&abs)?;
        if cur != f.hash && !f.postimages.contains(&cur) {
            return Err(recovery(
                &abs,
                "Cannot safely roll back externally modified file.",
            ));
        }
        if f.existed {
            let snap_name = f
                .snapshot
                .as_deref()
                .ok_or_else(|| recovery(&context.journal, "Missing snapshot entry in journal."))?;
            let snap = paths::resolve(&context.journal.join("snapshots"), snap_name)?;
            if !snap.is_file() || paths::hash_file(&snap).ok() != f.hash {
                return Err(recovery(
                    &snap,
                    "Transaction rollback snapshot is missing or corrupt.",
                ));
            }
        }
    }
    for swap in journal.directories.iter().rev() {
        let dst = paths::resolve(&context.work, &swap.path)?;
        let prev = paths::resolve(&context.work, &swap.previous)?;
        let current = dst
            .try_exists()
            .map_err(|e| Diagnostic::io(&dst, e))?
            .then(|| tree_hash(&dst, context))
            .transpose()?;
        if swap.existed {
            // The journal is flushed before the first rename. With no backup,
            // the original may still be in place, even when both trees are identical.
            if !prev.try_exists().map_err(|e| Diagnostic::io(&prev, e))? {
                if current.is_some() && current == swap.previous_hash {
                    continue;
                }
                return Err(recovery(&prev, t!(cli_preview_backup_invalid)));
            }
            if Some(tree_hash(&prev, context)?) != swap.previous_hash {
                return Err(recovery(&prev, t!(cli_preview_backup_invalid)));
            }
        }
        if let Some(actual) = current {
            if actual != swap.published_hash {
                return Err(recovery(&dst, t!(cli_preview_changed)));
            }
            paths::remove_tree(&context.work, &dst)?;
        }
        if swap.existed {
            paths::rename(&prev, &dst).map_err(|e| Diagnostic::io(&dst, e))?;
        }
    }
    for f in journal.files.iter().rev() {
        let abs = journal_path(context, &f.root, &f.path)?;
        if f.existed {
            let snap = paths::resolve(
                &context.journal.join("snapshots"),
                f.snapshot.as_deref().unwrap(),
            )?;
            paths::copy_atomic(&snap, &abs)?;
        } else if let Err(e) = fs::remove_file(&abs)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(Diagnostic::io(&abs, e));
        }
    }
    paths::remove_tree(
        context.journal.parent().unwrap_or(&context.root),
        &context.journal,
    )
}

fn root_identity(context: &Context) -> Vec<String> {
    [&context.game, &context.state, &context.mods, &context.work]
        .iter()
        .map(|p| paths::key(p.to_string_lossy()))
        .collect()
}

fn journal_path(context: &Context, root: &Root, path: &str) -> Result<PathBuf> {
    if *root == Root::Game {
        paths::game_relative(path)?;
    }
    if *root == Root::Mods {
        let parts: Vec<_> = path.split('/').collect();
        if parts.len() < 3 || parts[1] != "config" {
            return Err(recovery(
                &context.journal,
                "Authored state journal target lies outside <mod>/config/.",
            ));
        }
    }
    let base = match root {
        Root::Game => &context.game,
        Root::State => &context.state,
        Root::Mods => &context.mods,
        Root::Work => &context.work,
    };
    paths::resolve(base, path)
}

fn copy_atomic_hashed(source: &Path, destination: &Path) -> Result<String> {
    if let Some(parent) = destination.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| Diagnostic::io(parent, e))?;
    }
    let temporary = paths::temporary_sibling(destination);
    let result = (|| -> Result<String> {
        let mut input = fs::File::open(source).map_err(|e| Diagnostic::io(source, e))?;
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|e| Diagnostic::io(&temporary, e))?;
        let mut sink = ymb_sdk::HashingWriter::new(file);
        std::io::copy(&mut input, &mut sink).map_err(|e| Diagnostic::io(&temporary, e))?;
        let (file, _, digest) = sink.into_inner();
        file.sync_all().map_err(|e| Diagnostic::io(&temporary, e))?;
        drop(file);
        paths::rename(&temporary, destination).map_err(|e| Diagnostic::io(destination, e))?;
        Ok(digest)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn tree_hash(root: &Path, context: &Context) -> Result<String> {
    let files = paths::walk(root, true)?;
    let hashes = parallel::map(
        &files,
        context.config.settings.parallel_limits(),
        |p| fs::metadata(p).map_or(0, |m| m.len() as usize),
        |p| -> Result<(String, String)> {
            let rel = p
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            Ok((rel, paths::hash_file(p)?))
        },
    )
    .into_iter()
    .collect::<Result<Vec<_>>>()?;
    let mut buf = String::new();
    for (rel, h) in hashes {
        buf.push_str(&rel);
        buf.push(':');
        buf.push_str(&h);
        buf.push('\n');
    }
    Ok(hash(buf))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: &str = "GameData/example.ndf";

    fn fixture() -> (tempfile::TempDir, Context, ManifestEntry) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("YMB");
        fs::create_dir(&root).unwrap();
        let base = tmp.path().join("base");
        paths::write_atomic(&base.join(TARGET), "newer").unwrap();
        paths::write_atomic(&base.join("older").join(TARGET), "original").unwrap();
        let context = Context::resolve(Some(&root)).unwrap();
        let entry = ManifestEntry {
            target_relative_path: TARGET.into(),
            backup_file_name: backup_name(TARGET, &hash("original"), true),
            original_exists: true,
            expected_state: present_str(),
            original_content_hash: Some(hash("original")),
            synced_content_hash: Some(hash("synced")),
            contributors: vec![],
        };
        (tmp, context, entry)
    }

    #[test]
    fn missing_original_requires_a_matching_base_copy() {
        let (_tmp, context, mut entry) = fixture();
        let matching = context.game.join("base/older").join(TARGET);
        assert_eq!(original_backup(&context, &entry).unwrap(), matching);
        assert!(!context.state.exists());

        entry.original_exists = false;
        assert!(original_backup(&context, &entry).is_err());
        entry.original_exists = true;
        entry.original_content_hash = Some(hash("unavailable"));
        assert!(original_backup(&context, &entry).is_err());

        entry.original_content_hash = None;
        assert_eq!(original_backup(&context, &entry).unwrap(), matching);
        entry.backup_file_name = backup_name("GameData/other.ndf", &hash("original"), true);
        assert!(original_backup(&context, &entry).is_err());
    }

    #[test]
    fn a_base_copy_never_overrides_a_present_or_corrupt_backup() {
        let (_tmp, context, mut entry) = fixture();
        let saved = context
            .state
            .join("originals")
            .join(&entry.backup_file_name);
        paths::write_atomic(&saved, "original").unwrap();
        assert_eq!(original_backup(&context, &entry).unwrap(), saved);
        paths::write_atomic(&saved, "wrong").unwrap();
        assert!(original_backup(&context, &entry).is_err());
        entry.original_content_hash = None;
        assert!(original_backup(&context, &entry).is_err());
        paths::write_atomic(&saved, "original").unwrap();
        assert_eq!(original_backup(&context, &entry).unwrap(), saved);
    }
}
