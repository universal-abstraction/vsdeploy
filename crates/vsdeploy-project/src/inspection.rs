//! Local validation of a captured snapshot: `project check` and `project files`.
use super::{
    bundle::write_archive,
    capture::{Capture, Files, SourceFile, SourceOptions, capture},
    description::{Checks, ConfigurationReport, ConfigurationStatus, Publication},
};
use crate::{ProjectError, ProjectId, Result};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    path::{Path, PathBuf},
};
use vsdeploy_domain::{
    RelativePath,
    manifest::{Artifact, ArtifactSource, MANIFEST_PATH, PrepareStep},
    release::SourceProvenance,
    settings::DeclaredSettings,
};

#[derive(Debug, Serialize)]
pub struct Inspection {
    pub project_id: ProjectId,
    pub name: String,
    pub application_version: Option<String>,
    pub files: Vec<RelativePath>,
    pub configuration: ConfigurationReport,
    /// The captured Git commit, if a revision was selected.
    pub revision: Option<String>,
    /// What an Installation of these sources has to settle.
    #[serde(skip)]
    pub declared: DeclaredSettings,
}

pub async fn inspect(root: PathBuf, options: SourceOptions, checks: Checks) -> Result<Inspection> {
    tokio::task::spawn_blocking(move || {
        let capture = capture(&root, &options, checks)?;
        let mut configuration = report(&capture, checks)?;
        // The limits of an archive. The outputs of a prepare step are not
        // there yet; `bundle` counts them.
        if configuration.status == ConfigurationStatus::Configured
            && let Err(error) = write_archive(
                capture.project_id,
                capture.source.clone(),
                &capture.files,
                BTreeSet::new(),
                std::io::sink(),
            )
        {
            configuration.refuse(vec![error.to_string()]);
        }
        let manifest = capture.project.manifest();
        Ok(Inspection {
            project_id: capture.project_id,
            declared: DeclaredSettings::of_services(manifest.sections().services()),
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

/// The manifest report with everything a publish would refuse in the
/// snapshot, or else what to know about it.
pub(super) fn report(capture: &Capture, checks: Checks) -> Result<ConfigurationReport> {
    let mut report = capture.project.report();
    let manifest = capture.project.manifest();
    let prepare = manifest.sections().prepare();
    let mut problems: Vec<String> = manifest
        .refusals(&|directory| {
            holds(&capture.files, directory)
                || prepare.is_some_and(|step| prepares(step, directory))
        })
        .iter()
        .map(ToString::to_string)
        .collect();
    let required = capture.project.required_inputs();
    let absent = || {
        required
            .iter()
            .filter(|path| !capture.files.contains_key(*path))
    };
    let missing: Vec<String> = absent()
        .filter(|path| !prepare.is_some_and(|step| step.promises(path.as_str())))
        .map(ToString::to_string)
        .collect();
    if !missing.is_empty() {
        problems.push(format!(
            "Selected inputs are missing: {}",
            missing.join(", ")
        ));
    }
    // Inputs a prepare step still has to generate are checked by `bundle`.
    if problems.is_empty()
        && report.status == ConfigurationStatus::Configured
        && absent().next().is_none()
    {
        let project = capture.project.clone().publication(capture.project_id)?;
        if let Err(error) = check_definition(&project, &capture.files, checks) {
            problems.push(error.to_string());
        }
    }
    if !problems.is_empty() {
        report.refuse(problems);
    } else if report.status == ConfigurationStatus::Configured {
        report.advice.extend(advice(capture));
    }
    Ok(report)
}

/// Whether one of `files` is in `directory`.
pub(super) fn holds(files: &Files, directory: &str) -> bool {
    files.keys().any(|path| inside(path.as_str(), directory))
}

fn inside(path: &str, directory: &str) -> bool {
    path.strip_prefix(directory)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Whether the outputs of `step` are to fill `directory`.
fn prepares(step: &PrepareStep, directory: &str) -> bool {
    let mut outputs = step.outputs().iter();
    step.promises(directory) || outputs.any(|output| inside(output.as_str(), directory))
}

/// What a publish does with these sources that a person may not expect.
fn advice(capture: &Capture) -> Vec<String> {
    let sections = capture.project.manifest().sections();
    let mut advice = Vec::new();
    for (name, service) in sections.services() {
        let source = sections.artifacts().get(service.artifact());
        let Some(ArtifactSource::Build(build)) = source.map(Artifact::source) else {
            continue;
        };
        let file = build.file();
        let declares = |file: &SourceFile| declares_healthcheck(&file.bytes);
        if service.healthcheck().is_none() && capture.files.get(file).is_some_and(declares) {
            advice.push(format!(
                "services.{name}: the HEALTHCHECK of {file} is not used; write it as \
                 `healthcheck` in {MANIFEST_PATH}"
            ));
        }
    }
    advice.extend(capture.linked_directories.iter().map(|path| {
        format!("{path} is a symbolic link to a directory: nothing in it is published")
    }));
    let prepare = sections.prepare();
    // A new `helpers.py` next to a published `app.py` is easily forgotten.
    let published: BTreeSet<_> = capture
        .files
        .keys()
        .filter_map(|file| place(file.as_str()))
        .collect();
    let forgotten: Vec<&str> = capture
        .passed_over
        .iter()
        .map(String::as_str)
        .filter(|path| !prepare.is_some_and(|step| step.promises(path)))
        .filter(|path| place(path).is_some_and(|place| published.contains(&place)))
        .collect();
    advice.extend(not_published(&forgotten));
    advice
}

/// The directory of a file and its extension, if it has one.
fn place(path: &str) -> Option<(&Path, &OsStr)> {
    let path = Path::new(path);
    Some((path.parent()?, path.extension()?))
}

/// How many forgotten files are named.
const NAMED: usize = 5;

fn not_published(forgotten: &[&str]) -> Option<String> {
    let (named, rest) = forgotten.split_at(forgotten.len().min(NAMED));
    // Nothing has checked these names, and a terminal obeys what is in them.
    let named: Vec<String> = named
        .iter()
        .map(|path| path.escape_debug().to_string())
        .collect();
    let more = match rest.len() {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    (!named.is_empty()).then(|| {
        format!(
            "not published, though files like them next to them are: {}{more}; add them to \
             include in [sources] of {MANIFEST_PATH}, or to exclude if the application does not \
             need them",
            named.join(", ")
        )
    })
}

/// Whether the last stage of a Containerfile sets a health check.
fn declares_healthcheck(containerfile: &[u8]) -> bool {
    let mut declared = false;
    for line in String::from_utf8_lossy(containerfile).lines() {
        let mut words = line.split_whitespace();
        match words.next().map(str::to_ascii_uppercase).as_deref() {
            Some("FROM") => declared = false,
            Some("HEALTHCHECK") => {
                declared = !words
                    .next()
                    .is_some_and(|word| word.eq_ignore_ascii_case("NONE"));
            }
            _ => {}
        }
    }
    declared
}

/// The server's check of a definition at publish (templates and build
/// recipes), run locally with the same code.
pub(super) fn check_definition(project: &Publication, files: &Files, checks: Checks) -> Result<()> {
    let files = files
        .iter()
        .map(|(path, file)| (path.as_str(), file.bytes.as_slice()))
        .collect();
    Ok(checks.check(project.definition(), &files)?)
}
