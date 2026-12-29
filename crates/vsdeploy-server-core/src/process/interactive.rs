//! A native command whose streams somebody else is at the other end of
//! (`vsd exec`): started like every other one, in its own process group with
//! the minimal environment, but on a terminal or on pipes that its caller
//! reads and writes. It has no time limit and no log.
use super::ProcessWork;
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    process::{Pid, Signal, WaitId, WaitIdOptions, kill_process, kill_process_group, waitid},
    pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt},
    termios::{OptionalActions, Winsize, tcgetattr, tcsetattr, tcsetwinsize},
};
use std::{
    fs::File,
    io::{Read, Write},
    os::fd::OwnedFd,
    process::{Child, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use vsdeploy_backend::{NativeCommand, RunError};
use vsdeploy_domain::exec::TerminalSize;

/// How long the output of a command that ended may stay silent before it is
/// taken as over: only a process that outlived the command holds it open.
const HELD: Timespec = Timespec {
    tv_sec: 1,
    tv_nsec: 0,
};

const EIO: i32 = rustix::io::Errno::IO.raw_os_error();

/// What a command reads and writes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Streams {
    /// A terminal of this size for all three streams.
    pub(crate) terminal: Option<TerminalSize>,
    /// Without a terminal: whether standard input is a pipe or empty.
    pub(crate) input: bool,
}

/// One output of the command. It ends when the command and everything that
/// inherited the stream are gone, or soon after the command itself.
pub(crate) struct Output {
    stream: File,
    terminal: bool,
    exited: Arc<AtomicBool>,
}
impl Output {
    /// The next bytes; 0 is the end. After an error there may be more that
    /// nobody will read.
    pub(crate) fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        loop {
            // Asked before the wait: what a command wrote is there once it
            // has ended, so silence afterwards is the end.
            let exited = self.exited.load(Ordering::Acquire);
            let mut ready = [PollFd::new(&self.stream, PollFlags::IN)];
            match poll(&mut ready, Some(&HELD)) {
                Ok(0) if exited => return Ok(0),
                Ok(0) | Err(rustix::io::Errno::INTR) => continue,
                Ok(_) => {}
                Err(error) => return Err(error.into()),
            }
            match self.stream.read(buffer) {
                Ok(read) => return Ok(read),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                // A terminal nobody holds any more ends so.
                Err(error) if self.terminal && error.raw_os_error() == Some(EIO) => return Ok(0),
                Err(error) => return Err(error),
            }
        }
    }
}

/// The running command and the ends of its streams.
pub(crate) struct Interactive {
    pub(crate) input: Option<File>,
    pub(crate) output: Option<Output>,
    /// `None` with a terminal, which has one output.
    pub(crate) errors: Option<Output>,
    pub(crate) process: Process,
}

/// The process itself: whoever holds this may resize its terminal, end it and
/// learn its exit code.
pub(crate) struct Process {
    child: Child,
    group: Pid,
    terminal: Option<File>,
    exited: Arc<AtomicBool>,
}
impl Process {
    /// Call `then` on a thread of its own once the command has ended.
    pub(crate) fn when_ended(&self, then: impl FnOnce() + Send + 'static) {
        let (group, exited) = (self.group, Arc::clone(&self.exited));
        std::thread::spawn(move || {
            // Not reaped here, so its ID stays its own until `finish`.
            let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
            while let Err(rustix::io::Errno::INTR) = waitid(WaitId::Pid(group), options) {}
            exited.store(true, Ordering::Release);
            then();
        });
    }

    pub(crate) fn exited(&self) -> bool {
        self.exited.load(Ordering::Acquire)
    }

    /// Give the terminal another size and tell the command, which is not in
    /// the foreground of it and would not hear by itself.
    pub(crate) fn resize(&self, size: TerminalSize) {
        if let Some(terminal) = &self.terminal
            && tcsetwinsize(terminal, winsize(size)).is_ok()
            && !self.exited()
        {
            let _ = kill_process(self.group, Signal::WINCH);
        }
    }

    /// Kill the native command and its group. What it had others start is the
    /// backend's to end.
    pub(crate) fn kill(&self) {
        let _ = kill_process_group(self.group, Signal::KILL);
    }

    /// The exit code; `None` when a signal ended it. Waits for its end.
    pub(crate) fn finish(mut self) -> Option<i32> {
        self.child.wait().ok().and_then(|status| status.code())
    }
}

fn winsize(size: TerminalSize) -> Winsize {
    Winsize {
        ws_row: size.rows,
        ws_col: size.columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

/// A new terminal: the side of its user, then the side of the command.
fn terminal(size: TerminalSize) -> std::io::Result<(File, File)> {
    let user = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
    grantpt(&user)?;
    unlockpt(&user)?;
    let name = ptsname(&user, Vec::new())?;
    let flags = rustix::fs::OFlags::RDWR | rustix::fs::OFlags::NOCTTY | rustix::fs::OFlags::CLOEXEC;
    let command = rustix::fs::open(name.as_c_str(), flags, rustix::fs::Mode::empty())?;
    // Raw from the start: the container has a terminal of its own that echoes
    // and edits, and what is typed before the command is ready must not be
    // echoed twice.
    let mut attributes = tcgetattr(&command)?;
    attributes.make_raw();
    tcsetattr(&command, OptionalActions::Now, &attributes)?;
    tcsetwinsize(&user, winsize(size))?;
    Ok((user.into(), command.into()))
}

impl ProcessWork<'_> {
    /// Start `command` on `streams`. Nothing is logged: its words may hold
    /// secrets.
    pub(crate) fn interact(
        &self,
        command: &NativeCommand,
        streams: Streams,
    ) -> Result<Interactive, RunError> {
        let failed = |error: std::io::Error| RunError::Start(error.to_string());
        let mut process = self.command(command);
        let user = if let Some(size) = streams.terminal {
            let (user, side) = terminal(size).map_err(failed)?;
            let ends = [user.try_clone(), user.try_clone()];
            let [input, output] = ends.map(|end| end.map_err(failed));
            process
                .stdin(side.try_clone().map_err(failed)?)
                .stdout(side.try_clone().map_err(failed)?)
                .stderr(side);
            Some((user, input?, output?))
        } else {
            let input = if streams.input {
                Stdio::piped()
            } else {
                Stdio::null()
            };
            process
                .stdin(input)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            None
        };
        let mut child = process.spawn().map_err(failed)?;
        // Our copies of the command's side of the terminal: while they are
        // open, its output never ends.
        drop(process);
        let exited = Arc::new(AtomicBool::new(false));
        let output = |stream: File| Output {
            stream,
            terminal: streams.terminal.is_some(),
            exited: Arc::clone(&exited),
        };
        let file = |stream: OwnedFd| File::from(stream);
        let (terminal, input, out, errors) = match user {
            Some((user, input, output)) => (Some(user), Some(input), Some(output), None),
            None => (
                None,
                child.stdin.take().map(|stream| file(stream.into())),
                child.stdout.take().map(|stream| file(stream.into())),
                child.stderr.take().map(|stream| file(stream.into())),
            ),
        };
        Ok(Interactive {
            input,
            output: out.map(output),
            errors: errors.map(output),
            process: Process {
                group: Pid::from_child(&child),
                child,
                terminal,
                exited,
            },
        })
    }
}

/// Write all of `bytes`; whether the command still takes input.
pub(crate) fn write(input: &mut File, bytes: &[u8]) -> bool {
    input.write_all(bytes).is_ok()
}
