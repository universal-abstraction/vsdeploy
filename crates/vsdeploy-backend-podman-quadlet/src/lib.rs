//! The Podman/Quadlet backend: the parser of its manifest section
//! `[deployments.podman-quadlet]` (schema 2: extra native keys per service,
//! D20) and its implementation of the backend port (docs/server.md).
mod containerfile;
mod document;
mod exec;
mod images;
mod inspect;
mod intake;
mod journal;
mod launcher;
mod leftovers;
mod native;
mod networks;
mod probe;
mod publish;
mod render;
mod runtime;

pub use launcher::{PodmanHost, UserManagerLauncher};

use document::PodmanQuadletDeployment;

use vsdeploy_backend::{
    Artifacts, BackendError, BuildRequest, Built, CheckProgress, CheckRequest, ConfigFile,
    Definitions, EnterRequest, Execution, Inside, InstanceStatus, Lifecycle, LogRequest, LogText,
    Logs, NativeCommand, Observation, PlanInput, Plans, Quiescence, Rendered, Resources,
    RunRequest, RuntimeAccount, SnapshotFiles, StoredImage, VolumeRef, Work,
};

use std::collections::{BTreeMap, BTreeSet};
use vsdeploy_domain::{
    Digest, ExecId, InstallationId, InstanceIndex, LogicalName, NetworkId, Notice, OperationId,
    PlanId, StoreId, ValueError, Version,
    check::CheckResult,
    manifest::{ArtifactSource, BackendDeployment, ProjectDefinition, ProjectSections},
    once::OnceEnd,
    plan::Plan,
    resource::NativeIdentity,
    settings::HostBinding,
};

const SCHEMA: u32 = 2;
const SECTION: &str = "deployments.podman-quadlet";

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum DeploymentError {
    #[error("invalid {SECTION} section: {0}")]
    Syntax(String),
    #[error("{SECTION} schema 2 required")]
    Schema,
    #[error("{SECTION}.{field}: {reason}")]
    Invalid { field: String, reason: String },
    #[error("{SECTION}.management: managed resources are not supported yet")]
    ManagedResources,
}

fn invalid(field: impl Into<String>, reason: impl std::fmt::Display) -> DeploymentError {
    DeploymentError::Invalid {
        field: field.into(),
        reason: reason.to_string(),
    }
}

fn value<T>(field: impl Into<String>, result: Result<T, ValueError>) -> Result<T, DeploymentError> {
    result.map_err(|error| invalid(field, error))
}

/// The checks of the Podman/Quadlet backend; they need no host, so the client
/// runs them as well.
#[derive(Clone, Copy, Debug, Default)]
pub struct PodmanQuadlet;
impl Definitions for PodmanQuadlet {
    fn check_section(
        &self,
        deployment: Option<&BackendDeployment>,
        sections: &ProjectSections,
    ) -> Result<(), BackendError> {
        let native =
            PodmanQuadletDeployment::parse(deployment, sections).map_err(BackendError::refused)?;
        intake::check(sections, &native)
    }
    fn check(
        &self,
        definition: &ProjectDefinition,
        files: &SnapshotFiles<'_>,
    ) -> Result<(), BackendError> {
        self.check_section(definition.deployment(), definition.sections())?;
        for artifact in definition.sections().artifacts().values() {
            let ArtifactSource::Build(spec) = artifact.source() else {
                continue;
            };
            let file = spec.file().as_str();
            let text = files
                .get(file)
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                .ok_or_else(|| BackendError::refused(format!("{file} is missing or not UTF-8")))?;
            containerfile::base_images(text, spec.pull())
                .map_err(|error| BackendError::refused(format!("{file}: {error}")))?;
        }
        Ok(())
    }
}
/// The Podman/Quadlet backend of one Store, running native work as the
/// runtime account. Stores of one account share its Podman storage and user
/// manager: labels and names keep their objects apart, nothing isolates them.
#[derive(Clone, Debug)]
pub struct PodmanRuntime {
    podman: images::Podman,
    native: native::Native,
}
impl PodmanRuntime {
    pub fn new(account: &RuntimeAccount, store: StoreId) -> Self {
        Self {
            podman: images::Podman::new(account, store),
            native: native::Native::new(account, store),
        }
    }
}
impl Plans for PodmanRuntime {
    fn render(&self, input: &PlanInput<'_>, work: &mut dyn Work) -> Result<Rendered, BackendError> {
        render::render(&self.native, input, work)
    }
    fn check(
        &self,
        request: &CheckRequest<'_>,
        work: &mut dyn Work,
        progress: &mut dyn CheckProgress,
    ) -> Result<CheckResult, BackendError> {
        probe::check(&self.native, request, work, progress)
    }
    fn run_once(
        &self,
        request: &RunRequest<'_>,
        work: &mut dyn Work,
    ) -> Result<OnceEnd, BackendError> {
        probe::run_once(&self.native, request, work)
    }
}
impl Resources for PodmanRuntime {
    fn create(
        &self,
        installation: InstallationId,
        volume: VolumeRef<'_>,
        work: &mut dyn Work,
    ) -> Result<NativeIdentity, BackendError> {
        runtime::create_volume(&self.native, installation, volume, work)
    }
    fn verify(
        &self,
        installation: InstallationId,
        volumes: &[VolumeRef<'_>],
        work: &mut dyn Work,
    ) -> Result<(), BackendError> {
        runtime::verify_volumes(&self.native, installation, volumes, work)
    }
    fn remove(
        &self,
        installation: InstallationId,
        volumes: &[VolumeRef<'_>],
        work: &mut dyn Work,
    ) -> Result<(), BackendError> {
        runtime::remove_volumes(&self.native, installation, volumes, work)
    }
}
impl Lifecycle for PodmanRuntime {
    fn publishable(
        &self,
        bindings: &[HostBinding],
        work: &mut dyn Work,
    ) -> Result<(), BackendError> {
        publish::publishable(bindings, work)
    }
    fn networks_usable(&self, plan: &Plan, work: &mut dyn Work) -> Result<(), BackendError> {
        networks::usable(&self.native, plan, work)
    }
    fn altered(
        &self,
        plan: &Plan,
        work: &mut dyn Work,
    ) -> Result<BTreeSet<LogicalName>, BackendError> {
        runtime::altered(&self.native, plan, work)
    }
    fn start(
        &self,
        plan: &Plan,
        configs: &[ConfigFile<'_>],
        notices: &mut Vec<Notice>,
        work: &mut dyn Work,
    ) -> Result<(), BackendError> {
        runtime::start(&self.native, plan, configs, notices, work)
    }
    fn stop(
        &self,
        plan: &Plan,
        services: &BTreeSet<LogicalName>,
        notices: &mut Vec<Notice>,
        work: &mut dyn Work,
    ) -> Result<(), BackendError> {
        runtime::stop(&self.native, plan, services, notices, work)
    }
    fn ready(&self, plan: &Plan, work: &mut dyn Work) -> Result<(), BackendError> {
        runtime::ready(&self.native, plan, work)
    }
    fn autostart(
        &self,
        installation: InstallationId,
        instance: InstanceIndex,
        on: bool,
        work: &mut dyn Work,
    ) -> Result<(), BackendError> {
        runtime::autostart(&self.native, installation, instance, on, work)
    }
    fn remove(
        &self,
        installation: InstallationId,
        work: &mut dyn Work,
    ) -> Result<(), BackendError> {
        runtime::remove(&self.native, installation, work)
    }
    fn remove_network(&self, network: NetworkId, work: &mut dyn Work) -> Result<(), BackendError> {
        networks::remove_shared(&self.native, network, work)
    }
    fn retain_configs(
        &self,
        installation: InstallationId,
        keep: &BTreeSet<Digest>,
        work: &mut dyn Work,
    ) -> Result<(), BackendError> {
        runtime::retain_configs(&self.native, installation, keep, work)
    }
}
/// Somebody waits for the answer, and it is one line of a longer one.
const VERSION_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

impl Observation for PodmanRuntime {
    fn observe(
        &self,
        plans: &[&Plan],
        work: &mut dyn Work,
    ) -> Result<BTreeMap<PlanId, InstanceStatus>, BackendError> {
        probe::observe(&self.native, plans, work)
    }
    fn version(&self, work: &mut dyn Work) -> Result<Version, BackendError> {
        let podman = self.native.podman().timeout(VERSION_WAIT);
        let version = inspect::podman_version(podman, work)?;
        Version::new(version).map_err(|error| BackendError::refused(error.to_string()))
    }
}
impl Logs for PodmanRuntime {
    fn read(
        &self,
        plan: &Plan,
        request: &LogRequest<'_>,
        work: &mut dyn Work,
    ) -> Result<LogText, BackendError> {
        probe::logs(&self.native, plan, request, work)
    }
}
impl Artifacts for PodmanRuntime {
    fn build(
        &self,
        request: &BuildRequest<'_>,
        work: &mut dyn Work,
    ) -> Result<Built, BackendError> {
        let built = images::build(&self.podman, request, work)?;
        if !built.reused {
            // Its slice stays loaded after its last step.
            leftovers::end_builds(&self.native, request.operation, work)?;
        }
        Ok(built)
    }
    fn protect(&self, images: &[Digest], work: &mut dyn Work) -> Result<(), BackendError> {
        images::protect(&self.podman, images, work)
    }
    fn list(&self, work: &mut dyn Work) -> Result<Vec<StoredImage>, BackendError> {
        images::list(&self.podman, work)
    }
    fn remove(&self, images: &[Digest], work: &mut dyn Work) -> Result<(), BackendError> {
        images::remove(&self.podman, images, work)
    }
}

impl Execution for PodmanRuntime {
    fn inside(
        &self,
        plan: &Plan,
        service: &LogicalName,
        work: &mut dyn Work,
    ) -> Result<Option<Inside>, BackendError> {
        exec::inside(&self.native, plan, service, work)
    }
    fn still_runs(&self, inside: &Inside, work: &mut dyn Work) -> Result<bool, BackendError> {
        exec::still_runs(&self.native, inside, work)
    }
    fn enter(&self, request: &EnterRequest<'_>) -> NativeCommand {
        exec::enter(&self.native, request)
    }
    fn end(&self, exec: ExecId, work: &mut dyn Work) -> Result<(), BackendError> {
        exec::end(&self.native, exec, work)
    }
}

impl Quiescence for PodmanRuntime {
    fn settle(&self, operation: OperationId, work: &mut dyn Work) -> Result<(), BackendError> {
        leftovers::settle(&self.native, operation, work)
    }
}

#[cfg(test)]
mod compatibility_tests;
#[cfg(test)]
mod deploy_tests;
#[cfg(test)]
mod tests;
