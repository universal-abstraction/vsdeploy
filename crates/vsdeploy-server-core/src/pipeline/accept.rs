//! Acceptance (invariants 1–3): a submission is stored before it is answered,
//! a repeated operation ID returns the stored operation only with the same
//! request digest, and the busy index refuses a second operation of an
//! Installation. Scope and access class are derived from the loaded subject,
//! and every object the command declares is checked in its scope (D27b).
//! A Cancel is accepted and finished in the same transaction: it records the
//! request on its target, whose handler stops at its next step.
//!
//! A refusal is a [`Refusal`], which only this module builds and only before
//! its transaction commits, so a reply built from it can promise that the
//! submission left nothing behind.
use super::{Missing, Pipeline, PipelineError, WorkspaceLock, check_project, named};
use crate::store::{
    StoreError, content, installations, networks, operations as journal, payloads, releases, scoped,
};
use rusqlite::Connection;
use vsdeploy_domain::{
    Digest, OperationId, ProjectId, StoreId,
    operation::{
        Access, AccessClass, NewOperation, Operation, OperationRequest, Scope, Subject,
        command::Cancel,
    },
};
use vsdeploy_protocol::Submission;

/// The answer to a submission.
#[derive(Debug)]
pub enum Accepted {
    /// The ID was accepted before with the same request: its stored state.
    Existing(Operation),
    /// Accepted and finished at once (Cancel).
    Done(Operation),
    /// Accepted: the caller starts its worker while it holds `lock`, then
    /// drops it, so recovery never mistakes it for an abandoned operation.
    Launch {
        operation: Operation,
        lock: WorkspaceLock,
    },
}

/// Why a submission has no accepted operation to answer with.
#[derive(Debug, thiserror::Error)]
pub enum NotAccepted {
    /// Refused before anything was committed: nothing of this submission
    /// was recorded, and the client may be told so (`NotAccepted`).
    #[error(transparent)]
    Refused(Refusal),
    /// Anything else, after which the outcome is not known (`Error`).
    #[error(transparent)]
    Failed(PipelineError),
}
impl NotAccepted {
    pub fn error(&self) -> &PipelineError {
        match self {
            Self::Refused(refusal) => &refusal.0,
            Self::Failed(error) => error,
        }
    }
    pub fn code(&self) -> vsdeploy_protocol::ErrorCode {
        self.error().code()
    }
}
impl From<StoreError> for NotAccepted {
    fn from(error: StoreError) -> Self {
        Self::Failed(PipelineError::Store(error))
    }
}
impl From<vsdeploy_domain::RuleError> for NotAccepted {
    fn from(error: vsdeploy_domain::RuleError) -> Self {
        decided(error.into())
    }
}

/// A decision of acceptance against the submission, taken before the commit.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct Refusal(PipelineError);
impl Refusal {
    pub fn error(&self) -> &PipelineError {
        &self.0
    }
}

/// A decision refuses the submission; a Store failure leaves its outcome
/// open, even before the commit, because it is not a decision.
fn decided(error: PipelineError) -> NotAccepted {
    match error {
        PipelineError::NotFound(_)
        | PipelineError::Ambiguous { .. }
        | PipelineError::ProjectMismatch { .. }
        | PipelineError::ProjectMissing
        | PipelineError::Rule(_)
        | PipelineError::Finished(_)
        | PipelineError::Invalid(_)
        | PipelineError::Refused(_)
        | PipelineError::Store(StoreError::Busy(_)) => NotAccepted::Refused(Refusal(error)),
        PipelineError::Store(_)
        | PipelineError::Launcher(_)
        | PipelineError::Unsettled(_)
        | PipelineError::Abandoned(_) => NotAccepted::Failed(error),
    }
}

impl Pipeline<'_> {
    pub fn accept(&mut self, submission: &Submission) -> Result<Accepted, NotAccepted> {
        let digest = submission
            .digest()
            .map_err(|error| decided(PipelineError::Invalid(error.to_string())))?;
        let id = submission.operation;
        let store = self.store.info().id;
        if let Some(existing) = journal::get(&*self.store.read()?, store, id)? {
            existing
                .check_resubmission(digest)
                .map_err(|error| decided(error.into()))?;
            return Ok(Accepted::Existing(existing));
        }
        if let OperationRequest::Cancel(cancel) = &submission.request {
            return self.accept_cancel(submission, digest, cancel);
        }
        let lock = WorkspaceLock::acquire(self.store.root(), id)?;
        let inserted = self.insert(submission, digest);
        // The workspace made for the lock stays only for an operation to run.
        let keep = matches!(&inserted, Ok((operation, _)) if !operation.is_finished());
        if !keep {
            payloads::remove_workspace(self.store.root(), id)?;
        }
        match inserted? {
            (operation, true) => Ok(Accepted::Launch { operation, lock }),
            (existing, false) => Ok(Accepted::Existing(existing)),
        }
    }

    /// Store a new operation (`true`), or return the one another session
    /// stored under this ID first (`false`).
    fn insert(
        &mut self,
        submission: &Submission,
        digest: Digest,
    ) -> Result<(Operation, bool), NotAccepted> {
        let now = self.clock.now();
        let store = self.store.info().id;
        let root = self.store.root().clone();
        let mut tx = self.store.write()?;
        if let Some(existing) = journal::get(&tx, store, submission.operation)? {
            existing
                .check_resubmission(digest)
                .map_err(|error| decided(error.into()))?;
            return Ok((existing, false));
        }
        let (scope, access) = derive(&tx, store, submission).map_err(decided)?;
        check_references(&tx, store, scope.project_id(), submission).map_err(decided)?;
        // Under the write lock, which the collection of content holds too:
        // the content cannot go between this check and the commit (D28).
        if let Some(content) = submission.request.info().content()
            && !content::is_stored(&root, &content)
        {
            return Err(decided(PipelineError::NotFound(Missing::Content(content))));
        }
        let operation = Operation::accept(NewOperation {
            id: submission.operation,
            request_digest: digest,
            request: submission.request.clone(),
            step_of: submission.step_of,
            scope,
            access,
            server_version: self.version.clone(),
            accepted_at: now,
        })
        .map_err(|error| decided(error.into()))?;
        journal::insert(&mut tx, &operation).map_err(|error| decided(error.into()))?;
        if let Some(content) = submission.request.info().content() {
            content::claim(&root, operation.id(), &content)?;
        }
        tx.commit()?;
        Ok((operation, true))
    }

    fn accept_cancel(
        &mut self,
        submission: &Submission,
        digest: Digest,
        cancel: &Cancel,
    ) -> Result<Accepted, NotAccepted> {
        let now = self.clock.now();
        let store = self.store.info().id;
        let mut tx = self.store.write()?;
        if let Some(existing) = journal::get(&tx, store, submission.operation)? {
            existing
                .check_resubmission(digest)
                .map_err(|error| decided(error.into()))?;
            return Ok(Accepted::Existing(existing));
        }
        let mut target =
            subject_operation(&tx, store, submission, cancel.operation).map_err(decided)?;
        if target.is_finished() {
            return Err(decided(PipelineError::Finished(target.id())));
        }
        let mut operation = Operation::accept(NewOperation {
            id: submission.operation,
            request_digest: digest,
            request: submission.request.clone(),
            step_of: submission.step_of,
            scope: target.scope(),
            access: target.access(),
            server_version: self.version.clone(),
            accepted_at: now,
        })?;
        target.request_cancel(operation.id(), now)?;
        let mut running = operation.running::<Cancel>()?;
        running.record()?;
        running.succeed((), now)?;
        journal::save_state(&mut tx, &target)?;
        journal::insert(&mut tx, &operation)?;
        tx.commit()?;
        Ok(Accepted::Done(operation))
    }
}

/// Every object the command declares, each in its scope (D27b).
fn check_references(
    db: &Connection,
    store: StoreId,
    project: Option<ProjectId>,
    submission: &Submission,
) -> Result<(), PipelineError> {
    for reference in submission.request.info().references() {
        if !scoped::exists(db, store, project, reference)? {
            return Err(PipelineError::NotFound(Missing::Reference(reference)));
        }
    }
    Ok(())
}

/// Load the subject, check its Project and derive scope and access class.
fn derive(
    db: &Connection,
    store: StoreId,
    submission: &Submission,
) -> Result<(Scope, AccessClass), PipelineError> {
    let info = submission.request.info();
    let expected = submission.expected_project;
    let (scope, subject_access) = match info.subject() {
        Subject::Store => (Scope::store(store), None),
        Subject::Network(id) => {
            networks::get(db, id)?.ok_or(PipelineError::NotFound(Missing::Network(id)))?;
            (Scope::store(store), None)
        }
        Subject::Project => (Scope::project(store, named(expected)?), None),
        Subject::Release(id) => {
            let release =
                releases::get(db, id)?.ok_or(PipelineError::NotFound(Missing::Release(id)))?;
            check_project(expected, Some(release.project_id()))?;
            (Scope::project(store, release.project_id()), None)
        }
        Subject::Installation(id) => {
            let installation = installations::get(db, id)?
                .ok_or(PipelineError::NotFound(Missing::Installation(id)))?;
            check_project(expected, Some(installation.project_id()))?;
            let project = installation.project_id();
            (Scope::installation(store, project, id), None)
        }
        Subject::Operation(id) => {
            let target = subject_operation(db, store, submission, id)?;
            (target.scope(), Some(target.access()))
        }
    };
    let access = match (info.access(), subject_access) {
        (Access::Class(class), _) | (Access::OfSubject, Some(class)) => class,
        (Access::OfSubject, None) => {
            return Err(PipelineError::Invalid(
                "the command takes the access class of an operation".to_owned(),
            ));
        }
    };
    Ok((scope, access))
}

fn subject_operation(
    db: &Connection,
    store: StoreId,
    submission: &Submission,
    id: OperationId,
) -> Result<Operation, PipelineError> {
    let operation =
        journal::get(db, store, id)?.ok_or(PipelineError::NotFound(Missing::Operation(id)))?;
    check_project(submission.expected_project, operation.scope().project_id())?;
    Ok(operation)
}
