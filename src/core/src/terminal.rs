#[cfg(windows)]
mod win {
    use std::sync::{
        Mutex, Once,
        atomic::{AtomicBool, Ordering},
    };
    use windows_sys::Win32::System::Console::*;

    const UTF8_CP: u32 = 65001;
    const VK_RETURN: u16 = 0x0D;

    static QUIET: Mutex<Option<(u32, usize)>> = Mutex::new(None);
    static CTRL_INSTALLED: Once = Once::new();
    static CURSOR_HIDDEN: AtomicBool = AtomicBool::new(false);

    pub fn set_cursor_hidden(hidden: bool) {
        CURSOR_HIDDEN.store(hidden, Ordering::Relaxed);
    }

    fn install_ctrl_handler() {
        CTRL_INSTALLED.call_once(|| unsafe {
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

    pub struct ConsoleInput;

    impl ConsoleInput {
        pub fn quiet() -> Option<Self> {
            install_ctrl_handler();
            let mut guard = QUIET.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, count)) = guard.as_mut() {
                *count += 1;
                return Some(Self);
            }
            // Only a real console is changed; the original mode is restored by Drop or Ctrl+C.
            unsafe {
                let input = GetStdHandle(STD_INPUT_HANDLE);
                let mut mode = 0;
                if GetConsoleMode(input, &mut mode) == 0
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

    impl Drop for ConsoleInput {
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

    pub fn wait_for_enter() -> Option<crate::Result<()>> {
        let _mode = ConsoleInput::quiet()?;
        loop {
            let mut event = INPUT_RECORD::default();
            let mut count = 0;
            // Read one checked console event; non-Enter keys are discarded without echo.
            unsafe {
                if ReadConsoleInputW(GetStdHandle(STD_INPUT_HANDLE), &mut event, 1, &mut count) == 0
                {
                    return Some(Err(crate::Diagnostic::io(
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

    pub fn enable_ansi() {
        install_ctrl_handler();
        // Redirected streams do not have console modes.
        unsafe {
            let _ = SetConsoleOutputCP(UTF8_CP);
            for stream in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                let handle = GetStdHandle(stream);
                let mut mode = 0;
                if GetConsoleMode(handle, &mut mode) != 0 {
                    SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
                }
            }
        }
    }

    pub fn ensure_minimum_size(min_cols: u16, min_rows: u16) {
        unsafe {
            let handle = GetStdHandle(STD_ERROR_HANDLE);
            let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
            if GetConsoleScreenBufferInfo(handle, &mut info) == 0 {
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
            let _ = SetConsoleWindowInfo(handle, 1, &rect);
        }
    }
}

pub fn set_cursor_hidden(hidden: bool) {
    #[cfg(windows)]
    win::set_cursor_hidden(hidden);
    #[cfg(not(windows))]
    let _ = hidden;
}

pub struct InputBlock {
    #[cfg(windows)]
    running: Option<(
        std::sync::mpsc::Sender<()>,
        std::thread::JoinHandle<()>,
        win::ConsoleInput,
    )>,
}

impl InputBlock {
    pub fn new(enabled: bool) -> Self {
        #[cfg(windows)]
        {
            let running = if enabled {
                win::ConsoleInput::quiet().map(|mode| {
                    let (sender, receiver) = std::sync::mpsc::channel();
                    let thread = std::thread::spawn(move || {
                        while receiver
                            .recv_timeout(std::time::Duration::from_millis(200))
                            .is_err_and(|e| e == std::sync::mpsc::RecvTimeoutError::Timeout)
                        {
                            win::ConsoleInput::discard();
                        }
                    });
                    (sender, thread, mode)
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
        if let Some((sender, thread, mode)) = self.running.take() {
            drop(sender);
            let _ = thread.join();
            drop(mode);
        }
    }
}

pub fn wait_for_enter() -> crate::Result<()> {
    #[cfg(windows)]
    if let Some(result) = win::wait_for_enter() {
        return result;
    }
    let mut input = String::new();
    std::io::stdin()
        .read_line(&mut input)
        .map(|_| ())
        .map_err(|e| crate::Diagnostic::io(std::path::Path::new("stdin"), e))
}

pub fn enable_ansi() {
    #[cfg(windows)]
    win::enable_ansi();
}

pub fn ensure_minimum_size(min_cols: u16, min_rows: u16) {
    #[cfg(windows)]
    win::ensure_minimum_size(min_cols, min_rows);
    #[cfg(not(windows))]
    let _ = (min_cols, min_rows);
}

pub fn clear_screen() {
    use std::io::Write;
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(b"\x1b[0m\x1b[3J\x1b[2J\x1b[H");
    let _ = err.flush();
}
