//! The Project manifest as the client reads it: the shared domain parser plus
//! the backend checks its front end gives ([`Checks`]).
use crate::{Problems, ProjectError, ProjectId, Result};
use serde::Serialize;
use vsdeploy_domain::{
    RelativePath,
    manifest::{ProjectDefinition, ProjectManifest},
};

/// The backend checks a front end gives this library, which knows no backend.
pub type Checks = &'static (dyn vsdeploy_backend::Definitions + Sync);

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

/// What a manifest is missing or gets wrong or, when it is complete, what to
/// know about it.
#[derive(Clone, Debug, Serialize)]
pub struct ConfigurationReport {
    pub status: ConfigurationStatus,
    pub missing: Vec<String>,
    /// What a publish would refuse; empty when the status is `Configured`.
    pub problems: Vec<String>,
    /// What refuses nothing; empty while there is a problem.
    pub advice: Vec<String>,
}

impl ConfigurationReport {
    /// Name `problems` instead of the advice, which waits until they are
    /// solved.
    pub(crate) fn refuse(&mut self, problems: Vec<String>) {
        self.status = ConfigurationStatus::Invalid;
        self.problems = problems;
        self.advice.clear();
    }
}

/// One sentence for a configuration that is not complete: what is missing
/// and what is wrong.
pub fn configuration_problem(report: &ConfigurationReport) -> String {
    let mut parts = vec![format!("the Project's manifest is {}", report.status)];
    if !report.missing.is_empty() {
        parts.push(format!("missing {}", report.missing.join(", ")));
    }
    parts.extend(report.problems.iter().cloned());
    parts.join("; ")
}

/// A parsed manifest whose backend section is checked; it may still be
/// incomplete.
#[derive(Clone, Debug)]
pub struct Authoring {
    manifest: ProjectManifest,
}
impl Authoring {
    pub fn parse(data: &[u8], checks: Checks) -> Result<Self> {
        let manifest = ProjectManifest::read(data).map_err(|problems| {
            let problems = problems.iter().map(ToString::to_string).collect();
            ProjectError::Manifest(Problems::new(problems))
        })?;
        checks.check_section(manifest.deployment(), manifest.sections())?;
        Ok(Self { manifest })
    }
    pub fn manifest(&self) -> &ProjectManifest {
        &self.manifest
    }
    /// Missing fields of the manifest; once none is missing, advice about it.
    pub fn report(&self) -> ConfigurationReport {
        let missing = self.manifest.missing();
        let (status, advice) = if missing.is_empty() {
            let advice = self.manifest.sections().warnings();
            (ConfigurationStatus::Configured, advice)
        } else {
            (ConfigurationStatus::Incomplete, Vec::new())
        };
        ConfigurationReport {
            status,
            missing,
            problems: Vec::new(),
            advice,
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
            return Err(ProjectError::Configuration(Box::new(report)));
        }
        Ok(Publication {
            project_id,
            definition: self
                .manifest
                .into_definition()
                .map_err(|error| ProjectError::Manifest(Problems::new(vec![error.to_string()])))?,
        })
    }
}

/// A complete Project definition with the identity of its Project.
#[derive(Clone, Debug)]
pub struct Publication {
    project_id: ProjectId,
    definition: ProjectDefinition,
}
impl Publication {
    pub fn project_id(&self) -> ProjectId {
        self.project_id
    }
    pub fn definition(&self) -> &ProjectDefinition {
        &self.definition
    }
}
