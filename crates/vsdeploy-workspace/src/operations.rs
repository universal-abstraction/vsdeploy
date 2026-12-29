//! The one path of every mutation (D33), for every front end. It puts the
//! command's content (D28), chooses the operation ID and writes the ticket
//! before the submission is sent (D7), counts each attempt in the ticket
//! before it is made, marks the ticket from the server's answer and never
//! deletes it (D27c). The session sends once per call; another attempt is
//! another call here, with the same operation ID.
//!
//! What an operation changes on this machine is recorded in its ticket and
//! applied when its outcome becomes known, whichever command learns it
//! ([`settle`]): the waiting command, or a later `operation show` or list.
use crate::{
    error::{Result, Sent, WorkspaceError},
    link::Link,
    names::Names,
    recording::Recording,
    target::{InstallationOn, Target},
    ticket::{LocalEffect, Ticket},
    workdir::{context::ContextError, copy::Took},
};
use serde::Serialize;
use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use vsdeploy_client::SubmitError;
use vsdeploy_domain::once::Ran;
use vsdeploy_domain::{
    ConfigName, IdPrefix, InstallationId, OperationId, ReleaseSequence, RevisionNumber, Timestamp,
    Version,
    operation::{
        OperationKind, OperationRequest, OperationResult, OperationState, Phase, command::Cancel,
    },
};
use vsdeploy_protocol::{ErrorCode, OperationDetail, OperationView, Submission, selector::Lookup};

/// How often a waiting command asks for an operation's state.
const POLL: Duration = Duration::from_secs(1);

/// What a front end is told while a command sends and follows operations.
pub trait OperationObserver: std::fmt::Debug + Send + Sync {
    /// The command's content is being put (D28): nothing is submitted yet,
    /// and no ticket exists.
    fn uploading(&self, _operation: OperationId) {}
    /// The ticket is saved and the submission is about to be sent; until
    /// [`Self::accepted`], the server may not have it.
    fn submitting(&self, _operation: OperationId) {}
    /// The server recorded the operation: from here on it exists (D7).
    fn accepted(&self, _view: &OperationView) {}
    /// The command follows an operation the server accepted earlier.
    fn tracking(&self, _operation: OperationId) {}
    /// The first view of a followed operation and each change of it.
    fn updated(&self, view: &OperationView);
    /// Something about this machine's own state that the command learned
    /// while it sent or followed `operation`.
    fn noted(&self, _operation: OperationId, _note: &LocalNote) {}
}

/// What a command learned about this machine's own state: what an
/// operation's outcome changed here, or that something could not be
/// written. None of them fails the command, because the server's answer
/// stands whatever this machine could record (D33); a front end shows them,
/// so a person never works on local state that silently stayed behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalNote {
    /// The configuration copy stands on the Revision its push created.
    Pushed {
        copy: InstallationOn,
        number: RevisionNumber,
    },
    /// The configuration copy follows the published Release (D31).
    Followed {
        copy: InstallationOn,
        release: ReleaseSequence,
        version: Version,
    },
    /// The push went on from the copy's own files over a copy of an earlier
    /// Revision that this machine made since: a rollback (D29, D36).
    OverOwnCopy {
        copy: InstallationOn,
        number: RevisionNumber,
    },
    /// The files sent still have an example's `CHANGEME`, each at its first
    /// line that does: vsd sends a config as it is.
    Placeholders {
        copy: InstallationOn,
        left: Vec<(ConfigName, usize)>,
    },
    /// The copy moved on since the operation was sent (pulled, pushed
    /// again, put on another Release): the outcome changed nothing in it.
    MovedOn {
        copy: InstallationOn,
        kind: OperationKind,
    },
    /// What the operation changes here could not be applied. It stays in
    /// the ticket, and the next command that learns the outcome (`operation
    /// show`, `operation list`) tries again.
    Unapplied { reason: String },
    /// The context journal could not be written: the current context stays
    /// where it was, and the command records nothing more in it (D31).
    ContextNotRecorded { reason: String },
    /// The ticket could not be updated; it keeps its earlier state, which
    /// is always safe to ask about again.
    TicketNotUpdated { reason: String },
}

/// An operation's state as a field of an answer.
#[derive(Clone, Debug, Serialize)]
pub struct OperationAnswer {
    pub operation: OperationView,
}
impl OperationAnswer {
    /// The Installation that `installation create` made.
    pub fn installation_made(&self) -> Option<InstallationId> {
        if let OperationState::Succeeded {
            result: OperationResult::Installation(id),
        } = self.operation.state
        {
            Some(id)
        } else {
            None
        }
    }
}

/// A mutation about to be sent.
#[derive(Debug)]
pub struct Mutation<'a> {
    pub request: OperationRequest,
    /// The file of the content the request names (D28).
    pub upload: Option<&'a Path>,
    /// What the operation changes on this machine once it succeeds.
    pub effect: Option<LocalEffect>,
}
impl<C: Into<OperationRequest>> From<C> for Mutation<'_> {
    fn from(command: C) -> Self {
        Self {
            request: command.into(),
            upload: None,
            effect: None,
        }
    }
}

/// A submission with its ticket, as a front end holds it between attempts
/// (D27c). The CLI makes one attempt; a front end that still holds it after
/// a lost reply may make another.
#[derive(Debug)]
pub struct Sending {
    ticket: Ticket,
    submission: Submission,
}
impl Sending {
    pub fn operation(&self) -> OperationId {
        self.ticket.operation
    }
    pub fn ticket(&self) -> &Ticket {
        &self.ticket
    }
}

pub(crate) fn now() -> Timestamp {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        });
    Timestamp::from_unix_millis(millis)
}

impl Link {
    /// Put the mutation's content and build its submission and ticket.
    /// Nothing is submitted and no ticket is written yet.
    pub async fn begin(&mut self, mutation: Mutation<'_>) -> Result<Sending> {
        if self.interrupt.raised() {
            return Err(self.interrupted());
        }
        let operation = OperationId::generate();
        let submission = Submission {
            operation,
            step_of: self.step_of(operation),
            expected_project: self.project,
            request: mutation.request,
        };
        // The content first, in this session (D28): it is no operation and
        // needs no ticket; a failed put leaves nothing to follow.
        match (submission.request.info().content(), mutation.upload) {
            (Some(content), Some(file)) => {
                if let Some(observer) = self.observer() {
                    observer.uploading(submission.operation);
                }
                let project = self.project.ok_or_else(|| {
                    WorkspaceError::Input("content is sent for a Project, and there is none".into())
                })?;
                let put = self.session.put(project, content, file);
                match self.interrupt.or(put).await {
                    Some(put) => put?,
                    None => return Err(WorkspaceError::UploadInterrupted),
                }
            }
            (None, None) => {}
            (Some(_), None) | (None, Some(_)) => {
                return Err(WorkspaceError::Input(
                    "a command's content and its file must come together".into(),
                ));
            }
        }
        let target = self.target().clone();
        let mut ticket = Ticket::new(&submission, target, self.endpoint.store(), now())?;
        ticket.effect = mutation.effect;
        Ok(Sending { ticket, submission })
    }

    /// Send the submission once. The ticket is saved with the attempt
    /// counted before the send, and marked from the answer afterwards; a
    /// failure to record the answer leaves it `pending`, which is always
    /// safe, so it does not fail the command.
    pub async fn attempt(&mut self, sending: &mut Sending) -> Result<OperationView> {
        let ticket = &mut sending.ticket;
        // A submission goes only where it was prepared for: its ticket
        // names that Store, and its content was put there.
        let prepared = (&ticket.target, ticket.store, ticket.project);
        if prepared != (self.target(), self.endpoint.store(), self.project) {
            return Err(WorkspaceError::ForeignSubmission {
                operation: ticket.operation,
                prepared: Box::new(ticket.target.clone()),
                link: Box::new(self.target().clone()),
            });
        }
        if ticket.attempts == 0 {
            ticket.attempts = 1;
            self.tickets.save(ticket)?;
        } else {
            // Another command may have learned about the ticket since.
            *ticket = self.tickets.transact(ticket.operation, |stored| {
                stored.sent_again(now());
                true
            })?;
        }
        let operation = ticket.operation;
        if let Some(observer) = self.observer() {
            observer.submitting(operation);
        }
        let sent = Sent {
            id: operation,
            kind: sending.submission.request.info().kind(),
            target: ticket.target.clone(),
        };
        let submit = self.session.submit(sending.submission.clone());
        let Some(answer) = self.interrupt.or(submit).await else {
            return Err(WorkspaceError::SubmissionInterrupted(sent));
        };
        match answer {
            Ok(view) => {
                // Only a ticket still pending changes: one that a command
                // which learned the outcome meanwhile settled stays so.
                self.write_ticket(ticket, Ticket::accept);
                if let Some(observer) = self.observer() {
                    observer.accepted(&view);
                }
                self.write_context(operation, |recording| recording.accepted(operation));
                Ok(view)
            }
            Err(SubmitError::Refused(refusal)) => {
                let at = now();
                self.write_ticket(ticket, |stored| {
                    stored.refuse(refusal.code, &refusal.message, at)
                });
                Err(WorkspaceError::not_accepted(sent.target, *refusal))
            }
            Err(SubmitError::NotSent(error)) => Err(WorkspaceError::SubmissionNotSent {
                sent,
                source: Box::new(error.into()),
            }),
            Err(SubmitError::Unknown(error)) => Err(WorkspaceError::SubmissionUnknown {
                sent,
                source: Box::new(error.into()),
            }),
        }
    }

    /// Ask for the state until the operation has an outcome, then apply
    /// what it changes on this machine.
    pub async fn follow(&mut self, mut view: OperationView) -> Result<OperationView> {
        if let Some(observer) = self.observer() {
            observer.updated(&view);
        }
        while view.finished_at.is_none() {
            let status = async {
                tokio::time::sleep(POLL).await;
                self.session.status(view.operation).await
            };
            let next = match self.interrupt.or(status).await {
                Some(Ok(next)) => next,
                Some(Err(error)) => {
                    return Err(WorkspaceError::WaitLost {
                        target: self.target().clone(),
                        operation: Box::new(view),
                        source: Box::new(error.into()),
                    });
                }
                None => {
                    return Err(WorkspaceError::Detached {
                        id: view.operation,
                        target: self.target().clone(),
                        last: Some(Box::new(view)),
                    });
                }
            };
            if next != view
                && let Some(observer) = self.observer()
            {
                observer.updated(&next);
            }
            view = next;
        }
        self.settle(&view);
        self.settle_names(&view);
        Ok(view)
    }

    /// Run a mutation: one attempt, and with `wait` its outcome, else its
    /// accepted state. An outcome that is no success is still an answer;
    /// [`into_outcome`] turns it into the error that carries it.
    pub async fn run<'a>(
        &mut self,
        mutation: impl Into<Mutation<'a>>,
        wait: bool,
    ) -> Result<OperationAnswer> {
        let mut sending = self.begin(mutation.into()).await?;
        let mut view = self.attempt(&mut sending).await?;
        if wait {
            view = self.follow(view).await?;
        }
        Ok(OperationAnswer { operation: view })
    }

    /// The state of an operation of this link's Project, or of the Store
    /// itself, as the server records it now; its local effect is applied if it has finished.
    pub async fn status(&mut self, operation: OperationId) -> Result<OperationView> {
        let view = self.session.status(operation).await?;
        self.checked(operation, view)
    }

    /// [`Link::status`], or `None` when the session was lost before it
    /// answered: a caller that holds a view already keeps that. Every
    /// other error, an answer about another operation or Project among
    /// them, is one.
    pub(crate) async fn status_unless_lost(
        &mut self,
        operation: OperationId,
    ) -> Result<Option<OperationView>> {
        match self.session.status(operation).await {
            Ok(view) => self.checked(operation, view).map(Some),
            Err(error) if error.is_lost() => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn checked(&mut self, operation: OperationId, view: OperationView) -> Result<OperationView> {
        // A whole ID is not resolved in the Project (D27a), so check it
        // here: another Project's operation is not this one's to show (D30).
        if !view.scope.open_to(self.project) {
            return Err(WorkspaceError::Server {
                code: ErrorCode::NotFound,
                message: format!("operation {operation} is not an operation of this Project"),
                candidates: Vec::new(),
                remedy: None,
            });
        }
        self.settle(&view);
        self.settle_names(&view);
        Ok(view)
    }

    /// [`Link::status`], or `None` when the server has no record of it.
    pub(crate) async fn known(&mut self, operation: OperationId) -> Result<Option<OperationView>> {
        match self.status(operation).await {
            Ok(view) => Ok(Some(view)),
            Err(WorkspaceError::Server {
                code: ErrorCode::NotFound,
                ..
            }) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

impl Link {
    pub(crate) fn note(&self, operation: OperationId, note: &LocalNote) {
        if let Some(observer) = self.observer() {
            observer.noted(operation, note);
        }
    }

    pub(crate) fn interrupted(&self) -> WorkspaceError {
        WorkspaceError::Interrupted {
            target: self.target().clone(),
        }
    }

    /// Change a ticket as it is now ([`crate::ticket::Tickets::transact`])
    /// and keep the command's copy in step. A ticket that cannot be written
    /// keeps its earlier state, which is safe: the command goes on and says
    /// so.
    pub(crate) fn write_ticket(
        &self,
        ticket: &mut Ticket,
        change: impl FnOnce(&mut Ticket) -> bool,
    ) {
        match self.tickets.transact(ticket.operation, change) {
            Ok(stored) => *ticket = stored,
            Err(error) => {
                let reason = error.to_string();
                self.note(ticket.operation, &LocalNote::TicketNotUpdated { reason });
            }
        }
    }

    /// Apply what an operation changed on this machine, in its
    /// configuration copy and in the context journal, now that its outcome
    /// is known (D33). Every command that learns an outcome calls
    /// this; a ticket of another machine, or one whose effect was applied,
    /// is left alone. The effect stays in the ticket when it could not be
    /// written or the view does not say enough, so a later command tries
    /// again, and applying it again changes nothing. What was done, and
    /// what could not be, is told to the observer.
    pub(crate) fn settle(&mut self, view: &OperationView) {
        if view.finished_at.is_none() {
            return;
        }
        self.settle_ticket(view);
        self.write_context(view.operation, |recording| recording.learned(view));
    }

    /// Keep for completion that an Installation is there or is gone. A list of
    /// old operations says neither: the name may have been given again.
    fn settle_names(&self, view: &OperationView) {
        let (Some(id), Some(project)) = (view.scope.project_id(), &view.project_name) else {
            return;
        };
        if !matches!(view.state, OperationState::Succeeded { .. }) {
            return;
        }
        let names = Names::beside(&self.tickets);
        if let Some(OperationDetail::InstallationCreated(created)) = view.detail.as_deref() {
            // It says how the Installation is now, not how it was made.
            if created.lifecycle == vsdeploy_domain::installation::Lifecycle::Active {
                names.installation(&self.endpoint, (id, project), &created.name);
            }
        } else if let (OperationKind::InstallationRemove, Some(name)) =
            (view.kind, &view.installation_name)
        {
            names.forget(&self.endpoint, id, name);
        }
    }

    /// The command whose last operation is `operation` changed nothing: the
    /// current context is again what it was before the command.
    pub(crate) fn left_nothing(&mut self, operation: OperationId) {
        self.write_context(operation, Recording::left_nothing);
    }

    /// Write to the context journal. Failing to never fails the command: it
    /// is told once and the journal is left alone (D31).
    fn write_context(
        &mut self,
        operation: OperationId,
        write: impl FnOnce(&mut Recording) -> std::result::Result<(), ContextError>,
    ) {
        if let Some(recording) = &mut self.recording
            && let Err(error) = write(recording)
        {
            self.recording = None;
            let reason = error.to_string();
            self.note(operation, &LocalNote::ContextNotRecorded { reason });
        }
    }

    fn settle_ticket(&self, view: &OperationView) {
        let Some(mut ticket) = self.tickets.of(view.operation) else {
            return;
        };
        // The view must be of the ticket's Store and, if of any, its Project;
        // the effect is
        // the ticket's, so it changes the copy under the Target it was sent
        // through, also when this link reached the Store by another name.
        if view.scope.store_id() != ticket.store || !view.scope.open_to(ticket.project) {
            return;
        }
        let mut notes = Vec::new();
        // Decided on the ticket as it is under its lock: a command that
        // learns the same outcome at once applies the effect only once.
        self.write_ticket(&mut ticket, |stored| settled(stored, view, &mut notes));
        for note in notes {
            self.note(view.operation, &note);
        }
    }
}

/// What a finished operation changes in its ticket: confirmed, and its
/// effect applied (or found not to apply) and removed; whether it changed.
fn settled(ticket: &mut Ticket, view: &OperationView, notes: &mut Vec<LocalNote>) -> bool {
    // The server has it: the ticket need not be asked about again.
    let mut changed = ticket.accept();
    if let Some(effect) = &ticket.effect {
        let applied = if succeeded(view) {
            apply(effect, ticket, view)
        } else {
            Ok(Applied::Settled(None))
        };
        let note = match applied {
            Ok(Applied::Settled(note)) => {
                ticket.effect = None;
                changed = true;
                note
            }
            Ok(Applied::Later) => None,
            Err(error) => Some(LocalNote::Unapplied {
                reason: error.to_string(),
            }),
        };
        notes.extend(note);
    }
    changed
}

/// What became of one effect of a succeeded operation.
enum Applied {
    /// It is settled: applied, or found not to apply any more; with what a
    /// person should know of it.
    Settled(Option<LocalNote>),
    /// This view does not say what the operation made (a row of a list has
    /// no detail): the effect waits for one that does.
    Later,
}

/// What a copy's answer to an outcome means for a person.
fn told(took: Took, moved: LocalNote, copy: InstallationOn, kind: OperationKind) -> Applied {
    Applied::Settled(match took {
        Took::Now => Some(moved),
        Took::MovedOn => Some(LocalNote::MovedOn { copy, kind }),
        Took::Before | Took::NoCopy => None,
    })
}

/// Apply one effect of a succeeded operation.
fn apply(
    effect: &LocalEffect,
    ticket: &Ticket,
    view: &OperationView,
) -> std::result::Result<Applied, crate::workdir::copy::CopyError> {
    let Some(detail) = view.detail.as_deref() else {
        return Ok(Applied::Later);
    };
    let Some(copy) = ticket.changes() else {
        return Ok(Applied::Settled(None));
    };
    let (took, moved) = match (effect, detail) {
        (LocalEffect::Pushed { sent, .. }, OperationDetail::RevisionCreated(entry)) => {
            let number = entry.revision.number;
            let moved = LocalNote::Pushed {
                copy: copy.of_installation(),
                number,
            };
            (copy.pushed(sent, number)?, moved)
        }
        (LocalEffect::Published { from, .. }, OperationDetail::Published(release)) => {
            let summary = &release.summary;
            let moved = LocalNote::Followed {
                copy: copy.of_installation(),
                release: summary.sequence,
                version: summary.version.clone(),
            };
            let took = copy.follow(from, summary.id, summary.sequence)?;
            (took, moved)
        }
        // What the operation made was removed since: the copy has nothing
        // to stand on or follow.
        (LocalEffect::Pushed { .. } | LocalEffect::Published { .. }, _) => {
            return Ok(Applied::Settled(None));
        }
    };
    Ok(told(took, moved, copy.of_installation(), view.kind))
}

/// The operation a person names by an ID or a prefix (D30): one the server
/// of this link's Project records, whoever sent it, else one this machine
/// holds a ticket for in this Project and Store. Answers whether this
/// machine sent it.
pub async fn find(link: &mut Link, prefix: &IdPrefix) -> Result<(OperationId, bool)> {
    let lookup = Lookup::Operation {
        installation: None,
        operation: prefix.clone(),
    };
    match link.resolve([lookup]).await {
        Ok([found]) => {
            let id = crate::references::operation(&found)?;
            Ok((id, link.tickets.holds(id)))
        }
        Err(error) if error.code() == "not_found" => {
            let store = link.endpoint.store();
            match link.tickets.find_in(prefix, link.project, store)? {
                Some(ticket) => Ok((ticket.operation, true)),
                None => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

/// The state of an operation; with `wait`, followed until it ends.
pub async fn show(link: &mut Link, operation: OperationId, wait: bool) -> Result<OperationAnswer> {
    if wait && let Some(observer) = link.observer() {
        observer.tracking(operation);
    }
    let interrupt = link.interrupt.clone();
    let Some(status) = interrupt.or(link.status(operation)).await else {
        return Err(WorkspaceError::Detached {
            id: operation,
            target: link.target().clone(),
            last: None,
        });
    };
    let mut view = status?;
    // A finished operation was settled by the status; following it would
    // settle, and tell, a second time.
    if wait && view.finished_at.is_none() {
        view = link.follow(view).await?;
    }
    Ok(OperationAnswer { operation: view })
}

/// Ask the server to stop an operation; the answer is the Cancel, which
/// succeeds once the request is recorded. A Cancel takes the same path as
/// every other mutation.
pub async fn cancel(link: &mut Link, operation: OperationId) -> Result<OperationAnswer> {
    link.run(Cancel { operation }, false).await
}

/// The `vsd` command that submits an operation of this kind.
pub fn command_name(kind: OperationKind) -> &'static str {
    match kind {
        OperationKind::ReleasePublish => "release publish",
        OperationKind::ReleaseRemove => "release remove",
        OperationKind::InstallationCreate => "installation create",
        OperationKind::InstallationConfigure => "installation set",
        OperationKind::InstallationRemove => "installation remove",
        OperationKind::RevisionCreate => "config push",
        OperationKind::RevisionCopy => "revision copy",
        OperationKind::RevisionRemove => "revision remove",
        OperationKind::Prepare => "prepare",
        OperationKind::Check => "check",
        OperationKind::Promote => "promote",
        OperationKind::Start => "start",
        OperationKind::Stop => "stop",
        OperationKind::Restart => "restart",
        OperationKind::Run => "run",
        OperationKind::Cancel => "operation cancel",
        OperationKind::NetworkCreate => "network create",
        OperationKind::NetworkRemove => "network remove",
    }
}

/// Where an operation acts, for people: "box/main/app/staging", or the
/// Target alone.
fn whereabouts(view: &OperationView, target: &Target) -> String {
    InstallationOn::of(view, target).map_or_else(|| format!("on {target}"), |on| format!("of {on}"))
}

/// What an operation acts on, for people: "prepare of
/// box/main/app/staging", "release publish on box/main".
pub fn description(view: &OperationView, target: &Target) -> String {
    format!("{} {}", command_name(view.kind), whereabouts(view, target))
}

/// What a failed operation is, in one line: its description and outcome; a
/// negative Check names the check that ended it and how (D40):
/// `check "files" of box/main/app/staging failed (exited with 2)`.
pub fn failure(view: &OperationView, target: &Target) -> String {
    if negative_check(&view.state)
        && let Some(run) = failed_run(view)
    {
        let place = whereabouts(view, target);
        return format!("check \"{}\" {place} failed ({})", run.name, run.ended());
    }
    if let Some(ran) = failed_command(&view.state) {
        let place = whereabouts(view, target);
        return format!("the command in {} {place} {}", ran.service, ran.end);
    }
    format!(
        "{} {}",
        description(view, target),
        outcome_text(&view.state)
    )
}

/// The run that ended a Check without passing, when the view has its runs.
pub fn failed_run(view: &OperationView) -> Option<&vsdeploy_domain::check::CheckRun> {
    use vsdeploy_protocol::OperationDetail;
    let runs = match view.detail.as_deref()? {
        OperationDetail::Checked(check) => &check.runs,
        OperationDetail::Checking(checking) => &checking.runs,
        OperationDetail::Published(_)
        | OperationDetail::InstallationCreated(_)
        | OperationDetail::RevisionCreated(_)
        | OperationDetail::Settled(_)
        | OperationDetail::Prepared(_)
        | OperationDetail::Started { .. }
        | OperationDetail::Stopped(_)
        | OperationDetail::Cancelled(_)
        | OperationDetail::NetworkCreated(_)
        | OperationDetail::Ran(_)
        | OperationDetail::Gone => return None,
    };
    runs.iter().find(|run| !run.passed())
}

/// A completed Check can report a failed test while the operation succeeded.
pub fn negative_check(state: &OperationState) -> bool {
    matches!(state, OperationState::Succeeded { result: OperationResult::Check(check) } if !check.passed)
}

/// The command a `vsd run` ran when it did not exit with 0: the operation
/// succeeded, because the command ran to its end.
pub fn failed_command(state: &OperationState) -> Option<&Ran> {
    match state {
        OperationState::Succeeded {
            result: OperationResult::Ran(ran),
        } if !ran.end.succeeded() => Some(ran),
        OperationState::Accepted
        | OperationState::Running { .. }
        | OperationState::Succeeded { .. }
        | OperationState::Failed { .. }
        | OperationState::Interrupted { .. }
        | OperationState::Unknown { .. } => None,
    }
}

/// Whether a succeeded operation reports something that did not.
pub fn negative(state: &OperationState) -> bool {
    negative_check(state) || failed_command(state).is_some()
}

/// Whether the operation and its reported result both succeeded.
pub fn succeeded(view: &OperationView) -> bool {
    matches!(view.state, OperationState::Succeeded { .. }) && !negative(&view.state)
}

/// How a failed operation is called: "failed while rendering the plan". One
/// that failed at its result was refused there and did nothing else, so
/// there is no step to name.
pub fn failed_text(phase: Option<Phase>) -> String {
    match phase {
        None | Some(Phase::Recording) => "failed".to_owned(),
        Some(phase) => format!("failed while {phase}"),
    }
}

/// How an operation ended, for people.
pub fn outcome_text(state: &OperationState) -> String {
    if let Some(ran) = failed_command(state) {
        return format!("ran its command, which {}", ran.end);
    }
    let phase =
        |phase: &Option<Phase>| phase.map_or(String::new(), |phase| format!(" while {phase}"));
    match state {
        OperationState::Accepted => "is accepted".to_owned(),
        OperationState::Running { phase } => format!("is {phase}"),
        OperationState::Succeeded { .. } if negative_check(state) => {
            "reported a failed check".into()
        }
        OperationState::Succeeded { .. } => "succeeded".to_owned(),
        OperationState::Failed {
            phase: at, error, ..
        } => format!("{}: {error}", failed_text(*at)),
        OperationState::Interrupted { phase: at } => format!("was interrupted{}", phase(at)),
        OperationState::Unknown { phase: at } => format!("has an unknown outcome{}", phase(at)),
    }
}

/// The answer of a waited-for operation, or the error that carries it when
/// it did not succeed.
pub fn into_outcome(target: &Target, answer: OperationAnswer) -> Result<OperationAnswer> {
    if succeeded(&answer.operation) {
        return Ok(answer);
    }
    Err(WorkspaceError::OperationFailed {
        target: target.clone(),
        operation: Box::new(answer.operation),
    })
}
