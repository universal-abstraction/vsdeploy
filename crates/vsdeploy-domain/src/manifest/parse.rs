//! Conversion of the TOML document into validated manifest types. Each
//! function keeps the problems it finds and goes on; it answers `None` when
//! its part has one.
use super::{
    Artifact, ArtifactSource, BackendDeployment, BackendKind, BuildContext, BuildSpec, ConfigSpec,
    CpuLimit, ImageReference, Management, ManifestError, MemoryLimit, PrepareStep, ProjectManifest,
    ProjectSections, PullPolicy, ResourceSpec, Service, SourcePattern, SourcePatterns, Storage,
    document, problems::Problems, service,
};
use crate::value::{Argv, ConfigName, LogicalName, ProjectName, RelativePath, Version};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

pub(super) fn manifest(
    document: document::Document,
    text: &str,
    problems: &mut Problems<'_>,
) -> Option<ProjectManifest> {
    let declared = Declared::of(&document);
    let project = document
        .project
        .and_then(|project| name_and_version(project, problems));
    let sources = document.sources.and_then(|raw| sources(raw, problems));
    let artifacts = named("artifacts", document.artifacts, problems, artifact);
    let services = named(
        "services",
        document.services,
        problems,
        |field, raw, problems| service::service(field, raw, &declared, problems),
    );
    let configs = configs(document.configs, problems);
    let resources = named("resources", document.resources, problems, resource);
    let prepare = optional(document.prepare, |raw| prepare(raw, problems));
    let checks = service::checks(document.checks, &declared.services, problems);
    let deployment = deployment(document.deployments, text, problems);
    acyclic(&services, problems);
    clear_names(&services, problems);
    let (name, version) = project?;
    Some(ProjectManifest {
        sections: ProjectSections {
            name,
            sources: sources?,
            artifacts,
            services,
            configs,
            resources,
            prepare: prepare?,
            checks: checks?,
        },
        version,
        deployment: deployment?,
        bytes: text.as_bytes().to_vec(),
    })
}

/// The names each section declares, also those of entries that have a
/// problem: whoever refers to them is not wrong.
pub(super) struct Declared {
    pub(super) artifacts: BTreeSet<String>,
    services: BTreeSet<String>,
    configs: BTreeSet<String>,
    resources: BTreeSet<String>,
}
impl Declared {
    fn of(document: &document::Document) -> Self {
        Self {
            artifacts: document.artifacts.keys().cloned().collect(),
            services: document.services.keys().cloned().collect(),
            configs: document.configs.keys().cloned().collect(),
            resources: document.resources.keys().cloned().collect(),
        }
    }
    /// The configs, resources and services the service `field` names must be
    /// declared, too.
    pub(super) fn references(
        &self,
        field: &str,
        service: &document::Service,
        problems: &mut Problems<'_>,
    ) {
        let read = service.env_file.iter().enumerate();
        let read = read.map(|(index, name)| (format!("env_file[{index}]"), name));
        let mounted = service.configs.keys();
        let mounted = mounted.map(|name| (format!("configs.{name}"), name));
        for (key, name) in read.chain(mounted) {
            if !self.configs.contains(name) {
                problems.invalid(
                    format!("{field}.{key}"),
                    format!("{name} is not a declared config; add [configs.\"{name}\"]"),
                );
            }
        }
        for name in service.volumes.keys() {
            if !self.resources.contains(name) {
                problems.invalid(
                    format!("{field}.volumes.{name}"),
                    format!("{name} is not a declared resource; add [resources.{name}]"),
                );
            }
        }
        for (index, name) in service.depends_on.iter().enumerate() {
            if !self.services.contains(name) {
                problems.invalid(
                    format!("{field}.depends_on[{index}]"),
                    format!("{name} is not a declared service"),
                );
            }
        }
    }
}

/// Every item converted, or `None` if one was not; the later ones are looked
/// at all the same.
pub(super) fn all<T, C: FromIterator<T>>(items: impl Iterator<Item = Option<T>>) -> Option<C> {
    let items: Vec<Option<T>> = items.collect();
    items.into_iter().collect()
}

/// A field that may be left out: `None` only when it is there and wrong.
#[allow(
    clippy::option_option,
    reason = "the outer level is a kept problem, the inner one the absent field"
)]
pub(super) fn optional<T, U>(
    raw: Option<T>,
    convert: impl FnOnce(T) -> Option<U>,
) -> Option<Option<U>> {
    match raw {
        None => Some(None),
        Some(raw) => convert(raw).map(Some),
    }
}

/// The entries of a section that have no problem.
fn named<T, U>(
    section: &str,
    entries: BTreeMap<String, Option<T>>,
    problems: &mut Problems<'_>,
    convert: impl Fn(&str, T, &mut Problems<'_>) -> Option<U>,
) -> BTreeMap<LogicalName, U> {
    entries
        .into_iter()
        .filter_map(|(key, entry)| {
            let field = format!("{section}.{key}");
            let name = problems.value(&field, LogicalName::new(key));
            let entry = convert(&field, entry?, problems);
            Some((name?, entry?))
        })
        .collect()
}

fn name_and_version(
    raw: document::Project,
    problems: &mut Problems<'_>,
) -> Option<(ProjectName, Option<Version>)> {
    let name = problems
        .required("project", "name", raw.name, "name = \"my-app\"")
        .and_then(|name| problems.value("project.name", ProjectName::new(name)));
    let version = optional(raw.version, |text| {
        problems.value("project.version", Version::new(text))
    });
    Some((name?, version?))
}

fn sources(raw: document::Sources, problems: &mut Problems<'_>) -> Option<SourcePatterns> {
    let example = "include = [\"deploy/**\"]";
    let include = problems.required("sources", "include", raw.include, example);
    if include.as_ref().is_some_and(Vec::is_empty) {
        problems.invalid("sources.include", "declare at least one pattern");
    }
    let mut patterns = |field: &str, values: Vec<String>| {
        all(values.iter().enumerate().map(|(index, pattern)| {
            problems.keep(SourcePattern::new(pattern).map_err(|error| {
                super::invalid(
                    format!("{field}[{index}]"),
                    format!("{pattern:?}: {}", error.rule()),
                )
            }))
        }))
    };
    let include = include.and_then(|values| patterns("sources.include", values));
    let exclude = patterns("sources.exclude", raw.exclude);
    let allow = patterns("sources.allow", raw.allow);
    Some(SourcePatterns::new(include?, exclude?, allow?))
}

fn artifact(field: &str, raw: document::Artifact, problems: &mut Problems<'_>) -> Option<Artifact> {
    let kind = problems.required(field, "kind", raw.kind, "kind = \"oci-image\"");
    if kind.is_some_and(|kind| kind != "oci-image") {
        problems.invalid(format!("{field}.kind"), "expected \"oci-image\"");
    }
    let source = match (raw.build, raw.image) {
        (Some(build), None) => {
            ArtifactSource::Build(build_spec(&format!("{field}.build"), build, problems)?)
        }
        (None, Some(image)) => ArtifactSource::Image(
            problems.keep(
                ImageReference::new(image)
                    .map_err(|error| super::invalid(format!("{field}.image"), error.rule())),
            )?,
        ),
        (Some(_), Some(_)) | (None, None) => {
            problems.invalid(
                field,
                "declare exactly one of build (from the sources) or image (a registry image)",
            );
            return None;
        }
    };
    Some(Artifact { source })
}

fn build_spec(field: &str, raw: document::Build, problems: &mut Problems<'_>) -> Option<BuildSpec> {
    let context = match raw.context.as_deref() {
        None | Some(".") => Some(BuildContext::ProjectRoot),
        Some(path) => problems
            .value(format!("{field}.context"), RelativePath::new(path))
            .map(BuildContext::Directory),
    };
    let file = raw.file.as_deref().unwrap_or("deploy/Containerfile");
    let file = problems.value(format!("{field}.file"), RelativePath::new(file));
    let example = "pull = \"refresh\" (new base images at every publish) or pull = \"pinned\"";
    let pull = problems
        .required(field, "pull", raw.pull, example)
        .and_then(|pull| match pull.as_str() {
            "pinned" => Some(PullPolicy::Pinned),
            "refresh" => Some(PullPolicy::Refresh),
            _ => {
                problems.invalid(format!("{field}.pull"), "expected pinned or refresh");
                None
            }
        });
    let memory = problems
        .required(field, "memory", raw.memory, "memory = \"1g\"")
        .and_then(|text| problems.value(format!("{field}.memory"), MemoryLimit::new(&text)));
    let cpus = problems
        .required(field, "cpus", raw.cpus, "cpus = 2")
        .and_then(|cpus| problems.value(format!("{field}.cpus"), CpuLimit::new(cpus)));
    let timeout = problems.keep(service::optional_duration(
        &format!("{field}.timeout"),
        raw.timeout.as_deref(),
        (Duration::from_secs(1), Duration::from_hours(1)),
    ));
    Some(BuildSpec {
        context: context?,
        file: file?,
        pull: pull?,
        memory: memory?,
        cpus: cpus?,
        timeout: timeout?,
    })
}

fn configs(
    raw: BTreeMap<String, Option<document::Config>>,
    problems: &mut Problems<'_>,
) -> BTreeMap<ConfigName, ConfigSpec> {
    raw.into_iter()
        .filter_map(|(key, config)| {
            let field = format!("configs.{key}");
            let name = problems.value(&field, ConfigName::new(key));
            let config = config?;
            let example = "example = \"config/NAME.example\", a file of the Project";
            let example = problems
                .required(&field, "example", config.example, example)
                .and_then(|path| {
                    problems.value(format!("{field}.example"), RelativePath::new(path))
                });
            let spec = ConfigSpec {
                example: example?,
                required: config.required.unwrap_or(true),
                secret_hint: config.secret.unwrap_or(false),
            };
            Some((name?, spec))
        })
        .collect()
}

fn resource(
    field: &str,
    raw: document::Resource,
    problems: &mut Problems<'_>,
) -> Option<ResourceSpec> {
    if raw.management.is_some() {
        problems.push(ManifestError::ManagedResources {
            field: format!("{field}.management"),
        });
    }
    let example = "storage = { type = \"volume\" }";
    let storage = problems.required(field, "storage", raw.storage, example)?;
    let storage_field = format!("{field}.storage");
    let kind = problems.required(&storage_field, "type", storage.kind, "type = \"volume\"")?;
    if kind != "volume" {
        problems.invalid(
            format!("{storage_field}.type"),
            "only \"volume\" is supported",
        );
        return None;
    }
    Some(ResourceSpec::new(Storage::Volume, Management::Unmanaged))
}

/// A name on a network means one service: no other one has it there, and it
/// is no other service of the Project, which every member calls by its own
/// name. The networks of the Store are checked when a Revision is made
/// ([`crate::attachment::check_names`]).
fn clear_names(services: &BTreeMap<LogicalName, Service>, problems: &mut Problems<'_>) {
    let mut taken: BTreeMap<(&LogicalName, &LogicalName), &LogicalName> = BTreeMap::new();
    for (service, declared) in services {
        for (network, names) in declared.networks() {
            for name in names {
                let field = format!("services.{service}.networks.{network}");
                if name != service && services.contains_key(name) {
                    problems.invalid(&field, format!("{name} is another service of the Project"));
                }
                if let Some(other) = taken.insert((network, name), service) {
                    problems.invalid(&field, format!("service {other} has the name {name} there"));
                }
            }
        }
    }
}

/// The services' dependencies must have no cycle: no start order would do.
fn acyclic(services: &BTreeMap<LogicalName, Service>, problems: &mut Problems<'_>) {
    if let Some(cycle) = cycle(services) {
        let names: Vec<&str> = cycle.iter().map(|name| name.as_str()).collect();
        problems.invalid(
            format!("services.{}.depends_on", cycle[0]),
            format!("the dependencies form a cycle: {}", names.join(" -> ")),
        );
    }
}

/// A cycle of dependencies, from a service back to itself; each service is
/// visited once.
fn cycle(services: &BTreeMap<LogicalName, Service>) -> Option<Vec<&LogicalName>> {
    let mut done: BTreeSet<&LogicalName> = BTreeSet::new();
    for start in services.keys() {
        // The services from `start` down to the one looked at, each with the
        // dependencies still to follow.
        let mut path = Vec::new();
        let mut on_path = BTreeSet::new();
        let mut next = Some(start);
        loop {
            if let Some(name) = next.take().filter(|name| !done.contains(name)) {
                if !on_path.insert(name) {
                    let first = path.iter().position(|(other, _)| *other == name)?;
                    let cycle = path[first..].iter().map(|(name, _)| *name);
                    return Some(cycle.chain([name]).collect());
                }
                let targets = services.get(name).into_iter().flat_map(Service::depends_on);
                path.push((name, targets));
            }
            let Some((name, targets)) = path.last_mut() else {
                break;
            };
            next = targets.next();
            if next.is_none() {
                done.insert(name);
                on_path.remove(name);
                path.pop();
            }
        }
    }
    None
}

fn prepare(raw: document::Prepare, problems: &mut Problems<'_>) -> Option<PrepareStep> {
    let example = "command = [\"sh\", \"deploy/build.sh\"]";
    let command = problems
        .required("prepare", "command", raw.command, example)
        .and_then(|words| problems.value("prepare.command", Argv::new(words)));
    let outputs = problems.required("prepare", "outputs", raw.outputs, "outputs = [\"public\"]");
    if outputs.as_ref().is_some_and(Vec::is_empty) {
        problems.invalid("prepare.outputs", "declare at least one output");
    }
    let outputs = outputs.and_then(|outputs| {
        all(outputs.into_iter().enumerate().map(|(index, output)| {
            let field = format!("prepare.outputs[{index}]");
            let path = problems.value(&field, RelativePath::new(output))?;
            if path.as_str().starts_with('.') || path.as_str().starts_with("deploy/") {
                problems.invalid(field, "preparation cannot replace deployment inputs");
                return None;
            }
            Some(path)
        }))
    });
    let timeout = problems.keep(service::optional_duration(
        "prepare.timeout",
        raw.timeout.as_deref(),
        (Duration::from_secs(1), Duration::from_mins(10)),
    ));
    Some(PrepareStep {
        command: command?,
        outputs: outputs?,
        timeout: timeout?,
    })
}

#[allow(
    clippy::option_option,
    reason = "the outer level is a kept problem, the inner one a manifest without a backend"
)]
fn deployment(
    raw: BTreeMap<String, Option<toml::Table>>,
    text: &str,
    problems: &mut Problems<'_>,
) -> Option<Option<BackendDeployment>> {
    let mut found = None;
    for (key, table) in raw {
        let Ok(kind) = key.parse::<BackendKind>() else {
            problems.push(ManifestError::UnsupportedBackend(key));
            continue;
        };
        if found.is_some() {
            problems.invalid("deployments", "declare one deployment backend");
        }
        let section = problems.keep(
            toml::to_string(&table?).map_err(|error| ManifestError::Syntax(error.to_string())),
        )?;
        found = Some(BackendDeployment {
            kind,
            section,
            manifest: text.into(),
        });
    }
    Some(found)
}
