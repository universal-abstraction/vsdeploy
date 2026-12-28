//! Operation tickets (D7): this machine's own record of every operation it
//! submits, written before the submission is sent, so the outcome can be
//! asked for later (`vsd operation show`) without naming a Target. One JSON
//! file per operation in `$XDG_STATE_HOME/vsdeploy/tickets/OPERATION_ID.json`
//! (default `~/.local/state`), mode 0600 in a 0700 directory.
//!
//! A ticket records how often its submission was sent and what the server
//! answered (D27c), and what the operation changes on this machine once it
//! succeeds ([`LocalEffect`], D33). It is written ahead of every send by
//! `crate::operations` and never deleted here: a refused ticket is marked,
//! so a wrong mark can be corrected.
use crate::{
    error::{Result, WorkspaceError},
    private_files,
    target::Target,
    workdir::copy::LocalCopy,
};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use vsdeploy_domain::{
    Digest, IdPrefix, InstallationId, InstallationName, OperationId, ProjectId, Reference, StoreId,
    Timestamp,
    operation::{OperationKind, Subject},
};
use vsdeploy_protocol::selector::Candidate;

/// The readable tickets and the files that could not be read.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Listed {
    pub tickets: Vec<Ticket>,
    pub unreadable: Vec<PathBuf>,
}

/// One submitted operation as the client remembers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ticket {
    pub operation: OperationId,
    pub target: Target,
    /// The Store the handshake confirmed; a later query checks it again.
    pub store: StoreId,
    /// The Project the submission expected; an operation on an object of the
    /// Store needs none.
    pub project: Option<ProjectId>,
    /// The Installation it acts on, if any.
    pub installation: Option<InstallationId>,
    pub kind: OperationKind,
    pub request_digest: Digest,
    pub created_at: Timestamp,
    /// How often the submission was sent, saved before each send.
    pub attempts: u32,
    pub state: TicketState,
    /// What the operation changes on this machine once it succeeds, until
    /// that is applied or found not to apply (D33).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<LocalEffect>,
    /// The server had no record of the operation [`ARRIVES_WITHIN`] after
    /// it was sent: it never arrived, and the history does not ask about it
    /// again. Sending it once more clears this.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub absent: bool,
    /// When the submission was sent the last time, if more than once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_again_at: Option<Timestamp>,
}

/// How long a submission may be on its way. A server records an operation
/// in the session that sent it, so one it does not know after this long
/// was lost with that session.
const ARRIVES_WITHIN: Duration = Duration::from_hours(1);

/// What an operation changes in the local state of this machine when it
/// succeeds. It is recorded when the operation is sent and applied by
/// whichever command learns the outcome, so an operation that was accepted
/// but not waited for does not leave local state behind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum LocalEffect {
    /// A push from the configuration copy in the working copy at `root`:
    /// the copy then stands on the new Revision. It applies only while the
    /// copy still stands on `base`, the base the push named (D29).
    Pushed {
        root: PathBuf,
        /// The Installation's name, which names the copy's directory.
        name: InstallationName,
        sent: crate::workdir::copy::Sent,
    },
    /// A publish sent while the working copy at `root` worked on this
    /// Installation: its configuration copy then follows the new Release,
    /// so the next push sends the copy for it (the update path, D31).
    Published {
        root: PathBuf,
        installation: InstallationId,
        name: InstallationName,
        /// Where the copy was when the publish was sent: a copy a person
        /// moved since is left where it is.
        from: crate::workdir::copy::Placement,
    },
}

/// What the server answered for a ticket's submission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketState {
    /// Not answered yet, or the answer was lost: the operation may exist.
    Pending,
    /// The server recorded the operation.
    Accepted,
    /// The server refused the only attempt before recording anything, and
    /// said why.
    Refused {
        code: vsdeploy_protocol::ErrorCode,
        message: String,
        at: Timestamp,
    },
}

impl Ticket {
    /// The ticket of a submission that was not sent yet; each send counts
    /// one attempt and saves the ticket first.
    pub fn new(
        submission: &vsdeploy_protocol::Submission,
        target: Target,
        store: StoreId,
        created_at: Timestamp,
    ) -> Result<Self> {
        Ok(Self {
            operation: submission.operation,
            target,
            store,
            project: submission.expected_project,
            installation: match submission.request.info().subject() {
                Subject::Installation(id) => Some(id),
                Subject::Store
                | Subject::Network(_)
                | Subject::Project
                | Subject::Release(_)
                | Subject::Operation(_) => None,
            },
            kind: submission.request.info().kind(),
            request_digest: submission.digest()?,
            created_at,
            attempts: 0,
            state: TicketState::Pending,
            effect: None,
            absent: false,
            sent_again_at: None,
        })
    }

    /// Count one more sending of the submission.
    pub(crate) fn sent_again(&mut self, now: Timestamp) {
        self.attempts += 1;
        self.absent = false;
        self.sent_again_at = Some(now);
    }

    /// The server has no record of the operation at `now`: a pending
    /// ticket old enough is not asked about again.
    pub(crate) fn unknown_at(&mut self, now: Timestamp) -> bool {
        let sent = self.sent_again_at.unwrap_or(self.created_at).unix_millis();
        let age = Duration::from_millis(now.unix_millis().saturating_sub(sent));
        let lost =
            matches!(self.state, TicketState::Pending) && !self.absent && age >= ARRIVES_WITHIN;
        self.absent |= lost;
        lost
    }

    /// `NotAccepted` marks the ticket refused only when it answers the sole
    /// attempt: an earlier attempt may still be committed by the server. A
    /// refused operation changes nothing here either.
    pub fn refuse(
        &mut self,
        code: vsdeploy_protocol::ErrorCode,
        message: &str,
        at: Timestamp,
    ) -> bool {
        let sole = self.attempts == 1;
        if sole {
            self.state = TicketState::Refused {
                code,
                message: message.to_owned(),
                at,
            };
            self.effect = None;
        }
        sole
    }

    /// The server has the operation: only a pending ticket becomes
    /// accepted; one a command settled meanwhile, accepted or refused,
    /// stays as it is (D27c).
    pub fn accept(&mut self) -> bool {
        let pending = matches!(self.state, TicketState::Pending);
        if pending {
            self.state = TicketState::Accepted;
            self.absent = false;
        }
        pending
    }

    /// The configuration copy the operation changes once it succeeds,
    /// while that is not applied: the copy under the Target it was sent
    /// through, also when a link reaches the Store by another name.
    pub(crate) fn changes(&self) -> Option<LocalCopy> {
        let (root, installation, name) = match self.effect.as_ref()? {
            LocalEffect::Pushed { root, name, .. } => (root, self.installation?, name),
            LocalEffect::Published {
                root,
                installation,
                name,
                ..
            } => (root, *installation, name),
        };
        Some(LocalCopy::in_root(root, &self.target, installation, name))
    }

    pub fn is_refused(&self) -> bool {
        matches!(self.state, TicketState::Refused { .. })
    }
}

/// The ticket directory of this user.
#[derive(Clone, Debug)]
pub struct Tickets {
    directory: PathBuf,
}
impl Tickets {
    /// The tickets under the XDG state directory `state_home`
    /// ([`crate::home::Home::tickets`]).
    pub fn new(state_home: &Path) -> Self {
        Self {
            directory: state_home
                .join(crate::edition::Edition::current().directory())
                .join("tickets"),
        }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The ticket of an operation, if this machine sent it and its file can
    /// be read.
    pub fn of(&self, operation: OperationId) -> Option<Ticket> {
        self.load(operation).ok()
    }

    fn path(&self, operation: OperationId) -> PathBuf {
        self.directory.join(format!("{operation}.json"))
    }

    /// Write a new ticket durably; an existing one for the ID is refused.
    pub fn save(&self, ticket: &Ticket) -> Result<()> {
        self.write(ticket, false)
    }

    /// Replace a ticket durably with its new attempts or state. Only for a
    /// ticket no other command can know yet; a change of one that exists
    /// goes through [`Tickets::transact`].
    fn update(&self, ticket: &Ticket) -> Result<()> {
        self.write(ticket, true)
    }

    /// Change a ticket as it is now: under the directory's lock, read it
    /// again, let `change` decide, write it if it says so, and answer it.
    /// Two commands that learn about one operation (the one that sent it
    /// and a later `operation show`) never write back what the other one
    /// already changed, such as an effect settled meanwhile.
    pub fn transact(
        &self,
        operation: OperationId,
        change: impl FnOnce(&mut Ticket) -> bool,
    ) -> Result<Ticket> {
        let _lock = self.lock()?;
        let stored = self.load(operation)?;
        let mut changed = stored.clone();
        if change(&mut changed) {
            self.update(&changed)?;
            return Ok(changed);
        }
        // Nothing was written: the answer is what a load reads, whatever
        // `change` did to its copy.
        Ok(stored)
    }

    /// Hold the lock of the ticket directory until the answer is dropped.
    fn lock(&self) -> Result<std::fs::File> {
        private_files::create_dir(&self.directory)?;
        let path = self.directory.join(".lock");
        private_files::lock(&path).map_err(|source| WorkspaceError::LocalIo {
            operation: "lock the tickets",
            path,
            source,
        })
    }

    /// The unfinished file lies in the directory itself: only files named
    /// after an operation are tickets.
    fn write(&self, ticket: &Ticket, replace: bool) -> Result<()> {
        private_files::create_dir(&self.directory)?;
        let path = self.path(ticket.operation);
        let text =
            serde_json::to_vec_pretty(ticket).map_err(|error| Self::invalid(&path, &error))?;
        if replace {
            private_files::replace(&self.directory, &path, &text)?;
        } else if !private_files::create(&self.directory, &path, &text)? {
            return Err(WorkspaceError::Io(std::io::ErrorKind::AlreadyExists.into()));
        }
        Ok(())
    }

    pub fn load(&self, operation: OperationId) -> Result<Ticket> {
        let path = self.path(operation);
        let text = std::fs::read(&path).map_err(|source| WorkspaceError::LocalIo {
            operation: "read the ticket",
            path: path.clone(),
            source,
        })?;
        serde_json::from_slice(&text).map_err(|error| Self::invalid(&path, &error))
    }

    /// Every ticket, oldest first, without refused ones unless `refused`.
    /// A file that cannot be read (written by another version, damaged) is
    /// skipped and named, so one bad file never hides the others.
    pub fn list(&self, refused: bool) -> Result<Listed> {
        let mut listed = Listed::default();
        for operation in self.ids()? {
            match self.load(operation) {
                Ok(ticket) if refused || !ticket.is_refused() => listed.tickets.push(ticket),
                Ok(_) => {}
                Err(_) => listed.unreadable.push(self.path(operation)),
            }
        }
        listed
            .tickets
            .sort_by_key(|ticket| (ticket.created_at, ticket.operation));
        Ok(listed)
    }

    /// Whether this machine holds the ticket of an operation.
    pub fn holds(&self, operation: OperationId) -> bool {
        self.path(operation).is_file()
    }

    /// Record that the server has the ticket's operation (D30: the ticket is
    /// confirmed and need not be asked about again).
    pub fn confirm(&self, operation: OperationId) -> Result<Ticket> {
        self.transact(operation, Ticket::accept)
    }

    /// The one ticket of `project`, or of no Project, in `store` whose
    /// operation starts with `prefix`, or none. The Store counts, not the Target: two Remotes may
    /// name one Store.
    pub fn find_in(
        &self,
        prefix: &IdPrefix,
        project: Option<ProjectId>,
        store: StoreId,
    ) -> Result<Option<Ticket>> {
        // Ambiguity counts only the tickets this command may see.
        self.find_where(prefix, |ticket| {
            ticket.store == store && ticket.project.is_none_or(|own| project == Some(own))
        })
    }

    /// The one ticket whose operation ID starts with `prefix` (D27a).
    pub fn select(&self, prefix: &IdPrefix) -> Result<Ticket> {
        self.find(prefix)?.ok_or_else(|| self.missing(prefix))
    }

    /// No ticket starts with `prefix`; outside a Project the server cannot
    /// be asked either.
    pub fn missing(&self, prefix: &IdPrefix) -> WorkspaceError {
        WorkspaceError::Ticket {
            path: self.directory.clone(),
            message: format!(
                "no ticket of this machine starts with '{prefix}'; run the command in the Project to find it on the server, or see `vsd operation list --local`"
            ),
        }
    }

    /// The one ticket whose operation ID starts with `prefix`, or none;
    /// several are ambiguous.
    pub fn find(&self, prefix: &IdPrefix) -> Result<Option<Ticket>> {
        self.find_where(prefix, |_| true)
    }

    /// [`Tickets::find`] among the tickets `keep` accepts.
    fn find_where(
        &self,
        prefix: &IdPrefix,
        keep: impl Fn(&Ticket) -> bool,
    ) -> Result<Option<Ticket>> {
        let mut matching = Vec::new();
        for operation in self.ids()? {
            if prefix.matches(operation.as_uuid()) {
                let ticket = self.load(operation)?;
                if keep(&ticket) {
                    matching.push(ticket);
                }
            }
        }
        if matching.len() <= 1 {
            return Ok(matching.pop());
        }
        let mut candidates: Vec<Candidate> = matching
            .iter()
            .map(|ticket| Candidate {
                reference: Reference::Operation(ticket.operation),
                created_at: Some(ticket.created_at),
                name: None,
            })
            .collect();
        candidates.sort_by_key(|candidate| candidate.created_at);
        Err(WorkspaceError::AmbiguousTicket {
            prefix: prefix.clone(),
            candidates,
        })
    }

    /// The operation IDs that have a ticket file.
    fn ids(&self) -> Result<Vec<OperationId>> {
        let entries = match std::fs::read_dir(&self.directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut ids = Vec::new();
        for entry in entries {
            let name = entry?.file_name();
            if let Some(Ok(operation)) = name
                .to_str()
                .and_then(|name| name.strip_suffix(".json"))
                .map(str::parse)
            {
                ids.push(operation);
            }
        }
        Ok(ids)
    }

    fn invalid(path: &Path, error: &serde_json::Error) -> WorkspaceError {
        WorkspaceError::Ticket {
            path: path.to_path_buf(),
            message: error.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    fn ticket(at: u64) -> Ticket {
        let submission = vsdeploy_protocol::Submission {
            operation: OperationId::generate(),
            step_of: None,
            expected_project: Some(vsdeploy_domain::ProjectId::generate()),
            request: vsdeploy_domain::operation::command::Start {
                installation: vsdeploy_domain::InstallationId::generate(),
            }
            .into(),
        };
        let target = "box/main".parse().unwrap();
        let store = StoreId::generate();
        let mut ticket =
            Ticket::new(&submission, target, store, Timestamp::from_unix_millis(at)).unwrap();
        ticket.attempts = 1;
        ticket
    }

    /// A command that learns its submission was accepted changes the
    /// ticket as it is under the lock: an effect another command settled
    /// meanwhile stays settled, and only a pending ticket becomes accepted.
    #[test]
    fn a_ticket_is_changed_as_it_is_under_its_lock() {
        let state = tempfile::tempdir().unwrap();
        let tickets = Tickets::new(state.path());
        let mut sent = ticket(10);
        sent.effect = Some(LocalEffect::Published {
            root: state.path().to_path_buf(),
            installation: vsdeploy_domain::InstallationId::generate(),
            name: "web".parse().unwrap(),
            from: crate::workdir::copy::Placement {
                release: vsdeploy_domain::ReleaseId::generate(),
                followed: None,
                choices: 0,
            },
        });
        tickets.save(&sent).unwrap();
        let lock = tickets.lock().unwrap();
        let sender = {
            let tickets = tickets.clone();
            std::thread::spawn(move || tickets.transact(sent.operation, Ticket::accept))
        };
        crate::testing::wait_for_a_waiter(&tickets.directory.join(".lock"));
        // Another command learned the outcome and settled the effect.
        let mut settled = tickets.load(sent.operation).unwrap();
        settled.state = TicketState::Accepted;
        settled.effect = None;
        tickets.update(&settled).unwrap();
        drop(lock);
        assert_eq!(sender.join().unwrap().unwrap(), settled);
        assert_eq!(tickets.load(sent.operation).unwrap(), settled);
    }

    #[test]
    fn an_unreadable_ticket_is_named_and_the_others_are_listed() {
        let state = tempfile::tempdir().unwrap();
        let tickets = Tickets::new(state.path());
        let good = ticket(10);
        tickets.save(&good).unwrap();
        let bad = OperationId::generate();
        std::fs::write(tickets.path(bad), b"{\"operation\": 1}").unwrap();
        let listed = tickets.list(false).unwrap();
        assert_eq!(listed.tickets, std::slice::from_ref(&good));
        assert_eq!(listed.unreadable, [tickets.path(bad)]);
        let confirmed = tickets.confirm(good.operation).unwrap();
        assert_eq!(
            tickets.load(confirmed.operation).unwrap().state,
            TicketState::Accepted
        );
        assert!(tickets.holds(confirmed.operation));
        assert!(!tickets.holds(OperationId::generate()));
    }

    #[test]
    fn tickets_are_private_unique_and_listed_oldest_first() {
        let state = tempfile::tempdir().unwrap();
        let tickets = Tickets::new(state.path());
        let left = tickets.list(true).unwrap().tickets;
        assert!(left.is_empty(), "{left:?}");
        let (late, early) = (ticket(20), ticket(10));
        tickets.save(&late).unwrap();
        tickets.save(&early).unwrap();
        assert!(tickets.save(&late).is_err());
        assert_eq!(tickets.load(late.operation).unwrap(), late);
        assert_eq!(tickets.list(false).unwrap().tickets, [early, late.clone()]);
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&state.path().join("vsdeploy/tickets")), 0o700);
        assert_eq!(mode(&tickets.path(late.operation)), 0o600);
    }

    #[test]
    fn a_ticket_is_selected_by_a_prefix_of_its_operation() {
        let state = tempfile::tempdir().unwrap();
        let tickets = Tickets::new(state.path());
        let with = |id: &str, at| Ticket {
            operation: id.parse().unwrap(),
            ..ticket(at)
        };
        let first = with("9f3e1a2b-0000-4000-8000-000000000001", 10);
        let second = with("9f3e1a2b-7000-4000-8000-000000000002", 20);
        tickets.save(&first).unwrap();
        tickets.save(&second).unwrap();
        let select = |text: &str| tickets.select(&text.parse().unwrap());
        assert_eq!(select("9f3e1a2b7").unwrap(), second);
        let ambiguous = select("9F3E").unwrap_err();
        assert_eq!(ambiguous.code(), "ambiguous_prefix");
        let listed: Vec<_> = ambiguous
            .candidates()
            .iter()
            .map(|candidate| candidate.reference)
            .collect();
        assert_eq!(
            listed,
            [
                Reference::Operation(first.operation),
                Reference::Operation(second.operation)
            ]
        );
        assert_eq!(select("0000a").unwrap_err().code(), "ticket");
    }

    #[test]
    fn a_prefix_is_ambiguous_only_among_the_tickets_of_its_scope() {
        let state = tempfile::tempdir().unwrap();
        let tickets = Tickets::new(state.path());
        let with = |id: &str, at| Ticket {
            operation: id.parse().unwrap(),
            ..ticket(at)
        };
        let mine = with("9f3e1a2b-0000-4000-8000-000000000001", 10);
        let other = with("9f3e1a2b-7000-4000-8000-000000000002", 20);
        tickets.save(&mine).unwrap();
        tickets.save(&other).unwrap();
        let prefix = "9f3e".parse().unwrap();
        assert_eq!(
            tickets.find(&prefix).unwrap_err().code(),
            "ambiguous_prefix"
        );
        let found = tickets.find_in(&prefix, mine.project, mine.store).unwrap();
        assert_eq!(
            found,
            Some(mine),
            "the other Project's ticket does not count"
        );
    }

    #[test]
    fn a_refusal_marks_only_a_sole_attempt_and_hides_the_ticket() {
        let state = tempfile::tempdir().unwrap();
        let tickets = Tickets::new(state.path());
        let mut refused = ticket(10);
        tickets.save(&refused).unwrap();
        let at = Timestamp::from_unix_millis(11);
        assert!(refused.refuse(
            vsdeploy_protocol::ErrorCode::NotFound,
            "no such Release",
            at
        ));
        tickets.update(&refused).unwrap();
        assert_eq!(tickets.load(refused.operation).unwrap(), refused);
        assert!(
            tickets.list(false).unwrap().tickets.is_empty(),
            "refused tickets are hidden"
        );
        assert_eq!(
            tickets.list(true).unwrap().tickets,
            [refused.clone()],
            "not deleted"
        );

        let mut retried = ticket(20);
        retried.attempts = 2;
        assert!(!retried.refuse(
            vsdeploy_protocol::ErrorCode::NotFound,
            "no such Release",
            at
        ));
        assert_eq!(
            retried.state,
            TicketState::Pending,
            "an earlier attempt may commit"
        );
    }

    /// Confirming answers what a fresh load reads, for a pending, an
    /// accepted and a refused ticket alike: a refused one stays refused.
    #[test]
    fn a_confirmation_answers_the_ticket_as_it_is_stored() {
        let state = tempfile::tempdir().unwrap();
        let tickets = Tickets::new(state.path());
        let (pending, accepted, mut refused) = (ticket(10), ticket(11), ticket(12));
        let mut accepted = Ticket {
            state: TicketState::Accepted,
            ..accepted
        };
        refused.attempts = 1;
        assert!(refused.refuse(
            vsdeploy_protocol::ErrorCode::Busy,
            "busy",
            Timestamp::from_unix_millis(3)
        ));
        for ticket in [&pending, &accepted, &refused] {
            tickets.save(ticket).unwrap();
        }
        for operation in [pending.operation, accepted.operation, refused.operation] {
            let answered = tickets.confirm(operation).unwrap();
            assert_eq!(answered, tickets.load(operation).unwrap());
        }
        assert_eq!(
            tickets.load(pending.operation).unwrap().state,
            TicketState::Accepted
        );
        assert!(tickets.load(refused.operation).unwrap().is_refused());
        // The submission path's transition is the same one.
        accepted.state = TicketState::Pending;
        assert!(accepted.accept());
        assert!(!accepted.accept());
        let answered = tickets.transact(refused.operation, Ticket::accept).unwrap();
        assert!(answered.is_refused(), "{answered:?}");
    }
}
