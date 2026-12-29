/*
 * Copyright (C) 2017 Tkno
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

use chrono::prelude::Local;
use log::*;
use std::collections::VecDeque;
use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

static LOGGER: SimpleLogger = SimpleLogger;
static VERBOSE: AtomicBool = AtomicBool::new(false);
static STATUS_STATE: Mutex<StatusState> = Mutex::new(StatusState::new());

const STATUS_LINES: usize = 6;
const MAX_EVENT_LINES: usize = 8;
const MAX_EVENT_CHARS: usize = 78;
const SEPARATOR: &str = "--------------------------------------------------------------------";

struct StatusState {
    enabled: bool,
    cursor_hidden: bool,
    active_rows: usize,
    last_lines: Option<[String; STATUS_LINES]>,
    events: VecDeque<String>,
}

impl StatusState {
    const fn new() -> Self {
        Self {
            enabled: false,
            cursor_hidden: false,
            active_rows: 0,
            last_lines: None,
            events: VecDeque::new(),
        }
    }

    fn append_block(buf: &mut String, lines: &[String; STATUS_LINES]) {
        for line in lines {
            buf.push_str(line);
            buf.push_str("\x1b[K\n");
        }
    }

    fn append_events_section(buf: &mut String, events: &VecDeque<String>) {
        if events.is_empty() {
            return;
        }
        buf.push_str(SEPARATOR);
        buf.push_str("\x1b[K\n");
        for ev in events {
            buf.push_str(ev);
            buf.push_str("\x1b[K\n");
        }
    }

    fn sanitize_event_line(raw: &str) -> String {
        let single = raw.replace(['\r', '\n'], " ");
        if single.chars().count() <= MAX_EVENT_CHARS {
            single
        } else {
            let mut out: String = single.chars().take(MAX_EVENT_CHARS - 3).collect();
            out.push_str("...");
            out
        }
    }

    fn build_diff_update(
        active_rows: usize,
        prev: &[String; STATUS_LINES],
        next: &[String; STATUS_LINES],
    ) -> Option<String> {
        let mut buf = String::new();
        let mut cur_row = active_rows;
        let mut changed = false;
        for i in 0..next.len() {
            if prev[i] != next[i] {
                changed = true;
                if i < cur_row {
                    buf.push_str(&format!("\x1b[{}A", cur_row - i));
                } else if i > cur_row {
                    buf.push_str(&format!("\x1b[{}B", i - cur_row));
                }
                if prev[i].is_ascii() && next[i].is_ascii() {
                    let prev_b = prev[i].as_bytes();
                    let next_b = next[i].as_bytes();
                    let prefix = prev_b
                        .iter()
                        .zip(next_b.iter())
                        .take_while(|(a, b)| a == b)
                        .count();
                    // Jump straight to the first changed column (1-indexed) so unchanged text is untouched.
                    buf.push_str(&format!("\x1b[{}G", prefix + 1));
                    buf.push_str(&next[i][prefix..]);
                    if next_b.len() < prev_b.len() {
                        buf.push_str("\x1b[K");
                    }
                } else {
                    buf.push('\r');
                    buf.push_str(&next[i]);
                    buf.push_str("\x1b[K");
                }
                cur_row = i;
            }
        }
        if !changed {
            return None;
        }
        if cur_row < active_rows {
            buf.push_str(&format!("\x1b[{}B\r", active_rows - cur_row));
        }
        Some(buf)
    }
}

#[cfg(windows)]
fn enable_vt_mode() -> bool {
    const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
    const INVALID_HANDLE_VALUE: isize = -1;

    extern "system" {
        fn GetStdHandle(n_std_handle: u32) -> isize;
        fn GetConsoleMode(h_console_handle: isize, lp_mode: *mut u32) -> i32;
        fn SetConsoleMode(h_console_handle: isize, dw_mode: u32) -> i32;
    }

    unsafe {
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        if handle == 0 || handle == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut mode: u32 = 0;
        if GetConsoleMode(handle, &mut mode) == 0 {
            return false;
        }
        if (mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0 {
            return true;
        }
        SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}

#[cfg(not(windows))]
fn enable_vt_mode() -> bool {
    true
}

pub struct SimpleLogger;

impl Log for SimpleLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        let threshold = if VERBOSE.load(Ordering::Relaxed) {
            LevelFilter::Debug
        } else {
            LevelFilter::Info
        };
        metadata.level() <= threshold
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let date = Local::now();
        let formatted_date = date.format("%H:%M:%S");
        let full_date = date.format("%Y-%m-%d %H:%M:%S%.3f");
        let mut state = match STATUS_STATE.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if state.enabled {
            // In live pinned mode, INFO lifecycle states update Status: in place (no scrolling lines).
            if record.level() > Level::Warn {
                return;
            }
            let event_msg = StatusState::sanitize_event_line(&format!(
                "{} {} {}: {}",
                formatted_date,
                record.level(),
                record.target(),
                record.args()
            ));
            state.events.push_back(event_msg);
            while state.events.len() > MAX_EVENT_LINES {
                state.events.pop_front();
            }
            // Only redraw below the 4 pinned status lines if they are already on screen.
            if state.active_rows >= STATUS_LINES {
                let mut buf = String::new();
                let up = state.active_rows - STATUS_LINES;
                if up > 0 {
                    buf.push_str(&format!("\x1b[{}A\r", up));
                }
                StatusState::append_events_section(&mut buf, &state.events);
                let stdout_handle = io::stdout();
                let mut stdout = stdout_handle.lock();
                let _ = stdout.write_all(buf.as_bytes());
                let _ = stdout.flush();
                state.active_rows = STATUS_LINES + 1 + state.events.len();
            }
            return;
        }

        let msg = format!(
            "{} {} {}: {}",
            full_date,
            record.level(),
            record.target(),
            record.args()
        );
        if record.level() == Level::Error {
            let _ = writeln!(io::stderr(), "{}", msg);
        } else {
            let _ = writeln!(io::stdout(), "{}", msg);
        }
    }

    fn flush(&self) {
        let _ = io::stdout().flush();
        let _ = io::stderr().flush();
    }
}

pub fn init(verbose: bool) -> Result<(), SetLoggerError> {
    VERBOSE.store(verbose, Ordering::Relaxed);
    let threshold = if verbose {
        LevelFilter::Debug
    } else {
        LevelFilter::Info
    };
    set_max_level(threshold);
    set_logger(&LOGGER)
}

pub fn is_verbose() -> bool {
    VERBOSE.load(Ordering::Relaxed)
}

pub fn enable_status_display() -> bool {
    if is_verbose() || !io::stdout().is_terminal() || !enable_vt_mode() {
        return false;
    }
    let mut state = match STATUS_STATE.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if state.enabled {
        return true;
    }
    state.enabled = true;
    if !state.cursor_hidden {
        let mut stdout = io::stdout();
        let _ = stdout.write_all(b"\x1b[?25l");
        let _ = stdout.flush();
        state.cursor_hidden = true;
    }
    true
}

pub fn update_status(lines: [String; STATUS_LINES]) {
    let mut state = match STATUS_STATE.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if !state.enabled {
        return;
    }
    let stdout_handle = io::stdout();
    let mut stdout = stdout_handle.lock();
    if state.active_rows >= STATUS_LINES {
        if let Some(ref prev) = state.last_lines {
            if let Some(diff) = StatusState::build_diff_update(state.active_rows, prev, &lines) {
                let _ = stdout.write_all(diff.as_bytes());
                let _ = stdout.flush();
            }
            state.last_lines = Some(lines);
            return;
        }
    }
    let mut buf = String::new();
    StatusState::append_block(&mut buf, &lines);
    StatusState::append_events_section(&mut buf, &state.events);
    let _ = stdout.write_all(buf.as_bytes());
    let _ = stdout.flush();
    state.active_rows = STATUS_LINES
        + if state.events.is_empty() {
            0
        } else {
            1 + state.events.len()
        };
    state.last_lines = Some(lines);
}

pub fn finish_status() {
    let mut state = match STATUS_STATE.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if state.cursor_hidden {
        let mut stdout = io::stdout();
        let _ = stdout.write_all(b"\x1b[?25h");
        let _ = stdout.flush();
        state.cursor_hidden = false;
    }
    state.enabled = false;
    state.active_rows = 0;
    state.last_lines = None;
    state.events.clear();
}

#[cfg(test)]
mod tests {
    use super::StatusState;

    #[test]
    fn diff_update_skips_unchanged_lines_and_restores_row() {
        let prev = [
            "ARUT v0.1.0-beta".into(),
            "Device: R9HN604R2VJ".into(),
            "Status: Connected".into(),
            "Uptime: 00:00:10 | Port: 26074 | TCP: 1, UDP: 0".into(),
            "Download: 1.0 MB (100 packets) - 0.0 Mbps".into(),
            "Upload: 0.5 MB (50 packets) - 0.0 Mbps".into(),
        ];
        // Identical snapshot produces no terminal output at all
        assert!(StatusState::build_diff_update(6, &prev, &prev).is_none());

        let mut next = prev.clone();
        next[3] = "Uptime: 00:00:11 | Port: 26074 | TCP: 1, UDP: 0".into();
        next[4] = "Download: 2.3 MB (180 packets) - 10.0 Mbps".into();
        let diff = StatusState::build_diff_update(6, &prev, &next).unwrap();
        assert!(!diff.contains("\x1b[J"));
        assert!(!diff.contains("ARUT v0.1.0-beta"));
        assert!(!diff.contains("Device:"));
        assert!(!diff.contains("Status:"));
        assert!(!diff.contains("Upload:"));
        assert!(diff.starts_with("\x1b[3A\x1b[16G1"));
        assert!(diff.ends_with("\x1b[2B\r"));

        // With separator + 2 events below (active_rows = 9), cursor jumps up 6 rows for line 3 and returns 5 rows.
        let diff_with_events = StatusState::build_diff_update(9, &prev, &next).unwrap();
        assert!(diff_with_events.starts_with("\x1b[6A\x1b[16G1"));
        assert!(diff_with_events.ends_with("\x1b[5B\r"));
    }

    #[test]
    fn sanitize_event_line_flattens_and_truncates() {
        let long = "a\nb".repeat(40);
        let cleaned = StatusState::sanitize_event_line(&long);
        assert!(!cleaned.contains('\n'));
        assert!(cleaned.chars().count() <= 78);
        assert!(cleaned.ends_with("..."));
    }
}
