//! Conversion of the TOML document into validated manifest types.
use super::{
    Artifact, ArtifactSource, BackendDeployment, BackendKind, BuildContext, BuildSpec, ConfigSpec,
    CpuLimit, ImageReference, Management, ManifestError, MemoryLimit, PrepareStep, ProjectManifest,
    ProjectSections, PullPolicy, ResourceSpec, SCHEMA, Service, SourcePattern, SourcePatterns,
    Storage, document, invalid, service, value,
};
use crate::value::{Argv, ConfigName, LogicalName, ProjectName, RelativePath, Version};
use std::{collections::BTreeMap, time::Duration};

pub(super) fn manifest(
    document: document::Document,
    text: &str,
) -> Result<ProjectManifest, ManifestError> {
    if document.schema != SCHEMA {
        return Err(ManifestError::Schema);
    }
    if document.management.is_some() {
        return Err(ManifestError::ManagedResources {
            field: "management".to_owned(),
        });
    }
    let name = value("project.name", ProjectName::new(document.project.name))?;
    let version = document
        .project
        .version
        .map(|text| value("project.version", Version::new(text)))
        .transpose()?;
    let sections = ProjectSections {
        name,
        sources: sources(document.sources)?,
        artifacts: named("artifacts", document.artifacts, artifact)?,
        services: services(document.services)?,
        configs: configs(document.configs)?,
        resources: resources(document.resources)?,
        prepare: document.prepare.map(prepare).transpose()?,
        checks: document
            .checks
            .into_iter()
            .enumerate()
            .map(|(index, check)| service::check(index, check))
            .collect::<Result<_, _>>()?,
    };
    relations(&sections)?;
    Ok(ProjectManifest {
        sections,
        version,
        deployment: deployment(document.deployments, text)?,
        bytes: Vec::new(),
    })
}

fn named<T, U>(
    section: &str,
    entries: BTreeMap<String, T>,
    convert: impl Fn(&str, T) -> Result<U, ManifestError>,
) -> Result<BTreeMap<LogicalName, U>, ManifestError> {
    entries
        .into_iter()
        .map(|(key, entry)| {
            let field = format!("{section}.{key}");
            let name = value(&field, LogicalName::new(key))?;
            Ok((name, convert(&field, entry)?))
        })
        .collect()
}

fn sources(raw: document::Sources) -> Result<SourcePatterns, ManifestError> {
    if raw.include.is_empty() {
        return Err(invalid("sources.include", "declare at least one pattern"));
    }
    let patterns = |field: &str, values: Vec<String>| {
        values
            .iter()
            .map(|pattern| value(field, SourcePattern::new(pattern)))
            .collect::<Result<Vec<_>, _>>()
    };
    Ok(SourcePatterns::new(
        patterns("sources.include", raw.include)?,
        patterns("sources.exclude", raw.exclude)?,
        patterns("sources.allow", raw.allow)?,
    ))
}

fn artifact(field: &str, raw: document::Artifact) -> Result<Artifact, ManifestError> {
    if raw.kind != "oci-image" {
        return Err(invalid(format!("{field}.kind"), "expected \"oci-image\""));
    }
    let build = match (raw.build, raw.image) {
        (Some(build), None) => build,
        (None, Some(image)) => {
            let reference = ImageReference::new(image)
                .map_err(|error| invalid(format!("{field}.image"), error.rule()))?;
            return Ok(Artifact {
                source: ArtifactSource::Image(reference),
            });
        }
        (Some(_), Some(_)) | (None, None) => {
            return Err(invalid(
                field,
                "declare exactly one of build (from the sources) or image (a registry image)",
            ));
        }
    };
    let context = match build.context.as_deref() {
        None | Some(".") => BuildContext::ProjectRoot,
        Some(path) => BuildContext::Directory(value(
            format!("{field}.build.context"),
            RelativePath::new(path),
        )?),
    };
    let file = build.file.as_deref().unwrap_or("deploy/Containerfile");
    let pull = match build.pull.as_str() {
        "pinned" => PullPolicy::Pinned,
        "refresh" => PullPolicy::Refresh,
        _ => {
            return Err(invalid(
                format!("{field}.build.pull"),
                "expected pinned or refresh",
            ));
        }
    };
    let spec = BuildSpec {
        context,
        file: value(format!("{field}.build.file"), RelativePath::new(file))?,
        pull,
        memory: value(
            format!("{field}.build.memory"),
            MemoryLimit::new(&build.memory),
        )?,
        cpus: value(format!("{field}.build.cpus"), CpuLimit::new(build.cpus))?,
        timeout: service::optional_duration(
            &format!("{field}.build.timeout"),
            build.timeout.as_deref(),
            (Duration::from_secs(1), Duration::from_hours(1)),
        )?,
    };
    Ok(Artifact {
        source: ArtifactSource::Build(spec),
    })
}

fn services(
    raw: BTreeMap<String, document::Service>,
) -> Result<BTreeMap<LogicalName, Service>, ManifestError> {
    named("services", raw, service::service)
}

fn configs(
    raw: BTreeMap<String, document::Config>,
) -> Result<BTreeMap<ConfigName, ConfigSpec>, ManifestError> {
    raw.into_iter()
        .map(|(key, config)| {
            let field = format!("configs.{key}");
            let name = value(&field, ConfigName::new(key))?;
            let spec = ConfigSpec {
                example: value(
                    format!("{field}.example"),
                    RelativePath::new(config.example),
                )?,
                required: config.required.unwrap_or(true),
                secret_hint: config.secret.unwrap_or(false),
            };
            Ok((name, spec))
        })
        .collect()
}

fn resources(
    raw: BTreeMap<String, document::Resource>,
) -> Result<BTreeMap<LogicalName, ResourceSpec>, ManifestError> {
    named("resources", raw, |field, resource| {
        if resource.management.is_some() {
            return Err(ManifestError::ManagedResources {
                field: format!("{field}.management"),
            });
        }
        if resource.storage.kind != "volume" {
            return Err(invalid(
                format!("{field}.storage.type"),
                "only \"volume\" is supported",
            ));
        }
        Ok(ResourceSpec::new(Storage::Volume, Management::Unmanaged))
    })
}

/// Rules across sections: every name a service or check uses is declared, and
/// the services' dependencies are acyclic.
fn relations(sections: &ProjectSections) -> Result<(), ManifestError> {
    for (name, service) in &sections.services {
        let field = format!("services.{name}");
        if !sections.artifacts.contains_key(service.artifact()) {
            return Err(invalid(format!("{field}.artifact"), "no such artifact"));
        }
        let configs = service.env_file().iter().chain(service.configs().keys());
        if let Some(config) = configs
            .into_iter()
            .find(|c| !sections.configs.contains_key(*c))
        {
            return Err(invalid(field, format!("{config} is not a declared config")));
        }
        if let Some(volume) = service
            .volumes()
            .keys()
            .find(|v| !sections.resources.contains_key(*v))
        {
            return Err(invalid(
                field,
                format!("{volume} is not a declared resource"),
            ));
        }
        dependencies(&sections.services, name, service)?;
    }
    if let Some((index, check)) = sections
        .checks
        .iter()
        .enumerate()
        .find(|(_, check)| !sections.services.contains_key(check.service()))
    {
        return Err(invalid(
            format!("checks[{index}].service"),
            format!("{} is not a declared service", check.service()),
        ));
    }
    Ok(())
}

fn dependencies(
    services: &BTreeMap<LogicalName, Service>,
    name: &LogicalName,
    service: &Service,
) -> Result<(), ManifestError> {
    let field = format!("services.{name}.depends_on");
    for target in service.depends_on() {
        if !services.contains_key(target) {
            return Err(invalid(
                field,
                format!("{target} is not a declared service"),
            ));
        }
    }
    let mut pending: Vec<&LogicalName> = service.depends_on().iter().collect();
    let mut seen = Vec::new();
    while let Some(next) = pending.pop() {
        if next == name {
            return Err(invalid(field, "the dependencies form a cycle"));
        }
        if !seen.contains(&next) {
            seen.push(next);
            pending.extend(services.get(next).into_iter().flat_map(Service::depends_on));
        }
    }
    Ok(())
}

fn prepare(raw: document::Prepare) -> Result<PrepareStep, ManifestError> {
    let command = value("prepare.command", Argv::new(raw.command))?;
    if raw.outputs.is_empty() {
        return Err(invalid("prepare.outputs", "declare at least one output"));
    }
    let outputs = raw
        .outputs
        .into_iter()
        .map(|output| {
            let path = value("prepare.outputs", RelativePath::new(output))?;
            if path.as_str().starts_with('.') || path.as_str().starts_with("deploy/") {
                return Err(invalid(
                    "prepare.outputs",
                    "preparation cannot replace deployment inputs",
                ));
            }
            Ok(path)
        })
        .collect::<Result<_, _>>()?;
    Ok(PrepareStep {
        command,
        outputs,
        timeout: service::optional_duration(
            "prepare.timeout",
            raw.timeout.as_deref(),
            (Duration::from_secs(1), Duration::from_mins(10)),
        )?,
    })
}

fn deployment(
    raw: BTreeMap<String, toml::Table>,
    text: &str,
) -> Result<Option<BackendDeployment>, ManifestError> {
    let mut found = None;
    for (key, table) in raw {
        let kind = BackendKind::from_key(&key).ok_or(ManifestError::UnsupportedBackend(key))?;
        if found.is_some() {
            return Err(invalid("deployments", "declare one deployment backend"));
        }
        let section =
            toml::to_string(&table).map_err(|error| ManifestError::Syntax(error.to_string()))?;
        found = Some(BackendDeployment {
            kind,
            section,
            manifest: text.into(),
        });
    }
    Ok(found)
}
