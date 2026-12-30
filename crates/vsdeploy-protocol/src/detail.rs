//! What a finished operation did (D25): the objects its result names, built
//! by the server from its records when it answers, with the same views the
//! queries of those objects use.
use crate::{
    InstallationSummary, NetworkSummary, OperationAbout, ReleaseDetail, RevisionEntry, SettingsView,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use vsdeploy_domain::{
    ConfigName, InstallationName, LogicalName, NetworkName, OperationId, PlanId, ReleaseId,
    ReleaseSequence, RevisionId, RevisionNumber, Timestamp, Version,
    attachment::{Attachment, NetworkChange},
    check::{CheckName, CheckRun},
    effect::Effects,
    id::CheckId,
    installation::RunIntent,
    network::NetworkMember,
    operation::{OperationKind, OperationState},
    plan::PublishedPort,
    release::SourceProvenance,
};

/// The detail of a succeeded operation, by what its result names. Removals
/// carry what they removed in their result and have none. A Check that has
/// not succeeded, running or not, has the runs it recorded so far
/// ([`OperationDetail::Checking`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OperationDetail {
    /// The published Release; each artifact's `made_by` tells whether this
    /// publish built it.
    Published(ReleaseDetail),
    InstallationCreated(InstallationSummary),
    /// The created Revision with what it changed: a push, or a copy of an
    /// earlier Revision (D36).
    RevisionCreated(RevisionEntry),
    /// A change of the settings that made no Revision: the settings now.
    Settled(SettingsView),
    Prepared(Box<PlanView>),
    Checked(CheckView),
    /// A Check operation that has no verdict (yet): the checks the Release
    /// declares and those that ended (D40).
    Checking(CheckRunsView),
    /// What runs after a Promote, start or restart, and what it did to each
    /// service and why (D37): the effects the Promote recorded, or what the
    /// command asked of every service.
    Started {
        installation: InstallationSummary,
        effects: Effects,
    },
    Stopped(InstallationSummary),
    /// The operation a cancel was recorded on.
    Cancelled(CancelledOperation),
    NetworkCreated(NetworkSummary),
    /// The version whose container a command ran in once.
    Ran(OperationAbout),
    /// The object the result names was removed since.
    Gone,
}

/// The operation a cancel was recorded on, in the state it had when the
/// server answered: enough to name it and to say what may follow.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelledOperation {
    pub operation: OperationId,
    pub kind: OperationKind,
    pub state: OperationState,
    pub installation_name: Option<InstallationName>,
}

/// A Plan with what its Promote does to each service and why, as recorded
/// when it was prepared against the Plan that was active then (D37).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanView {
    pub plan: PlanId,
    pub revision: RevisionId,
    /// The Revision's number (D29).
    pub revision_number: RevisionNumber,
    /// The Revision this one is a copy of (D36).
    pub copied_from: Option<RevisionNumber>,
    pub release: ReleaseId,
    pub release_sequence: ReleaseSequence,
    pub release_version: Version,
    pub source: SourceProvenance,
    /// The Installation's baseline when its Release is older: a Promote then
    /// needs to say so (D36).
    pub baseline: Option<ReleaseSequence>,
    /// A rollback left this code, and it did not run since.
    pub rolled_back: bool,
    /// Of a copy with the code that runs already: the Revision that ran last
    /// with other code.
    pub other_code: Option<RevisionNumber>,
    /// The configs the Revision has.
    pub configs: BTreeSet<ConfigName>,
    /// The volumes its services keep data in.
    pub volumes: BTreeSet<LogicalName>,
    pub prepared_against: Option<PlanId>,
    /// The version it was prepared against; `None` when nothing ran or that
    /// Plan was removed since.
    pub replaces: Option<ReplacedPlan>,
    pub effects: Effects,
    /// What the effects do not say about their causes, for every service of
    /// `effects`.
    pub reasons: BTreeMap<LogicalName, Reasons>,
    /// What decides which program its services run, and how, where the
    /// version it was prepared against has it otherwise: only of the
    /// services both have.
    pub manifest_changes: Vec<ManifestChange>,
    pub published: Vec<PublishedPort>,
    /// The ports of the Release that are open on no address of the host, by
    /// service.
    pub closed: BTreeMap<LogicalName, BTreeSet<LogicalName>>,
    /// The networks of the Store its services join.
    pub networks: Vec<Attachment>,
    /// What that changes against the Plan it was prepared against; empty when
    /// that Plan was removed since.
    pub network_changes: Vec<NetworkChange>,
    /// The services of other Installations on those networks now: they and
    /// the services of this Plan reach every port of each other.
    pub neighbours: BTreeMap<NetworkName, Vec<NetworkMember>>,
    /// The `confirm` services named with `--restart`.
    pub restart: BTreeSet<LogicalName>,
    /// The volumes its Prepare created.
    pub created: Vec<LogicalName>,
    /// The version that waited and was removed for it (D66).
    pub displaced: Option<OperationAbout>,
    pub created_at: Timestamp,
}

/// The version a Plan was prepared against: what its Promote replaces.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplacedPlan {
    pub revision_number: RevisionNumber,
    pub release: ReleaseId,
    pub release_sequence: ReleaseSequence,
    pub release_version: Version,
    pub source: SourceProvenance,
    /// What the Installation is asked to do when the server answers: after
    /// `stop` nothing of this version runs, and a Promote starts every
    /// service, also one its effects keep.
    pub run_intent: RunIntent,
    /// `false` when it is installed and its deploy did not bring it up.
    pub came_up: bool,
    pub published: Vec<PublishedPort>,
    pub networks: Vec<Attachment>,
    /// The configs its Revision has.
    pub configs: BTreeSet<ConfigName>,
    /// Those the new Revision has with other content. The server compares
    /// digests and sends none.
    pub changed_configs: BTreeSet<ConfigName>,
}

/// One field of a service in the manifest that says what it runs: its
/// `command`, or a setting of its own for the backend, such as
/// `container.Entrypoint`. The values are as the manifest writes them; `None`
/// where the image or the backend decides.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestChange {
    pub service: LogicalName,
    pub field: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

/// Why a Promote touches one service, by the names a person knows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reasons {
    /// The configs it reads that were added, changed or removed.
    pub configs: BTreeSet<ConfigName>,
    /// What the manifest says about it is something else.
    pub manifest: bool,
    /// The services it waits for (`depends_on`) that do not simply keep
    /// running.
    pub waits_for: BTreeSet<LogicalName>,
}

/// A Check with every check as it ran.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckView {
    pub check: CheckId,
    pub plan: PlanId,
    pub passed: bool,
    /// The names of the checks the Release declares, in order (D40).
    pub declared: Vec<CheckName>,
    /// In declaration order, up to the first that did not pass.
    pub runs: Vec<CheckRun>,
    pub checked_at: Timestamp,
}

/// The checks of a Check operation as far as it got (D40).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRunsView {
    pub plan: PlanId,
    /// The names of the checks the Release declares, in order.
    pub declared: Vec<CheckName>,
    /// The checks that ended, in order.
    pub runs: Vec<CheckRun>,
}
