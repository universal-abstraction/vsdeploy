//! Operation phases, typed per operation kind. Each phase declares its journal
//! step kind and whether an interruption in it sets Installation attention.

/// Kind of a journal step. Managed state adds `NonRepeatable` later
/// (extensions).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    Repeatable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PublishPhase {
    ReceivingSources,
    BuildingImages,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PreparePhase {
    Rendering,
    CreatingResources,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CheckPhase {
    RunningChecks,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PromotePhase {
    StoppingApplication,
    StartingApplication,
    WaitingForReadiness,
}

/// Phases of start, stop and restart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ControlPhase {
    Stopping,
    Starting,
    WaitingForReadiness,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RemovalPhase {
    RemovingRuntime,
    RemovingData,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Phase {
    /// Writing the operation's result to the Store; every kind ends with it.
    Recording,
    Publish(PublishPhase),
    Prepare(PreparePhase),
    Check(CheckPhase),
    Promote(PromotePhase),
    Control(ControlPhase),
    Removal(RemovalPhase),
}
impl Phase {
    pub fn step_kind(self) -> StepKind {
        StepKind::Repeatable
    }
    /// Promote has stopped or is stopping the running version, so an
    /// interruption leaves the Installation in a state that needs a look.
    pub fn sets_attention(self) -> bool {
        match self {
            Self::Promote(_) => true,
            Self::Recording
            | Self::Publish(_)
            | Self::Prepare(_)
            | Self::Check(_)
            | Self::Control(_)
            | Self::Removal(_) => false,
        }
    }
}

/// What the operation is doing, for people: "building images".
impl std::fmt::Display for Phase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Recording => "recording the result",
            Self::Publish(PublishPhase::ReceivingSources) => "receiving sources",
            Self::Publish(PublishPhase::BuildingImages) => "building images",
            Self::Prepare(PreparePhase::Rendering) => "rendering the plan",
            Self::Prepare(PreparePhase::CreatingResources) => "creating resources",
            Self::Check(CheckPhase::RunningChecks) => "running checks",
            Self::Promote(PromotePhase::StoppingApplication)
            | Self::Control(ControlPhase::Stopping) => "stopping the application",
            Self::Promote(PromotePhase::StartingApplication)
            | Self::Control(ControlPhase::Starting) => "starting the application",
            Self::Promote(PromotePhase::WaitingForReadiness)
            | Self::Control(ControlPhase::WaitingForReadiness) => "waiting for readiness",
            Self::Removal(RemovalPhase::RemovingRuntime) => "removing the runtime",
            Self::Removal(RemovalPhase::RemovingData) => "removing data",
        })
    }
}

/// For a command without phases of its own; it has no values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum NoPhase {}

/// The phases of one command: they convert into the stored [`Phase`], and the
/// family recognizes its own stored phases (and `Recording`).
pub trait PhaseFamily: Copy + Into<Phase> {
    fn owns(phase: Phase) -> bool;
}

macro_rules! families {
    ($($family:ident => $variant:ident),+ $(,)?) => {$(
        impl From<$family> for Phase {
            fn from(phase: $family) -> Self {
                Self::$variant(phase)
            }
        }
        impl PhaseFamily for $family {
            fn owns(phase: Phase) -> bool {
                matches!(phase, Phase::Recording | Phase::$variant(_))
            }
        }
    )+};
}

families!(
    PublishPhase => Publish,
    PreparePhase => Prepare,
    CheckPhase => Check,
    PromotePhase => Promote,
    ControlPhase => Control,
    RemovalPhase => Removal,
);

impl From<NoPhase> for Phase {
    fn from(phase: NoPhase) -> Self {
        match phase {}
    }
}
impl PhaseFamily for NoPhase {
    fn owns(phase: Phase) -> bool {
        phase == Phase::Recording
    }
}
