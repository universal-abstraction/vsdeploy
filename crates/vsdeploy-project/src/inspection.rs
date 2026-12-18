//! Local validation of a captured snapshot: `project check` and `project files`.
use super::{
    capture::{Capture, Files, SourceOptions, capture},
    description::{ConfigurationReport, ConfigurationStatus, Publication},
};
use crate::{ProjectError, ProjectId, Result};
use serde::Serialize;
use std::path::PathBuf;
use vsdeploy_backend::Definitions;
use vsdeploy_backend_podman_quadlet::PodmanQuadlet;
use vsdeploy_domain::{RelativePath, release::SourceProvenance};

#[derive(Debug, Serialize)]
pub struct Inspection {
    pub project_id: ProjectId,
    pub name: String,
    pub application_version: Option<String>,
    pub files: Vec<RelativePath>,
    pub configuration: ConfigurationReport,
    /// The captured Git commit, if a revision was selected.
    pub revision: Option<String>,
}

pub async fn inspect(root: PathBuf, options: SourceOptions) -> Result<Inspection> {
    tokio::task::spawn_blocking(move || {
        let capture = capture(&root, &options)?;
        let configuration = report(&capture)?;
        let manifest = capture.project.manifest();
        Ok(Inspection {
            project_id: capture.project_id,
            name: manifest.sections().name().to_string(),
            application_version: manifest.version().map(ToString::to_string),
            revision: match &capture.source {
                SourceProvenance::Directory => None,
                SourceProvenance::Git { commit } => Some(commit.to_string()),
            },
            files: capture.files.into_keys().collect(),
            configuration,
        })
    })
    .await
    .map_err(|_| ProjectError::Internal("Source inspection worker failed"))?
}

/// The manifest report, plus missing inputs and template problems of the snapshot.
pub(super) fn report(capture: &Capture) -> Result<ConfigurationReport> {
    let mut report = capture.project.report();
    let manifest = capture.project.manifest();
    let promised = |path: &RelativePath| {
        manifest
            .sections()
            .prepare()
            .is_some_and(|prepare| prepare.promises(path.as_str()))
    };
    let missing: Vec<String> = capture
        .project
        .required_inputs()
        .iter()
        .filter(|path| !capture.files.contains_key(*path) && !promised(path))
        .map(ToString::to_string)
        .collect();
    if !missing.is_empty() {
        report.status = ConfigurationStatus::Invalid;
        report.diagnostics.push(format!(
            "Selected inputs are missing: {}",
            missing.join(", ")
        ));
    }
    // Inputs a prepare step still has to generate are checked by `bundle`.
    let complete = capture
        .project
        .required_inputs()
        .iter()
        .all(|path| capture.files.contains_key(path));
    if report.status == ConfigurationStatus::Configured && complete {
        let project = capture.project.clone().publication(capture.project_id)?;
        if let Err(error) = check_definition(&project, &capture.files) {
            report.status = ConfigurationStatus::Invalid;
            report.diagnostics.push(error.to_string());
        }
    }
    Ok(report)
}

/// The server's check of a definition at publish (templates and build
/// recipes), run locally with the same code.
pub(super) fn check_definition(project: &Publication, files: &Files) -> Result<()> {
    let files = files
        .iter()
        .map(|(path, file)| (path.as_str(), file.bytes.as_slice()))
        .collect();
    Ok(PodmanQuadlet.check(project.definition(), &files)?)
}
