//! Search the configured vanilla sources in order, only after a live miss.
//! Stop walking folders at the two WARNO data roots. ZIP entries are streamed
//! to the consumer; only recovery needs a separate path for a ZIP member.
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    fmt, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use ymb_sdk::{Diagnostic, Result, paths, t};

use crate::{
    inputs::{self, Files},
    release::MAX_EXTRACT_BYTES,
};

const TREES: [&str; 2] = ["GameData", "CommonData"];

#[derive(Clone)]
pub(crate) struct BaseSources(Arc<[Root]>);

impl fmt::Debug for BaseSources {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.paths()).finish()
    }
}

struct Root {
    path: PathBuf,
    index: OnceLock<Result<Index>>,
}

enum Index {
    Folders(Vec<Folder>),
    Zip(Box<Archive>),
}

struct Folder {
    tree: &'static str,
    path: PathBuf,
}

pub(crate) enum DataFile<'a> {
    Disk(PathBuf),
    Member(&'a Archive, usize),
}

impl DataFile<'_> {
    pub fn origin(&self) -> &Path {
        match self {
            Self::Disk(path) => path,
            Self::Member(zip, _) => &zip.path,
        }
    }

    pub fn copy_to(&self, out: &mut impl Write) -> Result<u64> {
        match self {
            Self::Disk(path) => {
                let mut file = fs::File::open(path).map_err(|e| Diagnostic::io(path, e))?;
                io::copy(&mut file, out).map_err(|e| Diagnostic::io(path, e))
            }
            Self::Member(zip, number) => zip.copy_to(*number, out, MAX_EXTRACT_BYTES),
        }
    }

    pub fn read_limited(&self, limit: u64) -> Result<Vec<u8>> {
        match self {
            Self::Disk(path) => paths::read_limited(path, limit),
            Self::Member(zip, number) => {
                let mut bytes = Vec::new();
                zip.copy_to(*number, &mut bytes, limit)?;
                Ok(bytes)
            }
        }
    }

    fn backup_path(self) -> Result<PathBuf> {
        match self {
            Self::Disk(path) => Ok(path),
            Self::Member(zip, n) => zip.backup_path(n),
        }
    }
}

impl BaseSources {
    pub fn new(game: &Path, configured: &[String]) -> Result<Self> {
        let mut roots = Vec::new();
        let mut seen = HashSet::new();
        for value in configured {
            let raw = game.join(value);
            let path = paths::canonical_missing(&raw)?;
            if value.trim().is_empty()
                || path.parent().is_none()
                || paths::strip_prefix(&path, game).is_some()
                || TREES
                    .iter()
                    .any(|name| paths::strip_prefix(&game.join(name), &path).is_some())
            {
                return Err(Diagnostic::new(
                    "ConfigError",
                    t!(common_base_path),
                    t!(common_base_help),
                )
                .at(&raw));
            }
            paths::assert_no_links(&raw, &raw)?;
            if seen.insert(paths::key(path.to_string_lossy())) {
                roots.push(Root {
                    path,
                    index: OnceLock::new(),
                });
            }
        }
        Ok(Self(roots.into()))
    }

    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        self.0.iter().map(|root| root.path.as_path())
    }

    pub fn lookup(&self, target: &str) -> Result<Option<DataFile<'_>>> {
        self.select(target, |file| Ok(Some(file)))
    }

    pub fn lookup_matching_by(
        &self,
        target: &str,
        accept: impl Fn(&str) -> bool,
    ) -> Result<Option<PathBuf>> {
        self.select(target, |file| {
            let path = file.backup_path()?;
            Ok(accept(&paths::hash_file(&path)?).then_some(path))
        })
    }

    fn select<'a, T>(
        &'a self,
        target: &str,
        accept: impl Fn(DataFile<'a>) -> Result<Option<T>>,
    ) -> Result<Option<T>> {
        let target = paths::game_relative(target)?;
        let (tree, suffix) = target.split_once('/').unwrap();
        let key = paths::key(&target);
        for root in self.0.iter() {
            match root.index()? {
                Index::Folders(folders) => {
                    for folder in folders.iter().filter(|d| d.tree == tree) {
                        let path = folder.resolve(&root.path, suffix)?;
                        if inputs::regular_file(&path)?
                            && let Some(hit) = accept(DataFile::Disk(path))?
                        {
                            return Ok(Some(hit));
                        }
                    }
                }
                Index::Zip(zip) => {
                    if let Some(entry) = zip.members.get(&key) {
                        for &number in &entry.numbers {
                            if let Some(hit) = accept(DataFile::Member(zip, number))? {
                                return Ok(Some(hit));
                            }
                        }
                    }
                }
            }
        }
        Ok(None)
    }

    pub fn add_names(&self, target: &str, found: &mut Files) -> Result<()> {
        let key = paths::key(target);
        let (tree, suffix) = target.split_once('/').unwrap_or((target, ""));
        for root in self.0.iter() {
            if found.contains_key(&key) {
                break;
            }
            match root.index()? {
                Index::Folders(folders) => {
                    for folder in folders.iter().filter(|d| d.tree == tree) {
                        let path = folder.resolve(&root.path, suffix)?;
                        inputs::collect(&path, target, found)?;
                        if found.contains_key(&key) {
                            return Ok(());
                        }
                    }
                }
                Index::Zip(zip) => zip.add_names(&key, found),
            }
        }
        Ok(())
    }
}

impl Root {
    fn index(&self) -> Result<&Index> {
        self.index
            .get_or_init(|| {
                paths::assert_no_links(&self.path, &self.path)?;
                if self.path.is_dir() {
                    Ok(Index::Folders(Folder::discover(&self.path)?))
                } else if inputs::regular_file(&self.path)? {
                    Ok(Index::Zip(Box::new(Archive::open(&self.path)?)))
                } else {
                    Ok(Index::Folders(Vec::new()))
                }
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}

fn tree_name(part: &str) -> Option<&'static str> {
    TREES
        .into_iter()
        .find(|name| name.eq_ignore_ascii_case(part))
}

impl Folder {
    // Breadth first with sorted children gives shallower wrappers precedence.
    fn discover(root: &Path) -> Result<Vec<Self>> {
        let mut pending = VecDeque::from([root.to_owned()]);
        let mut folders = Vec::new();
        while let Some(path) = pending.pop_front() {
            if let Some(tree) = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(tree_name)
            {
                folders.push(Self { tree, path });
                continue;
            }
            let mut children = Vec::new();
            for item in fs::read_dir(&path).map_err(|e| Diagnostic::io(&path, e))? {
                let item = item.map_err(|e| Diagnostic::io(&path, e))?;
                let child = item.path();
                let meta = fs::symlink_metadata(&child).map_err(|e| Diagnostic::io(&child, e))?;
                if paths::is_link_at(&child, &meta) {
                    paths::assert_no_links(root, &child)?;
                }
                if meta.is_dir() {
                    children.push(child);
                }
            }
            children.sort_unstable();
            pending.extend(children);
        }
        Ok(folders)
    }

    fn resolve(&self, root: &Path, suffix: &str) -> Result<PathBuf> {
        let path = self.path.join(suffix);
        paths::assert_no_links(root, &path)?;
        Ok(path)
    }
}

pub(crate) struct Archive {
    path: PathBuf,
    members: BTreeMap<String, Member>,
    reader: Mutex<Reader>,
    backups: OnceLock<Result<tempfile::TempDir>>,
}

struct Reader {
    zip: zip::ZipArchive<fs::File>,
    remaining: u64,
    counted: HashSet<usize>,
}

struct Member {
    target: String,
    numbers: Vec<usize>,
}

impl Archive {
    fn open(path: &Path) -> Result<Self> {
        let file = fs::File::open(path).map_err(|e| Diagnostic::io(path, e))?;
        let zip = zip::ZipArchive::new(file).map_err(|e| zip_error(path, e))?;
        if zip.len() > 100_000 {
            return Err(limit(path));
        }
        let mut seen = HashSet::new();
        let mut names = Vec::new();
        for (number, item) in zip.file_names().enumerate() {
            let name = item.map_err(|e| zip_error(path, e))?.replace('\\', "/");
            if name.ends_with('/') {
                continue;
            }
            if name.split('/').any(|part| part == "..") {
                return Err(invalid_member(path, &name));
            }
            // Ignore unrelated metadata files outside GameData/ and CommonData/.
            if !name
                .split('/')
                .filter(|p| !p.is_empty() && *p != ".")
                .any(|part| tree_name(part).is_some())
            {
                continue;
            }
            let full = paths::relative(&name)?;
            if !seen.insert(paths::key(&full)) {
                return Err(invalid_member(path, &name));
            }
            let mut rest = full.as_str();
            let mut depth = 0;
            while let Some((part, tail)) = rest.split_once('/') {
                if let Some(tree) = tree_name(part) {
                    let target = format!("{tree}/{tail}");
                    names.push((depth, full, target, number));
                    break;
                }
                depth += 1;
                rest = tail;
            }
        }
        names.sort_unstable();
        let mut members = BTreeMap::new();
        for (_, _, target, number) in names {
            members
                .entry(paths::key(&target))
                .or_insert_with(|| Member {
                    target,
                    numbers: Vec::new(),
                })
                .numbers
                .push(number);
        }
        Ok(Self {
            path: path.to_owned(),
            members,
            reader: Mutex::new(Reader {
                zip,
                remaining: MAX_EXTRACT_BYTES,
                counted: HashSet::new(),
            }),
            backups: OnceLock::new(),
        })
    }

    fn add_names(&self, key: &str, found: &mut Files) {
        if found.is_empty()
            && let Some(member) = self.members.get(key)
        {
            found.insert(key.to_owned(), member.target.clone());
            return;
        }
        let prefix = format!("{key}/");
        for (name, member) in self
            .members
            .range(prefix.clone()..)
            .take_while(|(n, _)| n.starts_with(&prefix))
        {
            found
                .entry(name.clone())
                .or_insert_with(|| member.target.clone());
        }
    }

    fn copy_to(&self, number: usize, out: &mut impl Write, max: u64) -> Result<u64> {
        let mut guard = self.reader.lock().unwrap_or_else(|e| e.into_inner());
        let Reader {
            zip,
            remaining,
            counted,
        } = &mut *guard;
        let mut entry = zip.by_index(number).map_err(|e| zip_error(&self.path, e))?;
        if !entry.is_file() {
            return Err(invalid_member(
                &self.path,
                &entry.name().map_err(|e| zip_error(&self.path, e))?,
            ));
        }
        let expected = entry.size();
        if expected > max {
            return Err(Diagnostic::new(
                "InputError",
                t!(paths_file_too_large, limit = max),
                t!(paths_file_too_large_hint),
            )
            .at(&self.path)
            .code("E9"));
        }
        if !counted.contains(&number) && expected > *remaining {
            return Err(limit(&self.path));
        }
        let size = io::copy(&mut entry.by_ref().take(expected.saturating_add(1)), out)
            .map_err(|e| Diagnostic::io(&self.path, e))?;
        if size != expected {
            return Err(limit(&self.path));
        }
        if counted.insert(number) {
            *remaining -= size;
        }
        Ok(size)
    }

    fn backup_path(&self, number: usize) -> Result<PathBuf> {
        let dir = self
            .backups
            .get_or_init(|| {
                tempfile::Builder::new()
                    .prefix("ymb-backup-")
                    .tempdir()
                    .map_err(|e| Diagnostic::io(&self.path, e))
            })
            .as_ref()
            .map_err(Clone::clone)?;
        let dst = dir.path().join(number.to_string());
        if !inputs::regular_file(&dst)? {
            let mut tmp =
                tempfile::NamedTempFile::new_in(dir.path()).map_err(|e| Diagnostic::io(&dst, e))?;
            self.copy_to(number, &mut tmp, MAX_EXTRACT_BYTES)?;
            if let Err(e) = tmp.persist_noclobber(&dst)
                && e.error.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(Diagnostic::io(&dst, e.error));
            }
        }
        Ok(dst)
    }
}

fn invalid_member(path: &Path, name: &str) -> Box<Diagnostic> {
    Diagnostic::new(
        "InputError",
        t!(common_base_member, name = name),
        t!(common_base_help),
    )
    .at(path)
}

fn limit(path: &Path) -> Box<Diagnostic> {
    Diagnostic::new("InputError", t!(common_base_limit), t!(common_base_help)).at(path)
}

fn zip_error(path: &Path, error: zip::result::ZipError) -> Box<Diagnostic> {
    Diagnostic::new("InputError", t!(common_base_zip), t!(common_base_help))
        .at(path)
        .detail(error.to_string())
}
