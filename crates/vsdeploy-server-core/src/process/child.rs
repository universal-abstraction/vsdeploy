//! One running child: its process group, the threads that read its output,
//! and the signals that stop it.
use crate::store::logs::OperationLog;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use std::{
    io::Read,
    process::Child,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use vsdeploy_backend::{Capture, NativeCommand, RunError};
use vsdeploy_domain::{logs::LogStream, once::Printed};

/// How long the supervisor writes the log between looks at the child.
const TICK: Duration = Duration::from_millis(50);
/// How soon the supervisor looks again at a child that closed its output.
const ENDING: Duration = Duration::from_millis(5);
/// Lines that wait for the log; a command that prints faster waits as well.
const QUEUE_LINES: usize = 256;
/// A line of output longer than this is split.
const LINE_MAX: usize = 64 * 1024;
/// How long output pipes may stay open after the group was killed: only a
/// process that left the group (`setsid`) can hold them.
const PIPE_GRACE: Duration = Duration::from_secs(5);

/// Why the supervisor stopped a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stop {
    Cancelled,
    TimedOut,
    OutputTooLarge,
}
impl Stop {
    pub(super) fn text(self) -> &'static str {
        match self {
            Self::Cancelled => "the operation was cancelled",
            Self::TimedOut => "the time limit passed",
            Self::OutputTooLarge => "captured output exceeded its limit",
        }
    }
    pub(super) fn error(self) -> RunError {
        match self {
            Self::Cancelled => RunError::Cancelled,
            Self::TimedOut => RunError::TimedOut,
            Self::OutputTooLarge => RunError::OutputTooLarge,
        }
    }
}

/// How a command ended and what it wrote.
pub(super) struct Finished {
    /// `None` after a signal.
    pub(super) code: Option<i32>,
    pub(super) output: Result<Vec<u8>, RunError>,
    /// Captured bytes were dropped ([`Capture::Tail`], [`Capture::Head`]).
    pub(super) truncated: bool,
    /// The newest logged lines kept for the caller.
    pub(super) log_tail: String,
    /// Earlier lines of `log_tail` were dropped.
    pub(super) log_tail_cut: bool,
}

pub(super) struct Running {
    child: Child,
    group: Pid,
    lines: Receiver<Printed<String>>,
    readers: Vec<JoinHandle<()>>,
    capture: Option<JoinHandle<Vec<u8>>>,
    /// The command wrote more than its capture limit.
    overflow: Arc<AtomicBool>,
    capture_mode: Capture,
    /// The log tells the command's output from other lines.
    marked: bool,
    kill_at: Option<Instant>,
    /// The newest logged lines, at most `keep` bytes.
    tail: String,
    keep: usize,
    /// Earlier lines of `tail` were dropped.
    cut: bool,
}
impl Running {
    pub(super) fn start(mut child: Child, command: &NativeCommand) -> Result<Self, RunError> {
        let group = Pid::from_child(&child);
        let (sender, lines) = sync_channel(QUEUE_LINES);
        let overflow = Arc::new(AtomicBool::new(false));
        let missing = || RunError::Start("the child has no output pipes".to_owned());
        let stdout = child.stdout.take().ok_or_else(missing)?;
        let stderr = child.stderr.take().ok_or_else(missing)?;
        let mut readers = vec![forward(stderr, LogStream::Stderr, sender.clone())];
        let limit = command.capture_limit_bytes();
        let beyond = Arc::clone(&overflow);
        let capture = match command.capture() {
            Capture::Log => {
                readers.push(forward(stdout, LogStream::Stdout, sender));
                None
            }
            Capture::All | Capture::Head => Some(std::thread::spawn(move || {
                collect_head(stdout, limit, &beyond)
            })),
            Capture::Tail => Some(std::thread::spawn(move || {
                collect_tail(stdout, limit, &beyond)
            })),
        };
        Ok(Self {
            child,
            group,
            lines,
            readers,
            capture,
            overflow,
            capture_mode: command.capture(),
            marked: command.marks_output(),
            kill_at: None,
            tail: String::new(),
            keep: command.log_tail_bytes(),
            cut: false,
        })
    }

    /// Whether the group leader has exited; it is not reaped yet, so its
    /// process group ID cannot be reused before [`Running::kill_group`].
    pub(super) fn exited(&self) -> bool {
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        !matches!(waitid(WaitId::Pid(self.group), options), Ok(None))
    }

    /// Whether the command wrote more than it may; keeping only the newest or
    /// the first bytes is what [`Capture::Tail`] and [`Capture::Head`] ask for.
    pub(super) fn overflowed(&self) -> bool {
        self.capture_mode == Capture::All && self.overflow.load(Ordering::Relaxed)
    }

    /// Write what the command prints to the log for one [`TICK`]. It ends on
    /// time however fast the lines come, so a command that never stops
    /// printing still meets its time limit and a cancel.
    pub(super) fn pump(&mut self, log: &mut OperationLog) {
        let until = Instant::now() + TICK;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            match self.lines.recv_timeout(left) {
                Ok(line) => self.write(&line, log),
                Err(RecvTimeoutError::Timeout) => return,
                // The streams are closed, so the child is most likely ending.
                Err(RecvTimeoutError::Disconnected) => {
                    std::thread::sleep(left.min(ENDING));
                    return;
                }
            }
        }
    }

    fn write(&mut self, line: &Printed<String>, log: &mut OperationLog) {
        if self.marked {
            log.line(&line.logged());
        } else {
            log.line(&format!("| {}", line.text));
        }
        if self.keep == 0 {
            return;
        }
        self.tail.push_str(&line.text);
        self.tail.push('\n');
        if self.tail.len() > self.keep {
            let mut cut = self.tail.len() - self.keep;
            while !self.tail.is_char_boundary(cut) {
                cut += 1;
            }
            self.tail.drain(..cut);
            self.cut = true;
        }
    }

    /// Ask the group to stop; it is killed after `grace`.
    pub(super) fn terminate(&mut self, grace: Duration) {
        let _ = kill_process_group(self.group, Signal::TERM);
        self.kill_at = Some(Instant::now() + grace);
    }

    /// Kill the group once the grace [`Running::terminate`] gave it is over.
    pub(super) fn kill_when_due(&mut self) {
        if self.kill_at.is_some_and(|at| Instant::now() >= at) {
            self.kill_at = None;
            self.kill_group();
        }
    }

    /// Kill every process left in the group; "no such process" is fine.
    pub(super) fn kill_group(&self) {
        let _ = kill_process_group(self.group, Signal::KILL);
    }

    /// Reap the leader and collect the rest of the output. Captured output
    /// that a process outside the group still holds open, or that is over its
    /// limit, is an error: an answer cut short must not read as a whole one.
    pub(super) fn finish(mut self, log: &mut OperationLog) -> Finished {
        let code = self.child.wait().ok().and_then(|status| status.code());
        let deadline = Instant::now() + PIPE_GRACE;
        while self.reading() && Instant::now() < deadline {
            self.pump(log);
        }
        if self.reading() {
            log.line("output is still held open by a process outside the command's group; not waiting for it");
        }
        // What was queued when the last look ended, never more: a process
        // that holds the pipe may go on printing.
        for line in self.lines.try_iter().take(QUEUE_LINES).collect::<Vec<_>>() {
            self.write(&line, log);
        }
        let output = match self.capture.take() {
            None => Ok(Vec::new()),
            Some(capture) if capture.is_finished() => {
                capture.join().map_err(|_| RunError::OutputIncomplete)
            }
            Some(_) => Err(RunError::OutputIncomplete),
        };
        let output = if self.overflowed() {
            Err(RunError::OutputTooLarge)
        } else {
            output
        };
        Finished {
            code,
            output,
            truncated: self.overflow.load(Ordering::Relaxed),
            log_tail: self.tail,
            log_tail_cut: self.cut,
        }
    }

    /// Whether a thread still reads the command's output.
    fn reading(&self) -> bool {
        self.readers.iter().any(|reader| !reader.is_finished())
            || self
                .capture
                .as_ref()
                .is_some_and(|capture| !capture.is_finished())
    }
}

/// Send the output as lines; long lines are split, invalid UTF-8 replaced.
fn forward(
    mut stream: impl Read + Send + 'static,
    from: LogStream,
    lines: SyncSender<Printed<String>>,
) -> JoinHandle<()> {
    let send = move |bytes: &[u8], whole| {
        let text = String::from_utf8_lossy(bytes).into_owned();
        let _ = lines.send(Printed {
            stream: from,
            whole,
            text,
        });
    };
    std::thread::spawn(move || {
        let mut pending = Vec::new();
        let mut buffer = [0; 8192];
        while let Ok(read) = stream.read(&mut buffer) {
            if read == 0 {
                break;
            }
            for &byte in &buffer[..read] {
                if byte == b'\n' {
                    send(&pending, true);
                    pending.clear();
                    continue;
                }
                if pending.len() >= LINE_MAX {
                    let rest = pending.split_off(whole_characters(&pending));
                    send(&pending, false);
                    pending = rest;
                }
                pending.push(byte);
            }
        }
        if !pending.is_empty() {
            send(&pending, false);
        }
    })
}

/// How many of the bytes come before a character that was only begun.
fn whole_characters(bytes: &[u8]) -> usize {
    let mut rest = bytes;
    while let Err(error) = std::str::from_utf8(rest) {
        let valid = error.valid_up_to();
        let Some(invalid) = error.error_len() else {
            return bytes.len() - rest.len() + valid;
        };
        rest = &rest[valid + invalid..];
    }
    bytes.len()
}

/// Keep the first `limit` bytes, raising `overflow` when later ones go; the
/// rest is read to its end, so the command never blocks on a full pipe.
fn collect_head(mut stream: impl Read, limit: usize, overflow: &AtomicBool) -> Vec<u8> {
    let mut output = Vec::new();
    let mut buffer = [0; 8192];
    while let Ok(read) = stream.read(&mut buffer) {
        if read == 0 {
            break;
        }
        let room = limit.saturating_sub(output.len());
        output.extend_from_slice(&buffer[..read.min(room)]);
        if read > room {
            overflow.store(true, Ordering::Relaxed);
        }
    }
    output
}

/// Keep the newest `limit` bytes, raising `overflow` when older ones go.
fn collect_tail(mut stream: impl Read, limit: usize, overflow: &AtomicBool) -> Vec<u8> {
    let mut output = std::collections::VecDeque::new();
    let mut buffer = [0; 8192];
    while let Ok(read) = stream.read(&mut buffer) {
        if read == 0 {
            break;
        }
        output.extend(&buffer[..read]);
        let excess = output.len().saturating_sub(limit);
        if excess > 0 {
            output.drain(..excess);
            overflow.store(true, Ordering::Relaxed);
        }
    }
    output.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: usize = 100_000;

    /// A long line is cut between characters, and its pieces say so.
    #[test]
    fn the_pieces_of_a_long_line_join_to_what_was_printed() {
        let text = format!("a{}\nend", "ж".repeat(LINE_MAX)).into_bytes();
        // What is no text in front of the cut does not hide the character.
        let invalid = [b"\xff", &text[1..]].concat();
        for printed in [text, invalid] {
            let expected = String::from_utf8_lossy(&printed).into_owned();
            let (sender, lines) = sync_channel(QUEUE_LINES);
            let printed = std::io::Cursor::new(printed);
            forward(printed, LogStream::Stdout, sender).join().unwrap();
            let mut joined = String::new();
            for piece in lines {
                joined.push_str(&piece.text);
                joined.push_str(if piece.whole { "\n" } else { "" });
            }
            assert_eq!(joined, expected);
        }
    }

    /// The head keeps the first bytes and the tail the last, each saying
    /// when it dropped any.
    #[test]
    fn a_head_keeps_the_first_bytes_and_a_tail_the_last() {
        let stream: Vec<u8> = (0..LIMIT + 10)
            .map(|index| u8::try_from(index % 251).unwrap())
            .collect();
        let dropped = AtomicBool::new(false);
        let head = collect_head(stream.as_slice(), LIMIT, &dropped);
        assert_eq!(head, stream[..LIMIT]);
        assert!(dropped.load(Ordering::Relaxed));
        let dropped = AtomicBool::new(false);
        let tail = collect_tail(stream.as_slice(), LIMIT, &dropped);
        assert_eq!(tail, stream[10..]);
        assert!(dropped.load(Ordering::Relaxed));
        let dropped = AtomicBool::new(false);
        assert_eq!(collect_head(&b"short"[..], LIMIT, &dropped), b"short");
        assert!(!dropped.load(Ordering::Relaxed));
    }
}
