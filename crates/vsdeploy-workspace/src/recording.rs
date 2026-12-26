//! The record of a command's operations in the context journal of the
//! working copy it runs in (D31): what is sent makes the command's context
//! the current one, and an outcome moves the entry it was sent with,
//! whichever command learns it (D33). A command that changed nothing gives
//! the current context back.
use crate::workdir::context::{Change, Context, ContextError, Journal};
use std::collections::BTreeSet;
use vsdeploy_domain::{
    OperationId,
    operation::{OperationKind, OperationState},
};
use vsdeploy_protocol::OperationView;

#[derive(Debug)]
pub(crate) struct Recording {
    journal: Journal,
    /// What the command's own operations are recorded with; without it they
    /// are not.
    context: Option<Context>,
    /// The operation the command sent last with `context`.
    sent: Option<OperationId>,
    /// The entry that was the top before the command.
    before: Option<u32>,
    /// An operation of the command made what the context now names.
    made: bool,
}
impl Recording {
    pub(crate) fn new(journal: Journal) -> Self {
        Self {
            journal,
            context: None,
            sent: None,
            before: None,
            made: false,
        }
    }

    /// Record the operations sent from here on with `context`.
    pub(crate) fn begin(&mut self, context: Context) {
        self.context = Some(context);
        self.sent = None;
        self.before = None;
        self.made = false;
    }

    /// The first accepted operation makes the context the current one; a
    /// further one of the same command stays with its entry, so a choice
    /// another terminal made meanwhile is not taken back.
    pub(crate) fn accepted(&mut self, operation: OperationId) -> Result<(), ContextError> {
        let Some(context) = self.context.clone() else {
            return Ok(());
        };
        let change = if self.sent.is_some() {
            Change::Sent { context, operation }
        } else {
            let entries = self.journal.read()?;
            self.before = entries.and_then(|entries| entries.top().map(|top| top.serial));
            Change::Use {
                context,
                operation: Some(operation),
            }
        };
        self.journal.apply(&[change], false)?;
        self.sent = Some(operation);
        Ok(())
    }

    /// Record an outcome in the entry its operation was sent with. What the
    /// command's own operation made is its context's from here on; when that
    /// operation was refused, the command has nothing to be the context for.
    pub(crate) fn learned(&mut self, view: &OperationView) -> Result<(), ContextError> {
        let context = self.journal.learned(view)?;
        if self.sent != Some(view.operation) {
            return Ok(());
        }
        let succeeded = matches!(view.state, OperationState::Succeeded { .. });
        if let Some(context) = context {
            let moved = self.context.as_ref().is_some_and(|own| !own.same(&context));
            // A chain takes back what it made by removing it.
            self.made =
                succeeded && view.kind != OperationKind::RevisionRemove && (self.made || moved);
            self.context = Some(context);
        }
        if !succeeded && view.state.left_what_runs(view.kind) {
            self.left_nothing()?;
        }
        Ok(())
    }

    /// The command ended and changed nothing: unless it made something, the
    /// context is what it was before it.
    pub(crate) fn left_nothing(&mut self) -> Result<(), ContextError> {
        if self.made {
            return Ok(());
        }
        if let (Some(from), Some(to)) = (self.context.clone(), self.before.take()) {
            self.journal.apply(&[Change::Back { from, to }], false)?;
        }
        Ok(())
    }

    /// The operations whose outcome the journal does not have yet.
    pub(crate) fn awaited(&self) -> Result<BTreeSet<OperationId>, ContextError> {
        Ok(self
            .journal
            .read()?
            .map_or_else(BTreeSet::new, |entries| entries.awaited().collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{StoreId, workdir::WorkingCopy};

    /// The first operation the server accepts makes the command's context
    /// the current one, further operations of the command stay with its
    /// entry, and a working copy without a journal stays without one.
    #[test]
    fn accepted_operations_are_recorded_with_the_commands_context() {
        let directory = tempfile::tempdir().unwrap();
        let copy =
            WorkingCopy::new(directory.path().to_path_buf(), crate::ProjectId::generate()).unwrap();
        let journal = copy.journal().unwrap();
        let context = Context::of("box/main".parse().unwrap(), StoreId::generate());
        let mut recording = Recording::new(journal.clone());
        let [cancel, first, second] = [(); 3].map(|()| OperationId::generate());
        recording.begin(context.clone());
        recording.accepted(first).unwrap();
        assert_eq!(journal.read().unwrap(), None, "a CI checkout gets none");

        journal.create().unwrap();
        let mut unnamed = Recording::new(journal.clone());
        unnamed.accepted(cancel).unwrap();
        assert_eq!(journal.read().unwrap().unwrap().top(), None);
        recording.begin(context);
        recording.accepted(first).unwrap();
        let entries = journal.read().unwrap().unwrap();
        let top = entries.top().unwrap();
        assert_eq!((top.serial, top.operation), (1, Some(first)));
        // Another terminal chooses; the command's next operation does not
        // take that choice back.
        let chosen = Change::Use {
            context: Context::of("staging/main".parse().unwrap(), StoreId::generate()),
            operation: None,
        };
        journal.apply(&[chosen], false).unwrap();
        recording.accepted(second).unwrap();
        let entries = journal.read().unwrap().unwrap();
        assert_eq!(entries.top().unwrap().serial, 2);
        assert_eq!(entries.serial(1).unwrap().operation, Some(second));
        assert_eq!(recording.awaited().unwrap(), [second].into());
    }
}
