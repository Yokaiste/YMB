use std::{collections::BTreeMap, fmt, path::Path};

use serde::{Deserialize, Serialize};

use crate::t;

pub type Result<T> = std::result::Result<T, Box<Diagnostic>>;

pub fn error_code(category: &str) -> &'static str {
    match category {
        "CommandError" => "E1",
        "ConfigError" => "E4",
        "LayoutError" => "E7",
        "InputError" => "E8",
        "IoError" => "E10",
        "RecoveryError" => "E11",
        "ParserError" => "E14",
        "SelectorError" => "E15",
        "ConflictError" => "E21",
        "GeneratorError" => "E22",
        "DeploymentError" => "E31",
        "DevelopmentError" => "E32",
        "RustRequired" => "E38",
        "RustInstallError" => "E39",
        _ => "E37",
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    pub category: String,
    pub reason: String,
    pub suggestion: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related: Vec<Diagnostic>,
    #[serde(flatten)]
    pub context: BTreeMap<String, serde_json::Value>,
}

impl Diagnostic {
    pub fn new(
        category: &str,
        reason: impl Into<String>,
        suggestion: impl Into<String>,
    ) -> Box<Self> {
        Box::new(Self {
            category: category.into(),
            reason: reason.into(),
            suggestion: suggestion.into(),
            path: None,
            code: Some(error_code(category).into()),
            line: None,
            column: None,
            offset: None,
            details: Vec::new(),
            related: Vec::new(),
            context: BTreeMap::new(),
        })
    }

    pub fn at(mut self: Box<Self>, path: impl AsRef<Path>) -> Box<Self> {
        self.path = Some(crate::paths::display(path));
        self
    }

    pub fn with(mut self: Box<Self>, key: &str, value: impl Serialize) -> Box<Self> {
        if !matches!(
            key,
            "category"
                | "reason"
                | "suggestion"
                | "path"
                | "code"
                | "line"
                | "column"
                | "offset"
                | "details"
                | "related"
        ) && let Ok(value) = serde_json::to_value(value)
        {
            self.context.insert(key.into(), value);
        }
        self
    }

    pub fn code(mut self: Box<Self>, code: &str) -> Box<Self> {
        self.code = Some(code.into());
        self
    }

    pub fn detail(mut self: Box<Self>, value: impl Into<String>) -> Box<Self> {
        self.details.push(value.into());
        self
    }

    pub fn located(mut self: Box<Self>, source: &str, byte: usize) -> Box<Self> {
        use unicode_width::UnicodeWidthChar;
        let mut byte = byte.min(source.len());
        while !source.is_char_boundary(byte) {
            byte -= 1;
        }
        let prefix = &source[..byte];
        let line_start = prefix.rfind('\n').map_or(0, |n| n + 1);
        let line_number = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
        self.line = Some(line_number);
        let col_slice = &source[line_start..byte];
        self.column = Some(
            if col_slice.is_ascii() {
                col_slice.len()
            } else {
                col_slice.encode_utf16().count()
            } + 1,
        );
        self.offset = Some(if prefix.is_ascii() {
            prefix.len()
        } else {
            prefix.encode_utf16().count()
        });
        let end = source[byte..].find('\n').map_or(source.len(), |n| byte + n);
        let excerpt = source[line_start..end].trim_end_matches('\r');
        let target_offset = byte - line_start;
        // Expand tabs, replace raw control chars, and window lines wider than 200 columns
        // around the error column so the caret stays visible.
        let mut units: Vec<(usize, String, usize)> = Vec::new();
        let (mut total_cols, mut caret_col) = (0usize, 0usize);
        for (idx, ch) in excerpt.char_indices() {
            let (piece, width) = if ch == '\t' {
                ("    ".to_owned(), 4)
            } else if ch.is_control() {
                ("?".to_owned(), 1)
            } else {
                (ch.to_string(), ch.width().unwrap_or(1))
            };
            if idx < target_offset {
                caret_col += width;
            }
            units.push((total_cols, piece, width));
            total_cols += width;
        }
        const MAX_COLS: usize = 200;
        let window_start = if total_cols <= MAX_COLS {
            0
        } else {
            let avail = MAX_COLS - 3;
            caret_col
                .saturating_sub(avail / 2)
                .min(total_cols.saturating_sub(avail))
        };
        let mut shown = String::new();
        let mut shown_cols = 0usize;
        let prefix_ellipsis = window_start > 0;
        if prefix_ellipsis {
            shown.push_str("...");
            shown_cols = 3;
        }
        let has_more_after = total_cols > window_start + (MAX_COLS - shown_cols);
        let max_before_end = if has_more_after {
            MAX_COLS - 3
        } else {
            MAX_COLS
        };
        let mut truncated_end = false;
        for (col, piece, width) in &units {
            if *col + *width <= window_start {
                continue;
            }
            if shown_cols + *width > max_before_end {
                truncated_end = has_more_after;
                break;
            }
            shown.push_str(piece);
            shown_cols += *width;
        }
        if truncated_end {
            shown.push_str("...");
        }
        let caret_pos = caret_col
            .saturating_sub(window_start)
            .saturating_add(if prefix_ellipsis { 3 } else { 0 })
            .min(MAX_COLS);
        let caret = format!("{}^", " ".repeat(caret_pos));
        let gutter = line_number.to_string();
        let pad = " ".repeat(gutter.len());
        self.context.insert(
            "excerpt".into(),
            serde_json::Value::String(format!("{gutter} | {shown}\n{pad} | {caret}")),
        );
        self
    }

    pub fn io(path: &Path, error: std::io::Error) -> Box<Self> {
        Self::new("IoError", error.to_string(), t!(common_io_hint)).at(path)
    }

    pub fn group(errors: Vec<Diagnostic>) -> Option<Box<Self>> {
        let category = errors
            .first()
            .filter(|first| errors.iter().all(|e| e.category == first.category))
            .map_or("ConfigError", |first| first.category.as_str())
            .to_owned();
        Self::group_as(&category, errors)
    }

    pub fn group_as(category: &str, mut errors: Vec<Diagnostic>) -> Option<Box<Self>> {
        match errors.len() {
            0 => None,
            1 => Some(Box::new(errors.remove(0))),
            n => {
                let mut error = Self::new(
                    category,
                    t!(common_independent_errors, count = n),
                    t!(common_fix_inputs),
                );
                error.related = errors;
                Some(error)
            }
        }
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(path) = &self.path {
            write!(f, "{path}")?;
            if let Some(line) = self.line {
                write!(f, ":{line}")?;
            }
            if let Some(column) = self.column {
                write!(f, ":{column}")?;
            }
            write!(f, ": ")?;
        } else if let Some(line) = self.line {
            write!(f, "line {line}")?;
            if let Some(column) = self.column {
                write!(f, ":{column}")?;
            }
            write!(f, ": ")?;
        }
        write!(
            f,
            "[{}] {}: {}",
            self.code
                .as_deref()
                .unwrap_or_else(|| error_code(&self.category)),
            self.category,
            self.reason
        )
    }
}

impl std::error::Error for Diagnostic {}
