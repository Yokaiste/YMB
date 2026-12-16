mod base;
pub mod commands;
pub mod compiler;
pub mod config;
pub mod deploy;
pub mod diagnostics;
pub mod engine;
pub mod fix;
mod inputs;
pub mod plan;
pub mod plugin;
pub mod release;
pub mod state;
pub mod ui;

use std::path::{Path, PathBuf};

use ymb_sdk::{Result, paths};

pub mod layout {
    pub const CONFIG: &str = "ymb.yaml";
    pub const LOCAL_CONFIG: &str = ".ymb/config.yaml";
    pub const MOD_CONFIG: &str = "mod.yaml";
    pub const PATCH_CONFIG: &str = "patch.yaml";
    pub const GENERATOR_MANIFEST: &str = "generator.toml";
    pub const EXECUTABLE: &str = if cfg!(windows) { "YMB.exe" } else { "YMB" };
}

pub mod storage {
    use super::*;
    use ymb_sdk::hash;

    pub fn data_dir(config_root: &Path) -> Result<PathBuf> {
        paths::resolve(config_root, ".ymb")
    }

    pub fn disposable(name: &str) -> bool {
        matches!(
            name,
            "generators" | "cache" | "dist.previous" | "dist.lock" | "dist.lock.owner"
        ) || ["run-", "stage-", "dist-"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
    }

    pub fn session_dir(builder_root: &Path, mod_id: &str) -> Result<PathBuf> {
        let id = paths::identifier(mod_id)?;
        paths::resolve(builder_root, &format!(".ymb/sessions/{id}"))
    }

    pub fn generator_bin(
        config_root: &Path,
        manifest: &Path,
        binary: Option<&str>,
    ) -> Result<PathBuf> {
        let stem = binary
            .map(str::to_owned)
            .or_else(|| {
                manifest
                    .parent()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "generator".into());
        let safe: String = stem
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let rel = paths::strip_prefix(config_root, manifest)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|| manifest.to_string_lossy().replace('\\', "/"));
        let tag = &hash(paths::key(rel))[..8];
        let ext = if cfg!(windows) { ".exe" } else { "" };
        paths::resolve(config_root, &format!(".ymb/generators/{safe}-{tag}{ext}"))
    }
}

#[cfg(test)]
mod tests;
