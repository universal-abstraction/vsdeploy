//! Capture of one Git commit: identity, manifest and members from that tree only.
use super::{Budget, Capture, Files, Head, SourceFile};
use crate::{Checks, Problems, ProjectError, Result, error::source, policy};
use std::{
    collections::BTreeSet,
    io::{BufRead, BufReader, Read, Seek, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};
use vsdeploy_domain::{
    RelativePath,
    check::clean_output,
    manifest::{
        IDENTITY_FILE_LEN, IDENTITY_PATH, MANIFEST_MAX_BYTES, MANIFEST_PATH, SourcePatterns,
    },
    release::{GitCommit, SourceProvenance},
    source::{ARCHIVE_MAX_BYTES, FileMode},
};

/// How much of what Git says on failure is looked at.
const COMPLAINT_MAX: u64 = 16 * 1024;

pub(super) fn capture(root: &Path, requested: &str, checks: Checks) -> Result<Capture> {
    let commit = resolve(root, requested)?;
    let prefix = git(root, &["rev-parse", "--show-prefix"], 4096)?;
    let prefix = prefix.strip_suffix(b"\n").unwrap_or(&prefix);
    let show = |path: &str, limit: usize| {
        let object = format!("{commit}:./{path}");
        git(root, &["show", &object], limit as u64)
    };
    let head = Head::new(
        show(IDENTITY_PATH, IDENTITY_FILE_LEN)?,
        show(MANIFEST_PATH, MANIFEST_MAX_BYTES)?,
    );
    let (project_id, project) = head.parse(checks)?;
    let patterns = project.manifest().sections().sources();
    let tree = git(
        root,
        &["ls-tree", "-rz", "--full-tree", commit.as_str()],
        ARCHIVE_MAX_BYTES,
    )?;
    let files = selected(patterns, &tree, prefix, &mut Objects::open(root)?)?;
    head.verify(&files)?;
    Ok(Capture {
        project,
        project_id,
        files,
        source: SourceProvenance::Git { commit },
        linked_directories: Vec::new(),
    })
}

/// The files of `tree` below `prefix` that `patterns` select.
fn selected(
    patterns: &SourcePatterns,
    tree: &[u8],
    prefix: &[u8],
    objects: &mut Objects,
) -> Result<Files> {
    let named: Vec<&str> = patterns.files_named().collect();
    let mut files = Files::new();
    let mut budget = Budget::default();
    let mut refused = BTreeSet::new();
    for record in tree.split(|c| *c == 0).filter(|record| !record.is_empty()) {
        let entry = TreeEntry::parse(record)?;
        let Some(name) = entry.path.strip_prefix(prefix) else {
            continue;
        };
        let path = String::from_utf8_lossy(name);
        if vsdeploy_domain::source::reserved(&path) {
            return Err(super::reserved());
        }
        // Git lists no directories, only what is in them.
        let within = |directory: &&&str| {
            path.strip_prefix(**directory)
                .is_some_and(|rest| rest.starts_with('/'))
        };
        if let Some(directory) = named.iter().find(within) {
            refused.insert(super::directory_named_as_file(directory));
        }
        if !patterns.selects(&path) {
            continue;
        }
        let member = std::str::from_utf8(name).ok();
        let Some(member) = member.and_then(|name| RelativePath::new(name).ok()) else {
            refused.insert(policy::unusable_name(&path));
            continue;
        };
        match entry.read(objects, &path, patterns.allows(&path), &mut budget)? {
            Ok(file) => {
                files.insert(member, file);
            }
            Err(rule) => {
                refused.insert(policy::refused(&path, &rule));
            }
        }
    }
    if refused.is_empty() {
        Ok(files)
    } else {
        let refused = refused.into_iter().collect();
        Err(ProjectError::Source(Problems::new(refused)))
    }
}

fn resolve(root: &Path, requested: &str) -> Result<GitCommit> {
    if requested.starts_with('-') || requested.contains(['\0', '\n']) {
        return Err(source("Invalid Git revision"));
    }
    let object = format!("{requested}^{{commit}}");
    let output = git(root, &["rev-parse", "--verify", &object], 4096)?;
    let output = String::from_utf8(output).map_err(|_| source("Git output must be UTF-8"))?;
    Ok(GitCommit::new(output.trim())?)
}

/// One record of `git ls-tree -rz`: `MODE TYPE OBJECT<TAB>PATH`.
struct TreeEntry<'a> {
    mode: &'a str,
    object: &'a str,
    /// From the root of the repository, in whatever encoding it has.
    path: &'a [u8],
}
impl<'a> TreeEntry<'a> {
    fn parse(record: &'a [u8]) -> Result<Self> {
        let invalid = || source("Invalid Git tree");
        let tab = record
            .iter()
            .position(|c| *c == b'\t')
            .ok_or_else(invalid)?;
        let info = std::str::from_utf8(&record[..tab]).map_err(|_| invalid())?;
        let mut info = info.split(' ');
        let (Some(mode), Some(_), Some(object), None) =
            (info.next(), info.next(), info.next(), info.next())
        else {
            return Err(invalid());
        };
        Ok(Self {
            mode,
            object,
            path: &record[tab + 1..],
        })
    }

    /// The file, or the rule that refuses it.
    fn read(
        &self,
        objects: &mut Objects,
        path: &str,
        allowed: bool,
        budget: &mut Budget,
    ) -> Result<std::result::Result<SourceFile, String>> {
        let mode = match self.mode {
            "100644" => FileMode::Regular,
            "100755" => FileMode::Executable,
            "120000" => return Ok(Err("it is a symbolic link".to_owned())),
            "160000" => return Ok(Err("it is a Git submodule".to_owned())),
            _ => return Ok(Err("it is not a regular file".to_owned())),
        };
        if let Some(rule) = policy::path_rule(path, allowed) {
            return Ok(Err(rule));
        }
        let bytes = objects.read(self.object, path, budget)?;
        Ok(match policy::content_rule(&bytes) {
            Some(rule) => Err(rule),
            None => Ok(SourceFile { bytes, mode }),
        })
    }
}

/// One `git cat-file --batch` that answers every object of a capture.
struct Objects {
    git: Child,
    requests: ChildStdin,
    answers: BufReader<ChildStdout>,
}
impl Objects {
    fn open(root: &Path) -> Result<Self> {
        let mut git = git_in(root)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let missing = || source("Missing Git pipe");
        let requests = git.stdin.take().ok_or_else(missing)?;
        let answers = BufReader::new(git.stdout.take().ok_or_else(missing)?);
        Ok(Self {
            git,
            requests,
            answers,
        })
    }

    /// The bytes of one blob. Git answers `OBJECT blob SIZE`, the content and
    /// a newline, so the size is known, and refused, before the content.
    fn read(&mut self, object: &str, path: &str, budget: &mut Budget) -> Result<Vec<u8>> {
        let failed = |_| source(format!("Git cannot read {path} (object {object})"));
        writeln!(self.requests, "{object}").map_err(failed)?;
        let mut header = String::new();
        self.answers.read_line(&mut header).map_err(failed)?;
        let size = header
            .trim_end()
            .strip_prefix(object)
            .and_then(|rest| rest.strip_prefix(" blob "))
            .and_then(|size| size.parse::<u64>().ok())
            .ok_or_else(|| source(format!("Git has no content of {path} (object {object})")))?;
        budget.admit(path, size)?;
        let mut bytes = Vec::new();
        (&mut self.answers)
            .take(size + 1)
            .read_to_end(&mut bytes)
            .map_err(failed)?;
        if bytes.pop() != Some(b'\n') || bytes.len() as u64 != size {
            return Err(source(format!(
                "{path}: Git answered another size than it announced"
            )));
        }
        Ok(bytes)
    }
}
impl Drop for Objects {
    fn drop(&mut self) {
        let _ = self.git.kill();
        let _ = self.git.wait();
    }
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

/// Run Git and read at most `limit` bytes of its output; when it fails, its
/// own last line says why.
fn git(root: &Path, args: &[&str], limit: u64) -> Result<Vec<u8>> {
    let mut complaint = tempfile::tempfile()?;
    let mut child = git_in(root)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::from(complaint.try_clone()?))
        .spawn()
        .map_err(|error| source(format!("cannot run git: {error}")))?;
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
        return Err(source(format!(
            "git {} answers more than {limit} bytes",
            args.join(" ")
        )));
    }
    if !child.wait()?.success() {
        let mut said = Vec::new();
        complaint.rewind()?;
        complaint.take(COMPLAINT_MAX).read_to_end(&mut said)?;
        let said = clean_output(&String::from_utf8_lossy(&said));
        let reason = said
            .lines()
            .rfind(|line| !line.trim().is_empty())
            .unwrap_or("no reason given");
        return Err(source(format!(
            "git {} failed: {}",
            args.join(" "),
            reason.trim_start_matches("fatal: ")
        )));
    }
    Ok(bytes)
}
