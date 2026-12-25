//! A person's Ctrl-C, or a front end's own way to stop a command. The
//! command ends where it is and says what that means for the operation at
//! hand; operations the server accepted go on (D7).
use std::sync::Arc;
use tokio::sync::watch;

/// Tells a command to stop waiting. Clones are one signal.
#[derive(Clone, Debug)]
pub struct Interrupt(Arc<watch::Sender<bool>>);
impl Default for Interrupt {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(false)))
    }
}
impl Interrupt {
    /// Interrupt the command; it stays interrupted.
    pub fn raise(&self) {
        self.0.send_replace(true);
    }

    pub(crate) fn raised(&self) -> bool {
        *self.0.borrow()
    }

    /// What `work` answers, or `None` when the interrupt comes first.
    pub(crate) async fn or<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let mut signal = self.0.subscribe();
        tokio::select! {
            biased;
            _ = signal.wait_for(|raised| *raised) => None,
            answer = work => Some(answer),
        }
    }
}
