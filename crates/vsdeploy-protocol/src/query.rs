//! Read requests and their typed answers. Like commands (D8), each query is one
//! type: its parameters are its fields, its subject and access class are
//! declared by `impl Query`, and [`queries!`] is the only list. The list pairs
//! each query with its answer, so a reply of the wrong type cannot be built.
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Debug,
    str::FromStr,
};
use vsdeploy_domain::{
    ConfigName, Digest, IdPrefix, ImageReference, InstallationId, InstallationName, LogicalName,
    NetworkId, NetworkName, OperationId, PlanId, Reason, ReleaseId, ReleaseSequence, ResourceId,
    RevisionId, RevisionNumber, Timestamp, ValueError, Version,
    attachment::Attachment,
    installation::{Attention, Lifecycle, RunIntent, Selection},
    manifest::{OnChange, Storage},
    network::NetworkMember,
    operation::{AccessClass, Chain, Subject},
    payload::Payload,
    plan::PublishedPort,
    release::GitCommit,
    release::SourceProvenance,
    resource::ResourceState,
    revision::CopiedFrom,
    settings::{DeclaredSettings, InstallationSettings, SettingDifference, SettingsChange},
    status::{Health, RunState},
};

use crate::{
    PageLimit, PlanView,
    exec::{ExecList, ExecPage},
    overview::{Find, FoundProjects, Overview, OverviewPage, StoreDescribe, StoreDescription},
    selector::Resolve,
};

/// The answer type of a listed query; implemented by [`queries!`] only.
pub trait Answer {
    type Output: Into<QueryResult> + TryFrom<QueryResult> + Download;
}

/// Whether an answer is followed by bytes: a download announces its
/// [`Payload`] in the answer, and the bytes follow in chunk frames on the
/// query's request ID before any other reply of the session. Every answer type
/// says so explicitly.
pub trait Download {
    fn download(&self) -> Option<Payload>;
}

/// A read: its parameters are the fields of the implementing type.
pub trait Query:
    Answer + Clone + Debug + Serialize + DeserializeOwned + Into<QueryRequest>
{
    fn subject(&self) -> Subject;
    fn access(&self) -> AccessClass {
        AccessClass::Read
    }
}

/// The properties of any query, for code that holds a [`QueryRequest`].
pub trait QueryInfo {
    fn subject(&self) -> Subject;
    fn access(&self) -> AccessClass;
}
impl<Q: Query> QueryInfo for Q {
    fn subject(&self) -> Subject {
        Query::subject(self)
    }
    fn access(&self) -> AccessClass {
        Query::access(self)
    }
}

macro_rules! queries {
    ($($query:ident => $variant:ident($output:ty)),+ $(,)?) => {
        /// Every query of the protocol.
        #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
        pub enum QueryRequest {
            $($query($query),)+
        }
        impl QueryRequest {
            pub fn info(&self) -> &dyn QueryInfo {
                match self {
                    $(Self::$query(query) => query,)+
                }
            }
        }
        /// The answer to a [`QueryRequest`].
        #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
        pub enum QueryResult {
            $($variant($output),)+
        }
        impl QueryResult {
            /// The bytes that follow this answer, if it is a download.
            pub fn download(&self) -> Option<Payload> {
                match self {
                    $(Self::$variant(output) => Download::download(output),)+
                }
            }
        }
        $(
            impl From<$query> for QueryRequest {
                fn from(query: $query) -> Self {
                    Self::$query(query)
                }
            }
            impl Answer for $query {
                type Output = $output;
            }
            impl From<$output> for QueryResult {
                fn from(output: $output) -> Self {
                    Self::$variant(output)
                }
            }
            impl TryFrom<QueryResult> for $output {
                type Error = QueryResult;
                fn try_from(result: QueryResult) -> Result<Self, QueryResult> {
                    if let QueryResult::$variant(output) = result {
                        Ok(output)
                    } else {
                        Err(result)
                    }
                }
            }
        )+
    };
}

queries!(
    ReleaseList => Releases(ReleasePage),
    ReleaseShow => Release(Box<ReleaseDetail>),
    ReleaseExamples => Examples(ExamplesDownload),
    InstallationList => Installations(InstallationPage),
    InstallationShow => Installation(Box<InstallationDetail>),
    RevisionConfigGet => Config(ConfigDownload),
    RevisionList => Revisions(RevisionPage),
    RevisionShow => Revision(Box<RevisionEntry>),
    PlanShow => Plan(Box<PlanView>),
    InstallationLogs => Logs(LogsDownload),
    OperationList => Operations(OperationPage),
    OperationLog => OperationLogPart(Box<OperationLogDownload>),
    Resolve => Resolved(crate::selector::Resolved),
    NetworkList => Networks(NetworkPage),
    NetworkShow => Network(NetworkDetail),
    Overview => Overviews(OverviewPage),
    Find => FoundProjects(FoundProjects),
    StoreDescribe => StoreDescription(StoreDescription),
    ExecList => Execs(ExecPage),
);

/// Answers that are messages only.
macro_rules! no_download {
    ($($output:ty),+ $(,)?) => {$(
        impl Download for $output {
            fn download(&self) -> Option<Payload> {
                None
            }
        }
    )+};
}
no_download!(
    ReleasePage,
    Box<ReleaseDetail>,
    InstallationPage,
    Box<InstallationDetail>,
    RevisionPage,
    Box<RevisionEntry>,
    Box<PlanView>,
    OperationPage,
    crate::selector::Resolved,
    NetworkPage,
    NetworkDetail,
    OverviewPage,
    FoundProjects,
    StoreDescription,
    ExecPage,
);

/// The Releases of the expected Project, newest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseList {
    pub limit: PageLimit,
    /// Only Releases published before this one; `None` starts at the newest.
    pub before: Option<ReleaseSequence>,
}
impl Query for ReleaseList {
    fn subject(&self) -> Subject {
        Subject::Project
    }
}

/// One Release in detail.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseShow {
    pub release: ReleaseId,
}
impl Query for ReleaseShow {
    fn subject(&self) -> Subject {
        Subject::Release(self.release)
    }
}

/// A Release in a list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseSummary {
    pub id: ReleaseId,
    /// Publication order; the downgrade guard compares it.
    pub sequence: ReleaseSequence,
    /// The application version, for display.
    pub version: Version,
    pub source: SourceProvenance,
    pub created_at: Timestamp,
    /// SHA-256 of the source archive.
    pub package: Digest,
    /// The publish that created it.
    pub created_by: OperationId,
    /// Its artifacts by name; their images are in [`ReleaseDetail`].
    pub artifacts: Vec<LogicalName>,
    /// The Installations whose Revisions use it; removal and prune keep a
    /// Release that has any.
    pub used_by: Vec<ReleaseUse>,
    /// When a Revision of it last started (Promote, start or restart).
    pub last_started_at: Option<Timestamp>,
}

/// One page of Releases; `next` is the `before` of the following page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleasePage {
    pub releases: Vec<ReleaseSummary>,
    pub next: Option<ReleaseSequence>,
}

/// How an Installation refers to a Release.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ReleaseUseKind {
    Active,
    Prepared,
    /// Only through a Revision that is neither active nor prepared.
    Revision,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseUse {
    pub installation: InstallationId,
    pub name: InstallationName,
    pub how: ReleaseUseKind,
    /// Its Revisions of the Release, oldest first.
    pub revisions: Vec<RevisionNumber>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigView {
    pub required: bool,
}

/// A Release with what it was built from, what it declares and who uses it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseDetail {
    pub summary: ReleaseSummary,
    pub artifacts: BTreeMap<LogicalName, ArtifactView>,
    /// Each service's update policy (D23).
    pub services: BTreeMap<LogicalName, OnChange>,
    pub configs: BTreeMap<ConfigName, ConfigView>,
    #[allow(
        clippy::zero_sized_map_values,
        reason = "Storage has one variant today (docs/extensions.md); the map keeps the shape later kinds fill"
    )]
    pub resources: BTreeMap<LogicalName, Storage>,
    /// The ports and networks an Installation of it settles.
    pub declared: DeclaredSettings,
}

/// The image of one artifact of a Release (D22): Releases with the same
/// content share it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactView {
    /// The native image ID.
    pub image: Digest,
    /// Layers and configuration without vsd's labels.
    pub content: Digest,
    /// The registry image it was pulled from; `None` when built from the sources.
    pub pulled: Option<ImageReference>,
    /// The publish that built or pulled the image; another than the
    /// Release's own when the image was reused (D24) or shared (D22).
    pub made_by: OperationId,
}

/// The example files of the configs a Release declares, as a
/// [`vsdeploy_domain::config_set::ConfigSet`]; it starts a configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseExamples {
    pub release: ReleaseId,
}
impl Query for ReleaseExamples {
    fn subject(&self) -> Subject {
        Subject::Release(self.release)
    }
}

/// The examples of a Release; the encoded set follows the answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExamplesDownload {
    pub release: ReleaseId,
    pub payload: Payload,
}
impl Download for ExamplesDownload {
    fn download(&self) -> Option<Payload> {
        Some(self.payload)
    }
}

/// An Installation named by its ID, a prefix of its ID or its name (D27a).
/// A name is looked up among the Project's Installations that are not
/// removed; an ID or a prefix also finds a removed one. Commands take IDs
/// only, so a client resolves a selector before it submits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstallationSelector {
    Id(InstallationId),
    Prefix(IdPrefix),
    Name(InstallationName),
}
impl FromStr for InstallationSelector {
    type Err = ValueError;
    /// A whole UUID is an ID, hex digits are a prefix, anything else is a
    /// name: a name never looks like a prefix.
    fn from_str(text: &str) -> Result<Self, ValueError> {
        if let Ok(id) = text.parse::<InstallationId>() {
            return Ok(Self::Id(id));
        }
        match text.parse::<IdPrefix>() {
            Ok(prefix) => Ok(Self::Prefix(prefix)),
            Err(_) => InstallationName::new(text).map(Self::Name),
        }
    }
}
impl std::fmt::Display for InstallationSelector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Id(id) => write!(f, "{id}"),
            Self::Prefix(prefix) => write!(f, "{prefix}"),
            Self::Name(name) => write!(f, "{name}"),
        }
    }
}
impl InstallationSelector {
    /// The Installation an ID names; a prefix or a name needs a lookup.
    pub fn id(&self) -> Option<InstallationId> {
        if let Self::Id(id) = self {
            Some(*id)
        } else {
            None
        }
    }
}

/// The Installations of the expected Project that are not removed, by name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallationList {
    pub limit: PageLimit,
    /// Only Installations whose name sorts after this one.
    pub after: Option<InstallationName>,
}
impl Query for InstallationList {
    fn subject(&self) -> Subject {
        Subject::Project
    }
}

/// One Installation in detail, also a removed one when named by ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallationShow {
    pub installation: InstallationSelector,
    /// Observe what runs (`InstallationDetail::runtime`); a command that only
    /// needs the Installation's records leaves it out and runs nothing on
    /// the host.
    pub observe: bool,
}
impl Query for InstallationShow {
    fn subject(&self) -> Subject {
        match &self.installation {
            InstallationSelector::Id(id) => Subject::Installation(*id),
            InstallationSelector::Prefix(_) | InstallationSelector::Name(_) => Subject::Project,
        }
    }
}

/// An Installation in a list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallationSummary {
    pub id: InstallationId,
    pub name: InstallationName,
    pub lifecycle: Lifecycle,
    /// The newest Revision, also one that was only prepared.
    pub latest_revision: Option<RevisionId>,
    /// Whether the active selection should run.
    pub run_intent: RunIntent,
    pub active: Option<ActiveView>,
    pub prepared: Option<Selection>,
    pub attention: Option<Attention>,
    /// When it last started or stopped (the newest successful Promote,
    /// start, restart or stop).
    pub since: Option<Timestamp>,
    /// When the operation that created it finished.
    pub created_at: Option<Timestamp>,
    /// The Release a Promote is compared with: an older one is a downgrade
    /// (D36).
    pub baseline: Option<ReleaseSequence>,
}

/// The active selection with its Release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveView {
    pub selection: Selection,
    /// The active Revision's number (D29).
    pub revision_number: RevisionNumber,
    pub release: ReleaseId,
    pub release_sequence: ReleaseSequence,
    pub release_version: Version,
}

/// An Installation in a list with what runs, as the backend observes it
/// when the list is answered (D30: never the last requested intent alone).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallationEntry {
    pub summary: InstallationSummary,
    pub runtime: RuntimeView,
}

/// One page of Installations; `next` is the `after` of the following page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallationPage {
    pub installations: Vec<InstallationEntry>,
    pub next: Option<InstallationName>,
}

/// A resource of an Installation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceView {
    pub id: ResourceId,
    pub storage: Storage,
    pub state: ResourceState,
}

/// A Revision without its configuration: names only, never contents or
/// digests (a digest of a short secret can be guessed).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionSummary {
    pub id: RevisionId,
    /// Its number within the Installation (D29).
    pub number: RevisionNumber,
    pub release: ReleaseId,
    pub configs: Vec<ConfigName>,
    pub bindings: BTreeMap<LogicalName, ResourceId>,
    pub settings: InstallationSettings,
    /// The Revision that was newest when this one was created.
    pub derived_from: Option<RevisionId>,
    /// The Revision this one copies, if it is a copy (a rollback, D36).
    pub copied_from: Option<CopiedFrom>,
    pub created_at: Timestamp,
    pub created_by: OperationId,
}

/// The Revisions of one Installation, newest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionList {
    pub installation: InstallationId,
    pub limit: PageLimit,
    /// Only Revisions with a lower number, whether or not this one still
    /// exists; `None` starts at the newest.
    pub before: Option<RevisionNumber>,
}
impl Query for RevisionList {
    fn subject(&self) -> Subject {
        Subject::Installation(self.installation)
    }
}

/// One Revision of an Installation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionShow {
    pub installation: InstallationId,
    pub revision: RevisionId,
}
impl Query for RevisionShow {
    fn subject(&self) -> Subject {
        Subject::Installation(self.installation)
    }
}

/// The prepared Plan of an Installation, as its Prepare answered. Another Plan
/// is refused: what it would do was compared with a version that need not run
/// any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanShow {
    pub installation: InstallationId,
    pub plan: PlanId,
}
impl Query for PlanShow {
    fn subject(&self) -> Subject {
        Subject::Installation(self.installation)
    }
}

/// A Revision with its Release and what the Installation does with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of one Revision, plain fields for readers and scripts"
)]
pub struct RevisionEntry {
    pub revision: RevisionSummary,
    pub release_sequence: ReleaseSequence,
    pub release_version: Version,
    /// The Revision runs now (the active selection).
    pub active: bool,
    /// The prepared Plan is of this Revision.
    pub prepared: bool,
    /// The newest Revision, also one that was only prepared.
    pub latest: bool,
    /// A Promote, start or restart of it succeeded at least once: a known-good
    /// version that `revision prune` keeps before the others.
    pub has_run: bool,
    /// A Promote stopped what ran before for it, whatever came of it.
    pub switched: bool,
    /// Why its newest Promote did not bring it up, unless it ran since.
    pub trouble: Option<vsdeploy_domain::symptom::Trouble>,
    /// What it changed against the Revision it was made over;
    /// `None` without one or when that Revision was removed.
    pub changes: Option<ConfigChanges>,
}

/// How a Revision differs from its base. Config contents are compared on
/// the server; their digests never leave it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigChanges {
    pub base: RevisionId,
    pub release_changed: bool,
    /// The Release of the base.
    pub release_before: ReleaseSequence,
    pub added: Vec<ConfigName>,
    pub changed: Vec<ConfigName>,
    pub removed: Vec<ConfigName>,
    /// The settings that differ, each with both values.
    pub settings: Vec<SettingDifference>,
}

/// One page of Revisions; `next` is the `before` of the following page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionPage {
    pub revisions: Vec<RevisionEntry>,
    pub next: Option<RevisionNumber>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallationDetail {
    pub summary: InstallationSummary,
    pub resources: BTreeMap<LogicalName, ResourceView>,
    pub latest_revision: Option<RevisionSummary>,
    pub settings: SettingsView,
    /// What runs now, observed when the Installation was shown; `None` when
    /// it was not asked for.
    pub runtime: Option<RuntimeView>,
    /// The version that is prepared and does not run.
    pub waiting: Option<WaitingView>,
    /// The newest Check of the prepared Plan, when it did not pass: a Promote
    /// of that Plan is refused.
    pub failed_check: Option<crate::CheckView>,
    /// The Revision a rollback goes back to; only looked for while the
    /// Installation needs attention.
    pub fallback: Option<RevisionNumber>,
    /// A rollback left code that does not return by itself.
    pub went_back: bool,
    pub created_by: OperationId,
    pub updated_by: OperationId,
}

/// The prepared version, when it is not the one that runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingView {
    pub revision: RevisionId,
    pub revision_number: RevisionNumber,
    pub plan: PlanId,
    pub release: ReleaseId,
    pub release_sequence: ReleaseSequence,
    pub release_version: Version,
    pub prepared_at: Timestamp,
    /// Whether its newest Check passed; `None` when none ran.
    pub checked: Option<bool>,
    /// Nobody switched to it: it goes when another version is prepared.
    pub unswitched: bool,
    /// The services its Prepare was allowed to restart; its Promote names them
    /// again.
    pub restart: BTreeSet<LogicalName>,
    /// The newer Release that a Promote of this one goes back from.
    pub baseline: Option<ReleaseSequence>,
}

/// The settings of an Installation as a person changes them: those of its
/// newest Revision, or the ones its first will start with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsView {
    /// The values that are decided.
    pub values: SettingsChange,
    /// Values for ports and networks only another Release has: they count again
    /// once one of its Revisions follows.
    pub waiting: SettingsChange,
    /// What there is to settle: what the Release of the newest Revision
    /// declares, or the Project's newest Release before the first.
    pub declared: DeclaredSettings,
    /// That Release's number; `None` when the Project has none.
    pub release: Option<ReleaseSequence>,
    /// The commit of the settings file delivered last.
    pub delivered: Option<GitCommit>,
}

/// The observed runtime of an Installation's active Plan; never stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuntimeView {
    NothingActive,
    /// The backend could not be asked (the reason says why).
    Unavailable {
        reason: Reason,
    },
    Observed {
        /// Whether the instance comes back after a host reboot.
        autostart: bool,
        /// Whether other Installations are kept out of its network also by
        /// address; `None` when the backend did not say.
        isolated: Option<bool>,
        /// Why facts are missing that the backend could not read this time;
        /// the states of the services are known all the same.
        unread: Option<Reason>,
        services: BTreeMap<LogicalName, ServiceView>,
    },
}

/// What an observed runtime amounts to, in one word: the rule `installation
/// ls` and `show` both use, kept with the view so every client reads it the
/// same way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
    NotDeployed,
    /// The backend could not be asked, or nothing runs and the state of
    /// some service is unknown to it.
    Unknown,
    /// Every service runs; `unhealthy` of them fail their health check, and
    /// `outdated` run another definition than the active Plan's.
    Running {
        unhealthy: usize,
        outdated: usize,
    },
    /// Some service is starting and none has failed.
    Starting,
    /// Some run, some do not.
    Degraded {
        running: usize,
        total: usize,
    },
    Stopped,
    /// Nothing runs and a service failed.
    Failed,
}

impl RuntimeView {
    pub fn condition(&self) -> Condition {
        let services = match self {
            Self::NothingActive => return Condition::NotDeployed,
            Self::Unavailable { .. } => return Condition::Unknown,
            Self::Observed { services, .. } => services,
        };
        let count = |test: &dyn Fn(&ServiceView) -> bool| {
            services.values().filter(|service| test(service)).count()
        };
        let total = services.len();
        let running = count(&|service| service.state == RunState::Running);
        let failed = count(&|service| service.state == RunState::Failed);
        let starting = count(&|service| service.state == RunState::Starting);
        let unknown = count(&|service| service.state == RunState::Unknown);
        if total > 0 && running == total {
            return Condition::Running {
                unhealthy: count(&|service| service.facts.health == Some(Health::Unhealthy)),
                outdated: count(&|service| service.current == Some(false)),
            };
        }
        if starting > 0 && failed == 0 {
            return Condition::Starting;
        }
        match (running, failed) {
            // An unknown state is no evidence that a service stopped.
            (0, 0) if unknown > 0 => Condition::Unknown,
            (0, 0) => Condition::Stopped,
            (0, _) => Condition::Failed,
            (running, _) => Condition::Degraded { running, total },
        }
    }
}

impl std::fmt::Display for Condition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotDeployed => f.write_str("not deployed"),
            Self::Unknown => f.write_str("unknown"),
            Self::Running {
                unhealthy: 0,
                outdated: 0,
            } => f.write_str("running"),
            Self::Running {
                unhealthy,
                outdated,
            } => {
                let mut notes = Vec::new();
                if *unhealthy > 0 {
                    notes.push(format!("{unhealthy} unhealthy"));
                }
                if *outdated > 0 {
                    notes.push(format!("{outdated} outdated"));
                }
                write!(f, "running, {}", notes.join(", "))
            }
            Self::Starting => f.write_str("starting"),
            Self::Degraded { running, total } => write!(f, "degraded {running}/{total}"),
            Self::Stopped => f.write_str("stopped"),
            Self::Failed => f.write_str("failed"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceView {
    pub on_change: OnChange,
    pub state: RunState,
    /// Whether the running container has the active Plan's definition;
    /// `None` when its digest was not observed.
    pub current: Option<bool>,
    /// What the backend could read besides the state (D26).
    pub facts: vsdeploy_domain::status::ServiceFacts,
    /// The host bindings of its ports in the active Plan.
    pub ports: Vec<PublishedPort>,
    /// The networks of the Store it joins in the active Plan.
    pub networks: Vec<Attachment>,
}

/// The newest log lines of an Installation's active Plan that a filter
/// selects: a private read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallationLogs {
    pub installation: InstallationId,
    /// These services; none: every service of the active Plan.
    pub services: BTreeSet<LogicalName>,
    /// The newest lines the filter selects, counted after selecting; a read
    /// `after` a cursor answers every line since, within the bound.
    pub lines: LogLines,
    pub filter: vsdeploy_domain::logs::LogFilter,
    /// Only what came after this cursor of an earlier answer (D21,
    /// `logs --follow`); the backend alone gives it meaning.
    pub after: Option<vsdeploy_domain::logs::LogCursor>,
}
impl Query for InstallationLogs {
    fn subject(&self) -> Subject {
        Subject::Installation(self.installation)
    }
    fn access(&self) -> AccessClass {
        AccessClass::PrivateRead
    }
}

/// How many lines bounded logs return: 1 … 10 000.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct LogLines(u32);
impl LogLines {
    pub const MAX: u32 = 10_000;
    /// What the CLI asks for unless told otherwise.
    pub const DEFAULT: Self = Self(200);
    pub fn new(lines: u32) -> Result<Self, ValueError> {
        if (1..=Self::MAX).contains(&lines) {
            Ok(Self(lines))
        } else {
            Err(ValueError::new("log lines", "expected 1 to 10000"))
        }
    }
    pub fn get(self) -> u32 {
        self.0
    }
}
impl TryFrom<u32> for LogLines {
    type Error = ValueError;
    fn try_from(lines: u32) -> Result<Self, ValueError> {
        Self::new(lines)
    }
}
impl From<LogLines> for u32 {
    fn from(lines: LogLines) -> Self {
        lines.0
    }
}

/// Bounded logs; the UTF-8 text `TIME SERVICE MESSAGE` follows the answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogsDownload {
    pub installation: InstallationId,
    pub plan: PlanId,
    /// Older lines were dropped to keep the newest 1 MiB.
    pub truncated: bool,
    /// Where this answer ended, for the next read after it.
    pub cursor: Option<vsdeploy_domain::logs::LogCursor>,
    /// Lines since the given cursor may be missing (the log was rotated, or
    /// the cursor could not be used and the read started again).
    pub lost: bool,
    pub payload: Payload,
}
impl Download for LogsDownload {
    fn download(&self) -> Option<Payload> {
        Some(self.payload)
    }
}

/// The configuration of a Revision (`config pull`): a private read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionConfigGet {
    pub installation: InstallationId,
    /// `None`: the installed Revision, or the newest while there is none.
    pub revision: Option<RevisionId>,
}
impl Query for RevisionConfigGet {
    fn subject(&self) -> Subject {
        Subject::Installation(self.installation)
    }
    fn access(&self) -> AccessClass {
        AccessClass::PrivateRead
    }
}

/// A Revision's configuration; the encoded set follows the answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigDownload {
    pub revision: RevisionId,
    pub release: ReleaseId,
    /// The Revision's settings (published ports and networks).
    pub settings: InstallationSettings,
    /// The number of the Revision a push is made over now: the base of one
    /// that starts from this copy (D29).
    pub base: RevisionNumber,
    pub payload: Payload,
}
impl Download for ConfigDownload {
    fn download(&self) -> Option<Payload> {
        Some(self.payload)
    }
}

/// The operations of the expected Project, or of one of its Installations,
/// newest first: what every client started, not only this one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationList {
    pub installation: Option<InstallationId>,
    pub limit: PageLimit,
    /// Only what was accepted before this operation: a command is where its
    /// newest step is. `None` starts at the newest.
    pub before: Option<OperationId>,
    /// Every operation by itself, also the steps of one command.
    pub steps: bool,
}
impl Query for OperationList {
    fn subject(&self) -> Subject {
        self.installation
            .map_or(Subject::Project, Subject::Installation)
    }
}

/// One page of the history; `next` is the `before` of the following page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationPage {
    pub operations: Vec<OperationEntry>,
    pub next: Option<OperationId>,
}

/// One command of the history: an operation, or the several operations a
/// client ran as one command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationEntry {
    /// The operation. Of several, the one that says how the command ended:
    /// the newest while it runs, else the newest that did not succeed, else
    /// the newest.
    pub operation: crate::OperationView,
    pub command: Option<CommandView>,
    pub about: Option<OperationAbout>,
}

/// A command that is several operations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandView {
    pub chain: Chain,
    pub started_at: Timestamp,
    /// When its newest operation finished, if that has.
    pub finished_at: Option<Timestamp>,
    /// How many operations it has.
    pub count: u32,
    /// Its operations, the first one first: of more than
    /// [`COMMAND_STEPS_MAX`] the newest.
    pub steps: Vec<crate::OperationView>,
}
/// The operations of one command a row of the history carries.
pub const COMMAND_STEPS_MAX: u32 = 100;

/// Which version a command was about, also one that was removed since.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationAbout {
    pub revision: Option<RevisionNumber>,
    /// The Revision a deploy or rollback was to replace.
    pub replaces: Option<RevisionNumber>,
    pub release: crate::selector::ReleaseLabel,
}

/// The networks of the Store that are not removed, by name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkList {
    pub limit: PageLimit,
    /// Only networks whose name sorts after this one.
    pub after: Option<NetworkName>,
}
impl Query for NetworkList {
    fn subject(&self) -> Subject {
        Subject::Store
    }
}

/// One network of the Store that is not removed, by its name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkShow {
    pub name: NetworkName,
}
impl Query for NetworkShow {
    fn subject(&self) -> Subject {
        Subject::Store
    }
}

/// A network of the Store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkSummary {
    pub id: NetworkId,
    pub name: NetworkName,
    pub lifecycle: Lifecycle,
    /// When the operation that created it finished.
    pub created_at: Option<Timestamp>,
}

/// A network with the services that join it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkDetail {
    pub summary: NetworkSummary,
    pub members: Vec<NetworkMember>,
}

/// One page of networks; `next` is the `after` of the following page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkPage {
    pub networks: Vec<NetworkSummary>,
    pub next: Option<NetworkName>,
}

/// Largest part of an operation log one answer carries.
pub const OPERATION_LOG_PART_MAX: u64 = 1024 * 1024;

/// The operation log after a byte offset (D21): a private read, because
/// build and check output can print anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationLog {
    pub operation: OperationId,
    /// The byte offset to read from; 0 is the start of the log.
    pub offset: u64,
}
impl Query for OperationLog {
    fn subject(&self) -> Subject {
        Subject::Operation(self.operation)
    }
    fn access(&self) -> AccessClass {
        AccessClass::PrivateRead
    }
}

/// A part of an operation log with the operation's state; the bytes from
/// `offset` to `next` follow the answer. Nothing more will come when the
/// operation has finished and `next` is the end of the log (`complete`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationLogDownload {
    pub operation: crate::OperationView,
    pub offset: u64,
    pub next: u64,
    pub complete: bool,
    pub payload: Payload,
}
impl Download for Box<OperationLogDownload> {
    fn download(&self) -> Option<Payload> {
        Some(self.payload)
    }
}
