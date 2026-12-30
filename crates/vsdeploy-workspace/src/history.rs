//! What happened to a Project and its Installations, as the server recorded
//! it: the Revisions of an Installation, the operations every client
//! started, and an operation's log, read after a byte offset (D21).
use crate::{
    error::Result,
    link::Link,
    operations::{LocalNote, OperationAnswer, now},
    ticket::{Ticket, TicketState},
};
use serde::Serialize;
use std::time::Duration;
use vsdeploy_domain::{InstallationId, OperationId, RevisionId, RevisionNumber};
use vsdeploy_protocol::{
    CommandView, OperationAbout, OperationList, OperationLog, OperationView, PageLimit,
    RevisionEntry, RevisionList, RevisionPage, RevisionShow,
};

/// How soon a followed log is read again: at once after something new, then
/// more and more rarely.
const FOLLOW_POLL: (Duration, Duration) = (Duration::from_millis(100), Duration::from_secs(1));

/// One page of an Installation's Revisions, newest first; `before` is the
/// number of the last Revision of the page before.
pub async fn revision_list(
    link: &mut Link,
    installation: InstallationId,
    limit: PageLimit,
    before: Option<RevisionNumber>,
) -> Result<RevisionPage> {
    let query = RevisionList {
        installation,
        limit,
        before,
    };
    Ok(link.ask(query).await?.0)
}

pub async fn revision_show(
    link: &mut Link,
    installation: InstallationId,
    revision: RevisionId,
) -> Result<RevisionEntry> {
    let query = RevisionShow {
        installation,
        revision,
    };
    let (entry, _) = link.ask(query).await?;
    Ok(*entry)
}

/// One command the server recorded, and whether this machine sent it.
#[derive(Debug, Serialize)]
pub struct HistoryEntry {
    /// The operation, or the one of several that says how the command ended.
    #[serde(flatten)]
    pub operation: OperationView,
    /// The several operations the command was.
    pub command: Option<CommandView>,
    /// The version it was about.
    pub about: Option<OperationAbout>,
    /// This machine holds its ticket.
    pub sent_here: bool,
}

/// The operations of the Project (or of one Installation) as the server
/// recorded them, newest first, marked when this machine sent them; on the
/// first page also the tickets of this machine the server has no record of:
/// submissions it may never have received, and with `refused` those it
/// refused (D27c, D30).
#[derive(Debug, Serialize)]
pub struct OperationHistory {
    pub operations: Vec<HistoryEntry>,
    pub unconfirmed: Vec<Ticket>,
    /// Ticket files of this machine that could not be read, skipped.
    pub unreadable: Vec<std::path::PathBuf>,
    pub next: Option<OperationId>,
}

/// The operations of a row: the steps of a command, else the one it is.
fn operations_of(entry: &HistoryEntry) -> impl Iterator<Item = &OperationView> {
    let steps = entry.command.iter().flat_map(|command| &command.steps);
    let alone = entry.command.is_none().then_some(&entry.operation);
    steps.chain(alone)
}

/// The tickets the server has no record of. Asking about a pending ticket
/// the server knows settles it, so it is not asked about again (D30) and
/// what its operation changed here is applied (D33). One that never arrived
/// is asked about until it is old enough, so what piles up here over the
/// years costs a later listing nothing.
async fn unconfirmed(
    link: &mut Link,
    mine: Vec<Ticket>,
    listed: &[HistoryEntry],
) -> Result<Vec<Ticket>> {
    let mut unconfirmed = Vec::new();
    for mut ticket in mine {
        let on_page = listed
            .iter()
            .any(|entry| operations_of(entry).any(|view| view.operation == ticket.operation));
        if ticket.is_refused() {
            unconfirmed.push(ticket);
            continue;
        }
        if on_page || !matches!(ticket.state, TicketState::Pending) {
            continue;
        }
        if ticket.absent {
            unconfirmed.push(ticket);
        } else if link.known(ticket.operation).await?.is_none() {
            link.write_ticket(&mut ticket, |stored| stored.unknown_at(now()));
            unconfirmed.push(ticket);
        }
    }
    Ok(unconfirmed)
}

/// The operations of the Project, or of one Installation, newest first;
/// `refused` also lists the tickets the server refused.
pub async fn operation_history(
    link: &mut Link,
    query: OperationList,
    refused: bool,
) -> Result<OperationHistory> {
    let (installation, before) = (query.installation, query.before);
    let (page, _) = link.ask(query).await?;
    let listed = link.tickets.list(refused)?;
    let (store, project) = (link.endpoint.store(), link.project);
    let mine: Vec<Ticket> = listed
        .tickets
        .into_iter()
        .filter(|ticket| (ticket.store, ticket.project) == (store, project))
        .filter(|ticket| installation.is_none() || ticket.installation == installation)
        .collect();
    // A journal that cannot be read was reported when the command found it.
    let awaited = link
        .recording
        .as_ref()
        .and_then(|recording| recording.awaited().ok())
        .unwrap_or_default();
    let mut operations = Vec::with_capacity(page.operations.len());
    for entry in page.operations {
        let mut entry = HistoryEntry {
            operation: entry.operation,
            command: entry.command,
            about: entry.about,
            sent_here: false,
        };
        let mut sent_here = false;
        for operation in operations_of(&entry) {
            let ticket = mine
                .iter()
                .find(|ticket| ticket.operation == operation.operation);
            sent_here |= ticket.is_some();
            // An outcome learned here counts as much as one waited for. A row
            // has no detail, so one that something on this machine still waits
            // for is settled from the operation's full state.
            let open = awaited.contains(&operation.operation);
            if open && operation.finished_at.is_some() {
                // The list stands without it; what waits goes on waiting for
                // the next command, and the person is told.
                if let Err(error) = link.status(operation.operation).await {
                    let reason = error.to_string();
                    link.note(
                        operation.operation,
                        &LocalNote::ContextNotRecorded { reason },
                    );
                }
            } else {
                link.settle(operation);
            }
        }
        entry.sent_here = sent_here;
        operations.push(entry);
    }
    let unconfirmed = if before.is_none() {
        unconfirmed(link, mine, &operations).await?
    } else {
        Vec::new()
    };
    Ok(OperationHistory {
        operations,
        unconfirmed,
        unreadable: listed.unreadable,
        next: page.next,
    })
}

/// Hand an operation's log to `sink` part by part from the start: until the
/// end written so far, or, with `follow`, until the operation has finished
/// and its whole log was read. Answers the operation's last known state; a
/// finished one as its status tells it, with what it made, so its outcome
/// is learned here as by `operation show` (D33).
pub async fn operation_log(
    link: &mut Link,
    operation: OperationId,
    follow: bool,
    sink: &mut dyn FnMut(&[u8]) -> Result<()>,
) -> Result<OperationAnswer> {
    let mut offset = 0;
    let (soonest, latest) = FOLLOW_POLL;
    let mut pause = soonest;
    let view = loop {
        let (part, bytes) = link.ask(OperationLog { operation, offset }).await?;
        sink(&bytes)?;
        let read_something = part.next > offset;
        offset = part.next;
        if part.complete || (!follow && !read_something) {
            break part.operation;
        }
        if read_something {
            pause = soonest;
        } else {
            tokio::time::sleep(pause).await;
            pause = latest.min(pause * 2);
        }
    };
    // The whole log of a finished operation is read: a session lost before
    // its status answers keeps the state the log came with, without what
    // the operation made; any other error is one.
    let view = if view.finished_at.is_some() {
        if let Some(told) = link.status_unless_lost(operation).await? {
            told
        } else {
            link.settle(&view);
            view
        }
    } else {
        view
    };
    Ok(OperationAnswer { operation: view })
}
