use std::{
    io::{Read, Write},
    path::PathBuf,
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{Diagnostic, Result, metadata, t};

pub const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_OUTPUTS: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ContentKind {
    Text,
    Binary,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Payload {
    pub token: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub hash: String,
    pub kind: ContentKind,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GeneratedFile {
    pub target_relative_path: String,
    pub payload: Payload,
    #[serde(default)]
    pub generated_block_owners: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct OwnerInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    pub description: String,
    pub root_dir: PathBuf,
    pub config_path: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct BuilderInfo {
    pub root_dir: PathBuf,
    pub config_path: PathBuf,
    pub version: String,
    pub game_dir: PathBuf,
    pub game_data_dir: PathBuf,
    pub common_data_dir: PathBuf,
    pub mods_dir: PathBuf,
    pub work_dir: PathBuf,
    pub output_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub conflicts_dir: PathBuf,
    pub backup_dir: PathBuf,
    pub lock_dir: PathBuf,
    pub journal_dir: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StorageInfo {
    pub data_dir: PathBuf,
    pub session_dir: PathBuf,
}

pub const DEFAULT_CACHE_MAX_BYTES: u64 = 64 * 1024 * 1024;

fn default_cache_max_bytes() -> u64 {
    DEFAULT_CACHE_MAX_BYTES
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ContextInfo {
    pub builder: BuilderInfo,
    pub selection: Value,
    pub r#mod: OwnerInfo,
    pub patch: Option<OwnerInfo>,
    pub storage: StorageInfo,
    pub generator_id: String,
    pub variables: Value,
    pub cache_enabled: bool,
    #[serde(default = "default_cache_max_bytes")]
    pub cache_max_bytes: u64,
    pub cache_salt: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunPhase {
    Generate,
    Test,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TestStatus {
    Passed,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TestResult {
    pub name: String,
    pub status: TestStatus,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub suggestion: Option<String>,
    #[serde(default)]
    pub details: Vec<String>,
}

impl TestResult {
    pub fn passed(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            status: TestStatus::Passed,
            reason: None,
            suggestion: None,
            details: Vec::new(),
        }
    }
    pub fn failed(
        name: impl Into<String>,
        reason: impl Into<String>,
        suggestion: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            status: TestStatus::Failed,
            reason: Some(reason.into()),
            suggestion: Some(suggestion.into()),
            details: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OwnedScope {
    Owner,
    Mod,
    Data,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum HostMessage {
    Hello {
        protocol: u32,
        ymb: String,
        execution: String,
    },
    Run {
        entry: String,
        phase: RunPhase,
        test_id: Option<String>,
        context: Box<ContextInfo>,
    },
    Reply {
        id: u64,
        reply: HostReply,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PluginMessage {
    Ready {
        protocol: u32,
        requires: String,
    },
    Call {
        id: u64,
        call: HostCall,
    },
    Complete {
        outputs: Vec<GeneratedFile>,
        tests: Vec<TestResult>,
    },
    Failed {
        error: Box<Diagnostic>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "method",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum HostCall {
    ReadBaseTargets {
        paths: Vec<String>,
        kind: ContentKind,
    },
    Notice {
        reason: String,
    },
    Warning {
        reason: String,
    },
    ReadTargets {
        paths: Vec<String>,
        kind: ContentKind,
    },
    ReadOwned {
        path: String,
        scope: OwnedScope,
    },
    ResolveOwned {
        path: String,
        scope: OwnedScope,
    },
    CreateOutput {
        target: String,
        kind: ContentKind,
    },
    CreateOwned {
        path: String,
        scope: OwnedScope,
    },
    CommitOwned {
        payload: Payload,
    },
    CacheRead {
        namespace: String,
        key: String,
    },
    CacheCreate {
        namespace: String,
        key: String,
    },
    CacheCommit {
        payload: Payload,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum HostReply {
    Payloads { files: Vec<(String, Payload)> },
    OptionalPayload { payload: Option<Payload> },
    Path { token: String, path: PathBuf },
    Changed { changed: bool },
    Error { error: Box<Diagnostic> },
}

pub fn write_frame<T: Serialize>(writer: &mut impl Write, message: &T) -> Result<()> {
    let encoded = serde_json::to_vec(message).map_err(|e| protocol_error(e.to_string()))?;
    if encoded.len() > MAX_FRAME_BYTES {
        return Err(protocol_error(t!(sdk_frame_limit)));
    }
    writer
        .write_all(&(encoded.len() as u32).to_le_bytes())
        .and_then(|()| writer.write_all(&encoded))
        .and_then(|()| writer.flush())
        .map_err(|e| protocol_error(e.to_string()))
}

pub fn read_frame<T: DeserializeOwned>(reader: &mut impl Read) -> Result<T> {
    let mut header = [0; 4];
    reader
        .read_exact(&mut header)
        .map_err(|e| protocol_error(e.to_string()))?;
    let length = u32::from_le_bytes(header) as usize;
    if length == 0 || length > MAX_FRAME_BYTES {
        return Err(protocol_error(t!(sdk_frame_length)));
    }
    let mut bytes = vec![0; length];
    reader
        .read_exact(&mut bytes)
        .map_err(|e| protocol_error(e.to_string()))?;
    serde_json::from_slice(&bytes).map_err(|e| protocol_error(e.to_string()))
}

pub fn check_protocol(version: u32) -> Result<()> {
    if version != metadata::PLUGIN_VERSION {
        return Err(protocol_error(t!(
            sdk_protocol_version,
            version = version,
            expected = metadata::PLUGIN_VERSION
        )));
    }
    Ok(())
}

pub fn protocol_error(reason: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::new("GeneratorError", reason, t!(sdk_protocol_hint)).code("E25")
}
