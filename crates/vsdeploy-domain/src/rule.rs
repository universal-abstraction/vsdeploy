//! Violations of the documented invariants of the first-release models.
use crate::{
    id::{InstallationId, OperationId, PlanId, ReleaseId, RevisionId},
    value::{ConfigName, DraftGeneration, LogicalName, ProjectName, ReleaseSequence},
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
    #[error("an Installation named {0:?} exists already")]
    InstallationNameTaken(crate::value::InstallationName),
    #[error("a network named {0} exists already")]
    NetworkNameTaken(crate::value::NetworkName),
    #[error("network {0} was removed")]
    NetworkRemoved(crate::value::NetworkName),
    #[error("network {0} is not being removed by this operation")]
    NetworkNotDeleting(crate::value::NetworkName),
    #[error("network {0} is being removed")]
    NetworkDeleting(crate::value::NetworkName),
    #[error(
        "network {network} is used by {}; detach them in their [networks] settings and deploy, \
         or remove their Installations",
        members.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
    )]
    NetworkInUse {
        network: crate::value::NetworkName,
        members: Vec<crate::attachment::Named>,
    },
    #[error("network {0} does not exist; create it with `vsd network create {0}`")]
    NetworkMissing(crate::value::NetworkName),
    #[error("the settings attach service {0} to a network, but the Release has no such service")]
    NetworkServiceNotDeclared(LogicalName),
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
    #[error(
        "{}; pull it first, or push with --allow-stale to keep these files",
        stale_base(*.base, *.newest)
    )]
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
    #[error("the Installation has no prepared Plan")]
    NothingPrepared,
    #[error("Plan {0} is not the prepared Plan")]
    NotPrepared(PlanId),
    #[error("the latest Check of Plan {0} did not pass, or there is none")]
    NotChecked(PlanId),
    #[error("the running version changed since the check, check again")]
    ActiveChanged,
    #[error(
        "Release {requested} is older than Release {baseline}, the Installation's baseline; \
         roll back with `vsd rollback`, or deploy with --allow-downgrade"
    )]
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
    #[error("services.{service}.ports.{port} is not declared by the Release")]
    PortNotDeclared {
        service: LogicalName,
        port: LogicalName,
    },
    #[error("{binding} is already published{}", by.map_or_else(String::new, |id| format!(" by Installation {id}")))]
    PortTaken {
        binding: crate::settings::HostBinding,
        by: Option<InstallationId>,
    },
    #[error(
        "service {service} would be {effect} and its on_change is confirm; \
         deploy with --restart {service} to allow it"
    )]
    ConfirmationNeeded {
        service: LogicalName,
        /// What the deploy would do to it, and why (D37).
        effect: crate::effect::ServiceEffect,
    },
    #[error("--restart names {0}, which is not a service of this Installation")]
    UnknownService(LogicalName),
    #[error("Plan {0} was prepared with other --restart services")]
    StrategyMismatch(PlanId),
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
