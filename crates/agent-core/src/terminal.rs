//! The workspace terminal: a shell spawned over a PTY rooted at the workspace
//! (the process working directory), with input forwarded from
//! [`protocol::Request::TerminalInput`] and output folded through [`Screen`] —
//! a small VT model that turns raw PTY bytes into rendered rows — before each
//! batch leaves as a `TerminalOutput` event.
//!
//! The shell starts lazily on the first line of input, announced by
//! `TerminalStarted`. A reader thread feeds every PTY read into a [`Screen`] and
//! hands the rendered rows back on the event channel; after the read ends (the
//! shell closed its side) it reports the exit code as `TerminalEvent::Exited`.

use std::io::{Read, Write};
use std::sync::mpsc;
use std::thread;

use portable_pty::{native_pty_system, CommandBuilder, PtySize};

/// The terminal window every shell starts at.
pub const SCREEN_ROWS: u16 = 24;
pub const SCREEN_COLS: u16 = 80;

pub enum TerminalEvent {
    Input(String),
    Output(String),
    Exited(i32),
    StdinClosed,
}

/// Keep keystrokes and PTY output independent of synchronous model and tool calls.
/// Terminal data is live only and never becomes part of the model's history.
pub fn worker() -> (mpsc::Sender<TerminalEvent>, thread::JoinHandle<()>) {
    use protocol::Event;
    let (tx, rx) = mpsc::channel();
    let events = tx.clone();
    let handle = thread::spawn(move || {
        let mut terminal = None;
        let mut closed = false;
        let emit = |event| crate::write_live_event(&mut std::io::stdout().lock(), &event);
        while let Ok(message) = rx.recv() {
            match message {
                TerminalEvent::Input(text) => {
                    if terminal.is_none() {
                        match spawn(events.clone()) {
                            Ok(shell) => {
                                terminal = Some(shell);
                                emit(Event::TerminalStarted);
                            }
                            Err(err) => {
                                emit(Event::TerminalOutput { text: err.to_string() });
                                emit(Event::TerminalExited { code: -1 });
                                continue;
                            }
                        }
                    }
                    if let Some(shell) = &mut terminal {
                        if let Err(err) = shell.send_input(&text) {
                            eprintln!("terminal input: {err}");
                        }
                    }
                }
                TerminalEvent::Output(text) => {
                    if !emit(Event::TerminalOutput { text }) { break; }
                }
                TerminalEvent::Exited(code) => {
                    terminal = None;
                    emit(Event::TerminalExited { code });
                }
                TerminalEvent::StdinClosed => closed = true,
            }
            if closed && terminal.is_none() { break; }
        }
    });
    (tx, handle)
}

/// A running shell over a PTY rooted at the workspace. The writer stays with the
/// request loop; the child and reader live on the reader thread, which ends when
/// the shell exits.
pub struct Terminal {
    writer: Box<dyn Write + Send>,
    #[allow(dead_code)]
    shell: String,
}

impl Terminal {
    /// Write one line of typed text (newline included) to the shell's stdin.
    pub fn send_input(&mut self, text: &str) -> std::io::Result<()> {
        self.writer.write_all(text.as_bytes())?;
        self.writer.flush()
    }

    /// The shell program this terminal runs.
    #[allow(dead_code)]
    pub fn shell(&self) -> &str {
        &self.shell
    }
}

/// Spawn the workspace's shell over a fresh PTY: `$SHELL` when set and usable,
/// `/bin/sh` otherwise. Its working directory is the process working directory —
/// the workspace root — and every read it makes is reported on `events` as a
/// rendered [`TerminalEvent::Output`]; the shell's exit follows as
/// [`TerminalEvent::Exited`].
pub fn spawn(events: mpsc::Sender<TerminalEvent>) -> std::io::Result<Terminal> {
    let shell = std::env::var("SHELL").ok().filter(|value| !value.trim().is_empty()).unwrap_or_else(|| "/bin/sh".to_string());

    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize { rows: SCREEN_ROWS, cols: SCREEN_COLS, pixel_width: 0, pixel_height: 0 })
        .map_err(|err| std::io::Error::other(err.to_string()))?;

    let mut command = CommandBuilder::new(&shell);
    if let Ok(root) = std::env::current_dir() {
        command.cwd(root);
    }
    let mut child = pair.slave.spawn_command(command).map_err(|err| std::io::Error::other(err.to_string()))?;
    // The child owns the only slave handle it needs; dropping this one lets the
    // master see EOF once the shell exits.
    drop(pair.slave);

    let mut reader = pair.master.try_clone_reader().map_err(|err| std::io::Error::other(err.to_string()))?;
    let writer = pair.master.take_writer().map_err(|err| std::io::Error::other(err.to_string()))?;

    thread::spawn(move || {
        let mut screen = Screen::new(SCREEN_ROWS as usize, SCREEN_COLS as usize);
        let mut buffer = [0u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    screen.feed(&buffer[..count]);
                    if events.send(TerminalEvent::Output(screen.interactive())).is_err() {
                        return;
                    }
                }
            }
        }

        let code = match child.wait() {
            Ok(status) => status.exit_code() as i32,
            Err(_) => -1,
        };
        let _ = events.send(TerminalEvent::Exited(code));
    });

    Ok(Terminal { writer, shell })
}

/// A terminal screen model: raw PTY bytes in, rendered rows out. It tracks the
/// cursor, wraps and scrolls at the window edges (keeping a scrollback of the
/// lines it pushed off the top), and swaps in a blank buffer for the alternate
/// screen (`CSI ? 1049 h/l`), restoring the main screen when it ends. SGR colors
/// and other cosmetic sequences are consumed but not rendered; scroll regions are
/// limited to the whole window. Bytes that arrive mid-sequence are held until the
/// rest arrives, so chunked PTY reads never cut a sequence in half.
pub struct Screen {
    rows: usize,
    cols: usize,
    /// The visible screen, one string per row, oldest row first.
    lines: Vec<String>,
    /// Lines scrolled off the top, oldest first.
    scrollback: Vec<String>,
    cursor_row: usize,
    cursor_col: usize,
    /// True while the alternate screen buffer is active.
    alt: bool,
    /// The main screen's rows, parked while the alternate screen runs.
    main_buffer: Vec<String>,
    /// Bytes held back mid-sequence across feeds.
    pending: Vec<u8>,
    state: State,
    /// CSI parameter text accumulated before the final byte.
    params: String,
    saved_row: usize,
    saved_col: usize,
}

#[derive(PartialEq)]
enum State {
    /// Ordinary text and control bytes.
    Text,
    /// After `ESC`, waiting for the sequence's next byte.
    Esc,
    /// Inside `ESC [ ...`, accumulating parameters until the final byte.
    Csi,
    /// Inside an OSC (`ESC ]`), skipping until BEL or `ESC \`.
    Osk,
    /// After `ESC ] ... ESC`, waiting for the string terminator.
    OskEsc,
}

impl Screen {
    /// A blank screen of `rows` x `cols` characters.
    pub fn new(rows: usize, cols: usize) -> Self {
        Screen {
            rows: rows.max(1),
            cols: cols.max(1),
            lines: vec![String::new(); rows.max(1)],
            scrollback: Vec::new(),
            cursor_row: 0,
            cursor_col: 0,
            alt: false,
            main_buffer: Vec::new(),
            pending: Vec::new(),
            state: State::Text,
            params: String::new(),
            saved_row: 0,
            saved_col: 0,
        }
    }

    /// Fold one batch of raw PTY bytes into the screen.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);

        let mut index = 0;
        while index < self.pending.len() {
            let byte = self.pending[index];

            match self.state {
                State::Text => {
                    if byte == 0x1b {
                        self.state = State::Esc;
                        index += 1;
                        continue;
                    }
                    if byte < 0x20 {
                        self.control(byte);
                        index += 1;
                        continue;
                    }
                    // A printable character: wait until its UTF-8 bytes all arrive.
                    match std::str::from_utf8(&self.pending[index..]) {
                        Ok(text) => {
                            let ch = match text.chars().next() {
                                Some(ch) => ch,
                                None => break,
                            };
                            self.put_char(ch);
                            index += ch.len_utf8();
                        }
                        Err(err) if err.error_len().is_none() => break, // incomplete: wait for more bytes
                        Err(_) => index += 1,                           // invalid byte: drop it
                    }
                }
                State::Esc => {
                    match byte {
                        b'[' => {
                            self.state = State::Csi;
                            self.params.clear();
                            index += 1;
                            continue;
                        }
                        b']' => {
                            self.state = State::Osk;
                            index += 1;
                            continue;
                        }
                        b'7' => {
                            self.saved_row = self.cursor_row;
                            self.saved_col = self.cursor_col;
                        }
                        b'8' => self.move_cursor(self.saved_row, self.saved_col),
                        b'D' => self.line_feed(),
                        b'E' => {
                            self.cursor_col = 0;
                            self.line_feed();
                        }
                        b'M' => self.reverse_index(),
                        b'c' => self.reset(),
                        // Any other private escape is consumed without effect.
                        _ => {}
                    }
                    self.state = State::Text;
                    index += 1;
                }
                State::Csi => {
                    if (0x30..=0x3f).contains(&byte) {
                        // Parameter and intermediate bytes (digits, `;`, and the
                        // private markers `<=>?`).
                        self.params.push(byte as char);
                        index += 1;
                        continue;
                    }
                    if (0x40..=0x7e).contains(&byte) {
                        self.csi_final(byte);
                        self.state = State::Text;
                        index += 1;
                        continue;
                    }
                    // Anything else invalidates the sequence.
                    self.state = State::Text;
                }
                State::Osk => {
                    if byte == 0x07 {
                        self.state = State::Text;
                    } else if byte == 0x1b {
                        self.state = State::OskEsc;
                    }
                    index += 1;
                }
                State::OskEsc => {
                    if byte == b'\\' {
                        // `ESC \` ends the string.
                        self.state = State::Text;
                        index += 1;
                    } else {
                        // The escape opened a new sequence: reprocess this byte.
                        self.state = State::Esc;
                    }
                }
            }
        }

        self.pending.drain(..index);
    }

    fn interactive(&self) -> String {
        let mut rows = self.lines.clone();
        let row = &mut rows[self.cursor_row];
        let len = row.chars().count();
        if self.cursor_col > len { row.push_str(&" ".repeat(self.cursor_col - len)); }
        let offset = row.char_indices().nth(self.cursor_col).map_or(row.len(), |(i, _)| i);
        row.insert(offset, '▏');
        let start = if self.alt { self.scrollback.len() } else { self.scrollback.len().saturating_sub(500) };
        self.scrollback[start..].iter().chain(rows.iter()).map(String::as_str).collect::<Vec<_>>().join("\n").trim_end().into()
    }

    #[cfg(test)]
    /// The screen as text: every row right-trimmed, trailing blank rows dropped,
    /// rows joined oldest first.
    pub fn render(&self) -> String {
        let mut rendered: Vec<String> = self.lines.iter().map(|line| line.trim_end().to_string()).collect();
        while rendered.last().is_some_and(|line| line.is_empty()) {
            rendered.pop();
        }
        rendered.join("\n")
    }

    /// The rows currently visible, oldest first.
    #[allow(dead_code)]
    pub fn rows(&self) -> &[String] {
        &self.lines
    }

    /// The lines scrolled off the top, oldest first.
    #[allow(dead_code)]
    pub fn scrollback(&self) -> &[String] {
        &self.scrollback
    }

    /// The cursor position as (row, column), zero-based.
    #[allow(dead_code)]
    pub fn cursor(&self) -> (usize, usize) {
        (self.cursor_row, self.cursor_col)
    }

    fn control(&mut self, byte: u8) {
        match byte {
            b'\n' => self.line_feed(),
            b'\r' => self.cursor_col = 0,
            0x08 => self.cursor_col = self.cursor_col.saturating_sub(1),
            0x09 => {
                // Tab to the next multiple of eight columns.
                self.cursor_col = ((self.cursor_col / 8 + 1) * 8).min(self.cols - 1);
            }
            // BEL and the remaining control bytes carry nothing to render.
            _ => {}
        }
    }

    fn put_char(&mut self, ch: char) {
        if self.cursor_col >= self.cols {
            // Wrap onto the next row, scrolling if the window is full.
            self.cursor_col = 0;
            self.line_feed();
        }

        // Overwrite in place when the cursor sits inside the row's text.
        let row = &mut self.lines[self.cursor_row];
        let mut chars: Vec<char> = row.chars().collect();
        while chars.len() <= self.cursor_col {
            chars.push(' ');
        }
        chars[self.cursor_col] = ch;
        *row = chars.into_iter().collect();
        self.cursor_col += 1;
    }

    /// Move the cursor down one row, scrolling the window when it runs past the
    /// bottom edge.
    fn line_feed(&mut self) {
        if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        } else {
            // The window is full: the top line scrolls into the scrollback.
            if !self.alt {
                if self.scrollback.len() >= 1000 { self.scrollback.drain(..500); }
                self.scrollback.push(std::mem::take(&mut self.lines[0]));
            }
            self.lines.rotate_left(1);
            self.lines[self.rows - 1] = String::new();
        }
    }

    /// Reverse index: scroll the window up when the cursor is on its top row,
    /// otherwise move up one row.
    fn reverse_index(&mut self) {
        if self.cursor_row == 0 {
            self.lines.remove(0);
            self.lines.push(String::new());
        } else {
            self.cursor_row -= 1;
        }
    }

    fn move_cursor(&mut self, row: usize, col: usize) {
        self.cursor_row = row.min(self.rows - 1);
        self.cursor_col = col.min(self.cols - 1);
    }

    fn reset(&mut self) {
        self.lines = vec![String::new(); self.rows];
        self.cursor_row = 0;
        self.cursor_col = 0;
        self.scrollback.clear();
    }

    /// Dispatch one completed CSI sequence: `final` is the sequence's last byte
    /// and `params` its accumulated parameter text.
    fn csi_final(&mut self, last: u8) {
        let args: Vec<&str> = self.params.split(';').collect();
        let number = |index: usize, default: usize| -> usize {
            args.get(index).and_then(|value| value.parse::<usize>().ok()).unwrap_or(default)
        };

        match last {
            b'm' => {} // SGR: colors are consumed, not rendered.
            b'H' | b'f' => self.move_cursor(number(0, 1).saturating_sub(1), number(1, 1).saturating_sub(1)),
            b'A' => self.cursor_row = self.cursor_row.saturating_sub(number(0, 1)),
            b'B' => self.cursor_row = (self.cursor_row + number(0, 1)).min(self.rows - 1),
            b'C' => self.cursor_col = (self.cursor_col + number(0, 1)).min(self.cols - 1),
            b'D' => self.cursor_col = self.cursor_col.saturating_sub(number(0, 1)),
            b'G' => self.cursor_col = number(0, 1).saturating_sub(1).min(self.cols - 1),
            b'K' => self.erase_line(number(0, 0)),
            b'J' => self.erase_display(number(0, 0)),
            b'r' => {} // Scroll regions stay limited to the whole window.
            // Private modes: 1049 swaps in the alternate screen buffer.
            _ if self.params.starts_with('?') => match last {
                b'h' if self.params.contains("1049") && !self.alt => {
                    self.main_buffer = std::mem::take(&mut self.lines);
                    self.lines = vec![String::new(); self.rows];
                    self.alt = true;
                    self.cursor_row = 0;
                    self.cursor_col = 0;
                }
                b'l' if self.params.contains("1049") && self.alt => {
                    // The parked main buffer moves back into place.
                    self.lines = std::mem::take(&mut self.main_buffer);
                    if self.lines.len() < self.rows {
                        self.lines.resize(self.rows, String::new());
                    }
                    self.alt = false;
                }
                // Cursor visibility and every other private mode: consumed.
                _ => {}
            },
            _ => {}
        }
    }

    fn erase_line(&mut self, mode: usize) {
        let row = std::mem::take(&mut self.lines[self.cursor_row]);
        let chars: Vec<char> = row.chars().collect();
        let start = self.cursor_col.min(chars.len());
        self.lines[self.cursor_row] = match mode {
            // From the cursor to the end of the row.
            0 => chars[..start].iter().collect(),
            // From the start of the row through the cursor, inclusive.
            1 => {
                let mut cleared: Vec<char> = std::iter::repeat_n(' ', start + 1).collect();
                cleared.extend_from_slice(&chars[(start + 1).min(chars.len())..]);
                cleared.into_iter().collect()
            }
            // The whole row.
            _ => String::new(),
        };
    }

    fn erase_display(&mut self, mode: usize) {
        match mode {
            0 => {
                self.erase_line(0);
                for row in self.cursor_row + 1..self.rows {
                    self.lines[row] = String::new();
                }
            }
            1 => {
                for row in 0..self.cursor_row {
                    self.lines[row] = String::new();
                }
                self.erase_line(1);
            }
            _ => {
                self.lines = vec![String::new(); self.rows];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_lands_on_rows_and_scrolls() {
        let mut screen = Screen::new(2, 4);
        screen.feed(b"ab\r\ncd\r\nef");
        assert_eq!(screen.render(), "cd\nef");
        assert_eq!(screen.scrollback(), ["ab"]);
        assert_eq!(screen.cursor(), (1, 2));
    }

    #[test]
    fn wrapping_at_the_edge_scrolls_the_window() {
        let mut screen = Screen::new(1, 3);
        screen.feed(b"abcdef");
        assert_eq!(screen.render(), "def");
        assert_eq!(screen.scrollback(), ["abc"]);
    }

    #[test]
    fn carriage_return_overwrites_the_line() {
        let mut screen = Screen::new(2, 10);
        screen.feed(b"hello\rworld");
        assert_eq!(screen.render(), "world");
    }

    #[test]
    fn cursor_placement_moves_the_write_point() {
        let mut screen = Screen::new(3, 10);
        screen.feed(b"\x1b[2;3H");
        screen.feed(b"x");
        assert_eq!(screen.cursor(), (1, 3));
        assert_eq!(screen.rows()[1], "  x");
    }

    #[test]
    fn erase_sequences_clear_rows() {
        let mut screen = Screen::new(2, 10);
        screen.feed(b"abcdef\x1b[3G\x1b[K");
        assert_eq!(screen.render(), "ab");

        let mut screen = Screen::new(2, 10);
        screen.feed(b"one\ntwo\x1b[2J");
        assert_eq!(screen.render(), "");
    }

    #[test]
    fn alternate_screen_parks_the_main_buffer() {
        let mut screen = Screen::new(2, 10);
        screen.feed(b"main");
        screen.feed(b"\x1b[?1049h");
        assert_eq!(screen.render(), "");
        screen.feed(b"alt");
        assert_eq!(screen.render(), "alt");
        screen.feed(b"\x1b[?1049l");
        assert_eq!(screen.render(), "main");
    }

    #[test]
    fn a_split_sequence_waits_for_the_rest() {
        let mut screen = Screen::new(2, 10);
        screen.feed(b"\x1b[");
        screen.feed(b"2;3Hz");
        assert_eq!(screen.cursor(), (1, 3));
        assert_eq!(screen.rows()[1], "  z");
    }
}
