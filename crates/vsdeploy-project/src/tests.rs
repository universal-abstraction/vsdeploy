use crate::{self as project, ConfigurationStatus, InitializationStatus, SourceOptions, Template};
use std::path::Path;
use vsdeploy_domain::manifest::BackendKind;

mod publication;

/// The checks `vsd` passes.
pub(crate) fn checks() -> project::Checks {
    vsdeploy_backends::manifest_definitions()
}
fn git(root: &Path, args: &[&str]) {
    assert!(
        crate::capture::git::git_in(root)
            .args(args)
            .output()
            .unwrap()
            .status
            .success()
    );
}
fn commit(root: &Path) {
    git(root, &["add", "."]);
    git(
        root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "test sources",
        ],
    );
}
async fn application(root: &Path, state: bool) -> crate::ProjectId {
    project::scaffold(
        root.to_path_buf(),
        Template::named(if state { "web-sqlite" } else { "single" }).unwrap(),
        BackendKind::PodmanQuadlet,
        checks(),
    )
    .await
    .unwrap()
    .project_id
}
#[tokio::test]
async fn minimal_initialization_preserves_existing_files_and_identity() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("app.py"), "existing").unwrap();
    let first = project::init(root.path().into(), Some("existing-app".into()), checks())
        .await
        .unwrap();
    assert_eq!(first.configuration.status, ConfigurationStatus::Incomplete);
    assert_eq!(
        std::fs::read(root.path().join("deploy/.project-id")).unwrap(),
        format!("{}\n", first.project_id).as_bytes()
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("app.py")).unwrap(),
        "existing"
    );
    assert!(!root.path().join(".git").exists());
    assert!(!root.path().join(".vsd").exists());
    assert!(!root.path().join("config").exists());
    let bytes = std::fs::read(root.path().join("deploy/project.toml")).unwrap();
    let second = project::init(root.path().into(), None, checks())
        .await
        .unwrap();
    assert_eq!(first.project_id, second.project_id);
    assert_eq!(second.status, InitializationStatus::AlreadyInitialized);
    assert_eq!(
        bytes,
        std::fs::read(root.path().join("deploy/project.toml")).unwrap()
    );
    assert!(
        project::init(root.path().into(), Some("renamed".into()), checks())
            .await
            .is_err()
    );
    assert!(
        project::bundle(root.path().into(), SourceOptions::default(), checks())
            .await
            .is_err()
    );
    let inspected = project::inspect(root.path().into(), SourceOptions::default(), checks())
        .await
        .unwrap();
    let files: Vec<_> = inspected.files.iter().map(AsRef::as_ref).collect();
    assert_eq!(files, ["deploy/.project-id", "deploy/project.toml"]);
}
#[tokio::test]
async fn partial_initialization_reuses_identity_and_never_adopts_manifest_only() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("deploy")).unwrap();
    let id = crate::ProjectId::generate();
    std::fs::write(root.path().join("deploy/.project-id"), format!("{id}\n")).unwrap();
    let result = project::init(root.path().into(), Some("partial".into()), checks())
        .await
        .unwrap();
    assert_eq!(result.project_id, id);
    assert_eq!(result.status, InitializationStatus::CompletedPartial);
    std::fs::remove_file(root.path().join("deploy/.project-id")).unwrap();
    assert!(
        project::init(root.path().into(), None, checks())
            .await
            .is_err()
    );
    assert!(!root.path().join("deploy/.project-id").exists());
}
#[tokio::test]
async fn invalid_identity_and_symlinks_are_never_replaced() {
    for bytes in [
        b"bad\n".as_slice(),
        b"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\n",
        b"00000000000000000000000000000000",
        b"00000000000000000000000000000000\n\n",
        b"00000000000000000000000000000001\n",
        b"00000000-0000-0000-0000-000000000001",
    ] {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("deploy")).unwrap();
        std::fs::write(root.path().join("deploy/.project-id"), bytes).unwrap();
        assert!(
            project::init(root.path().into(), None, checks())
                .await
                .is_err()
        );
        assert_eq!(
            std::fs::read(root.path().join("deploy/.project-id")).unwrap(),
            bytes
        );
    }
    let root = tempfile::tempdir().unwrap();
    let external = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(external.path(), root.path().join("deploy")).unwrap();
    assert!(
        project::init(root.path().into(), None, checks())
            .await
            .is_err()
    );
    assert_eq!(std::fs::read_dir(external.path()).unwrap().count(), 0);
}
#[tokio::test]
async fn concurrent_initialization_publishes_one_complete_identity() {
    let root = tempfile::tempdir().unwrap();
    let mut tasks = Vec::new();
    for _ in 0..12 {
        let root = root.path().to_path_buf();
        tasks.push(tokio::spawn(async move {
            project::init(root, Some("concurrent".into()), checks()).await
        }));
    }
    let mut ids = std::collections::BTreeSet::new();
    for task in tasks {
        ids.insert(task.await.unwrap().unwrap().project_id.to_string());
    }
    assert_eq!(ids.len(), 1);
    let discovered = project::discover(root.path(), true, checks()).unwrap();
    assert!(ids.contains(&discovered.project_id.to_string()));
}
#[tokio::test]
async fn discovery_obeys_nearest_candidates_and_explicit_nested_roots_without_git() {
    let root = tempfile::tempdir().unwrap();
    let outer = project::init(root.path().into(), Some("outer".into()), checks())
        .await
        .unwrap();
    let nested = root.path().join("apps/nested");
    std::fs::create_dir_all(&nested).unwrap();
    assert_eq!(
        project::discover(&nested, false, checks())
            .unwrap()
            .project_id,
        outer.project_id
    );
    assert!(project::discover(&nested, true, checks()).is_err());
    std::fs::create_dir(nested.join("deploy")).unwrap();
    std::fs::write(
        nested.join("deploy/.project-id"),
        format!("{}\n", crate::ProjectId::generate()),
    )
    .unwrap();
    assert!(matches!(
        project::discover(&nested, false, checks()),
        Err(crate::ProjectError::Discovery(
            project::DiscoveryError::Partial(_)
        ))
    ));
    let inner = project::init(nested.clone(), Some("inner".into()), checks())
        .await
        .unwrap();
    assert_ne!(inner.project_id, outer.project_id);
    assert_eq!(
        project::discover(&nested, false, checks())
            .unwrap()
            .project_id,
        inner.project_id
    );
    std::fs::remove_dir_all(nested.join("deploy")).unwrap();
    std::os::unix::fs::symlink("/nonexistent", nested.join("deploy")).unwrap();
    assert!(matches!(
        project::discover(&nested, false, checks()),
        Err(crate::ProjectError::Discovery(
            project::DiscoveryError::Unsafe(_)
        ))
    ));
}
#[tokio::test]
async fn scaffolding_requires_an_absent_destination_and_is_complete_without_git() {
    let parent = tempfile::tempdir().unwrap();
    for state in [false, true] {
        let root = parent.path().join(if state { "managed" } else { "single" });
        let id = application(&root, state).await;
        let view = project::inspect(root.clone(), SourceOptions::default(), checks())
            .await
            .unwrap();
        assert_eq!(view.project_id, id);
        assert_eq!(view.configuration.status, ConfigurationStatus::Configured);
        assert!(
            project::scaffold(
                root.clone(),
                Template::named("single").unwrap(),
                BackendKind::PodmanQuadlet,
                checks()
            )
            .await
            .is_err()
        );
        assert!(!root.join(".git").exists());
        assert!(!root.join(".vsd").exists());
        assert!(root.join("deploy/Containerfile").is_file());
        assert!(
            project::bundle(root, SourceOptions::default(), checks())
                .await
                .is_ok()
        );
    }
}
#[tokio::test]
async fn directory_default_includes_selected_untracked_changes_and_git_selection_is_immutable() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("app");
    let id = application(&root, false).await;
    let first = project::bundle(root.clone(), SourceOptions::default(), checks())
        .await
        .unwrap();
    let again = project::bundle(root.clone(), SourceOptions::default(), checks())
        .await
        .unwrap();
    assert_eq!(first.digest, again.digest);
    git(&root, &["init", "-q"]);
    commit(&root);
    let selected = project::bundle(
        root.clone(),
        SourceOptions {
            revision: Some("HEAD".into()),
        },
        checks(),
    )
    .await
    .unwrap();
    std::fs::write(root.join("app.py"), "selected current bytes").unwrap();
    let changed = project::bundle(root.clone(), SourceOptions::default(), checks())
        .await
        .unwrap();
    assert_ne!(first.digest, changed.digest);
    let historical = project::bundle(
        root.clone(),
        SourceOptions {
            revision: Some("HEAD".into()),
        },
        checks(),
    )
    .await
    .unwrap();
    assert_eq!(selected.digest, historical.digest);
    assert_eq!(historical.project.project_id(), id);
    std::fs::write(
        root.join("deploy/.project-id"),
        format!("{}\n", crate::ProjectId::generate()),
    )
    .unwrap();
    assert_eq!(
        project::bundle(
            root,
            SourceOptions {
                revision: Some("HEAD".into())
            },
            checks()
        )
        .await
        .unwrap()
        .project
        .project_id(),
        id
    );
}
#[tokio::test]
async fn nested_git_selection_uses_the_project_root_in_one_tree() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("apps/one");
    std::fs::create_dir_all(root.parent().unwrap()).unwrap();
    let id = application(&root, false).await;
    git(parent.path(), &["init", "-q"]);
    commit(parent.path());
    let bundle = project::bundle(
        root,
        SourceOptions {
            revision: Some("HEAD".into()),
        },
        checks(),
    )
    .await
    .unwrap();
    assert_eq!(bundle.project.project_id(), id);
    assert!(
        !bundle
            .inventory
            .files()
            .keys()
            .any(|path| path.as_str().starts_with("apps/"))
    );
}
#[tokio::test]
async fn selected_links_private_state_and_excluded_required_inputs_refuse_publication() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("app");
    application(&root, false).await;
    let document = root.join("deploy/project.toml");
    let original = std::fs::read_to_string(&document).unwrap();
    std::fs::write(
        &document,
        original.replace("include = [", "include = [\"config/**\", "),
    )
    .unwrap();
    std::fs::write(root.join("config/private.pem"), "private").unwrap();
    assert!(
        project::bundle(root.clone(), SourceOptions::default(), checks())
            .await
            .is_err()
    );
    std::fs::remove_file(root.join("config/private.pem")).unwrap();
    std::os::unix::fs::symlink("/etc/passwd", root.join("config/link")).unwrap();
    assert!(
        project::bundle(root.clone(), SourceOptions::default(), checks())
            .await
            .is_err()
    );
    std::fs::remove_file(root.join("config/link")).unwrap();
    std::fs::write(
        &document,
        original.replace("exclude = []", "exclude = [\"deploy/.project-id\"]"),
    )
    .unwrap();
    assert!(
        project::bundle(root.clone(), SourceOptions::default(), checks())
            .await
            .is_err()
    );
    std::fs::write(
        &document,
        original.replace("include = [", "include = [\".vsd/**\", "),
    )
    .unwrap();
    std::fs::create_dir(root.join(".vsd")).unwrap();
    std::fs::write(
        root.join(".vsd/local.toml"),
        "private working-copy settings",
    )
    .unwrap();
    assert!(
        project::bundle(root, SourceOptions::default(), checks())
            .await
            .is_err()
    );
}
#[tokio::test]
async fn preparation_runs_only_when_bundling_and_does_not_modify_sources() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("app");
    application(&root, false).await;
    let document = root.join("deploy/project.toml");
    let mut text = std::fs::read_to_string(&document).unwrap();
    text.push_str("\n[prepare]\ncommand=[\"/bin/sh\",\"-c\",\"printf public > \\\"$VSDEPLOY_OUTPUT/generated.txt\\\"\"]\noutputs=[\"generated.txt\"]\n");
    std::fs::write(&document, &text).unwrap();
    let view = project::inspect(root.clone(), SourceOptions::default(), checks())
        .await
        .unwrap();
    assert!(
        !view
            .files
            .iter()
            .any(|path| path.as_str() == "generated.txt")
    );
    let bundle = project::bundle(root.clone(), SourceOptions::default(), checks())
        .await
        .unwrap();
    assert!(bundle.inventory.files().contains_key("generated.txt"));
    assert!(!root.join("generated.txt").exists());
    std::fs::write(&document, text.replace("generated.txt", "app.py")).unwrap();
    assert!(
        project::bundle(root, SourceOptions::default(), checks())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn required_preparation_outputs_are_validated_after_capture_without_running_on_inspection() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("app");
    application(&root, false).await;
    let path = root.join("deploy/project.toml");
    let mut text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("config/settings.json.example", "config/generated.json");
    text.push_str("\n[prepare]\ncommand=[\"/bin/sh\",\"-c\",\"mkdir -p \\\"$VSDEPLOY_OUTPUT/config\\\"; printf '{}' > \\\"$VSDEPLOY_OUTPUT/config/generated.json\\\"\"]\noutputs=[\"config/generated.json\"]\n");
    std::fs::write(path, text).unwrap();
    let inspection = project::inspect(root.clone(), SourceOptions::default(), checks())
        .await
        .unwrap();
    assert_eq!(
        inspection.configuration.status,
        ConfigurationStatus::Configured
    );
    assert!(
        !inspection
            .files
            .iter()
            .any(|path| path.as_str() == "config/generated.json")
    );
    let bundle = project::bundle(root.clone(), SourceOptions::default(), checks())
        .await
        .unwrap();
    assert!(
        bundle
            .inventory
            .files()
            .contains_key("config/generated.json")
    );
    assert!(!root.join("config/generated.json").exists());
}
/// One case of `fixtures/project-schema-4.json`.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestCase {
    name: String,
    base: Option<String>,
    document: Option<String>,
    status: String,
    #[serde(default)]
    replace: Vec<(String, String)>,
    append: Option<String>,
}
impl ManifestCase {
    fn text(&self) -> String {
        let mut text = match (&self.document, self.base.as_deref()) {
            (Some(document), None) => document.clone(),
            (None, Some("single")) => {
                include_str!("../../../examples/single/deploy/project.toml").into()
            }
            (None, Some("web-sqlite")) => {
                include_str!("../../../examples/web-sqlite/deploy/project.toml").into()
            }
            _ => panic!(
                "fixture {} needs either a document or a known base",
                self.name
            ),
        };
        for (old, new) in &self.replace {
            assert!(text.contains(old), "fixture {}: {old}", self.name);
            text = text.replace(old, new);
        }
        text.push_str(self.append.as_deref().unwrap_or_default());
        text
    }
}

#[test]
fn shared_schema_four_authoring_reports() {
    let cases: Vec<ManifestCase> =
        serde_json::from_str(include_str!("../../../fixtures/project-schema-4.json")).unwrap();
    for case in cases {
        let status = match project::Authoring::parse(case.text().as_bytes(), checks()) {
            Ok(project) => match project.report().status {
                ConfigurationStatus::Configured => "configured",
                ConfigurationStatus::Incomplete => "incomplete",
                ConfigurationStatus::Invalid => "invalid",
            },
            Err(_) => "invalid",
        };
        assert_eq!(status, case.status, "fixture {}", case.name);
    }
}
#[tokio::test]
async fn every_template_scaffolds_a_configured_project_that_bundles() {
    for template in project::TEMPLATES {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join(template.name());
        let created = project::scaffold(
            root.clone(),
            *template,
            BackendKind::PodmanQuadlet,
            checks(),
        )
        .await
        .unwrap();
        let name = template.name();
        assert_eq!(
            created.configuration.status,
            ConfigurationStatus::Configured,
            "{name}"
        );
        assert!(
            created.configuration.advice.is_empty(),
            "{name}: {:?}",
            created.configuration.advice
        );
        let inspected = project::inspect(root.clone(), SourceOptions::default(), checks())
            .await
            .unwrap();
        assert_eq!(
            inspected.configuration.status,
            ConfigurationStatus::Configured,
            "{name}"
        );
        assert!(root.join("README.md").is_file(), "{name}");
        assert!(
            inspected
                .files
                .iter()
                .all(|file| file.as_ref() != "README.md"),
            "{name}: the README stays out of the sources"
        );
        project::bundle(root, SourceOptions::default(), checks())
            .await
            .unwrap_or_else(|error| panic!("{name}: {error}"));
    }
}
#[test]
fn every_example_is_a_template_with_all_its_files() {
    let examples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut directories: Vec<String> = std::fs::read_dir(&examples)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    directories.sort();
    let mut names: Vec<String> = project::TEMPLATES
        .iter()
        .map(|template| template.name().to_owned())
        .collect();
    names.sort();
    assert_eq!(directories, names, "examples/ and the template list differ");
    for template in project::TEMPLATES {
        let root = examples.join(template.name());
        let mut found = Vec::new();
        let mut pending = vec![root.clone()];
        while let Some(directory) = pending.pop() {
            for entry in std::fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    let relative = path
                        .strip_prefix(&root)
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .to_owned();
                    if relative != "deploy/.project-id" && relative != "deploy/project.toml" {
                        found.push(relative);
                    }
                }
            }
        }
        found.sort();
        let mut listed: Vec<String> = template.paths().map(str::to_owned).collect();
        listed.sort();
        assert_eq!(found, listed, "files of examples/{}", template.name());
    }
}
/// `[sources] allow` lets a Project publish a path whose name alone the
/// capture policy refuses; the content is still checked, and `.git` and
/// `.vsd` stay unpublished whatever the list says.
#[tokio::test]
async fn an_allowed_path_is_published_and_its_content_still_checked() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("app");
    application(&root, false).await;
    let document = root.join("deploy/project.toml");
    let original = std::fs::read_to_string(&document).unwrap();
    let selected = original.replace("include = [", "include = [\"profiles/**\", \"public/**\", ");
    std::fs::write(&document, &selected).unwrap();
    std::fs::create_dir_all(root.join("profiles")).unwrap();
    std::fs::create_dir_all(root.join("public")).unwrap();
    std::fs::write(root.join("profiles/web.toml"), "colour = \"blue\"\n").unwrap();
    std::fs::write(
        root.join("public/cert.pem"),
        "-----BEGIN CERTIFICATE-----\n",
    )
    .unwrap();
    let refused = project::bundle(root.clone(), SourceOptions::default(), checks())
        .await
        .unwrap_err()
        .to_string();
    assert!(refused.contains("list it in [sources] allow"), "{refused}");
    let allowing = selected.replace(
        "exclude = []",
        "exclude = []\nallow = [\"profiles/**\", \"public/cert.pem\"]",
    );
    std::fs::write(&document, &allowing).unwrap();
    project::bundle(root.clone(), SourceOptions::default(), checks())
        .await
        .unwrap();
    // Allowed by its name, refused by its content.
    std::fs::write(
        root.join("public/cert.pem"),
        "-----BEGIN PRIVATE KEY-----\n",
    )
    .unwrap();
    let refused = project::bundle(root.clone(), SourceOptions::default(), checks())
        .await
        .unwrap_err()
        .to_string();
    assert!(refused.contains("private key"), "{refused}");
    std::fs::remove_file(root.join("public/cert.pem")).unwrap();
    // `.vsd` is never published.
    let private = allowing
        .replace("include = [", "include = [\".vsd/**\", ")
        .replace("allow = [", "allow = [\".vsd/**\", ");
    std::fs::write(&document, private).unwrap();
    std::fs::create_dir_all(root.join(".vsd")).unwrap();
    std::fs::write(root.join(".vsd/notes"), "local").unwrap();
    let refused = project::bundle(root, SourceOptions::default(), checks())
        .await
        .unwrap_err()
        .to_string();
    assert!(refused.contains("never published"), "{refused}");
}
/// A local replacement ref does not change what a Git publish captures:
/// the archive holds the tree of the commit recorded as its provenance,
/// whatever `refs/replace/` and the caller's environment say.
#[tokio::test]
async fn a_git_publish_captures_the_commit_it_records_despite_replacement_refs() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("app");
    application(&root, false).await;
    git(&root, &["init", "-q"]);
    std::fs::write(root.join("app.py"), "original\n").unwrap();
    commit(&root);
    let original = crate::capture::git::git_in(&root)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    let original = String::from_utf8(original.stdout)
        .unwrap()
        .trim()
        .to_owned();
    let selected = SourceOptions {
        revision: Some(original.clone()),
    };
    let before = project::bundle(root.clone(), selected.clone(), checks())
        .await
        .unwrap();
    std::fs::write(root.join("app.py"), "replacement\n").unwrap();
    commit(&root);
    git(&root, &["replace", &original, "HEAD"]);
    let replaced = project::bundle(root.clone(), selected, checks())
        .await
        .unwrap();
    assert_eq!(replaced.digest, before.digest, "the same archive bytes");
    assert_eq!(replaced.inventory, before.inventory);
    let vsdeploy_domain::release::SourceProvenance::Git { commit } = replaced.inventory.source()
    else {
        panic!("a Git publish records its commit");
    };
    assert_eq!(commit.as_str(), original);
}
/// `deploy/project.d/` is reserved for a manifest split over files: a
/// Project that has it is refused by `project check` and by a publish, from
/// the directory and from a Git commit, whatever `[sources]` selects, so a
/// service written there is never published without being deployed.
#[tokio::test]
async fn the_reserved_manifest_directory_is_refused_from_a_directory_and_from_git() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("app");
    application(&root, false).await;
    let refused = |error: crate::ProjectError| {
        let text = error.to_string();
        assert!(text.contains("deploy/project.d/ is reserved"), "{text}");
    };
    git(&root, &["init", "-q"]);
    commit(&root);
    let clean = SourceOptions {
        revision: Some("HEAD".into()),
    };
    project::bundle(root.clone(), clean.clone(), checks())
        .await
        .unwrap();
    std::fs::create_dir_all(root.join("deploy/project.d")).unwrap();
    std::fs::write(root.join("deploy/project.d/web.toml"), "[services.web]\n").unwrap();
    refused(
        project::inspect(root.clone(), SourceOptions::default(), checks())
            .await
            .unwrap_err(),
    );
    refused(
        project::bundle(root.clone(), SourceOptions::default(), checks())
            .await
            .unwrap_err(),
    );
    // An empty directory, or one the sources do not select, is the same.
    std::fs::remove_file(root.join("deploy/project.d/web.toml")).unwrap();
    refused(
        project::bundle(root.clone(), SourceOptions::default(), checks())
            .await
            .unwrap_err(),
    );
    // The commit before it is clean; the commit that adds it is refused.
    project::bundle(root.clone(), clean.clone(), checks())
        .await
        .unwrap();
    std::fs::remove_dir(root.join("deploy/project.d")).unwrap();
    std::fs::create_dir_all(root.join("deploy/project.d")).unwrap();
    std::fs::write(root.join("deploy/project.d/web.toml"), "[services.web]\n").unwrap();
    commit(&root);
    std::fs::remove_dir_all(root.join("deploy/project.d")).unwrap();
    refused(
        project::inspect(root.clone(), clean.clone(), checks())
            .await
            .unwrap_err(),
    );
    refused(project::bundle(root, clean, checks()).await.unwrap_err());
}
/// A broken backend section is refused wherever the Project is found, also
/// while the manifest is still incomplete.
#[tokio::test]
async fn an_incomplete_manifest_with_a_broken_backend_section_is_not_discovered() {
    let root = tempfile::tempdir().unwrap();
    project::init(root.path().into(), Some("early".into()), checks())
        .await
        .unwrap();
    let path = root.path().join("deploy/project.toml");
    let mut text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("version"));
    text.push_str("\n[deployments.podman-quadlet]\nschema = 1\n");
    std::fs::write(&path, &text).unwrap();
    let refused = project::Authoring::parse(text.as_bytes(), checks()).unwrap_err();
    assert_eq!(refused.code(), "project_manifest");
    assert_eq!(
        refused.to_string(),
        "deployments.podman-quadlet schema 2 required"
    );
    let error = project::discover(root.path(), true, checks()).unwrap_err();
    let crate::ProjectError::Discovery(project::DiscoveryError::InvalidManifest {
        message, ..
    }) = error
    else {
        panic!("unexpected {error:?}");
    };
    assert_eq!(message, refused.to_string());
}
/// A file called `deploy` holds no Project, and neither does a directory of
/// that name another user keeps private; a parent that may only be passed
/// through does not stop the search.
#[tokio::test]
async fn discovery_passes_what_cannot_be_a_project() {
    use std::os::unix::fs::PermissionsExt;
    let parent = tempfile::tempdir().unwrap();
    let closed = parent.path().join("home");
    let start = closed.join("user/work");
    std::fs::create_dir_all(&start).unwrap();
    std::fs::write(start.join("deploy"), "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o311)).unwrap();
    assert!(matches!(
        project::discover(&start, false, checks()),
        Err(crate::ProjectError::Discovery(
            project::DiscoveryError::NotFound(_)
        ))
    ));
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
}
/// `locate` needs the identity only.
#[tokio::test]
async fn a_project_is_located_by_its_identity_whatever_its_manifest_says() {
    let root = tempfile::tempdir().unwrap();
    let id = application_at(root.path()).await;
    let below = root.path().join("src");
    std::fs::create_dir(&below).unwrap();
    std::fs::write(root.path().join("deploy/project.toml"), "not a manifest").unwrap();
    assert!(project::discover(&below, false, checks()).is_err());
    let found = project::locate(&below).unwrap();
    assert_eq!(found.project_id, id);
    assert_eq!(found.root, root.path().canonicalize().unwrap());
    // A manifest somebody is editing still says whose it is.
    let edited = "schema = \n[project]\nname = \"located\"\n[services.web\n";
    std::fs::write(root.path().join("deploy/project.toml"), edited).unwrap();
    let named = project::locate(&below).unwrap().name;
    assert_eq!(named.as_deref(), Some("located"));
    // So it does what it declares, but for names nothing can have.
    let edited = "schema = \n[services.web]\nartifact = \n[services.\"a b\"]\n[services.db]\n\
                  [configs.\"app.env\"]\n[configs.\"a/b\"]\n";
    std::fs::write(root.path().join("deploy/project.toml"), edited).unwrap();
    let found = project::locate(&below).unwrap();
    assert_eq!(found.name, None);
    assert_eq!(found.services, ["db", "web"].map(|it| it.parse().unwrap()));
    assert_eq!(found.configs, ["app.env".parse().unwrap()]);
    std::fs::remove_file(root.path().join("deploy/project.toml")).unwrap();
    assert_eq!(project::locate(&below).unwrap().project_id, id);
    std::fs::remove_file(root.path().join("deploy/.project-id")).unwrap();
    assert!(matches!(
        project::locate(&below),
        Err(crate::ProjectError::Discovery(
            project::DiscoveryError::NotFound(_)
        ))
    ));
}
async fn application_at(root: &Path) -> crate::ProjectId {
    project::init(root.into(), Some("located".into()), checks())
        .await
        .unwrap()
        .project_id
}
