use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    terminal::{disable_raw_mode, enable_raw_mode},
};
use std::{
    fmt::Write as _,
    io::{self, IsTerminal, Write},
    path::Path,
};
use ymb_core::{Diagnostic, Result};

use super::theme::{Tone, Ui, accepted, clean, display_width, pad_right, shorten};

struct RawModeGuard;
impl RawModeGuard {
    fn enter() -> Option<Self> {
        enable_raw_mode().ok()?;
        ymb_core::terminal::set_cursor_hidden(true);
        eprint!("\x1b[?25l");
        let _ = io::stderr().flush();
        Some(Self)
    }
}
impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        eprint!("\x1b[?25h");
        ymb_core::terminal::set_cursor_hidden(false);
        let _ = io::stderr().flush();
    }
}

enum InputEvent {
    Key(KeyEvent),
    Resize,
}

fn closed_error() -> Box<Diagnostic> {
    Diagnostic::new(
        "CommandError",
        crate::messages::text("ui.prompt.terminal_input_was_closed"),
        crate::messages::text("ui.prompt.run_a_command_with_arguments_or_open"),
    )
    .code("I3")
}

fn interactive_tty(ui: &Ui) -> bool {
    ui.rich && io::stdin().is_terminal() && io::stderr().is_terminal()
}

fn read_input() -> io::Result<InputEvent> {
    loop {
        match event::read()? {
            Event::Key(key) if key.kind == KeyEventKind::Press => return Ok(InputEvent::Key(key)),
            Event::Resize(_, _) => return Ok(InputEvent::Resize),
            _ => (),
        }
    }
}

fn is_ctrl_c(key: &KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c' | 'C'))
}

fn has_command_modifier(key: &KeyEvent) -> bool {
    key.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

/// Renders a full-screen frame atomically from row 0 without exceeding `max_rows`
/// and without a trailing newline on the final row, eliminating flicker and scrollback spam.
fn draw_frame(lines: &[String], max_rows: usize) {
    let limit = max_rows.max(1);
    let visible = &lines[..lines.len().min(limit)];
    let mut buf = String::with_capacity(visible.len() * 96 + 32);
    buf.push_str("\x1b[H");
    for (idx, line) in visible.iter().enumerate() {
        buf.push_str(line);
        buf.push_str("\x1b[K");
        if idx + 1 < visible.len() {
            buf.push_str("\r\n");
        }
    }
    buf.push_str("\x1b[J");
    let mut err = io::stderr().lock();
    let _ = err.write_all(buf.as_bytes());
    let _ = err.flush();
}

/// Slices `body` into at most `budget` lines keeping `focus_row` visible.
pub(crate) fn clip_viewport(
    ui: &Ui,
    body: &[String],
    focus_row: usize,
    budget: usize,
) -> Vec<String> {
    if budget == 0 || body.is_empty() {
        return Vec::new();
    }
    if body.len() <= budget {
        return body.to_vec();
    }
    let focus = focus_row.min(body.len() - 1);
    if budget <= 2 {
        let start = focus
            .saturating_sub(budget / 2)
            .min(body.len().saturating_sub(budget));
        return body[start..start + budget].to_vec();
    }
    // Fixed-point window calculation guaranteeing `out.len() <= budget` in every case.
    let mut start = focus
        .saturating_sub(budget / 2)
        .min(body.len().saturating_sub(budget));
    let mut inner = budget;
    for _ in 0..3 {
        let has_above = start > 0;
        let has_below = start + inner < body.len();
        let reserved = usize::from(has_above) + usize::from(has_below);
        let next_inner = budget.saturating_sub(reserved).max(1);
        let next_start = focus
            .saturating_sub(next_inner / 2)
            .min(body.len().saturating_sub(next_inner));
        if next_inner == inner && next_start == start {
            break;
        }
        inner = next_inner;
        start = next_start;
    }
    let mut end = (start + inner).min(body.len());
    // Final strict clamp if the last iteration opened a second indicator.
    let need_above = start > 0;
    let need_below = end < body.len();
    let total_needed = (end - start) + usize::from(need_above) + usize::from(need_below);
    if total_needed > budget {
        let excess = total_needed - budget;
        if end > focus + 1 && end - focus > excess {
            end -= excess;
        } else if start + excess <= focus {
            start += excess;
        } else {
            end = end.saturating_sub(excess).max(start + 1);
        }
    }
    let mut out = Vec::with_capacity(budget);
    if start > 0 {
        out.push(format!(
            "  {}",
            ui.paint(
                &crate::messages::format("ui.prompt.more_above", &[("COUNT", start.to_string())]),
                Tone::Muted
            )
        ));
    }
    out.extend_from_slice(&body[start..end]);
    if end < body.len() {
        out.push(format!(
            "  {}",
            ui.paint(
                &crate::messages::format(
                    "ui.prompt.more_below",
                    &[("COUNT", (body.len() - end).to_string())]
                ),
                Tone::Muted
            )
        ));
    }
    out.truncate(budget);
    out
}

pub fn prompt(label: &str) -> Result<String> {
    let ui = Ui::stderr();
    eprint!("{}", ui.input_start(label));
    io::stderr()
        .flush()
        .map_err(|e| Diagnostic::io(Path::new("stderr"), e))?;
    let mut value = String::new();
    let result = io::stdin().read_line(&mut value);
    eprintln!("{}", ui.input_end());
    let count = result.map_err(|e| Diagnostic::io(Path::new("stdin"), e))?;
    if count == 0 {
        return Err(closed_error());
    }
    Ok(value.trim().to_owned())
}

fn prompt_in_place(label: &str) -> Result<String> {
    let ui = Ui::stderr();
    let label = clean(label);
    if ui.color {
        eprint!(
            "\r\x1b[2K  {} {} {} ",
            ui.paint(" : ", Tone::Highlight),
            ui.paint(&label, Tone::Strong),
            ui.paint(ui.glyphs().pointer, Tone::Accent),
        );
    } else if ui.rich {
        eprint!("\r\x1b[2K  [:] {label}: ");
    } else {
        eprint!("\r  [:] {label}: ");
    }
    io::stderr()
        .flush()
        .map_err(|e| Diagnostic::io(Path::new("stderr"), e))?;
    let mut value = String::new();
    let count = io::stdin()
        .read_line(&mut value)
        .map_err(|e| Diagnostic::io(Path::new("stdin"), e))?;
    if count == 0 {
        return Err(closed_error());
    }
    Ok(value.trim().to_owned())
}

pub fn wait(label: &str) -> Result<()> {
    let ui = Ui::stderr();
    eprint!("{}", ui.input_start(label));
    io::stderr()
        .flush()
        .map_err(|e| Diagnostic::io(Path::new("stderr"), e))?;
    let result = ymb_core::terminal::wait_for_enter();
    eprintln!("{}\n", ui.input_end());
    result
}

pub fn confirm(items: &[String]) -> Result<bool> {
    let ui = Ui::stderr();
    let g = ui.glyphs();
    eprint!(
        "{}",
        ui.rule(crate::messages::text("ui.confirm.confirm_this_command"))
    );
    for item in items {
        eprint!(
            "{}",
            ui.block(&format!("    {} ", g.bullet), item, Tone::Strong)
        );
    }
    if interactive_tty(&ui)
        && let Some(_guard) = RawModeGuard::enter()
    {
        let mut yes = false;
        eprintln!();
        loop {
            let ui = Ui::stderr();
            let yes_label = crate::messages::text("ui.prompt.yes");
            let no_label = crate::messages::text("ui.prompt.no");
            let prefix_w = 2 + display_width(yes_label) + 2 + display_width(no_label) + 4;
            let hint = if ui.width > prefix_w + 10 {
                let mut narrow = ui;
                narrow.width = ui.width.saturating_sub(prefix_w).saturating_add(5);
                let bar = narrow.keybar(
                    &[
                        ("Y", crate::messages::text("ui.prompt.key_confirm")),
                        ("N", crate::messages::text("ui.prompt.key_cancel")),
                        ("←→", crate::messages::text("ui.prompt.key_switch")),
                        ("Enter", crate::messages::text("ui.prompt.key_accept")),
                    ],
                    None,
                );
                let text = bar[0].trim_start();
                if display_width(text) + prefix_w <= ui.width {
                    format!("    {text}")
                } else {
                    String::new()
                }
            } else {
                String::new()
            };
            let yes_pill = if yes {
                ui.paint(yes_label, Tone::Highlight)
            } else {
                ui.paint(yes_label, Tone::Muted)
            };
            let no_pill = if !yes {
                ui.paint(no_label, Tone::Highlight)
            } else {
                ui.paint(no_label, Tone::Muted)
            };
            eprint!("\r  {yes_pill}  {no_pill}{hint}\x1b[K");
            let _ = io::stderr().flush();
            let key = match read_input() {
                Ok(InputEvent::Key(key)) => key,
                Ok(InputEvent::Resize) => continue,
                Err(_) => return Ok(false),
            };
            if is_ctrl_c(&key) || matches!(key.code, KeyCode::Esc) {
                eprintln!("\r\x1b[K");
                return Ok(false);
            }
            if has_command_modifier(&key) {
                continue;
            }
            match key.code {
                KeyCode::Char('y' | 'Y') => {
                    eprintln!("\r\x1b[K");
                    return Ok(true);
                }
                KeyCode::Char('n' | 'N') => {
                    eprintln!("\r\x1b[K");
                    return Ok(false);
                }
                KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::Char('h' | 'l') => {
                    yes = !yes;
                }
                KeyCode::Enter => {
                    eprintln!("\r\x1b[K");
                    return Ok(yes);
                }
                _ => (),
            }
        }
    }
    match prompt(crate::messages::text("ui.confirm.continue_y_n")) {
        Ok(answer) => Ok(accepted(&answer)),
        Err(error) if error.code.as_deref() == Some("I3") => Ok(false),
        Err(error) => Err(error),
    }
}

pub struct SelectItem {
    pub key: String,
    pub label: String,
    pub detail: String,
    pub badge: String,
}

pub fn select(title: &str, items: &[SelectItem], fallback_prompt: &str) -> Result<Option<usize>> {
    select_with_header("", title, items, fallback_prompt)
}

pub fn select_with_header(
    header: &str,
    title: &str,
    items: &[SelectItem],
    fallback_prompt: &str,
) -> Result<Option<usize>> {
    if items.is_empty() {
        return Ok(None);
    }
    let ui = Ui::stderr();
    if interactive_tty(&ui)
        && let Some(_guard) = RawModeGuard::enter()
    {
        ymb_core::terminal::clear_screen();
        let mut cursor = 0usize;
        let key_w = items
            .iter()
            .map(|i| display_width(&i.key) + 2)
            .max()
            .unwrap_or(3)
            .max(3);
        let label_w = items
            .iter()
            .map(|i| display_width(&i.label))
            .max()
            .unwrap_or(8)
            .clamp(8, 20);
        loop {
            let ui = Ui::stderr();
            let g = ui.glyphs();
            let mut top = trim_blank_edges(header);
            if !top.is_empty() {
                top.push(String::new());
            }
            top.push(ui.rule(title).trim_end_matches('\n').to_owned());

            let mut body = Vec::with_capacity(items.len());
            for (idx, item) in items.iter().enumerate() {
                let active = idx == cursor;
                let lead = if active { g.pointer } else { " " };
                let key = pad_right(&format!("[{}]", item.key), key_w);
                let label = pad_right(&shorten(&item.label, label_w), label_w);
                let badge = if item.badge.is_empty() {
                    String::new()
                } else {
                    format!("  {}", item.badge)
                };
                let span = ui.content_width();
                let badge_w = display_width(&badge);
                let detail_w = span.saturating_sub(6 + key_w + label_w + 2 + badge_w);
                let detail = if detail_w >= 4 {
                    shorten(&item.detail, detail_w)
                } else {
                    String::new()
                };
                let sep = if detail.is_empty() { "" } else { "  " };
                let row = if active {
                    let inner_w = span.saturating_sub(2);
                    let content =
                        pad_right(&format!(" {key} {label}{sep}{detail}{badge}"), inner_w);
                    format!(
                        "  {} {}",
                        ui.paint(lead, Tone::Accent),
                        ui.paint(&content, Tone::Highlight)
                    )
                } else {
                    format!(
                        "  {}  {} {}{sep}{}{}",
                        lead,
                        ui.paint(&key, Tone::Accent),
                        ui.paint(&label, Tone::Strong),
                        ui.paint(&detail, Tone::Muted),
                        ui.paint(&badge, Tone::Accent),
                    )
                };
                body.push(row);
            }

            let footer = ui.keybar(
                &[
                    ("↑↓", crate::messages::text("ui.prompt.key_move")),
                    ("Enter", crate::messages::text("ui.prompt.key_select")),
                    (
                        crate::messages::text("ui.prompt.key_hotkey"),
                        crate::messages::text("ui.prompt.key_jump"),
                    ),
                    ("Esc", crate::messages::text("ui.prompt.key_cancel")),
                ],
                None,
            );
            let footer_rows = 1 + footer.len();
            let budget = ui.height.saturating_sub(top.len() + footer_rows + 1).max(1);
            let mut lines = top;
            lines.extend(clip_viewport(&ui, &body, cursor, budget));
            if lines.len() + footer_rows < ui.height {
                lines.push(String::new());
            }
            if lines.len() + footer_rows <= ui.height {
                lines.push(ui.divider().trim_end_matches('\n').to_owned());
            }
            lines.extend(footer);
            draw_frame(&lines, ui.height);

            let key = match read_input() {
                Ok(InputEvent::Key(key)) => key,
                Ok(InputEvent::Resize) => {
                    ymb_core::terminal::clear_screen();
                    continue;
                }
                Err(_) => return Err(closed_error()),
            };
            if is_ctrl_c(&key) || matches!(key.code, KeyCode::Esc) {
                ymb_core::terminal::clear_screen();
                return Ok(None);
            }
            if has_command_modifier(&key) {
                continue;
            }
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    cursor = if cursor == 0 {
                        items.len() - 1
                    } else {
                        cursor - 1
                    };
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    cursor = (cursor + 1) % items.len();
                }
                KeyCode::Home => cursor = 0,
                KeyCode::End => cursor = items.len() - 1,
                KeyCode::Enter => {
                    ymb_core::terminal::clear_screen();
                    return Ok(Some(cursor));
                }
                KeyCode::Char(ch) => {
                    let s = ch.to_string();
                    if let Some(pos) = items
                        .iter()
                        .position(|item| item.key.eq_ignore_ascii_case(&s))
                    {
                        ymb_core::terminal::clear_screen();
                        return Ok(Some(pos));
                    }
                }
                _ => (),
            }
        }
    }
    if !header.is_empty() {
        eprint!("{header}");
    }
    let details: Vec<String> = items
        .iter()
        .map(|i| {
            if i.badge.is_empty() {
                i.detail.clone()
            } else {
                format!("{} {}", i.detail, i.badge)
            }
        })
        .collect();
    let choices: Vec<_> = items
        .iter()
        .zip(&details)
        .map(|(i, detail)| (i.key.as_str(), i.label.as_str(), detail.as_str()))
        .collect();
    eprint!("{}{}", ui.rule(title), ui.rows(&choices, Tone::Muted));
    let raw = prompt(fallback_prompt)?;
    if raw.is_empty() {
        return Ok(None);
    }
    let Some(name) = super::theme::command(&raw, &choices)? else {
        return Ok(None);
    };
    Ok(items.iter().position(|i| i.label == name))
}

pub struct CheckItem {
    pub label: String,
    pub detail: String,
    pub checked: bool,
    pub disabled: bool,
}

pub enum MultiOutcome {
    Confirmed,
    Cancelled,
    Unavailable,
}

pub fn multi_select(title: &str, items: &mut [CheckItem]) -> Result<MultiOutcome> {
    if items.is_empty() {
        return Ok(MultiOutcome::Cancelled);
    }
    let ui = Ui::stderr();
    if !interactive_tty(&ui) {
        return Ok(MultiOutcome::Unavailable);
    }
    let Some(_guard) = RawModeGuard::enter() else {
        return Ok(MultiOutcome::Unavailable);
    };
    ymb_core::terminal::clear_screen();
    let mut cursor = 0usize;
    let label_w = items
        .iter()
        .map(|i| display_width(&i.label))
        .max()
        .unwrap_or(8)
        .clamp(8, 22);
    loop {
        let ui = Ui::stderr();
        let g = ui.glyphs();
        let mut lines = vec![ui.rule(title).trim_end_matches('\n').to_owned()];
        let mut body = Vec::with_capacity(items.len());
        for (idx, item) in items.iter().enumerate() {
            let active = idx == cursor;
            let lead = if active { g.pointer } else { " " };
            let box_glyph = if item.disabled {
                g.pending
            } else if item.checked {
                g.checked
            } else {
                g.unchecked
            };
            let span = ui.content_width();
            let label = pad_right(&shorten(&item.label, label_w), label_w);
            let detail_w = span.saturating_sub(9 + label_w);
            let detail = if detail_w >= 4 {
                shorten(&item.detail, detail_w)
            } else {
                String::new()
            };
            let sep = if detail.is_empty() { "" } else { "  " };
            let row = if active {
                let inner_w = span.saturating_sub(2);
                let content = pad_right(&format!(" {box_glyph}  {label}{sep}{detail}"), inner_w);
                format!(
                    "  {} {}",
                    ui.paint(lead, Tone::Accent),
                    ui.paint(&content, Tone::Highlight)
                )
            } else {
                let box_tone = if item.disabled {
                    Tone::Muted
                } else if item.checked {
                    Tone::Accent
                } else {
                    Tone::Muted
                };
                format!(
                    "  {}  {}  {}{sep}{}",
                    lead,
                    ui.paint(box_glyph, box_tone),
                    ui.paint(
                        &label,
                        if item.disabled {
                            Tone::Muted
                        } else {
                            Tone::Strong
                        }
                    ),
                    ui.paint(&detail, Tone::Muted),
                )
            };
            body.push(row);
        }
        let footer = ui.keybar(
            &[
                ("↑↓", crate::messages::text("ui.prompt.key_move")),
                ("Space", crate::messages::text("ui.prompt.key_toggle")),
                ("A", crate::messages::text("ui.prompt.key_all")),
                ("Enter", crate::messages::text("ui.prompt.key_save")),
                ("Esc", crate::messages::text("ui.prompt.key_cancel")),
            ],
            None,
        );
        let footer_rows = 1 + footer.len();
        let budget = ui
            .height
            .saturating_sub(lines.len() + footer_rows + 1)
            .max(1);
        lines.extend(clip_viewport(&ui, &body, cursor, budget));
        if lines.len() + footer_rows < ui.height {
            lines.push(String::new());
        }
        if lines.len() + footer_rows <= ui.height {
            lines.push(ui.divider().trim_end_matches('\n').to_owned());
        }
        lines.extend(footer);
        draw_frame(&lines, ui.height);

        let key = match read_input() {
            Ok(InputEvent::Key(key)) => key,
            Ok(InputEvent::Resize) => {
                ymb_core::terminal::clear_screen();
                continue;
            }
            Err(_) => return Err(closed_error()),
        };
        if is_ctrl_c(&key)
            || matches!(key.code, KeyCode::Esc)
            || (!has_command_modifier(&key) && matches!(key.code, KeyCode::Char('q' | 'Q')))
        {
            ymb_core::terminal::clear_screen();
            return Ok(MultiOutcome::Cancelled);
        }
        if has_command_modifier(&key) {
            continue;
        }
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                cursor = if cursor == 0 {
                    items.len() - 1
                } else {
                    cursor - 1
                };
            }
            KeyCode::Down | KeyCode::Char('j') => {
                cursor = (cursor + 1) % items.len();
            }
            KeyCode::Home => cursor = 0,
            KeyCode::End => cursor = items.len() - 1,
            KeyCode::Char(' ') => {
                if !items[cursor].disabled {
                    items[cursor].checked = !items[cursor].checked;
                }
            }
            KeyCode::Char('a' | 'A') => {
                let any_unchecked = items.iter().any(|i| !i.disabled && !i.checked);
                for item in items.iter_mut() {
                    if !item.disabled {
                        item.checked = any_unchecked;
                    }
                }
            }
            KeyCode::Enter => {
                ymb_core::terminal::clear_screen();
                return Ok(MultiOutcome::Confirmed);
            }
            _ => (),
        }
    }
}

pub struct MenuItem {
    pub key: &'static str,
    pub name: &'static str,
    pub description: String,
    pub tone: Tone,
}

pub struct MenuSection {
    pub title: String,
    pub items: Vec<MenuItem>,
}

pub enum MenuOutcome {
    Command(String),
    Exit,
}

fn trim_blank_edges(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    lines
}

pub(crate) struct MenuLayout {
    pub(crate) lines: Vec<String>,
    #[cfg(test)]
    pub(crate) columns: usize,
    pub(crate) grid: Vec<Vec<usize>>,
}

/// Computes a responsive menu frame guaranteed to fit within `ui.height` rows.
/// Automatically switches to a clean 2- or 3-column grid so main menus never need scrolling.
pub(crate) fn layout_menu(
    ui: &Ui,
    header: &str,
    sections: &[MenuSection],
    cursor: usize,
) -> MenuLayout {
    let flat: Vec<&MenuItem> = sections.iter().flat_map(|s| s.items.iter()).collect();
    let header_lines = trim_blank_edges(header);
    let g = ui.glyphs();

    let count_rows = |cols: usize, gap: bool| -> usize {
        let content: usize = sections
            .iter()
            .map(|s| 1 + s.items.len().div_ceil(cols))
            .sum();
        let gaps = if gap {
            sections.len().saturating_sub(1)
        } else {
            0
        };
        content + gaps
    };

    let span = ui.content_width();
    let footer_lines = ui.keybar(
        &[
            ("↑↓←→", crate::messages::text("ui.prompt.key_move")),
            ("Enter", crate::messages::text("ui.prompt.key_run")),
            (
                crate::messages::text("ui.prompt.key_hotkey"),
                crate::messages::text("ui.prompt.key_jump"),
            ),
            ("Esc", crate::messages::text("ui.prompt.key_quit")),
        ],
        Some((":", crate::messages::text("ui.prompt.key_command"))),
    );
    // Reserve rows for header + 1 top gap + divider + keybar footer.
    let footer_min = 1 + footer_lines.len();
    let body_budget = ui
        .height
        .saturating_sub(header_lines.len() + footer_min + 1)
        .max(1);

    let columns = if span >= 68 && (count_rows(1, false) > body_budget || flat.len() >= 10) {
        if span >= 100 && count_rows(2, false) > body_budget {
            3
        } else {
            2
        }
    } else {
        1
    };

    let section_gap = count_rows(columns, true) <= body_budget;
    let header_gap = header_lines.len()
        + usize::from(!header_lines.is_empty())
        + count_rows(columns, section_gap)
        + footer_min
        < ui.height;

    let key_w = flat
        .iter()
        .map(|i| display_width(i.key) + 2)
        .max()
        .unwrap_or(3)
        .max(3);
    let name_w = flat
        .iter()
        .map(|i| display_width(i.name))
        .max()
        .unwrap_or(8)
        .clamp(8, 12);

    let mut body = Vec::new();
    let mut grid: Vec<Vec<usize>> = Vec::new();
    let mut active_body_row = 0usize;
    let mut index = 0usize;

    let gutter = if columns == 2 { 2 + (span % 2) } else { 2 };
    let gutter_str = " ".repeat(gutter);
    let cell_w = if columns > 1 {
        span.saturating_sub((columns - 1) * gutter)
            .saturating_div(columns)
            .max(20)
    } else {
        span.max(20)
    };

    for (section_index, section) in sections.iter().enumerate() {
        if section_index > 0 && section_gap {
            body.push(String::new());
        }
        body.push(ui.rule(&section.title).trim_end_matches('\n').to_owned());
        for chunk in section.items.chunks(columns) {
            let row_body_idx = body.len();
            let mut row_indices = Vec::with_capacity(chunk.len());
            let mut line = String::from("  ");
            for (col_idx, item) in chunk.iter().enumerate() {
                let item_idx = index;
                index += 1;
                row_indices.push(item_idx);
                let active = item_idx == cursor;
                if active {
                    active_body_row = row_body_idx;
                }
                if col_idx > 0 {
                    line.push_str(&gutter_str);
                }
                let key = pad_right(&format!("[{}]", item.key), key_w);
                let name = pad_right(&shorten(item.name, name_w), name_w);
                // Active cell: "▸ " (2) + " " (1) + key + " " (1) + name + "  " (2) + desc + " " (1)
                let prefix_w = 3 + key_w + 1 + name_w;
                let desc_w = cell_w.saturating_sub(prefix_w + 3);
                let desc = if desc_w >= 4 {
                    shorten(&clean(&item.description), desc_w)
                } else {
                    String::new()
                };
                if columns > 1 {
                    let inner_w = cell_w.saturating_sub(2);
                    let content = if desc.is_empty() {
                        format!(" {key} {name}")
                    } else {
                        format!(" {key} {name}  {desc}")
                    };
                    let padded = pad_right(&content, inner_w);
                    if active {
                        let _ = write!(
                            line,
                            "{} {}",
                            ui.paint(g.pointer, Tone::Accent),
                            ui.paint(&padded, Tone::Highlight)
                        );
                    } else {
                        let tail = if desc.is_empty() {
                            String::new()
                        } else {
                            format!("  {}", ui.paint(&desc, item.tone))
                        };
                        let used = 3
                            + key_w
                            + 1
                            + name_w
                            + if desc.is_empty() {
                                0
                            } else {
                                2 + display_width(&desc)
                            };
                        let pad = " ".repeat(cell_w.saturating_sub(used));
                        let _ = write!(
                            line,
                            "   {} {}{}{}",
                            ui.paint(&key, Tone::Accent),
                            ui.paint(&name, Tone::Strong),
                            tail,
                            pad,
                        );
                    }
                } else {
                    let inner_w = cell_w.saturating_sub(2);
                    if active {
                        let content = pad_right(
                            &if desc.is_empty() {
                                format!(" {key} {name}")
                            } else {
                                format!(" {key} {name}  {desc}")
                            },
                            inner_w,
                        );
                        let _ = write!(
                            line,
                            "{} {}",
                            ui.paint(g.pointer, Tone::Accent),
                            ui.paint(&content, Tone::Highlight)
                        );
                    } else {
                        let _ = write!(
                            line,
                            "   {} {}  {}",
                            ui.paint(&key, Tone::Accent),
                            ui.paint(&name, Tone::Strong),
                            ui.paint(&desc, item.tone),
                        );
                    }
                }
            }
            grid.push(row_indices);
            body.push(line);
        }
    }

    let mut lines = Vec::with_capacity(ui.height);
    let max_header = ui.height.saturating_sub(footer_min + 3);
    if header_lines.len() > max_header && max_header > 0 {
        lines.extend(header_lines.into_iter().take(max_header));
    } else {
        lines.extend(header_lines);
    }
    if header_gap && !lines.is_empty() && lines.len() + footer_min + 2 <= ui.height {
        lines.push(String::new());
    }
    let remaining_for_body = ui.height.saturating_sub(lines.len() + footer_min).max(1);
    let visible_body = clip_viewport(ui, &body, active_body_row, remaining_for_body);
    lines.extend(visible_body);
    if lines.len() + footer_min < ui.height {
        lines.push(String::new());
    }
    if lines.len() + footer_min <= ui.height {
        lines.push(ui.divider().trim_end_matches('\n').to_owned());
    }
    for footer_line in footer_lines {
        if lines.len() < ui.height {
            lines.push(footer_line);
        }
    }

    MenuLayout {
        lines,
        #[cfg(test)]
        columns,
        grid,
    }
}

fn move_vertical(grid: &[Vec<usize>], cursor: usize, delta: isize) -> usize {
    if grid.is_empty() {
        return cursor;
    }
    let Some((row, col)) = grid
        .iter()
        .enumerate()
        .find_map(|(r, items)| items.iter().position(|&i| i == cursor).map(|c| (r, c)))
    else {
        return cursor;
    };
    let next_row = (row as isize + delta).rem_euclid(grid.len() as isize) as usize;
    let target = &grid[next_row];
    target[col.min(target.len() - 1)]
}

pub fn menu_select(
    mut render_header: impl FnMut(&Ui) -> String,
    sections: &[MenuSection],
    cursor: &mut usize,
    fallback_prompt: &str,
) -> Result<MenuOutcome> {
    let ui = Ui::stderr();
    let flat: Vec<&MenuItem> = sections.iter().flat_map(|s| s.items.iter()).collect();
    if flat.is_empty() {
        return Ok(MenuOutcome::Exit);
    }
    if *cursor >= flat.len() {
        *cursor = 0;
    }

    if !interactive_tty(&ui) {
        eprint!("{}", render_header(&ui));
        for section in sections {
            eprintln!();
            eprint!("{}", ui.rule(&section.title));
            let rows: Vec<_> = section
                .items
                .iter()
                .map(|item| (item.key, item.name, item.description.as_str()))
                .collect();
            let tone = section.items.first().map_or(Tone::Muted, |i| i.tone);
            eprint!("{}", ui.rows(&rows, tone));
        }
        return match prompt(fallback_prompt) {
            Ok(line) => Ok(MenuOutcome::Command(line)),
            Err(error) if error.code.as_deref() == Some("I3") => Ok(MenuOutcome::Exit),
            Err(error) => Err(error),
        };
    }

    loop {
        let outcome = {
            let Some(_guard) = RawModeGuard::enter() else {
                let ui = Ui::stderr();
                eprint!("{}", render_header(&ui));
                for section in sections {
                    eprintln!();
                    eprint!("{}", ui.rule(&section.title));
                    let rows: Vec<_> = section
                        .items
                        .iter()
                        .map(|item| (item.key, item.name, item.description.as_str()))
                        .collect();
                    let tone = section.items.first().map_or(Tone::Muted, |i| i.tone);
                    eprint!("{}", ui.rows(&rows, tone));
                }
                return match prompt(fallback_prompt) {
                    Ok(line) => Ok(MenuOutcome::Command(line)),
                    Err(error) if error.code.as_deref() == Some("I3") => Ok(MenuOutcome::Exit),
                    Err(error) => Err(error),
                };
            };
            let mut last_dims = (0usize, 0usize);
            loop {
                let ui = Ui::stderr();
                let dims = (ui.width, ui.height);
                if dims != last_dims {
                    ymb_core::terminal::clear_screen();
                    last_dims = dims;
                }
                let header = render_header(&ui);
                let layout = layout_menu(&ui, &header, sections, *cursor);
                draw_frame(&layout.lines, ui.height);

                let key = match read_input() {
                    Ok(InputEvent::Key(key)) => key,
                    Ok(InputEvent::Resize) => {
                        last_dims = (0, 0);
                        continue;
                    }
                    Err(_) => break Ok(MenuOutcome::Exit),
                };
                if is_ctrl_c(&key) || matches!(key.code, KeyCode::Esc) {
                    break Ok(MenuOutcome::Exit);
                }
                if has_command_modifier(&key) {
                    continue;
                }
                // Registered menu hotkeys always win over Vim movement keys (ignoring case).
                if let KeyCode::Char(ch) = key.code {
                    let s = ch.to_string();
                    if let Some(pos) = flat
                        .iter()
                        .position(|item| item.key.eq_ignore_ascii_case(&s))
                    {
                        *cursor = pos;
                        let chosen = flat[pos].name;
                        if chosen == "exit" {
                            break Ok(MenuOutcome::Exit);
                        }
                        break Ok(MenuOutcome::Command(chosen.to_owned()));
                    }
                }
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        *cursor = move_vertical(&layout.grid, *cursor, -1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        *cursor = move_vertical(&layout.grid, *cursor, 1);
                    }
                    KeyCode::Left | KeyCode::Char('h') => {
                        *cursor = if *cursor == 0 {
                            flat.len() - 1
                        } else {
                            *cursor - 1
                        };
                    }
                    KeyCode::Right | KeyCode::Char('l') => {
                        *cursor = (*cursor + 1) % flat.len();
                    }
                    KeyCode::Home => *cursor = 0,
                    KeyCode::End => *cursor = flat.len() - 1,
                    KeyCode::Enter => {
                        let chosen = flat[*cursor].name;
                        if chosen == "exit" {
                            break Ok(MenuOutcome::Exit);
                        }
                        break Ok(MenuOutcome::Command(chosen.to_owned()));
                    }
                    KeyCode::Char(':' | '/') | KeyCode::Tab => {
                        // Drop out of raw mode cleanly to open the inline CLI command palette.
                        break Err(());
                    }
                    KeyCode::Char('q' | 'Q') => break Ok(MenuOutcome::Exit),
                    _ => (),
                }
            }
        };
        match outcome {
            Ok(result) => {
                ymb_core::terminal::clear_screen();
                return Ok(result);
            }
            Err(()) => {
                // Command input renders in-place over the footer bar (raw mode is already off).
                match prompt_in_place(crate::messages::text("ui.prompt.palette_label")) {
                    Ok(line) if line.trim().is_empty() => continue,
                    Ok(line) => {
                        ymb_core::terminal::clear_screen();
                        return Ok(MenuOutcome::Command(line));
                    }
                    Err(error) if error.code.as_deref() == Some("I3") => {
                        ymb_core::terminal::clear_screen();
                        return Ok(MenuOutcome::Exit);
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }
}
