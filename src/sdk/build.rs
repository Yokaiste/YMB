use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

fn main() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // Keep hash inputs relative to the checkout even when built on a different drive.
    let root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .unwrap_or(&manifest_dir);
    let standalone = manifest_dir.join("locales").is_dir();
    let workspace = !standalone && root.join("Cargo.toml").is_file();
    let (workspace_toml, strip_root) = if workspace {
        (root.join("Cargo.toml"), root)
    } else {
        (manifest_dir.join("Cargo.toml"), manifest_dir.as_path())
    };
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));

    // 1. Derive workspace metadata without pulling a TOML crate into build-dependencies.
    let ws_src = fs::read_to_string(&workspace_toml).expect("read workspace Cargo.toml");
    let ws = toml_entries(&ws_src);
    let lookup = |section: &str, key: &str| {
        ws.iter()
            .find(|(s, k, _)| s == section && k == key)
            .map(|(_, _, v)| v.as_str())
    };
    let mut meta = String::new();
    for key in ["config", "json", "plugin", "cache", "journal", "backup"] {
        let val = lookup("workspace.metadata.ymb", &format!("{key}-version"))
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or_else(|| panic!("[workspace.metadata.ymb] {key}-version must be a u32"));
        let _ = writeln!(
            meta,
            "pub const {}_VERSION: u32 = {val};",
            key.to_uppercase()
        );
    }
    let edition = lookup("workspace.package", "edition")
        .and_then(unquote_basic)
        .expect("[workspace.package] edition");
    let _ = writeln!(meta, "pub const EDITION: &str = {edition:?};");

    // 2. Compile locales/*.toml into static compile-time-checked lookup tables.
    let locales_dir = if standalone {
        manifest_dir.join("locales")
    } else {
        root.join("locales")
    };
    println!("cargo:rerun-if-changed={}", locales_dir.display());
    let mut locale_files: Vec<(String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(&locales_dir).expect("read locales/") {
        let path = entry.expect("locale entry").path();
        if path.extension().and_then(|s| s.to_str()) == Some("toml")
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        {
            locale_files.push((stem.to_ascii_lowercase(), path));
        }
    }
    locale_files.sort();
    let mut catalogs: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (lang, path) in &locale_files {
        assert!(
            is_identifier(lang),
            "{}: locale file names must be identifiers",
            path.display()
        );
        let src = fs::read_to_string(path).expect("read locale file");
        catalogs.insert(lang.clone(), parse_locale_toml(&src, path));
    }
    let en = catalogs.get("en").expect("locales/en.toml must exist");
    for (lang, entries) in &catalogs {
        for key in entries.keys().filter(|k| !en.contains_key(*k)) {
            println!("cargo:warning=locales/{lang}.toml: unknown key '{key}' is ignored");
        }
    }
    fs::write(out_dir.join("i18n.rs"), render_i18n(&catalogs)).expect("write i18n.rs");

    // 3. Deterministic SDK BUILD_ID: SDK sources, locales, and only the workspace
    //    metadata the SDK consumes, so host-only dependency bumps keep caches valid.
    let sdk_toml = manifest_dir.join("Cargo.toml");
    let mut inputs = vec![sdk_toml.clone(), manifest_dir.join("build.rs")];
    inputs.extend(locale_files.iter().map(|(_, path)| path.clone()));
    collect_rs(&manifest_dir.join("src"), &mut inputs);
    let mut keyed: Vec<(String, PathBuf)> = inputs
        .into_iter()
        .map(|input| {
            let rel = input
                .strip_prefix(strip_root)
                .unwrap_or(&input)
                .to_string_lossy()
                .replace('\\', "/");
            (rel, input)
        })
        .collect();
    keyed.sort();
    let mut digest = Sha256::new();
    for (rel, input) in &keyed {
        println!("cargo:rerun-if-changed={}", input.display());
        digest.update(rel.as_bytes());
        digest.update([0]);
        digest.update(fs::read(input).expect("read fingerprint input"));
        digest.update([0]);
    }
    if workspace {
        println!("cargo:rerun-if-changed={}", workspace_toml.display());
        let sdk_src = fs::read_to_string(&sdk_toml).expect("read SDK Cargo.toml");
        let deps: BTreeSet<String> = toml_entries(&sdk_src)
            .into_iter()
            .filter(|(section, _, _)| section.ends_with("dependencies"))
            .filter_map(|(_, key, _)| key.split('.').next().map(str::to_owned))
            .collect();
        let used: BTreeSet<String> = ws
            .iter()
            .filter(|(section, key, _)| {
                section == "workspace.package"
                    || section == "workspace.metadata.ymb"
                    || (section == "workspace.dependencies" && deps.contains(key))
            })
            .map(|(section, key, value)| format!("[{section}] {key} = {value}"))
            .collect();
        for line in used {
            digest.update(line.as_bytes());
            digest.update([0]);
        }
    }
    let hash = hex(&digest.finalize());
    let _ = writeln!(meta, "pub const BUILD_ID: &str = \"{hash}\";");
    fs::write(out_dir.join("metadata.rs"), meta).expect("write metadata.rs");
}

fn render_i18n(catalogs: &BTreeMap<String, BTreeMap<String, String>>) -> String {
    let en = &catalogs["en"];
    let mut out = String::from(
        "#[allow(non_camel_case_types)]\n#[derive(Clone, Copy, Debug, PartialEq, Eq)]\npub enum Key {\n",
    );
    for key in en.keys() {
        let _ = writeln!(out, "    {key},");
    }
    out.push_str("}\n");
    let langs: Vec<&str> = catalogs.keys().map(String::as_str).collect();
    let _ = writeln!(out, "pub const LOCALES: &[&str] = &{langs:?};");
    out.push_str("pub fn lookup(locale: usize, key: Key) -> &'static str {\n");
    if catalogs.len() > 1 {
        out.push_str("    match locale {\n");
        for (index, (lang, entries)) in catalogs.iter().enumerate() {
            if lang == "en" {
                continue;
            }
            let _ = writeln!(out, "        {index} => match key {{");
            let mut known = 0;
            for (k, v) in entries.iter().filter(|(k, _)| en.contains_key(*k)) {
                known += 1;
                let _ = writeln!(out, "            Key::{k} => {v:?},");
            }
            // A complete translation must not emit an unreachable fallback arm.
            if known < en.len() {
                out.push_str("            _ => lookup(EN, key),\n");
            }
            out.push_str("        },\n");
        }
        out.push_str("        _ => match key {\n");
        for (k, v) in en {
            let _ = writeln!(out, "            Key::{k} => {v:?},");
        }
        out.push_str("        },\n    }\n}\n");
    } else {
        out.push_str("    let _ = locale;\n    match key {\n");
        for (k, v) in en {
            let _ = writeln!(out, "        Key::{k} => {v:?},");
        }
        out.push_str("    }\n}\n");
    }
    let en_index = langs.iter().position(|l| *l == "en").unwrap();
    let _ = writeln!(out, "pub const EN: usize = {en_index};");
    out
}

/// Flatten simple `key = value` lines into `(section, key, raw value)` triples.
fn toml_entries(src: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut section = String::new();
    for raw in src.trim_start_matches('\u{feff}').lines() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = sec.trim_matches(['[', ']']).trim().to_owned();
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            out.push((section.clone(), k.trim().to_owned(), v.trim().to_owned()));
        }
    }
    out
}

fn strip_comment(line: &str) -> &str {
    let mut quote = None;
    let mut escaped = false;
    for (at, ch) in line.char_indices() {
        match (quote, ch) {
            _ if escaped => escaped = false,
            (Some('"'), '\\') => escaped = true,
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(ch),
            (None, '#') => return &line[..at],
            _ => (),
        }
    }
    line
}

fn unquote_basic(raw: &str) -> Option<String> {
    raw.strip_prefix('"')?.strip_suffix('"').map(str::to_owned)
}

fn is_identifier(s: &str) -> bool {
    let mut b = s.bytes();
    b.next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn parse_locale_toml(src: &str, path: &Path) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut section = String::new();
    for (lineno, raw) in src.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = sec.trim().to_owned();
            if !is_identifier(&section) {
                locale_error(path, lineno, "invalid locale section name");
            }
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            locale_error(path, lineno, "invalid locale line");
        };
        let k = k.trim();
        if !is_identifier(k) {
            locale_error(path, lineno, "invalid locale key");
        }
        let key = if section.is_empty() {
            k.to_owned()
        } else {
            format!("{section}_{k}")
        };
        let Some(val) = unescape_toml_string(v.trim()) else {
            locale_error(path, lineno, "invalid string value");
        };
        if map.insert(key.clone(), val).is_some() {
            locale_error(path, lineno, &format!("duplicate key {key}"));
        }
    }
    map
}

fn locale_error(path: &Path, lineno: usize, why: &str) -> ! {
    panic!("{}:{}: {why}", path.display(), lineno + 1)
}

fn unescape_toml_string(raw: &str) -> Option<String> {
    let inner = raw.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return None,
            '\\' => (),
            _ => {
                out.push(ch);
                continue;
            }
        }
        match chars.next()? {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            '\\' => out.push('\\'),
            '"' => out.push('"'),
            esc @ ('u' | 'U') => {
                let len = if esc == 'u' { 4 } else { 8 };
                let digits: String = chars.by_ref().take(len).collect();
                if digits.len() != len || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                out.push(char::from_u32(u32::from_str_radix(&digits, 16).ok()?)?);
            }
            _ => return None,
        }
    }
    Some(out)
}

fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
    println!("cargo:rerun-if-changed={}", dir.display());
    for entry in fs::read_dir(dir).expect("read src dir") {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        if entry.file_type().expect("file type").is_dir() {
            collect_rs(&path, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs")
            && entry.file_name() != "tests.rs"
        {
            out.push(path);
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}
