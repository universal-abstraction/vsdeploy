//! The operation journal record and its state transitions.
use super::{
    Access, AccessClass, CancelRequest, Command, OperationRequest, OperationState, Phase, Scope,
    StepOf,
};
use crate::{
    Notice,
    id::OperationId,
    rule::RuleError,
    value::{Digest, Reason, Timestamp, Version},
};
use std::marker::PhantomData;

/// Input of [`Operation::accept`]: the submitted request and the facts the
/// server derived from its loaded subject.
#[derive(Clone, Debug)]
pub struct NewOperation {
    pub id: OperationId,
    pub request_digest: Digest,
    pub request: OperationRequest,
    /// The command it is a step of, if that is several operations.
    pub step_of: Option<StepOf>,
    pub scope: Scope,
    pub access: AccessClass,
    pub server_version: Version,
    pub accepted_at: Timestamp,
}

/// The persisted form of an [`Operation`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationRecord {
    pub id: OperationId,
    pub request_digest: Digest,
    pub request: OperationRequest,
    /// The command it is a step of, if that is several operations.
    pub step_of: Option<StepOf>,
    pub scope: Scope,
    pub access: AccessClass,
    pub state: OperationState,
    /// Set by a Cancel while the operation was unfinished; the handler stops
    /// at its next step.
    pub cancel: Option<CancelRequest>,
    /// What it came across that is no failure, in the order it happened.
    pub notices: Vec<Notice>,
    pub server_version: Version,
    pub accepted_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Operation(OperationRecord);
impl Operation {
    /// Accept a request whose derived scope and access class fit its command.
    pub fn accept(new: NewOperation) -> Result<Self, RuleError> {
        Self::restore(OperationRecord {
            id: new.id,
            request_digest: new.request_digest,
            request: new.request,
            step_of: new.step_of,
            scope: new.scope,
            access: new.access,
            state: OperationState::Accepted,
            cancel: None,
            notices: Vec::new(),
            server_version: new.server_version,
            accepted_at: new.accepted_at,
            finished_at: None,
        })
    }

    /// Load a stored operation. Refuses a scope or access class that does not
    /// fit the command's subject and access rule, a phase or result of another
    /// command, and a finish time that does not match the state.
    pub fn restore(record: OperationRecord) -> Result<Self, RuleError> {
        let info = record.request.info();
        if !info.subject().lies_in(record.scope) {
            return Err(RuleError::Scope);
        }
        let access_fits = match info.access() {
            Access::Class(class) => class == record.access,
            Access::OfSubject => true,
        };
        let (phase, result, terminal) = match &record.state {
            OperationState::Accepted => (None, None, false),
            OperationState::Running { phase } => (Some(*phase), None, false),
            OperationState::Succeeded { result } => (None, Some(result), true),
            OperationState::Failed { phase, .. }
            | OperationState::Interrupted { phase }
            | OperationState::Unknown { phase } => (*phase, None, true),
        };
        let consistent = access_fits
            && record.cancel.is_none_or(|cancel| cancel.by != record.id)
            && phase.is_none_or(|phase| info.owns_phase(phase))
            && result.is_none_or(|result| info.accepts(result))
            && terminal == record.finished_at.is_some();
        if !consistent {
            return Err(RuleError::InvalidRecord("operation"));
        }
        Ok(Self(record))
    }
    pub fn to_record(&self) -> OperationRecord {
        self.0.clone()
    }
    pub fn id(&self) -> OperationId {
        self.0.id
    }
    pub fn request_digest(&self) -> Digest {
        self.0.request_digest
    }
    pub fn request(&self) -> &OperationRequest {
        &self.0.request
    }
    pub fn step_of(&self) -> Option<StepOf> {
        self.0.step_of
    }
    pub fn scope(&self) -> Scope {
        self.0.scope
    }
    pub fn access(&self) -> AccessClass {
        self.0.access
    }
    pub fn state(&self) -> &OperationState {
        &self.0.state
    }
    pub fn server_version(&self) -> &Version {
        &self.0.server_version
    }
    pub fn accepted_at(&self) -> Timestamp {
        self.0.accepted_at
    }
    pub fn finished_at(&self) -> Option<Timestamp> {
        self.0.finished_at
    }
    pub fn is_finished(&self) -> bool {
        self.0.finished_at.is_some()
    }
    pub fn cancel_request(&self) -> Option<CancelRequest> {
        self.0.cancel
    }

    pub fn notices(&self) -> &[Notice] {
        &self.0.notices
    }

    /// Keep what the unfinished operation came across.
    pub fn notice(&mut self, notices: Vec<Notice>) -> Result<(), RuleError> {
        self.current_phase()?;
        self.0.notices.extend(notices);
        Ok(())
    }

    /// Record that operation `by` asked to cancel this one. Only an unfinished
    /// operation can be cancelled; a second request keeps the first.
    pub fn request_cancel(&mut self, by: OperationId, at: Timestamp) -> Result<(), RuleError> {
        self.current_phase()?;
        if by == self.0.id {
            return Err(RuleError::Transition(self.0.id));
        }
        if self.0.cancel.is_none() {
            self.0.cancel = Some(CancelRequest { by, at });
        }
        Ok(())
    }

    /// A repeated submission with the same ID returns this record only if it
    /// carries the same request digest.
    pub fn check_resubmission(&self, request_digest: Digest) -> Result<(), RuleError> {
        if request_digest == self.0.request_digest {
            Ok(())
        } else {
            Err(RuleError::RequestMismatch(self.0.id))
        }
    }

    /// The typed view a handler of command `C` works through.
    pub fn running<C: Command>(&mut self) -> Result<Running<'_, C>, RuleError> {
        if self.0.request.info().kind() != C::KIND {
            return Err(RuleError::KindMismatch);
        }
        Ok(Running {
            operation: self,
            command: PhantomData,
        })
    }

    fn current_phase(&self) -> Result<Option<Phase>, RuleError> {
        match self.0.state {
            OperationState::Accepted => Ok(None),
            OperationState::Running { phase } => Ok(Some(phase)),
            OperationState::Succeeded { .. }
            | OperationState::Failed { .. }
            | OperationState::Interrupted { .. }
            | OperationState::Unknown { .. } => Err(RuleError::Transition(self.0.id)),
        }
    }

    fn enter(&mut self, phase: Phase) -> Result<(), RuleError> {
        self.current_phase()?;
        self.0.state = OperationState::Running { phase };
        Ok(())
    }

    fn finish(&mut self, state: OperationState, at: Timestamp) -> Result<(), RuleError> {
        self.current_phase()?;
        self.0.state = state;
        self.0.finished_at = Some(at);
        Ok(())
    }

    pub fn fail(
        &mut self,
        error: Reason,
        remedy: Option<crate::Remedy>,
        symptoms: Vec<crate::Symptom>,
        at: Timestamp,
    ) -> Result<(), RuleError> {
        let phase = self.current_phase()?;
        let failed = OperationState::Failed {
            phase,
            error,
            remedy,
            symptoms,
        };
        self.finish(failed, at)
    }

    /// Mark an operation found unfinished after the server stopped.
    pub fn interrupt(&mut self, at: Timestamp) -> Result<(), RuleError> {
        let phase = self.current_phase()?;
        self.finish(OperationState::Interrupted { phase }, at)
    }

    /// The outcome is unknown: an I/O error happened after a commit started.
    pub fn mark_unknown(&mut self, at: Timestamp) -> Result<(), RuleError> {
        let phase = self.current_phase()?;
        self.finish(OperationState::Unknown { phase }, at)
    }
}

/// A running operation of command `C`: its handler can enter only `C`'s phases
/// and report only `C`'s output.
pub struct Running<'a, C: Command> {
    operation: &'a mut Operation,
    command: PhantomData<C>,
}
impl<C: Command> Running<'_, C> {
    pub fn enter(&mut self, phase: C::Phase) -> Result<(), RuleError> {
        self.operation.enter(phase.into())
    }
    /// Enter the common last phase: writing the result to the Store.
    pub fn record(&mut self) -> Result<(), RuleError> {
        self.operation.enter(Phase::Recording)
    }
    pub fn succeed(self, output: C::Output, at: Timestamp) -> Result<(), RuleError> {
        let result = output.into();
        self.operation
            .finish(OperationState::Succeeded { result }, at)
    }
}
