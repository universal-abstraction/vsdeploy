//! Recovery of operations whose worker is gone (D5, D47, invariant 10): an
//! unfinished operation whose workspace lock is free and whose launcher sees
//! nothing running is interrupted, never resumed, once the backend ended what
//! it left at work. Sessions run it when they start and while a client waits
//! for such an operation; it is safe to run in several processes at once.
use super::{Pipeline, PipelineError, WorkFor, WorkspaceLock};
use crate::store::{operations as journal, payloads};
use std::collections::BTreeMap;
use vsdeploy_backend::{Launcher, Quiescence};
use vsdeploy_domain::OperationId;

/// What recovery asks of the backend.
pub struct Recovery<'a> {
    pub launcher: &'a dyn Launcher,
    pub quiescence: &'a dyn Quiescence,
    /// What the backend runs is logged to each operation's own log.
    pub work_for: WorkFor<'a>,
}

/// What a recovery did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Recovered {
    pub interrupted: Vec<OperationId>,
    /// Unfinished operations that could not be recovered, and why. Each stays
    /// unfinished, and so keeps only its own Installation busy, until a later
    /// recovery succeeds.
    pub left: BTreeMap<OperationId, String>,
}

impl Pipeline<'_> {
    /// Interrupt every abandoned operation, and clean up after finished ones
    /// that left their workspace.
    pub fn recover(&mut self, recovery: &mut Recovery<'_>) -> Result<Recovered, PipelineError> {
        let unfinished = journal::unfinished_ids(&*self.store.read()?)?;
        let mut recovered = Recovered::default();
        for id in &unfinished {
            match self.recover_one(*id, recovery) {
                Ok(true) => recovered.interrupted.push(*id),
                Ok(false) => {}
                Err(error) => {
                    recovered.left.insert(*id, error.to_string());
                }
            }
        }
        for id in payloads::workspaces(self.store.root())? {
            if !unfinished.contains(&id) {
                // It keeps nothing busy; the next recovery tries again.
                let _ = self.recover_one(id, recovery);
            }
        }
        Ok(recovered)
    }

    /// End an operation nobody handles; whether it is interrupted now.
    fn recover_one(
        &mut self,
        id: OperationId,
        recovery: &mut Recovery<'_>,
    ) -> Result<bool, PipelineError> {
        let Some(_lock) = WorkspaceLock::try_acquire(self.store.root(), id)? else {
            return Ok(false);
        };
        // Its worker may have finished it before the lock was free.
        let found = journal::get(&*self.store.read()?, self.store.info().id, id)?;
        let Some(operation) = found else {
            // Its acceptance died before it was stored: nothing ran.
            payloads::remove_workspace(self.store.root(), id)?;
            return Ok(false);
        };
        let mut work = (recovery.work_for)(id)?;
        let running = recovery.launcher.running(id, work.as_mut());
        if running.map_err(PipelineError::Launcher)? {
            return Ok(false);
        }
        let settled = recovery.quiescence.settle(id, work.as_mut());
        settled.map_err(PipelineError::Unsettled)?;
        let abandoned = !operation.is_finished();
        if abandoned {
            self.interrupt(id)?;
        }
        payloads::remove_workspace(self.store.root(), id)?;
        Ok(abandoned)
    }
}
