use crate::{Result, core::paths};
use std::{path::Path, process::Command};

mod artifact;
mod manifest;
mod toolchain;
pub use artifact::{
    current_executable, source_fingerprint, source_fingerprint_for, stamp_executable,
    stamp_executable_for,
};
pub use manifest::{
    GeneratorProject, ModMetadata, RenderedManifest, SdkTarget, SyncResult,
    derive_github_repository, find_license_file, rebase_for_directory, relative_path,
    render_manifest, resolve_project, sync_manifest,
};
pub use toolchain::{
    PORTABLE_HOST, Toolchain, discover, discover_for, project_requirement,
    project_requirement_from_manifest, required,
};

pub fn command(builder: &Path, mod_id: &str, manifest: &Path) -> Result<Command> {
    let toolchain = discover(builder, |command| {
        command
            .output()
            .map_err(|error| crate::Diagnostic::io(Path::new(command.get_program()), error))
    })?;
    build_command(builder, mod_id, manifest, &toolchain)
}

pub fn target_directory(builder: &Path, mod_id: &str) -> Result<std::path::PathBuf> {
    paths::resolve(&crate::core::storage::session(builder, mod_id)?, "compiler")
}

pub(crate) fn sdk_workspace_value(root: &Path) -> Result<toml::Value> {
    let mut manifest = toolchain::load_manifest(&root.join("Cargo.toml"))?;
    let Some(workspace) = manifest
        .get_mut("workspace")
        .and_then(toml::Value::as_table_mut)
    else {
        return Err(crate::Diagnostic::new(
            "ConfigError",
            crate::messages::text("compiler.sdk_workspace.missing_workspace_table"),
            crate::messages::text("compiler.sdk_workspace.correct_the_sdk_workspace_manifest"),
        ));
    };
    workspace.insert(
        "members".into(),
        toml::Value::Array(vec![
            toml::Value::String("src/core".into()),
            toml::Value::String("src/sdk".into()),
        ]),
    );
    let mut needed = std::collections::HashSet::new();
    let mut found_members = false;
    for name in ["core", "sdk"] {
        let member_path = root.join("src").join(name).join("Cargo.toml");
        if member_path.is_file() {
            found_members = true;
            let member = toolchain::load_manifest(&member_path)?;
            needed.extend(
                toolchain::dependencies(&member)
                    .filter(|(_, value)| {
                        value.get("workspace").and_then(toml::Value::as_bool) == Some(true)
                    })
                    .map(|(name, _)| name.clone()),
            );
        }
    }
    if let Some(extra) = workspace
        .get("metadata")
        .and_then(|meta| meta.get("ymb"))
        .and_then(|ymb| ymb.get("generator"))
        .and_then(|generator| generator.get("dependencies"))
        .and_then(toml::Value::as_array)
    {
        for name in extra.iter().filter_map(toml::Value::as_str) {
            needed.insert(name.to_owned());
        }
    }
    if found_members
        && let Some(dependencies) = manifest
            .get_mut("workspace")
            .and_then(|workspace| workspace.get_mut("dependencies"))
            .and_then(toml::Value::as_table_mut)
    {
        dependencies.retain(|name, _| needed.contains(name));
    }
    Ok(manifest)
}

pub fn sdk_workspace(root: &Path) -> Result<String> {
    let manifest = sdk_workspace_value(root)?;
    toml::to_string_pretty(&manifest).map_err(|e| {
        crate::Diagnostic::new(
            "ConfigError",
            e.to_string(),
            crate::messages::text("compiler.sdk_workspace.correct_the_sdk_workspace_manifest"),
        )
    })
}

pub fn build_command(
    builder: &Path,
    mod_id: &str,
    manifest: &Path,
    toolchain: &Toolchain,
) -> Result<Command> {
    let target = target_directory(builder, mod_id)?;
    let mut command = toolchain.command(&toolchain.cargo);
    command
        .args([
            "build",
            "--release",
            "--message-format=json-render-diagnostics",
            "--manifest-path",
        ])
        .arg(manifest)
        .arg("--target-dir")
        .arg(target)
        .args(["--target", &toolchain.host]);
    #[cfg(windows)]
    if toolchain.host.ends_with("windows-msvc") {
        command.args([
            "--config",
            &format!(
                r#"target.{}.rustflags=["-C","target-feature=+crt-static"]"#,
                toolchain.host
            ),
        ]);
    }
    Ok(command)
}
