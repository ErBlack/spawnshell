use platform::Size;
use protocol::HISTORY_LINES;

use super::notifications::Notification;
use super::program_state::{ProgramState, ProgramTitle};

const HISTORY_BYTES: usize = 16 * 1024 * 1024;

const HIDE_CURSOR: &[u8] = b"\x1b[?25l";
pub(super) const RESET_AFTER_HISTORY: &[u8] = b"\x1b7\x1b[?1049l\x1b[!p\x1b[0m\x1b[?25h\
    \x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?1015l\x1b[?1016l\
    \x1b[?1004l\x1b[?2004l\x1b[?1l\x1b>\r\n";

const MARK: &[u8] = b"\0\x1b_";

fn mark(size: Size) -> Vec<u8> {
    [
        MARK,
        format!("{};{}\x1b\\", size.rows, size.cols).as_bytes(),
    ]
    .concat()
}

fn last_mark(history: &[u8]) -> Option<&[u8]> {
    let start = history
        .windows(MARK.len())
        .rposition(|bytes| bytes == MARK)?;
    let length = history[start..].iter().position(|byte| *byte == b'\\')?;
    Some(&history[start..=start + length])
}

fn push_mark(history: &mut Vec<u8>, size: Size) {
    if let Some(last) = last_mark(history)
        && history.ends_with(last)
    {
        history.truncate(history.len() - last.len());
    }
    history.extend(mark(size));
}

fn newlines(bytes: &[u8]) -> usize {
    bytes.iter().filter(|byte| **byte == b'\n').count()
}

pub(super) type Sink = Box<dyn FnMut(&[u8]) + Send>;

pub(super) enum Signal {
    Title(Option<String>),
    Notification(Notification),
}

pub(super) type Signals = Box<dyn FnMut(Signal) + Send>;

pub(super) struct Output {
    size: Size,
    program: ProgramState,
    sink: Sink,
    signals: Signals,
    history: Vec<u8>,
    lines: usize,
    dirty: bool,
    muted: bool,
}

impl Output {
    pub(super) fn new(size: Size, sink: Sink, signals: Signals) -> Self {
        Output {
            size,
            program: ProgramState::default(),
            sink,
            signals,
            history: mark(size),
            lines: 0,
            dirty: false,
            muted: false,
        }
    }

    pub(super) fn alternate(&self) -> bool {
        self.program.alternate()
    }

    pub(super) fn stop(&mut self) {
        self.emit(HIDE_CURSOR);
        self.mute();
    }

    pub(super) fn emit(&mut self, batch: &[u8]) {
        if self.muted {
            return;
        }
        self.feed(batch);
        for notification in self.program.take_notifications() {
            (self.signals)(Signal::Notification(notification));
        }
        (self.sink)(batch);
    }

    pub(super) fn consume(&mut self, batch: &[u8]) {
        self.feed(batch);
        self.program.take_notifications();
    }

    fn feed(&mut self, mut batch: &[u8]) {
        while !batch.is_empty() {
            let was_alternate = self.alternate();
            let (part, rest) = batch.split_at(self.program.advance(batch));
            if !was_alternate {
                self.record(part);
            } else if !self.alternate()
                && let Some(switch) = self.program.switched()
            {
                self.record(switch.as_bytes());
                self.record(self.modes().as_bytes());
            }
            batch = rest;
        }
        if self.program.title_changed() {
            let title = self.title().map(str::to_string);
            (self.signals)(Signal::Title(title));
        }
    }

    fn record(&mut self, batch: &[u8]) {
        self.history.extend(batch.iter().filter(|byte| **byte != 0));
        self.lines += newlines(batch);
        self.dirty = true;
        self.trim();
    }

    pub(super) fn set_history(&mut self, mut history: Vec<u8>) {
        let current = mark(self.size);
        if !history.starts_with(MARK) {
            history.retain(|byte| *byte != 0);
            history.splice(..0, current.iter().copied());
        }
        if last_mark(&history) != Some(&current) {
            push_mark(&mut history, self.size);
        }
        self.lines = newlines(&history);
        self.history = history;
        self.dirty = true;
        self.trim();
    }

    pub(super) fn replay(&mut self, history: Vec<u8>) {
        self.program.process(&history);
        self.set_history(history);
    }

    pub(super) fn resize(&mut self, size: Size) {
        if self.size != size {
            self.size = size;
            push_mark(&mut self.history, size);
        }
    }

    pub(super) fn mute(&mut self) {
        self.muted = true;
    }

    pub(super) fn title(&self) -> Option<&str> {
        self.program.title()
    }

    pub(super) fn program_title(&self) -> ProgramTitle {
        self.program.program_title()
    }

    pub(super) fn restore_program_title(&mut self, title: ProgramTitle) {
        self.program.restore_program_title(title);
    }

    pub(super) fn history(&self) -> &[u8] {
        &self.history
    }

    pub(super) fn take_dirty_history(&mut self) -> Option<Vec<u8>> {
        std::mem::take(&mut self.dirty).then(|| self.history.clone())
    }

    pub(super) fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    fn trim(&mut self) {
        if self.lines > HISTORY_LINES + HISTORY_LINES / 4 {
            let excess = self.lines - HISTORY_LINES;
            let cut = self
                .history
                .iter()
                .enumerate()
                .filter(|(_, byte)| **byte == b'\n')
                .nth(excess - 1)
                .map_or(0, |(at, _)| at + 1);
            self.cut(cut);
            self.lines = HISTORY_LINES;
        }
        if self.history.len() > HISTORY_BYTES + HISTORY_BYTES / 4 {
            let cut = self.history.len() - HISTORY_BYTES;
            let cut = self.history[cut..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(cut, |at| cut + at + 1);
            self.lines -= newlines(&self.history[..cut]);
            self.cut(cut);
        }
    }

    fn cut(&mut self, at: usize) {
        let removed = &self.history[..at];
        let mut program = ProgramState::default();
        program.process(removed);
        let mut start = last_mark(removed).unwrap_or_default().to_vec();
        start.extend(program.formatted().into_bytes());
        self.history.splice(..at, start);
    }

    pub(super) fn snapshot(&self) -> Vec<u8> {
        let mut data = b"\x1bc".to_vec();
        data.extend_from_slice(&self.history);
        if self.alternate() {
            if self.muted {
                data.extend_from_slice(b"\x1b[?1049l");
            }
            data.extend_from_slice(self.modes().as_bytes());
        }
        data
    }

    pub(super) fn modes(&self) -> String {
        self.program.formatted()
    }

    pub(super) fn restore_modes(&mut self, modes: &str, alternate: bool) {
        self.program.process(modes.as_bytes());
        self.program.set_alternate(alternate);
        self.record(modes.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use parking_lot::Mutex;

    use super::*;

    fn quiet() -> Output {
        Output::new(Size::new(24, 80), Box::new(|_| {}), Box::new(|_| {}))
    }

    #[test]
    fn a_stopped_output_hides_the_cursor_and_ignores_late_bytes() {
        let mut output = quiet();
        output.stop();
        output.emit(b"\x1b[?25hLATE");
        assert!(output.history.ends_with(HIDE_CURSOR));
    }

    #[derive(Default)]
    struct Signalled {
        titles: Vec<Option<String>>,
        notifications: Vec<Notification>,
    }

    fn signalling() -> (Output, Arc<Mutex<Signalled>>) {
        let signalled = Arc::new(Mutex::new(Signalled::default()));
        let store = Arc::clone(&signalled);
        let output = Output::new(
            Size::new(24, 80),
            Box::new(|_| {}),
            Box::new(move |signal| {
                let mut store = store.lock();
                match signal {
                    Signal::Title(title) => store.titles.push(title),
                    Signal::Notification(notification) => store.notifications.push(notification),
                }
            }),
        );
        (output, signalled)
    }

    #[test]
    fn live_output_notifies_and_replayed_output_does_not() {
        let (mut output, signalled) = signalling();
        output.consume(b"\x1b]9;from history\x07");
        output.emit(b"\x1b]777;notify;Live;now\x07");
        output.consume(b"\x1b]9;replayed again\x07");

        let notifications = &signalled.lock().notifications;
        assert_eq!(notifications.len(), 1);
        assert_eq!(notifications[0].title.as_deref(), Some("Live"));
        assert_eq!(notifications[0].body, "now");
    }

    #[test]
    fn title_changes_are_signalled_from_live_and_replayed_output() {
        let (mut output, signalled) = signalling();
        output.consume(b"\x1b]2;from history\x07");
        output.emit(b"\x1b]2;from history\x07plain output");
        output.emit(b"\x1b]133;C\x07\x1b]0;htop\x07\x1b]133;D\x07");

        let titles = &signalled.lock().titles;
        assert_eq!(titles, &[Some("from history".to_string()), None]);
    }

    #[test]
    fn a_muted_output_stops_signalling() {
        let (mut output, signalled) = signalling();
        output.mute();
        output.emit(b"\x1b]2;title\x07\x1b]9;after the restart began\x07");
        let signalled = signalled.lock();
        assert_eq!(signalled.titles, []);
        assert_eq!(signalled.notifications, []);
    }

    fn text(output: &Output) -> String {
        String::from_utf8_lossy(&output.history).into_owned()
    }

    #[test]
    fn a_full_screen_program_leaves_only_its_screen_switches() {
        let mut output = quiet();
        output.emit(b"before\0\x1b[?1049hFULL");
        output.resize(Size::new(24, 70));
        output.resize(Size::new(24, 60));
        output.emit(b"REDRAW\x1b[?1002h\x1b[?10");
        output.emit(b"49lbetween\x1b[?47hAGAIN");

        assert_eq!(
            text(&output),
            "\0\x1b_24;80\x1b\\before\x1b[?1049h\0\x1b_24;60\x1b\\\x1b[?1049l\x1b[?1002hbetween\x1b[?47h"
        );
        assert!(output.snapshot().ends_with(b"\x1b[?47h\x1b[?1002h"));
        output.stop();
        assert!(
            output
                .snapshot()
                .ends_with(b"\x1b[?1049l\x1b[?1002h\x1b[?25l")
        );
    }

    #[test]
    fn a_snapshot_does_not_break_an_unfinished_sequence() {
        let mut output = quiet();
        output.emit(b"\x1b[?2004hred\x1b[3");
        assert!(output.snapshot().ends_with(b"red\x1b[3"));
    }

    #[test]
    fn saved_history_starts_and_ends_at_known_sizes() {
        let mut output = quiet();
        output.set_history(b"old\0er".to_vec());
        assert_eq!(text(&output), "\0\x1b_24;80\x1b\\older");

        output.set_history(b"\0\x1b_24;100\x1b\\wide".to_vec());
        assert_eq!(text(&output), "\0\x1b_24;100\x1b\\wide\0\x1b_24;80\x1b\\");
    }

    #[test]
    fn history_keeps_the_last_lines() {
        let mut output = quiet();
        output.emit(b"\x1b[?2004h\x1b]133;C\x07\x1b]2;vim\x07\x1b]133;D\x07");
        for number in 0..3 * HISTORY_LINES {
            output.emit(format!("line {number}\r\n").as_bytes());
            if number == HISTORY_LINES {
                output.resize(Size::new(24, 60));
            }
        }
        let kept = newlines(&output.history);
        assert!((HISTORY_LINES..=HISTORY_LINES + HISTORY_LINES / 4).contains(&kept));
        assert_eq!(kept, output.lines);
        assert!(text(&output).starts_with("\0\x1b_24;60\x1b\\\x1b[?2004hline "));
        assert!(
            output
                .history
                .ends_with(format!("line {}\r\n", 3 * HISTORY_LINES - 1).as_bytes())
        );
    }

    #[test]
    fn history_without_newlines_is_still_bounded() {
        let mut output = quiet();
        let chunk = vec![b'x'; 1024 * 1024];
        for _ in 0..40 {
            output.emit(&chunk);
        }
        assert!(output.history.len() <= HISTORY_BYTES + HISTORY_BYTES / 4);
    }

    #[test]
    fn trimming_by_size_keeps_the_line_count() {
        let mut output = quiet();
        let line = [vec![b'x'; 4096], b"\r\n".to_vec()].concat();
        for _ in 0..6000 {
            output.emit(&line);
        }
        assert_eq!(output.lines, newlines(&output.history));
    }

    #[test]
    fn modes_move_to_the_next_process() {
        let mut first = quiet();
        first.emit(b"\x1b[?1004h\x1b[?25l");
        assert_eq!(moved(&first).modes(), "\x1b[?1004h\x1b[?25l");
    }

    fn moved(first: &Output) -> Output {
        let mut next = quiet();
        next.restore_modes(&first.modes(), first.alternate());
        next.restore_program_title(first.program_title());
        next
    }

    #[test]
    fn a_finished_program_title_does_not_come_back_in_the_next_process() {
        let mut first = quiet();
        first.emit(b"\x1b]133;C\x07\x1b]2;vim\x07\x1b]133;D\x07");
        assert_eq!(first.title(), None);
        assert_eq!(moved(&first).title(), None);
    }

    #[test]
    fn a_running_program_title_moves_to_the_next_process_and_ends_there() {
        let mut first = quiet();
        first.emit(b"\x1b]133;C\x07\x1b]2;htop\x07");
        let mut next = moved(&first);
        assert_eq!(next.title(), Some("htop"));
        next.emit(b"\x1b]133;D\x07");
        assert_eq!(next.title(), None);
    }
}
