use super::*;
use crate::document::ExtraKey;
use std::collections::BTreeMap;
use vsdeploy_domain::{LogicalName, manifest::ProjectManifest};

const BASE: &str = r#"schema = 4

[project]
name = "fixture"
version = "1.0.0"

[sources]
include = ["deploy/**"]

[artifacts.app]
kind = "oci-image"

[artifacts.app.build]
pull = "pinned"
memory = "512m"
cpus = 1

[services.app]
artifact = "app"
limits = { memory = "128m" }

[deployments.podman-quadlet]
schema = 2
services.app.container = { ShmSize = "256m", RunInit = "true" }
"#;

fn parse(text: &str) -> Result<PodmanQuadletDeployment, DeploymentError> {
    let manifest = ProjectManifest::parse(text.as_bytes()).unwrap();
    PodmanQuadletDeployment::parse(manifest.deployment(), manifest.sections())
}

fn field(result: Result<PodmanQuadletDeployment, DeploymentError>) -> String {
    match result {
        Err(DeploymentError::Invalid { field, .. }) => field,
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn extra_keys_of_the_allowlist_are_kept_per_service() {
    let parsed = parse(BASE).unwrap();
    let app = LogicalName::new("app").unwrap();
    let keys: Vec<_> = parsed.extras(&app).collect();
    assert_eq!(
        keys,
        [(ExtraKey::ShmSize, "256m"), (ExtraKey::RunInit, "true")]
    );
    let empty = BASE.replace(
        "services.app.container = { ShmSize = \"256m\", RunInit = \"true\" }\n",
        "",
    );
    assert_eq!(parse(&empty).unwrap(), PodmanQuadletDeployment::default());
    let without = BASE.replace("\n[deployments.podman-quadlet]\nschema = 2\n", "\n");
    let without = without.replace(
        "services.app.container = { ShmSize = \"256m\", RunInit = \"true\" }\n",
        "",
    );
    assert_eq!(parse(&without).unwrap(), PodmanQuadletDeployment::default());
}

#[test]
fn keys_outside_the_allowlist_and_unknown_services_are_refused() {
    for (old, new, expected) in [
        (
            "ShmSize = \"256m\"",
            "Volume = \"/:/host\"",
            "services.app.container.Volume",
        ),
        (
            "ShmSize = \"256m\"",
            "PodmanArgs = \"--privileged\"",
            "services.app.container.PodmanArgs",
        ),
        (
            "ShmSize = \"256m\"",
            "ShmSize = \"a\\nb\"",
            "services.app.container.ShmSize",
        ),
        (
            "services.app.container",
            "services.db.container",
            "services.db",
        ),
    ] {
        assert_eq!(field(parse(&BASE.replace(old, new))), expected, "{new}");
    }
    assert_eq!(
        parse(&BASE.replace("schema = 2", "schema = 1")).unwrap_err(),
        DeploymentError::Schema
    );
    assert!(matches!(
        parse(&BASE.replace("schema = 2", "schema = 2\nquadlet_directory = \"deploy\"")),
        Err(DeploymentError::Syntax(_))
    ));
    assert_eq!(
        parse(&format!(
            "{BASE}[deployments.podman-quadlet.management]\nuser = \"1\"\n"
        ))
        .unwrap_err(),
        DeploymentError::ManagedResources
    );
}

const RECIPE: &str = "deploy/Containerfile";
const PINNED_RECIPE: &str = "FROM registry.example/python@sha256:1111111111111111111111111111111111111111111111111111111111111111\nCOPY . /app\n";

fn files<'a>(entries: &[(&'a str, &'a str)]) -> BTreeMap<&'a str, &'a [u8]> {
    entries
        .iter()
        .map(|(path, text)| (*path, text.as_bytes()))
        .collect()
}

#[test]
fn the_port_checks_a_definition_with_its_section_and_recipes() {
    let definition = ProjectManifest::parse(BASE.as_bytes())
        .unwrap()
        .into_definition()
        .unwrap();
    PodmanQuadlet
        .check(&definition, &files(&[(RECIPE, PINNED_RECIPE)]))
        .unwrap();
    for broken in [
        files(&[]),
        files(&[(RECIPE, "FROM registry.example/python:3\n")]),
    ] {
        assert!(matches!(
            PodmanQuadlet.check(&definition, &broken),
            Err(BackendError::Refused { .. })
        ));
    }
}

/// A syntax error of the backend section names the file, line, column and
/// field of the manifest as written, as the manifest's own errors do, not
/// a place in a text rebuilt from it.
#[test]
fn a_backend_section_error_points_into_the_manifest() {
    let text = BASE.replace("schema = 2", "schema = 2\nquadlet_directory = \"deploy\"");
    let Err(DeploymentError::Syntax(message)) = parse(&text) else {
        panic!("a syntax error");
    };
    assert!(
        message.starts_with(
            "deploy/project.toml:24:1: deployments.podman-quadlet.quadlet_directory: unknown field `quadlet_directory`"
        ),
        "{message}"
    );
    let text = BASE.replace("RunInit = \"true\"", "RunInit = true");
    let Err(DeploymentError::Syntax(message)) = parse(&text) else {
        panic!("a syntax error");
    };
    assert!(message.starts_with("deploy/project.toml:24:"), "{message}");
    assert!(
        message.contains("deployments.podman-quadlet.services.app.container.RunInit"),
        "{message}"
    );
}

/// The section alone, as `vsd` checks it when it reads an incomplete
/// manifest: the refusal has the parser's words.
#[test]
fn a_section_is_checked_without_a_complete_definition() {
    let incomplete = BASE.replace("version = \"1.0.0\"\n", "");
    let section = |text: &str| {
        let manifest = ProjectManifest::parse(text.as_bytes()).unwrap();
        assert!(manifest.version().is_none());
        PodmanQuadlet.check_section(manifest.deployment(), manifest.sections())
    };
    assert_eq!(section(&incomplete), Ok(()));
    let without = &incomplete[..incomplete.find("[deployments").unwrap()];
    assert_eq!(section(without), Ok(()));
    let unknown = incomplete.replace("schema = 2", "schema = 2\nsurprise = true");
    let error = section(&unknown).unwrap_err();
    let expected = parse(&unknown).unwrap_err().to_string();
    assert!(
        expected.starts_with("invalid deployments.podman-quadlet section: deploy/project.toml:"),
        "{expected}"
    );
    assert_eq!(error, BackendError::Refused { reason: expected });
}
