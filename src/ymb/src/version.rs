use semver::{BuildMetadata, Comparator, Op, Version, VersionReq};

/// True when any comparator in `req` explicitly mentions a pre-release label (e.g. `>=2.1.0-beta`).
pub fn allows_prerelease(req: &VersionReq) -> bool {
    req.comparators.iter().any(|comp| !comp.pre.is_empty())
}

/// SemVer requirement matching with explicit prerelease handling.
///
/// Unlike `semver::VersionReq::matches`, when `allow_prerelease` is true (or `req` explicitly
/// mentions a pre-release comparator), pre-release versions match across minor/patch bumps while
/// still honoring upper bounds (so `<3` and `^2.1.0` never leak `3.0.0-alpha.1`).
pub fn matches(req: &VersionReq, version: &Version, allow_prerelease: bool) -> bool {
    if version.pre.is_empty() {
        return req.matches(version);
    }
    if !allow_prerelease && !allows_prerelease(req) {
        return false;
    }
    req.comparators
        .iter()
        .all(|comp| comparator_matches_pre(comp, version))
}

fn clean_version(ver: &Version) -> Version {
    Version {
        major: ver.major,
        minor: ver.minor,
        patch: ver.patch,
        pre: ver.pre.clone(),
        build: BuildMetadata::EMPTY,
    }
}

fn lower_bound(comp: &Comparator) -> Version {
    Version {
        major: comp.major,
        minor: comp.minor.unwrap_or(0),
        patch: comp.patch.unwrap_or(0),
        pre: comp.pre.clone(),
        build: BuildMetadata::EMPTY,
    }
}

fn comparator_matches_pre(comp: &Comparator, ver: &Version) -> bool {
    let v = clean_version(ver);
    match comp.op {
        Op::Wildcard => {
            ver.major == comp.major
                && comp.minor.is_none_or(|m| ver.minor == m)
                && comp.patch.is_none_or(|p| ver.patch == p)
        }
        Op::Exact => {
            if comp.patch.is_some() {
                v == lower_bound(comp)
            } else if let Some(minor) = comp.minor {
                ver.major == comp.major && ver.minor == minor && v >= lower_bound(comp)
            } else {
                ver.major == comp.major && v >= lower_bound(comp)
            }
        }
        Op::Greater => {
            if comp.patch.is_some() {
                v > lower_bound(comp)
            } else if let Some(minor) = comp.minor {
                v >= Version::new(comp.major, minor + 1, 0)
            } else {
                v >= Version::new(comp.major + 1, 0, 0)
            }
        }
        Op::GreaterEq => v >= lower_bound(comp),
        Op::Less => {
            if !comp.pre.is_empty() {
                v < lower_bound(comp)
            } else {
                (ver.major, ver.minor, ver.patch)
                    < (comp.major, comp.minor.unwrap_or(0), comp.patch.unwrap_or(0))
            }
        }
        Op::LessEq => {
            if comp.patch.is_some() {
                v <= lower_bound(comp)
            } else if let Some(minor) = comp.minor {
                (ver.major, ver.minor) <= (comp.major, minor)
            } else {
                ver.major <= comp.major
            }
        }
        Op::Tilde => {
            v >= lower_bound(comp)
                && ver.major == comp.major
                && comp.minor.is_none_or(|m| ver.minor == m)
        }
        Op::Caret => {
            let upper_ok = if comp.major > 0 {
                ver.major == comp.major
            } else if let Some(minor) = comp.minor {
                if minor > 0 {
                    ver.major == 0 && ver.minor == minor
                } else if let Some(patch) = comp.patch {
                    ver.major == 0 && ver.minor == 0 && ver.patch == patch
                } else {
                    ver.major == 0 && ver.minor == 0
                }
            } else {
                ver.major == 0
            };
            v >= lower_bound(comp) && upper_ok
        }
        _ => comp.matches(ver),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(req: &str, ver: &str, allow_pre: bool) -> bool {
        matches(
            &VersionReq::parse(req).unwrap(),
            &Version::parse(ver).unwrap(),
            allow_pre,
        )
    }

    #[test]
    fn prerelease_matching_respects_bounds_and_allows_cross_minor_betas() {
        // Explicit prerelease comparator unlocks prereleases across minor/patch bumps, but not next major.
        assert!(check(">=2.1.0-beta.1, <3", "2.1.0-beta.1", false));
        assert!(check(">=2.1.0-beta.1, <3", "2.1.0-beta.2", false));
        assert!(check(">=2.1.0-beta.1, <3", "2.1.1-beta.1", false));
        assert!(check(">=2.1.0-beta.1, <3", "2.2.0-beta.1", false));
        assert!(check(">=2.1.0-beta.1, <3", "2.1.0", false));
        assert!(check(">=2.1.0-beta.1, <3", "2.9.0", false));
        assert!(!check(">=2.1.0-beta.1, <3", "2.1.0-alpha.9", false));
        assert!(!check(">=2.1.0-beta.1, <3", "3.0.0-alpha.1", false));
        assert!(!check(">=2.1.0-beta.1, <3", "3.0.0", false));

        // Stable-only range rejects prereleases when allow_pre == false, accepts in-range prereleases when allow_pre == true.
        assert!(!check(">=2.1.0, <3", "2.2.0-beta.1", false));
        assert!(check(">=2.1.0, <3", "2.2.0-beta.1", true));
        assert!(!check(">=2.1.0, <3", "2.1.0-beta.1", true));
        assert!(!check(">=2.1.0, <3", "3.0.0-beta.1", true));

        // Caret SDK handshakes (^2.1.0) accept newer 2.x betas without leaking 3.0.0-alpha.1.
        assert!(check("^2.1.0", "2.2.0-beta.1", true));
        assert!(!check("^2.1.0", "2.1.0-beta.1", true));
        assert!(!check("^2.1.0", "3.0.0-alpha.1", true));
        assert!(check("^2.1.0-beta.1", "2.2.0-beta.1", false));
        assert!(check("^0.2.0", "0.2.1-beta.1", true));
        assert!(!check("^0.2.0", "0.3.0-alpha.1", true));

        // Wildcard and exact bounds.
        assert!(!check("*", "2.1.0-beta.1", false));
        assert!(check("*", "2.1.0-beta.1", true));
        assert!(!check("=2.1.0", "2.1.0-beta.1", true));
        assert!(check("=2.1.0-beta.1", "2.1.0-beta.1", false));
        assert!(check("~2.1.0", "2.1.1-beta.1", true));
        assert!(!check("~2.1.0", "2.2.0-beta.1", true));
    }
}
