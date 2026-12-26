//! What this machine has not learned yet about its own operations. A push,
//! a publish or a copy that was not waited for leaves its effect on the
//! configuration copy open in its ticket (D33). A command that decides by
//! what the copy says asks the server about those operations first, so its
//! decision is about the copy as it is, not as it was when they were sent.
use crate::{
    error::{Result, WorkspaceError},
    link::Link,
    ticket::Ticket,
    workdir::copy::LocalCopy,
};
use vsdeploy_domain::{OperationId, operation::OperationKind};
use vsdeploy_protocol::OperationView;

/// The operations this machine sent that still run and will change a copy.
#[derive(Debug, Default)]
pub(crate) struct Running(Vec<OperationView>);
impl Running {
    pub(crate) fn operations(&self) -> impl Iterator<Item = OperationId> {
        self.0.iter().map(|view| view.operation)
    }

    /// Refuse while an operation of a kind `matters` accepts runs.
    pub(crate) fn none(
        self,
        copy: &LocalCopy,
        matters: impl Fn(OperationKind) -> bool,
    ) -> Result<()> {
        match self.0.into_iter().find(|view| matters(view.kind)) {
            None => Ok(()),
            Some(operation) => Err(WorkspaceError::CopyAwaits {
                copy: copy.of_installation(),
                operation: Box::new(operation),
            }),
        }
    }
}

impl Link {
    /// Learn the outcome of every operation this machine sent whose effect
    /// on `copy` is open, and apply it. One whose effect cannot be applied
    /// is an error: the copy would say something else than it knows.
    pub(crate) async fn catch_up(&mut self, copy: &LocalCopy) -> Result<Running> {
        let mut running = Running::default();
        for ticket in self.open_effects_on(copy)? {
            // Without a record on the server nothing happened yet, and a
            // submission that got lost never will.
            let Some(view) = self.known(ticket.operation).await? else {
                continue;
            };
            if view.finished_at.is_none() {
                running.0.push(view);
            } else if self.tickets.load(ticket.operation)?.effect.is_some() {
                return Err(WorkspaceError::CopyBehind {
                    copy: copy.of_installation(),
                    operation: ticket.operation,
                });
            }
        }
        Ok(running)
    }

    fn open_effects_on(&self, copy: &LocalCopy) -> Result<Vec<Ticket>> {
        let (store, project) = (self.endpoint.store(), self.project);
        let mut tickets = self.tickets.list(false)?.tickets;
        tickets.retain(|ticket| {
            (ticket.store, ticket.project) == (store, project)
                && ticket.changes().as_ref() == Some(copy)
        });
        Ok(tickets)
    }
}
