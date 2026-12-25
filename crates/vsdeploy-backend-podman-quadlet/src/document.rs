//! `[deployments.podman-quadlet]` schema 2: per service, extra `[Container]`
//! keys of an allowlist, passed into the generated unit as written (D20). Keys
//! vsd's guarantees rest on (image, mounts, networks, user namespace, labels,
//! names, raw Podman arguments, devices, secrets) are never on it.
use crate::{DeploymentError, SCHEMA, invalid, value};
use serde::{Deserialize, de::IgnoredAny};
use std::collections::BTreeMap;
use vsdeploy_domain::{
    LogicalName,
    manifest::{BackendDeployment, BackendKind, ProjectSections},
};

/// A `[Container]` key a service may add.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum ExtraKey {
    ShmSize,
    Ulimit,
    RunInit,
    Entrypoint,
    WorkingDir,
    StopSignal,
}
impl ExtraKey {
    const ALL: [Self; 6] = [
        Self::ShmSize,
        Self::Ulimit,
        Self::RunInit,
        Self::Entrypoint,
        Self::WorkingDir,
        Self::StopSignal,
    ];
    /// The Quadlet key.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::ShmSize => "ShmSize",
            Self::Ulimit => "Ulimit",
            Self::RunInit => "RunInit",
            Self::Entrypoint => "Entrypoint",
            Self::WorkingDir => "WorkingDir",
            Self::StopSignal => "StopSignal",
        }
    }
    /// The `podman run` option that gives a check what the key gives its
    /// service; `None` for one that has no meaning for a check, which runs
    /// its own program and is never asked to stop.
    pub(crate) fn check_argument(self, value: &str) -> Option<String> {
        match self {
            Self::ShmSize => Some(format!("--shm-size={value}")),
            Self::Ulimit => Some(format!("--ulimit={value}")),
            Self::RunInit => quadlet_bool(value).map(|on| format!("--init={on}")),
            Self::WorkingDir => Some(format!("--workdir={value}")),
            Self::Entrypoint | Self::StopSignal => None,
        }
    }
    fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|key| key.name() == text)
    }
}

/// A boolean as Quadlet reads one.
fn quadlet_bool(text: &str) -> Option<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "1" | "yes" | "true" | "on" => Some(true),
        "0" | "no" | "false" | "off" => Some(false),
        _ => None,
    }
}

/// The validated section; without one, no service has extra keys.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PodmanQuadletDeployment {
    extras: BTreeMap<LogicalName, BTreeMap<ExtraKey, String>>,
}
impl PodmanQuadletDeployment {
    /// Parse the section of a manifest, if it has one, against its services.
    pub(crate) fn parse(
        deployment: Option<&BackendDeployment>,
        project: &ProjectSections,
    ) -> Result<Self, DeploymentError> {
        let Some(deployment) = deployment else {
            return Ok(Self::default());
        };
        match deployment.kind() {
            BackendKind::PodmanQuadlet => {}
        }
        let raw: Deployment = deployment.parse().map_err(DeploymentError::Syntax)?;
        if raw.management.is_some() {
            return Err(DeploymentError::ManagedResources);
        }
        if raw.schema != SCHEMA {
            return Err(DeploymentError::Schema);
        }
        let extras = raw
            .services
            .into_iter()
            .map(|(key, service)| extras(key, service, project))
            .collect::<Result<_, _>>()?;
        Ok(Self { extras })
    }
    /// The extra `[Container]` keys of `service`, in key order.
    pub(crate) fn extras(&self, service: &LogicalName) -> impl Iterator<Item = (ExtraKey, &str)> {
        self.extras
            .get(service)
            .into_iter()
            .flatten()
            .map(|(key, text)| (*key, text.as_str()))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Deployment {
    schema: u32,
    #[serde(default)]
    services: BTreeMap<String, Service>,
    /// Present only to refuse it: execution settings of a state driver.
    management: Option<IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Service {
    #[serde(default)]
    container: BTreeMap<String, String>,
}

fn extras(
    key: String,
    service: Service,
    project: &ProjectSections,
) -> Result<(LogicalName, BTreeMap<ExtraKey, String>), DeploymentError> {
    let field = format!("services.{key}");
    let name = value(&field, LogicalName::new(key))?;
    if !project.services().contains_key(&name) {
        return Err(invalid(field, "no such service"));
    }
    let keys = service
        .container
        .into_iter()
        .map(|(key, text)| {
            let field = format!("{field}.container.{key}");
            let extra = ExtraKey::parse(&key).ok_or_else(|| {
                invalid(
                    &field,
                    "not an allowed key (ShmSize, Ulimit, RunInit, Entrypoint, WorkingDir, StopSignal)",
                )
            })?;
            if text.trim().is_empty() || text.len() > 256 || text.chars().any(char::is_control) {
                return Err(invalid(
                    field,
                    "expected one line of 1 to 256 bytes",
                ));
            }
            Ok((extra, text))
        })
        .collect::<Result<_, _>>()?;
    Ok((name, keys))
}
