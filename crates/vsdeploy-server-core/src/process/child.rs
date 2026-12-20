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
        mpsc::{Receiver, Sender, channel},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use vsdeploy_backend::{CAPTURE_MAX_BYTES, Capture, RunError};

/// How long the supervisor sleeps between looks at the child.
const TICK: Duration = Duration::from_millis(50);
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

pub(super) struct Running {
    child: Child,
    group: Pid,
    lines: Receiver<String>,
    readers: Vec<JoinHandle<()>>,
    capture: Option<JoinHandle<Vec<u8>>>,
    overflow: Arc<AtomicBool>,
    /// Captured bytes were dropped ([`Capture::Tail`], [`Capture::Head`]).
    dropped: Arc<AtomicBool>,
    kill_at: Option<Instant>,
    /// The newest logged lines, at most `keep` bytes.
    tail: String,
    keep: usize,
    /// Earlier lines of `tail` were dropped.
    cut: bool,
}
impl Running {
    pub(super) fn start(mut child: Child, capture: Capture, keep: usize) -> Result<Self, RunError> {
        let group = Pid::from_child(&child);
        let (sender, lines) = channel();
        let overflow = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicBool::new(false));
        let missing = || RunError::Start("the child has no output pipes".to_owned());
        let stdout = child.stdout.take().ok_or_else(missing)?;
        let stderr = child.stderr.take().ok_or_else(missing)?;
        let mut readers = vec![forward(stderr, sender.clone())];
        let capture = match capture {
            Capture::Log => {
                readers.push(forward(stdout, sender));
                None
            }
            Capture::All => {
                let overflow = Arc::clone(&overflow);
                Some(std::thread::spawn(move || collect(stdout, &overflow)))
            }
            Capture::Tail => {
                let dropped = Arc::clone(&dropped);
                Some(std::thread::spawn(move || collect_tail(stdout, &dropped)))
            }
            Capture::Head => {
                let dropped = Arc::clone(&dropped);
                Some(std::thread::spawn(move || collect_head(stdout, &dropped)))
            }
        };
        Ok(Self {
            child,
            group,
            lines,
            readers,
            capture,
            overflow,
            dropped,
            kill_at: None,
            tail: String::new(),
            keep,
            cut: false,
        })
    }

    /// Whether [`Capture::Tail`] or [`Capture::Head`] dropped bytes.
    pub(super) fn dropped(&self) -> bool {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Whether the group leader has exited; it is not reaped yet, so its
    /// process group ID cannot be reused before [`Running::kill_group`].
    pub(super) fn exited(&self) -> bool {
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        !matches!(waitid(WaitId::Pid(self.group), options), Ok(None))
    }

    pub(super) fn overflowed(&self) -> bool {
        self.overflow.load(Ordering::Relaxed)
    }

    pub(super) fn drain(&mut self, log: &mut OperationLog) {
        while let Ok(line) = self.lines.try_recv() {
            log.line(&format!("| {line}"));
            if self.keep > 0 {
                self.tail.push_str(&line);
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
        }
    }

    /// The newest logged lines kept for the caller, and whether earlier
    /// ones were dropped.
    pub(super) fn take_tail(&mut self) -> (String, bool) {
        (std::mem::take(&mut self.tail), self.cut)
    }

    /// Ask the group to stop; it is killed after `grace`.
    pub(super) fn terminate(&mut self, grace: Duration) {
        let _ = kill_process_group(self.group, Signal::TERM);
        self.kill_at = Some(Instant::now() + grace);
    }

    pub(super) fn tick(&mut self) {
        if self.kill_at.is_some_and(|at| Instant::now() >= at) {
            self.kill_at = None;
            self.kill_group();
        }
        std::thread::sleep(TICK);
    }

    /// Kill every process left in the group; "no such process" is fine.
    pub(super) fn kill_group(&self) {
        let _ = kill_process_group(self.group, Signal::KILL);
    }

    /// Reap the leader, collect the rest of the output; returns the exit code
    /// (`None` after a signal), the captured output and the log tail with
    /// whether it was cut.
    pub(super) fn finish(mut self, log: &mut OperationLog) -> (Option<i32>, Vec<u8>, String, bool) {
        let code = self.child.wait().ok().and_then(|status| status.code());
        let deadline = Instant::now() + PIPE_GRACE;
        let open = |s: &Self| {
            s.readers.iter().any(|reader| !reader.is_finished())
                || s.capture
                    .as_ref()
                    .is_some_and(|capture| !capture.is_finished())
        };
        while open(&self) && Instant::now() < deadline {
            self.drain(log);
            std::thread::sleep(TICK);
        }
        if open(&self) {
            log.line("output is still held open by a process outside the command's group; not waiting for it");
        }
        for reader in std::mem::take(&mut self.readers) {
            if reader.is_finished() {
                let _ = reader.join();
            }
        }
        self.drain(log);
        let output = self
            .capture
            .take()
            .filter(JoinHandle::is_finished)
            .and_then(|capture| capture.join().ok())
            .unwrap_or_default();
        let (tail, cut) = self.take_tail();
        (code, output, tail, cut)
    }
}

/// Send the output as lines; long lines are split, invalid UTF-8 replaced.
fn forward(mut stream: impl Read + Send + 'static, lines: Sender<String>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut pending = Vec::new();
        let mut buffer = [0; 8192];
        while let Ok(read) = stream.read(&mut buffer) {
            if read == 0 {
                break;
            }
            for &byte in &buffer[..read] {
                if byte == b'\n' || pending.len() >= LINE_MAX {
                    let _ = lines.send(String::from_utf8_lossy(&pending).into_owned());
                    pending.clear();
                }
                if byte != b'\n' {
                    pending.push(byte);
                }
            }
        }
        if !pending.is_empty() {
            let _ = lines.send(String::from_utf8_lossy(&pending).into_owned());
        }
    })
}

/// Keep at most [`CAPTURE_MAX_BYTES`]; beyond that raise `overflow` and keep
/// reading so the writer never blocks.
fn collect(mut stream: impl Read, overflow: &AtomicBool) -> Vec<u8> {
    let mut output = Vec::new();
    let mut buffer = [0; 8192];
    while let Ok(read) = stream.read(&mut buffer) {
        if read == 0 {
            break;
        }
        if output.len() + read > CAPTURE_MAX_BYTES {
            overflow.store(true, Ordering::Relaxed);
        } else {
            output.extend_from_slice(&buffer[..read]);
        }
    }
    output
}

/// Keep the first [`CAPTURE_MAX_BYTES`], raising `dropped` when later bytes
/// go; the rest is read to its end, so the command never blocks on a full
/// pipe.
fn collect_head(mut stream: impl Read, dropped: &AtomicBool) -> Vec<u8> {
    let mut output = Vec::new();
    let mut buffer = [0; 8192];
    while let Ok(read) = stream.read(&mut buffer) {
        if read == 0 {
            break;
        }
        let room = CAPTURE_MAX_BYTES.saturating_sub(output.len());
        output.extend_from_slice(&buffer[..read.min(room)]);
        if read > room {
            dropped.store(true, Ordering::Relaxed);
        }
    }
    output
}

/// Keep the newest [`CAPTURE_MAX_BYTES`], raising `dropped` when older bytes go.
fn collect_tail(mut stream: impl Read, dropped: &AtomicBool) -> Vec<u8> {
    let mut output = std::collections::VecDeque::new();
    let mut buffer = [0; 8192];
    while let Ok(read) = stream.read(&mut buffer) {
        if read == 0 {
            break;
        }
        output.extend(&buffer[..read]);
        let excess = output.len().saturating_sub(CAPTURE_MAX_BYTES);
        if excess > 0 {
            output.drain(..excess);
            dropped.store(true, Ordering::Relaxed);
        }
    }
    output.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The head keeps the first bytes and the tail the last, each saying
    /// when it dropped any.
    #[test]
    fn a_head_keeps_the_first_bytes_and_a_tail_the_last() {
        let stream: Vec<u8> = (0..CAPTURE_MAX_BYTES + 10)
            .map(|index| u8::try_from(index % 251).unwrap())
            .collect();
        let dropped = AtomicBool::new(false);
        let head = collect_head(stream.as_slice(), &dropped);
        assert_eq!(head, stream[..CAPTURE_MAX_BYTES]);
        assert!(dropped.load(Ordering::Relaxed));
        let dropped = AtomicBool::new(false);
        let tail = collect_tail(stream.as_slice(), &dropped);
        assert_eq!(tail, stream[10..]);
        assert!(dropped.load(Ordering::Relaxed));
        let dropped = AtomicBool::new(false);
        assert_eq!(collect_head(&b"short"[..], &dropped), b"short");
        assert!(!dropped.load(Ordering::Relaxed));
    }
}
