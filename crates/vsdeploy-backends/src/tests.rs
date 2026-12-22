use super::*;
use vsdeploy_backend::{BackendError, SnapshotFiles};
use vsdeploy_domain::manifest::ProjectManifest;

const MANIFEST: &str = include_str!("../../../examples/single/deploy/project.toml");
const CONTAINERFILE: &str = include_str!("../../../examples/single/deploy/Containerfile");

fn check(manifest: &str) -> Result<(), BackendError> {
    let definition = ProjectManifest::parse(manifest.as_bytes())
        .unwrap()
        .into_definition()
        .unwrap();
    let files = SnapshotFiles::from([("deploy/Containerfile", CONTAINERFILE.as_bytes())]);
    definitions(DEFAULT).check(&definition, &files)
}

#[test]
fn the_default_backend_checks_a_definition_with_its_own_section() {
    assert_eq!(check(MANIFEST), Ok(()));
    let section = format!("{MANIFEST}\n[deployments.{DEFAULT}]\nschema = 2\n");
    assert_eq!(check(&section), Ok(()));
    let error = check(&format!("{section}surprise = true\n")).unwrap_err();
    assert!(matches!(error, BackendError::Refused { .. }), "{error:?}");
    assert!(error.to_string().contains("surprise"), "{error}");
}
