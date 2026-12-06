use std::{fmt::Write as _, io::IsTerminal, sync::atomic::Ordering, time::Duration};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use ymb_core::{Diagnostic, Result, metadata};

use super::HUMAN;

pub(crate) const SHORTCUT_WIDTH: usize = 3;
pub(crate) const COMMAND_WIDTH: usize = 8;
pub(crate) const COLUMN_GAP: &str = "   ";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Accent,
    Good,
    Warn,
    Bad,
    Muted,
    Strong,
    Highlight,
}

#[derive(Clone, Copy)]
pub struct Glyphs {
    pub top_left: &'static str,
    pub top_right: &'static str,
    pub bottom_left: &'static str,
    pub bottom_right: &'static str,
    pub horizontal: &'static str,
    pub vertical: &'static str,
    pub ok: &'static str,
    pub fail: &'static str,
    pub pending: &'static str,
    pub pointer: &'static str,
    pub checked: &'static str,
    pub unchecked: &'static str,
    pub bar_fill: char,
    pub bar_empty: char,
    pub branch: &'static str,
    pub bullet: &'static str,
    pub spinner: &'static [&'static str],
}

pub const UNICODE_GLYPHS: Glyphs = Glyphs {
    top_left: "╭",
    top_right: "╮",
    bottom_left: "╰",
    bottom_right: "╯",
    horizontal: "─",
    vertical: "│",
    ok: "✔",
    fail: "✖",
    pending: "○",
    pointer: "▸",
    checked: "●",
    unchecked: "○",
    bar_fill: '█',
    bar_empty: '░',
    branch: "└─",
    bullet: "•",
    spinner: &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"],
};

pub const ASCII_GLYPHS: Glyphs = Glyphs {
    top_left: "+",
    top_right: "+",
    bottom_left: "+",
    bottom_right: "+",
    horizontal: "-",
    vertical: "|",
    ok: "[OK]",
    fail: "[!]",
    pending: "[ ]",
    pointer: ">",
    checked: "[+]",
    unchecked: "[ ]",
    bar_fill: '#',
    bar_empty: '.',
    branch: "`-",
    bullet: "-",
    spinner: &["[/]", "[-]", "[\\]", "[|]"],
};

#[derive(Clone, Copy)]
pub struct Ui {
    pub rich: bool,
    pub color: bool,
    pub width: usize,
    pub height: usize,
}

impl Ui {
    pub fn plain(width: usize) -> Self {
        Self {
            rich: false,
            color: false,
            width,
            height: 40,
        }
    }

    pub fn stdout() -> Self {
        Self::new(std::io::stdout().is_terminal(), false)
    }

    pub fn stderr() -> Self {
        Self::new(std::io::stderr().is_terminal(), true)
    }

    fn new(terminal: bool, is_stderr: bool) -> Self {
        let rich = terminal
            && HUMAN.load(Ordering::Relaxed)
            && std::env::var("TERM").as_deref() != Ok("dumb");
        let (cols, rows) = terminal_size(is_stderr);
        Self {
            rich,
            color: rich && std::env::var_os("NO_COLOR").is_none(),
            width: cols.clamp(36, 160).saturating_sub(1),
            height: rows.clamp(12, 120),
        }
    }

    pub fn clear(&self) {
        if self.rich && std::io::stdin().is_terminal() && std::io::stderr().is_terminal() {
            ymb_core::terminal::clear_screen();
        }
    }

    /// Full usable horizontal width between symmetrical 2-space left and right margins.
    pub fn content_width(&self) -> usize {
        self.width.saturating_sub(4).max(28)
    }

    /// Renders a full-width subtle horizontal rule aligned with cards and section titles.
    pub fn divider(&self) -> String {
        let g = self.glyphs();
        format!(
            "  {}\n",
            self.paint(&g.horizontal.repeat(self.content_width()), Tone::Muted),
        )
    }

    /// Renders styled keyboard navigation controls (`key` in accent blue + muted label)
    /// with an optional high-contrast CTA pill right-aligned to the full content width.
    pub fn keybar(&self, items: &[(&str, &str)], cta: Option<(&str, &str)>) -> Vec<String> {
        let span = self.content_width();
        let format_item = |key: &str, label: &str| -> (String, usize) {
            let text = format!(
                "{} {}",
                self.paint(key, Tone::Accent),
                self.paint(label, Tone::Muted),
            );
            (text, display_width(key) + 1 + display_width(label))
        };
        let format_cta = |key: &str, label: &str| -> (String, usize) {
            let pill = if self.color {
                format!(" {key} ")
            } else {
                format!("[{key}]")
            };
            let text = format!(
                "{} {}",
                self.paint(&pill, Tone::Highlight),
                self.paint(label, Tone::Strong),
            );
            (text, display_width(&pill) + 1 + display_width(label))
        };

        let mut left = String::new();
        let mut left_w = 0usize;
        for (idx, &(key, label)) in items.iter().enumerate() {
            let (part, w) = format_item(key, label);
            let sep = if idx > 0 { 3 } else { 0 };
            if left_w + sep + w > span {
                break;
            }
            if idx > 0 {
                left.push_str("   ");
                left_w += 3;
            }
            left.push_str(&part);
            left_w += w;
        }

        let Some((cta_key, cta_label)) = cta else {
            return vec![format!("  {left}")];
        };
        let (cta_text, cta_w) = format_cta(cta_key, cta_label);
        if left_w + 3 + cta_w <= span {
            let gap = span.saturating_sub(left_w + cta_w);
            vec![format!("  {left}{}{cta_text}", " ".repeat(gap))]
        } else {
            vec![format!("  {cta_text}"), format!("  {left}")]
        }
    }

    pub fn glyphs(&self) -> &'static Glyphs {
        if self.rich {
            &UNICODE_GLYPHS
        } else {
            &ASCII_GLYPHS
        }
    }

    pub fn paint(&self, text: &str, tone: Tone) -> String {
        let text = clean(text);
        if !self.color {
            return text;
        }
        let code = match tone {
            Tone::Accent => "36",
            Tone::Good => "1;32",
            Tone::Warn => "1;33",
            Tone::Bad => "1;31",
            Tone::Muted => "2",
            Tone::Strong => "1",
            Tone::Highlight => "30;46",
        };
        format!("\x1b[{code}m{text}\x1b[0m")
    }

    pub fn rule(&self, title: &str) -> String {
        let title = clean(title);
        if !self.rich {
            return format!("  {}\n", self.paint(&title, Tone::Strong));
        }
        let g = self.glyphs();
        let span = self.content_width();
        let title_w = display_width(&title);
        if title_w + 2 > span {
            return format!("  {}\n", self.paint(&shorten(&title, span), Tone::Strong));
        }
        let line_len = span - title_w - 1;
        format!(
            "  {} {}\n",
            self.paint(&title, Tone::Strong),
            self.paint(&g.horizontal.repeat(line_len), Tone::Muted),
        )
    }

    pub fn banner(&self, subtitle: &str) -> String {
        let heading = crate::messages::format(
            "ui.banner.yokaiste_s_mod_builder_arg0",
            &[("ARG0", metadata::VERSION)],
        );
        if !self.rich {
            let mut out = self.title(&heading);
            if !subtitle.is_empty() {
                let _ = writeln!(out, "  {}", self.paint(subtitle, Tone::Strong));
            }
            return out;
        }
        let inner = self.content_width().saturating_sub(4).max(24);
        let g = self.glyphs();
        let mut out = String::new();
        let _ = writeln!(
            out,
            "\n  {}",
            self.paint(
                &format!(
                    "{}{}{}",
                    g.top_left,
                    g.horizontal.repeat(inner + 2),
                    g.top_right
                ),
                Tone::Accent
            )
        );
        let title_text = if subtitle.is_empty() {
            heading
        } else {
            format!("{heading}  ·  {}", clean(subtitle))
        };
        let fitted = pad_right(&shorten(&title_text, inner), inner);
        let _ = writeln!(
            out,
            "  {} {} {}",
            self.paint(g.vertical, Tone::Accent),
            self.paint(&fitted, Tone::Strong),
            self.paint(g.vertical, Tone::Accent),
        );
        let _ = writeln!(
            out,
            "  {}\n",
            self.paint(
                &format!(
                    "{}{}{}",
                    g.bottom_left,
                    g.horizontal.repeat(inner + 2),
                    g.bottom_right
                ),
                Tone::Accent
            )
        );
        out
    }

    pub fn title(&self, title: &str) -> String {
        format!("\n  {}\n\n", self.paint(title, Tone::Accent))
    }

    pub fn card(&self, title: &str, rows: &[(&str, String)], border: Tone) -> String {
        if !self.rich {
            let mut out = String::new();
            if !title.is_empty() {
                out.push_str(&self.rule(title));
            }
            for (k, v) in rows {
                out.push_str(&self.label(k, v));
            }
            return out;
        }
        let g = self.glyphs();
        let inner = self.content_width().saturating_sub(4).max(24);
        let title_clean = clean(title);
        let top = if title_clean.is_empty() {
            self.paint(
                &format!(
                    "{}{}{}",
                    g.top_left,
                    g.horizontal.repeat(inner + 2),
                    g.top_right
                ),
                border,
            )
        } else {
            let label = format!(" {} ", shorten(&title_clean, inner.saturating_sub(4)));
            let trail = (inner + 2).saturating_sub(1 + display_width(&label));
            format!(
                "{}{}{}",
                self.paint(&format!("{}{}", g.top_left, g.horizontal), border),
                self.paint(&label, Tone::Strong),
                self.paint(
                    &format!("{}{}", g.horizontal.repeat(trail), g.top_right),
                    border
                ),
            )
        };
        let mut out = format!("  {top}\n");
        let key_width = rows
            .iter()
            .map(|(k, _)| display_width(&clean(k)))
            .max()
            .unwrap_or(0)
            .clamp(8, 14);
        let val_width = inner.saturating_sub(key_width + 3).max(8);
        for (k, v) in rows {
            let key_clean = pad_right(&shorten(&clean(k), key_width), key_width);
            let mut lines = wrap(&clean(v), val_width);
            if lines.is_empty() {
                lines.push(String::new());
            }
            for (idx, line) in lines.iter().enumerate() {
                let left = if idx == 0 {
                    self.paint(&key_clean, Tone::Muted)
                } else {
                    " ".repeat(key_width)
                };
                let right = pad_right(line, val_width);
                let _ = writeln!(
                    out,
                    "  {} {}   {} {}",
                    self.paint(g.vertical, border),
                    left,
                    right,
                    self.paint(g.vertical, border)
                );
            }
        }
        let bottom = format!(
            "{}{}{}",
            g.bottom_left,
            g.horizontal.repeat(inner + 2),
            g.bottom_right
        );
        let _ = writeln!(out, "  {}", self.paint(&bottom, border));
        out
    }

    pub fn rows(&self, choices: &[(&str, &str, &str)], tone: Tone) -> String {
        let key_width = choices
            .iter()
            .map(|(key, _, _)| display_width(key) + 2)
            .max()
            .unwrap_or(0)
            .max(SHORTCUT_WIDTH);
        let name_width = choices
            .iter()
            .map(|(_, name, _)| display_width(name))
            .max()
            .unwrap_or(0)
            .clamp(COMMAND_WIDTH, 12);
        let value_column = 2 + key_width + 1 + name_width + COLUMN_GAP.len();
        let mut out = String::new();
        for (key, name, value) in choices {
            let mut lines = wrap(
                &clean(value),
                self.width.saturating_sub(value_column).max(1),
            );
            if lines.is_empty() {
                lines.push(String::new());
            }
            for (index, line) in lines.iter().enumerate() {
                let prefix = if index == 0 {
                    format!("  {}", self.option(key, name, key_width, name_width))
                } else {
                    " ".repeat(value_column)
                };
                let _ = writeln!(out, "{prefix}{}", self.paint(line, tone));
            }
        }
        out
    }

    fn option(&self, key: &str, name: &str, key_width: usize, name_width: usize) -> String {
        format!(
            "{} {}{COLUMN_GAP}",
            self.paint(&pad_right(&format!("[{key}]"), key_width), Tone::Accent),
            self.paint(
                &pad_right(&shorten(name, name_width), name_width),
                Tone::Strong
            )
        )
    }

    pub fn actions(&self, commands: &[(&str, &str)]) -> String {
        let key_width = commands
            .iter()
            .map(|(key, _)| display_width(key) + 2)
            .max()
            .unwrap_or(0)
            .max(SHORTCUT_WIDTH);
        let name_width = commands
            .iter()
            .map(|(_, name)| display_width(name))
            .max()
            .unwrap_or(0)
            .clamp(COMMAND_WIDTH, 12);
        let cell_width = key_width + 1 + name_width + COLUMN_GAP.len();
        let columns = (self.width.saturating_sub(2) / cell_width).clamp(1, 3);
        let mut out = String::new();
        for row in commands.chunks(columns) {
            out.push_str("  ");
            for (key, name) in row {
                out.push_str(&self.option(key, name, key_width, name_width));
            }
            out.push('\n');
        }
        out
    }

    pub fn input_start(&self, label: &str) -> String {
        let label = clean(label);
        if self.color {
            format!("\x1b[0m\n\x1b[30;46m  {label}: \x1b[K")
        } else {
            format!("\n  {label}: ")
        }
    }

    pub fn input_end(&self) -> &'static str {
        if self.color { "\x1b[0m\x1b[K" } else { "" }
    }

    pub fn label(&self, key: &str, value: &str) -> String {
        let key = clean(key);
        let key_width = display_width(&key).max(12);
        let value = clean(value);
        let value_column = 2 + key_width + COLUMN_GAP.len();
        let mut lines = wrap(&value, self.width.saturating_sub(value_column + 1).max(1));
        if lines.is_empty() {
            lines.push(String::new());
        }
        let mut out = format!(
            "  {}{COLUMN_GAP}{}\n",
            self.paint(&pad_right(&key, key_width), Tone::Muted),
            lines[0]
        );
        for line in &lines[1..] {
            let _ = writeln!(out, "{:width$}{line}", "", width = value_column);
        }
        out
    }

    pub fn block(&self, prefix: &str, text: &str, tone: Tone) -> String {
        let clean = clean(text);
        let indent = display_width(prefix);
        let mut out = String::new();
        for (index, line) in wrap(&clean, self.width.saturating_sub(indent).max(1))
            .iter()
            .enumerate()
        {
            let margin = if index == 0 {
                prefix.to_owned()
            } else {
                " ".repeat(indent)
            };
            let _ = writeln!(out, "{}", self.paint(&format!("{margin}{line}"), tone));
        }
        out
    }
}

pub fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

pub fn pad_right(text: &str, width: usize) -> String {
    let w = display_width(text);
    if w >= width {
        text.to_owned()
    } else {
        format!("{text}{}", " ".repeat(width - w))
    }
}

pub fn clean(text: &str) -> String {
    let text = text.replace(r"\\?\UNC\", r"\\").replace(r"\\?\", "");
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

pub fn size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let units = ["KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64 / 1024.;
    let mut index = 0;
    while value >= 1024. && index < units.len() - 1 {
        value /= 1024.;
        index += 1;
    }
    format!("{value:.1} {}", units[index])
}

pub fn shorten(text: &str, width: usize) -> String {
    let text = clean(text);
    if display_width(&text) <= width {
        return text;
    }
    if width <= 3 {
        let mut out = String::new();
        let mut used = 0;
        for ch in text.chars() {
            let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
            if used + cw > width {
                break;
            }
            out.push(ch);
            used += cw;
        }
        return out;
    }
    let limit = width - 3;
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cw > limit {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out.push_str("...");
    out
}

pub fn wrap(mut text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    while !text.is_empty() {
        if display_width(text) <= width {
            lines.push(text.to_owned());
            break;
        }
        let mut used = 0;
        let mut end = 0;
        let mut last_space = None;
        for (idx, ch) in text.char_indices() {
            let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
            if used + cw > width && end > 0 {
                break;
            }
            if ch == ' ' {
                last_space = Some(idx);
            }
            used += cw;
            end = idx + ch.len_utf8();
        }
        let split = if text[end..].starts_with(' ') {
            end
        } else {
            last_space.filter(|index| *index > 0).unwrap_or(end)
        };
        lines.push(text[..split].trim_end().to_owned());
        text = text[split..].trim_start();
    }
    lines
}

pub fn elapsed(duration: Duration) -> String {
    let seconds = duration.as_secs();
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

pub fn short_duration(duration: Duration) -> String {
    let ms = duration.as_millis();
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", duration.as_secs_f64())
    } else {
        elapsed(duration)
    }
}

pub fn help(text: &str) -> String {
    let mut out = String::new();
    let mut blank = false;
    for line in text.lines() {
        if line.trim().is_empty() {
            blank = true;
            continue;
        }
        if blank && !line.trim_start().starts_with('-') {
            out.push('\n');
        }
        blank = false;
        if line.trim_start().starts_with('-') {
            let option = line.trim();
            if let Some((name, description)) = option.split_once("  ") {
                let _ = writeln!(out, "    {name:<26} {}", description.trim_start());
            } else {
                let _ = writeln!(out, "    {option}");
            }
        } else {
            let _ = writeln!(out, "  {line}");
        }
    }
    out
}

pub fn command<'a>(input: &str, commands: &[(&str, &'a str, &str)]) -> Result<Option<&'a str>> {
    let input = input.trim().trim_matches(['[', ']']);
    if let Some((_, name, _)) = commands
        .iter()
        .find(|(key, _, _)| key.eq_ignore_ascii_case(input))
    {
        return Ok(Some(name));
    }
    let input = input.to_ascii_lowercase();
    let input = match input.as_str() {
        "q" | "quit" => "exit",
        "--help" | "?" => "help",
        other => other,
    };
    if input.is_empty() {
        return Ok(None);
    }
    if let Some((_, name, _)) = commands
        .iter()
        .find(|(_, name, _)| name.eq_ignore_ascii_case(input))
    {
        return Ok(Some(name));
    }
    let matches: Vec<_> = commands
        .iter()
        .filter(|(_, name, _)| name.to_ascii_lowercase().starts_with(input))
        .collect();
    match matches.as_slice() {
        [(_, name, _)] => Ok(Some(name)),
        [] => Err(crate::arguments::suggest(
            Diagnostic::new(
                "CommandError",
                crate::messages::format("ui.command.no_command_matches_input", &[("INPUT", input)]),
                crate::messages::text("ui.command.type_a_listed_shortcut_or_command_name"),
            )
            .code("E2"),
            input,
            commands.iter().map(|(_, name, _)| *name),
        )),
        _ => Err(crate::arguments::suggest(
            Diagnostic::new(
                "CommandError",
                crate::messages::format(
                    "ui.command.input_matches_more_than_one_command",
                    &[("INPUT", input)],
                ),
                crate::messages::format(
                    "ui.command.type_more_letters_arg0",
                    &[(
                        "ARG0",
                        matches
                            .iter()
                            .map(|(_, name, _)| *name)
                            .collect::<Vec<_>>()
                            .join(", "),
                    )],
                ),
            )
            .code("E3"),
            input,
            matches.iter().map(|(_, name, _)| *name),
        )),
    }
}

pub fn accepted(answer: &str) -> bool {
    let answer = answer.trim();
    answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")
}

fn terminal_size(is_stderr: bool) -> (usize, usize) {
    let env_cols = std::env::var("COLUMNS")
        .ok()
        .and_then(|value| value.parse().ok());
    let env_rows = std::env::var("LINES")
        .ok()
        .and_then(|value| value.parse().ok());
    if let (Some(cols), Some(rows)) = (env_cols, env_rows) {
        return (cols, rows);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::*;
        unsafe {
            let handle = GetStdHandle(if is_stderr {
                STD_ERROR_HANDLE
            } else {
                STD_OUTPUT_HANDLE
            });
            let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
            if GetConsoleScreenBufferInfo(handle, &mut info) != 0 {
                let cols = (info.srWindow.Right - info.srWindow.Left + 1).max(1) as usize;
                let rows = (info.srWindow.Bottom - info.srWindow.Top + 1).max(1) as usize;
                return (env_cols.unwrap_or(cols), env_rows.unwrap_or(rows));
            }
        }
    }
    #[cfg(not(windows))]
    let _ = is_stderr;
    if let Ok((cols, rows)) = crossterm::terminal::size() {
        return (
            env_cols.unwrap_or(cols as usize),
            env_rows.unwrap_or(rows as usize),
        );
    }
    (env_cols.unwrap_or(96), env_rows.unwrap_or(30))
}
