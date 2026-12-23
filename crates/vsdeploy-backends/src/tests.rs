use super::*;
use vsdeploy_domain::manifest::ProjectManifest;

const MANIFEST: &str = include_str!("../../../examples/single/deploy/project.toml");
const CONTAINERFILE: &str = include_str!("../../../examples/single/deploy/Containerfile");

fn check(checks: &dyn Definitions, manifest: &str) -> Result<(), BackendError> {
    let definition = ProjectManifest::parse(manifest.as_bytes())
        .unwrap()
        .into_definition()
        .unwrap();
    let files = SnapshotFiles::from([("deploy/Containerfile", CONTAINERFILE.as_bytes())]);
    checks.check(&definition, &files)
}

#[test]
fn the_default_backend_checks_a_definition_with_its_own_section() {
    assert_eq!(check(definitions(DEFAULT), MANIFEST), Ok(()));
    let section = format!("{MANIFEST}\n[deployments.{DEFAULT}]\nschema = 2\n");
    assert_eq!(check(definitions(DEFAULT), &section), Ok(()));
    let error = check(definitions(DEFAULT), &format!("{section}surprise = true\n")).unwrap_err();
    assert!(matches!(error, BackendError::Refused { .. }), "{error:?}");
    assert!(error.to_string().contains("surprise"), "{error}");
}

/// `vsd project check` refuses what the default backend would refuse also
/// when the manifest names no backend.
#[test]
fn a_manifest_without_a_section_is_checked_by_the_default_backend() {
    let pinned = MANIFEST.replace("pull = \"refresh\"", "pull = \"pinned\"");
    assert_ne!(pinned, MANIFEST);
    assert!(!pinned.contains("[deployments"));
    assert_eq!(check(manifest_definitions(), MANIFEST), Ok(()));
    let error = check(manifest_definitions(), &pinned).unwrap_err();
    assert!(
        error.to_string().contains("deploy/Containerfile"),
        "{error}"
    );
    assert_eq!(check(definitions(DEFAULT), &pinned), Err(error));
}
