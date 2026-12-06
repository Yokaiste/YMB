use super::*;
use semver::{Version, VersionReq};

pub(super) fn curl() -> Result<PathBuf> {
    let system = std::env::var_os("SystemRoot").ok_or_else(|| {
        error(crate::messages::text(
            "deploy.download.curl.windows_systemroot_is_missing",
        ))
    })?;
    let curl = PathBuf::from(system).join("System32/curl.exe");
    if !curl.is_file() {
        return Err(error(crate::messages::text(
            "deploy.download.curl.windows_curl_exe_is_missing_restore_the",
        )));
    }
    Ok(curl)
}
pub(crate) fn download(url: &str, target: &Path) -> Result<()> {
    if !url.starts_with("https://") {
        return Err(error(crate::messages::text(
            "deploy.download.download.download_url_must_use_https",
        )));
    }
    let parent = target.parent().ok_or_else(|| {
        Diagnostic::io(
            target,
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing parent folder"),
        )
    })?;
    paths::assert_no_links(parent, target)?;
    let temporary = paths::temporary_sibling(target);
    let mut command = Command::new(curl()?);
    command
        .args([
            "--disable",
            "--globoff",
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--retry",
            "3",
            "--connect-timeout",
            "20",
            "--max-time",
            "600",
            "--max-filesize",
            "1073741824",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--user-agent",
            "YMB-Installer",
            "--output",
        ])
        .arg(&temporary)
        .arg(url);
    if url.starts_with("https://api.github.com/") {
        command.args([
            "--header",
            "Accept: application/vnd.github+json",
            "--header",
            "X-GitHub-Api-Version: 2026-03-10",
        ]);
    }
    let result = execute(&mut command).and_then(|_| {
        paths::rename(&temporary, target).map_err(|error| Diagnostic::io(target, error))
    });
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}
fn download_builder(release: &Value, output: &Path) -> Result<()> {
    let asset = builder_archive(release).ok_or_else(|| {
        error(crate::messages::text(
            "deploy.download.release_asset.expected_one_builder_archive",
        ))
    })?;
    let url = asset["browser_download_url"]
        .as_str()
        .filter(|u| u.starts_with("https://github.com/Yokaiste/YMB/releases/download/"))
        .ok_or_else(|| {
            error(crate::messages::text(
                "deploy.download.release_asset.unexpected_release_download_url",
            ))
        })?;
    let digest = asset["digest"].as_str().ok_or_else(|| {
        error(crate::messages::text(
            "deploy.download.release_asset.the_release_asset_has_no_sha_256",
        ))
    })?;
    download(url, output)?;
    verify_archive(output, digest)
}

pub(super) fn requirement(source: &str) -> Result<VersionReq> {
    let document = config::yaml(source, Path::new("ymb.mod.yaml"))?;
    let Some(value) = document.value.get("requires") else {
        return Ok(VersionReq::STAR);
    };
    let value = value.as_str().ok_or_else(|| {
        error(crate::messages::text(
            "deploy.download.requirement.the_mod_s_requires_field_must_be",
        ))
    })?;
    VersionReq::parse(value).map_err(|e| error(e.to_string()))
}

pub(super) fn requirements(projects: &[(Project, PathBuf)]) -> Result<Vec<VersionReq>> {
    projects
        .iter()
        .map(|(_, source)| {
            let config = source.join("config/ymb.mod.yaml");
            let bytes = paths::read_limited(&config, 16 << 20)?;
            let text = std::str::from_utf8(&bytes).map_err(|e| error(e.to_string()).at(&config))?;
            requirement(text).map_err(|e| e.at(&config))
        })
        .collect()
}

fn api_pages(endpoint: &str, work: &Path) -> Result<Vec<Value>> {
    let metadata = work.join("github-page.json");
    let mut entries = Vec::new();
    for page in 1..=100 {
        download(
            &format!(
                "https://api.github.com/repos/Yokaiste/YMB/{endpoint}?per_page=100&page={page}"
            ),
            &metadata,
        )?;
        let batch: Vec<Value> = serde_json::from_slice(&paths::read_limited(&metadata, 4 << 20)?)
            .map_err(|e| error(e.to_string()))?;
        let last = batch.len() < 100;
        entries.extend(batch);
        if last {
            return Ok(entries);
        }
    }
    Err(error(crate::messages::text(
        "deploy.download.api_pages.ymb_metadata_exceeds_the_10_000_entry",
    )))
}

fn builder_archive(release: &Value) -> Option<&Value> {
    let mut assets = release["assets"].as_array()?.iter().filter(|asset| {
        asset["name"]
            .as_str()
            .is_some_and(|name| name.starts_with("YMB-") && name.ends_with("-windows-x64.zip"))
    });
    let asset = assets.next()?;
    assets.next().is_none().then_some(asset)
}

fn builder_version(release: &Value) -> Option<Version> {
    let version = builder_archive(release)?["name"]
        .as_str()?
        .strip_prefix("YMB-")?
        .strip_suffix("-windows-x64.zip")?;
    Version::parse(version.strip_prefix('v').unwrap_or(version)).ok()
}

pub(super) fn is_preview_tag(tag: &str) -> bool {
    let lower = tag.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "preview" | "pre" | "beta" | "alpha" | "rc" | "dev"
    ) || lower.starts_with("pre.")
        || lower.starts_with("preview/")
        || lower.ends_with("-pre")
        || lower.ends_with("-preview")
        || lower.ends_with("-beta")
        || lower.ends_with("-alpha")
        || lower.ends_with("-rc")
        || lower.ends_with("-dev")
        || lower.contains("-pre.")
        || lower.contains("-preview.")
        || lower.contains("-beta.")
        || lower.contains("-alpha.")
        || lower.contains("-rc.")
        || lower.contains("-dev.")
}

pub(super) fn is_prerelease_channel(version: &str, url: Option<&str>) -> bool {
    if Version::parse(version).is_ok_and(|parsed| !parsed.pre.is_empty()) {
        return true;
    }
    let Some(url) = url else {
        return false;
    };
    let path = url.split('?').next().unwrap_or(url);
    let Some((_, tail)) = path.split_once("/releases/download/") else {
        return false;
    };
    tail.split('/').next().is_some_and(is_preview_tag)
}

pub(super) fn wants_prerelease(
    projects: &[(Project, PathBuf)],
    reqs: &[VersionReq],
) -> Result<bool> {
    if reqs.iter().any(crate::version::allows_prerelease) {
        return Ok(true);
    }
    for (project, source) in projects {
        if is_prerelease_channel("", Some(&project.url)) {
            return Ok(true);
        }
        let path = source.join("config/ymb.mod.yaml");
        let bytes = paths::read_limited(&path, 16 << 20)?;
        let text = std::str::from_utf8(&bytes).map_err(|e| error(e.to_string()).at(&path))?;
        let document = config::yaml(text, &path)?;
        let release = document.value.get("release").and_then(Value::as_object);
        let version = release
            .and_then(|r| r.get("version"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let url = release.and_then(|r| r.get("url")).and_then(Value::as_str);
        if is_prerelease_channel(version, url) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn asset_metadata_valid(asset: &Value) -> bool {
    let Some(url) = asset.get("browser_download_url").and_then(Value::as_str) else {
        return false;
    };
    if !url.starts_with("https://github.com/Yokaiste/YMB/releases/download/") {
        return false;
    }
    let Some(hex) = asset
        .get("digest")
        .and_then(Value::as_str)
        .and_then(|d| d.strip_prefix("sha256:"))
    else {
        return false;
    };
    hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn compatible_release<'a>(
    releases: &'a [Value],
    tags: &HashSet<String>,
    requirements: &[VersionReq],
    previews: bool,
    prefer_prerelease: bool,
) -> Option<&'a Value> {
    releases
        .iter()
        .filter_map(|release| {
            if release["draft"] != false {
                return None;
            }
            let tag = release["tag_name"].as_str()?;
            if !tags.contains(tag) {
                return None;
            }
            let asset = builder_archive(release)?;
            if !asset_metadata_valid(asset) {
                return None;
            }
            let version = builder_version(release)?;
            let preview =
                release["prerelease"] == true || is_preview_tag(tag) || !version.pre.is_empty();
            if preview && !previews {
                return None;
            }
            requirements
                .iter()
                .all(|required| crate::version::matches(required, &version, previews))
                .then_some((!preview, version, release))
        })
        .max_by(|(left_stable, left, _), (right_stable, right, _)| {
            if prefer_prerelease {
                (left, left_stable).cmp(&(right, right_stable))
            } else {
                (left_stable, left).cmp(&(right_stable, right))
            }
        })
        .map(|(_, _, release)| release)
}

pub(super) fn choose_builder<'a>(
    releases: &'a [Value],
    tags: &HashSet<String>,
    requirements: &[VersionReq],
    prefer_prerelease: bool,
    choose_latest: &mut impl FnMut(&Value) -> Result<bool>,
) -> Result<Option<(&'a Value, bool)>> {
    if let Some(release) = compatible_release(releases, tags, requirements, true, prefer_prerelease)
    {
        return Ok(Some((release, false)));
    }
    let latest = if prefer_prerelease {
        compatible_release(releases, tags, &[], true, true)
    } else {
        compatible_release(releases, tags, &[], false, false)
            .or_else(|| compatible_release(releases, tags, &[], true, true))
    }
    .ok_or_else(|| {
        error(crate::messages::text(
            "deploy.download.choose_builder.no_downloadable_stable_ymb_release_was_found",
        ))
    })?;
    Ok(choose_latest(latest)?.then_some((latest, true)))
}

pub(super) fn builder_asset(
    requirements: &[VersionReq],
    prefer_prerelease: bool,
    work: &Path,
    output: &Path,
    try_latest: bool,
) -> Result<Option<bool>> {
    let result = (|| {
        let interactive = is_interactive();
        let (tags, releases) = {
            let _input = platform::InputBlock::new(interactive);
            let _progress = Progress::start(vec![
                crate::messages::text("deploy.download.builder_asset.find_compatible_ymb").into(),
            ]);
            let tags = api_pages("tags", work)?
                .iter()
                .filter_map(|tag| tag["name"].as_str().map(str::to_owned))
                .collect();
            (tags, api_pages("releases", work)?)
        };
        let selected = choose_builder(
            &releases,
            &tags,
            requirements,
            prefer_prerelease,
            &mut |latest| {
                let version = builder_version(latest).unwrap();
                eprintln!(
                    "{}",
                    crate::messages::format(
                        "deploy.download.builder_asset.no_supported_stable_or_preview_ymb_version",
                        &[("VERSION", format!("{version}"))]
                    )
                );
                if try_latest {
                    return Ok(true);
                }
                if !interactive {
                    return Err(error(crate::messages::text(
                        "deploy.download.builder_asset.trying_an_unsupported_ymb_version_requires_confirmation",
                    )));
                }
                Ok(crate::ui::accepted(&prompt(&crate::messages::format(
                    "deploy.download.builder_asset.try_the_latest_stable_ymb_y_n",
                    &[("VERSION", format!("{version}"))],
                ))?))
            },
        )?;
        let Some((release, unsupported)) = selected else {
            return Ok(None);
        };
        eprintln!(
            "{}",
            crate::messages::format(
                if unsupported {
                    "deploy.download.builder_asset.using_unsupported"
                } else {
                    "deploy.download.builder_asset.using_supported"
                },
                &[("VERSION", builder_version(release).unwrap().to_string())]
            )
        );
        let _input = platform::InputBlock::new(interactive);
        let _progress = Progress::start(vec![
            crate::messages::text("deploy.download.builder_asset.download_ymb").into(),
        ]);
        download_builder(release, output)?;
        Ok(Some(unsupported))
    })();
    result.map_err(|e: Box<Diagnostic>| {
        e.detail(crate::messages::text(
            "deploy.download.builder_asset.visit_https_github_com_yokaiste_ymb_for",
        ))
    })
}
pub(super) fn local_archive(path: &Path) -> Result<PathBuf> {
    let path = paths::absolute(path)?;
    let checksum = paths::read_limited(&checksum_path(&path), 4096)?;
    let checksum = std::str::from_utf8(&checksum).map_err(|e| error(e.to_string()))?;
    verify_archive(&path, checksum.split_whitespace().next().unwrap_or(""))?;
    Ok(path)
}
