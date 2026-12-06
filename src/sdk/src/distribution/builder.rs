use super::*;
use crate::{compiler, core::metadata};

pub fn build(
    root: &Path,
    toolchain: &compiler::Toolchain,
) -> Result<(PathBuf, std::collections::HashSet<String>)> {
    let running = std::env::current_exe().map_err(|cause| Diagnostic::io(root, cause))?;
    build_for(root, toolchain, &running)
}

fn build_for(
    root: &Path,
    toolchain: &compiler::Toolchain,
    running: &Path,
) -> Result<(PathBuf, HashSet<String>)> {
    let mut command = toolchain.command(&toolchain.cargo);
    command.current_dir(root).args([
        "build",
        "--release",
        "--locked",
        "--package",
        "ymb",
        "--message-format=json-render-diagnostics",
        "--target",
        &toolchain.host,
    ]);
    // Windows cannot replace a running executable in Cargo's target-specific release folder.
    if running
        .file_stem()
        .is_some_and(|name| name.eq_ignore_ascii_case("ymb"))
        && running
            .parent()
            .is_some_and(|dir| dir.ends_with(Path::new(&toolchain.host).join("release")))
    {
        let cache = root.join(".ymb/target");
        let installer = cache.join("installer");
        let target = if paths::overlaps(&installer, running)? {
            cache
        } else {
            installer
        };
        paths::assert_no_links(root, &target)?;
        command.arg("--target-dir").arg(target);
    }
    let stdout = execute(&mut command)?;
    let messages: Vec<_> = String::from_utf8_lossy(&stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|v| v["reason"] == "compiler-artifact")
        .collect();
    let packages = messages
        .iter()
        .filter_map(|v| v["package_id"].as_str().map(str::to_owned))
        .collect();
    let executable = messages
        .iter()
        .find_map(|v| {
            (v["target"]["name"] == "ymb")
                .then(|| v["executable"].as_str().map(PathBuf::from))
                .flatten()
        })
        .ok_or_else(|| {
            error(crate::messages::text(
                "distribution.builder.build.cargo_did_not_return_the_builder_executable",
            ))
        })?;
    Ok((executable, packages))
}
pub fn stage(
    root: &Path,
    stage: &Path,
    executable: &Path,
    packages: &HashSet<String>,
    toolchain: &compiler::Toolchain,
) -> Result<()> {
    let sdk = stage.join(layout::SDK);
    paths::copy_tree_volatile(&root.join("resources/release/structure"), stage)?;
    paths::copy_atomic_volatile(executable, &stage.join(layout::EXECUTABLE))?;
    for file in ["README.md", "LICENSE", "NOTICE", layout::CONFIG] {
        paths::copy_atomic_volatile(&root.join(file), &stage.join(file))?;
    }
    paths::copy_tree_volatile(&root.join("docs"), &stage.join("docs"))?;
    paths::copy_tree_filtered_volatile(
        &root.join("resources"),
        &stage.join("resources"),
        &["release", "messages", "README.md"],
    )?;
    let cargo_config_path = root.join(".cargo/config.toml");
    let mut cargo_config: toml::Value = toml::from_str(
        &fs::read_to_string(&cargo_config_path)
            .map_err(|e| Diagnostic::io(&cargo_config_path, e))?,
    )
    .map_err(|e| error(e.to_string()))?;
    if let Some(table) = cargo_config.as_table_mut() {
        table.remove("alias");
        let build_table = table
            .entry("build")
            .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
        if let Some(build_map) = build_table.as_table_mut() {
            build_map.insert(
                "target-dir".into(),
                toml::Value::String("../.ymb/target".into()),
            );
        }
    }
    let portable_config =
        toml::to_string_pretty(&cargo_config).map_err(|e| error(e.to_string()))?;
    paths::write_atomic_volatile(&sdk.join(".cargo/config.toml"), &portable_config)?;
    paths::copy_tree_volatile(&root.join("src/fixtures"), &sdk.join("src/fixtures"))?;
    for name in ["core", "sdk"] {
        paths::copy_tree_volatile(&root.join("src").join(name), &sdk.join("src").join(name))?;
        let catalog = format!("resources/messages/en/{name}.json");
        paths::copy_atomic_volatile(&root.join(&catalog), &sdk.join(&catalog))?;
    }
    for file in ["LICENSE", "NOTICE"] {
        paths::copy_atomic_volatile(&root.join(file), &sdk.join(file))?;
    }
    paths::write_atomic_volatile(&sdk.join("Cargo.toml"), compiler::sdk_workspace(root)?)?;
    write_sdk_lockfile(root, &sdk, toolchain)?;
    licenses(root, stage, packages, toolchain)?;
    let imports = imports(&stage.join(layout::EXECUTABLE))?;
    let is_gnullvm = toolchain.host.ends_with("windows-gnullvm");
    for library in &imports {
        let lower = library.to_lowercase();
        let forbidden_common = [
            "vcruntime",
            "msvcp",
            "msvcr",
            "libgcc",
            "libstdc++",
            "libwinpthread",
        ]
        .iter()
        .any(|bad| lower.contains(bad));
        // On windows-msvc we verify +crt-static eliminated UCRT DLLs too; on windows-gnullvm
        // Windows 10/11 inbox UCRT (ucrtbase / api-ms-win-crt-*) is always present in System32.
        let forbidden_crt = !is_gnullvm
            && ["ucrtbase", "api-ms-win-crt-"]
                .iter()
                .any(|bad| lower.contains(bad));
        if forbidden_common || forbidden_crt {
            return Err(error(crate::messages::format(
                "distribution.builder.stage.unexpected_runtime_import_library",
                &[("LIBRARY", library)],
            )));
        }
    }
    let mut manifest = manifest(stage, "release-manifest.json", metadata::VERSION)?;
    for (key, value) in [
        ("configVersion", metadata::CONFIG_VERSION),
        ("jsonVersion", metadata::JSON_VERSION),
        ("pluginVersion", metadata::PLUGIN_VERSION),
        ("stateVersion", metadata::STATE_VERSION),
        ("journalVersion", metadata::JOURNAL_VERSION),
        ("cacheVersion", metadata::CACHE_VERSION),
    ] {
        manifest[key] = json!(value);
    }
    manifest["imports"] = json!(imports);
    paths::write_atomic(
        &stage.join("release-manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
}

fn write_sdk_lockfile(root: &Path, sdk: &Path, toolchain: &compiler::Toolchain) -> Result<()> {
    let workspace_lock = root.join("Cargo.lock");
    if workspace_lock.is_file() {
        // Seed from the audited workspace Cargo.lock so Cargo keeps exact pinned versions
        // (including any crate later yanked on crates.io) while pruning non-SDK members.
        paths::copy_atomic_volatile(&workspace_lock, &sdk.join("Cargo.lock"))?;
        execute(toolchain.command(&toolchain.cargo).current_dir(sdk).args([
            "metadata",
            "--format-version",
            "1",
            "--offline",
        ]))?;
        execute(toolchain.command(&toolchain.cargo).current_dir(sdk).args([
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--offline",
        ]))?;
    } else {
        execute(
            toolchain
                .command(&toolchain.cargo)
                .current_dir(sdk)
                .args(["generate-lockfile", "--offline"]),
        )?;
    }
    Ok(())
}
fn licenses(
    root: &Path,
    stage: &Path,
    packages: &std::collections::HashSet<String>,
    toolchain: &compiler::Toolchain,
) -> Result<()> {
    let stdout = execute(toolchain.command(&toolchain.cargo).current_dir(root).args([
        "metadata",
        "--format-version",
        "1",
        "--locked",
        "--filter-platform",
        &toolchain.host,
    ]))?;
    let metadata: Value = serde_json::from_slice(&stdout).map_err(|e| error(e.to_string()))?;
    notices_with_compiler(stage, &metadata, packages, &toolchain.rustc)
}
fn imports(path: &Path) -> Result<Vec<String>> {
    let bytes = fs::read(path).map_err(|e| Diagnostic::io(path, e))?;
    let u16_at = |at: usize| -> Result<usize> {
        Ok(u16::from_le_bytes(
            bytes
                .get(at..at + 2)
                .ok_or_else(|| {
                    error(crate::messages::text(
                        "distribution.builder.imports.truncated_pe_header",
                    ))
                })?
                .try_into()
                .unwrap(),
        ) as usize)
    };
    let u32_at = |at: usize| -> Result<usize> {
        Ok(u32::from_le_bytes(
            bytes
                .get(at..at + 4)
                .ok_or_else(|| {
                    error(crate::messages::text(
                        "distribution.builder.imports.truncated_pe_header",
                    ))
                })?
                .try_into()
                .unwrap(),
        ) as usize)
    };
    if bytes.get(..2) != Some(b"MZ") {
        return Err(error(crate::messages::text(
            "distribution.builder.imports.executable_has_no_dos_header",
        )));
    }
    let pe = u32_at(60)?;
    if bytes.get(pe..pe + 4) != Some(b"PE\0\0") {
        return Err(error(crate::messages::text(
            "distribution.builder.imports.executable_has_no_pe_header",
        )));
    }
    let count = u16_at(pe + 6)?;
    let optional_size = u16_at(pe + 20)?;
    let optional = pe + 24;
    if optional_size < 124 || u16_at(optional)? != 0x20b {
        return Err(error(crate::messages::text(
            "distribution.builder.imports.release_is_not_a_64_bit_pe",
        )));
    }
    let dir_count = u32_at(optional + 108)?;
    if dir_count < 2 {
        return Ok(Vec::new());
    }
    let import_rva = u32_at(optional + 112 + 8)?;
    if import_rva == 0 {
        return Ok(Vec::new());
    }
    let sections = optional + optional_size;
    let offset = |rva: usize| -> Result<usize> {
        for section in 0..count {
            let at = sections + section * 40;
            let start = u32_at(at + 12)?;
            let raw_size = u32_at(at + 16)?;
            if rva >= start && rva < start.saturating_add(raw_size) {
                return Ok(u32_at(at + 20)? + rva - start);
            }
        }
        Err(error(crate::messages::text(
            "distribution.builder.imports.invalid_pe_import_address",
        )))
    };
    let mut descriptor = offset(import_rva)?;
    let mut imports = Vec::new();
    for _ in 0..256 {
        let name = u32_at(descriptor + 12)?;
        if name == 0 {
            return Ok(imports);
        }
        let at = offset(name)?;
        let tail = bytes.get(at..).ok_or_else(|| {
            error(crate::messages::text(
                "distribution.builder.imports.truncated_pe_import",
            ))
        })?;
        let end = tail.iter().take(256).position(|b| *b == 0).ok_or_else(|| {
            error(crate::messages::text(
                "distribution.builder.imports.invalid_pe_library_name",
            ))
        })?;
        imports.push(String::from_utf8(tail[..end].to_vec()).map_err(|e| error(e.to_string()))?);
        descriptor += 20;
    }
    Err(error(crate::messages::text(
        "distribution.builder.imports.too_many_pe_imports",
    )))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn source_releases_leave_the_running_host_executable_untouched() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir().unwrap();
        paths::write_atomic(
            &root.path().join("Cargo.toml"),
            "[package]\nname='ymb'\nversion='0.1.0'\nedition='2024'\n[workspace]\n",
        )
        .unwrap();
        paths::write_atomic(
            &root.path().join("Cargo.lock"),
            "version = 4\n[[package]]\nname = 'ymb'\nversion = '0.1.0'\n",
        )
        .unwrap();
        paths::write_atomic(
            &root.path().join(".cargo/config.toml"),
            "[build]\ntarget-dir='output'\n",
        )
        .unwrap();
        paths::write_atomic(
            &root.path().join("src/main.rs"),
            "fn main() { println!(\"fixture builder\"); }\n",
        )
        .unwrap();
        let running = root.path().join("output/release/ymb.exe");
        paths::write_atomic(&running, "running host executable").unwrap();
        let _held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&running)
            .unwrap();
        let toolchain = compiler::discover(root.path(), |command| {
            command.output().map_err(|cause| error(cause.to_string()))
        })
        .unwrap();
        let (executable, _) = build(root.path(), &toolchain).unwrap();
        assert_ne!(executable, running);
        assert_eq!(
            fs::read_to_string(&running).unwrap(),
            "running host executable"
        );
        assert_eq!(
            String::from_utf8(execute(&mut Command::new(executable)).unwrap())
                .unwrap()
                .trim(),
            "fixture builder"
        );
        let running = root
            .path()
            .join("output")
            .join(&toolchain.host)
            .join("release/ymb.exe");
        let original = paths::hash_file(&running).unwrap();
        let _held_host = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&running)
            .unwrap();
        let (second, _) = build_for(root.path(), &toolchain, &running).unwrap();
        assert_ne!(second, running);
        assert!(second.is_file());
        assert_eq!(paths::hash_file(&running).unwrap(), original);
        paths::write_atomic(&root.path().join("src/main.rs"), "fn main( {").unwrap();
        let failure = build_for(root.path(), &toolchain, &running).unwrap_err();
        assert!(
            failure
                .details
                .iter()
                .any(|line| line.contains("src/main.rs") || line.contains("src\\main.rs"))
        );
        assert!(
            !failure
                .details
                .iter()
                .any(|line| line.contains("compiler-artifact"))
        );
    }
    #[test]
    fn malformed_pe_does_not_panic() {
        assert!(
            imports(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("Cargo.toml")
                    .as_path()
            )
            .is_err()
        );
    }

    #[cfg(windows)]
    #[test]
    fn sdk_lockfile_seeds_from_workspace_and_prunes_non_sdk_members() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        let sdk = temp.path().join("sdk");
        paths::write_atomic(
            &root.join("Cargo.lock"),
            "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"1.0.0\"\ndependencies = [\"sdk-lib\"]\n\n[[package]]\nname = \"sdk-lib\"\nversion = \"1.0.0\"\n",
        )
        .unwrap();
        paths::write_atomic(
            &sdk.join("Cargo.toml"),
            "[workspace]\nmembers = [\"lib\"]\nresolver = \"3\"\n",
        )
        .unwrap();
        paths::write_atomic(
            &sdk.join("lib/Cargo.toml"),
            "[package]\nname = \"sdk-lib\"\nversion = \"1.0.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        paths::write_atomic(&sdk.join("lib/src/lib.rs"), "pub fn ok() {}\n").unwrap();
        let toolchain = compiler::discover(&root, |command| {
            command.output().map_err(|cause| error(cause.to_string()))
        })
        .unwrap();
        write_sdk_lockfile(&root, &sdk, &toolchain).unwrap();
        let locked = fs::read_to_string(sdk.join("Cargo.lock")).unwrap();
        assert!(locked.contains("name = \"sdk-lib\""), "{locked}");
        assert!(!locked.contains("name = \"app\""), "{locked}");
    }
}
