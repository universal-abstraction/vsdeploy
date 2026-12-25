//! Rules a manifest must keep to be published, checked by `vsd project check`
//! and by the server's intake, and never when a Release is read back: the
//! parser accepts whatever an earlier vsd published, so a rule added here
//! does not make a stored Release unreadable.
use super::{
    ArtifactSource, BuildContext, CpuLimit, ManifestProblem, MemoryLimit, PrepareStep,
    ProjectDefinition, ProjectManifest, ProjectSections, problems::Problems,
};

/// The least memory a build or a service can be given, a rule of vsd: less
/// is a slip of the unit.
const MEMORY_MIN: u64 = 6 * 1024 * 1024;
/// The least CPU share, one percent: a backend may count in whole percents.
const CPUS_MIN: f64 = 0.01;

impl ProjectManifest {
    /// Why this manifest cannot be published. `holds` says whether the
    /// sources have a file under a directory.
    pub fn refusals(&self, holds: &dyn Fn(&str) -> bool) -> Vec<ManifestProblem> {
        refusals(&self.sections, &self.bytes, holds)
    }
}
impl ProjectDefinition {
    /// [`ProjectManifest::refusals`] of a complete definition.
    pub fn refusals(&self, holds: &dyn Fn(&str) -> bool) -> Vec<ManifestProblem> {
        refusals(&self.sections, &self.bytes, holds)
    }
}

fn refusals(
    sections: &ProjectSections,
    manifest: &[u8],
    holds: &dyn Fn(&str) -> bool,
) -> Vec<ManifestProblem> {
    let text = String::from_utf8_lossy(manifest);
    let mut problems = Problems::new(&text);
    for (name, artifact) in &sections.artifacts {
        let field = format!("artifacts.{name}");
        match &artifact.source {
            ArtifactSource::Image(image) => {
                if let Err(rule) = image.check_names() {
                    problems.invalid(format!("{field}.image"), rule);
                }
            }
            ArtifactSource::Build(build) => {
                let field = format!("{field}.build");
                if let BuildContext::Directory(context) = &build.context
                    && !holds(context.as_str())
                {
                    problems.invalid(
                        format!("{field}.context"),
                        format!(
                            "no selected source is under {context}/; add \"{context}/**\" to [sources].include or correct the path"
                        ),
                    );
                }
                memory(&field, &build.memory, &mut problems);
                cpus(&field, build.cpus, &mut problems);
            }
        }
    }
    for (name, service) in &sections.services {
        if service.expects_network() {
            problems.invalid(
                format!("services.{name}.expects_network"),
                "name the network the service needs instead: networks = [\"NETWORK\"], or \
                 networks = { NETWORK = [\"NAME\"] } with the name others call the service there",
            );
        }
        let field = format!("services.{name}.limits");
        memory(&field, service.limits().memory(), &mut problems);
        if let Some(limit) = service.limits().cpus() {
            cpus(&field, limit, &mut problems);
        }
        for (path, size) in service.tmpfs() {
            if size.bytes().is_none() {
                problems.invalid(format!("services.{name}.tmpfs.{path}"), TOO_LARGE);
            }
        }
    }
    let outputs = sections.prepare.iter().flat_map(PrepareStep::outputs);
    for (index, _) in outputs
        .enumerate()
        .filter(|(_, output)| output.as_str() == "deploy")
    {
        problems.invalid(
            format!("prepare.outputs[{index}]"),
            "preparation cannot replace deployment inputs",
        );
    }
    problems.found()
}

const TOO_LARGE: &str = "more memory than any host has";

fn memory(field: &str, limit: &MemoryLimit, problems: &mut Problems<'_>) {
    let field = format!("{field}.memory");
    match limit.bytes() {
        None => problems.invalid(field, TOO_LARGE),
        Some(bytes) if bytes < MEMORY_MIN => {
            problems.invalid(field, "expected at least 6m");
        }
        Some(_) => {}
    }
}

fn cpus(field: &str, limit: CpuLimit, problems: &mut Problems<'_>) {
    if limit.get() < CPUS_MIN {
        problems.invalid(format!("{field}.cpus"), "expected at least 0.01");
    }
}
