pub mod progress;
pub mod prompt;
pub mod report;

pub use progress::{Progress, configure, extend_steps, failed_step, phase, step};
pub use prompt::{
    CheckItem, MenuItem, MenuOutcome, MenuSection, MultiOutcome, SelectItem, accepted, confirm,
    menu_select, multi_select, prompt, resolve_command, select, select_with_header, wait,
};

use std::{
    fmt::Write as _,
    io::{self, IsTerminal, Write},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use crossterm::terminal;
use serde_json::{Map, Value, json};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use ymb_sdk::{Diagnostic, metadata, t};

const COLUMN_GAP: &str = "   ";

static CURSOR_HIDDEN: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_cursor_hidden(hidden: bool) {
    CURSOR_HIDDEN.store(hidden, Ordering::Relaxed);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    pub tl: &'static str,
    pub tr: &'static str,
    pub bl: &'static str,
    pub br: &'static str,
    pub h: &'static str,
    pub v: &'static str,
    pub check: &'static str,
    pub cross: &'static str,
    pub pending: &'static str,
    pub pointer: &'static str,
    pub checked: &'static str,
    pub unchecked: &'static str,
    pub active: &'static str,
    pub bar_fill: &'static str,
    pub bar_empty: &'static str,
    pub branch: &'static str,
    pub bullet: &'static str,
    pub spinner: &'static [&'static str],
}

pub const UNICODE_GLYPHS: Glyphs = Glyphs {
    tl: "╭",
    tr: "╮",
    bl: "╰",
    br: "╯",
    h: "─",
    v: "│",
    check: "✔",
    cross: "✖",
    pending: "○",
    pointer: "▸",
    checked: "●",
    unchecked: "○",
    active: "●",
    bar_fill: "█",
    bar_empty: "░",
    branch: "└─",
    bullet: "•",
    spinner: &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"],
};

pub const ASCII_GLYPHS: Glyphs = Glyphs {
    tl: "+",
    tr: "+",
    bl: "+",
    br: "+",
    h: "-",
    v: "|",
    check: "[OK]",
    cross: "[!]",
    pending: "[ ]",
    pointer: ">",
    checked: "[+]",
    unchecked: "[ ]",
    active: "*",
    bar_fill: "#",
    bar_empty: ".",
    branch: "`-",
    bullet: "-",
    spinner: &["[/]", "[-]", "[\\]", "[|]"],
};

#[derive(Clone, Copy)]
pub struct Ui {
    pub width: usize,
    pub height: usize,
    pub rich: bool,
    pub color: bool,
    pub unicode: bool,
}

impl Ui {
    pub fn stdout() -> Self {
        Self::stream(io::stdout().is_terminal(), false)
    }

    pub fn stderr() -> Self {
        Self::stream(io::stderr().is_terminal(), true)
    }

    pub fn plain(width: usize) -> Self {
        Self {
            width: width.max(36),
            height: 30,
            rich: false,
            color: false,
            unicode: false,
        }
    }

    pub fn rich_for_test(width: usize, height: usize) -> Self {
        Self {
            width: width.max(36),
            height: height.max(12),
            rich: true,
            color: true,
            unicode: true,
        }
    }

    fn stream(terminal_tty: bool, is_stderr: bool) -> Self {
        let rich = terminal_tty && std::env::var("TERM").as_deref() != Ok("dumb");
        let color = rich && std::env::var_os("NO_COLOR").is_none();
        let (cols, rows) = terminal_size(is_stderr);
        Self {
            width: cols.max(36).saturating_sub(1),
            height: rows.clamp(12, 200),
            rich,
            color,
            unicode: rich && unicode_supported(),
        }
    }

    /// Full usable horizontal width between symmetrical 2-space left and right margins.
    pub fn content_width(&self) -> usize {
        self.width.saturating_sub(4).max(28)
    }

    pub fn glyphs(&self) -> &'static Glyphs {
        if self.unicode {
            &UNICODE_GLYPHS
        } else {
            &ASCII_GLYPHS
        }
    }

    /// Unified palette: cyan accent (`36`), crisp black text on cyan accent background (`30;46`).
    pub fn paint(&self, text: &str, tone: Tone) -> String {
        if !self.color {
            return text.to_owned();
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

    pub fn banner(&self, subtitle: &str) -> String {
        let heading = format!("{} v{}", t!(cli_app_title), metadata::VERSION);
        let sub = clean(subtitle);
        if !self.rich {
            let mut out = format!("\n  {heading}\n");
            if !sub.is_empty() {
                let _ = writeln!(out, "  {sub}");
            }
            out.push('\n');
            return out;
        }
        let g = self.glyphs();
        let inner = self.content_width().saturating_sub(4).max(24);
        let title_text = if sub.is_empty() {
            heading
        } else {
            format!("{heading}  ·  {sub}")
        };
        let fitted = pad_right(&shorten(&title_text, inner), inner);
        let mut out = String::new();
        let _ = writeln!(
            out,
            "\n  {}",
            self.paint(
                &format!("{}{}{}", g.tl, g.h.repeat(inner + 2), g.tr),
                Tone::Accent
            )
        );
        let _ = writeln!(
            out,
            "  {} {} {}",
            self.paint(g.v, Tone::Accent),
            self.paint(&fitted, Tone::Strong),
            self.paint(g.v, Tone::Accent),
        );
        let _ = writeln!(
            out,
            "  {}\n",
            self.paint(
                &format!("{}{}{}", g.bl, g.h.repeat(inner + 2), g.br),
                Tone::Accent
            )
        );
        out
    }

    pub fn title(&self, text: &str) -> String {
        format!("\n  {}\n\n", self.paint(&clean(text), Tone::Accent))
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
                &format!("{}{}{}", g.tl, g.h.repeat(inner + 2), g.tr),
                border,
            )
        } else {
            let label = format!(" {} ", shorten(&title_clean, inner.saturating_sub(4)));
            let trail = (inner + 2).saturating_sub(1 + label.width());
            format!(
                "{}{}{}",
                self.paint(&format!("{}{}", g.tl, g.h), border),
                self.paint(&label, Tone::Strong),
                self.paint(&format!("{}{}", g.h.repeat(trail), g.tr), border),
            )
        };
        let mut out = format!("  {top}\n");

        let key_w = rows
            .iter()
            .map(|(k, _)| clean(k).width())
            .max()
            .unwrap_or(0)
            .clamp(8, 14);
        let val_w = inner.saturating_sub(key_w + 3).max(8);
        for (k, v) in rows {
            let k_clean = pad_right(&shorten(&clean(k), key_w), key_w);
            let wrapped = wrap(&clean(v), val_w);
            for (idx, line) in wrapped.iter().enumerate() {
                let left = if idx == 0 {
                    self.paint(&k_clean, Tone::Muted)
                } else {
                    " ".repeat(key_w)
                };
                let right = pad_right(line, val_w);
                let _ = writeln!(
                    out,
                    "  {} {}   {} {}",
                    self.paint(g.v, border),
                    left,
                    right,
                    self.paint(g.v, border)
                );
            }
        }
        let bottom = format!("{}{}{}", g.bl, g.h.repeat(inner + 2), g.br);
        let _ = writeln!(out, "  {}", self.paint(&bottom, border));
        out
    }

    pub fn rule(&self, title: &str) -> String {
        let t = clean(title);
        if !self.rich {
            return format!("\n  {}\n", self.paint(&t, Tone::Strong));
        }
        let g = self.glyphs();
        let span = self.content_width();
        let tw = t.width();
        if tw + 2 > span {
            return format!("\n  {}\n", self.paint(&shorten(&t, span), Tone::Strong));
        }
        let line_len = span - tw - 1;
        format!(
            "\n  {} {}\n",
            self.paint(&t, Tone::Strong),
            self.paint(&g.h.repeat(line_len), Tone::Muted),
        )
    }

    pub fn rule_line(&self, title: &str) -> String {
        self.rule(title)
            .trim_start_matches('\n')
            .trim_end_matches('\n')
            .to_owned()
    }

    pub fn divider(&self) -> String {
        let g = self.glyphs();
        format!(
            "  {}\n",
            self.paint(&g.h.repeat(self.content_width()), Tone::Muted)
        )
    }

    /// Styled keyboard controls (`key` in cyan accent + muted label) with an optional
    /// right-aligned CTA pill (`Tone::Highlight` = black text on cyan accent background).
    pub fn keybar(&self, items: &[(&str, &str)], cta: Option<(&str, &str)>) -> Vec<String> {
        let span = self.content_width();
        let format_item = |key: &str, label: &str| -> (String, usize) {
            let text = format!(
                "{} {}",
                self.paint(key, Tone::Accent),
                self.paint(label, Tone::Muted),
            );
            (text, key.width() + 1 + label.width())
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
            (text, pill.width() + 1 + label.width())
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

    /// Full-width cyan accent input bar with black text (`30;46`) and vertical spacing.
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
        let key_w = key.width().max(12);
        let value = clean(value);
        let val_col = 2 + key_w + COLUMN_GAP.len();
        let avail = self.width.saturating_sub(val_col + 1).max(12);
        let lines = wrap(&value, avail);
        let mut out = format!(
            "  {}{COLUMN_GAP}{}\n",
            self.paint(&pad_right(&key, key_w), Tone::Muted),
            lines[0]
        );
        for line in &lines[1..] {
            let _ = writeln!(out, "{:width$}{line}", "", width = val_col);
        }
        out
    }

    pub fn block(&self, prefix: &str, text: &str, tone: Tone) -> String {
        let width = self.width.saturating_sub(prefix.width()).max(16);
        let indent = " ".repeat(prefix.width());
        let mut out = String::new();
        for (idx, line) in wrap(&clean(text), width).into_iter().enumerate() {
            let lead = if idx == 0 {
                self.paint(prefix, tone)
            } else {
                indent.clone()
            };
            let _ = writeln!(out, "{lead}{line}");
        }
        out
    }

    pub fn rows(&self, items: &[(&str, &str, &str)], tone: Tone) -> String {
        let key_w = items
            .iter()
            .map(|(k, _, _)| k.width() + 2)
            .max()
            .unwrap_or(3)
            .max(3);
        let name_w = items
            .iter()
            .map(|(_, n, _)| clean(n).width())
            .max()
            .unwrap_or(8)
            .clamp(8, 14);
        let val_col = 2 + key_w + 1 + name_w + COLUMN_GAP.len();
        let mut out = String::new();
        for (key, name, desc) in items {
            let k = pad_right(&format!("[{key}]"), key_w);
            let n = pad_right(&shorten(&clean(name), name_w), name_w);
            let avail = self.width.saturating_sub(val_col + 1).max(14);
            let indent = " ".repeat(val_col);
            for (idx, line) in wrap(&clean(desc), avail).into_iter().enumerate() {
                if idx == 0 {
                    let _ = writeln!(
                        out,
                        "  {} {}{COLUMN_GAP}{}",
                        self.paint(&k, Tone::Accent),
                        self.paint(&n, Tone::Strong),
                        self.paint(&line, tone)
                    );
                } else {
                    let _ = writeln!(out, "{indent}{}", self.paint(&line, tone));
                }
            }
        }
        out
    }

    pub fn actions(&self, items: &[(&str, &str)]) -> String {
        let key_w = items
            .iter()
            .map(|(k, _)| k.width() + 2)
            .max()
            .unwrap_or(3)
            .max(3);
        let name_w = items
            .iter()
            .map(|(_, n)| clean(n).width())
            .max()
            .unwrap_or(8)
            .clamp(8, 14);
        let cell_w = key_w + 1 + name_w + COLUMN_GAP.len();
        let cols = (self.content_width() / cell_w).clamp(1, 3);
        let mut out = String::new();
        for row in items.chunks(cols) {
            out.push_str("  ");
            for (key, name) in row {
                let k = pad_right(&format!("[{key}]"), key_w);
                let n = pad_right(&shorten(&clean(name), name_w), name_w);
                let _ = write!(
                    out,
                    "{} {}{COLUMN_GAP}",
                    self.paint(&k, Tone::Accent),
                    self.paint(&n, Tone::Strong)
                );
            }
            out.push('\n');
        }
        out
    }

    pub fn help(&self, text: &str) -> String {
        if !self.color {
            return format!("{text}\n");
        }
        let mut out = String::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.ends_with(':') && !line.starts_with(' ') {
                out.push_str(&self.paint(line, Tone::Accent));
            } else if let Some(rest) = line.strip_prefix("  ") {
                if let Some((head, tail)) = rest.split_once("  ") {
                    out.push_str("  ");
                    out.push_str(&self.paint(head, Tone::Strong));
                    out.push_str("  ");
                    out.push_str(&self.paint(tail, Tone::Muted));
                } else {
                    out.push_str(line);
                }
            } else {
                out.push_str(line);
            }
            out.push('\n');
        }
        out
    }
}

pub fn help(text: &str) -> String {
    Ui::stdout().help(text)
}

// --- Windows Console / ANSI / Ctrl+C Safety ---

#[cfg(windows)]
mod win_term {
    use super::CURSOR_HIDDEN;
    use std::sync::{Mutex, Once, atomic::Ordering};
    use windows_sys::Win32::System::Console::*;

    static QUIET: Mutex<Option<(u32, usize)>> = Mutex::new(None);
    static CTRL_ONCE: Once = Once::new();

    pub fn install_ctrl_handler() {
        CTRL_ONCE.call_once(|| unsafe {
            let _ = SetConsoleCtrlHandler(Some(ctrl_handler), 1);
        });
    }

    unsafe extern "system" fn ctrl_handler(_ctrl_type: u32) -> i32 {
        restore_on_abort();
        0
    }

    pub fn restore_on_abort() {
        if let Ok(mut guard) = QUIET.try_lock()
            && let Some((original, _)) = guard.take()
        {
            unsafe {
                let input = GetStdHandle(STD_INPUT_HANDLE);
                FlushConsoleInputBuffer(input);
                SetConsoleMode(input, original);
            }
        }
        if CURSOR_HIDDEN.swap(false, Ordering::Relaxed) {
            use std::io::Write;
            let _ = std::io::stderr().write_all(b"\x1b[?25h\x1b[0m\n");
            let _ = std::io::stderr().flush();
        }
    }

    pub struct QuietInput;

    impl QuietInput {
        pub fn enter() -> Option<Self> {
            install_ctrl_handler();
            let mut guard = QUIET.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, count)) = guard.as_mut() {
                *count += 1;
                return Some(Self);
            }
            unsafe {
                let input = GetStdHandle(STD_INPUT_HANDLE);
                let mut mode = 0u32;
                if GetConsoleMode(input, &raw mut mode) == 0
                    || SetConsoleMode(input, mode & !(ENABLE_ECHO_INPUT | ENABLE_LINE_INPUT)) == 0
                {
                    return None;
                }
                FlushConsoleInputBuffer(input);
                *guard = Some((mode, 1));
                Some(Self)
            }
        }

        pub fn discard() {
            unsafe {
                FlushConsoleInputBuffer(GetStdHandle(STD_INPUT_HANDLE));
            }
        }
    }

    impl Drop for QuietInput {
        fn drop(&mut self) {
            let mut guard = QUIET.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((original, count)) = guard.as_mut() {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    let mode = *original;
                    *guard = None;
                    unsafe {
                        let input = GetStdHandle(STD_INPUT_HANDLE);
                        FlushConsoleInputBuffer(input);
                        SetConsoleMode(input, mode);
                    }
                }
            }
        }
    }

    pub fn wait_for_enter() -> Option<ymb_sdk::Result<()>> {
        const VK_RETURN: u16 = 0x0D;
        let _mode = QuietInput::enter()?;
        loop {
            let mut event = INPUT_RECORD::default();
            let mut count = 0u32;
            unsafe {
                if ReadConsoleInputW(
                    GetStdHandle(STD_INPUT_HANDLE),
                    &raw mut event,
                    1,
                    &raw mut count,
                ) == 0
                {
                    return Some(Err(ymb_sdk::Diagnostic::io(
                        std::path::Path::new("stdin"),
                        std::io::Error::last_os_error(),
                    )));
                }
                if count == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    continue;
                }
                if u32::from(event.EventType) == KEY_EVENT
                    && event.Event.KeyEvent.bKeyDown != 0
                    && event.Event.KeyEvent.wVirtualKeyCode == VK_RETURN
                {
                    return Some(Ok(()));
                }
            }
        }
    }

    pub fn ensure_minimum_size(min_cols: u16, min_rows: u16) {
        unsafe {
            let handle = GetStdHandle(STD_ERROR_HANDLE);
            let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
            if GetConsoleScreenBufferInfo(handle, &raw mut info) == 0 {
                return;
            }
            let win_w = (info.srWindow.Right - info.srWindow.Left + 1).max(1);
            let win_h = (info.srWindow.Bottom - info.srWindow.Top + 1).max(1);
            let largest = GetLargestConsoleWindowSize(handle);
            let max_w = if largest.X > 0 { largest.X } else { win_w };
            let max_h = if largest.Y > 0 { largest.Y } else { win_h };
            let target_w = win_w.max(min_cols as i16).min(max_w);
            let target_h = win_h.max(min_rows as i16).min(max_h);
            if target_w <= win_w && target_h <= win_h {
                return;
            }
            let buf_w = info.dwSize.X.max(target_w);
            let buf_h = info.dwSize.Y.max(target_h);
            if buf_w > info.dwSize.X || buf_h > info.dwSize.Y {
                let _ = SetConsoleScreenBufferSize(handle, COORD { X: buf_w, Y: buf_h });
            }
            let rect = SMALL_RECT {
                Left: 0,
                Top: 0,
                Right: target_w - 1,
                Bottom: target_h - 1,
            };
            let _ = SetConsoleWindowInfo(handle, 1, &raw const rect);
        }
    }

    pub fn console_size(is_stderr: bool) -> Option<(usize, usize)> {
        unsafe {
            let handle = GetStdHandle(if is_stderr {
                STD_ERROR_HANDLE
            } else {
                STD_OUTPUT_HANDLE
            });
            let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
            if GetConsoleScreenBufferInfo(handle, &raw mut info) != 0 {
                let cols = (info.srWindow.Right - info.srWindow.Left + 1).max(1) as usize;
                let rows = (info.srWindow.Bottom - info.srWindow.Top + 1).max(1) as usize;
                return Some((cols, rows));
            }
        }
        None
    }
}

pub fn init_terminal() {
    #[cfg(windows)]
    {
        win_term::install_ctrl_handler();
        unsafe {
            use windows_sys::Win32::System::Console::*;
            SetConsoleOutputCP(65001);
            SetConsoleCP(65001);
            for handle_id in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                let h = GetStdHandle(handle_id);
                let mut mode = 0u32;
                if GetConsoleMode(h, &raw mut mode) != 0 {
                    let _ = SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
                }
            }
        }
    }
}

pub fn prepare_screen(min_cols: u16, min_rows: u16) {
    init_terminal();
    #[cfg(windows)]
    win_term::ensure_minimum_size(min_cols, min_rows);
    #[cfg(not(windows))]
    let _ = (min_cols, min_rows);
}

pub fn clear_screen() {
    if io::stderr().is_terminal() && std::env::var("TERM").as_deref() != Ok("dumb") {
        let mut err = io::stderr().lock();
        let _ = err.write_all(b"\x1b[0m\x1b[3J\x1b[2J\x1b[H");
        let _ = err.flush();
    }
}

fn unicode_supported() -> bool {
    let not_ascii = std::env::var_os("YMB_ASCII").is_none();
    #[cfg(windows)]
    {
        not_ascii
    }
    #[cfg(not(windows))]
    {
        let lang = std::env::var("LC_ALL")
            .or_else(|_| std::env::var("LANG"))
            .unwrap_or_default()
            .to_ascii_lowercase();
        not_ascii && (lang.contains("utf-8") || lang.contains("utf8") || lang.is_empty())
    }
}

pub fn terminal_size(is_stderr: bool) -> (usize, usize) {
    let env_cols = std::env::var("COLUMNS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n >= 36);
    let env_rows = std::env::var("LINES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n >= 12);
    if let (Some(c), Some(r)) = (env_cols, env_rows) {
        return (c, r);
    }
    #[cfg(windows)]
    if let Some((cols, rows)) = win_term::console_size(is_stderr) {
        return (env_cols.unwrap_or(cols), env_rows.unwrap_or(rows));
    }
    #[cfg(not(windows))]
    let _ = is_stderr;
    let (mut cols, mut rows) = terminal::size()
        .map(|(c, r)| (c as usize, r as usize))
        .unwrap_or((112, 30));
    if cols < 36 {
        cols = 112;
    }
    if rows < 12 {
        rows = 30;
    }
    (env_cols.unwrap_or(cols), env_rows.unwrap_or(rows))
}

/// Discards stray buffered keypresses during background loads without swallowing Ctrl+C.
pub struct InputBlock {
    #[cfg(windows)]
    running: Option<(
        std::sync::mpsc::Sender<()>,
        std::thread::JoinHandle<()>,
        win_term::QuietInput,
    )>,
}

impl InputBlock {
    pub fn new(enabled: bool) -> Self {
        #[cfg(windows)]
        {
            let running = if enabled {
                win_term::QuietInput::enter().map(|mode| {
                    let (tx, rx) = std::sync::mpsc::channel();
                    let thread = std::thread::spawn(move || {
                        while rx
                            .recv_timeout(Duration::from_millis(200))
                            .is_err_and(|e| e == std::sync::mpsc::RecvTimeoutError::Timeout)
                        {
                            win_term::QuietInput::discard();
                        }
                    });
                    (tx, thread, mode)
                })
            } else {
                None
            };
            Self { running }
        }
        #[cfg(not(windows))]
        {
            let _ = enabled;
            Self {}
        }
    }
}

impl Drop for InputBlock {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some((tx, thread, mode)) = self.running.take() {
            drop(tx);
            let _ = thread.join();
            drop(mode);
        }
    }
}

pub(crate) fn wait_for_enter_key() -> ymb_sdk::Result<()> {
    #[cfg(windows)]
    if let Some(res) = win_term::wait_for_enter() {
        return res;
    }
    let mut input = String::new();
    io::stdin()
        .read_line(&mut input)
        .map(|_| ())
        .map_err(|e| Diagnostic::io(std::path::Path::new("stdin"), e))
}

// --- Formatting & Unicode-Width Helpers ---

pub fn clean(text: &str) -> String {
    let mut s = text
        .replace(r"\\?\UNC\", r"\\")
        .replace(r"\\?\", "")
        .replace("//?/", "");
    if s.contains('\t') {
        s = s.replace('\t', "    ");
    }
    s.chars().filter(|&c| !c.is_control() || c == ' ').collect()
}

pub fn pad_right(text: &str, width: usize) -> String {
    let w = text.width();
    if w >= width {
        text.to_owned()
    } else {
        format!("{text}{}", " ".repeat(width - w))
    }
}

pub fn shorten(text: &str, max_width: usize) -> String {
    let text = clean(text);
    if text.width() <= max_width {
        return text;
    }
    if max_width <= 3 {
        let mut out = String::new();
        let mut used = 0usize;
        for ch in text.chars() {
            let cw = ch.width().unwrap_or(0);
            if used + cw > max_width {
                break;
            }
            out.push(ch);
            used += cw;
        }
        return out;
    }
    let limit = max_width - 3;
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let cw = ch.width().unwrap_or(0);
        if used + cw > limit {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out.push_str("...");
    out
}

pub fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    let push_word = |word: &str, lines: &mut Vec<String>, cur: &mut String, cur_w: &mut usize| {
        let ww = word.width();
        if ww <= width {
            cur.push_str(word);
            *cur_w = ww;
        } else {
            for ch in word.chars() {
                let cw = ch.width().unwrap_or(1);
                if *cur_w + cw > width && *cur_w > 0 {
                    lines.push(std::mem::take(cur));
                    *cur_w = 0;
                }
                cur.push(ch);
                *cur_w += cw;
            }
        }
    };
    for word in text.split_whitespace() {
        let ww = word.width();
        if cur_w == 0 {
            push_word(word, &mut lines, &mut cur, &mut cur_w);
        } else if cur_w + 1 + ww <= width {
            cur.push(' ');
            cur.push_str(word);
            cur_w += 1 + ww;
        } else {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0;
            push_word(word, &mut lines, &mut cur, &mut cur_w);
        }
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

pub fn size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.2} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub fn elapsed(d: Duration) -> String {
    let secs = d.as_secs_f64();
    if secs < 1.0 {
        format!("{} ms", d.as_millis())
    } else if secs < 60.0 {
        format!("{secs:.2}s")
    } else {
        let total = d.as_secs();
        format!("{}m {:02}s", total / 60, total % 60)
    }
}

pub fn short_duration(d: Duration) -> String {
    let secs = d.as_secs_f64();
    if secs < 1.0 {
        format!("{}ms", d.as_millis())
    } else if secs < 60.0 {
        format!("{secs:.1}s")
    } else {
        let total = d.as_secs();
        format!("{}m{}s", total / 60, total % 60)
    }
}

// --- JSON Schema v6 Envelope & Exit Codes ---

fn formats_json() -> Value {
    json!({
        "config": metadata::CONFIG_VERSION,
        "plugin": metadata::PLUGIN_VERSION,
        "cache": metadata::CACHE_VERSION,
        "journal": metadata::JOURNAL_VERSION,
        "backup": metadata::BACKUP_VERSION
    })
}

pub fn envelope_ok(command: &str, data: Value, duration_ms: f64) -> Value {
    let mut obj = Map::new();
    obj.insert("status".into(), json!("ok"));
    obj.insert("exitCode".into(), json!(0));
    obj.insert("schemaVersion".into(), json!(metadata::JSON_VERSION));
    obj.insert("ymbVersion".into(), json!(metadata::VERSION));
    obj.insert("command".into(), json!(command));
    obj.insert("durationMs".into(), json!(duration_ms));
    obj.insert("formats".into(), formats_json());
    obj.insert("data".into(), data.clone());
    // Mirror non-colliding top-level keys from data for concise consumer scripts
    if let Value::Object(map) = data {
        for (k, v) in map {
            if k != "errors" {
                obj.entry(k).or_insert(v);
            }
        }
    }
    let mut val = Value::Object(obj);
    crate::diagnostics::attach(&mut val);
    val
}

pub fn envelope_err(command: &str, err: &Diagnostic, duration_ms: f64) -> Value {
    let code = exit_code(err);
    let cancelled = err.code.as_deref() == Some("I2");
    let list: Vec<Value> = if err.related.is_empty() {
        vec![serde_json::to_value(err).unwrap()]
    } else {
        err.related
            .iter()
            .map(|d| serde_json::to_value(d).unwrap())
            .collect()
    };
    let mut val = json!({
        "status": if cancelled { "cancelled" } else { "error" },
        "exitCode": code,
        "schemaVersion": metadata::JSON_VERSION,
        "ymbVersion": metadata::VERSION,
        "command": command,
        "durationMs": duration_ms,
        "formats": formats_json(),
        "error": err,
        "errors": list
    });
    crate::diagnostics::attach(&mut val);
    val
}

pub fn exit_code(err: &Diagnostic) -> i32 {
    if err.code.as_deref() == Some("I2") {
        return 0;
    }
    match err.category.as_str() {
        "ConfigError" | "CommandError" => 2,
        "ConflictError" => 3,
        "RecoveryError" => 4,
        "RustRequired" | "RustInstallError" => 5,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::HashSet, fs, path::Path};

    fn collect_rs_sources(dir: &Path, out: &mut String) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                collect_rs_sources(&p, out);
            } else if p.extension().and_then(|s| s.to_str()) == Some("rs")
                && let Ok(text) = fs::read_to_string(&p)
            {
                out.push_str(&text);
                out.push('\n');
            }
        }
    }

    #[test]
    fn every_locale_key_is_referenced_in_source() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let en = fs::read_to_string(repo.join("locales/en.toml")).unwrap();
        let mut defined = Vec::new();
        let mut section = String::new();
        for raw in en.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                section = sec.trim().to_owned();
                continue;
            }
            if let Some((k, _)) = line.split_once('=') {
                let name = k.trim();
                let key = if section.is_empty() {
                    name.to_owned()
                } else {
                    format!("{section}_{name}")
                };
                defined.push(key);
            }
        }

        let mut sources = String::new();
        collect_rs_sources(&repo.join("src"), &mut sources);
        let mut used = HashSet::new();
        let bytes = sources.as_bytes();
        let mut i = 0;
        while i + 2 < bytes.len() {
            if bytes[i] == b't'
                && bytes[i + 1] == b'!'
                && bytes[i + 2] == b'('
                && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
            {
                let mut j = i + 3;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                let start = j;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                    j += 1;
                }
                if j > start {
                    used.insert(sources[start..j].to_owned());
                }
                i = j;
            } else {
                i += 1;
            }
        }

        let unused: Vec<&String> = defined.iter().filter(|k| !used.contains(*k)).collect();
        assert!(
            unused.is_empty(),
            "Unused locale keys in locales/en.toml: {unused:?}"
        );
    }
}
