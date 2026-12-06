use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};

use super::{
    SHOW_PROGRESS,
    theme::{Tone, Ui, elapsed, short_duration, shorten},
};

enum Running {
    Animated {
        sender: mpsc::Sender<ProgressEvent>,
        thread: thread::JoinHandle<()>,
    },
    Plain(Vec<String>),
}

static PROGRESS: Mutex<Option<Running>> = Mutex::new(None);

pub(crate) enum ProgressEvent {
    Step(usize),
    Extend(Vec<String>),
    Failed(usize),
    Detail(String),
}

pub(crate) struct ProgressView {
    pub(crate) steps: Vec<String>,
    pub(crate) current: usize,
    pub(crate) detail: String,
    pub(crate) completed: HashSet<usize>,
    pub(crate) failed: HashSet<usize>,
    pub(crate) step_started: Instant,
    pub(crate) durations: HashMap<usize, Duration>,
}

impl ProgressView {
    pub(crate) fn new(steps: Vec<String>) -> Self {
        Self {
            steps,
            current: 0,
            detail: String::new(),
            completed: HashSet::new(),
            failed: HashSet::new(),
            step_started: Instant::now(),
            durations: HashMap::new(),
        }
    }

    pub(crate) fn update(&mut self, event: ProgressEvent) {
        match event {
            ProgressEvent::Step(index) if index < self.steps.len() => {
                let now = Instant::now();
                if index > self.current {
                    if !self.failed.contains(&self.current) {
                        self.completed.insert(self.current);
                        self.durations.insert(
                            self.current,
                            now.saturating_duration_since(self.step_started),
                        );
                    }
                } else {
                    self.completed.retain(|completed| *completed < index);
                    self.failed.retain(|failed| *failed < index);
                    self.durations.retain(|step, _| *step < index);
                }
                self.current = index;
                self.step_started = now;
                self.detail.clear();
            }
            ProgressEvent::Step(_) => (),
            ProgressEvent::Extend(steps) => self.steps.extend(steps),
            ProgressEvent::Failed(index) if index < self.steps.len() => {
                self.completed.remove(&index);
                self.failed.insert(index);
            }
            ProgressEvent::Failed(_) => (),
            ProgressEvent::Detail(detail) => self.detail = detail,
        }
    }

    pub(crate) fn lines(&self, ui: &Ui, total_elapsed: Duration, frame: usize) -> Vec<String> {
        let g = ui.glyphs();
        let total = self.steps.len().max(1);
        let done = self.completed.len();
        let bar_width = ui.width.saturating_sub(36).clamp(8, 22);
        let filled = ((done * bar_width) / total).min(bar_width);
        let bar = format!(
            "{}{}",
            std::iter::repeat_n(g.bar_fill, filled).collect::<String>(),
            std::iter::repeat_n(g.bar_empty, bar_width - filled).collect::<String>()
        );
        let header = crate::messages::format(
            "ui.lines.arg0_arg1_elapsed_arg2",
            &[
                ("ARG0", (self.current + 1).to_string()),
                ("ARG1", total.to_string()),
                ("ARG2", elapsed(total_elapsed)),
            ],
        );
        let mut lines = vec![format!(
            "  {}  {}",
            ui.paint(&bar, Tone::Accent),
            ui.paint(
                &shorten(&header, ui.width.saturating_sub(bar_width + 6)),
                Tone::Muted
            ),
        )];
        let window_start = self.current.saturating_sub(2);
        let window_end = (self.current + 3).min(self.steps.len());
        for index in window_start..window_end {
            let failed = self.failed.contains(&index);
            let completed = self.completed.contains(&index);
            let active = index == self.current && !failed && !completed;
            let tag = if failed {
                g.fail
            } else if completed {
                g.ok
            } else if active {
                g.spinner[frame % g.spinner.len()]
            } else {
                g.pending
            };
            let tone = if failed {
                Tone::Bad
            } else if completed {
                Tone::Good
            } else if active {
                Tone::Accent
            } else {
                Tone::Muted
            };
            let timing = self
                .durations
                .get(&index)
                .map(|d| format!(" ({})", short_duration(*d)))
                .unwrap_or_default();
            let row = format!("{tag} {}{timing}", self.steps[index]);
            lines.push(format!(
                "  {}",
                ui.paint(&shorten(&row, ui.width.saturating_sub(2)), tone)
            ));
        }
        if !self.detail.is_empty() {
            let detail = format!("  {} {}", g.branch, self.detail);
            lines.push(format!(
                "  {}",
                ui.paint(&shorten(&detail, ui.width.saturating_sub(2)), Tone::Muted)
            ));
        }
        lines
    }
}

pub struct Progress(bool);

impl Progress {
    pub fn start(steps: Vec<String>) -> Self {
        let ui = Ui::stderr();
        if !SHOW_PROGRESS.load(Ordering::Relaxed) || steps.is_empty() {
            return Self(false);
        }
        stop_progress();
        if !ui.rich {
            *PROGRESS.lock().unwrap_or_else(|e| e.into_inner()) = Some(Running::Plain(steps));
            step(0);
            return Self(true);
        }
        let (sender, receiver) = mpsc::channel();
        let thread = thread::spawn(move || {
            use std::fmt::Write as _;
            use std::io::Write;
            let started = Instant::now();
            let mut view = ProgressView::new(steps);
            let mut frame = 0usize;
            let mut previous_height = 0usize;
            let mut ui = ui;
            ymb_core::terminal::set_cursor_hidden(true);
            {
                let mut stderr = std::io::stderr().lock();
                let _ = write!(stderr, "\x1b[?25l");
                let _ = stderr.flush();
            }
            let mut buffer = String::new();
            loop {
                ui.width = Ui::stderr().width;
                let lines = view.lines(&ui, started.elapsed(), frame);
                buffer.clear();
                if previous_height > 0 {
                    let _ = write!(buffer, "\x1b[{previous_height}A");
                }
                for line in &lines {
                    let _ = writeln!(buffer, "\r{line}\x1b[K");
                }
                let extra = previous_height.saturating_sub(lines.len());
                for _ in 0..extra {
                    buffer.push_str("\r\x1b[K\n");
                }
                if extra > 0 {
                    let _ = write!(buffer, "\x1b[{extra}A");
                }
                {
                    let mut stderr = std::io::stderr().lock();
                    let _ = stderr.write_all(buffer.as_bytes());
                    let _ = stderr.flush();
                }
                previous_height = lines.len();
                frame = frame.wrapping_add(1);

                // Event-driven: wake immediately on any ProgressEvent, tick spinner every ~80ms.
                match receiver.recv_timeout(Duration::from_millis(80)) {
                    Ok(event) => {
                        view.update(event);
                        while let Ok(more) = receiver.try_recv() {
                            view.update(more);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => (),
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            buffer.clear();
            for _ in 0..previous_height {
                buffer.push_str("\x1b[1A\r\x1b[2K");
            }
            buffer.push_str("\x1b[?25h");
            {
                let mut stderr = std::io::stderr().lock();
                let _ = stderr.write_all(buffer.as_bytes());
                let _ = stderr.flush();
            }
            ymb_core::terminal::set_cursor_hidden(false);
        });
        *PROGRESS.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(Running::Animated { sender, thread });
        Self(true)
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        if self.0 {
            stop_progress();
        }
    }
}

pub fn stop_progress() {
    let running = PROGRESS.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(Running::Animated { sender, thread }) = running {
        drop(sender);
        let _ = thread.join();
    }
}

pub fn phase(message: String) {
    let trimmed = message.trim().to_owned();
    if progress_event(ProgressEvent::Detail(trimmed.clone())) {
        return;
    }
    if !SHOW_PROGRESS.load(Ordering::Relaxed) {
        return;
    }
    eprintln!("  {}", Ui::stderr().paint(&trimmed, Tone::Muted));
}

pub fn step(index: usize) {
    progress_event(ProgressEvent::Step(index));
}

pub fn extend_steps(steps: Vec<String>) {
    progress_event(ProgressEvent::Extend(steps));
}

pub fn failed_step(index: usize) {
    progress_event(ProgressEvent::Failed(index));
}

fn progress_event(event: ProgressEvent) -> bool {
    let mut running = PROGRESS.lock().unwrap_or_else(|e| e.into_inner());
    match running.as_mut() {
        Some(Running::Animated { sender, .. }) => sender.send(event).is_ok(),
        Some(Running::Plain(steps)) => {
            let message = match event {
                ProgressEvent::Step(index) => steps
                    .get(index)
                    .map(|label| format!("[{}/{}] {label}", index + 1, steps.len())),
                ProgressEvent::Extend(more) => {
                    steps.extend(more);
                    None
                }
                ProgressEvent::Failed(index) => {
                    steps.get(index).map(|label| format!("[!] {label}"))
                }
                ProgressEvent::Detail(detail) => Some(detail),
            };
            if let Some(message) = message {
                eprintln!("  {}", Ui::stderr().paint(&message, Tone::Muted));
            }
            true
        }
        None => false,
    }
}
