//! Turns raw terminal output into plain lines. Escape sequences are removed; the ones that move the
//! cursor back or erase a line tell us that a line is a redraw.

/// Longer lines are not progress output. They are ignored up to their end.
const MAX_LINE_BYTES: usize = 4096;
const MAX_SEQUENCE_BYTES: usize = 4096;
/// Enough for `9;4;1;100` and cursor movements.
const KEPT_SEQUENCE_BYTES: usize = 32;
const MAX_REDRAWN_LINES: u32 = 500;
/// An unfinished line is read again only after enough new bytes, so the total work stays
/// proportional to the output. Whatever is skipped is read at the next pause or line end.
const MAX_REREAD_PER_BYTE: usize = 8;

#[derive(Debug, PartialEq, Eq)]
pub enum Item<'a> {
    Line {
        text: &'a str,
        /// The line overwrites an earlier one, or was overwritten.
        refreshed: bool,
        /// False when more text can still follow on the same line.
        complete: bool,
    },
    /// `OSC 9;4`: the percentage a program shows on the taskbar button.
    Taskbar(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    /// `ESC ( B` and similar: waits for the final byte.
    EscapeIntermediate,
    Csi,
    Osc,
    /// DCS, SOS, PM and APC strings.
    IgnoredString,
    /// ESC inside a string: a backslash ends it.
    StringEscape,
}

#[derive(Debug)]
pub struct Assembler {
    line: Vec<u8>,
    /// The current line is too long or has lost bytes.
    skip: bool,
    refreshed: bool,
    /// A carriage return whose meaning depends on the next byte.
    pending_cr: bool,
    /// Lines that are still to be redrawn after the cursor moved up.
    redrawn_lines: u32,
    after_backspace: bool,
    unsettled: bool,
    /// Bytes since the unfinished line was last read.
    fresh_bytes: usize,
    state: State,
    sequence: Vec<u8>,
    sequence_len: usize,
}

impl Default for Assembler {
    fn default() -> Self {
        Self {
            line: Vec::new(),
            skip: false,
            refreshed: false,
            pending_cr: false,
            redrawn_lines: 0,
            after_backspace: false,
            unsettled: false,
            fresh_bytes: 0,
            state: State::Ground,
            sequence: Vec::new(),
            sequence_len: 0,
        }
    }
}

impl Assembler {
    /// Emits every finished line and then the unfinished one, if any.
    pub fn push(&mut self, bytes: &[u8], emit: &mut dyn FnMut(Item<'_>)) {
        for &byte in bytes {
            self.byte(byte, emit);
        }
        self.unsettled = !self.line.is_empty() && !self.skip;
        self.emit_unfinished(self.pending_cr, false, emit);
    }

    /// Call when no output arrived for a moment: the unfinished line is then taken as it is.
    pub fn settle(&mut self, emit: &mut dyn FnMut(Item<'_>)) {
        if std::mem::take(&mut self.unsettled) {
            self.emit_line(true, false, emit);
        }
    }

    pub fn is_unsettled(&self) -> bool {
        self.unsettled
    }

    /// Bytes were lost: what is left of the current line cannot be trusted.
    pub fn gap(&mut self) {
        *self = Self {
            skip: true,
            ..Self::default()
        };
    }

    fn emit_unfinished(
        &mut self,
        complete: bool,
        overwritten: bool,
        emit: &mut dyn FnMut(Item<'_>),
    ) {
        if self.line.len() <= self.fresh_bytes.saturating_mul(MAX_REREAD_PER_BYTE) {
            self.fresh_bytes = 0;
            self.emit_line(complete, overwritten, emit);
        }
    }

    fn emit_line(&self, complete: bool, overwritten: bool, emit: &mut dyn FnMut(Item<'_>)) {
        if !self.line.is_empty() && !self.skip {
            super::spend(self.line.len());
            emit(Item::Line {
                text: &String::from_utf8_lossy(&self.line),
                refreshed: overwritten || self.refreshed || self.redrawn_lines > 0,
                complete,
            });
        }
    }

    fn end_line(&mut self, overwritten: bool, emit: &mut dyn FnMut(Item<'_>)) {
        self.emit_line(true, overwritten, emit);
        self.line.clear();
        self.skip = false;
        self.refreshed = overwritten;
        self.after_backspace = false;
        self.fresh_bytes = 0;
    }

    fn byte(&mut self, byte: u8, emit: &mut dyn FnMut(Item<'_>)) {
        self.fresh_bytes = self.fresh_bytes.saturating_add(1);
        match self.state {
            State::Ground => self.ground(byte, emit),
            State::Escape => match byte {
                b'[' => self.begin(State::Csi),
                b']' => self.begin(State::Osc),
                b'P' | b'X' | b'^' | b'_' => self.begin(State::IgnoredString),
                0x20..=0x2f => self.state = State::EscapeIntermediate,
                b'M' => {
                    self.state = State::Ground;
                    self.cursor_up(1, emit);
                }
                0x1b => {}
                0x00..=0x1f => self.abort(byte, emit),
                _ => self.state = State::Ground,
            },
            State::EscapeIntermediate => match byte {
                0x20..=0x2f => {}
                0x00..=0x1f => self.abort(byte, emit),
                _ => self.state = State::Ground,
            },
            State::Csi => match byte {
                0x40..=0x7e => {
                    self.state = State::Ground;
                    self.control_sequence(byte, emit);
                }
                0x20..=0x3f => self.keep(byte),
                _ => self.abort(byte, emit),
            },
            State::Osc => match byte {
                0x07 => self.end_osc(emit),
                0x1b => {
                    self.end_osc(emit);
                    self.state = State::StringEscape;
                }
                b'\r' | b'\n' => self.abort(byte, emit),
                _ => self.keep(byte),
            },
            State::IgnoredString => match byte {
                0x07 => self.state = State::Ground,
                0x1b => self.state = State::StringEscape,
                b'\r' | b'\n' => self.abort(byte, emit),
                _ => self.keep(byte),
            },
            State::StringEscape => {
                if byte == b'\\' {
                    self.state = State::Ground;
                } else {
                    self.state = State::Escape;
                    self.byte(byte, emit);
                }
            }
        }
    }

    fn begin(&mut self, state: State) {
        self.state = state;
        self.sequence.clear();
        self.sequence_len = 0;
    }

    /// An unterminated sequence must not swallow the rest of the output.
    fn keep(&mut self, byte: u8) {
        self.sequence_len += 1;
        if self.sequence_len > MAX_SEQUENCE_BYTES {
            self.state = State::Ground;
        } else if self.sequence.len() < KEPT_SEQUENCE_BYTES {
            self.sequence.push(byte);
        }
    }

    fn abort(&mut self, byte: u8, emit: &mut dyn FnMut(Item<'_>)) {
        self.state = State::Ground;
        self.ground(byte, emit);
    }

    fn end_osc(&mut self, emit: &mut dyn FnMut(Item<'_>)) {
        self.state = State::Ground;
        if self.sequence_len != self.sequence.len() {
            return;
        }
        let text = String::from_utf8_lossy(&self.sequence);
        // State 1 is normal and 4 is paused. The others have no meaningful value.
        let value = text
            .strip_prefix("9;4;1;")
            .or_else(|| text.strip_prefix("9;4;4;"))
            .and_then(|v| v.trim_end_matches(';').parse::<u8>().ok());
        if let Some(percent) = value.filter(|v| *v <= 100) {
            emit(Item::Taskbar(percent));
        }
    }

    fn control_sequence(&mut self, last: u8, emit: &mut dyn FnMut(Item<'_>)) {
        let parameter = std::str::from_utf8(&self.sequence)
            .ok()
            .and_then(|s| s.split(';').next())
            .and_then(|s| s.parse::<u32>().ok());
        match last {
            b'A' | b'F' => self.cursor_up(parameter.unwrap_or(1).max(1), emit),
            b'B' | b'E' => self.end_line(false, emit),
            b'H' | b'f' => self.end_line(true, emit),
            b'G' if parameter.unwrap_or(1) <= 1 => self.end_line(true, emit),
            b'C' | b'G' => self.append(b' '),
            // Erasing only the rest of the line is common in ordinary colored output.
            b'J' | b'K' if parameter.unwrap_or(0) != 0 => self.end_line(true, emit),
            _ => {}
        }
    }

    fn cursor_up(&mut self, lines: u32, emit: &mut dyn FnMut(Item<'_>)) {
        self.end_line(true, emit);
        self.redrawn_lines = self
            .redrawn_lines
            .saturating_add(lines)
            .min(MAX_REDRAWN_LINES);
    }

    fn ground(&mut self, byte: u8, emit: &mut dyn FnMut(Item<'_>)) {
        if self.pending_cr && byte != b'\r' {
            self.pending_cr = false;
            if byte != b'\n' {
                self.end_line(true, emit);
            }
        }
        match byte {
            b'\n' => {
                self.end_line(false, emit);
                self.redrawn_lines = self.redrawn_lines.saturating_sub(1);
            }
            b'\r' => self.pending_cr = true,
            0x08 => {
                if !self.after_backspace {
                    self.emit_unfinished(true, true, emit);
                    self.after_backspace = true;
                }
                self.refreshed = true;
                // Removes one character, not one byte.
                while let Some(removed) = self.line.pop() {
                    if removed & 0xc0 != 0x80 {
                        break;
                    }
                }
            }
            0x1b => self.state = State::Escape,
            // Two spaces: the gap between table columns stays visible.
            b'\t' => {
                self.append(b' ');
                self.append(b' ');
            }
            0x00..=0x1f | 0x7f => {}
            _ => self.append(byte),
        }
    }

    fn append(&mut self, byte: u8) {
        self.after_backspace = false;
        if self.line.len() < MAX_LINE_BYTES {
            self.line.push(byte);
        } else {
            self.skip = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` with `~` for refreshed and `…` for incomplete lines.
    fn collect(chunks: &[&[u8]]) -> Vec<String> {
        let mut assembler = Assembler::default();
        let mut out = Vec::new();
        for chunk in chunks {
            assembler.push(chunk, &mut |item| {
                out.push(match item {
                    Item::Line {
                        text,
                        refreshed,
                        complete,
                    } => format!(
                        "{}{text}{}",
                        if refreshed { "~" } else { "" },
                        if complete { "" } else { "…" }
                    ),
                    Item::Taskbar(value) => format!("taskbar {value}"),
                });
            });
        }
        out
    }

    #[test]
    fn splits_lines() {
        assert_eq!(collect(&[b"a\nb\r\nc\r\r\n"]), ["a", "b", "c"]);
        assert_eq!(collect(&[b"a\r", b"\nb\n"]), ["a", "a", "b"]);
        assert_eq!(collect(&[b"\r 1%", b"\r 2%"]), ["~ 1%…", "~ 1%", "~ 2%…"]);
        assert_eq!(collect(&[b"1%\r2%\r"]), ["~1%", "~2%"]);
    }

    #[test]
    fn joins_utf8_across_chunks() {
        let text = "é█ 5%\n".as_bytes();
        let (a, b) = text.split_at(3);
        assert_eq!(collect(&[a, b]).last().unwrap(), "é█ 5%");
    }

    #[test]
    fn strips_escape_sequences() {
        assert_eq!(collect(&[b"\x1b[1;32m4\x1b[0m2%\x1b[K\x1b(B\n"]), ["42%"]);
        assert_eq!(
            collect(&[b"\x1b]8;;https://x/3/15\x1b\\link\x1b]8;;\x07 a\n"]),
            ["link a"]
        );
        assert_eq!(collect(&[b"\x1b", b"[3", b"1mred\n"]), ["red"]);
        assert_eq!(collect(&[b"\x1bP1$r0m\x1b\\x\n"]), ["x"]);
        // Never terminated: ends with the line.
        assert_eq!(collect(&[b"\x1b]0;title\nnext\n"]), ["next"]);
        assert_eq!(collect(&[b"\x1b[12\nnext\n"]), ["next"]);
    }

    #[test]
    fn reads_taskbar_progress() {
        assert_eq!(collect(&[b"\x1b]9;4;1;42\x07"]), ["taskbar 42"]);
        assert_eq!(collect(&[b"\x1b]9;4;1;7\x1b\\"]), ["taskbar 7"]);
        for other in ["9;4;0;0", "9;4;3;0", "9;4;1;101", "9;4;1;x", "9;9;C:\\"] {
            let sequence = format!("\x1b]{other}\x07");
            assert!(collect(&[sequence.as_bytes()]).is_empty(), "{other}");
        }
    }

    #[test]
    fn marks_redraws() {
        assert_eq!(collect(&[b"a\n\x1b[1Ab\nc\nd\n"]), ["a", "~b", "c", "d"]);
        assert_eq!(collect(&[b"\x1b[2K\x1b[1Gx\n"]), ["~x"]);
        assert_eq!(collect(&[b"5%\x08\x08 6%\n"]), ["~5%", "~ 6%"]);
        assert_eq!(collect(&[b"\x1b[01m\x1b[Kfile\x1b[m\x1b[K\n"]), ["file"]);
    }

    #[test]
    fn ignores_long_lines_and_gaps() {
        let mut long = vec![b'x'; MAX_LINE_BYTES + 1];
        long.extend_from_slice(b" 5%\nnext\n");
        assert_eq!(collect(&[&long]), ["next"]);

        let mut assembler = Assembler::default();
        let mut lines = 0;
        assembler.push(b"1", &mut |_| {});
        assembler.gap();
        assembler.push(b"5%\n", &mut |_| lines += 1);
        assert_eq!(lines, 0);
        assembler.push(b"6%\n", &mut |_| lines += 1);
        assert_eq!(lines, 1);
    }
}
