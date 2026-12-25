use super::*;
use std::cell::RefCell;
use vsdeploy_backend::SnapshotFiles;
use vsdeploy_domain::{ProjectId, manifest::identity_file, release::SourceProvenance};

const MANIFEST: &str = r#"schema = 4

[project]
name = "fixture"
version = "1.0.0"

[sources]
include = ["deploy/**"]

[artifacts.app]
kind = "oci-image"

[artifacts.app.build]
pull = "pinned"
memory = "1G"
cpus = 0.5

[services.app]
artifact = "app"
limits = { memory = "64m" }

[deployments.podman-quadlet]
schema = 2
"#;

#[derive(Default)]
struct FakeDefinitions {
    seen: RefCell<Vec<String>>,
    refuse: bool,
}
impl Definitions for FakeDefinitions {
    fn check_section(
        &self,
        _: Option<&vsdeploy_domain::manifest::BackendDeployment>,
        _: &vsdeploy_domain::manifest::ProjectSections,
    ) -> Result<(), BackendError> {
        Ok(())
    }
    fn check(&self, _: &ProjectDefinition, files: &SnapshotFiles<'_>) -> Result<(), BackendError> {
        self.seen
            .borrow_mut()
            .extend(files.keys().map(|path| (*path).to_owned()));
        if self.refuse {
            return Err(BackendError::refused("FROM must name a pinned image"));
        }
        Ok(())
    }
}

/// A member as the client writes it, or one that a hostile client could.
struct Member {
    path: String,
    bytes: Vec<u8>,
    mode: u32,
    kind: tar::EntryType,
}
fn member(path: &str, bytes: &[u8]) -> Member {
    Member {
        path: path.to_owned(),
        bytes: bytes.to_vec(),
        mode: 0o644,
        kind: tar::EntryType::Regular,
    }
}

fn project_files(project: ProjectId) -> Vec<Member> {
    vec![
        member(IDENTITY_PATH, identity_file(project).as_bytes()),
        member(MANIFEST_PATH, MANIFEST.as_bytes()),
        member("deploy/Containerfile", b"FROM example.org/base@sha256:00\n"),
        Member {
            mode: 0o755,
            ..member("deploy/run.sh", b"#!/bin/sh\n")
        },
    ]
}

fn inventory_of(project: ProjectId, members: &[Member]) -> Vec<u8> {
    let files = members
        .iter()
        .map(|m| {
            let path = RelativePath::new(m.path.as_str()).unwrap();
            (
                path,
                InventoryEntry::of(FileMode::from_bits(m.mode), &m.bytes),
            )
        })
        .collect();
    SourceInventory::new(project, SourceProvenance::Directory, files, BTreeSet::new())
        .unwrap()
        .encode()
        .unwrap()
}

fn archive(members: &[Member], inventory: &[u8]) -> File {
    let mut file = tempfile::tempfile().unwrap();
    {
        let mut builder = tar::Builder::new(&mut file);
        let listing = Member {
            path: INVENTORY_PATH.to_owned(),
            bytes: inventory.to_vec(),
            mode: 0o644,
            kind: tar::EntryType::Regular,
        };
        let all = members.iter().chain(std::iter::once(&listing));
        for m in all {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(m.kind);
            header.set_size(m.bytes.len() as u64);
            header.set_mode(m.mode);
            if m.kind == tar::EntryType::Symlink {
                header.set_link_name("/etc/passwd").unwrap();
            }
            // Written byte for byte: the builder itself refuses paths such as `..`.
            header.as_old_mut().name[..m.path.len()].copy_from_slice(m.path.as_bytes());
            header.set_cksum();
            builder.append(&header, m.bytes.as_slice()).unwrap();
        }
        builder.finish().unwrap();
    }
    std::io::Seek::rewind(&mut file).unwrap();
    file
}

fn receive_members(
    members: &[Member],
    inventory: &[u8],
    definitions: &FakeDefinitions,
) -> (tempfile::TempDir, Result<Snapshot, IntakeError>) {
    let workspace = tempfile::tempdir().unwrap();
    let result = receive(
        archive(members, inventory),
        &workspace.path().join("sources"),
        definitions,
    );
    (workspace, result)
}

#[test]
fn a_valid_archive_is_extracted_with_its_modes_and_checked_by_the_backend() {
    let project = ProjectId::generate();
    let members = project_files(project);
    let definitions = FakeDefinitions::default();
    let (workspace, result) =
        receive_members(&members, &inventory_of(project, &members), &definitions);
    let snapshot = result.unwrap();
    assert_eq!(snapshot.inventory.project_id(), project);
    assert_eq!(snapshot.directory, workspace.path().join("sources"));
    assert_eq!(snapshot.definition.sections().name().as_str(), "fixture");
    let script = workspace.path().join("sources/deploy/run.sh");
    assert_eq!(std::fs::read(&script).unwrap(), b"#!/bin/sh\n");
    let mode =
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&script).unwrap().permissions());
    assert_eq!(mode & 0o777, 0o755);
    assert_eq!(definitions.seen.borrow().len(), 4);
}

#[test]
fn members_must_match_the_inventory_exactly() {
    let project = ProjectId::generate();
    let members = project_files(project);
    let inventory = inventory_of(project, &members);
    let definitions = FakeDefinitions::default();

    let mut extra = project_files(project);
    extra.push(member("deploy/extra", b"x"));
    let mut changed = project_files(project);
    changed[2].bytes = b"FROM other\n".to_vec();
    let mut mode = project_files(project);
    mode[3].mode = 0o644;
    let missing: Vec<Member> = project_files(project).into_iter().take(3).collect();
    for (case, archive_members) in [
        ("extra", extra),
        ("changed", changed),
        ("mode", mode),
        ("missing", missing),
    ] {
        let (_, result) = receive_members(&archive_members, &inventory, &definitions);
        assert!(
            matches!(result, Err(IntakeError::Mismatch(_))),
            "{case}: {result:?}"
        );
    }
}

#[test]
fn only_regular_files_under_canonical_paths_are_accepted() {
    let project = ProjectId::generate();
    let definitions = FakeDefinitions::default();
    let cases = [
        Member {
            kind: tar::EntryType::Symlink,
            bytes: Vec::new(),
            ..member("deploy/link", b"")
        },
        Member {
            kind: tar::EntryType::Directory,
            bytes: Vec::new(),
            ..member("deploy/dir", b"")
        },
        member("../escape", b"x"),
        member("deploy/./x", b"x"),
        member(IDENTITY_PATH, b"again"),
    ];
    for hostile in cases {
        let label = hostile.path.clone();
        let mut members = project_files(project);
        members.push(hostile);
        let inventory = inventory_of(project, &project_files(project));
        let (workspace, result) = receive_members(&members, &inventory, &definitions);
        assert!(
            matches!(result, Err(IntakeError::Archive(_))),
            "{label}: {result:?}"
        );
        assert!(!workspace.path().join("escape").exists());
    }
}

#[test]
fn the_project_identity_manifest_and_backend_section_are_checked() {
    let project = ProjectId::generate();
    let definitions = FakeDefinitions::default();

    let members = project_files(project);
    let foreign = inventory_of(ProjectId::generate(), &members);
    let (_, result) = receive_members(&members, &foreign, &definitions);
    assert!(
        matches!(result, Err(IntakeError::Mismatch(_))),
        "{result:?}"
    );

    let mut incomplete = project_files(project);
    incomplete[1].bytes = MANIFEST.replace("[services.app]\n", "").into_bytes();
    let inventory = inventory_of(project, &incomplete);
    let (_, result) = receive_members(&incomplete, &inventory, &definitions);
    assert!(
        matches!(result, Err(IntakeError::Manifest(_))),
        "{result:?}"
    );

    let refusing = FakeDefinitions {
        refuse: true,
        ..FakeDefinitions::default()
    };
    let members = project_files(project);
    let (_, result) = receive_members(&members, &inventory_of(project, &members), &refusing);
    assert!(matches!(result, Err(IntakeError::Backend(_))), "{result:?}");
}

#[test]
fn an_archive_without_inventory_is_refused() {
    let project = ProjectId::generate();
    let members = project_files(project);
    let workspace = tempfile::tempdir().unwrap();
    let mut file = tempfile::tempfile().unwrap();
    {
        let mut builder = tar::Builder::new(&mut file);
        for m in &members {
            let mut header = tar::Header::new_gnu();
            header.set_size(m.bytes.len() as u64);
            header.set_mode(m.mode);
            header.set_cksum();
            builder
                .append_data(&mut header, &m.path, m.bytes.as_slice())
                .unwrap();
        }
        builder.finish().unwrap();
    }
    std::io::Seek::rewind(&mut file).unwrap();
    let result = receive(
        file,
        &workspace.path().join("sources"),
        &FakeDefinitions::default(),
    );
    assert!(matches!(result, Err(IntakeError::Archive(_))), "{result:?}");
}

/// The directories get the same mode whatever the server's umask is: `COPY`
/// takes it into the image. The umask belongs to the whole process, so the
/// test runs itself again in one that has a strict one.
#[test]
fn source_directories_are_open_whatever_the_umask() {
    const STRICT: &str = "VSDEPLOY_TEST_STRICT_UMASK";
    if std::env::var_os(STRICT).is_none() {
        let again = std::process::Command::new("sh")
            .args(["-c", "umask 077 && exec \"$0\" --exact \"$1\""])
            .arg(std::env::current_exe().unwrap())
            .arg("intake::tests::source_directories_are_open_whatever_the_umask")
            .env(STRICT, "1")
            .output()
            .unwrap();
        let output = String::from_utf8_lossy(&again.stdout);
        assert!(output.contains("1 passed"), "{output}");
        return;
    }
    let project = ProjectId::generate();
    let mut members = project_files(project);
    members.push(member("app/static/css/site.css", b"body {}\n"));
    let inventory = inventory_of(project, &members);
    let (workspace, result) = receive_members(&members, &inventory, &FakeDefinitions::default());
    result.unwrap();
    for directory in ["deploy", "app", "app/static", "app/static/css"] {
        let path = workspace.path().join("sources").join(directory);
        let mode = std::fs::metadata(path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755, "{directory}");
    }
}

/// What `vsd project check` refuses, the server refuses from any client.
#[test]
fn the_rules_of_a_publish_hold_on_the_server() {
    let project = ProjectId::generate();
    let definitions = FakeDefinitions::default();

    let mut reserved = project_files(project);
    let inventory = inventory_of(project, &reserved);
    let text = String::from_utf8(inventory).unwrap();
    let listed = text.replace("deploy/run.sh", "deploy/project.d/run.sh");
    reserved[3].path = "deploy/project.d/run.sh".to_owned();
    let (_, result) = receive_members(&reserved, listed.as_bytes(), &definitions);
    assert!(
        matches!(
            result,
            Err(IntakeError::Inventory(InventoryError::ReservedDirectory(_)))
        ),
        "{result:?}"
    );

    for [first, second] in [["a", "a/b"], ["a/b", "a"]] {
        let mut members = project_files(project);
        let inventory = inventory_of(project, &members);
        members.push(member(first, b"x"));
        members.push(member(second, b"x"));
        let (_, result) = receive_members(&members, &inventory, &definitions);
        assert!(
            matches!(
                result,
                Err(IntakeError::Inventory(InventoryError::FileAndDirectory(..)))
            ),
            "{result:?}"
        );
    }

    let mut members = project_files(project);
    members[1].bytes = MANIFEST
        .replace("pull = ", "context = \"nosuch\"\npull = ")
        .into_bytes();
    let (_, result) = receive_members(&members, &inventory_of(project, &members), &definitions);
    let error = result.unwrap_err();
    assert!(matches!(error, IntakeError::Manifest(_)), "{error:?}");
    assert!(
        error.to_string().contains("artifacts.app.build.context"),
        "{error}"
    );
}
