//! Capture of the working directory, with or without Git, including untracked
//! and modified files. The selected files are read, then read again and
//! compared; any observed change fails the capture without a retry.
use super::{Budget, Capture, Files, Head, SourceFile, directory_named_as_file};
use crate::{
    Checks, Problems, ProjectError, Result,
    error::source,
    filesystem::{Directory, Identity},
    policy, relative,
};
use rustix::fs::FileType;
use std::{collections::BTreeMap, ffi::OsStr, path::Path};
use vsdeploy_domain::{
    RelativePath,
    manifest::{
        IDENTITY_FILE_LEN, IDENTITY_PATH, MANIFEST_MAX_BYTES, MANIFEST_PATH,
        RESERVED_MANIFEST_DIRECTORY, SourcePatterns,
    },
    release::SourceProvenance,
    source::FileMode,
};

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
    let mut first = FirstPass::default();
    let passed = walk(&directory, patterns, &mut first)?;
    between_passes();
    let mut second = SecondPass {
        first: &first.files,
        seen: 0,
    };
    walk(&directory, patterns, &mut second)?;
    if second.seen != first.files.len() || !directory.same(&Directory::open(root)?)? {
        return Err(changed("the selected files"));
    }
    let files: Files = first
        .files
        .into_iter()
        .map(|(path, (file, _))| (path, file))
        .collect();
    head.verify(&files)?;
    Ok(Capture {
        project,
        project_id,
        files,
        source: SourceProvenance::Directory,
        linked_directories: passed.linked_directories,
        passed_over: passed.files,
    })
}

fn changed(what: &str) -> ProjectError {
    source(format!(
        "{what} changed while the sources were read; run the command again"
    ))
}

/// What a walk does with each selected file.
trait Visit {
    /// The rule that refuses the file `name` of `directory`, if one does.
    fn file(&mut self, directory: &Directory, name: &str, path: &str) -> Result<Option<String>>;
}

/// Reads the files, each with the identity of the opened one.
#[derive(Default)]
struct FirstPass {
    files: BTreeMap<RelativePath, (SourceFile, Identity)>,
    budget: Budget,
}
impl Visit for FirstPass {
    fn file(&mut self, directory: &Directory, name: &str, path: &str) -> Result<Option<String>> {
        let size = directory.metadata(name)?.len();
        self.budget.admit(path, size)?;
        let (bytes, identity) = directory.read(name, size)?;
        if let Some(rule) = policy::content_rule(&bytes) {
            return Ok(Some(rule));
        }
        let file = SourceFile {
            bytes,
            mode: FileMode::from_bits(identity.mode),
        };
        self.files
            .insert(RelativePath::new(path)?, (file, identity));
        Ok(None)
    }
}

/// Compares the files with what the first pass read.
struct SecondPass<'a> {
    first: &'a BTreeMap<RelativePath, (SourceFile, Identity)>,
    seen: usize,
}
impl Visit for SecondPass<'_> {
    fn file(&mut self, directory: &Directory, name: &str, path: &str) -> Result<Option<String>> {
        let same = match self.first.get(path) {
            Some((file, identity)) => directory.holds(name, &file.bytes, identity)?,
            None => false,
        };
        if !same {
            return Err(changed(path));
        }
        self.seen += 1;
        Ok(None)
    }
}

/// What a walk passed because no pattern selects it.
#[derive(Default)]
struct Passed {
    /// Links to directories: nothing below them is captured.
    linked_directories: Vec<String>,
    files: Vec<String>,
}

/// Visit every selected file.
fn walk(directory: &Directory, patterns: &SourcePatterns, visit: &mut dyn Visit) -> Result<Passed> {
    let mut walk = Walk {
        patterns,
        visit,
        refused: Vec::new(),
        passed: Passed::default(),
    };
    walk.directory(directory, "")?;
    if walk.refused.is_empty() {
        Ok(walk.passed)
    } else {
        Err(ProjectError::Source(Problems::new(walk.refused)))
    }
}

struct Walk<'a> {
    patterns: &'a SourcePatterns,
    visit: &'a mut dyn Visit,
    refused: Vec<String>,
    passed: Passed,
}
impl Walk<'_> {
    fn directory(&mut self, directory: &Directory, prefix: &str) -> Result<()> {
        for name in directory.names()? {
            let shown = name.to_string_lossy();
            let path = if prefix.is_empty() {
                shown.into_owned()
            } else {
                format!("{prefix}/{shown}")
            };
            if self.patterns.selects(&path) || self.patterns.descends_into(&path) {
                self.entry(directory, &name, &path)?;
            } else if self.patterns.passes_over(&path)
                && let Some(entry) = directory.entry(&name)?
                && entry.kind == FileType::RegularFile
            {
                self.passed.files.push(path);
            }
        }
        Ok(())
    }

    /// An entry that is selected or may hold what is.
    fn entry(&mut self, directory: &Directory, name: &OsStr, path: &str) -> Result<()> {
        let kind = directory.entry(name)?.ok_or_else(|| changed(path))?.kind;
        let selected = self.patterns.selects(path);
        if kind == FileType::Directory {
            if self.patterns.descends_into(path) {
                if let Some(name) = self.canonical(name, path) {
                    self.directory(&directory.directory(name)?, path)?;
                }
            } else if self.patterns.files_named().any(|named| named == path) {
                self.refused.push(directory_named_as_file(path));
            }
            return Ok(());
        }
        if !selected {
            if kind == FileType::Symlink
                && !self.patterns.excludes(path)
                && directory.leads_to_directory(name)
            {
                self.passed.linked_directories.push(path.to_owned());
            }
            if kind == FileType::RegularFile && self.patterns.passes_over(path) {
                self.passed.files.push(path.to_owned());
            }
            return Ok(());
        }
        let Some(name) = self.canonical(name, path) else {
            return Ok(());
        };
        let rule = if kind == FileType::Symlink {
            Some("it is a symbolic link".to_owned())
        } else if kind != FileType::RegularFile {
            Some("it is not a regular file".to_owned())
        } else {
            policy::path_rule(path, self.patterns.allows(path))
        };
        let rule = match rule {
            Some(rule) => Some(rule),
            None => self.visit.file(directory, name, path)?,
        };
        self.refused
            .extend(rule.map(|rule| policy::refused(path, &rule)));
        Ok(())
    }

    /// The name of a path that can be published; any other is refused.
    fn canonical<'n>(&mut self, name: &'n OsStr, path: &str) -> Option<&'n str> {
        let canonical = name.to_str().filter(|_| relative(path).is_ok());
        if canonical.is_none() {
            self.refused.push(policy::unusable_name(path));
        }
        canonical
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
