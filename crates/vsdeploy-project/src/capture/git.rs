//! Capture of one Git commit: identity, manifest and members from that tree only.
use super::{Budget, Capture, Files, Head, SourceFile};
use crate::{Checks, Result, error::source, policy, relative};
use std::{
    io::Read,
    path::Path,
    process::{Command, Stdio},
};
use vsdeploy_domain::{
    RelativePath,
    manifest::{
        IDENTITY_FILE_LEN, IDENTITY_PATH, MANIFEST_MAX_BYTES, MANIFEST_PATH,
        RESERVED_MANIFEST_DIRECTORY,
    },
    release::{GitCommit, SourceProvenance},
    source::{ARCHIVE_MAX_BYTES, FileMode},
};

pub(super) fn capture(root: &Path, requested: &str, checks: Checks) -> Result<Capture> {
    let commit = resolve(root, requested)?;
    let prefix = text(git(root, &["rev-parse", "--show-prefix"], 4096)?)?
        .trim_end_matches('\n')
        .to_owned();
    let show = |path: &str, limit: usize| {
        let object = format!("{commit}:{prefix}{path}");
        git(root, &["show", &object], limit as u64)
    };
    let head = Head::new(
        show(IDENTITY_PATH, IDENTITY_FILE_LEN)?,
        show(MANIFEST_PATH, MANIFEST_MAX_BYTES)?,
    );
    let (project_id, project) = head.parse(checks)?;
    let tree = git(
        root,
        &["ls-tree", "-rz", "--full-tree", commit.as_str()],
        ARCHIVE_MAX_BYTES,
    )?;
    let mut files = Files::new();
    let mut budget = Budget::default();
    for record in tree.split(|c| *c == 0).filter(|record| !record.is_empty()) {
        let entry = TreeEntry::parse(record)?;
        let Some(path) = entry.path.strip_prefix(&prefix) else {
            continue;
        };
        if path
            .strip_prefix(RESERVED_MANIFEST_DIRECTORY)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        {
            return Err(super::reserved());
        }
        let sources = project.manifest().sections().sources();
        if sources.selects(path) {
            relative(path)?;
            let file = entry.read(root, path, sources.allows(path), &mut budget)?;
            files.insert(RelativePath::new(path)?, file);
        }
    }
    head.verify(&files)?;
    Ok(Capture {
        project,
        project_id,
        files,
        source: SourceProvenance::Git { commit },
    })
}

fn resolve(root: &Path, requested: &str) -> Result<GitCommit> {
    if requested.starts_with('-') || requested.contains(['\0', '\n']) {
        return Err(source("Invalid Git revision"));
    }
    let object = format!("{requested}^{{commit}}");
    let output = git(root, &["rev-parse", "--verify", &object], 4096)?;
    Ok(GitCommit::new(text(output)?.trim())?)
}

/// One record of `git ls-tree -rz`: `MODE TYPE OBJECT<TAB>PATH`.
struct TreeEntry<'a> {
    mode: &'a str,
    kind: &'a str,
    object: &'a str,
    path: &'a str,
}
impl<'a> TreeEntry<'a> {
    fn parse(record: &'a [u8]) -> Result<Self> {
        let record =
            std::str::from_utf8(record).map_err(|_| source("Git source paths must be UTF-8"))?;
        let invalid = || source("Invalid Git tree");
        let (info, path) = record.split_once('\t').ok_or_else(invalid)?;
        let mut info = info.split(' ');
        let (Some(mode), Some(kind), Some(object), None) =
            (info.next(), info.next(), info.next(), info.next())
        else {
            return Err(invalid());
        };
        Ok(Self {
            mode,
            kind,
            object,
            path,
        })
    }

    fn read(
        &self,
        root: &Path,
        path: &str,
        allowed: bool,
        budget: &mut Budget,
    ) -> Result<SourceFile> {
        let mode = match (self.mode, self.kind) {
            ("100644", "blob") => FileMode::Regular,
            ("100755", "blob") => FileMode::Executable,
            _ => return Err(source("Git link or submodule selected as source")),
        };
        if let Some(rule) = policy::path_rule(path, allowed) {
            return Err(source(policy::refused(path, &rule)));
        }
        let size = text(git(root, &["cat-file", "-s", self.object], 64)?)?
            .trim()
            .parse::<u64>()
            .map_err(|_| source("Invalid Git blob size"))?;
        budget.admit(size)?;
        let bytes = git(root, &["cat-file", "blob", self.object], size)?;
        if bytes.len() as u64 != size {
            return Err(source(format!(
                "{path}: Git answered another size than it announced"
            )));
        }
        if let Some(rule) = policy::content_rule(&bytes) {
            return Err(source(policy::refused(path, rule)));
        }
        Ok(SourceFile { bytes, mode })
    }
}

fn text(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).map_err(|_| source("Git output must be UTF-8"))
}

/// What `git rev-parse --local-env-vars` lists: variables that point Git
/// at another repository, index or configuration than the one under the
/// root. A command started from a Git hook or an editor inherits them, and
/// `-C ROOT` alone does not override them.
const REPOSITORY_VARIABLES: [&str; 15] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
];

/// Git for the repository of `root` and no other, reading its objects as
/// they are: `--no-replace-objects`, so a local `refs/replace/` ref never
/// puts another commit's files under the commit a Release records.
pub(crate) fn git_in(root: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("--no-replace-objects").arg("-C").arg(root);
    for variable in REPOSITORY_VARIABLES {
        command.env_remove(variable);
    }
    command
}

/// Run Git and read at most `limit` bytes of its output.
fn git(root: &Path, args: &[&str], limit: u64) -> Result<Vec<u8>> {
    let mut child = git_in(root)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut bytes = Vec::new();
    let result = child
        .stdout
        .take()
        .ok_or_else(|| source("Missing Git output"))?
        .take(limit + 1)
        .read_to_end(&mut bytes);
    if result.is_err() || bytes.len() as u64 > limit {
        let _ = child.kill();
        let _ = child.wait();
        return Err(source("Git source input exceeds its read limit"));
    }
    if !child.wait()?.success() {
        return Err(source(
            "Explicit revision selection requires a usable repository and revision",
        ));
    }
    Ok(bytes)
}
