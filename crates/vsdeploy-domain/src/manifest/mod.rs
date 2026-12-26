//! The Project manifest `deploy/project.toml`, schema 4 (docs/contracts/project.md).
//!
//! One parser reads the bytes into a validated [`ProjectManifest`]. A manifest
//! may still be incomplete (for example right after `project init`);
//! [`ProjectManifest::into_definition`] turns a complete one into the
//! [`ProjectDefinition`] a Release keeps. Services are typed fields (D20); the
//! optional backend section holds only that backend's extra native keys, is
//! opaque here and is parsed by its backend crate.
mod admission;
mod document;
mod identity;
mod patterns;
mod problems;
mod service;

pub use identity::{IDENTITY_FILE_LEN, InvalidIdentityFile, identity_file, parse_identity_file};
pub use patterns::{INSTALLATIONS_PATH, SourcePattern, SourcePatterns};
pub use problems::ManifestProblem;
pub use service::{Capability, CheckSpec, HealthCheck, Limits, OnChange, Service};

use crate::value::{Argv, ConfigName, LogicalName, ProjectName, RelativePath, ValueError, Version};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

/// Path of the identity file inside a Project directory.
pub const IDENTITY_PATH: &str = "deploy/.project-id";
/// Path of the manifest inside a Project directory.
pub const MANIFEST_PATH: &str = "deploy/project.toml";
/// A directory kept for a manifest split over files, a later idea:
/// nothing reads it yet, so a Project that has it is refused, and the
/// directory cannot change meaning later.
pub const RESERVED_MANIFEST_DIRECTORY: &str = "deploy/project.d";
/// Largest accepted manifest.
pub const MANIFEST_MAX_BYTES: usize = 1024 * 1024;
const SCHEMA: u32 = 4;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    #[error("Project manifest must be UTF-8")]
    NotUtf8,
    #[error("invalid schema-4 Project manifest: {0}")]
    Syntax(String),
    #[error("Project schema 4 required")]
    Schema,
    #[error("{field}: {reason}")]
    Invalid { field: String, reason: String },
    #[error("{}missing field `{field}`; add {example}", within(.table))]
    Missing {
        /// The table that must have it, empty for the document.
        table: String,
        field: &'static str,
        example: &'static str,
    },
    #[error("{field}: managed resources are not supported yet")]
    ManagedResources { field: String },
    #[error("deployments.{0}: unsupported deployment backend")]
    UnsupportedBackend(String),
    #[error("incomplete Project: {}", .0.join(", "))]
    Incomplete(Vec<String>),
}

impl ManifestError {
    /// The field it is about, or the table that misses one.
    fn field(&self) -> Option<&str> {
        match self {
            Self::NotUtf8 | Self::Syntax(_) | Self::Incomplete(_) => None,
            Self::Schema => Some("schema"),
            Self::UnsupportedBackend(_) => Some("deployments"),
            Self::Invalid { field, .. } | Self::ManagedResources { field } => Some(field),
            Self::Missing { table, .. } => Some(table)
                .filter(|table| !table.is_empty())
                .map(String::as_str),
        }
    }
}

fn within(table: &str) -> String {
    if table.is_empty() {
        String::new()
    } else {
        format!("{table}: ")
    }
}

fn invalid(field: impl Into<String>, reason: impl std::fmt::Display) -> ManifestError {
    ManifestError::Invalid {
        field: field.into(),
        reason: reason.to_string(),
    }
}

fn value<T>(field: impl Into<String>, result: Result<T, ValueError>) -> Result<T, ManifestError> {
    result.map_err(|error| invalid(field, error))
}

/// How an artifact is obtained: built from the Project's sources, or a
/// registry image fixed by its digest (D22).
#[derive(Clone, Debug, PartialEq)]
pub enum ArtifactSource {
    Build(BuildSpec),
    Image(ImageReference),
}

pub use crate::value::ImageReference;

#[derive(Clone, Debug, PartialEq)]
pub struct Artifact {
    source: ArtifactSource,
}
impl Artifact {
    pub fn source(&self) -> &ArtifactSource {
        &self.source
    }
}

/// Build directory of an OCI image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuildContext {
    ProjectRoot,
    Directory(RelativePath),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullPolicy {
    Pinned,
    Refresh,
}

/// Memory budget of a build, such as `512m` or `2G`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryLimit(String);
impl MemoryLimit {
    pub fn new(value: &str) -> Result<Self, ValueError> {
        let digits = value.strip_suffix(['m', 'M', 'g', 'G']).unwrap_or_default();
        if digits.is_empty()
            || digits.starts_with('0')
            || !digits.bytes().all(|c| c.is_ascii_digit())
        {
            return Err(ValueError::new(
                "memory limit",
                "expected digits followed by m or g, such as \"512m\" or \"2g\"",
            ));
        }
        Ok(Self(value.to_owned()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    /// The limit in bytes; `None` when a host cannot count that far.
    pub fn bytes(&self) -> Option<u64> {
        let (digits, unit) = self.0.split_at(self.0.len() - 1);
        let shift = if unit.eq_ignore_ascii_case("g") {
            30
        } else {
            20
        };
        let bytes = digits.parse::<i64>().ok()?.checked_mul(1 << shift)?;
        u64::try_from(bytes).ok()
    }
}

/// CPU budget of a build, in (0, 64].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CpuLimit(f64);
impl CpuLimit {
    pub fn new(value: f64) -> Result<Self, ValueError> {
        if !value.is_finite() || value <= 0.0 || value > 64.0 {
            return Err(ValueError::new("CPU limit", "expected a number in (0, 64]"));
        }
        Ok(Self(value))
    }
    pub fn get(self) -> f64 {
        self.0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BuildSpec {
    context: BuildContext,
    file: RelativePath,
    pull: PullPolicy,
    memory: MemoryLimit,
    cpus: CpuLimit,
    timeout: Option<Duration>,
}
impl BuildSpec {
    pub fn context(&self) -> &BuildContext {
        &self.context
    }
    /// The Containerfile, independent of the context directory.
    pub fn file(&self) -> &RelativePath {
        &self.file
    }
    pub fn pull(&self) -> PullPolicy {
        self.pull
    }
    pub fn memory(&self) -> &MemoryLimit {
        &self.memory
    }
    pub fn cpus(&self) -> CpuLimit {
        self.cpus
    }
    pub fn timeout(&self) -> Option<Duration> {
        self.timeout
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigSpec {
    example: RelativePath,
    required: bool,
    secret_hint: bool,
}
impl ConfigSpec {
    pub fn example(&self) -> &RelativePath {
        &self.example
    }
    pub fn required(&self) -> bool {
        self.required
    }
    /// An operator hint only: every config byte is treated as private.
    pub fn secret_hint(&self) -> bool {
        self.secret_hint
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Storage {
    Volume,
}

/// Data management of a resource; managed state is deferred (extensions).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Management {
    Unmanaged,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ResourceSpec {
    storage: Storage,
    management: Management,
}
impl ResourceSpec {
    pub fn new(storage: Storage, management: Management) -> Self {
        Self {
            storage,
            management,
        }
    }
    pub fn storage(&self) -> &Storage {
        &self.storage
    }
    pub fn management(&self) -> Management {
        self.management
    }
}

/// Explicit preparation command, run only while bundling in an isolated workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrepareStep {
    command: Argv,
    outputs: Vec<RelativePath>,
    timeout: Option<Duration>,
}
impl PrepareStep {
    pub fn command(&self) -> &Argv {
        &self.command
    }
    pub fn outputs(&self) -> &[RelativePath] {
        &self.outputs
    }
    pub fn timeout(&self) -> Option<Duration> {
        self.timeout
    }
    /// Whether `path` is one of the outputs or lies below one.
    pub fn promises(&self, path: &str) -> bool {
        self.outputs.iter().any(|output| {
            path == output.as_str()
                || path
                    .strip_prefix(output.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
        })
    }
}

/// Deployment backends with a manifest section; others are deferred (extensions).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum BackendKind {
    PodmanQuadlet,
}
impl BackendKind {
    /// Every backend kind, in the order they were added.
    pub const ALL: &'static [Self] = &[Self::PodmanQuadlet];
    /// The key under `[deployments]`.
    pub fn key(self) -> &'static str {
        match self {
            Self::PodmanQuadlet => "podman-quadlet",
        }
    }
}
impl std::fmt::Display for BackendKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.key())
    }
}
impl std::str::FromStr for BackendKind {
    type Err = ValueError;
    fn from_str(key: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .iter()
            .copied()
            .find(|kind| kind.key() == key)
            .ok_or(ValueError::new(
                "deployment backend",
                "expected the key of a known backend",
            ))
    }
}

/// The backend's `[deployments.KIND]` section. The core keeps it opaque, as
/// normalized TOML text, and hands it to that backend's parser; the parser
/// reads it from the manifest as written ([`BackendDeployment::parse`]), so
/// its errors point into the file.
#[derive(Clone, Debug)]
pub struct BackendDeployment {
    kind: BackendKind,
    section: String,
    /// The whole manifest the section was read from.
    manifest: std::sync::Arc<str>,
}
impl BackendDeployment {
    pub fn kind(&self) -> BackendKind {
        self.kind
    }
    pub fn section(&self) -> &str {
        &self.section
    }
    /// What the section says about one service, for a person to compare: every
    /// value under `services.NAME` with its dotted key ("container.ShmSize").
    /// Nothing here knows what a key means.
    pub fn of_service(&self, service: &LogicalName) -> BTreeMap<String, String> {
        let section = toml::from_str::<toml::Table>(&self.section).unwrap_or_default();
        let mut found = BTreeMap::new();
        if let Some(toml::Value::Table(services)) = section.get("services")
            && let Some(value) = services.get(service.as_str())
        {
            flatten("", value, &mut found);
        }
        found
    }
    /// The section as the backend's type `T`, read from the manifest as it
    /// was written: an error names the file, line, column and field, as the
    /// manifest's own errors do ("deploy/project.toml:28:1:
    /// deployments.podman-quadlet.x: unknown field `x`").
    pub fn parse<T: serde::de::DeserializeOwned>(&self) -> Result<T, String> {
        #[derive(serde::Deserialize)]
        struct Whole<T> {
            deployments: BTreeMap<String, T>,
        }
        let whole: Whole<T> = toml::from_str(&self.manifest)
            .map_err(|error| problems::located(&self.manifest, &error))?;
        whole
            .deployments
            .into_iter()
            .find_map(|(key, section)| (key == self.kind.key()).then_some(section))
            .ok_or_else(|| format!("{MANIFEST_PATH}: no [deployments.{}]", self.kind.key()))
    }
}

/// The values under `value` by their dotted keys; texts without quotes.
fn flatten(key: &str, value: &toml::Value, found: &mut BTreeMap<String, String>) {
    match value {
        toml::Value::Table(table) => {
            for (name, value) in table {
                let key = if key.is_empty() {
                    name.clone()
                } else {
                    format!("{key}.{name}")
                };
                flatten(&key, value, found);
            }
        }
        toml::Value::String(text) => {
            found.insert(key.to_owned(), text.clone());
        }
        toml::Value::Integer(_)
        | toml::Value::Float(_)
        | toml::Value::Boolean(_)
        | toml::Value::Datetime(_)
        | toml::Value::Array(_) => {
            found.insert(key.to_owned(), value.to_string());
        }
    }
}

/// Two sections are the same when they say the same, however written.
impl PartialEq for BackendDeployment {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.section == other.section
    }
}
impl Eq for BackendDeployment {}

/// The common sections of a manifest, shared by [`ProjectManifest`] and
/// [`ProjectDefinition`].
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectSections {
    name: ProjectName,
    sources: SourcePatterns,
    artifacts: BTreeMap<LogicalName, Artifact>,
    services: BTreeMap<LogicalName, Service>,
    configs: BTreeMap<ConfigName, ConfigSpec>,
    resources: BTreeMap<LogicalName, ResourceSpec>,
    prepare: Option<PrepareStep>,
    checks: Vec<CheckSpec>,
}
impl ProjectSections {
    pub fn name(&self) -> &ProjectName {
        &self.name
    }
    pub fn sources(&self) -> &SourcePatterns {
        &self.sources
    }
    pub fn artifacts(&self) -> &BTreeMap<LogicalName, Artifact> {
        &self.artifacts
    }
    pub fn services(&self) -> &BTreeMap<LogicalName, Service> {
        &self.services
    }
    pub fn configs(&self) -> &BTreeMap<ConfigName, ConfigSpec> {
        &self.configs
    }
    pub fn resources(&self) -> &BTreeMap<LogicalName, ResourceSpec> {
        &self.resources
    }
    pub fn prepare(&self) -> Option<&PrepareStep> {
        self.prepare.as_ref()
    }
    /// Configuration checks run before Promote; there may be none.
    pub fn checks(&self) -> &[CheckSpec] {
        &self.checks
    }
    /// Advice that does not refuse the manifest, for `vsd project check`.
    pub fn warnings(&self) -> Vec<String> {
        let unready = self
            .services
            .iter()
            .filter(|(_, service)| !service.ports().is_empty() && service.healthcheck().is_none())
            .map(|(name, _)| {
                format!(
                    "services.{name} has ports but no healthcheck: Promote only learns that it did not stop within 10 s"
                )
            });
        let used: BTreeSet<&LogicalName> = self.services.values().map(Service::artifact).collect();
        // Without services the manifest is only begun.
        let unused = self
            .artifacts
            .keys()
            .filter(|name| !self.services.is_empty() && !used.contains(name))
            .map(|name| {
                format!(
                    "artifacts.{name} is used by no service: every publish still builds or pulls it"
                )
            });
        unready.chain(unused).collect()
    }
    /// Files every source snapshot must contain, apart from backend inputs.
    pub fn required_inputs(&self) -> Vec<RelativePath> {
        let fixed = [IDENTITY_PATH, MANIFEST_PATH]
            .into_iter()
            .filter_map(|path| RelativePath::new(path).ok());
        let builds = self
            .artifacts
            .values()
            .filter_map(|artifact| match &artifact.source {
                ArtifactSource::Build(build) => Some(build.file.clone()),
                ArtifactSource::Image(_) => None,
            });
        let examples = self.configs.values().map(|config| config.example.clone());
        fixed.chain(builds).chain(examples).collect()
    }
}

/// A validated manifest that may still be incomplete.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectManifest {
    sections: ProjectSections,
    version: Option<Version>,
    deployment: Option<BackendDeployment>,
    /// The exact bytes it was parsed from.
    bytes: Vec<u8>,
}
impl ProjectManifest {
    /// The sections shared by manifests and definitions.
    pub fn sections(&self) -> &ProjectSections {
        &self.sections
    }
    /// Read a manifest, or name every problem in it that can be found
    /// without the others being corrected first.
    pub fn read(data: &[u8]) -> Result<Self, Vec<ManifestProblem>> {
        let text = std::str::from_utf8(data)
            .map_err(|_| problems::placed("", vec![ManifestError::NotUtf8]))?;
        let mut problems = problems::Problems::new(text);
        let manifest = document::Document::read(text, &mut problems)
            .and_then(|document| parse::manifest(document, text, &mut problems));
        match manifest {
            Some(manifest) if problems.is_empty() => Ok(manifest),
            Some(_) | None => Err(problems.found()),
        }
    }
    /// [`Self::read`] with the first problem only, for a manifest that was
    /// read before: a Release's own, or one the client already checked.
    pub fn parse(data: &[u8]) -> Result<Self, ManifestError> {
        Self::read(data).map_err(|problems| {
            problems
                .into_iter()
                .next()
                .map_or(ManifestError::Schema, ManifestProblem::into_error)
        })
    }
    pub fn version(&self) -> Option<&Version> {
        self.version.as_ref()
    }
    pub fn deployment(&self) -> Option<&BackendDeployment> {
        self.deployment.as_ref()
    }
    /// Manifest fields still missing before the Project can be published.
    pub fn missing(&self) -> Vec<String> {
        let mut missing = Vec::new();
        if self.version.is_none() {
            missing.push("project.version".to_owned());
        }
        if self.sections.services.is_empty() {
            missing.push("services".to_owned());
        }
        missing
    }
    pub fn into_definition(self) -> Result<ProjectDefinition, ManifestError> {
        let missing = self.missing();
        match self.version {
            Some(version) if missing.is_empty() => Ok(ProjectDefinition {
                sections: self.sections,
                version,
                deployment: self.deployment,
                bytes: self.bytes,
            }),
            Some(_) | None => Err(ManifestError::Incomplete(missing)),
        }
    }
}

/// A complete Project definition, as a Release keeps it, together with the
/// exact manifest bytes it was parsed from: the Store keeps those bytes and
/// parses them again on load (docs/contracts/store.md, S3).
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectDefinition {
    sections: ProjectSections,
    version: Version,
    deployment: Option<BackendDeployment>,
    bytes: Vec<u8>,
}
impl ProjectDefinition {
    /// The sections shared by manifests and definitions.
    pub fn sections(&self) -> &ProjectSections {
        &self.sections
    }
    pub fn version(&self) -> &Version {
        &self.version
    }
    /// The backend's own section, if the manifest has one.
    pub fn deployment(&self) -> Option<&BackendDeployment> {
        self.deployment.as_ref()
    }
    /// The exact `deploy/project.toml` bytes of this definition.
    pub fn manifest_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

mod parse;

#[cfg(test)]
mod tests;
