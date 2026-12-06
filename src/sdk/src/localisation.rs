pub use crate::core::text::csv_cell as cell;
use regex::Regex;
use std::sync::LazyLock;

static ROW: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^"((?:[^"\r\n]|"")*)";"((?:[^"\r\n]|"")*)"$"#).unwrap());

fn parts(line: &str) -> (&str, &str, &str) {
    let record = line.strip_prefix('\u{feff}').unwrap_or(line);
    let body = record
        .strip_suffix("\r\n")
        .or_else(|| record.strip_suffix('\n'))
        .unwrap_or(record);
    (
        &line[..line.len() - record.len()],
        body,
        &record[body.len()..],
    )
}

pub fn row(line: &str) -> Option<(String, String)> {
    let (_, body, _) = parts(line);
    let captures = ROW.captures(body)?;
    Some((
        captures[1].replace("\"\"", "\""),
        captures[2].replace("\"\"", "\""),
    ))
}

/// Format a dictionary row, keeping the original line ending and any UTF-8 BOM.
pub fn replace_row(line: &str, token: &str, text: &str) -> String {
    let (prefix, _, ending) = parts(line);
    format!("{prefix}{};{}{ending}", cell(token), cell(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn csv_cells_round_trip_quotes_and_escape_line_breaks() {
        let encoded = format!("{};{}", cell("A\"B"), cell("line 1\r\n\"line 2\""));
        assert_eq!(
            row(&encoded),
            Some(("A\"B".into(), "line 1\\n\"line 2\"".into()))
        );
        assert!(row("\"A\";\"B\";\"extra\"").is_none());
        let line = "\u{feff}\"A\";\"old\"\r\n";
        assert_eq!(row(line), Some(("A".into(), "old".into())));
        assert_eq!(replace_row(line, "A", "new"), "\u{feff}\"A\";\"new\"\r\n");
        assert!(row("\"A\";\"two\nlines\"").is_none());
    }
}
