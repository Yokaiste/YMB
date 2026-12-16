use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{BufReader, BufWriter, Stdin, Stdout, Write},
    path::{Path, PathBuf},
};

use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{
    Diagnostic, HashingWriter, Result, hash, metadata, ndf, parallel, paths,
    protocol::{
        ContentKind, ContextInfo, GeneratedFile, HostCall, HostMessage, HostReply, MAX_OUTPUTS,
        OwnedScope, Payload, PluginMessage, RunPhase, TestResult, check_protocol, protocol_error,
        read_frame, write_frame,
    },
    t,
};

pub type GeneratorFn = fn(&mut Context) -> Result<Vec<GeneratedFile>>;
pub type TestFn = fn(&mut Context) -> Result<Vec<TestResult>>;

pub struct GeneratorEntry {
    pub name: &'static str,
    pub generate: GeneratorFn,
}

pub struct TestEntry {
    pub name: &'static str,
    pub run: TestFn,
}

struct Client {
    reader: BufReader<Stdin>,
    writer: BufWriter<Stdout>,
    next_id: u64,
}

impl Client {
    fn call(&mut self, call: HostCall) -> Result<HostReply> {
        let id = self.next_id;
        self.next_id += 1;
        write_frame(&mut self.writer, &PluginMessage::Call { id, call })?;
        match read_frame(&mut self.reader)? {
            HostMessage::Reply {
                id: reply_id,
                reply,
            } if reply_id == id => match reply {
                HostReply::Error { error } => Err(error),
                reply => Ok(reply),
            },
            _ => Err(protocol_error(t!(sdk_unexpected_reply))),
        }
    }
}

pub struct Context {
    pub info: ContextInfo,
    pub variables: Value,
    client: Client,
    fixtures: HashMap<String, Vec<u8>>,
}

impl Context {
    pub fn notice(&mut self, reason: impl Into<String>) -> Result<()> {
        self.report(HostCall::Notice {
            reason: reason.into(),
        })
    }
    pub fn warning(&mut self, reason: impl Into<String>) -> Result<()> {
        self.report(HostCall::Warning {
            reason: reason.into(),
        })
    }
    fn report(&mut self, call: HostCall) -> Result<()> {
        match self.client.call(call)? {
            HostReply::Changed { .. } => Ok(()),
            _ => Err(protocol_error(t!(sdk_unexpected_reply))),
        }
    }
    pub fn generator_id(&self) -> &str {
        &self.info.generator_id
    }
    pub fn data_dir(&self) -> &Path {
        &self.info.storage.data_dir
    }
    pub fn session_dir(&self) -> &Path {
        &self.info.storage.session_dir
    }
    pub fn session_path(&self, path: &str) -> Result<PathBuf> {
        paths::resolve(self.session_dir(), path)
    }
    pub fn mod_folder(&self) -> Result<String> {
        self.value_path("mod.folder")
    }

    pub fn value<T: DeserializeOwned>(&self, name: &str) -> Result<T> {
        let val = self
            .variables
            .get(name)
            .ok_or_else(|| failure(t!(sdk_missing_var, name = name), t!(sdk_var_hint)))?;
        T::deserialize(val).map_err(|e| {
            failure(
                t!(sdk_bad_var, name = name, error = e),
                t!(common_fix_config),
            )
        })
    }

    pub fn value_path<T: DeserializeOwned>(&self, dotted: &str) -> Result<T> {
        value_at_path(&self.variables, dotted)
    }

    pub fn set_target_fixture(&mut self, path: &str, bytes: impl AsRef<[u8]>) -> Result<()> {
        let key = paths::key(paths::game_relative(path)?);
        self.fixtures.insert(key, bytes.as_ref().to_vec());
        Ok(())
    }

    pub fn read_target(&mut self, path: &str) -> Result<String> {
        let mut files = self.read_targets(&[path])?;
        files
            .remove(path)
            .ok_or_else(|| protocol_error(t!(sdk_omitted_target)))
    }

    pub fn read_base_targets(&mut self, paths_list: &[&str]) -> Result<HashMap<String, String>> {
        Ok(self
            .read_targets_inner(paths_list, true)?
            .into_iter()
            .map(|(k, (v, _))| (k, v))
            .collect())
    }

    pub fn read_targets(&mut self, paths_list: &[&str]) -> Result<HashMap<String, String>> {
        Ok(self
            .read_targets_inner(paths_list, false)?
            .into_iter()
            .map(|(k, (v, _))| (k, v))
            .collect())
    }

    pub fn read_targets_with_hashes(
        &mut self,
        paths_list: &[&str],
    ) -> Result<HashMap<String, (String, String)>> {
        self.read_targets_inner(paths_list, false)
    }

    fn read_targets_inner(
        &mut self,
        paths_list: &[&str],
        base: bool,
    ) -> Result<HashMap<String, (String, String)>> {
        let mut result = HashMap::new();
        let mut missing: Vec<(String, String)> = Vec::new();
        for &path in paths_list {
            let norm = paths::game_relative(path)?;
            if let Some(bytes) = self.fixtures.get(&paths::key(&norm)) {
                let text = String::from_utf8(bytes.clone())
                    .map_err(|_| failure(t!(sdk_fixture_not_utf8), t!(sdk_fixture_hint)))?;
                result.insert(path.to_owned(), (text, hash(bytes)));
            } else {
                missing.push((path.to_owned(), norm));
            }
        }
        if !missing.is_empty() {
            let mut seen = HashSet::with_capacity(missing.len());
            let request: Vec<String> = missing
                .iter()
                .filter(|(_, norm)| seen.insert(norm.as_str()))
                .map(|(_, norm)| norm.clone())
                .collect();
            let call = if base {
                HostCall::ReadBaseTargets {
                    paths: request,
                    kind: ContentKind::Text,
                }
            } else {
                HostCall::ReadTargets {
                    paths: request,
                    kind: ContentKind::Text,
                }
            };
            let HostReply::Payloads { files } = self.client.call(call)? else {
                return Err(protocol_error(t!(sdk_unexpected_reply)));
            };
            let mut by_norm: HashMap<String, (String, String)> =
                HashMap::with_capacity(files.len());
            for verified in parallel::map(
                &files,
                parallel::Limits::from_env(),
                |(_, p)| usize::try_from(p.bytes).unwrap_or(usize::MAX),
                |(p, payload)| -> Result<_> {
                    Ok((p.clone(), (read_text(payload)?, payload.hash.clone())))
                },
            ) {
                let (p, pair) = verified?;
                by_norm.insert(p, pair);
            }
            let mut remaining: HashMap<String, usize> = HashMap::with_capacity(missing.len());
            for (_, norm) in &missing {
                *remaining.entry(norm.clone()).or_default() += 1;
            }
            for (caller, norm) in missing {
                let left = remaining.get_mut(&norm).unwrap();
                *left -= 1;
                // Move on the final reference to avoid cloning large NDF strings.
                let entry = if *left == 0 {
                    by_norm.remove(&norm)
                } else {
                    by_norm.get(&norm).cloned()
                }
                .ok_or_else(|| protocol_error(t!(sdk_omitted_target)))?;
                result.insert(caller, entry);
            }
        }
        Ok(result)
    }

    pub fn read_binary_target(&mut self, path: &str) -> Result<Vec<u8>> {
        let norm = paths::game_relative(path)?;
        if let Some(bytes) = self.fixtures.get(&paths::key(&norm)) {
            return Ok(bytes.clone());
        }
        match self.client.call(HostCall::ReadTargets {
            paths: vec![norm],
            kind: ContentKind::Binary,
        })? {
            HostReply::Payloads { mut files } if files.len() == 1 => {
                read_payload(&files.remove(0).1)
            }
            _ => Err(protocol_error(t!(sdk_unexpected_reply))),
        }
    }

    pub fn read_owned_text(&mut self, path: &str) -> Result<String> {
        Ok(self
            .read_owned(path, OwnedScope::Owner)?
            .unwrap_or_default())
    }
    pub fn read_mod_text(&mut self, path: &str) -> Result<String> {
        Ok(self.read_owned(path, OwnedScope::Mod)?.unwrap_or_default())
    }
    pub fn read_data_text(&mut self, path: &str) -> Result<String> {
        Ok(self.read_optional_data_text(path)?.unwrap_or_default())
    }
    /// Returns `None` only when the file is absent. An existing empty file
    /// returns `Some(String::new())` so callers can detect truncated stores.
    pub fn read_optional_data_text(&mut self, path: &str) -> Result<Option<String>> {
        self.read_owned(path, OwnedScope::Data)
    }
    fn read_owned(&mut self, path: &str, scope: OwnedScope) -> Result<Option<String>> {
        paths::relative(path)?;
        match self.client.call(HostCall::ReadOwned {
            path: path.into(),
            scope,
        })? {
            HostReply::OptionalPayload { payload } => payload.as_ref().map(read_text).transpose(),
            _ => Err(protocol_error(t!(sdk_unexpected_reply))),
        }
    }

    pub fn resolve_path(&mut self, path: &str) -> Result<PathBuf> {
        self.resolve_owned(path, OwnedScope::Owner)
    }
    pub fn resolve_mod_path(&mut self, path: &str) -> Result<PathBuf> {
        self.resolve_owned(path, OwnedScope::Mod)
    }
    pub fn data_path(&mut self, path: &str) -> Result<PathBuf> {
        self.resolve_owned(path, OwnedScope::Data)
    }
    fn resolve_owned(&mut self, path: &str, scope: OwnedScope) -> Result<PathBuf> {
        paths::relative(path)?;
        match self.client.call(HostCall::ResolveOwned {
            path: path.into(),
            scope,
        })? {
            HostReply::Path { path, .. } => Ok(path),
            _ => Err(protocol_error(t!(sdk_unexpected_reply))),
        }
    }

    pub fn write_owned_text(&mut self, path: &str, content: &str) -> Result<bool> {
        self.write_owned(path, content, OwnedScope::Owner)
    }
    pub fn write_mod_text(&mut self, path: &str, content: &str) -> Result<bool> {
        self.write_owned(path, content, OwnedScope::Mod)
    }
    pub fn write_data_text(&mut self, path: &str, content: &str) -> Result<bool> {
        self.write_owned(path, content, OwnedScope::Data)
    }
    fn write_owned(&mut self, path: &str, content: &str, scope: OwnedScope) -> Result<bool> {
        paths::relative(path)?;
        let created = self.client.call(HostCall::CreateOwned {
            path: path.into(),
            scope,
        })?;
        let payload = write_created(created, content.as_bytes(), ContentKind::Text)?;
        match self.client.call(HostCall::CommitOwned { payload })? {
            HostReply::Changed { changed } => Ok(changed),
            _ => Err(protocol_error(t!(sdk_unexpected_reply))),
        }
    }

    pub fn output_text(&mut self, path: &str, content: impl AsRef<str>) -> Result<GeneratedFile> {
        self.output(path, content.as_ref().as_bytes(), ContentKind::Text)
    }
    pub fn output_generated(
        &mut self,
        path: &str,
        content: impl AsRef<str>,
    ) -> Result<GeneratedFile> {
        let mut out = self.output_text(path, content)?;
        out.generated_block_owners = vec![self.generator_id().to_owned()];
        Ok(out)
    }
    pub fn output_binary(&mut self, path: &str, bytes: impl AsRef<[u8]>) -> Result<GeneratedFile> {
        self.output(path, bytes.as_ref(), ContentKind::Binary)
    }
    fn output(&mut self, path: &str, bytes: &[u8], kind: ContentKind) -> Result<GeneratedFile> {
        let target = paths::game_relative(path)?;
        let created = self.client.call(HostCall::CreateOutput {
            target: target.clone(),
            kind,
        })?;
        Ok(GeneratedFile {
            target_relative_path: target,
            payload: write_created(created, bytes, kind)?,
            generated_block_owners: Vec::new(),
        })
    }

    pub fn output_stream(
        &mut self,
        target: &str,
        kind: ContentKind,
        write: impl FnOnce(&mut dyn Write) -> std::io::Result<()>,
    ) -> Result<GeneratedFile> {
        let target = paths::game_relative(target)?;
        let HostReply::Path { token, path } = self.client.call(HostCall::CreateOutput {
            target: target.clone(),
            kind,
        })?
        else {
            return Err(protocol_error(t!(sdk_expected_staging)));
        };
        let file = fs::File::create(&path).map_err(|e| Diagnostic::io(&path, e))?;
        let mut writer = HashingWriter::new(BufWriter::with_capacity(64 * 1024, file));
        if let Err(e) = write(&mut writer).and_then(|()| writer.flush()) {
            drop(writer);
            let _ = fs::remove_file(&path);
            return Err(Diagnostic::io(&path, e));
        }
        let (_, bytes, digest) = writer.into_inner();
        Ok(GeneratedFile {
            target_relative_path: target,
            payload: Payload {
                token,
                path,
                bytes,
                hash: digest,
                kind,
            },
            generated_block_owners: Vec::new(),
        })
    }

    pub fn target_file(&mut self, path: &str, kind: ContentKind) -> Result<Payload> {
        let norm = paths::game_relative(path)?;
        if let Some(bytes) = self.fixtures.get(&paths::key(&norm)).cloned() {
            let created = self
                .client
                .call(HostCall::CreateOutput { target: norm, kind })?;
            return write_created(created, &bytes, kind);
        }
        let payload = match self.client.call(HostCall::ReadTargets {
            paths: vec![norm],
            kind,
        })? {
            HostReply::Payloads { mut files } if files.len() == 1 => files.remove(0).1,
            _ => return Err(protocol_error(t!(sdk_unexpected_reply))),
        };
        if fs::metadata(&payload.path)
            .map_err(|e| Diagnostic::io(&payload.path, e))?
            .len()
            != payload.bytes
            || paths::hash_file(&payload.path)? != payload.hash
        {
            return Err(protocol_error(t!(sdk_payload_changed)));
        }
        Ok(payload)
    }

    pub fn output_file(
        &mut self,
        target: &str,
        source: &Path,
        kind: ContentKind,
    ) -> Result<GeneratedFile> {
        let mut input = fs::File::open(source).map_err(|e| Diagnostic::io(source, e))?;
        self.output_stream(target, kind, |w| std::io::copy(&mut input, w).map(|_| ()))
    }

    pub fn cache_enabled(&self) -> bool {
        self.info.cache_enabled
    }

    pub fn cache_key(&self, input: &impl Serialize) -> Result<String> {
        let bytes = serde_json::to_vec(&(self.info.cache_salt.as_str(), input))
            .map_err(|e| failure(e.to_string(), t!(sdk_cache_key_hint)))?;
        Ok(hash(bytes))
    }

    pub fn cache_read<T: DeserializeOwned>(
        &mut self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<T>> {
        paths::identifier(namespace)?;
        paths::identifier(key)?;
        if !self.cache_enabled() {
            return Ok(None);
        }
        match self.client.call(HostCall::CacheRead {
            namespace: namespace.into(),
            key: key.into(),
        })? {
            HostReply::OptionalPayload { payload } => Ok(payload
                .as_ref()
                .and_then(|p| read_payload(p).ok())
                .and_then(|b| serde_json::from_slice(&b).ok())),
            _ => Err(protocol_error(t!(sdk_unexpected_reply))),
        }
    }

    pub fn cache_write(
        &mut self,
        namespace: &str,
        key: &str,
        value: &impl Serialize,
    ) -> Result<()> {
        paths::identifier(namespace)?;
        paths::identifier(key)?;
        if !self.cache_enabled() {
            return Ok(());
        }
        let HostReply::Path { token, path } = (match self.client.call(HostCall::CacheCreate {
            namespace: namespace.into(),
            key: key.into(),
        }) {
            Ok(reply) => reply,
            Err(err) if err.category == "IoError" => {
                return self.warning(t!(sdk_cache_skip, reason = err.reason));
            }
            Err(err) => return Err(err),
        }) else {
            return Err(protocol_error(t!(sdk_expected_staging)));
        };
        let (bytes, digest) = match write_cache_json(&path, value, self.info.cache_max_bytes) {
            Ok(written) => written,
            Err(err) => {
                // `write_cache_json` deletes the staging file; the host discards the unused
                // staging token when this generator run finishes.
                return self.warning(t!(sdk_cache_skip, reason = err.reason));
            }
        };
        let payload = Payload {
            token,
            bytes,
            hash: digest,
            path,
            kind: ContentKind::Binary,
        };
        match self.client.call(HostCall::CacheCommit { payload }) {
            Ok(HostReply::Changed { .. }) => Ok(()),
            Ok(_) => Err(protocol_error(t!(sdk_unexpected_reply))),
            Err(err) if err.category == "IoError" => {
                self.warning(t!(sdk_cache_skip, reason = err.reason))
            }
            Err(err) => Err(err),
        }
    }

    pub fn patch_identity(&self, path: &str) -> ndf::ops::Identity {
        ndf::ops::Identity {
            mod_id: self.info.r#mod.id.clone(),
            mod_name: self.info.r#mod.name.clone(),
            patch_id: self
                .info
                .patch
                .as_ref()
                .map_or_else(String::new, |p| p.id.clone()),
            path: path.into(),
            ..Default::default()
        }
    }

    pub fn patch(
        &self,
        source: &str,
        path: &str,
        operations: &[Value],
    ) -> Result<ndf::patch::PatchResult> {
        ndf::patch::apply(
            source,
            &ndf::ops::expand(operations, &self.variables)?,
            &self.patch_identity(path),
        )
    }
}

pub(crate) fn value_at_path<T: DeserializeOwned>(variables: &Value, dotted: &str) -> Result<T> {
    let mut current = variables;
    for segment in dotted.split('.') {
        if segment.is_empty() {
            return Err(failure(
                t!(sdk_missing_var, name = dotted),
                t!(sdk_var_hint),
            ));
        }
        current = match current {
            Value::Object(map) => map.get(segment),
            Value::Array(items) => segment.parse::<usize>().ok().and_then(|i| items.get(i)),
            _ => None,
        }
        .ok_or_else(|| failure(t!(sdk_missing_var, name = dotted), t!(sdk_var_hint)))?;
    }
    T::deserialize(current).map_err(|e| {
        failure(
            t!(sdk_bad_var, name = dotted, error = e),
            t!(common_fix_config),
        )
    })
}

pub(crate) fn write_cache_json(
    path: &Path,
    value: &impl Serialize,
    limit: u64,
) -> Result<(u64, String)> {
    struct Bounded<W> {
        writer: W,
        remaining: u64,
    }
    impl<W: Write> Write for Bounded<W> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() as u64 > self.remaining {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::FileTooLarge,
                    t!(sdk_cache_budget),
                ));
            }
            let n = self.writer.write(bytes)?;
            self.remaining -= n as u64;
            Ok(n)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.writer.flush()
        }
    }
    let file = fs::File::create(path).map_err(|e| Diagnostic::io(path, e))?;
    let mut writer = Bounded {
        writer: HashingWriter::new(BufWriter::new(file)),
        remaining: limit,
    };
    if let Err(e) = serde_json::to_writer(&mut writer, value) {
        drop(writer);
        let _ = fs::remove_file(path);
        return Err(failure(e.to_string(), t!(sdk_cache_hint)));
    }
    if let Err(e) = writer.flush() {
        drop(writer);
        let _ = fs::remove_file(path);
        return Err(Diagnostic::io(path, e));
    }
    let (_, bytes, digest) = writer.writer.into_inner();
    Ok((bytes, digest))
}

fn write_created(created: HostReply, bytes: &[u8], kind: ContentKind) -> Result<Payload> {
    let HostReply::Path { token, path } = created else {
        return Err(protocol_error(t!(sdk_expected_staging)));
    };
    paths::write_atomic_volatile(&path, bytes)?;
    Ok(Payload {
        token,
        path,
        bytes: bytes.len() as u64,
        hash: hash(bytes),
        kind,
    })
}

fn read_payload(payload: &Payload) -> Result<Vec<u8>> {
    let bytes = paths::read_limited(&payload.path, payload.bytes)?;
    if bytes.len() as u64 != payload.bytes || hash(&bytes) != payload.hash {
        return Err(protocol_error(t!(sdk_payload_changed)));
    }
    Ok(bytes)
}

fn read_text(payload: &Payload) -> Result<String> {
    String::from_utf8(read_payload(payload)?)
        .map_err(|_| failure(t!(sdk_not_utf8), t!(sdk_binary_hint)))
}

pub fn run(generators: &[GeneratorEntry], tests: &[TestEntry]) {
    let mut client = Client {
        reader: BufReader::new(std::io::stdin()),
        writer: BufWriter::new(std::io::stdout()),
        next_id: 1,
    };
    let result = (|| -> Result<()> {
        let HostMessage::Hello { protocol, .. } = read_frame(&mut client.reader)? else {
            return Err(protocol_error(t!(sdk_expected_handshake)));
        };
        check_protocol(protocol)?;
        write_frame(
            &mut client.writer,
            &PluginMessage::Ready {
                protocol: metadata::PLUGIN_VERSION,
                requires: format!("^{}", metadata::VERSION),
            },
        )?;
        let HostMessage::Run {
            entry,
            phase,
            test_id,
            context,
        } = read_frame(&mut client.reader)?
        else {
            return Err(protocol_error(t!(sdk_expected_run)));
        };
        let mut info = *context;
        let variables = std::mem::take(&mut info.variables);
        let mut context = Context {
            info,
            variables,
            client,
            fixtures: HashMap::new(),
        };
        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<PluginMessage> {
                match phase {
                    RunPhase::Generate => {
                        let generator =
                            generators.iter().find(|g| g.name == entry).ok_or_else(|| {
                                failure(
                                    t!(sdk_unknown_generator, entry = entry),
                                    t!(sdk_register_gen_hint),
                                )
                            })?;
                        let outputs = (generator.generate)(&mut context)?;
                        if outputs.len() > MAX_OUTPUTS {
                            return Err(protocol_error(t!(sdk_too_many_outputs)));
                        }
                        Ok(PluginMessage::Complete {
                            outputs,
                            tests: Vec::new(),
                        })
                    }
                    RunPhase::Test => {
                        let name =
                            test_id.ok_or_else(|| protocol_error(t!(sdk_missing_test_id)))?;
                        let test = tests.iter().find(|t| t.name == name).ok_or_else(|| {
                            failure(
                                t!(sdk_unknown_test, name = name),
                                t!(sdk_register_test_hint),
                            )
                        })?;
                        Ok(PluginMessage::Complete {
                            outputs: Vec::new(),
                            tests: (test.run)(&mut context)?,
                        })
                    }
                }
            }));
        let outcome = match outcome {
            Ok(res) => res,
            Err(payload) => {
                let mut err = failure(t!(sdk_panicked), t!(sdk_panic_hint));
                if let Some(msg) = payload.downcast_ref::<&str>() {
                    err = err.detail(*msg);
                } else if let Some(msg) = payload.downcast_ref::<String>() {
                    err = err.detail(msg.as_str());
                }
                Err(err)
            }
        };
        let failed = outcome.is_err();
        let reply = match outcome {
            Ok(msg) => msg,
            Err(error) => PluginMessage::Failed { error },
        };
        write_frame(&mut context.client.writer, &reply)?;
        if failed {
            std::process::exit(1);
        }
        Ok(())
    })();
    if let Err(err) = result {
        eprintln!("{err}");
        std::process::exit(1);
    }
}

pub fn failure(reason: impl Into<String>, suggestion: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::new("GeneratorError", reason, suggestion)
}

pub fn ensure(
    condition: bool,
    reason: impl Into<String>,
    suggestion: impl Into<String>,
) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(failure(reason, suggestion))
    }
}

pub fn assert_text_present(text: &str, reason: &str, suggestion: &str) -> Result<()> {
    ensure(!text.trim().is_empty(), reason, suggestion)
}

pub fn assert_text_includes(
    text: &str,
    fragment: &str,
    reason: &str,
    suggestion: &str,
) -> Result<()> {
    ensure(text.contains(fragment), reason, suggestion)
}

#[cfg(feature = "regex")]
pub fn assert_text_matches(
    text: &str,
    pattern: &str,
    reason: &str,
    suggestion: &str,
) -> Result<()> {
    let re = regex::Regex::new(pattern).map_err(|e| failure(e.to_string(), t!(sdk_regex_hint)))?;
    ensure(re.is_match(text), reason, suggestion)
}

pub fn assert_all<'a>(checks: impl IntoIterator<Item = (&'a str, Result<()>)>) -> Result<()> {
    let errors = checks
        .into_iter()
        .filter_map(|(name, res)| res.err().map(|e| *e.with("check", name)))
        .collect();
    match Diagnostic::group_as("GeneratorError", errors) {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

pub mod values {
    use super::failure;
    use crate::{Result, t};
    use serde_json::{Map, Value};

    pub fn record<'a>(value: &'a Value, label: &str) -> Result<&'a Map<String, Value>> {
        value
            .as_object()
            .ok_or_else(|| failure(t!(sdk_val_object, label = label), t!(common_fix_config)))
    }
    pub fn string<'a>(value: &'a Value, label: &str) -> Result<&'a str> {
        value
            .as_str()
            .ok_or_else(|| failure(t!(sdk_val_string, label = label), t!(common_fix_config)))
    }
    pub fn optional_string<'a>(value: Option<&'a Value>, label: &str) -> Result<Option<&'a str>> {
        value.map(|v| string(v, label)).transpose()
    }
    pub fn boolean(value: &Value, label: &str) -> Result<bool> {
        value
            .as_bool()
            .ok_or_else(|| failure(t!(sdk_val_bool, label = label), t!(common_fix_config)))
    }
    pub fn string_array<'a>(value: &'a Value, label: &str) -> Result<Vec<&'a str>> {
        value
            .as_array()
            .ok_or_else(|| failure(t!(sdk_val_list, label = label), t!(sdk_val_list_hint)))?
            .iter()
            .map(|v| string(v, label))
            .collect()
    }
    pub fn one_of<'a>(value: &'a Value, label: &str, allowed: &[&str]) -> Result<&'a str> {
        let s = string(value, label)?;
        if !allowed.contains(&s) {
            return Err(failure(
                t!(sdk_val_one_of, label = label, allowed = allowed.join(", ")),
                t!(sdk_val_one_of_hint),
            ));
        }
        Ok(s)
    }
    pub fn positive_integer(value: &Value, label: &str) -> Result<u64> {
        let n = value
            .as_u64()
            .or_else(|| value.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
            .or_else(|| {
                let f = value
                    .as_f64()
                    .or_else(|| value.as_str().and_then(|s| s.trim().parse::<f64>().ok()))?;
                (f.is_finite()
                    && f > 0.0
                    && f.fract() == 0.0
                    && f < u64::MAX as f64
                    && (value.as_str().is_none() || f <= 9_007_199_254_740_991.0))
                    .then_some(f as u64)
            });
        n.filter(|&v| v > 0)
            .ok_or_else(|| failure(t!(sdk_val_pos_int, label = label), t!(sdk_val_pos_int_hint)))
    }
}
