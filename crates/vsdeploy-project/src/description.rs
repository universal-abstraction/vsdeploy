//! The Project manifest as the client reads it: the shared domain parser plus
//! the parser of its backend section (`vsdeploy-backend-podman-quadlet`).
use crate::{ProjectId, Result};
use serde::Serialize;
use vsdeploy_backend_podman_quadlet::PodmanQuadletDeployment;
use vsdeploy_domain::{
    RelativePath,
    manifest::{ProjectDefinition, ProjectManifest},
};

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ConfigurationStatus {
    Incomplete,
    Invalid,
    Configured,
}
/// "complete", "incomplete" or "invalid", as people read a manifest's state.
impl std::fmt::Display for ConfigurationStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Configured => "complete",
            Self::Incomplete => "incomplete",
            Self::Invalid => "invalid",
        })
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ConfigurationReport {
    pub status: ConfigurationStatus,
    pub missing: Vec<String>,
    pub diagnostics: Vec<String>,
}

/// One sentence for a configuration that is not complete: what is missing
/// and what is wrong.
pub fn configuration_problem(report: &ConfigurationReport) -> String {
    let mut parts = vec![format!("the Project's manifest is {}", report.status)];
    if !report.missing.is_empty() {
        parts.push(format!("missing {}", report.missing.join(", ")));
    }
    parts.extend(report.diagnostics.iter().cloned());
    parts.join("; ")
}

/// A parsed manifest with its backend section; it may still be incomplete.
#[derive(Clone, Debug)]
pub struct Authoring {
    manifest: ProjectManifest,
    backend: PodmanQuadletDeployment,
}
impl Authoring {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let manifest = ProjectManifest::parse(data)?;
        let backend = PodmanQuadletDeployment::parse(manifest.deployment(), manifest.sections())?;
        Ok(Self { manifest, backend })
    }
    pub fn manifest(&self) -> &ProjectManifest {
        &self.manifest
    }
    pub fn backend(&self) -> &PodmanQuadletDeployment {
        &self.backend
    }
    /// Missing fields of the manifest, and advice that refuses nothing.
    pub fn report(&self) -> ConfigurationReport {
        let missing = self.manifest.missing();
        ConfigurationReport {
            status: if missing.is_empty() {
                ConfigurationStatus::Configured
            } else {
                ConfigurationStatus::Incomplete
            },
            missing,
            diagnostics: self.manifest.sections().warnings(),
        }
    }
    /// Files every source snapshot must contain.
    pub fn required_inputs(&self) -> Vec<RelativePath> {
        self.manifest.sections().required_inputs()
    }
    /// A complete definition ready to be bundled.
    pub fn publication(self, project_id: ProjectId) -> Result<Publication> {
        let report = self.report();
        if report.status != ConfigurationStatus::Configured {
            return Err(crate::ProjectError::Configuration(Box::new(report)));
        }
        Ok(Publication {
            project_id,
            definition: self.manifest.into_definition()?,
            backend: self.backend,
        })
    }
}

/// A complete Project definition with its parsed backend section.
#[derive(Clone, Debug)]
pub struct Publication {
    project_id: ProjectId,
    definition: ProjectDefinition,
    backend: PodmanQuadletDeployment,
}
impl Publication {
    pub fn project_id(&self) -> ProjectId {
        self.project_id
    }
    pub fn definition(&self) -> &ProjectDefinition {
        &self.definition
    }
    pub fn backend(&self) -> &PodmanQuadletDeployment {
        &self.backend
    }
}
