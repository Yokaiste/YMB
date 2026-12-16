use std::{
    fmt::Write as _,
    io::{self, IsTerminal, Write},
};

use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    terminal::{disable_raw_mode, enable_raw_mode},
};
use unicode_width::UnicodeWidthStr;
use ymb_sdk::{Diagnostic, Result, t};

use super::{Tone, Ui, clean, pad_right, set_cursor_hidden, shorten, wait_for_enter_key};

struct RawModeGuard;

impl RawModeGuard {
    fn enter() -> Option<Self> {
        enable_raw_mode().ok()?;
        set_cursor_hidden(true);
        let mut err = io::stderr().lock();
        let _ = err.write_all(b"\x1b[?25l");
        let _ = err.flush();
        Some(Self)
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        set_cursor_hidden(false);
        let mut err = io::stderr().lock();
        let _ = err.write_all(b"\x1b[?25h\x1b[0m");
        let _ = err.flush();
    }
}

fn closed_error() -> Box<Diagnostic> {
    Diagnostic::new(
        "CommandError",
        t!(cli_input_closed),
        t!(cli_input_closed_hint),
    )
    .code("I3")
}

fn interactive_tty(ui: &Ui) -> bool {
    ui.rich && io::stdin().is_terminal() && io::stderr().is_terminal()
}

fn is_ctrl_c(key: &KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c' | 'C'))
}

fn has_command_modifier(key: &KeyEvent) -> bool {
    key.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

#[derive(Clone, Debug)]
pub struct MenuItem {
    pub key: &'static str,
    pub name: &'static str,
    pub description: String,
    pub tone: Tone,
}

#[derive(Clone, Debug)]
pub struct MenuSection {
    pub title: String,
    pub items: Vec<MenuItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuOutcome {
    Command(String),
    Exit,
}

#[derive(Clone, Debug)]
pub struct SelectItem {
    pub key: String,
    pub label: String,
    pub detail: String,
    pub badge: String,
}

#[derive(Clone, Debug)]
pub struct CheckItem {
    pub label: String,
    pub detail: String,
    pub checked: bool,
    pub disabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MultiOutcome {
    Confirmed,
    Cancelled,
    Unavailable,
}

pub fn accepted(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

pub fn resolve_command<'a>(
    input: &str,
    choices: &[(&str, &'a str, &str)],
) -> Result<Option<&'a str>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let bare = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    // 1. Exact shortcut key (case-insensitive) takes priority
    if let Some((_, name, _)) = choices
        .iter()
        .find(|(key, _, _)| key.eq_ignore_ascii_case(bare))
    {
        return Ok(Some(*name));
    }
    let lower = bare.to_ascii_lowercase();
    let aliased = match lower.as_str() {
        "q" | "quit" => "exit",
        "?" => "help",
        other => other,
    };
    // 2. Exact command name
    if let Some((_, name, _)) = choices
        .iter()
        .find(|(_, name, _)| name.eq_ignore_ascii_case(aliased))
    {
        return Ok(Some(*name));
    }
    // 3. Unique prefix match
    let matches: Vec<&'a str> = choices
        .iter()
        .filter(|(_, name, _)| name.to_ascii_lowercase().starts_with(aliased))
        .map(|(_, name, _)| *name)
        .collect();
    if matches.len() == 1 {
        return Ok(Some(matches[0]));
    }
    if matches.len() > 1 {
        return Err(Diagnostic::new(
            "CommandError",
            t!(cli_ambiguous_cmd, value = trimmed),
            t!(cli_ambiguous_cmd_hint, matches = matches.join(", ")),
        )
        .code("E3"));
    }
    let candidates: Vec<&str> = choices.iter().map(|(_, n, _)| *n).collect();
    Err(crate::diagnostics::suggest_diagnostic(
        Diagnostic::new(
            "CommandError",
            t!(cli_unknown_cmd, value = trimmed),
            t!(cli_unknown_cmd_hint),
        )
        .code("E2"),
        trimmed,
        candidates,
    ))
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

/// Renders a full-screen frame atomically from row 0 without exceeding `max_rows`
/// and without a trailing newline on the final row, preventing flicker and top-line scroll clipping.
fn draw_frame(lines: &[String], max_rows: usize) {
    let limit = max_rows.max(1);
    let visible = &lines[..lines.len().min(limit)];
    let mut buf = String::with_capacity(visible.len() * 112 + 32);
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

fn clip_viewport(ui: &Ui, body: &[String], focus_row: usize, budget: usize) -> Vec<String> {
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
    let total_needed = (end - start) + usize::from(start > 0) + usize::from(end < body.len());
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
            ui.paint(&format!("▲ {start} more above"), Tone::Muted)
        ));
    }
    out.extend_from_slice(&body[start..end]);
    if end < body.len() {
        out.push(format!(
            "  {}",
            ui.paint(&format!("▼ {} more below", body.len() - end), Tone::Muted)
        ));
    }
    out.truncate(budget);
    out
}

// --- Responsive Full-Width 1/2/3-Column Grid Menu ---

struct MenuLayout {
    lines: Vec<String>,
    grid: Vec<Vec<usize>>,
    #[cfg(test)]
    columns: usize,
}

struct PaletteState {
    buf: String,
    pos: usize, // char index
}

impl PaletteState {
    fn new() -> Self {
        Self {
            buf: String::new(),
            pos: 0,
        }
    }

    fn byte_index(&self, char_pos: usize) -> usize {
        self.buf
            .char_indices()
            .nth(char_pos)
            .map_or(self.buf.len(), |(i, _)| i)
    }

    fn insert(&mut self, c: char) {
        let idx = self.byte_index(self.pos);
        self.buf.insert(idx, c);
        self.pos += 1;
    }

    fn backspace(&mut self) {
        if self.pos > 0 {
            let end = self.byte_index(self.pos);
            let start = self.byte_index(self.pos - 1);
            self.buf.replace_range(start..end, "");
            self.pos -= 1;
        }
    }

    fn delete(&mut self) {
        let len = self.buf.chars().count();
        if self.pos < len {
            let start = self.byte_index(self.pos);
            let end = self.byte_index(self.pos + 1);
            self.buf.replace_range(start..end, "");
        }
    }

    fn delete_word(&mut self) {
        while self.pos > 0 {
            let ch = self.buf.chars().nth(self.pos - 1);
            if ch.is_some_and(char::is_whitespace) {
                self.backspace();
            } else {
                break;
            }
        }
        while self.pos > 0 {
            let ch = self.buf.chars().nth(self.pos - 1);
            if ch.is_some_and(|c| !c.is_whitespace()) {
                self.backspace();
            } else {
                break;
            }
        }
    }

    fn clear(&mut self) {
        self.buf.clear();
        self.pos = 0;
    }
}

fn layout_menu(
    ui: &Ui,
    header: &str,
    sections: &[MenuSection],
    cursor: usize,
    palette: Option<(&str, &PaletteState)>,
) -> MenuLayout {
    let flat: Vec<&MenuItem> = sections.iter().flat_map(|s| s.items.iter()).collect();
    let header_lines = trim_blank_edges(header);
    let g = ui.glyphs();
    let span = ui.content_width();

    let count_rows = |cols: usize, gap: bool| -> usize {
        let content: usize = sections
            .iter()
            .filter(|s| !s.items.is_empty())
            .map(|s| 1 + s.items.len().div_ceil(cols))
            .sum();
        let non_empty = sections.iter().filter(|s| !s.items.is_empty()).count();
        let gaps = if gap { non_empty.saturating_sub(1) } else { 0 };
        content + gaps
    };

    let footer_controls = if palette.is_some() {
        ui.keybar(
            &[
                ("Enter", "Run"),
                ("Esc", "Back to menu"),
                ("Ctrl+U", "Clear"),
            ],
            None,
        )
    } else {
        ui.keybar(
            &[
                ("↑↓←→", "Move"),
                ("Enter", "Run"),
                ("Key", "Jump"),
                ("Esc", "Exit"),
            ],
            Some((":", "Type command")),
        )
    };

    // Footer block:
    //   [blank] + divider + [blank] + (palette line + [blank]?) + keybar + [bottom pad]
    let palette_extra = if palette.is_some() { 2 } else { 0 };
    let footer_min = 1 + palette_extra + footer_controls.len();
    let body_budget = ui
        .height
        .saturating_sub(header_lines.len() + footer_min + 3)
        .max(1);

    // Prefer 2 spacious columns so descriptions fit cleanly across the full terminal width;
    // only use 3 columns when vertical height requires it AND width is generous.
    let columns = if span >= 68 && (count_rows(1, false) > body_budget || flat.len() >= 10) {
        if span >= 114 && count_rows(2, false) > body_budget {
            3
        } else {
            2
        }
    } else {
        1
    };

    let section_gap = count_rows(columns, true) <= body_budget;

    let key_w = flat
        .iter()
        .map(|i| i.key.width() + 2)
        .max()
        .unwrap_or(3)
        .max(3);
    let name_w = flat
        .iter()
        .map(|i| i.name.width())
        .max()
        .unwrap_or(8)
        .clamp(8, 12);

    let gutter = if columns == 2 { 3 + (span % 2) } else { 2 };
    let gutter_str = " ".repeat(gutter);
    let cell_w = if columns > 1 {
        span.saturating_sub((columns - 1) * gutter)
            .saturating_div(columns)
            .max(20)
    } else {
        span.max(20)
    };

    let mut body = Vec::new();
    let mut grid: Vec<Vec<usize>> = Vec::new();
    let mut active_body_row = 0usize;
    let mut active_truncated = false;
    let mut index = 0usize;

    for (section_index, section) in sections.iter().filter(|s| !s.items.is_empty()).enumerate() {
        if section_index > 0 && section_gap {
            body.push(String::new());
        }
        body.push(ui.rule_line(&section.title));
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
                let full_desc = clean(&item.description);
                // Layout inside `cell_w`:
                // Active:   "▸ " (2) + [ " " (1) + key + " " (1) + name + "  " (2) + desc + pad + " " (1) ]
                // Inactive: "   " (3) + key + " " (1) + name + "  " (2) + desc + pad
                let prefix_w = 3 + key_w + 1 + name_w;
                let desc_w = cell_w.saturating_sub(prefix_w + 3);
                let desc = if desc_w >= 4 {
                    shorten(&full_desc, desc_w)
                } else {
                    String::new()
                };
                if active && !full_desc.is_empty() && desc != full_desc {
                    active_truncated = true;
                }
                let inner_w = cell_w.saturating_sub(2);
                let content = if desc.is_empty() {
                    format!(" {key} {name}")
                } else {
                    format!(" {key} {name}  {desc}")
                };
                if active {
                    // Unified highlight: cyan pointer + FULL padded bar in black-on-cyan (`30;46`)
                    let padded = pad_right(&content, inner_w);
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
                    let used = prefix_w + if desc.is_empty() { 0 } else { 2 + desc.width() };
                    let pad = if columns > 1 {
                        " ".repeat(cell_w.saturating_sub(used))
                    } else {
                        String::new()
                    };
                    let _ = write!(
                        line,
                        "   {} {}{}{}",
                        ui.paint(&key, Tone::Accent),
                        ui.paint(&name, Tone::Strong),
                        tail,
                        pad,
                    );
                }
            }
            grid.push(row_indices);
            body.push(line);
        }
    }

    // Build footer block with clean visual separation around controls & input
    let mut footer_block: Vec<String> = Vec::new();
    footer_block.push(ui.divider().trim_end_matches('\n').to_owned());
    let detail_extra = usize::from(active_truncated && palette.is_none());
    let has_spacious_height = header_lines.len()
        + body.len()
        + footer_block.len()
        + footer_controls.len()
        + palette_extra
        + detail_extra
        + 4
        <= ui.height;

    if has_spacious_height {
        footer_block.push(String::new());
    }

    if let Some((label, pal)) = palette {
        let badge = if ui.color { " : " } else { "[:]" };
        let byte_idx = pal.byte_index(pal.pos);
        let (before, after) = pal.buf.split_at(byte_idx);
        let mut chars_after = after.chars();
        let cursor_ch = chars_after
            .next()
            .map_or_else(|| " ".to_owned(), |c| c.to_string());
        let rest = chars_after.as_str();
        let input_line = format!(
            "  {} {} {} {}{}{}",
            ui.paint(badge, Tone::Highlight),
            ui.paint(&clean(label), Tone::Strong),
            ui.paint(g.pointer, Tone::Accent),
            before,
            ui.paint(&cursor_ch, Tone::Highlight),
            rest,
        );
        footer_block.push(input_line);
        footer_block.push(String::new());
    } else if active_truncated && let Some(active) = flat.get(cursor) {
        let full = clean(&active.description);
        let max_w = span.saturating_sub(active.key.width() + active.name.width() + 8);
        footer_block.push(format!(
            "  {} {}  {}",
            ui.paint(&format!("[{}]", active.key), Tone::Accent),
            ui.paint(active.name, Tone::Strong),
            ui.paint(&shorten(&full, max_w), Tone::Muted),
        ));
        if has_spacious_height {
            footer_block.push(String::new());
        }
    }
    footer_block.extend(footer_controls);

    // Assemble complete frame with clean top, header, body, and footer spacing
    let mut lines = Vec::with_capacity(ui.height);
    let top_pad = header_lines.len() + body.len() + footer_block.len() + 3 <= ui.height;
    if top_pad {
        lines.push(String::new());
    }
    let max_header = ui.height.saturating_sub(footer_block.len() + 3);
    if header_lines.len() > max_header && max_header > 0 {
        lines.extend(header_lines.into_iter().take(max_header));
    } else {
        lines.extend(header_lines);
    }
    let header_gap = !lines.is_empty() && lines.len() + body.len() + footer_block.len() < ui.height;
    if header_gap {
        lines.push(String::new());
    }
    let body_gap_reserve = usize::from(lines.len() + body.len() + footer_block.len() < ui.height);
    let remaining_for_body = ui
        .height
        .saturating_sub(lines.len() + footer_block.len() + body_gap_reserve)
        .max(1);
    let visible_body = clip_viewport(ui, &body, active_body_row, remaining_for_body);
    lines.extend(visible_body);
    if lines.len() + footer_block.len() < ui.height {
        lines.push(String::new());
    }
    for fl in footer_block {
        if lines.len() < ui.height {
            lines.push(fl);
        }
    }

    MenuLayout {
        lines,
        grid,
        #[cfg(test)]
        columns,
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

fn menu_plain(
    ui: &Ui,
    render_header: &impl Fn(&Ui) -> String,
    sections: &[MenuSection],
    prompt_label: &str,
) -> Result<MenuOutcome> {
    eprint!("{}", render_header(ui));
    for sec in sections {
        if sec.items.is_empty() {
            continue;
        }
        eprint!("{}", ui.rule(&sec.title));
        let rows: Vec<_> = sec
            .items
            .iter()
            .map(|i| (i.key, i.name, i.description.as_str()))
            .collect();
        eprint!("{}", ui.rows(&rows, Tone::Muted));
    }
    match prompt(prompt_label) {
        Ok(line) if line.is_empty() => Ok(MenuOutcome::Exit),
        Ok(line) => Ok(MenuOutcome::Command(line)),
        Err(err) if err.code.as_deref() == Some("I3") => Ok(MenuOutcome::Exit),
        Err(err) => Err(err),
    }
}

pub fn menu_select(
    render_header: impl Fn(&Ui) -> String,
    sections: &[MenuSection],
    cursor: &mut usize,
    prompt_label: &str,
) -> Result<MenuOutcome> {
    let flat: Vec<&MenuItem> = sections.iter().flat_map(|s| s.items.iter()).collect();
    if flat.is_empty() {
        return Ok(MenuOutcome::Exit);
    }
    if *cursor >= flat.len() {
        *cursor = 0;
    }

    let ui = Ui::stderr();
    if !interactive_tty(&ui) {
        return menu_plain(&ui, &render_header, sections, prompt_label);
    }

    let Some(_guard) = RawModeGuard::enter() else {
        return menu_plain(&ui, &render_header, sections, prompt_label);
    };

    let mut palette: Option<PaletteState> = None;
    let mut last_dims = (0usize, 0usize);

    let outcome = loop {
        let cur_ui = Ui::stderr();
        let dims = (cur_ui.width, cur_ui.height);
        if dims != last_dims {
            super::clear_screen();
            last_dims = dims;
        }
        let header = render_header(&cur_ui);
        let pal_ref = palette.as_ref().map(|p| (prompt_label, p));
        let layout = layout_menu(&cur_ui, &header, sections, *cursor, pal_ref);
        draw_frame(&layout.lines, cur_ui.height);

        let Ok(ev) = event::read() else {
            break MenuOutcome::Exit;
        };
        match ev {
            Event::Resize(_, _) => {
                last_dims = (0, 0);
            }
            Event::Key(k) if k.kind == KeyEventKind::Press => {
                if is_ctrl_c(&k) {
                    break MenuOutcome::Exit;
                }
                if let Some(pal) = palette.as_mut() {
                    match k.code {
                        KeyCode::Esc => palette = None,
                        KeyCode::Enter => {
                            let cmd = pal.buf.trim().to_owned();
                            if cmd.is_empty() {
                                palette = None;
                            } else {
                                break MenuOutcome::Command(cmd);
                            }
                        }
                        KeyCode::Backspace => pal.backspace(),
                        KeyCode::Delete => pal.delete(),
                        KeyCode::Left => pal.pos = pal.pos.saturating_sub(1),
                        KeyCode::Right => {
                            let max = pal.buf.chars().count();
                            pal.pos = (pal.pos + 1).min(max);
                        }
                        KeyCode::Home => pal.pos = 0,
                        KeyCode::End => pal.pos = pal.buf.chars().count(),
                        KeyCode::Char('u' | 'U') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                            pal.clear();
                        }
                        KeyCode::Char('w' | 'W') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                            pal.delete_word();
                        }
                        KeyCode::Char(c) if !has_command_modifier(&k) => pal.insert(c),
                        _ => {}
                    }
                    continue;
                }

                if matches!(k.code, KeyCode::Esc) {
                    break MenuOutcome::Exit;
                }
                if has_command_modifier(&k) {
                    continue;
                }

                // Registered menu hotkeys ALWAYS win over Vim keys (fixes [H] help vs 'h'!).
                if let KeyCode::Char(ch) = k.code {
                    let s = ch.to_string();
                    if let Some((idx, item)) = flat
                        .iter()
                        .enumerate()
                        .find(|(_, i)| i.key.eq_ignore_ascii_case(&s))
                    {
                        *cursor = idx;
                        if item.name == "exit" {
                            break MenuOutcome::Exit;
                        }
                        break MenuOutcome::Command(item.name.to_owned());
                    }
                }

                match k.code {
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
                    KeyCode::End => *cursor = flat.len().saturating_sub(1),
                    KeyCode::Enter => {
                        let chosen = flat[*cursor].name;
                        if chosen == "exit" {
                            break MenuOutcome::Exit;
                        }
                        break MenuOutcome::Command(chosen.to_owned());
                    }
                    KeyCode::Char(':' | '/') | KeyCode::Tab => {
                        palette = Some(PaletteState::new());
                    }
                    KeyCode::Char('q' | 'Q') => break MenuOutcome::Exit,
                    _ => {}
                }
            }
            _ => {}
        }
    };

    drop(_guard);
    super::clear_screen();
    Ok(outcome)
}

// --- Confirm Toggle Pills ---

pub fn confirm(items: &[String]) -> Result<bool> {
    let ui = Ui::stderr();
    let g = ui.glyphs();
    eprint!("{}", ui.rule(t!(cli_confirm_title)));
    eprintln!();
    for item in items {
        eprint!(
            "{}",
            ui.block(&format!("    {} ", g.bullet), item, Tone::Strong)
        );
    }
    if !io::stdin().is_terminal() {
        return Err(Diagnostic::new(
            "CommandError",
            t!(cli_yes_required),
            t!(cli_yes_hint),
        ));
    }
    if interactive_tty(&ui)
        && let Some(_guard) = RawModeGuard::enter()
    {
        let mut yes = false;
        eprintln!();
        let finish = |cur_ui: &Ui, chosen: bool| -> bool {
            let text = if chosen {
                cur_ui.paint("Yes", Tone::Good)
            } else {
                cur_ui.paint("No", Tone::Muted)
            };
            eprintln!("\r  {text}\x1b[K\n");
            chosen
        };
        loop {
            let cur_ui = Ui::stderr();
            let yes_label = " Yes ";
            let no_label = " No ";
            let prefix_w = 2 + yes_label.width() + 2 + no_label.width() + 4;
            let hint = if cur_ui.width > prefix_w + 16 {
                let mut narrow = cur_ui;
                narrow.width = cur_ui.width.saturating_sub(prefix_w).saturating_add(4);
                let bar = narrow.keybar(
                    &[
                        ("Y", "Confirm"),
                        ("N", "Cancel"),
                        ("←→", "Switch"),
                        ("Enter", "Accept"),
                    ],
                    None,
                );
                let text = bar[0].trim_start();
                format!("    {text}")
            } else {
                String::new()
            };
            let yes_pill = if yes {
                cur_ui.paint(yes_label, Tone::Highlight)
            } else {
                cur_ui.paint(yes_label, Tone::Muted)
            };
            let no_pill = if !yes {
                cur_ui.paint(no_label, Tone::Highlight)
            } else {
                cur_ui.paint(no_label, Tone::Muted)
            };
            eprint!("\r  {yes_pill}  {no_pill}{hint}\x1b[K");
            let _ = io::stderr().flush();

            let Ok(ev) = event::read() else {
                return Ok(finish(&cur_ui, false));
            };
            let Event::Key(k) = ev else {
                continue;
            };
            if k.kind != KeyEventKind::Press {
                continue;
            }
            if is_ctrl_c(&k) || matches!(k.code, KeyCode::Esc) {
                return Ok(finish(&cur_ui, false));
            }
            if has_command_modifier(&k) {
                continue;
            }
            match k.code {
                KeyCode::Char('y' | 'Y') => return Ok(finish(&cur_ui, true)),
                KeyCode::Char('n' | 'N') => return Ok(finish(&cur_ui, false)),
                KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::Char('h' | 'l') => {
                    yes = !yes;
                }
                KeyCode::Enter => return Ok(finish(&cur_ui, yes)),
                _ => {}
            }
        }
    }
    match prompt(t!(cli_prompt_confirm)) {
        Ok(ans) => Ok(accepted(&ans)),
        Err(err) if err.code.as_deref() == Some("I3") => Ok(false),
        Err(err) => Err(err),
    }
}

// --- Multi-Select Checklist ---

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
    super::clear_screen();
    let mut cursor = items.iter().position(|i| !i.disabled).unwrap_or(0);
    let label_w = items
        .iter()
        .map(|i| clean(&i.label).width())
        .max()
        .unwrap_or(8)
        .clamp(8, 26);

    let outcome = loop {
        let cur_ui = Ui::stderr();
        let g = cur_ui.glyphs();
        let span = cur_ui.content_width();
        let mut lines = vec![String::new(), cur_ui.rule_line(title), String::new()];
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
            let label = pad_right(&shorten(&clean(&item.label), label_w), label_w);
            let detail_w = span.saturating_sub(9 + label_w);
            let detail = if detail_w >= 4 {
                shorten(&clean(&item.detail), detail_w)
            } else {
                String::new()
            };
            let sep = if detail.is_empty() { "" } else { "  " };
            let row = if active {
                let inner_w = span.saturating_sub(2);
                let content = pad_right(&format!(" {box_glyph}  {label}{sep}{detail}"), inner_w);
                format!(
                    "  {} {}",
                    cur_ui.paint(lead, Tone::Accent),
                    cur_ui.paint(&content, Tone::Highlight)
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
                    cur_ui.paint(box_glyph, box_tone),
                    cur_ui.paint(
                        &label,
                        if item.disabled {
                            Tone::Muted
                        } else {
                            Tone::Strong
                        }
                    ),
                    cur_ui.paint(&detail, Tone::Muted),
                )
            };
            body.push(row);
        }
        let footer = cur_ui.keybar(
            &[
                ("↑↓", "Move"),
                ("Space", "Toggle"),
                ("A", "All / None"),
                ("Enter", "Save"),
                ("Esc", "Cancel"),
            ],
            None,
        );
        let footer_rows = 2 + footer.len();
        let budget = cur_ui
            .height
            .saturating_sub(lines.len() + footer_rows + 1)
            .max(1);
        lines.extend(clip_viewport(&cur_ui, &body, cursor, budget));
        if lines.len() + footer_rows < cur_ui.height {
            lines.push(String::new());
        }
        if lines.len() + footer.len() < cur_ui.height {
            lines.push(cur_ui.divider().trim_end_matches('\n').to_owned());
        }
        if lines.len() + footer.len() < cur_ui.height {
            lines.push(String::new());
        }
        lines.extend(footer);
        draw_frame(&lines, cur_ui.height);

        let Ok(ev) = event::read() else {
            break MultiOutcome::Cancelled;
        };
        match ev {
            Event::Resize(_, _) => super::clear_screen(),
            Event::Key(k) if k.kind == KeyEventKind::Press => {
                if is_ctrl_c(&k)
                    || matches!(k.code, KeyCode::Esc)
                    || (!has_command_modifier(&k) && matches!(k.code, KeyCode::Char('q' | 'Q')))
                {
                    break MultiOutcome::Cancelled;
                }
                if has_command_modifier(&k) {
                    continue;
                }
                match k.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        cursor = cursor.checked_sub(1).unwrap_or(items.len() - 1);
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
                    KeyCode::Enter => break MultiOutcome::Confirmed,
                    _ => {}
                }
            }
            _ => {}
        }
    };
    drop(_guard);
    super::clear_screen();
    Ok(outcome)
}

// --- Single Select ---

pub fn select(title: &str, items: &[SelectItem], prompt_label: &str) -> Result<Option<usize>> {
    select_with_header(|u| u.rule_line(title), items, prompt_label)
}

fn select_plain(
    ui: &Ui,
    render_header: &impl Fn(&Ui) -> String,
    items: &[SelectItem],
    prompt_label: &str,
) -> Result<Option<usize>> {
    eprintln!("{}", render_header(ui));
    let rows: Vec<_> = items
        .iter()
        .map(|i| (i.key.as_str(), i.label.as_str(), i.detail.as_str()))
        .collect();
    eprint!("{}", ui.rows(&rows, Tone::Muted));
    let line = prompt(prompt_label)?;
    if line.is_empty() {
        return Ok(None);
    }
    Ok(items
        .iter()
        .position(|i| i.key.eq_ignore_ascii_case(&line) || i.label.eq_ignore_ascii_case(&line)))
}

pub fn select_with_header(
    render_header: impl Fn(&Ui) -> String,
    items: &[SelectItem],
    prompt_label: &str,
) -> Result<Option<usize>> {
    if items.is_empty() {
        return Ok(None);
    }
    let ui = Ui::stderr();
    if !interactive_tty(&ui) {
        return select_plain(&ui, &render_header, items, prompt_label);
    }

    let Some(_guard) = RawModeGuard::enter() else {
        return select_plain(&ui, &render_header, items, prompt_label);
    };
    super::clear_screen();
    let mut cursor = 0usize;
    let key_w = items
        .iter()
        .map(|i| i.key.width() + 2)
        .max()
        .unwrap_or(3)
        .max(3);
    let label_w = items
        .iter()
        .map(|i| clean(&i.label).width())
        .max()
        .unwrap_or(8)
        .clamp(8, 24);

    let outcome = loop {
        let cur_ui = Ui::stderr();
        let g = cur_ui.glyphs();
        let span = cur_ui.content_width();
        let mut lines = vec![String::new()];
        lines.extend(trim_blank_edges(&render_header(&cur_ui)));
        lines.push(String::new());

        let mut body = Vec::with_capacity(items.len());
        for (idx, item) in items.iter().enumerate() {
            let active = idx == cursor;
            let lead = if active { g.pointer } else { " " };
            let key = pad_right(&format!("[{}]", item.key), key_w);
            let lbl = pad_right(&shorten(&clean(&item.label), label_w), label_w);
            let badge_plain = if item.badge.is_empty() {
                String::new()
            } else {
                format!(" [{}]", clean(&item.badge))
            };
            let det_w = span.saturating_sub(6 + key_w + label_w + badge_plain.width());
            let det = if det_w >= 4 {
                shorten(&clean(&item.detail), det_w)
            } else {
                String::new()
            };
            let sep = if det.is_empty() { "" } else { "  " };
            let row = if active {
                let inner_w = span.saturating_sub(2);
                let content = pad_right(&format!(" {key} {lbl}{sep}{det}{badge_plain}"), inner_w);
                format!(
                    "  {} {}",
                    cur_ui.paint(lead, Tone::Accent),
                    cur_ui.paint(&content, Tone::Highlight)
                )
            } else {
                let badge = if item.badge.is_empty() {
                    String::new()
                } else {
                    format!(
                        " {}",
                        cur_ui.paint(&format!("[{}]", clean(&item.badge)), Tone::Accent)
                    )
                };
                format!(
                    "  {}  {} {}{sep}{}{badge}",
                    lead,
                    cur_ui.paint(&key, Tone::Accent),
                    cur_ui.paint(&lbl, Tone::Strong),
                    cur_ui.paint(&det, Tone::Muted),
                )
            };
            body.push(row);
        }

        let footer = cur_ui.keybar(
            &[("↑↓", "Move"), ("Enter", "Select"), ("Esc", "Cancel")],
            None,
        );
        let footer_rows = 2 + footer.len();
        let budget = cur_ui
            .height
            .saturating_sub(lines.len() + footer_rows + 1)
            .max(1);
        lines.extend(clip_viewport(&cur_ui, &body, cursor, budget));
        if lines.len() + footer_rows < cur_ui.height {
            lines.push(String::new());
        }
        if lines.len() + footer.len() < cur_ui.height {
            lines.push(cur_ui.divider().trim_end_matches('\n').to_owned());
        }
        if lines.len() + footer.len() < cur_ui.height {
            lines.push(String::new());
        }
        lines.extend(footer);
        draw_frame(&lines, cur_ui.height);

        let Ok(ev) = event::read() else {
            break None;
        };
        match ev {
            Event::Resize(_, _) => super::clear_screen(),
            Event::Key(k) if k.kind == KeyEventKind::Press => {
                if is_ctrl_c(&k) || matches!(k.code, KeyCode::Esc) {
                    break None;
                }
                if has_command_modifier(&k) {
                    continue;
                }
                if let KeyCode::Char(c) = k.code {
                    let s = c.to_string();
                    if let Some(idx) = items.iter().position(|i| i.key.eq_ignore_ascii_case(&s)) {
                        break Some(idx);
                    }
                }
                match k.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        cursor = cursor.checked_sub(1).unwrap_or(items.len() - 1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        cursor = (cursor + 1) % items.len();
                    }
                    KeyCode::Home => cursor = 0,
                    KeyCode::End => cursor = items.len() - 1,
                    KeyCode::Enter => break Some(cursor),
                    KeyCode::Char('q' | 'Q') => break None,
                    _ => {}
                }
            }
            _ => {}
        }
    };
    drop(_guard);
    super::clear_screen();
    Ok(outcome)
}

// --- Full-Width Accent Text Prompt & Pause ---

pub fn prompt(label: &str) -> Result<String> {
    let ui = Ui::stderr();
    eprint!("{}", ui.input_start(label));
    io::stderr()
        .flush()
        .map_err(|e| Diagnostic::io(std::path::Path::new("stderr"), e))?;
    let mut buf = String::new();
    let res = io::stdin().read_line(&mut buf);
    eprintln!("{}", ui.input_end());
    let n = res.map_err(|e| Diagnostic::io(std::path::Path::new("stdin"), e))?;
    if n == 0 {
        return Err(closed_error());
    }
    Ok(buf.trim().to_owned())
}

pub fn wait(label: &str) -> Result<()> {
    let ui = Ui::stderr();
    eprint!("{}", ui.input_start(label));
    io::stderr()
        .flush()
        .map_err(|e| Diagnostic::io(std::path::Path::new("stderr"), e))?;
    let res = wait_for_enter_key();
    eprintln!("{}\n", ui.input_end());
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responsive_grid_fits_standard_consoles_without_overflow() {
        let sections = vec![
            MenuSection {
                title: "Build & play".into(),
                items: vec![
                    MenuItem {
                        key: "1",
                        name: "build",
                        description: "Save a safe preview".into(),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "2",
                        name: "sync",
                        description: "Apply selection to WARNO".into(),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "3",
                        name: "validate",
                        description: "Check rules without writing".into(),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "4",
                        name: "recover",
                        description: "Restore vanilla originals".into(),
                        tone: Tone::Muted,
                    },
                ],
            },
            MenuSection {
                title: "Tools".into(),
                items: vec![
                    MenuItem {
                        key: "5",
                        name: "list",
                        description: "Show projects & patches".into(),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "6",
                        name: "explain",
                        description: "Why patches run or skip".into(),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "7",
                        name: "find",
                        description: "Search NDF objects & fields".into(),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "8",
                        name: "doctor",
                        description: "Check install & backups".into(),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "9",
                        name: "init",
                        description: "Create a starter mod".into(),
                        tone: Tone::Muted,
                    },
                    MenuItem {
                        key: "H",
                        name: "help",
                        description: "Workflow & command guide".into(),
                        tone: Tone::Muted,
                    },
                ],
            },
        ];
        for (w, h) in [(96, 28), (120, 30), (160, 40)] {
            let ui = Ui::rich_for_test(w, h);
            let layout = layout_menu(&ui, "  Header", &sections, 0, None);
            assert!(layout.lines.len() <= h);
            assert_eq!(layout.columns, 2);
            // Active row uses black-on-cyan highlight (`30;46`)
            assert!(layout.lines.iter().any(|l| l.contains("\x1b[30;46m")));
            // Zero description truncation at >= 110 cols
            if w >= 120 {
                assert!(layout.lines.iter().all(|l| !l.contains("...")));
            }
            // Vertical movement wraps cleanly
            assert_ne!(move_vertical(&layout.grid, 0, 1), 0);
        }
    }

    #[test]
    fn command_resolver_supports_keys_brackets_and_unique_prefixes() {
        let cmds = [
            ("1", "build", "Build"),
            ("B", "projects", "Projects"),
            ("D", "details", "Details"),
            ("8", "doctor", "Doctor"),
            ("H", "help", "Help"),
            ("0", "exit", "Exit"),
        ];
        assert_eq!(resolve_command("1", &cmds).unwrap(), Some("build"));
        assert_eq!(resolve_command("[b]", &cmds).unwrap(), Some("projects"));
        assert_eq!(resolve_command("bu", &cmds).unwrap(), Some("build"));
        assert_eq!(resolve_command("do", &cmds).unwrap(), Some("doctor"));
        assert_eq!(resolve_command("h", &cmds).unwrap(), Some("help"));
        assert_eq!(resolve_command("quit", &cmds).unwrap(), Some("exit"));
        assert!(resolve_command("unknown", &cmds).is_err());
    }
}
