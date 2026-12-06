use super::*;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Release {
    pub version: String,
    pub url: Option<String>,
    pub prerelease_url: Option<String>,
    pub include: Vec<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub assets: Option<Vec<String>>,
    pub draft: Option<bool>,
    pub generate_notes: Option<bool>,
    pub discussion_category: Option<String>,
    pub managed_tags: Option<String>,
    pub branches: Option<Vec<ReleaseBranch>>,
}

impl Default for Release {
    fn default() -> Self {
        Self {
            version: metadata::VERSION.into(),
            url: None,
            prerelease_url: None,
            include: Vec::new(),
            title: None,
            description: None,
            assets: None,
            draft: None,
            generate_notes: None,
            discussion_category: None,
            managed_tags: None,
            branches: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ReleaseBranch {
    pub name: Option<String>,
    pub pattern: Option<String>,
    pub tag: String,
    pub prerelease: Option<ReleaseFlag>,
    pub latest: Option<ReleaseFlag>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ReleaseFlag {
    Boolean(bool),
    Automatic(AutomaticReleaseFlag),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum AutomaticReleaseFlag {
    #[serde(rename = "auto")]
    Auto,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Dependency {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prerelease_url: Option<String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

pub fn download_name(url: &str) -> Result<&str> {
    let invalid = || {
        Diagnostic::new(
            "ConfigError",
            crate::messages::text(
                "config.release.download_source.the_download_url_must_point_directly_to",
            ),
            crate::messages::text(
                "config.release.download_source.set_release_url_or_dependencies_url_to",
            ),
        )
    };
    if url
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace() || matches!(ch, '\\' | '#'))
    {
        return Err(invalid());
    }
    let address = url.strip_prefix("https://").ok_or_else(invalid)?;
    let (host, path) = address.split_once('/').ok_or_else(invalid)?;
    if host.is_empty()
        || !host
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b".-:[]".contains(&ch))
    {
        return Err(invalid());
    }
    let path = path.split('?').next().unwrap();
    let parts: Vec<_> = path.split('/').collect();
    if path.is_empty()
        || parts.iter().any(|part| matches!(*part, "." | ".."))
        || (host.eq_ignore_ascii_case("github.com")
            && (parts.len() <= 2
                || (parts.get(2) == Some(&"releases") && !parts.contains(&"download"))))
    {
        return Err(invalid());
    }
    let filename = parts.last().unwrap();
    let name = filename
        .strip_suffix(".zip")
        .map(|name| name.strip_suffix("-config").unwrap_or(name));
    Ok(name
        .filter(|name| paths::identifier(name).is_ok())
        .unwrap_or_else(|| url.split('?').next().unwrap()))
}

pub fn validate_release(config: &ModConfig, path: &Path) -> Result<()> {
    if let Some(repository) = &config.repository
        && (!repository.starts_with("https://")
            || repository
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace() || ch == '\\'))
    {
        return Err(config_error(
            path,
            crate::messages::text("config.release.validate_release.invalid_repository_url"),
        ));
    }
    semver::Version::parse(&config.release.version).map_err(|error| {
        config_error(
            path,
            crate::messages::format(
                "config.release.validate_release.invalid_release_version_error",
                &[("ERROR", format!("{error}"))],
            ),
        )
    })?;
    if let Some(url) = &config.release.url {
        download_name(url).map_err(|error| error.at(path))?;
    }
    if let Some(prerelease_url) = &config.release.prerelease_url {
        if config.release.url.is_none() {
            return Err(config_error(
                path,
                crate::messages::text(
                    "config.release.validate_release.prerelease_url_requires_url",
                ),
            ));
        }
        download_name(prerelease_url).map_err(|error| error.at(path))?;
    }
    for relative in &config.release.include {
        paths::relative(relative).map_err(|error| error.at(path))?;
    }
    validate_publication(&config.release, path)?;
    validate_dependencies(&config.dependencies, path)
}

pub fn validate_dependencies(dependencies: &[Dependency], path: &Path) -> Result<()> {
    let mut seen_urls = std::collections::HashSet::new();
    for dependency in dependencies {
        download_name(&dependency.url).map_err(|error| error.at(path))?;
        if !seen_urls.insert(dependency.url.as_str()) {
            return Err(config_error(
                path,
                crate::messages::text(
                    "config.release.validate_release.duplicate_download_dependency",
                ),
            ));
        }
        if let Some(prerelease_url) = &dependency.prerelease_url {
            download_name(prerelease_url).map_err(|error| error.at(path))?;
        }
        if dependency
            .reason
            .as_ref()
            .is_some_and(|text| text.chars().any(char::is_control))
        {
            return Err(config_error(
                path,
                crate::messages::text(
                    "config.release.validate_release.dependency_reason_must_be_one_line_of",
                ),
            ));
        }
    }
    let mut seen_prerelease = std::collections::HashSet::new();
    for dependency in dependencies {
        if let Some(prerelease_url) = dependency.prerelease_url.as_deref()
            && (!seen_prerelease.insert(prerelease_url)
                || (prerelease_url != dependency.url && seen_urls.contains(prerelease_url)))
        {
            return Err(config_error(
                path,
                crate::messages::text(
                    "config.release.validate_release.duplicate_download_dependency",
                ),
            ));
        }
    }
    Ok(())
}

fn validate_publication(release: &Release, path: &Path) -> Result<()> {
    let single_line =
        |value: &str| !value.trim().is_empty() && !value.chars().any(char::is_control);
    if release.title.as_ref().is_some_and(|s| !single_line(s))
        || release
            .discussion_category
            .as_ref()
            .is_some_and(|s| s.chars().any(char::is_control))
    {
        return Err(config_error(
            path,
            crate::messages::text("config.release.validate_publication.invalid_title_or_category"),
        ));
    }
    let check_pattern = |value: &str, invalid_key: &str| -> Result<()> {
        if !value.starts_with('^') || !value.ends_with('$') || value.chars().any(char::is_control) {
            return Err(config_error(path, crate::messages::text(invalid_key)));
        }
        regex::Regex::new(value).map_err(|error| {
            config_error(
                path,
                crate::messages::format(
                    "config.release.validate_publication.invalid_regex",
                    &[("PATTERN", value), ("ERROR", &error.to_string())],
                ),
            )
        })?;
        Ok(())
    };
    if let Some(tags) = &release.managed_tags
        && !tags.is_empty()
    {
        check_pattern(
            tags,
            "config.release.validate_publication.invalid_managed_tags",
        )?;
    }
    if let Some(assets) = &release.assets
        && (assets.is_empty()
            || assets.iter().any(|s| {
                s.is_empty()
                    || s.starts_with('-')
                    || matches!(s.as_str(), "." | "..")
                    || s.chars().any(|c| c.is_control() || "/\\:".contains(c))
            }))
    {
        return Err(config_error(
            path,
            crate::messages::text("config.release.validate_publication.invalid_assets"),
        ));
    }
    if let Some(branches) = &release.branches {
        for branch in branches {
            if branch.name.is_some() == branch.pattern.is_some()
                || branch.name.as_ref().is_some_and(|s| !single_line(s))
                || !single_line(&branch.tag)
            {
                return Err(config_error(
                    path,
                    crate::messages::text(
                        "config.release.validate_publication.invalid_branch_rule",
                    ),
                ));
            }
            if let Some(pattern) = &branch.pattern {
                check_pattern(
                    pattern,
                    "config.release.validate_publication.invalid_branch_rule",
                )?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_metadata_and_dependencies_have_no_arbitrary_size_caps() {
        let mut config: ModConfig = serde_json::from_value(json!({
            "version":metadata::CONFIG_VERSION,"id":"fixture","name":"Fixture",
            "release":{
                "title":"雪".repeat(300),"description":"x".repeat(70000),
                "discussionCategory":"x".repeat(300),"managedTags":format!("^{}$", "a".repeat(5000)),
                "assets":vec!["*".repeat(300); 65],
                "branches":(0..65).map(|i| json!({"name":format!("{}-{i}","a".repeat(5000)),"tag":"t".repeat(5000)})).collect::<Vec<_>>()
            },
            "dependencies":(0..65).map(|i| json!({"url":format!("https://example.com/{i}.zip"),"reason":"x".repeat(5000)})).collect::<Vec<_>>()
        })).unwrap();
        let path = Path::new("ymb.mod.yaml");
        validate_release(&config, path).unwrap();
        assert!(
            download_name(&format!(
                "https://example.com/mod.zip?token={}",
                "a".repeat(20000)
            ))
            .is_ok()
        );
        config.dependencies.push(config.dependencies[0].clone());
        assert!(validate_release(&config, path).is_err());
    }
    #[test]
    fn publication_overrides_validate_types_and_structure() {
        let release: Release = serde_json::from_value(json!({
            "title": "{{version}}", "description": "Setup\n{{checksums}}", "assets": ["*.zip"],
            "draft": true, "generateNotes": false, "managedTags": "^v.*$",
            "branches": [{"name":"main", "tag":"v{{version}}", "latest":true},
                         {"pattern":"^preview/.*$", "tag":"preview", "prerelease":"auto"}]
        }))
        .unwrap();
        validate_publication(&release, Path::new("ymb.mod.yaml")).unwrap();
        for invalid in [
            json!({"branches":[{"name":"main","tag":"stable","latest":"yes"}]}),
            json!({"draft":"false"}),
            json!({"unknown":true}),
        ] {
            assert!(serde_json::from_value::<Release>(invalid).is_err());
        }
        for invalid in [
            json!({"assets":["../secret.zip"]}),
            json!({"title":"two\nlines"}),
            json!({"managedTags":".*"}),
            json!({"managedTags":"^[unclosed$"}),
            json!({"branches":[{"name":"main","pattern":"^.*$","tag":"stable"}]}),
            json!({"branches":[{"pattern":"^(bad$","tag":"stable"}]}),
        ] {
            let release: Release = serde_json::from_value(invalid).unwrap();
            assert!(validate_publication(&release, Path::new("ymb.mod.yaml")).is_err());
        }
    }
    #[test]
    fn download_links_accept_direct_archives_with_queries_and_reject_repository_pages() {
        assert_eq!(
            download_name(
                "https://github.com/Yokaiste/YSM/releases/latest/download/YSM-config.zip"
            )
            .unwrap(),
            "YSM"
        );
        assert_eq!(
            download_name("https://example.com/mods/Example-config.zip").unwrap(),
            "Example"
        );
        assert_eq!(
            download_name("https://cdn.example.com/download?id[]=42&token=signed").unwrap(),
            "https://cdn.example.com/download"
        );
        assert!(download_name("https://cdn.example.com/Example.zip?token=signed").is_ok());
        for url in [
            "http://example.com/Mod.zip",
            "https://github.com/owner/project",
            "https://github.com/owner/project/releases/tag/stable",
            "https://user@example.com/Mod.zip",
            "https://github.com/owner/../project",
            "https://example.com/Mod.zip\n",
        ] {
            assert!(download_name(url).is_err(), "{url}");
        }
    }

    #[test]
    fn prerelease_urls_validate_links_fallback_and_duplicates() {
        let path = Path::new("ymb.mod.yaml");
        let valid: ModConfig = serde_json::from_value(json!({
            "version": metadata::CONFIG_VERSION,
            "id": "fixture",
            "name": "Fixture",
            "release": {
                "url": "https://github.com/owner/repo/releases/latest/download/Fixture-config.zip",
                "prereleaseUrl": "https://github.com/owner/repo/releases/download/preview/Fixture-config.zip"
            },
            "dependencies": [{
                "url": "https://github.com/owner/dep/releases/latest/download/Dep-config.zip",
                "prereleaseUrl": "https://github.com/owner/dep/releases/download/preview/Dep-config.zip",
                "required": false
            }]
        }))
        .unwrap();
        validate_release(&valid, path).unwrap();

        let missing_stable: ModConfig = serde_json::from_value(json!({
            "version": metadata::CONFIG_VERSION,
            "id": "fixture",
            "name": "Fixture",
            "release": {
                "prereleaseUrl": "https://github.com/owner/repo/releases/download/preview/Fixture-config.zip"
            }
        }))
        .unwrap();
        assert!(validate_release(&missing_stable, path).is_err());

        let invalid_release_pre: ModConfig = serde_json::from_value(json!({
            "version": metadata::CONFIG_VERSION,
            "id": "fixture",
            "name": "Fixture",
            "release": {
                "url": "https://example.com/Fixture-config.zip",
                "prereleaseUrl": "http://example.com/Fixture-preview.zip"
            }
        }))
        .unwrap();
        assert!(validate_release(&invalid_release_pre, path).is_err());

        let invalid_dep_pre: ModConfig = serde_json::from_value(json!({
            "version": metadata::CONFIG_VERSION,
            "id": "fixture",
            "name": "Fixture",
            "dependencies": [{
                "url": "https://example.com/Dep-config.zip",
                "prereleaseUrl": "https://github.com/owner/dep"
            }]
        }))
        .unwrap();
        assert!(validate_release(&invalid_dep_pre, path).is_err());

        let duplicate_dep_pre: ModConfig = serde_json::from_value(json!({
            "version": metadata::CONFIG_VERSION,
            "id": "fixture",
            "name": "Fixture",
            "dependencies": [
                {
                    "url": "https://example.com/A-config.zip",
                    "prereleaseUrl": "https://example.com/shared-pre.zip"
                },
                {
                    "url": "https://example.com/B-config.zip",
                    "prereleaseUrl": "https://example.com/shared-pre.zip"
                }
            ]
        }))
        .unwrap();
        assert!(validate_release(&duplicate_dep_pre, path).is_err());

        let colliding_dep_pre: ModConfig = serde_json::from_value(json!({
            "version": metadata::CONFIG_VERSION,
            "id": "fixture",
            "name": "Fixture",
            "dependencies": [
                {
                    "url": "https://example.com/A-config.zip",
                    "prereleaseUrl": "https://example.com/B-config.zip"
                },
                {
                    "url": "https://example.com/B-config.zip"
                }
            ]
        }))
        .unwrap();
        assert!(validate_release(&colliding_dep_pre, path).is_err());
    }
}
