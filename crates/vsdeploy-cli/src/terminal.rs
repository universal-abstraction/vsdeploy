//! This machine's terminal while a command on the server has it: keys go
//! there as they are typed, and whatever ends `vsd` gives the terminal back
//! as it was.
use crate::error::Result;
use rustix::termios::{OptionalActions, Termios, tcgetattr, tcsetattr};
use std::{
    io::{IsTerminal, Read},
    os::fd::AsFd,
    sync::{Arc, Mutex, PoisonError},
};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::mpsc,
};
use vsdeploy_domain::exec::TerminalSize;
use vsdeploy_workspace::exec::INPUT_MAX;

/// Whether a command can have the terminal: both its input and its output
/// are one.
pub(crate) fn present() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

pub(crate) fn size() -> TerminalSize {
    let size = terminal_size::terminal_size_of(std::io::stdout());
    size.map_or(
        TerminalSize {
            rows: 24,
            columns: 80,
        },
        |(width, height)| TerminalSize {
            rows: height.0,
            columns: width.0,
        },
    )
}

/// How the terminal was before; `None` once it is so again.
type Before = Arc<Mutex<Option<Termios>>>;

/// The terminal passes everything on until this is dropped.
pub(crate) struct Raw(Before);
impl Raw {
    /// Ctrl-C and the other keys belong to the command on the server from
    /// here on. A signal that ends `vsd` still ends it.
    pub(crate) fn enter() -> Result<Self> {
        let before = tcgetattr(std::io::stdin()).map_err(std::io::Error::from)?;
        let raw = Self(Arc::new(Mutex::new(Some(before.clone()))));
        let ending = [
            (SignalKind::interrupt(), 2),
            (SignalKind::terminate(), 15),
            (SignalKind::hangup(), 1),
        ];
        for (kind, number) in ending {
            let mut signal = signal(kind)?;
            let before = Arc::clone(&raw.0);
            tokio::spawn(async move {
                signal.recv().await;
                restore(&before);
                std::process::exit(128 + number);
            });
        }
        let mut changed = before;
        changed.make_raw();
        set(&changed)?;
        Ok(raw)
    }
}
impl Drop for Raw {
    fn drop(&mut self) {
        restore(&self.0);
    }
}

fn restore(before: &Before) {
    let before = before.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(before) = before {
        let _ = set(&before);
    }
}

fn set(attributes: &Termios) -> std::io::Result<()> {
    tcsetattr(std::io::stdin().as_fd(), OptionalActions::Drain, attributes)?;
    Ok(())
}

/// The size of the terminal each time it changes.
pub(crate) fn sizes() -> Result<mpsc::Receiver<TerminalSize>> {
    let mut changed = signal(SignalKind::window_change())?;
    let (sender, sizes) = mpsc::channel(1);
    tokio::spawn(async move {
        while changed.recv().await.is_some() {
            if sender.send(size()).await.is_err() {
                break;
            }
        }
    });
    Ok(sizes)
}

/// Standard input as it comes, on a thread of its own: a read nobody waits
/// for any more does not hold the process. It ends where the input does, or
/// with the error that keeps the rest of it from being read.
pub(crate) fn input() -> mpsc::Receiver<std::io::Result<Vec<u8>>> {
    let (sender, input) = mpsc::channel(4);
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buffer = vec![0; INPUT_MAX];
        loop {
            match stdin.read(&mut buffer) {
                Ok(read @ 1..) => {
                    if sender.blocking_send(Ok(buffer[..read].to_vec())).is_err() {
                        break;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Ok(0) => break,
                Err(error) => {
                    let _ = sender.blocking_send(Err(error));
                    break;
                }
            }
        }
    });
    input
}
