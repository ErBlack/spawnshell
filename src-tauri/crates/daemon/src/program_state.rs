use serde::{Deserialize, Serialize};

use super::notifications::Notification;

const SCREEN_SWITCHES: [u16; 3] = [47, 1047, 1049];
const SAVE_CURSOR: u16 = 1048;
const ORIGIN: u16 = 6;
const KEYPAD: u16 = 66;
const SHIFT_OUT: u8 = 0x0e;
const SHIFT_IN: u8 = 0x0f;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Slot {
    Dec(u16),
    Ansi(u16),
    CursorStyle,
    Charset(u8),
    Shift,
    Palette(u16),
    Palettes,
    Color(u16),
}

impl Slot {
    fn cleared_by_reset(self) -> bool {
        matches!(
            self,
            Slot::Dec(_) | Slot::Ansi(_) | Slot::CursorStyle | Slot::Charset(_) | Slot::Shift
        )
    }

    fn replaces(self, earlier: Slot) -> bool {
        earlier == self || (self == Slot::Palettes && matches!(earlier, Slot::Palette(_)))
    }
}

fn number(text: &[u8]) -> Option<u16> {
    std::str::from_utf8(text).ok()?.parse().ok()
}

fn osc(payload: &str) -> String {
    format!("\x1b]{payload}\x07")
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct ProgramTitle {
    text: String,
    owned: bool,
    running: bool,
    #[serde(skip)]
    changed: bool,
}

impl ProgramTitle {
    fn set(&mut self, text: &str) {
        self.changed |= self.text != text;
        self.text = text.to_string();
        self.owned = self.running;
    }

    fn mark(&mut self, mark: &str) {
        if mark.starts_with('C') {
            self.running = true;
        }
        if !mark.starts_with('D') {
            return;
        }
        self.running = false;
        if std::mem::take(&mut self.owned) {
            self.set("");
        }
    }
}

#[derive(Default)]
struct Log {
    changes: Vec<(Slot, String)>,
    alternate: bool,
    switched: Option<String>,
    program_title: ProgramTitle,
    notifications: Vec<Notification>,
}

impl Log {
    fn record(&mut self, slot: Slot, bytes: String) {
        self.changes.retain(|(earlier, _)| !slot.replaces(*earlier));
        self.changes.push((slot, bytes));
    }

    fn iterm_notification(&mut self, message: &str) {
        let code = message.split(';').next().unwrap_or_default();
        if !code.is_empty() && code.bytes().all(|byte| byte.is_ascii_digit()) {
            return;
        }
        self.notifications.extend(Notification::new(None, message));
    }

    fn rxvt_notification(&mut self, payload: &str) {
        let mut fields = payload.splitn(3, ';');
        if fields.next() != Some("notify") {
            return;
        }
        let title = fields.next();
        let body = fields.next().unwrap_or_default();
        self.notifications.extend(Notification::new(title, body));
    }

    fn reset(&mut self) {
        self.changes.retain(|(slot, _)| !slot.cleared_by_reset());
        self.alternate = false;
        self.switched = Some("\x1bc".to_string());
    }
}

impl vte::Perform for Log {
    fn terminated(&self) -> bool {
        self.switched.is_some()
    }

    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        intermediates: &[u8],
        ignore: bool,
        action: char,
    ) {
        if ignore {
            return;
        }
        match (intermediates, action) {
            ([b'?'], 'h' | 'l') => {
                for param in params {
                    let [mode] = param else {
                        continue;
                    };
                    if SCREEN_SWITCHES.contains(mode) {
                        self.alternate = action == 'h';
                        self.switched = Some(format!("\x1b[?{mode}{action}"));
                    } else if *mode != SAVE_CURSOR {
                        let bytes = if *mode == KEYPAD {
                            if action == 'h' { "\x1b=" } else { "\x1b>" }.to_string()
                        } else {
                            format!("\x1b[?{mode}{action}")
                        };
                        self.record(Slot::Dec(*mode), bytes);
                    }
                }
            }
            ([], 'h' | 'l') => {
                for param in params {
                    if let [mode] = param {
                        self.record(Slot::Ansi(*mode), format!("\x1b[{mode}{action}"));
                    }
                }
            }
            ([b'!'], 'p') => self.changes.retain(|(slot, _)| {
                !matches!(
                    slot,
                    Slot::Dec(1 | ORIGIN | 7 | 25 | 45 | KEYPAD | 1004 | 2004 | 2026)
                        | Slot::Ansi(4)
                        | Slot::CursorStyle
                        | Slot::Charset(_)
                        | Slot::Shift
                )
            }),
            ([b' '], 'q') => {
                let style = params.iter().next().and_then(|param| param.first());
                let style = style.copied().unwrap_or(0);
                self.record(Slot::CursorStyle, format!("\x1b[{style} q"));
            }
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _: bool) {
        let mut parts = params.iter().copied();
        let Some(command) = parts.next().and_then(number) else {
            return;
        };
        let payload = params.join(&b';');
        let text = String::from_utf8_lossy(&payload);
        let rest = text.split_once(';').map_or("", |(_, rest)| rest);
        match command {
            0 | 2 => self.program_title.set(rest),
            9 => self.iterm_notification(rest),
            133 => self.program_title.mark(rest),
            777 => self.rxvt_notification(rest),
            4 => {
                let parts: Vec<&[u8]> = parts.collect();
                for pair in parts.chunks(2) {
                    if let [index, spec] = pair
                        && *spec != b"?"
                        && let Some(index) = number(index)
                    {
                        let spec = String::from_utf8_lossy(spec);
                        self.record(Slot::Palette(index), osc(&format!("4;{index};{spec}")));
                    }
                }
            }
            104 => {
                let indices: Vec<u16> = parts.filter_map(number).collect();
                if indices.is_empty() {
                    self.record(Slot::Palettes, osc("104"));
                }
                for index in indices {
                    self.record(Slot::Palette(index), osc(&format!("104;{index}")));
                }
            }
            10..=12 => {
                for (color, spec) in (command..=12).zip(parts) {
                    if spec != b"?" {
                        let spec = String::from_utf8_lossy(spec);
                        self.record(Slot::Color(color), osc(&format!("{color};{spec}")));
                    }
                }
            }
            110..=112 => self.record(Slot::Color(command - 100), osc(&command.to_string())),
            _ => {}
        }
    }

    fn execute(&mut self, byte: u8) {
        if matches!(byte, SHIFT_OUT | SHIFT_IN) {
            self.record(Slot::Shift, char::from(byte).to_string());
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, byte: u8) {
        if ignore {
            return;
        }
        match (intermediates, byte) {
            ([], b'=') => self.record(Slot::Dec(KEYPAD), "\x1b=".to_string()),
            ([], b'>') => self.record(Slot::Dec(KEYPAD), "\x1b>".to_string()),
            ([], b'c') => self.reset(),
            ([], b'n' | b'o' | b'|' | b'}' | b'~') => {
                self.record(Slot::Shift, format!("\x1b{}", char::from(byte)));
            }
            ([selector @ (b'(' | b')' | b'*' | b'+' | b'-' | b'.' | b'/')], _) => {
                let level = match selector {
                    b'(' => 0,
                    b')' | b'-' => 1,
                    b'*' | b'.' => 2,
                    _ => 3,
                };
                self.record(
                    Slot::Charset(level),
                    format!("\x1b{}{}", char::from(*selector), char::from(byte)),
                );
            }
            _ => {}
        }
    }
}

#[derive(Default)]
pub(super) struct ProgramState {
    parser: vte::Parser,
    log: Log,
}

impl ProgramState {
    pub(super) fn advance(&mut self, bytes: &[u8]) -> usize {
        self.log.switched = None;
        self.parser.advance_until_terminated(&mut self.log, bytes)
    }

    pub(super) fn process(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            bytes = &bytes[self.advance(bytes)..];
        }
    }

    pub(super) fn switched(&mut self) -> Option<String> {
        self.log.switched.take()
    }

    pub(super) fn alternate(&self) -> bool {
        self.log.alternate
    }

    pub(super) fn set_alternate(&mut self, alternate: bool) {
        self.log.alternate = alternate;
    }

    pub(super) fn formatted(&self) -> String {
        self.log
            .changes
            .iter()
            .filter(|(slot, _)| self.log.alternate || *slot != Slot::Dec(ORIGIN))
            .map(|(_, bytes)| bytes.as_str())
            .collect()
    }

    pub(super) fn title(&self) -> Option<&str> {
        Some(self.log.program_title.text.as_str()).filter(|title| !title.is_empty())
    }

    pub(super) fn title_changed(&mut self) -> bool {
        std::mem::take(&mut self.log.program_title.changed)
    }

    pub(super) fn program_title(&self) -> ProgramTitle {
        self.log.program_title.clone()
    }

    pub(super) fn restore_program_title(&mut self, title: ProgramTitle) {
        self.log.program_title = title;
    }

    pub(super) fn take_notifications(&mut self) -> Vec<Notification> {
        std::mem::take(&mut self.log.notifications)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn formatted(bytes: &[u8]) -> String {
        let mut state = ProgramState::default();
        state.process(bytes);
        state.formatted()
    }

    #[test]
    fn keeps_the_last_change_of_each_mode_in_order() {
        assert_eq!(
            formatted(b"\x1b[?1003h\x1b[?1000;1006h\x1b[?1003l\x1b[?1000h"),
            "\x1b[?1006h\x1b[?1003l\x1b[?1000h"
        );
    }

    #[test]
    fn ignores_screen_switches_and_reads_split_sequences() {
        let mut state = ProgramState::default();
        state.process(b"\x1b[?1049;20");
        state.process(b"04h\x1b=\x1b]2;ti");
        state.process(b"tle\x1b\\");
        assert_eq!(state.formatted(), "\x1b[?2004h\x1b=");
        assert_eq!(state.title(), Some("title"));
    }

    #[test]
    fn a_soft_reset_drops_what_it_cancels() {
        assert_eq!(
            formatted(b"\x1b[?1h\x1b[?1000h\x1b[4h\x1b[20h\x1b(0\x1b[!p\x1b[?25l"),
            "\x1b[?1000h\x1b[20h\x1b[?25l"
        );
    }

    #[test]
    fn a_full_reset_keeps_colors() {
        assert_eq!(
            formatted(b"\x1b[4h\x1b[5 q\x1b]11;black\x07\x1b[?1h\x1bc\x1b[?25l"),
            "\x1b]11;black\x07\x1b[?25l"
        );
    }

    #[test]
    fn ansi_modes_and_the_cursor_style_are_kept() {
        assert_eq!(
            formatted(b"\x1b[4h\x1b[20h\x1b[4l\x1b[5 q\x1b[2 q"),
            "\x1b[20h\x1b[4l\x1b[2 q"
        );
    }

    #[test]
    fn colors_are_kept_without_queries() {
        assert_eq!(
            formatted(b"\x1b]4;1;red;2;blue;3;?\x07\x1b]104;1\x07"),
            "\x1b]4;2;blue\x07\x1b]104;1\x07"
        );
        assert_eq!(
            formatted(b"\x1b]4;1;red\x07\x1b]104\x07\x1b]4;2;blue\x07"),
            "\x1b]104\x07\x1b]4;2;blue\x07"
        );
        assert_eq!(
            formatted(b"\x1b]10;red;blue\x07\x1b]11;?\x07\x1b]112\x07"),
            "\x1b]10;red\x07\x1b]11;blue\x07\x1b]112\x07"
        );
    }

    fn notifications(bytes: &[u8]) -> Vec<Notification> {
        let mut state = ProgramState::default();
        state.process(bytes);
        state.take_notifications()
    }

    fn notification(title: Option<&str>, body: &str) -> Notification {
        Notification {
            title: title.map(str::to_string),
            body: body.to_string(),
        }
    }

    #[test]
    fn notifications_come_in_both_formats() {
        assert_eq!(
            notifications(b"\x1b]9;Build done\x07"),
            [notification(None, "Build done")]
        );
        assert_eq!(
            notifications(b"\x1b]777;notify;Claude Code;Waiting; for you\x1b\\"),
            [notification(Some("Claude Code"), "Waiting; for you")]
        );
        assert_eq!(
            notifications(b"\x1b]777;notify;;Only a body\x07\x1b]777;notify;Only a title\x07"),
            [
                notification(None, "Only a body"),
                notification(Some("Only a title"), "")
            ]
        );
    }

    #[test]
    fn progress_and_other_codes_are_not_notifications() {
        let bytes =
            b"\x1b]9;4;1;50\x07\x1b]9;4;0;\x07\x1b]9;\x07\x1b]777;preexec\x07\x1b]777;notify;;\x07";
        assert_eq!(notifications(bytes), []);
    }

    #[test]
    fn a_notification_split_across_reads_arrives_once_whole() {
        let mut state = ProgramState::default();
        state.process(b"\x1b]777;notify;Ti");
        assert_eq!(state.take_notifications(), []);
        state.process(b"tle;Body\x07");
        assert_eq!(
            state.take_notifications(),
            [notification(Some("Title"), "Body")]
        );
        assert_eq!(state.take_notifications(), []);
    }

    #[test]
    fn a_program_title_lasts_until_its_command_ends() {
        let mut state = ProgramState::default();
        state.process(b"\x1b]2;shell\x07");
        assert_eq!(state.title(), Some("shell"));
        assert!(state.title_changed());
        state.process(b"\x1b]2;shell\x07");
        assert!(!state.title_changed());
        state.process(b"\x1b]133;C\x07\x1b]0;vim; notes\x07");
        assert_eq!(state.title(), Some("vim; notes"));
        state.process(b"\x1b]133;D\x07");
        assert_eq!(state.title(), None);
        assert!(state.title_changed());
    }
}
