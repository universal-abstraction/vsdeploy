//! Capture of the working directory, with or without Git, including untracked
//! and modified files. Selected files are read twice; any observed change fails
//! the capture without a retry.
use super::{Budget, Capture, Files, Head, SourceFile};
use crate::{
    Checks, Result,
    error::source,
    filesystem::{Directory, Identity},
    policy, relative,
};
use std::{collections::BTreeMap, path::Path};
use vsdeploy_domain::{
    Digest, RelativePath,
    manifest::{
        IDENTITY_FILE_LEN, IDENTITY_PATH, MANIFEST_MAX_BYTES, MANIFEST_PATH,
        RESERVED_MANIFEST_DIRECTORY, SourcePatterns,
    },
    release::SourceProvenance,
    source::FileMode,
};

/// Files read in one pass, with the identity of each opened file.
type Pass = BTreeMap<RelativePath, (SourceFile, Identity)>;

/// `between_passes` runs after the first read; tests use it to change files.
pub(super) fn capture(
    root: &Path,
    checks: Checks,
    between_passes: impl FnOnce(),
) -> Result<Capture> {
    let directory = Directory::open(root)?;
    let head = Head::new(
        directory.read(IDENTITY_PATH, IDENTITY_FILE_LEN as u64)?.0,
        directory.read(MANIFEST_PATH, MANIFEST_MAX_BYTES as u64)?.0,
    );
    let (project_id, project) = head.parse(checks)?;
    let (deploy, name) = RESERVED_MANIFEST_DIRECTORY
        .split_once('/')
        .unwrap_or(("", RESERVED_MANIFEST_DIRECTORY));
    if directory.directory(deploy)?.present(name)? {
        return Err(super::reserved());
    }
    let patterns = project.manifest().sections().sources();
    let first = read_pass(&directory, patterns)?;
    between_passes();
    let second = read_pass(&directory, patterns)?;
    if !same_pass(&first, &second) || !directory.same(&Directory::open(root)?)? {
        return Err(source(
            "Source membership or contents changed during capture; no automatic retry",
        ));
    }
    let files: Files = first
        .into_iter()
        .map(|(path, (file, _))| (path, file))
        .collect();
    head.verify(&files)?;
    Ok(Capture {
        project,
        project_id,
        files,
        source: SourceProvenance::Directory,
    })
}

fn read_pass(directory: &Directory, patterns: &SourcePatterns) -> Result<Pass> {
    let mut pass = Pass::new();
    let mut budget = Budget::default();
    let mut walk = Walk {
        patterns,
        pass: &mut pass,
        budget: &mut budget,
    };
    walk.directory(directory, "")?;
    Ok(pass)
}

fn same_pass(first: &Pass, second: &Pass) -> bool {
    first.len() == second.len()
        && first.iter().all(|(path, (file, identity))| {
            second.get(path).is_some_and(|(next, next_identity)| {
                identity == next_identity
                    && file.mode == next.mode
                    && Digest::of(&file.bytes) == Digest::of(&next.bytes)
            })
        })
}

struct Walk<'a> {
    patterns: &'a SourcePatterns,
    pass: &'a mut Pass,
    budget: &'a mut Budget,
}
impl Walk<'_> {
    fn directory(&mut self, directory: &Directory, prefix: &str) -> Result<()> {
        for name in directory.names()? {
            let name = name
                .into_string()
                .map_err(|_| source("Project paths must be UTF-8"))?;
            let path = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            relative(&path)?;
            let selected = self.patterns.selects(&path);
            let descend = self.patterns.descends_into(&path);
            if !selected && !descend {
                continue;
            }
            let metadata = directory.metadata(&name)?;
            if metadata.file_type().is_symlink() {
                return Err(source("Selected source links are forbidden"));
            }
            if metadata.is_dir() {
                if !descend {
                    return Err(source("Use /** to select a directory subtree"));
                }
                self.directory(&directory.directory(&name)?, &path)?;
            } else if selected {
                if !metadata.is_file() {
                    return Err(source(policy::refused(&path, "it is not a regular file")));
                }
                if let Some(rule) = policy::path_rule(&path, self.patterns.allows(&path)) {
                    return Err(source(policy::refused(&path, &rule)));
                }
                self.file(directory, &name, path)?;
            }
        }
        Ok(())
    }

    fn file(&mut self, directory: &Directory, name: &str, path: String) -> Result<()> {
        let (bytes, identity) = directory.read(name, self.budget.remaining())?;
        if let Some(rule) = policy::content_rule(&bytes) {
            return Err(source(policy::refused(&path, rule)));
        }
        self.budget.admit(bytes.len() as u64)?;
        let file = SourceFile {
            bytes,
            mode: FileMode::from_bits(identity.mode),
        };
        self.pass.insert(RelativePath::new(path)?, (file, identity));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Template, scaffold, tests::checks};
    use std::fs;
    use vsdeploy_domain::manifest::BackendKind;

    #[tokio::test]
    async fn observed_changes_fail_the_capture_without_retry() {
        for change in [
            "modify",
            "delete",
            "replace",
            "membership",
            "symlink",
            "directory",
            "root",
        ] {
            let parent = tempfile::tempdir().unwrap();
            let root = parent.path().join("app");
            scaffold(
                root.clone(),
                Template::named("single").unwrap(),
                BackendKind::PodmanQuadlet,
                checks(),
            )
            .await
            .unwrap();
            let file = root.join("app.py");
            let result = capture(&root, checks(), || match change {
                "modify" => fs::write(&file, "observed changed bytes").unwrap(),
                "delete" => fs::remove_file(&file).unwrap(),
                "replace" => {
                    let replacement = root.join("replacement");
                    fs::write(&replacement, fs::read(&file).unwrap()).unwrap();
                    fs::rename(replacement, &file).unwrap();
                }
                "membership" => fs::write(root.join("deploy/new.network.in"), "new").unwrap(),
                "symlink" => {
                    fs::remove_file(&file).unwrap();
                    std::os::unix::fs::symlink("/etc/passwd", &file).unwrap();
                }
                "directory" => {
                    fs::rename(root.join("deploy"), root.join("moved-deploy")).unwrap();
                    std::os::unix::fs::symlink("moved-deploy", root.join("deploy")).unwrap();
                }
                "root" => {
                    fs::rename(&root, parent.path().join("old-app")).unwrap();
                    fs::create_dir(&root).unwrap();
                }
                other => panic!("unknown change {other}"),
            });
            assert!(result.is_err(), "conflict {change} was accepted");
        }
    }
}
