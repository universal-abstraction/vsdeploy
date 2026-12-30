//! The commands of the first release (docs/domain.md): parameters and
//! properties of each mutation in one place. Fields hold only what the client
//! decides; the server derives everything else at acceptance.
use super::{
    Access, AccessClass, CheckOutcome, CheckPhase, Command, ControlPhase, NoPhase, PreparePhase,
    PromotePhase, PublishPhase, RemovalPhase, RunPhase, Subject,
};
use crate::{
    exec::CommandLine,
    id::{InstallationId, NetworkId, OperationId, PlanId, ReleaseId, RevisionId},
    installation::Selection,
    once::{Ran, TimeLimit},
    payload::{Content, Payload},
    plan::Strategy,
    reference::Reference,
    settings::SettingsInput,
    value::{InstallationName, LogicalName, NetworkName, ProjectName, RevisionNumber},
};
use serde::{Deserialize, Serialize};

/// Publish a Release from the archive that follows in chunk frames. Project and
/// source provenance come from its verified inventory; the local name is
/// checked against the Project's registered name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleasePublish {
    pub project_name: ProjectName,
    pub package: Payload,
    /// Build every artifact again, without recorded build keys (D24) and
    /// without the builder's layer cache.
    pub no_cache: bool,
}
impl Command for ReleasePublish {
    type Phase = PublishPhase;
    type Output = ReleaseId;
    fn subject(&self) -> Subject {
        Subject::Project
    }
    fn content(&self) -> Option<Content> {
        Some(Content::SourceArchive(self.package))
    }
}

/// Remove a Release that no Revision references.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseRemove {
    pub release: ReleaseId,
}
impl Command for ReleaseRemove {
    type Phase = NoPhase;
    type Output = super::RemovedRelease;
    fn subject(&self) -> Subject {
        Subject::Release(self.release)
    }
}

/// Remove a Revision that is not active, with its Plans and Checks; the newest of the others becomes the newest Revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionRemove {
    pub installation: InstallationId,
    pub revision: RevisionId,
    /// Also when it is prepared; its Plan goes with it.
    #[serde(default)]
    pub prepared: bool,
    /// Only while it is the prepared version and nobody switched to it.
    #[serde(default)]
    pub unswitched: bool,
}
impl RevisionRemove {
    /// Remove it unless it is active or prepared.
    pub fn of(installation: InstallationId, revision: RevisionId) -> Self {
        Self {
            installation,
            revision,
            prepared: false,
            unswitched: false,
        }
    }
}
impl Command for RevisionRemove {
    type Phase = NoPhase;
    type Output = super::RemovedRevision;
    fn subject(&self) -> Subject {
        Subject::Installation(self.installation)
    }
    fn references(&self) -> Vec<Reference> {
        vec![Reference::Revision {
            installation: self.installation,
            revision: self.revision,
        }]
    }
}

/// Create an Installation of the expected Project without a Revision;
/// `settings` are what its first one starts with, checked against the
/// Project's newest Release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallationCreate {
    pub name: InstallationName,
    /// Requests of schema 13 and older have none.
    #[serde(default)]
    pub settings: SettingsInput,
}
impl Command for InstallationCreate {
    type Phase = NoPhase;
    type Output = InstallationId;
    fn subject(&self) -> Subject {
        Subject::Project
    }
}

/// Change what an Installation has besides the application's config files:
/// its settings, its Release, or both. That makes a Revision with the config
/// files of the newest one; without a Revision and a Release it changes the
/// settings the first Revision will have.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallationConfigure {
    pub installation: InstallationId,
    /// `None` keeps the Release of the installed Revision.
    pub release: Option<ReleaseId>,
    pub settings: SettingsInput,
    /// Take a Release whose code a rollback left.
    pub allow_rolled_back: bool,
}
impl Command for InstallationConfigure {
    type Phase = NoPhase;
    type Output = super::Configured;
    fn subject(&self) -> Subject {
        Subject::Installation(self.installation)
    }
    fn references(&self) -> Vec<Reference> {
        self.release.map(Reference::Release).into_iter().collect()
    }
}

/// Remove an Installation with its resources; repeatable while it is deleting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallationRemove {
    pub installation: InstallationId,
}
impl Command for InstallationRemove {
    type Phase = RemovalPhase;
    type Output = super::RemovedInstallation;
    fn subject(&self) -> Subject {
        Subject::Installation(self.installation)
    }
    fn access(&self) -> Access {
        Access::Class(AccessClass::Destructive)
    }
}

/// Create a Revision from a complete set of configuration files.
/// The encoded [`crate::config_set::ConfigSet`] is put before it (D28).
/// `base` is the number of the Revision the files started from (`None` for
/// files that did not start from one); when the one a new Revision is made
/// over is newer, the push is refused unless `allow_stale` is set (D29).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionCreate {
    pub installation: InstallationId,
    pub release: ReleaseId,
    pub configs: Payload,
    /// What to change in the Installation's settings with it, by a settings
    /// file, single values or both; the Revision has the others already.
    /// Requests of schema 17 and older have only values, or whole settings,
    /// under other names.
    #[serde(default)]
    pub input: SettingsInput,
    pub base: Option<RevisionNumber>,
    /// Push although the Installation has a newer Revision than `base`.
    pub allow_stale: bool,
    /// Take a Release whose code a rollback left.
    #[serde(default)]
    pub allow_rolled_back: bool,
}
impl Command for RevisionCreate {
    type Phase = NoPhase;
    type Output = RevisionId;
    fn subject(&self) -> Subject {
        Subject::Installation(self.installation)
    }
    fn content(&self) -> Option<Content> {
        Some(Content::ConfigSet {
            installation: self.installation,
            payload: self.configs,
        })
    }
    /// The Release. The base is a number the push is guarded by, not an
    /// object (D29).
    fn references(&self) -> Vec<Reference> {
        vec![Reference::Release(self.release)]
    }
}

/// Create a Revision with the Release, configuration, settings and bindings
/// of an earlier one of the same Installation (D36): what a rollback deploys,
/// so the newest Revision is what runs. Nothing is uploaded: configuration
/// is addressed by digest within the Installation. `newest` is the newest
/// Revision number the client saw; a Revision created since refuses the
/// copy, so it never hides a Revision its author did not see (D29).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionCopy {
    pub installation: InstallationId,
    pub from: RevisionId,
    pub newest: RevisionNumber,
}
impl Command for RevisionCopy {
    type Phase = NoPhase;
    type Output = RevisionId;
    fn subject(&self) -> Subject {
        Subject::Installation(self.installation)
    }
    fn references(&self) -> Vec<Reference> {
        vec![Reference::Revision {
            installation: self.installation,
            revision: self.from,
        }]
    }
}

/// Render a new Plan for a Revision and make it the prepared selection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prepare {
    pub installation: InstallationId,
    pub revision: RevisionId,
    pub strategy: Strategy,
    /// Run code a rollback left.
    #[serde(default)]
    pub allow_rolled_back: bool,
}
impl Command for Prepare {
    type Phase = PreparePhase;
    type Output = super::Prepared;
    fn subject(&self) -> Subject {
        Subject::Installation(self.installation)
    }
    fn references(&self) -> Vec<Reference> {
        vec![Reference::Revision {
            installation: self.installation,
            revision: self.revision,
        }]
    }
}

/// Check the prepared Plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub installation: InstallationId,
    pub plan: PlanId,
}
impl Command for Check {
    type Phase = CheckPhase;
    type Output = CheckOutcome;
    fn subject(&self) -> Subject {
        Subject::Installation(self.installation)
    }
    fn references(&self) -> Vec<Reference> {
        vec![Reference::Plan {
            installation: self.installation,
            plan: self.plan,
        }]
    }
}

/// Activate the prepared Plan; `allow_downgrade` allows a Release older than
/// the Installation's baseline and makes it the new baseline (D36).
/// `restart` repeats the services the Plan may replace despite `on_change =
/// "confirm"` (D23), so a Promote that restarts them says so; either makes
/// the command destructive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Promote {
    pub installation: InstallationId,
    pub plan: PlanId,
    pub allow_downgrade: bool,
    pub restart: std::collections::BTreeSet<LogicalName>,
}
impl Command for Promote {
    type Phase = PromotePhase;
    type Output = super::Promoted;
    fn subject(&self) -> Subject {
        Subject::Installation(self.installation)
    }
    fn access(&self) -> Access {
        Access::Class(if self.allow_downgrade || !self.restart.is_empty() {
            AccessClass::Destructive
        } else {
            AccessClass::Mutation
        })
    }
    fn references(&self) -> Vec<Reference> {
        vec![Reference::Plan {
            installation: self.installation,
            plan: self.plan,
        }]
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Start {
    pub installation: InstallationId,
}
impl Command for Start {
    type Phase = ControlPhase;
    /// What started: the active selection, so the journal names the Revision.
    type Output = Selection;
    fn subject(&self) -> Subject {
        Subject::Installation(self.installation)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stop {
    pub installation: InstallationId,
}
impl Command for Stop {
    type Phase = ControlPhase;
    type Output = ();
    fn subject(&self) -> Subject {
        Subject::Installation(self.installation)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Restart {
    pub installation: InstallationId,
}
impl Command for Restart {
    type Phase = ControlPhase;
    /// What started again: the active selection.
    type Output = Selection;
    fn subject(&self) -> Subject {
        Subject::Installation(self.installation)
    }
}

/// Run a command once in a new container of a service of the active Plan. The
/// journal keeps the command, so its words are no place for a secret.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub installation: InstallationId,
    /// The active Revision as the client named it to the person; the command
    /// does not run in another one. `None` takes whichever is active, as a
    /// request does that was recorded before it named one.
    #[serde(default)]
    pub revision: Option<RevisionId>,
    pub service: LogicalName,
    pub command: CommandLine,
    pub limit: TimeLimit,
}
impl Command for Run {
    type Phase = RunPhase;
    type Output = Ran;
    fn subject(&self) -> Subject {
        Subject::Installation(self.installation)
    }
}

/// Cancel a running operation; it takes that operation's scope and access class.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cancel {
    pub operation: OperationId,
}
impl Command for Cancel {
    type Phase = NoPhase;
    type Output = ();
    fn subject(&self) -> Subject {
        Subject::Operation(self.operation)
    }
    fn access(&self) -> Access {
        Access::OfSubject
    }
}

/// Create a network of the Store, which services of any Installation may join.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkCreate {
    pub name: NetworkName,
}
impl Command for NetworkCreate {
    type Phase = NoPhase;
    type Output = NetworkId;
    fn subject(&self) -> Subject {
        Subject::Store
    }
}

/// Remove a network of the Store no Installation uses; repeatable while it is
/// deleting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkRemove {
    pub network: NetworkId,
}
impl Command for NetworkRemove {
    type Phase = RemovalPhase;
    type Output = super::RemovedNetwork;
    fn subject(&self) -> Subject {
        Subject::Network(self.network)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation::{OperationKind, OperationRequest};
    use std::collections::BTreeSet;

    fn push(installation: InstallationId) -> RevisionCreate {
        RevisionCreate {
            installation,
            release: ReleaseId::generate(),
            configs: Payload::of(b"set").unwrap(),
            input: SettingsInput::default(),
            base: Some(crate::value::RevisionNumber::FIRST),
            allow_stale: false,
            allow_rolled_back: false,
        }
    }

    /// One command of each kind with a fresh ID in every ID field.
    #[allow(clippy::too_many_lines, reason = "one arm per command")]
    fn sample(kind: OperationKind) -> OperationRequest {
        let installation = InstallationId::generate();
        let operation = OperationId::generate();
        let network = NetworkId::generate();
        match kind {
            OperationKind::ReleasePublish => ReleasePublish {
                project_name: "app".parse().unwrap(),
                package: Payload::of(b"archive").unwrap(),
                no_cache: false,
            }
            .into(),
            OperationKind::ReleaseRemove => ReleaseRemove {
                release: ReleaseId::generate(),
            }
            .into(),
            OperationKind::InstallationCreate => InstallationCreate {
                name: "main".parse().unwrap(),
                settings: SettingsInput::default(),
            }
            .into(),
            OperationKind::InstallationConfigure => InstallationConfigure {
                installation,
                release: Some(ReleaseId::generate()),
                settings: SettingsInput::default(),
                allow_rolled_back: false,
            }
            .into(),
            OperationKind::InstallationRemove => InstallationRemove { installation }.into(),
            OperationKind::RevisionCreate => push(installation).into(),
            OperationKind::RevisionCopy => RevisionCopy {
                installation,
                from: RevisionId::generate(),
                newest: crate::value::RevisionNumber::FIRST,
            }
            .into(),
            OperationKind::RevisionRemove => {
                RevisionRemove::of(installation, RevisionId::generate()).into()
            }
            OperationKind::Prepare => Prepare {
                installation,
                revision: RevisionId::generate(),
                strategy: Strategy::replace(BTreeSet::new()),
                allow_rolled_back: false,
            }
            .into(),
            OperationKind::Check => Check {
                installation,
                plan: PlanId::generate(),
            }
            .into(),
            OperationKind::Promote => Promote {
                installation,
                plan: PlanId::generate(),
                allow_downgrade: false,
                restart: BTreeSet::new(),
            }
            .into(),
            OperationKind::Start => Start { installation }.into(),
            OperationKind::Stop => Stop { installation }.into(),
            OperationKind::Restart => Restart { installation }.into(),
            OperationKind::Run => Run {
                installation,
                revision: None,
                service: "app".parse().unwrap(),
                command: CommandLine::new(vec!["migrate".to_owned()]).unwrap(),
                limit: TimeLimit::from_seconds(60).unwrap(),
            }
            .into(),
            OperationKind::Cancel => Cancel { operation }.into(),
            OperationKind::NetworkCreate => NetworkCreate {
                name: "edge".parse().unwrap(),
            }
            .into(),
            OperationKind::NetworkRemove => NetworkRemove { network }.into(),
        }
    }

    /// Every UUID in a text, in the D19 form.
    fn uuids(text: &str) -> BTreeSet<uuid::Uuid> {
        let bytes = text.as_bytes();
        (0..bytes.len().saturating_sub(35))
            .filter_map(|start| std::str::from_utf8(&bytes[start..start + 36]).ok())
            .filter(|window| window.as_bytes()[8] == b'-' && window.as_bytes()[23] == b'-')
            .filter_map(|window| uuid::Uuid::try_parse(window).ok())
            .collect()
    }

    /// D27b: a command holds no ID that is neither its subject nor declared,
    /// so acceptance checks every object it names.
    #[test]
    fn every_id_a_command_holds_is_its_subject_or_a_declared_reference() {
        let kinds = [
            OperationKind::ReleasePublish,
            OperationKind::ReleaseRemove,
            OperationKind::InstallationCreate,
            OperationKind::InstallationConfigure,
            OperationKind::InstallationRemove,
            OperationKind::RevisionCreate,
            OperationKind::RevisionCopy,
            OperationKind::RevisionRemove,
            OperationKind::Prepare,
            OperationKind::Check,
            OperationKind::Promote,
            OperationKind::Start,
            OperationKind::Stop,
            OperationKind::Restart,
            OperationKind::Run,
            OperationKind::Cancel,
            OperationKind::NetworkCreate,
            OperationKind::NetworkRemove,
        ];
        for kind in kinds {
            let request = sample(kind);
            let info = request.info();
            assert_eq!(info.kind(), kind);
            let held = uuids(&serde_json::to_string(&request).unwrap());
            let mut declared: BTreeSet<uuid::Uuid> =
                info.references().iter().map(Reference::uuid).collect();
            match info.subject() {
                Subject::Store | Subject::Project => {}
                Subject::Network(id) => {
                    declared.insert(id.as_uuid());
                }
                Subject::Release(id) => {
                    declared.insert(id.as_uuid());
                }
                Subject::Installation(id) => {
                    declared.insert(id.as_uuid());
                }
                Subject::Operation(id) => {
                    declared.insert(id.as_uuid());
                }
            }
            for reference in info.references() {
                if let Reference::Revision { installation, .. }
                | Reference::Plan { installation, .. } = reference
                {
                    declared.insert(installation.as_uuid());
                }
            }
            assert_eq!(held, declared, "{kind:?}");
        }
    }
}
