//! Signals while local work holds temporary files and a process: Ctrl-C ends
//! the work, not `vsd` at once, so nothing of it stays behind.
use std::{
    future::{Future, poll_fn},
    io,
    process::exit,
    sync::{Mutex, MutexGuard, PoisonError},
    task::Poll,
};
use tokio::{
    signal::unix::{Signal, SignalKind, signal},
    task::AbortHandle,
};
use vsdeploy_project::ProjectError;

/// What answers Ctrl-C and SIGTERM. A process that listened to a signal once
/// is no longer ended by it, so from then on something always does.
#[derive(Debug, Default)]
pub(crate) struct Interrupts(Mutex<Answering>);

#[derive(Debug, Default)]
struct Answering {
    /// The task that ends the process at a signal, until someone takes over.
    task: Option<AbortHandle>,
    /// [`Interrupts::take_over`] was called: the caller answers.
    taken: bool,
    /// Another program has the terminal and Ctrl-C with it.
    lent: bool,
}

impl Answering {
    fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// The signals that ask a command to end where it stands.
pub(crate) struct Signals {
    interrupt: Signal,
    terminate: Signal,
}
impl Signals {
    /// The next signal that is for vsd.
    pub(crate) async fn next(&mut self, interrupts: &Interrupts) {
        poll_fn(|context| {
            let mut came = self.terminate.poll_recv(context).is_ready();
            while self.interrupt.poll_recv(context).is_ready() {
                came |= !interrupts.held().lent;
            }
            if came { Poll::Ready(()) } else { Poll::Pending }
        })
        .await;
    }
}

impl Interrupts {
    /// Do `work` unless a signal asks to stop: then it is dropped, which
    /// makes it clean up.
    pub(crate) async fn stoppable<T>(
        &self,
        work: impl Future<Output = Result<T, ProjectError>>,
    ) -> Result<T, ProjectError> {
        let mut ask = [
            signal(SignalKind::interrupt())?,
            signal(SignalKind::terminate())?,
        ];
        // The terminal went away.
        let mut gone = [signal(SignalKind::hangup())?];
        let result = tokio::select! {
            biased;
            result = work => result,
            () = any(&mut ask) => return Err(ProjectError::Interrupted),
            () = any(&mut gone) => return Err(ProjectError::Interrupted),
        };
        // Tasks of their own: the rest of the command does not look at these
        // signals.
        tokio::spawn(async move {
            any(&mut gone).await;
            exit(1)
        });
        self.end_at(ask);
        result
    }

    /// Ctrl-C and SIGTERM for the caller, from now on.
    pub(crate) fn take_over(&self) -> io::Result<Signals> {
        let signals = Signals {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
        };
        let mut held = self.held();
        held.taken = true;
        held.stop();
        Ok(signals)
    }

    /// Do `work`, a program that has the terminal: Ctrl-C reaches both of
    /// them there and is the program's. SIGTERM is still for vsd.
    pub(crate) async fn lent_to<T>(&self, work: impl Future<Output = T>) -> io::Result<T> {
        let mut interrupt = [signal(SignalKind::interrupt())?];
        let mut terminate = [signal(SignalKind::terminate())?];
        {
            let mut held = self.held();
            held.lent = true;
            held.stop();
        }
        tokio::pin!(work);
        let answer = loop {
            tokio::select! {
                biased;
                answer = &mut work => break answer,
                () = any(&mut interrupt) => {}
                () = any(&mut terminate) => {
                    if !self.held().taken {
                        exit(i32::from(crate::progress::INTERRUPTED));
                    }
                }
            }
        };
        self.held().lent = false;
        let ask = [
            signal(SignalKind::interrupt())?,
            signal(SignalKind::terminate())?,
        ];
        self.end_at(ask);
        Ok(answer)
    }

    /// End the process at the next of these signals, unless someone answers
    /// them.
    fn end_at(&self, mut signals: [Signal; 2]) {
        let mut held = self.held();
        held.stop();
        if !held.taken {
            let task = tokio::spawn(async move {
                any(&mut signals).await;
                exit(i32::from(crate::progress::INTERRUPTED))
            });
            held.task = Some(task.abort_handle());
        }
    }

    fn held(&self) -> MutexGuard<'_, Answering> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

async fn any(signals: &mut [Signal]) {
    poll_fn(|context| {
        let came = signals
            .iter_mut()
            .any(|signal| signal.poll_recv(context).is_ready());
        if came { Poll::Ready(()) } else { Poll::Pending }
    })
    .await;
}
