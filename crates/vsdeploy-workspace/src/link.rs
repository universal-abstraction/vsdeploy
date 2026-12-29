//! One command's connection to one Target (D33). A command opens one
//! [`Link`] and does everything through it: it resolves what a person wrote
//! in one batch, asks its queries, and sends its mutations down the one
//! path of `crate::operations`. The session behind it is opened once and
//! pings while a person answers a question.
use crate::{
    error::{Result, WorkspaceError},
    interrupt::Interrupt,
    names::Names,
    operations::OperationObserver,
    recording::Recording,
    remote::{Remote, Remotes, StoreEntry},
    target::Target,
    ticket::{Ticket, Tickets},
    workdir::context::{Context, Journal},
};
use serde::Serialize;
use std::{path::PathBuf, sync::Arc};
use vsdeploy_client::{
    session::Session,
    transport::{Connection, ssh::Ssh},
};
use vsdeploy_domain::{
    OperationId, ProjectId, StoreId, Version,
    operation::{Chain, StepOf},
};
use vsdeploy_protocol::{
    InstallationSelector, Query,
    selector::{Found, Label, Lookup},
};

/// An answer and the Target it came from.
#[derive(Debug, Serialize)]
pub struct Answer<T> {
    pub target: Target,
    #[serde(flatten)]
    pub value: T,
}

/// One Store on one Remote, as its profile describes it: where a command
/// acts and how the server is reached.
#[derive(Clone, Debug)]
pub struct Endpoint {
    target: Target,
    store: StoreEntry,
    remote: Remote,
    profile: PathBuf,
}
impl Endpoint {
    /// The Remote profile of `target` must exist and list its Store; this
    /// reads local files only and never contacts the host.
    pub fn of(remotes: &Remotes, target: Target) -> Result<Self> {
        let (profile, remote) = remotes.load(target.remote())?;
        let store = remote.store(target.store())?;
        Ok(Self {
            target,
            store,
            remote,
            profile,
        })
    }
    /// A Store as `Remotes::list` read it from its profile.
    pub(crate) fn listed(
        target: Target,
        store: StoreEntry,
        remote: Remote,
        profile: PathBuf,
    ) -> Self {
        Self {
            target,
            store,
            remote,
            profile,
        }
    }
    /// Where a ticket was sent. The profile of its Target may name another
    /// Store by now; the operation is not there.
    pub fn of_ticket(remotes: &Remotes, ticket: &Ticket) -> Result<Self> {
        let endpoint = Self::of(remotes, ticket.target.clone())?;
        if endpoint.store() == ticket.store {
            Ok(endpoint)
        } else {
            Err(WorkspaceError::TicketElsewhere {
                operation: ticket.operation,
                target: ticket.target.clone(),
            })
        }
    }
    /// `REMOTE/STORE`, shown with every answer of a server command.
    pub fn target(&self) -> &Target {
        &self.target
    }
    /// The Store ID the handshake must confirm.
    pub fn store(&self) -> StoreId {
        self.store.id
    }
    /// Whether the profile marks the Store protected (D31).
    pub fn protected(&self) -> bool {
        self.store.protected
    }
    pub fn remote(&self) -> &Remote {
        &self.remote
    }
    /// The profile file the endpoint was read from.
    pub fn profile(&self) -> &std::path::Path {
        &self.profile
    }
}

/// An open session with a Target's Store, for one Project or for the Store's
/// own objects alone, with what the mutation path needs around it.
pub struct Link {
    pub(crate) session: Session,
    pub(crate) endpoint: Endpoint,
    pub(crate) project: Option<ProjectId>,
    pub(crate) tickets: Tickets,
    pub(crate) observer: Option<Arc<dyn OperationObserver>>,
    pub(crate) recording: Option<Recording>,
    pub(crate) interrupt: Interrupt,
    /// The command the next operations are steps of, with its first one once
    /// that is chosen.
    chain: Option<(Chain, Option<OperationId>)>,
}
impl Link {
    /// Reach the endpoint's server and open the session with its Store.
    /// `project` is the Project every request of the command expects; without
    /// one it reaches only objects of the Store itself.
    pub async fn open(
        endpoint: Endpoint,
        project: Option<ProjectId>,
        tickets: Tickets,
    ) -> Result<Self> {
        let ssh = endpoint.remote().ssh();
        Self::by(&ssh, endpoint, project, tickets).await
    }

    /// [`Link::open`] over an `ssh` that never asks a person anything: one
    /// of several at once, which would ask over each other.
    pub(crate) async fn open_unasked(endpoint: Endpoint, tickets: Tickets) -> Result<Self> {
        let ssh = endpoint.remote().ssh().unasked();
        Self::by(&ssh, endpoint, None, tickets).await
    }

    async fn by(
        ssh: &Ssh,
        endpoint: Endpoint,
        project: Option<ProjectId>,
        tickets: Tickets,
    ) -> Result<Self> {
        let session = Session::open(ssh, endpoint.target().store(), endpoint.store())
            .await
            .map_err(|error| endpoint.remote().unreached(error))?;
        Ok(Self::over(session, endpoint, project, tickets))
    }

    /// A link over a connection that is already there: another transport,
    /// or a server in the same process in a test.
    pub async fn start(
        connection: Connection,
        endpoint: Endpoint,
        project: Option<ProjectId>,
        tickets: Tickets,
    ) -> Result<Self> {
        let session = Session::start(connection, endpoint.store()).await?;
        Ok(Self::over(session, endpoint, project, tickets))
    }

    fn over(
        session: Session,
        endpoint: Endpoint,
        project: Option<ProjectId>,
        tickets: Tickets,
    ) -> Self {
        Self {
            session,
            endpoint,
            project,
            tickets,
            observer: None,
            recording: None,
            interrupt: Interrupt::default(),
            chain: None,
        }
    }

    /// The operations sent until [`Self::end_chain`] are one command.
    pub(crate) fn begin_chain(&mut self, chain: Chain) {
        self.chain = Some((chain, None));
    }
    pub(crate) fn end_chain(&mut self) {
        self.chain = None;
    }
    /// What `operation`, sent next, is a step of.
    pub(crate) fn step_of(&mut self, operation: OperationId) -> Option<StepOf> {
        let (chain, first) = self.chain.as_mut()?;
        Some(StepOf {
            chain: *chain,
            first: *first.get_or_insert(operation),
        })
    }

    /// Report the operations this command waits for to `observer`.
    #[must_use]
    pub fn observed(mut self, observer: Arc<dyn OperationObserver>) -> Self {
        self.observer = Some(observer);
        self
    }

    /// Stop the command when `interrupt` is raised.
    #[must_use]
    pub fn interruptible(mut self, interrupt: Interrupt) -> Self {
        self.interrupt = interrupt;
        self
    }

    /// The command runs in the working copy with this context journal:
    /// every outcome it learns is recorded there (D31, D33).
    #[must_use]
    pub fn recorded_in(mut self, journal: Journal) -> Self {
        self.recording = Some(Recording::new(journal));
        self
    }

    /// Record the operations the command sends from here on with `context`.
    /// Without a call its operations leave the current context as it is.
    pub fn record(&mut self, context: Context) {
        if let Some(recording) = &mut self.recording {
            recording.begin(context);
        }
    }

    /// Ask and send for `project` from here on: a link that found the
    /// Project its command names goes on in it (D61).
    #[must_use]
    pub fn within(mut self, project: ProjectId) -> Self {
        self.project = Some(project);
        self
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }
    /// The Project of the command, if it acts in one.
    pub fn project(&self) -> Option<ProjectId> {
        self.project
    }
    pub fn target(&self) -> &Target {
        self.endpoint.target()
    }
    pub fn tickets(&self) -> &Tickets {
        &self.tickets
    }
    pub fn server_version(&self) -> &Version {
        self.session.server_version()
    }
    pub(crate) fn observer(&self) -> Option<&dyn OperationObserver> {
        self.observer.as_deref()
    }

    /// Everything a command names, found in one read snapshot (D27a, D35):
    /// each lookup's full reference with the label a person knows it by, so
    /// what is shown and confirmed is what the command then runs with.
    pub async fn resolve<const N: usize>(&mut self, lookups: [Lookup; N]) -> Result<[Found; N]> {
        let by_name = lookups
            .each_ref()
            .map(|lookup| matches!(lookup, Lookup::Installation(InstallationSelector::Name(_))));
        let found = self.session.resolve(self.project, lookups).await?;
        // An ID also finds a removed Installation, whose name leads nowhere.
        for (found, by_name) in found.iter().zip(by_name) {
            if let (true, Some(id), Label::Installation { name, project, .. }) =
                (by_name, self.project, &found.label)
            {
                let names = Names::beside(&self.tickets);
                names.installation(&self.endpoint, (id, project), name);
            }
        }
        Ok(found)
    }

    /// Ask a query; the answer is its declared type, with a download's
    /// bytes (empty otherwise).
    pub(crate) async fn ask<Q: Query>(
        &mut self,
        query: Q,
    ) -> Result<(<Q as vsdeploy_protocol::Answer>::Output, Vec<u8>)> {
        Ok(self.session.ask(self.project, query).await?)
    }

    /// A command's answer with the Target it came from.
    pub fn answer<T>(&self, value: T) -> Answer<T> {
        Answer {
            target: self.target().clone(),
            value,
        }
    }

    /// Close the session. What the server answered before is known and stays
    /// so: an error here only says that the session did not end cleanly.
    /// Someone who interrupts it does not want to wait for that.
    pub async fn close(self) -> Result<()> {
        match self.interrupt.or(self.session.close()).await {
            Some(closed) => Ok(closed?),
            None => Ok(()),
        }
    }
}
