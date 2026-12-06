use super::*;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Marker {
    pub(super) marker_id: String,
    pub(super) marker_hash: String,
    pub(super) builder_id: String,
    pub(super) contributors: Vec<Contributor>,
}
pub fn comment_style(path: &str) -> Option<(&'static str, &'static str)> {
    let extension = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "ndf" | "c" | "cc" | "cpp" | "cs" | "h" | "js" | "rs" => Some(("// ", "")),
        "yaml" | "yml" | "py" | "toml" | "sh" => Some(("# ", "")),
        "ini" | "cfg" => Some(("; ", "")),
        "xml" | "html" | "md" => Some(("<!-- ", " -->")),
        _ => None,
    }
}
fn prolog_end(text: &str) -> usize {
    let bom = if text.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let rest = &text[bom..];
    if rest.starts_with("<?xml") || rest.starts_with("#!") {
        bom + rest.find('\n').map_or(rest.len(), |i| i + 1)
    } else {
        0
    }
}

pub fn has_marker_header(bytes: &[u8], path: &str) -> bool {
    let Some((open, _)) = comment_style(path) else {
        return false;
    };
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => match std::str::from_utf8(&bytes[..error.valid_up_to()]) {
            Ok(text) => text,
            Err(_) => return false,
        },
    };
    let split = prolog_end(text);
    text[split..]
        .trim_start_matches('\u{feff}')
        .starts_with(&format!("{open}YMB-START "))
}

pub fn marked_bytes(
    content: &[u8],
    path: &str,
    contributors: &[Contributor],
    root: &Path,
) -> Result<Vec<u8>> {
    let Some((open, close)) = comment_style(path) else {
        return Ok(content.to_vec());
    };
    let Ok(text) = std::str::from_utf8(content) else {
        return Ok(content.to_vec());
    };
    let marker_hash = hash(content);
    let root = root.to_string_lossy();
    let root = root.strip_prefix(r"\\?\").unwrap_or(&root);
    let marker = Marker {
        marker_id: hash(format!("{path}:{marker_hash}")),
        marker_hash,
        builder_id: hash(root)[..16].into(),
        contributors: contributors.to_vec(),
    };
    let mut payload = serde_json::to_string(&marker).unwrap();
    if close == " -->" {
        payload = payload.replace("--", r"\u002d\u002d");
    }
    let header = format!("{open}YMB-START {payload}{close}\n");
    let footer = format!("{open}YMB-END {payload}{close}\n");
    let split = prolog_end(text);
    let prolog = &text[..split];
    let body = &text[split..];
    let prolog_sep = usize::from(!prolog.is_empty() && !prolog.ends_with('\n'));
    let body_sep = usize::from(!body.ends_with('\n'));
    let mut output = Vec::with_capacity(
        prolog.len() + prolog_sep + header.len() + body.len() + body_sep + footer.len(),
    );
    output.extend_from_slice(prolog.as_bytes());
    if prolog_sep != 0 {
        output.push(b'\n');
    }
    output.extend_from_slice(header.as_bytes());
    output.extend_from_slice(body.as_bytes());
    if body_sep != 0 {
        output.push(b'\n');
    }
    output.extend_from_slice(footer.as_bytes());
    Ok(output)
}
fn owner_ids(owners: &[Contributor]) -> HashSet<(&str, Option<&str>, Option<&str>)> {
    owners
        .iter()
        .map(|owner| {
            (
                owner.mod_id.as_str(),
                owner.patch_id.as_deref(),
                owner.generator_id.as_deref(),
            )
        })
        .collect()
}

pub fn unwrap_marked<'a>(
    content: &'a str,
    path: &str,
    owners: &[Contributor],
) -> Result<Option<std::borrow::Cow<'a, str>>> {
    let Some((open, close)) = comment_style(path) else {
        return Ok(None);
    };
    let split = prolog_end(content);
    let prolog = &content[..split];
    let rest = &content[split..];
    let prefix = format!("{open}YMB-START ");
    if !rest.starts_with(&prefix) {
        return Ok(None);
    }
    let first_end = rest.find('\n').ok_or_else(|| {
        recovery(
            Path::new(path),
            crate::messages::text(
                "state.markers.unwrap_marked.tracked_marker_header_is_incomplete",
            ),
        )
    })?;
    let first = rest[prefix.len()..first_end].trim_end_matches('\r');
    let first = first.strip_suffix(close).unwrap_or(first);
    let marker: Marker = serde_json::from_str(first).map_err(|_| {
        recovery(
            Path::new(path),
            crate::messages::text("state.markers.unwrap_marked.tracked_marker_header_is_invalid"),
        )
    })?;
    let tail = rest.trim_end_matches(['\r', '\n']);
    let last_start = tail.rfind('\n').map_or(0, |i| i + 1);
    let end_prefix = format!("{open}YMB-END ");
    let last = tail[last_start..]
        .strip_prefix(&end_prefix)
        .ok_or_else(|| {
            recovery(
                Path::new(path),
                crate::messages::text(
                    "state.markers.unwrap_marked.tracked_marker_footer_is_missing",
                ),
            )
        })?;
    let last = last.strip_suffix(close).unwrap_or(last);
    let last: Marker = serde_json::from_str(last).map_err(|_| {
        recovery(
            Path::new(path),
            crate::messages::text("state.markers.unwrap_marked.tracked_marker_footer_is_invalid"),
        )
    })?;
    if marker != last || !valid_hash(&marker.marker_hash) || !valid_hash(&marker.marker_id) {
        return Err(recovery(
            Path::new(path),
            crate::messages::text(
                "state.markers.unwrap_marked.tracked_marker_headers_do_not_agree",
            ),
        ));
    }
    if owner_ids(&marker.contributors) != owner_ids(owners) {
        return Err(recovery(
            Path::new(path),
            crate::messages::text("state.markers.unwrap_marked.different_owners"),
        ));
    }
    let with_newline = &rest[first_end + 1..last_start];
    let no_newline = with_newline.strip_suffix('\n').unwrap_or(with_newline);
    let variants = [
        with_newline,
        no_newline,
        no_newline.strip_suffix('\r').unwrap_or(no_newline),
    ];
    if hash(format!("{path}:{}", marker.marker_hash)) == marker.marker_id {
        if prolog.is_empty() {
            if let Some(body) = variants
                .into_iter()
                .find(|text| hash(text) == marker.marker_hash)
            {
                return Ok(Some(std::borrow::Cow::Borrowed(body)));
            }
        } else {
            for candidate_prolog in [prolog, prolog.strip_suffix('\n').unwrap_or(prolog)] {
                for body in variants {
                    let combined = format!("{candidate_prolog}{body}");
                    if hash(&combined) == marker.marker_hash {
                        return Ok(Some(std::borrow::Cow::Owned(combined)));
                    }
                }
            }
        }
    }
    Err(recovery(
        Path::new(path),
        crate::messages::text("state.markers.unwrap_marked.tracked_marked_output_has_changed"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_with_utf8_bom_keeps_prolog_at_start_and_round_trips() {
        let original = "\u{feff}<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<root/>\n";
        let owners = vec![Contributor {
            mod_id: "sample".into(),
            mod_name: Some("Sample".into()),
            patch_id: Some("xml".into()),
            patch_name: Some("XML".into()),
            generator_id: None,
        }];
        let marked = marked_bytes(
            original.as_bytes(),
            "Data/sample.xml",
            &owners,
            Path::new("C:/YMB"),
        )
        .unwrap();
        let text = std::str::from_utf8(&marked).unwrap();
        assert!(
            text.starts_with("\u{feff}<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!-- YMB-START ")
        );
        let unwrapped = unwrap_marked(text, "Data/sample.xml", &owners)
            .unwrap()
            .unwrap();
        assert_eq!(unwrapped.as_ref(), original);
    }
}
