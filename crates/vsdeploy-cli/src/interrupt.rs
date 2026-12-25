//! Signals while local work holds temporary files and a process: Ctrl-C ends
//! the work, not `vsd` at once, so nothing of it stays behind.
use std::{
    future::{Future, poll_fn},
    io,
    process::exit,
    sync::Mutex,
    task::Poll,
};
use tokio::{
    signal::unix::{Signal, SignalKind, signal},
    task::AbortHandle,
};
use vsdeploy_project::ProjectError;

/// What answers Ctrl-C from the first [`Interrupts::stoppable`] work until
/// someone else does. A process that listened to a signal once is no longer
/// ended by it.
#[derive(Debug, Default)]
pub(crate) struct Interrupts(Mutex<Option<AbortHandle>>);

impl Interrupts {
    /// Do `work` unless a signal asks to stop: then it is dropped, which
    /// makes it clean up.
    pub(crate) async fn stoppable<T>(
        &self,
        work: impl Future<Output = Result<T, ProjectError>>,
    ) -> Result<T, ProjectError> {
        let mut interrupt = [signal(SignalKind::interrupt())?];
        // The terminal went away, or the process is told to end.
        let mut end = [
            signal(SignalKind::hangup())?,
            signal(SignalKind::terminate())?,
        ];
        let result = tokio::select! {
            biased;
            result = work => result,
            () = any(&mut interrupt) => return Err(ProjectError::Interrupted),
            () = any(&mut end) => return Err(ProjectError::Interrupted),
        };
        // Tasks of their own: the rest of the command does not look at these
        // signals.
        tokio::spawn(async move {
            any(&mut end).await;
            exit(1)
        });
        let interrupt = tokio::spawn(async move {
            any(&mut interrupt).await;
            exit(130)
        });
        if let Some(earlier) = self.replace(Some(interrupt.abort_handle())) {
            earlier.abort();
        }
        result
    }

    /// Ctrl-C for the caller, from now on.
    pub(crate) fn take_over(&self) -> io::Result<Signal> {
        let signal = signal(SignalKind::interrupt())?;
        if let Some(task) = self.replace(None) {
            task.abort();
        }
        Ok(signal)
    }

    fn replace(&self, task: Option<AbortHandle>) -> Option<AbortHandle> {
        let mut held = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::replace(&mut held, task)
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
