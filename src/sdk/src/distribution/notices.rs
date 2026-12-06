use super::*;

pub fn notices_with_compiler(
    stage: &Path,
    metadata: &Value,
    packages: &HashSet<String>,
    rustc: &Path,
) -> Result<()> {
    let mut text = crate::messages::text("distribution.notices.templates.header").to_owned();
    let compiler = execute(Command::new(rustc).args(["--print", "sysroot"]))?;
    let compiler = PathBuf::from(
        String::from_utf8(compiler)
            .map_err(|e| error(e.to_string()))?
            .trim(),
    );
    paths::copy_atomic_volatile(
        &compiler.join("share/doc/rust/COPYRIGHT-library.html"),
        &stage.join("licenses/rust-standard-library.html"),
    )?;
    let version = execute(Command::new(rustc).arg("--version"))?;
    text.push_str(&crate::messages::format(
        "distribution.notices.templates.rust",
        &[("VERSION", String::from_utf8_lossy(&version).trim())],
    ));
    for p in metadata["packages"].as_array().ok_or_else(|| {
        error(crate::messages::text(
            "distribution.notices.notices_with_compiler.cargo_metadata_has_no_packages",
        ))
    })? {
        if p["source"].is_null() || !packages.contains(p["id"].as_str().unwrap_or("")) {
            continue;
        }
        let Some(pkg_name) = p["name"].as_str() else {
            continue;
        };
        let pkg_version = p["version"].as_str().unwrap_or("");
        text.push_str(&crate::messages::format(
            "distribution.notices.templates.package",
            &[
                ("NAME", pkg_name),
                ("VERSION", pkg_version),
                (
                    "LICENSE",
                    p["license"].as_str().unwrap_or(crate::messages::text(
                        "distribution.notices.notices_with_compiler.see_license_text",
                    )),
                ),
                (
                    "SOURCE",
                    p["repository"].as_str().unwrap_or("https://crates.io"),
                ),
            ],
        ));
        let Some(dir) = p["manifest_path"]
            .as_str()
            .and_then(|m| Path::new(m).parent())
        else {
            continue;
        };
        let mut licenses = Vec::new();
        let mut seen = HashSet::new();
        let mut push_unique = |path: PathBuf| {
            if let Ok(resolved) = paths::canonical_missing(&path)
                && seen.insert(paths::key(resolved.to_string_lossy()))
            {
                licenses.push(path);
            }
        };
        if let Some(file) = p["license_file"].as_str() {
            let candidate = dir.join(file);
            if candidate.is_file() {
                push_unique(candidate);
            }
        }
        for item in fs::read_dir(dir).map_err(|e| Diagnostic::io(dir, e))? {
            let path = item.map_err(|e| Diagnostic::io(dir, e))?.path();
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_uppercase()) else {
                continue;
            };
            if path.is_file()
                && (name.starts_with("LICENSE")
                    || name.starts_with("COPYING")
                    || name.starts_with("NOTICE")
                    || name == "COPYRIGHT")
            {
                push_unique(path);
            } else if path.is_dir() && matches!(name.as_str(), "LICENSES" | ".LICENSES") {
                for nested in files(&path, &[])? {
                    push_unique(nested);
                }
            }
        }
        licenses.sort_by_cached_key(|path| paths::key(path.to_string_lossy()));
        if licenses.is_empty() {
            if pkg_name == "qrcodegen" {
                let path = dir.join("src/lib.rs");
                let source = fs::read_to_string(&path).map_err(|e| Diagnostic::io(&path, e))?;
                let header = source
                    .split_once("*/")
                    .ok_or_else(|| {
                        error(crate::messages::text(
                            "distribution.notices.notices_with_compiler.qrcodegen_license_header_is_missing",
                        ))
                    })?
                    .0;
                if !header.contains("Permission is hereby granted") {
                    return Err(error(crate::messages::text(
                        "distribution.notices.notices_with_compiler.qrcodegen_license_text_changed",
                    )));
                }
                text.push_str(&crate::messages::format(
                    "distribution.notices.templates.source_license",
                    &[("HEADER", header)],
                ));
                continue;
            }
            return Err(error(crate::messages::format(
                "distribution.notices.notices_with_compiler.arg0_has_no_bundled_license_text",
                &[("ARG0", pkg_name)],
            )));
        }
        for file in licenses {
            let contents = fs::read_to_string(&file).map_err(|e| Diagnostic::io(&file, e))?;
            let rel = paths::strip_prefix(dir, &file)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| {
                    file.file_name().map_or_else(
                        || file.to_string_lossy().into_owned(),
                        |n| n.to_string_lossy().into_owned(),
                    )
                });
            let trimmed = contents.trim();
            if trimmed.contains("~~~") {
                let mut fence = "~~~~".to_owned();
                while trimmed.contains(&fence) {
                    fence.push('~');
                }
                text.push_str(&format!("\n### {rel}\n\n{fence}text\n{trimmed}\n{fence}\n"));
            } else {
                text.push_str(&crate::messages::format(
                    "distribution.notices.templates.file",
                    &[("PATH", rel.as_str()), ("TEXT", trimmed)],
                ));
            }
        }
    }
    paths::write_atomic(&stage.join("THIRD_PARTY_NOTICES.md"), text)
}
