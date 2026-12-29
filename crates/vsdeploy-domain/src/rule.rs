//! Violations of the documented invariants of the first-release models.
use crate::{
    id::{InstallationId, OperationId, PlanId, ReleaseId, RevisionId},
    release::GitCommit,
    remedy::Remedy,
    settings::{HostBinding, Setting, SettingKey},
    value::{
        ConfigName, DraftGeneration, InstallationName, LogicalName, ProjectName, ReleaseSequence,
    },
};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RuleError {
    #[error("Project is registered as {registered:?}; this request names it {requested:?}")]
    ProjectNameMismatch {
        registered: ProjectName,
        requested: ProjectName,
    },
    #[error("a Release needs exactly one image identity per declared artifact")]
    ArtifactIdentities,
    #[error("Installation {0} is being removed or was removed")]
    InstallationNotActive(InstallationId),
    #[error("Installation {0} is not being removed")]
    InstallationNotDeleting(InstallationId),
    #[error("the object belongs to another Installation than {0}")]
    WrongInstallation(InstallationId),
    #[error("Release {0} is used by a Revision of an Installation")]
    ReleaseInUse(ReleaseId),
    #[error("an Installation named {0} exists already")]
    InstallationNameTaken(InstallationName),
    #[error("a network named {0} exists already")]
    NetworkNameTaken(crate::value::NetworkName),
    #[error("network {0} was removed")]
    NetworkRemoved(crate::value::NetworkName),
    #[error("network {0} is not being removed by this operation")]
    NetworkNotDeleting(crate::value::NetworkName),
    #[error("network {0} is being removed")]
    NetworkDeleting(crate::value::NetworkName),
    #[error(
        "network {network} is used by {}; disconnect them, or remove their Installations",
        members.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
    )]
    NetworkInUse {
        network: crate::value::NetworkName,
        members: Vec<crate::attachment::Named>,
    },
    #[error("network {0} does not exist")]
    NetworkMissing(crate::value::NetworkName),
    #[error(
        "the Release needs {} {} and nobody said which network of the server {} is",
        if .0.len() == 1 { "network" } else { "networks" },
        names(.0),
        if .0.len() == 1 { "it" } else { "each" }
    )]
    NetworkUndecided(Vec<LogicalName>),
    #[error("{0} is given twice")]
    SettingTwice(SettingKey),
    #[error(
        "{key} was changed meanwhile and is {} now; nothing was changed, look at it and repeat \
         the command",
        now.as_ref().map_or_else(|| "not set".to_owned(), |now| now.value())
    )]
    SettingChangedMeanwhile {
        key: SettingKey,
        /// The value it has; `None` where there is none to decide.
        now: Option<Box<Setting>>,
    },
    #[error(
        "the Release does not declare {key}; it has {}",
        if declared.is_empty() { "none".to_owned() } else { declared.join(", ") }
    )]
    SettingNotDeclared {
        key: SettingKey,
        /// The names it has instead.
        declared: Vec<String>,
    },
    #[error(
        "port {service}.{port} is published on {host}, but the Release has no such port{}; \
         publish another one there, or close it",
        if declared.is_empty() { String::new() } else { format!(" (it has {})", declared.join(", ")) }
    )]
    PortDropped {
        service: LogicalName,
        port: LogicalName,
        host: HostBinding,
        /// The ports the Release has.
        declared: Vec<String>,
    },
    #[error("the server has a value the file did not bring ({0})")]
    DecidedOnServer(crate::value::Reason),
    #[error(
        "a newer settings file was delivered already{}",
        .0.as_ref().map_or_else(String::new, |commit| format!(", from commit {commit}"))
    )]
    OlderFile(Option<GitCommit>),
    #[error(
        "the last settings file came from commit {0}, which this repository does not have, so \
         nobody can tell which file is newer"
    )]
    DeliveredCommitUnknown(GitCommit),
    #[error("another settings file was delivered meanwhile; repeat the command")]
    FileDeliveredMeanwhile,
    #[error(
        "Release {waiting} waits in Revision {revision} and was never deployed, so this change \
         would start it; deploy it first, or remove it"
    )]
    ReleaseWaiting {
        waiting: ReleaseSequence,
        revision: crate::value::RevisionNumber,
    },
    #[error(
        "this Installation went back from the code of Release {0}, so that code does not return by \
         itself; deploy a Release with the fix, or allow it"
    )]
    RolledBack(ReleaseSequence),
    /// The configuration of a push goes with a Release, and this one is the
    /// code a rollback left.
    #[error(
        "these files are for Release {left}, whose code this Installation went back from; Release \
         {runs} is deployed"
    )]
    PushRolledBack {
        left: ReleaseSequence,
        runs: ReleaseSequence,
    },
    #[error(transparent)]
    NameAmbiguous(Box<crate::attachment::Ambiguity>),
    #[error("the object refers to another Release than {0}")]
    WrongRelease(ReleaseId),
    #[error("the Draft is not open")]
    DraftNotOpen,
    #[error("the Draft is at generation {actual}, the request expects {expected}")]
    GenerationMismatch {
        expected: DraftGeneration,
        actual: DraftGeneration,
    },
    #[error("the Draft generation cannot advance further")]
    GenerationExhausted,
    #[error("config {0} is not in the Draft")]
    ConfigAbsent(ConfigName),
    #[error("required config {0} is missing")]
    RequiredConfigMissing(ConfigName),
    #[error("config {0} is not declared by the Release")]
    ConfigNotDeclared(ConfigName),
    #[error("{}", stale_base(*.base, *.newest))]
    StaleBase {
        /// The newest number given to a Revision of the Installation (D29).
        newest: Option<crate::value::RevisionNumber>,
        /// The number the copy is based on.
        base: Option<crate::value::RevisionNumber>,
    },
    #[error(
        "Revision {newest} of the Installation was created after Revision {seen}, the newest \
         when this copy was asked for; look at it and repeat the command"
    )]
    NewerRevision {
        /// The newest number given to a Revision of the Installation (D29).
        newest: crate::value::RevisionNumber,
        /// The newest number the client saw when it chose what to copy.
        seen: crate::value::RevisionNumber,
    },
    #[error("resource {0}: changing the storage or management of an existing resource is refused")]
    ResourceChanged(LogicalName),
    #[error("resource {0} is not bound to the Installation")]
    UnknownResource(LogicalName),
    #[error("resource {0} is not in a state that allows this step")]
    ResourceState(LogicalName),
    #[error("the Plan lists other services or roles than its Release")]
    PlanServices,
    #[error("a stored {0} record breaks the rules of its model")]
    InvalidRecord(&'static str),
    #[error("Revision {revision} is {how} and cannot be removed")]
    RevisionInUse {
        revision: RevisionId,
        how: &'static str,
    },
    #[error(
        "the Installation has no prepared Plan any more: another command deployed or removed it \
         meanwhile"
    )]
    NothingPrepared,
    #[error(
        "Plan {0} is not the prepared Plan any more: another command prepared or deployed \
         meanwhile"
    )]
    NotPrepared(PlanId),
    #[error("the latest Check of Plan {0} did not pass, or there is none")]
    NotChecked(PlanId),
    #[error("the running version changed since the check, check again")]
    ActiveChanged,
    #[error("another version became active meanwhile; the command did not run, send it again")]
    AnotherActive,
    #[error("Release {requested} is older than Release {baseline}, the Installation's baseline")]
    Downgrade {
        /// The Release the Installation compares with (D36).
        baseline: ReleaseSequence,
        requested: ReleaseSequence,
    },
    #[error("the Installation has no active selection")]
    NothingActive,
    #[error("operation {0} was submitted with a different request")]
    RequestMismatch(OperationId),
    #[error("the operation scope does not fit its kind")]
    Scope,
    #[error("operation {0} cannot make this state transition")]
    Transition(OperationId),
    #[error("the phase or result does not belong to the operation kind")]
    KindMismatch,
    #[error("two ports of the Installation cannot both be published on {0}")]
    PortTwice(HostBinding),
    #[error("{binding} is already published by Installation {by} of Project {project}")]
    PortTaken {
        binding: HostBinding,
        by: InstallationName,
        project: ProjectName,
    },
    #[error(
        "this deploy would {} {service}, which project.toml protects \
         (on_change = \"confirm\"): {}",
        effect.action.verb(),
        effect.cause
    )]
    ConfirmationNeeded {
        service: LogicalName,
        /// What the deploy would do to it, and why (D37).
        effect: crate::effect::ServiceEffect,
    },
    #[error("{0}, which the deploy may restart, is not a service of this Installation")]
    UnknownService(LogicalName),
    #[error("Plan {0} was prepared with other services allowed to restart")]
    StrategyMismatch(PlanId),
    #[error(
        "the installed definition of {} was changed on the server by something other than vsd, and \
         it runs; nothing was stopped or started",
        names(.0)
    )]
    DefinitionChanged(Vec<LogicalName>),
    #[error("the application has no service {service}; it has {}", names(.has))]
    ServiceUnknown {
        service: LogicalName,
        has: Vec<LogicalName>,
    },
    #[error("service {0} does not run, so there is nothing to run a command in")]
    ServiceNotRunning(LogicalName),
}

impl RuleError {
    /// What a person can do about it, where the error alone does not say it
    /// all.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a rule has no remedy unless it names one here"
    )]
    pub fn remedy(&self) -> Option<Remedy> {
        Some(match self {
            Self::NetworkInUse { .. } => Remedy::DisconnectMembers,
            Self::NetworkMissing(network) => Remedy::CreateNetwork(network.clone()),
            Self::NetworkUndecided(networks) => Remedy::AnswerNetworks(networks.clone()),
            Self::SettingNotDeclared {
                key: SettingKey::Network(network),
                ..
            } => Remedy::DeclareNetwork(network.clone()),
            Self::PortDropped {
                service,
                port,
                host,
                ..
            } => Remedy::MovePort {
                service: service.clone(),
                port: port.clone(),
                host: *host,
            },
            Self::DecidedOnServer(_) => Remedy::ChooseSettings,
            Self::OlderFile(_) => Remedy::SendNewestFile,
            Self::DeliveredCommitUnknown(_) => Remedy::FetchHistory,
            Self::ReleaseWaiting { revision, .. } => Remedy::SettleRevision(*revision),
            Self::RolledBack(_) => Remedy::AllowRolledBack,
            Self::PushRolledBack { runs, .. } => Remedy::PushForRelease(*runs),
            Self::NameAmbiguous(_) => Remedy::ChooseAlias,
            Self::RequiredConfigMissing(config) => Remedy::AddConfig(config.clone()),
            Self::StaleBase { .. } => Remedy::PullFirst,
            Self::NothingPrepared | Self::NotPrepared(_) => Remedy::LookAtWhatRuns,
            Self::Downgrade { .. } => Remedy::AllowDowngrade,
            Self::DefinitionChanged(_) => Remedy::Restart,
            Self::ServiceNotRunning(service) => Remedy::StartOrRunOnce(service.clone()),
            Self::ConfirmationNeeded { service, .. } => Remedy::AllowRestart(service.clone()),
            _ => return None,
        })
    }
}

/// Why a push's copy is stale, in the numbers of D29.
fn stale_base(
    base: Option<crate::value::RevisionNumber>,
    newest: Option<crate::value::RevisionNumber>,
) -> String {
    match (base, newest) {
        (Some(base), Some(newest)) => format!(
            "this configuration started from Revision {base}, but Revision {newest} of the \
             Installation was pushed since"
        ),
        (None, Some(newest)) => format!(
            "this configuration does not start from a Revision, but the Installation has \
             Revision {newest} already"
        ),
        (Some(base), None) => format!(
            "this configuration started from Revision {base}, but the Installation has no \
             Revision"
        ),
        (None, None) => "the configuration and the Installation agree".to_owned(),
    }
}

fn names(names: &[LogicalName]) -> String {
    let names: Vec<&str> = names.iter().map(LogicalName::as_str).collect();
    names.join(", ")
}
