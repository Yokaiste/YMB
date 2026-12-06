use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub url: String,
    pub prerelease_url: Option<String>,
}

pub fn resolve(
    root: Target,
    fetch: &mut impl FnMut(&Target) -> Result<(Installer, PathBuf)>,
    choose: &mut impl FnMut(&Dependency) -> Result<bool>,
) -> Result<Vec<(Project, PathBuf)>> {
    enum Work {
        Visit(Target),
        Choose(Dependency),
        Finish(Installer, PathBuf),
    }
    let mut selected = Vec::new();
    let mut visiting = HashSet::new();
    let mut done = HashSet::new();
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    let mut pending = vec![Work::Visit(root)];
    while let Some(work) = pending.pop() {
        match work {
            Work::Visit(target) => {
                if done.contains(&target.url) {
                    continue;
                }
                if !visiting.insert(target.url.clone()) {
                    return Err(error(crate::messages::text(
                        "deploy.dependencies.visit.download_dependencies_contain_a_cycle",
                    )));
                }
                let (mut installer, archive) = fetch(&target)?;
                installer.project.url = target.url;
                if installer.project.prerelease_url.is_none() {
                    installer.project.prerelease_url = target.prerelease_url;
                }
                let dependencies = installer.project.dependencies.clone();
                pending.push(Work::Finish(installer, archive));
                pending.extend(dependencies.into_iter().rev().map(Work::Choose));
            }
            Work::Choose(dependency) => {
                let include = choose(&dependency)?;
                if dependency.required || include {
                    pending.push(Work::Visit(Target {
                        url: dependency.url,
                        prerelease_url: dependency.prerelease_url,
                    }));
                }
            }
            Work::Finish(installer, archive) => {
                if !ids.insert(installer.project.id.to_ascii_lowercase())
                    || !names.insert(installer.project.name.to_ascii_lowercase())
                {
                    return Err(error(crate::messages::text(
                        "deploy.dependencies.visit.different_download_links_name_the_same_project",
                    )));
                }
                visiting.remove(&installer.project.url);
                done.insert(installer.project.url.clone());
                selected.push((installer.project, archive));
            }
        }
    }
    Ok(selected)
}

pub fn fetch_target<F>(
    target: &Target,
    prefer_prerelease: bool,
    mut try_fetch: F,
    mut on_fallback: impl FnMut(&str, &str, &Diagnostic),
) -> Result<(Installer, PathBuf)>
where
    F: FnMut(&str) -> Result<(Installer, PathBuf)>,
{
    if prefer_prerelease
        && let Some(prerelease_url) = target.prerelease_url.as_deref()
        && prerelease_url != target.url
    {
        match try_fetch(prerelease_url) {
            Ok(result) => return Ok(result),
            Err(err) => on_fallback(prerelease_url, &target.url, &err),
        }
    }
    try_fetch(&target.url)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wide_and_deep_dependency_graphs_preserve_order_and_shared_projects() {
        for deep in [false, true] {
            let mut calls = Vec::new();
            let mut fetch = |target: &Target| {
                let index: usize = target
                    .url
                    .rsplit('/')
                    .next()
                    .unwrap()
                    .trim_end_matches(".zip")
                    .parse()
                    .unwrap();
                calls.push(index);
                let dependencies = if deep {
                    (index + 1..300).take(1).collect::<Vec<_>>()
                } else if index == 0 {
                    (1..300).chain([1]).collect()
                } else {
                    Vec::new()
                };
                Ok((
                    fixture(
                        &format!("P{index}"),
                        dependencies
                            .into_iter()
                            .map(|i| Dependency {
                                url: format!("https://example.com/{i}.zip"),
                                prerelease_url: None,
                                required: true,
                                reason: None,
                            })
                            .collect(),
                    ),
                    PathBuf::new(),
                ))
            };
            let selected = resolve(
                Target {
                    url: "https://example.com/0.zip".into(),
                    prerelease_url: None,
                },
                &mut fetch,
                &mut |_| Ok(false),
            )
            .unwrap();
            assert_eq!(selected.len(), 300);
            assert_eq!(calls, (0..300).collect::<Vec<_>>());
            assert_eq!(selected.last().unwrap().0.name, "P0");
            assert_eq!(
                selected.first().unwrap().0.name,
                if deep { "P299" } else { "P1" }
            );
        }
        let mut fetch = |target: &Target| {
            Ok((
                fixture(
                    "Same",
                    if target.url.ends_with("root.zip") {
                        vec![Dependency {
                            url: "https://example.com/other.zip".into(),
                            prerelease_url: None,
                            required: true,
                            reason: None,
                        }]
                    } else {
                        Vec::new()
                    },
                ),
                PathBuf::new(),
            ))
        };
        assert!(
            resolve(
                Target {
                    url: "https://example.com/root.zip".into(),
                    prerelease_url: None,
                },
                &mut fetch,
                &mut |_| Ok(false),
            )
            .unwrap_err()
            .reason
            .contains("same project")
        );
    }
    fn fixture(name: &str, dependencies: Vec<Dependency>) -> Installer {
        Installer {
            project: Project {
                name: name.into(),
                id: name.to_lowercase(),
                url: format!("https://downloads.example.com/{name}-config.zip"),
                prerelease_url: None,
                dependencies,
            },
            version: "1.0.0".into(),
            prerelease: false,
        }
    }
    #[test]
    fn required_dependencies_are_automatic_optional_dependencies_are_chosen_and_cycles_fail() {
        let dependency = |name: &str, required| Dependency {
            url: format!("https://downloads.example.com/{name}-config.zip"),
            prerelease_url: None,
            required,
            reason: Some("More content".into()),
        };
        let root = fixture(
            "Root",
            vec![dependency("Required", true), dependency("Optional", false)],
        );
        for include in [false, true] {
            let mut fetch = |target: &Target| {
                Ok((
                    if target.url.ends_with("/Root-config.zip") {
                        root.clone()
                    } else {
                        fixture(
                            target
                                .url
                                .rsplit('/')
                                .next()
                                .unwrap()
                                .trim_end_matches("-config.zip"),
                            vec![],
                        )
                    },
                    PathBuf::from("archive.zip"),
                ))
            };
            let result = resolve(
                Target {
                    url: root.project.url.clone(),
                    prerelease_url: None,
                },
                &mut fetch,
                &mut |_| Ok(include),
            )
            .unwrap();
            assert_eq!(result.len(), if include { 3 } else { 2 });
            assert_eq!(result.first().unwrap().0.name, "Required");
            assert_eq!(result.last().unwrap().0.name, "Root");
        }
        let mut fetch = |_: &Target| {
            Ok((
                fixture("Root", vec![dependency("Root", true)]),
                PathBuf::new(),
            ))
        };
        assert!(
            resolve(
                Target {
                    url: root.project.url,
                    prerelease_url: None,
                },
                &mut fetch,
                &mut |_| Ok(false),
            )
            .is_err()
        );
    }

    #[test]
    fn prerelease_urls_are_tried_first_and_fall_back_to_stable_on_failure() {
        let root_stable = "https://downloads.example.com/latest/Root-config.zip";
        let root_pre = "https://downloads.example.com/preview/Root-config.zip";
        let dep_ok_stable = "https://downloads.example.com/latest/DepOk-config.zip";
        let dep_ok_pre = "https://downloads.example.com/preview/DepOk-config.zip";
        let dep_fallback_stable = "https://downloads.example.com/latest/DepFallback-config.zip";
        let dep_fallback_pre = "https://downloads.example.com/preview/DepFallback-config.zip";

        let root_installer = Installer {
            project: Project {
                name: "Root".into(),
                id: "root".into(),
                url: root_stable.into(),
                prerelease_url: Some(root_pre.into()),
                dependencies: vec![
                    Dependency {
                        url: dep_ok_stable.into(),
                        prerelease_url: Some(dep_ok_pre.into()),
                        required: true,
                        reason: None,
                    },
                    Dependency {
                        url: dep_fallback_stable.into(),
                        prerelease_url: Some(dep_fallback_pre.into()),
                        required: true,
                        reason: None,
                    },
                ],
            },
            version: "1.0.0".into(),
            prerelease: true,
        };

        // Prerelease mode: tries prereleaseUrl first; falls back to stable when prerelease fails.
        let mut tried = Vec::new();
        let mut fallbacks = Vec::new();
        let mut fetch = |target: &Target| {
            fetch_target(
                target,
                true,
                |url| {
                    tried.push(url.to_owned());
                    match url {
                        u if u == root_pre => {
                            Ok((root_installer.clone(), PathBuf::from("root-pre")))
                        }
                        u if u == dep_ok_pre => {
                            Ok((fixture("DepOk", vec![]), PathBuf::from("dep-ok-pre")))
                        }
                        u if u == dep_fallback_pre => Err(error("404 preview missing")),
                        u if u == dep_fallback_stable => Ok((
                            fixture("DepFallback", vec![]),
                            PathBuf::from("dep-fallback-stable"),
                        )),
                        other => Err(error(format!("unexpected url {other}"))),
                    }
                },
                |pre, stable, _| fallbacks.push((pre.to_owned(), stable.to_owned())),
            )
        };
        let resolved = resolve(
            Target {
                url: root_stable.into(),
                prerelease_url: Some(root_pre.into()),
            },
            &mut fetch,
            &mut |_| Ok(false),
        )
        .unwrap();
        assert_eq!(
            tried,
            vec![root_pre, dep_ok_pre, dep_fallback_pre, dep_fallback_stable]
        );
        assert_eq!(
            fallbacks,
            vec![(dep_fallback_pre.into(), dep_fallback_stable.into())]
        );
        assert_eq!(resolved[0].1, PathBuf::from("dep-ok-pre"));
        assert_eq!(resolved[1].1, PathBuf::from("dep-fallback-stable"));
        assert_eq!(resolved[2].1, PathBuf::from("root-pre"));

        // Stable mode: uses stable url directly without touching prereleaseUrl.
        let mut stable_tried = Vec::new();
        let mut fetch_stable = |target: &Target| {
            fetch_target(
                target,
                false,
                |url| {
                    stable_tried.push(url.to_owned());
                    match url {
                        u if u == root_stable => {
                            Ok((root_installer.clone(), PathBuf::from("root-stable")))
                        }
                        u if u == dep_ok_stable => {
                            Ok((fixture("DepOk", vec![]), PathBuf::from("dep-ok-stable")))
                        }
                        u if u == dep_fallback_stable => Ok((
                            fixture("DepFallback", vec![]),
                            PathBuf::from("dep-fallback-stable"),
                        )),
                        other => Err(error(format!("unexpected url {other}"))),
                    }
                },
                |_, _, _| panic!("Stable mode must not trigger prerelease fallback."),
            )
        };
        let resolved = resolve(
            Target {
                url: root_stable.into(),
                prerelease_url: Some(root_pre.into()),
            },
            &mut fetch_stable,
            &mut |_| Ok(false),
        )
        .unwrap();
        assert_eq!(
            stable_tried,
            vec![root_stable, dep_ok_stable, dep_fallback_stable]
        );
        assert_eq!(resolved[2].1, PathBuf::from("root-stable"));
    }
}
