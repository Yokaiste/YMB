use crate::{
    Diagnostic, Result,
    core::{hash, metadata, paths},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

fn receipt_path_for(executable: &Path) -> PathBuf {
    let mut name = OsString::from(executable.as_os_str());
    name.push(".ymb.json");
    PathBuf::from(name)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Artifact {
    fingerprint: String,
    executable: String,
    hash: String,
    binary: Option<String>,
}

pub fn source_fingerprint(
    builder: &Path,
    manifest: &Path,
    binary: Option<&str>,
) -> Result<Option<String>> {
    let Some(dir) = manifest.parent() else {
        return Ok(None);
    };
    let project = super::GeneratorProject {
        dir: dir.to_owned(),
        template: None,
        manifest: manifest.to_owned(),
    };
    source_fingerprint_for(builder, &project, None, binary)
}

pub fn source_fingerprint_for(
    builder: &Path,
    project_spec: &super::GeneratorProject,
    mod_meta: Option<&super::ModMetadata>,
    binary: Option<&str>,
) -> Result<Option<String>> {
    // shortcut: receipts cover project and SDK inputs, add explicit tracking before supporting external includes.
    let project = &project_spec.dir;
    let (cargo, canonical_manifest) = if project_spec.is_managed() {
        let Some(meta) = mod_meta else {
            return Ok(None);
        };
        let rendered =
            super::render_manifest(builder, project_spec, meta, super::SdkTarget::Canonical)?;
        (rendered.document, Some(rendered.text))
    } else {
        (
            super::toolchain::load_manifest(&project_spec.manifest)?,
            None,
        )
    };
    // Build scripts may read external inputs; let Cargo validate those projects on every action.
    if project.join("build.rs").is_file()
        || cargo
            .get("package")
            .and_then(|package| package.get("build"))
            .is_some_and(|build| build.as_bool() != Some(false))
    {
        return Ok(None);
    }
    let sdk = if builder.join("sdk/Cargo.toml").is_file() {
        builder.join("sdk")
    } else if !builder.join("src/sdk").is_dir() {
        if project_spec.is_managed() {
            return Ok(None);
        }
        let Some(path) = cargo
            .get("dependencies")
            .and_then(|dependencies| dependencies.get("ymb-sdk"))
            .and_then(|dependency| dependency.get("path"))
            .and_then(toml::Value::as_str)
        else {
            return Ok(None);
        };
        let sdk_crate = paths::canonical_missing(&project.join(path))?;
        let Some(sdk) = sdk_crate.parent().and_then(Path::parent) else {
            return Ok(None);
        };
        sdk.to_owned()
    } else {
        builder.to_owned()
    };
    let canonical_project = paths::canonical_missing(project)?;
    for (name, dependency) in super::toolchain::dependencies(&cargo) {
        if name != "ymb-sdk"
            && let Some(path) = dependency.get("path").and_then(toml::Value::as_str)
            && paths::strip_prefix(
                &canonical_project,
                &paths::canonical_missing(&project.join(path))?,
            )
            .is_none()
        {
            return Ok(None);
        }
    }
    let mut inputs = BTreeMap::new();
    let mut total = 0u64;
    for (label, root, skip) in [
        (
            "project",
            project.to_owned(),
            vec!["bin", "target", ".ymb", ".git", "dist"],
        ),
        ("core", sdk.join("src/core"), vec!["target"]),
        ("sdk", sdk.join("src/sdk"), vec!["target"]),
    ] {
        if !root.is_dir() {
            return Ok(None);
        }
        for path in paths::entries(&root, &skip)? {
            let meta = fs::metadata(&path).map_err(|error| Diagnostic::io(&path, error))?;
            if !meta.is_file() {
                continue;
            }
            let relative = path
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if label == "project"
                && canonical_manifest.is_some()
                && relative.eq_ignore_ascii_case("Cargo.toml")
            {
                continue;
            }
            total = total.saturating_add(meta.len());
            if inputs.len() >= 50_000 || total > 512 << 20 {
                return Ok(None);
            }
            inputs.insert(format!("{label}/{relative}"), paths::hash_file(&path)?);
        }
    }
    if let Some(rendered_text) = canonical_manifest {
        inputs.insert("project/Cargo.toml".into(), hash(rendered_text));
    }
    for package in ["core", "sdk"] {
        let catalog = sdk
            .join("resources/messages/en")
            .join(format!("{package}.json"));
        if catalog.is_file() {
            inputs.insert(format!("messages/{package}"), paths::hash_file(&catalog)?);
        }
    }
    inputs.insert("workspace".into(), hash(super::sdk_workspace(&sdk)?));
    Ok(Some(hash(
        serde_json::to_vec(&(
            metadata::PLUGIN_VERSION,
            metadata::VERSION,
            metadata::RUST_VERSION,
            std::env::consts::OS,
            std::env::consts::ARCH,
            binary,
            inputs,
        ))
        .unwrap(),
    )))
}

fn read(path: &Path, fingerprint: &Option<String>, binary: Option<&str>) -> Option<Artifact> {
    let fingerprint = fingerprint.as_ref()?;
    let receipt: Artifact =
        serde_json::from_slice(&paths::read_limited(path, 16 << 10).ok()?).ok()?;
    (receipt.fingerprint == *fingerprint && receipt.binary.as_deref() == binary).then_some(receipt)
}

pub fn current_executable(
    executable: &Path,
    fingerprint: &Option<String>,
    binary: Option<&str>,
) -> Result<bool> {
    let Some(parent) = executable.parent() else {
        return Ok(false);
    };
    let Some(file_name) = executable.file_name() else {
        return Ok(false);
    };
    let receipt_path = receipt_path_for(executable);
    paths::assert_no_links(parent, &receipt_path)?;
    Ok(
        read(&receipt_path, fingerprint, binary).is_some_and(|receipt| {
            receipt.executable == file_name.to_string_lossy()
                && paths::hash_file(executable).ok().as_deref() == Some(receipt.hash.as_str())
        }),
    )
}

pub fn stamp_executable(
    builder: &Path,
    manifest: &Path,
    binary: Option<&str>,
    executable: &Path,
) -> Result<()> {
    let Some(dir) = manifest.parent() else {
        return Ok(());
    };
    let project = super::GeneratorProject {
        dir: dir.to_owned(),
        template: None,
        manifest: manifest.to_owned(),
    };
    stamp_executable_for(builder, &project, None, binary, executable)
}

pub fn stamp_executable_for(
    builder: &Path,
    project: &super::GeneratorProject,
    mod_meta: Option<&super::ModMetadata>,
    binary: Option<&str>,
    executable: &Path,
) -> Result<()> {
    let Some(fingerprint) = source_fingerprint_for(builder, project, mod_meta, binary)? else {
        return Ok(());
    };
    let Some(file_name) = executable.file_name() else {
        return Ok(());
    };
    let receipt = Artifact {
        fingerprint,
        executable: file_name.to_string_lossy().into_owned(),
        hash: paths::hash_file(executable)?,
        binary: binary.map(str::to_owned),
    };
    paths::write_atomic(
        &receipt_path_for(executable),
        serde_json::to_vec(&receipt).unwrap(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipts_reject_changed_source_sdk_and_executable_and_keep_settings_separate() {
        let temp = tempfile::tempdir().unwrap();
        let builder = temp.path();
        let manifest = builder.join("mods/a/config/generator/Cargo.toml");
        paths::write_atomic(&manifest, "[package]\nname='fixture'\nversion='0.1.0'\n").unwrap();
        paths::write_atomic(
            &manifest.parent().unwrap().join("src/main.rs"),
            "fn main() {}\n",
        )
        .unwrap();
        for name in ["src/core/src/lib.rs", "src/sdk/src/lib.rs"] {
            paths::write_atomic(&builder.join(name), "fixture").unwrap();
        }
        paths::write_atomic(
            &builder.join("Cargo.toml"),
            "[workspace]\nmembers = ['src/core', 'src/sdk', 'src/ymb']\n",
        )
        .unwrap();
        for name in ["core", "sdk"] {
            paths::write_atomic(
                &builder.join(format!("src/{name}/Cargo.toml")),
                "[package]\nname='fixture'\nversion='0.1.0'\n",
            )
            .unwrap();
        }
        let executable = manifest.parent().unwrap().join("bin/fixture.exe");
        paths::write_atomic(&executable, "compiled fixture").unwrap();
        stamp_executable(builder, &manifest, Some("fixture"), &executable).unwrap();
        let fingerprint = source_fingerprint(builder, &manifest, Some("fixture")).unwrap();
        paths::write_atomic(
            &builder.join("Cargo.toml"),
            super::super::sdk_workspace(builder).unwrap(),
        )
        .unwrap();
        assert_eq!(
            fingerprint,
            source_fingerprint(builder, &manifest, Some("fixture")).unwrap()
        );
        assert!(current_executable(&executable, &fingerprint, Some("fixture")).unwrap());
        paths::write_atomic(&builder.join("resources/messages/en/ymb.json"), "{}").unwrap();
        assert_eq!(
            fingerprint,
            source_fingerprint(builder, &manifest, Some("fixture")).unwrap()
        );
        paths::write_atomic(&builder.join("resources/messages/en/core.json"), "{}").unwrap();
        assert_ne!(
            fingerprint,
            source_fingerprint(builder, &manifest, Some("fixture")).unwrap()
        );
        fs::remove_file(builder.join("resources/messages/en/core.json")).unwrap();
        paths::write_atomic(
            &manifest
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("ymb.mod.yaml"),
            "changed settings",
        )
        .unwrap();
        assert_eq!(
            fingerprint,
            source_fingerprint(builder, &manifest, Some("fixture")).unwrap()
        );
        paths::write_atomic(&builder.join("src/sdk/src/lib.rs"), "updated SDK").unwrap();
        assert!(
            !current_executable(
                &executable,
                &source_fingerprint(builder, &manifest, Some("fixture")).unwrap(),
                Some("fixture")
            )
            .unwrap()
        );
        paths::write_atomic(&executable, "damaged binary").unwrap();
        assert!(!current_executable(&executable, &fingerprint, Some("fixture")).unwrap());
        paths::write_atomic(
            &manifest.parent().unwrap().join("build.rs"),
            "fn main() {}\n",
        )
        .unwrap();
        assert!(
            source_fingerprint(builder, &manifest, Some("fixture"))
                .unwrap()
                .is_none()
        );
        // Remove build.rs and verify in-project path dependencies keep receipt caching working on Windows.
        fs::remove_file(manifest.parent().unwrap().join("build.rs")).unwrap();
        paths::write_atomic(
            &manifest.parent().unwrap().join("helper/Cargo.toml"),
            "[package]\nname='helper'\nversion='0.1.0'\n",
        )
        .unwrap();
        paths::write_atomic(
            &manifest,
            "[package]\nname='fixture'\nversion='0.1.0'\n[dependencies]\nhelper = { path = 'helper' }\n",
        )
        .unwrap();
        assert!(
            source_fingerprint(builder, &manifest, Some("fixture"))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn managed_generator_receipts_survive_sdk_layout_changes_and_track_inherited_config() {
        let temp = tempfile::tempdir().unwrap();
        let source_builder = temp.path().join("source-ymb");
        let portable_builder = temp.path().join("portable-ymb");
        let workspace = r#"[workspace]
members = ["src/core", "src/sdk", "src/ymb"]
resolver = "3"
[workspace.package]
version = "2.1.0"
edition = "2024"
rust-version = "1.100.1"
[workspace.dependencies]
serde_json = "1"
clap = "4"
[profile.release]
lto = "thin"
"#;
        paths::write_atomic(&source_builder.join("Cargo.toml"), workspace).unwrap();
        for name in ["core", "sdk"] {
            paths::write_atomic(
                &source_builder.join(format!("src/{name}/Cargo.toml")),
                "[package]\nname='fixture'\nversion='2.1.0'\n[dependencies]\nserde_json.workspace=true\n",
            )
            .unwrap();
            paths::write_atomic(
                &source_builder.join(format!("src/{name}/src/lib.rs")),
                "fixture",
            )
            .unwrap();
        }
        paths::write_atomic(
            &portable_builder.join("sdk/Cargo.toml"),
            super::super::sdk_workspace(&source_builder).unwrap(),
        )
        .unwrap();
        for name in ["core", "sdk"] {
            paths::copy_tree(
                &source_builder.join("src").join(name),
                &portable_builder.join("sdk/src").join(name),
            )
            .unwrap();
        }
        // Source checkouts have a full-workspace lockfile and Cargo aliases, while portable SDKs
        // ship a trimmed core+sdk lockfile and portable target-dir config; receipts must still match.
        paths::write_atomic(
            &source_builder.join("Cargo.lock"),
            "# full workspace lock\n",
        )
        .unwrap();
        paths::write_atomic(
            &source_builder.join(".cargo/config.toml"),
            "[alias]\nxtask = \"run -p xtask --\"\n",
        )
        .unwrap();
        paths::write_atomic(
            &portable_builder.join("sdk/Cargo.lock"),
            "# sdk-only lock\n",
        )
        .unwrap();
        paths::write_atomic(
            &portable_builder.join("sdk/.cargo/config.toml"),
            "[build]\ntarget-dir = \"../.ymb/target\"\n",
        )
        .unwrap();
        let mut meta = super::super::ModMetadata {
            id: "example".into(),
            version: "1.0.0".into(),
            description: Some("Fixture mod".into()),
            repository: Some("https://github.com/Yokaiste/Example".into()),
            license_file: None,
        };
        let setup_mod = |builder: &Path| {
            let gen_dir = builder.join("mods/Example/config/generator");
            paths::write_atomic(
                &gen_dir.join("ymb.cargo.toml"),
                "[dependencies]\nserde_json.workspace = true\n",
            )
            .unwrap();
            paths::write_atomic(&gen_dir.join("src/main.rs"), "fn main() {}\n").unwrap();
            super::super::resolve_project(&builder.join("mods/Example/config"), "generator")
                .unwrap()
        };
        let source_project = setup_mod(&source_builder);
        let portable_project = setup_mod(&portable_builder);
        // Generate live Cargo.toml with different SDK paths (../../../../src/sdk vs ../../../../sdk/src/sdk).
        super::super::sync_manifest(&source_builder, &source_project, &meta).unwrap();
        super::super::sync_manifest(&portable_builder, &portable_project, &meta).unwrap();
        assert_ne!(
            fs::read_to_string(&source_project.manifest).unwrap(),
            fs::read_to_string(&portable_project.manifest).unwrap()
        );
        let source_fp = source_fingerprint_for(
            &source_builder,
            &source_project,
            Some(&meta),
            Some("example"),
        )
        .unwrap();
        let portable_fp = source_fingerprint_for(
            &portable_builder,
            &portable_project,
            Some(&meta),
            Some("example"),
        )
        .unwrap();
        assert!(source_fp.is_some());
        assert_eq!(source_fp, portable_fp);
        // Changing mod version changes fingerprint.
        meta.version = "1.1.0".into();
        let bumped_fp = source_fingerprint_for(
            &source_builder,
            &source_project,
            Some(&meta),
            Some("example"),
        )
        .unwrap();
        assert_ne!(source_fp, bumped_fp);
    }
}
