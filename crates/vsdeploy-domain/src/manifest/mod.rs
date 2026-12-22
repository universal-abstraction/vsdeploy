//! The Project manifest `deploy/project.toml`, schema 4 (docs/contracts/project.md).
//!
//! One parser reads the bytes into a validated [`ProjectManifest`]. A manifest
//! may still be incomplete (for example right after `project init`);
//! [`ProjectManifest::into_definition`] turns a complete one into the
//! [`ProjectDefinition`] a Release keeps. Services are typed fields (D20); the
//! optional backend section holds only that backend's extra native keys, is
//! opaque here and is parsed by its backend crate.
mod document;
mod identity;
mod patterns;
mod service;

pub use identity::{IDENTITY_FILE_LEN, InvalidIdentityFile, identity_file, parse_identity_file};
pub use patterns::{SourcePattern, SourcePatterns};
pub use service::{Capability, CheckSpec, HealthCheck, Limits, OnChange, Service};

use crate::value::{Argv, ConfigName, LogicalName, ProjectName, RelativePath, ValueError, Version};
use std::{collections::BTreeMap, time::Duration};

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

/// A TOML error of the manifest where a person finds it, with the field it
/// is about: "deploy/project.toml:12:5: services.web.limits: missing field
/// `memory`".
fn located(text: &str, error: &toml::de::Error) -> String {
    let message = plain(error.message());
    let Some(start) = error.span().map(|span| span.start.min(text.len())) else {
        return format!("{MANIFEST_PATH}: {message}");
    };
    let before = &text[..start];
    let line = before.matches('\n').count() + 1;
    let column = before.len() - before.rfind('\n').map_or(0, |newline| newline + 1) + 1;
    match field_at(text, start) {
        Some(field) => format!("{MANIFEST_PATH}:{line}:{column}: {field}: {message}"),
        None => format!("{MANIFEST_PATH}:{line}:{column}: {message}"),
    }
}

/// The field of the manifest at byte `offset`, as the other errors name
/// fields (`services.web.limits.memory`, `checks[0].command`): the deepest
/// key whose name or value covers it. `None` for text TOML cannot parse.
fn field_at(text: &str, offset: usize) -> Option<String> {
    fn visit(table: &toml::de::DeTable<'_>, path: &str, offset: usize, best: &mut Option<String>) {
        for (key, value) in table {
            let field = if path.is_empty() {
                key.get_ref().to_string()
            } else {
                format!("{path}.{}", key.get_ref())
            };
            visit_value(value, &field, offset, best);
            if key.span().contains(&offset) || value.span().contains(&offset) {
                keep(best, field);
            }
        }
    }
    fn visit_value(
        value: &toml::Spanned<toml::de::DeValue<'_>>,
        field: &str,
        offset: usize,
        best: &mut Option<String>,
    ) {
        match value.get_ref() {
            toml::de::DeValue::Table(table) => visit(table, field, offset, best),
            toml::de::DeValue::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    let entry = format!("{field}[{index}]");
                    visit_value(item, &entry, offset, best);
                    if item.span().contains(&offset) {
                        keep(best, entry);
                    }
                }
            }
            toml::de::DeValue::String(_)
            | toml::de::DeValue::Integer(_)
            | toml::de::DeValue::Float(_)
            | toml::de::DeValue::Boolean(_)
            | toml::de::DeValue::Datetime(_) => {}
        }
    }
    /// The deeper of two fields that cover the offset.
    fn keep(best: &mut Option<String>, field: String) {
        let depth = |field: &str| field.matches(['.', '[']).count();
        if best
            .as_deref()
            .is_none_or(|kept| depth(&field) > depth(kept))
        {
            *best = Some(field);
        }
    }
    let document = toml::de::DeTable::parse(text).ok()?;
    let mut best = None;
    visit(document.get_ref(), "", offset, &mut best);
    best
}

/// Serde's names of Rust types in a message, in the words of TOML.
fn plain(message: &str) -> String {
    [
        ("expected f64", "expected a number"),
        ("expected f32", "expected a number"),
        ("expected u64", "expected a whole number"),
        ("expected u32", "expected a whole number"),
        ("expected u16", "expected a whole number"),
        ("expected u8", "expected a whole number"),
        ("expected i64", "expected a whole number"),
        ("expected usize", "expected a whole number"),
        ("expected a sequence", "expected an array"),
        ("expected a map", "expected a table"),
    ]
    .iter()
    .fold(message.to_owned(), |text, (rust, words)| {
        text.replace(rust, words)
    })
}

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
    #[error("{field}: managed resources are not supported yet")]
    ManagedResources { field: String },
    #[error("deployments.{0}: unsupported deployment backend")]
    UnsupportedBackend(String),
    #[error("incomplete Project: {}", .0.join(", "))]
    Incomplete(Vec<String>),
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
                "expected digits followed by m, M, g or G",
            ));
        }
        Ok(Self(value.to_owned()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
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
    /// The section as the backend's type `T`, read from the manifest as it
    /// was written: an error names the file, line, column and field, as the
    /// manifest's own errors do ("deploy/project.toml:28:1:
    /// deployments.podman-quadlet.x: unknown field `x`").
    pub fn parse<T: serde::de::DeserializeOwned>(&self) -> Result<T, String> {
        #[derive(serde::Deserialize)]
        struct Whole<T> {
            deployments: BTreeMap<String, T>,
        }
        let whole: Whole<T> =
            toml::from_str(&self.manifest).map_err(|error| located(&self.manifest, &error))?;
        whole
            .deployments
            .into_iter()
            .find_map(|(key, section)| (key == self.kind.key()).then_some(section))
            .ok_or_else(|| format!("{MANIFEST_PATH}: no [deployments.{}]", self.kind.key()))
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
        self.services
            .iter()
            .filter(|(_, service)| !service.ports().is_empty() && service.healthcheck().is_none())
            .map(|(name, _)| {
                format!(
                    "services.{name} has ports but no healthcheck: Promote only learns that it did not stop within 10 s"
                )
            })
            .collect()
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
    pub fn parse(data: &[u8]) -> Result<Self, ManifestError> {
        let text = std::str::from_utf8(data).map_err(|_| ManifestError::NotUtf8)?;
        let document: document::Document =
            toml::from_str(text).map_err(|error| ManifestError::Syntax(located(text, &error)))?;
        let mut manifest = parse::manifest(document, text)?;
        manifest.bytes = data.to_vec();
        Ok(manifest)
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
