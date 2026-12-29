//! The deploy capabilities of the port (docs/server.md, B8): plans, resources,
//! lifecycle, observation and bounded logs. Strategies live in the core and
//! use these as steps; every call is safe to repeat.
use crate::{BackendError, Work};
use std::collections::{BTreeMap, BTreeSet};
use vsdeploy_domain::{
    ConfigName, Digest, InstallationId, InstanceIndex, LogicalName, NetworkId, Notice, OperationId,
    PlanId, ResourceId, Version,
    attachment::Attachment,
    check::{CheckName, CheckResult, CheckRun},
    exec::CommandLine,
    logs::{LogCursor, LogFilter},
    manifest::ProjectDefinition,
    once::{OnceEnd, TimeLimit},
    plan::{BackendPlan, DigestParts, Plan, PublishedPort},
    release::ArtifactIdentity,
    resource::NativeIdentity,
    settings::HostBinding,
    status::{RunState, ServiceFacts},
};

/// A configuration file a service may see: its name, the keyed digest of its
/// content the core computed (its native file name) and its bytes.
#[derive(Clone, Copy, Debug)]
pub struct ConfigFile<'a> {
    pub name: &'a ConfigName,
    pub keyed: Digest,
    pub bytes: &'a [u8],
}

/// Everything a Plan is rendered from, resolved by the core.
#[derive(Clone, Copy, Debug)]
pub struct PlanInput<'a> {
    pub installation: InstallationId,
    pub instance: InstanceIndex,
    pub definition: &'a ProjectDefinition,
    pub artifacts: &'a BTreeMap<LogicalName, ArtifactIdentity>,
    /// The Revision's configuration files without their bytes: the digests
    /// of the files a service sees enter its definition digest.
    pub configs: &'a BTreeMap<ConfigName, Digest>,
    /// The Installation's resources the Revision binds.
    pub volumes: &'a BTreeMap<LogicalName, ResourceId>,
    pub published: &'a [PublishedPort],
    /// The networks of the Store its services join. All services of the
    /// Installation reach each other by name besides, also one that
    /// [`Service::internet`] keeps from everything outside.
    ///
    /// [`Service::internet`]: vsdeploy_domain::manifest::Service::internet
    pub networks: &'a [Attachment],
    /// A private, empty directory for checking the rendered files; the core
    /// removes it afterwards.
    pub scratch: &'a std::path::Path,
}

/// A rendered Plan: the backend's own text and each service's digest parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rendered {
    pub backend: BackendPlan,
    pub services: BTreeMap<LogicalName, DigestParts>,
}

/// The checks of one Plan, run by `operation`.
#[derive(Clone, Copy, Debug)]
pub struct CheckRequest<'a> {
    pub operation: OperationId,
    pub plan: &'a Plan,
    pub configs: &'a [ConfigFile<'a>],
}

/// A command to run once, by `operation`, in a new container of a service of
/// the active Plan.
#[derive(Clone, Copy, Debug)]
pub struct RunRequest<'a> {
    pub operation: OperationId,
    /// The active Plan, whose networks the container joins.
    pub plan: &'a Plan,
    /// What that Plan was rendered from.
    pub input: &'a PlanInput<'a>,
    pub configs: &'a [ConfigFile<'a>],
    /// One of the Plan's services.
    pub service: &'a LogicalName,
    pub command: &'a CommandLine,
    pub limit: TimeLimit,
}

pub trait Plans {
    /// Render the native files of a Plan and check them; creates nothing on
    /// the host.
    fn render(&self, input: &PlanInput<'_>, work: &mut dyn Work) -> Result<Rendered, BackendError>;
    /// Run the Release's declared checks against the Plan in their order, each
    /// as a one-off container of its service without volumes, until one does
    /// not pass; tell `progress` as each starts and ends (D40). A check
    /// command that fails is a failed Check; a native failure is an error.
    /// One stopped at its time limit has ended when this returns.
    fn check(
        &self,
        request: &CheckRequest<'_>,
        work: &mut dyn Work,
        progress: &mut dyn CheckProgress,
    ) -> Result<CheckResult, BackendError>;
    /// Run a command to its end in a new container that has what the service
    /// has: image, user, environment, configs, volumes, networks, native
    /// options and limits. It takes nothing from the service, which may run
    /// meanwhile: no published port and no name on a network. What the
    /// command prints goes to the operation log marked as the command's
    /// ([`NativeCommand::mark_output`]). A command that fails is an answer; a native failure is
    /// an error. One ended at its time limit has ended when this returns.
    ///
    /// [`NativeCommand::mark_output`]: crate::NativeCommand::mark_output
    fn run_once(
        &self,
        request: &RunRequest<'_>,
        work: &mut dyn Work,
    ) -> Result<OnceEnd, BackendError>;
}

/// What the core records of a Check while it runs (D40): the check that
/// runs, and each run once it ended, so a client sees every check apart.
pub trait CheckProgress {
    /// The check at place `index` (from 1) of the `total` declared starts;
    /// an error (a cancel) stops the Check before it.
    fn starting(&mut self, index: u16, total: u16, name: CheckName) -> Result<(), BackendError>;
    /// It ended: `run` is what the Check's record keeps of it.
    fn finished(&mut self, index: u16, run: &CheckRun) -> Result<(), BackendError>;
}

/// Progress nobody records, for a caller that only wants the result.
#[derive(Clone, Copy, Debug, Default)]
pub struct Unobserved;
impl CheckProgress for Unobserved {
    fn starting(&mut self, _: u16, _: u16, _: CheckName) -> Result<(), BackendError> {
        Ok(())
    }
    fn finished(&mut self, _: u16, _: &CheckRun) -> Result<(), BackendError> {
        Ok(())
    }
}

/// One recorded volume of an Installation.
#[derive(Clone, Copy, Debug)]
pub struct VolumeRef<'a> {
    pub resource: ResourceId,
    pub name: &'a LogicalName,
    /// `None` while only its creation intent is recorded.
    pub native: Option<&'a NativeIdentity>,
}

pub trait Resources {
    /// Create the volume of `resource`, or adopt one that carries this
    /// Store's, Installation's and Resource's labels; refuse a foreign one.
    fn create(
        &self,
        installation: InstallationId,
        volume: VolumeRef<'_>,
        work: &mut dyn Work,
    ) -> Result<NativeIdentity, BackendError>;
    /// Refuse, naming them, volumes that are missing or not owned (invariant 6).
    fn verify(
        &self,
        installation: InstallationId,
        volumes: &[VolumeRef<'_>],
        work: &mut dyn Work,
    ) -> Result<(), BackendError>;
    /// Remove every listed volume after checking its labels; already absent
    /// counts as done (invariant 7).
    fn remove(
        &self,
        installation: InstallationId,
        volumes: &[VolumeRef<'_>],
        work: &mut dyn Work,
    ) -> Result<(), BackendError>;
}

pub trait Lifecycle {
    /// Whether these host bindings can be published now; the refusal names
    /// one that cannot and why. Asked before anything stops.
    fn publishable(
        &self,
        bindings: &[HostBinding],
        work: &mut dyn Work,
    ) -> Result<(), BackendError>;
    /// Whether every network the Plan's services join is this Store's or does
    /// not exist yet, so that `start` can make it. Asked before anything
    /// stops.
    fn networks_usable(&self, plan: &Plan, work: &mut dyn Work) -> Result<(), BackendError>;
    /// The services of the Plan's instance that run although what is installed
    /// for them is not what the Plan installs, as after an edit by hand:
    /// `start` refuses them until they are stopped. Asked before anything
    /// stops.
    fn altered(
        &self,
        plan: &Plan,
        work: &mut dyn Work,
    ) -> Result<BTreeSet<LogicalName>, BackendError>;
    /// Make the instance's installed services exactly the Plan's and start every
    /// service of it; one that runs keeps running. Its networks are made if
    /// they are missing. Never stops anything:
    /// refuses if a service it would change or remove is running. Adds a
    /// [`Notice::AlreadyRan`] for the services that ran before to `notices`,
    /// also when it fails after that.
    fn start(
        &self,
        plan: &Plan,
        configs: &[ConfigFile<'_>],
        notices: &mut Vec<Notice>,
        work: &mut dyn Work,
    ) -> Result<(), BackendError>;
    /// Stop these services of the Plan's instance; the strategy in the core
    /// decides which (D23). Adds a [`Notice::Killed`] for each that had to be
    /// killed to `notices`, also when it fails after that.
    fn stop(
        &self,
        plan: &Plan,
        services: &BTreeSet<LogicalName>,
        notices: &mut Vec<Notice>,
        work: &mut dyn Work,
    ) -> Result<(), BackendError>;
    /// Wait until the services without a health check have run 10 s without a
    /// restart (those with one were healthy when `start` returned).
    fn ready(&self, plan: &Plan, work: &mut dyn Work) -> Result<(), BackendError>;
    /// Whether the instance comes back after a host reboot.
    fn autostart(
        &self,
        installation: InstallationId,
        instance: InstanceIndex,
        on: bool,
        work: &mut dyn Work,
    ) -> Result<(), BackendError>;
    /// Stop and remove everything the Installation runs: the services of
    /// every instance, labelled containers, its private network and the
    /// configuration files. Volumes stay (`Resources::remove`), and so do the
    /// networks of the Store it joined.
    fn remove(&self, installation: InstallationId, work: &mut dyn Work)
    -> Result<(), BackendError>;
    /// Remove a network of the Store no Plan has any more; refuse one that is
    /// not this Store's. Already absent counts as done (invariant 7).
    fn remove_network(&self, network: NetworkId, work: &mut dyn Work) -> Result<(), BackendError>;
    /// Remove the Installation's configuration files whose keyed names are
    /// not in `keep` (the files of the Revisions it still has); a later check
    /// or start writes a missing file again.
    fn retain_configs(
        &self,
        installation: InstallationId,
        keep: &BTreeSet<Digest>,
        work: &mut dyn Work,
    ) -> Result<(), BackendError>;
}

/// What a backend observed of one service (D26): the state is required;
/// every other fact is optional, filled when the backend can read it from
/// a structured source, and never inferred.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Observed {
    pub state: RunState,
    /// The definition digest the running container carries, if it reported one.
    pub digest: Option<Digest>,
    pub facts: ServiceFacts,
}

/// The observed state of one instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstanceStatus {
    pub services: BTreeMap<LogicalName, Observed>,
    pub autostart: bool,
    /// Whether the network keeps other Installations out also by address: one
    /// made before 0.9.0 does not, until the Installation starts with nothing
    /// of it running. `None` when the backend did not say.
    pub isolated: Option<bool>,
    /// Why facts that are not there could not be read, if that is the reason.
    pub unread: Option<String>,
}

/// What runs, observed for many Plans at once: a Store is
/// one runtime account on one host, so one look at the backend answers for
/// every Plan, a few native commands however many there are.
pub trait Observation {
    /// The state of every service of each Plan's instance, by Plan; a Plan
    /// whose instance has nothing running gets its services as the backend
    /// reports them (stopped, absent). Never waits long.
    fn observe(
        &self,
        plans: &[&Plan],
        work: &mut dyn Work,
    ) -> Result<BTreeMap<PlanId, InstanceStatus>, BackendError>;
    /// The version of the software this backend drives, for a person to
    /// read. Never waits long.
    fn version(&self, work: &mut dyn Work) -> Result<Version, BackendError>;
}

/// What a bounded log read asks for (server.md, B8 "Logs"; D32). The core
/// passes it as the client sent it; the backend selects with it in its own
/// log store, so `lines` counts the lines it answers, never lines it read
/// and left out.
#[derive(Clone, Copy, Debug)]
pub struct LogRequest<'a> {
    /// These services of the Plan; empty: every service. A name the Plan
    /// does not have is refused.
    pub services: &'a BTreeSet<LogicalName>,
    /// The newest lines the filter selects, 1 … 10 000; a read after a
    /// cursor answers every line since, within the bound of [`LogText`].
    pub lines: u32,
    pub filter: &'a LogFilter,
    /// Only what came after the line this cursor of an earlier answer
    /// names (D21, `logs --follow`).
    pub after: Option<&'a LogCursor>,
}

/// The answer of a bounded log read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogText {
    /// UTF-8 lines `TIME SERVICE MESSAGE\n`, oldest first, at most 1 MiB:
    /// `TIME` RFC 3339 UTC with milliseconds, `SERVICE` the logical name or
    /// `-`, `MESSAGE` one line. The application's output is as it wrote it;
    /// any other line starts its message with its source's name and `: `.
    pub text: Vec<u8>,
    /// Older lines were dropped to stay within the bound.
    pub truncated: bool,
    /// Where this answer ended, for the next read; `None` when nothing was
    /// read and no cursor was given.
    pub cursor: Option<LogCursor>,
    /// Lines between the given cursor and this answer may be missing: the
    /// line it named is gone (the log was rotated) or the cursor could not
    /// be used, so the answer starts from what the backend still has.
    pub lost: bool,
}

/// Reading what the services of a Plan logged. How a backend collects the
/// logs is its own; this is what every backend answers.
pub trait Logs {
    /// The newest lines of `request` from the Plan's services, in all their
    /// instances and generations of containers. Refuses (nothing read) a
    /// service the Plan does not have, a filter the backend cannot honour
    /// exactly, and a host that keeps no logs the runtime account can read.
    fn read(
        &self,
        plan: &Plan,
        request: &LogRequest<'_>,
        work: &mut dyn Work,
    ) -> Result<LogText, BackendError>;
}
