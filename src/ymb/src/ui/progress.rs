use std::{
    fmt::Write as _,
    io::{self, IsTerminal, Write},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use super::{Tone, Ui, clean, set_cursor_hidden, short_duration, shorten};

#[derive(Clone, Copy, PartialEq, Eq)]
enum StepState {
    Pending,
    Active,
    Done,
    Failed,
}

struct StepEntry {
    label: String,
    state: StepState,
    started: Option<Instant>,
    elapsed: Option<Duration>,
}

enum Event {
    Extend(Vec<String>),
    Step(usize),
    Failed(usize),
    Phase(String),
    Finish,
}

static SILENT: AtomicBool = AtomicBool::new(false);
static VERBOSE: AtomicBool = AtomicBool::new(false);
static ACTIVE_TX: OnceLock<Mutex<Option<mpsc::Sender<Event>>>> = OnceLock::new();

pub fn configure(silent: bool, verbose: bool) {
    SILENT.store(silent, Ordering::Relaxed);
    VERBOSE.store(verbose, Ordering::Relaxed);
}

fn send(ev: Event) {
    if let Some(cell) = ACTIVE_TX.get()
        && let Ok(guard) = cell.lock()
        && let Some(tx) = guard.as_ref()
    {
        let _ = tx.send(ev);
    }
}

pub fn extend_steps(more: Vec<String>) {
    send(Event::Extend(more));
}

pub fn step(index: usize) {
    send(Event::Step(index));
}

pub fn failed_step(index: usize) {
    send(Event::Failed(index));
}

pub fn phase(detail: String) {
    send(Event::Phase(detail));
}

pub struct Progress {
    active: bool,
    handle: Option<JoinHandle<()>>,
    tx: Option<mpsc::Sender<Event>>,
}

impl Progress {
    pub fn start(steps: Vec<String>) -> Self {
        let silent = SILENT.load(Ordering::Relaxed);
        let cell = ACTIVE_TX.get_or_init(|| Mutex::new(None));
        let mut guard = cell.lock().unwrap();
        if silent || guard.is_some() || steps.is_empty() {
            return Self {
                active: false,
                handle: None,
                tx: None,
            };
        }
        let ui = Ui::stderr();
        let is_tty = io::stderr().is_terminal();
        let (tx, rx) = mpsc::channel();
        *guard = Some(tx.clone());
        drop(guard);

        let entries: Vec<StepEntry> = steps
            .into_iter()
            .enumerate()
            .map(|(i, label)| StepEntry {
                label,
                state: if i == 0 {
                    StepState::Active
                } else {
                    StepState::Pending
                },
                started: (i == 0).then(Instant::now),
                elapsed: None,
            })
            .collect();

        let started = Instant::now();
        let handle = if ui.rich && is_tty {
            thread::spawn(move || run_rich(entries, started, rx))
        } else {
            let verbose = VERBOSE.load(Ordering::Relaxed);
            thread::spawn(move || run_plain(entries, verbose, rx))
        };

        Self {
            active: true,
            handle: Some(handle),
            tx: Some(tx),
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Event::Finish);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        if let Some(cell) = ACTIVE_TX.get()
            && let Ok(mut guard) = cell.lock()
        {
            *guard = None;
        }
    }
}

fn apply_event(
    entries: &mut Vec<StepEntry>,
    current: &mut usize,
    detail: &mut String,
    ev: Event,
) -> bool {
    match ev {
        Event::Extend(more) => {
            for label in more {
                entries.push(StepEntry {
                    label,
                    state: StepState::Pending,
                    started: None,
                    elapsed: None,
                });
            }
            false
        }
        Event::Step(index) => {
            let now = Instant::now();
            for (i, item) in entries.iter_mut().enumerate() {
                if i < index && matches!(item.state, StepState::Active | StepState::Pending) {
                    item.state = StepState::Done;
                    item.elapsed = item.started.map(|s| now.saturating_duration_since(s));
                }
            }
            if let Some(item) = entries.get_mut(index) {
                item.state = StepState::Active;
                item.started = Some(now);
            }
            *current = index.min(entries.len().saturating_sub(1));
            detail.clear();
            false
        }
        Event::Failed(index) => {
            let now = Instant::now();
            if let Some(item) = entries.get_mut(index) {
                item.state = StepState::Failed;
                item.elapsed = item.started.map(|s| now.saturating_duration_since(s));
            }
            false
        }
        Event::Phase(text) => {
            *detail = text;
            false
        }
        Event::Finish => true,
    }
}

fn run_plain(mut entries: Vec<StepEntry>, verbose: bool, rx: mpsc::Receiver<Event>) {
    let mut current = 0usize;
    let mut detail = String::new();
    let mut last_printed = usize::MAX;
    let print_step = |idx: usize, list: &[StepEntry]| {
        if let Some(item) = list.get(idx) {
            let _ = writeln!(
                io::stderr(),
                "[{}/{}] {}",
                idx + 1,
                list.len(),
                clean(&item.label)
            );
        }
    };
    if verbose && !entries.is_empty() {
        print_step(0, &entries);
        last_printed = 0;
    }
    while let Ok(ev) = rx.recv() {
        let is_phase = matches!(&ev, Event::Phase(_));
        if apply_event(&mut entries, &mut current, &mut detail, ev) {
            break;
        }
        if verbose {
            if current != last_printed {
                print_step(current, &entries);
                last_printed = current;
            } else if is_phase && !detail.is_empty() {
                let _ = writeln!(io::stderr(), "  - {}", clean(&detail));
            }
        }
    }
}

fn run_rich(mut entries: Vec<StepEntry>, started: Instant, rx: mpsc::Receiver<Event>) {
    let mut current = 0usize;
    let mut detail = String::new();
    let mut frame_idx = 0usize;
    let mut prev_lines = 0usize;
    let mut err = io::stderr();
    set_cursor_hidden(true);
    let _ = write!(err, "\x1b[?25l");
    let _ = err.flush();

    let render = |entries: &[StepEntry],
                  current: usize,
                  detail: &str,
                  frame_idx: usize,
                  prev_lines: &mut usize,
                  err: &mut io::Stderr| {
        let ui = Ui::stderr();
        let lines = render_timeline(&ui, entries, current, detail, started.elapsed(), frame_idx);
        let mut buf = String::new();
        if *prev_lines > 0 {
            let _ = write!(buf, "\x1b[{}A\r", *prev_lines);
        }
        for line in &lines {
            let _ = writeln!(buf, "\x1b[2K{line}");
        }
        let extra = prev_lines.saturating_sub(lines.len());
        for _ in 0..extra {
            buf.push_str("\x1b[2K\n");
        }
        if extra > 0 {
            let _ = write!(buf, "\x1b[{extra}A");
        }
        *prev_lines = lines.len();
        let _ = err.write_all(buf.as_bytes());
        let _ = err.flush();
    };

    render(
        &entries,
        current,
        &detail,
        frame_idx,
        &mut prev_lines,
        &mut err,
    );
    loop {
        match rx.recv_timeout(Duration::from_millis(80)) {
            Ok(ev) => {
                if apply_event(&mut entries, &mut current, &mut detail, ev) {
                    break;
                }
                while let Ok(more) = rx.try_recv() {
                    if apply_event(&mut entries, &mut current, &mut detail, more) {
                        clear_block(&mut err, prev_lines);
                        return;
                    }
                }
                render(
                    &entries,
                    current,
                    &detail,
                    frame_idx,
                    &mut prev_lines,
                    &mut err,
                );
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                frame_idx = frame_idx.wrapping_add(1);
                render(
                    &entries,
                    current,
                    &detail,
                    frame_idx,
                    &mut prev_lines,
                    &mut err,
                );
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    clear_block(&mut err, prev_lines);
}

fn clear_block(err: &mut io::Stderr, lines: usize) {
    let mut buf = String::new();
    if lines > 0 {
        let _ = write!(buf, "\x1b[{lines}A\r");
        for _ in 0..lines {
            buf.push_str("\x1b[2K\n");
        }
        let _ = write!(buf, "\x1b[{lines}A\r");
    }
    buf.push_str("\x1b[?25h");
    set_cursor_hidden(false);
    let _ = err.write_all(buf.as_bytes());
    let _ = err.flush();
}

fn render_timeline(
    ui: &Ui,
    entries: &[StepEntry],
    current: usize,
    detail: &str,
    total_elapsed: Duration,
    frame_idx: usize,
) -> Vec<String> {
    let g = ui.glyphs();
    let total = entries.len().max(1);
    let done = entries
        .iter()
        .filter(|e| e.state == StepState::Done)
        .count();
    let spin = g.spinner[frame_idx % g.spinner.len()];
    let width = ui.content_width();

    // Header progress bar line (properly scaled by total!)
    let bar_w = width.saturating_sub(34).clamp(12, 32);
    let filled = ((done * bar_w) / total).min(bar_w);
    let bar = format!(
        "{}{}",
        ui.paint(&g.bar_fill.repeat(filled), Tone::Accent),
        ui.paint(&g.bar_empty.repeat(bar_w - filled), Tone::Muted),
    );
    let secs = total_elapsed.as_secs();
    let clock = format!("{:02}:{:02}", secs / 60, secs % 60);
    let mut out = vec![format!(
        "  {} {bar}  {}  {}",
        ui.paint(spin, Tone::Accent),
        ui.paint(
            &format!("[{}/{}]", (current + 1).min(total), total),
            Tone::Strong
        ),
        ui.paint(&clock, Tone::Muted),
    )];

    // Rolling 5-step window centered around active step
    const WINDOW: usize = 5;
    let start = if entries.len() <= WINDOW {
        0
    } else if current + 2 >= entries.len() {
        entries.len() - WINDOW
    } else {
        current.saturating_sub(2)
    };
    let end = (start + WINDOW).min(entries.len());

    let max_label = width.saturating_sub(18).max(16);
    for (idx, item) in entries[start..end].iter().enumerate() {
        let abs_idx = start + idx;
        let (icon, tone) = match item.state {
            StepState::Done => (g.check, Tone::Good),
            StepState::Failed => (g.cross, Tone::Bad),
            StepState::Active => (spin, Tone::Accent),
            StepState::Pending => (g.pending, Tone::Muted),
        };
        let label = shorten(&clean(&item.label), max_label);
        let dur = match (item.state, item.elapsed, item.started) {
            (StepState::Done | StepState::Failed, Some(d), _) => {
                format!(
                    "  {}",
                    ui.paint(&format!("({})", short_duration(d)), Tone::Muted)
                )
            }
            (StepState::Active, _, Some(s)) => {
                format!(
                    "  {}",
                    ui.paint(&format!("({})", short_duration(s.elapsed())), Tone::Muted)
                )
            }
            _ => String::new(),
        };
        let label_styled = if item.state == StepState::Active {
            ui.paint(&label, Tone::Strong)
        } else if item.state == StepState::Pending {
            ui.paint(&label, Tone::Muted)
        } else {
            label
        };
        out.push(format!("    {} {label_styled}{dur}", ui.paint(icon, tone)));
        if abs_idx == current && !detail.is_empty() {
            let sub = shorten(&clean(detail), width.saturating_sub(14).max(16));
            out.push(format!(
                "      {} {}",
                ui.paint(g.branch, Tone::Muted),
                ui.paint(&sub, Tone::Muted)
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeline_renders_bar_window_and_subphase_within_width() {
        let ui = Ui::plain(72);
        let entries: Vec<StepEntry> = (0..7)
            .map(|i| StepEntry {
                label: format!("Step number {i}"),
                state: if i < 3 {
                    StepState::Done
                } else if i == 3 {
                    StepState::Active
                } else {
                    StepState::Pending
                },
                started: Some(Instant::now()),
                elapsed: (i < 3).then(|| Duration::from_millis(120)),
            })
            .collect();
        let lines = render_timeline(
            &ui,
            &entries,
            3,
            "Patching TacticalUnits.ndf",
            Duration::from_secs(4),
            1,
        );
        assert!(lines.len() >= 6);
        assert!(lines[0].contains("[4/7]"));
        assert!(
            lines
                .iter()
                .any(|l| l.contains("Patching TacticalUnits.ndf"))
        );
    }
}
