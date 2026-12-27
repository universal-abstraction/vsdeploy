//! `.vsd/` is private: it carries its own `.gitignore` (written where the
//! directory is created), and before anything is written there, a working
//! copy in a Git work tree gets `.vsd/` into the work tree's `info/exclude`;
//! a tracked `.vsd/` is refused.
use super::PrivateError;
use std::{
    ffi::OsStr,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};
use vsdeploy_domain::{
    release::GitCommit,
    settings::{Commit, LastDelivered},
};

fn refused(root: &Path, reason: impl Into<String>) -> PrivateError {
    PrivateError::new(root, reason)
}

fn failed(
    root: &Path,
    reason: impl Into<String>,
    source: impl std::error::Error + Send + Sync + 'static,
) -> PrivateError {
    PrivateError::caused(root, reason, source)
}

fn has_worktree_marker(root: &Path) -> bool {
    root.ancestors().any(|path| {
        let marker = path.join(".git");
        match fs::symlink_metadata(&marker) {
            Ok(info) if info.is_dir() => {
                fs::read_dir(marker).map_or(true, |mut entries| entries.next().is_some())
            }
            Ok(_) => true,
            Err(_) => false,
        }
    })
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

/// Git for the repository of `root` and no other.
pub(super) fn git_in(root: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(root);
    for variable in REPOSITORY_VARIABLES {
        command.env_remove(variable);
    }
    command
}

fn git_output(root: &Path, args: &[&OsStr]) -> Result<Vec<u8>, PrivateError> {
    let name = args
        .first()
        .map_or_else(String::new, |arg| arg.to_string_lossy().into_owned());
    let output = git_in(root).args(args).output().map_err(|source| {
        let reason = format!("cannot run Git {name} to keep .vsd/ out of Git: {source}");
        failed(root, reason, source)
    })?;
    if !output.status.success() {
        return Err(refused(
            root,
            format!(
                "Git {name} failed to keep .vsd/ out of Git: {}",
                output.status
            ),
        ));
    }
    Ok(output.stdout)
}

/// Git's record terminator is one LF; path whitespace belongs to the path.
pub(super) fn git_path(root: &Path, mut record: Vec<u8>) -> Result<PathBuf, PrivateError> {
    if record.pop() != Some(b'\n') {
        return Err(refused(root, "Git path record must end with LF"));
    }
    let text = String::from_utf8(record)
        .map_err(|source| failed(root, "Git path must be UTF-8", source))?;
    if text.is_empty() {
        return Err(refused(root, "Git path must not be empty"));
    }
    Ok(text.into())
}

pub(super) fn literal_exclude_rule(root: &Path, relative: &Path) -> Result<String, PrivateError> {
    let private = relative.join(".vsd");
    let text = private
        .to_str()
        .ok_or_else(|| refused(root, "Project path must be UTF-8"))?;
    if text.chars().any(char::is_control) {
        return Err(refused(root, "unsafe Git exclude path"));
    }
    let mut rule = String::from("/");
    for ch in text.chars() {
        if " \\#?!*[]".contains(ch) {
            rule.push('\\');
        }
        rule.push(ch);
    }
    rule.push('/');
    Ok(rule)
}

fn append_exclusion(root: &Path, exclude: &Path, rule: &str) -> Result<(), PrivateError> {
    if let Ok(info) = fs::symlink_metadata(exclude)
        && !info.is_file()
    {
        return Err(refused(root, "Git exclude must be a regular file"));
    }
    let previous = match fs::read(exclude) {
        Ok(value) => value,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(source) => return Err(failed(root, "cannot read Git exclude", source)),
    };
    if previous
        .split(|byte| *byte == b'\n')
        .any(|line| line == rule.as_bytes())
    {
        return Ok(());
    }
    let mut append = Vec::new();
    if !previous.is_empty() && !previous.ends_with(b"\n") {
        append.push(b'\n');
    }
    append.extend_from_slice(rule.as_bytes());
    append.push(b'\n');
    if let Some(parent) = exclude.parent() {
        fs::create_dir_all(parent)
            .map_err(|source| failed(root, "cannot create Git exclude", source))?;
    }
    let mut file = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(exclude)
        .map_err(|source| failed(root, "cannot open Git exclude", source))?;
    file.write_all(&append)
        .and_then(|()| file.sync_all())
        .map_err(|source| failed(root, "cannot write Git exclude", source))
}

/// Keep `.vsd/` of the working copy at `root` out of Git, if it is in a Git
/// work tree. Called before anything is read from or written to `.vsd/`, so
/// a work tree initialized later is protected by the next command.
pub(super) fn protect(root: &Path) -> Result<(), PrivateError> {
    // A root can contain aliases. Git paths and rules must describe the
    // physical work tree that owns the directory.
    let physical = match root.canonicalize() {
        Ok(value) => value,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            let reason = format!("cannot resolve the Project root: {source}");
            return Err(failed(root, reason, source));
        }
    };
    let root = physical.as_path();
    if !has_worktree_marker(root) {
        return Ok(());
    }
    let top = git_path(
        root,
        git_output(root, &["rev-parse".as_ref(), "--show-toplevel".as_ref()])?,
    )?;
    let relative = root
        .strip_prefix(&top)
        .map_err(|source| failed(root, "Project is outside its Git worktree", source))?;
    let tracked = git_output(
        root,
        &[
            "ls-files".as_ref(),
            "-z".as_ref(),
            "--".as_ref(),
            Path::new(".vsd").as_os_str(),
        ],
    )?;
    if !tracked.is_empty() {
        return Err(refused(
            root,
            "tracked .vsd/ must be removed from version control explicitly",
        ));
    }
    let exclude = git_path(
        root,
        git_output(
            root,
            &[
                "rev-parse".as_ref(),
                "--git-path".as_ref(),
                "info/exclude".as_ref(),
            ],
        )?,
    )?;
    let exclude = if exclude.is_absolute() {
        exclude
    } else {
        root.join(exclude)
    };
    append_exclusion(root, &exclude, &literal_exclude_rule(root, relative)?)?;
    // The rule is there; what counts is what Git does with every rule: a
    // `.gitignore` takes precedence over `info/exclude`, and a negation
    // there (or after the rule) would leave `.vsd/` open to `git add`.
    if !ignored(root)? {
        return Err(refused(
            root,
            "another Git ignore rule re-includes .vsd/ (`git check-ignore -v --no-index \
             .vsd/context.toml` names it); remove it, so that private files cannot be committed",
        ));
    }
    Ok(())
}

/// Whether Git, with all its ignore rules, ignores what is under `.vsd/`
/// of `root`: a rule may re-include the directory as long as its own
/// `.gitignore` still ignores every file in it.
fn ignored(root: &Path) -> Result<bool, PrivateError> {
    let status = git_in(root)
        .args([
            "check-ignore",
            "-q",
            "--no-index",
            "--",
            ".vsd/context.toml",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|source| failed(root, "cannot run Git check-ignore for .vsd/", source))?;
    match status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        Some(_) | None => Err(refused(
            root,
            format!("Git check-ignore failed for .vsd/: {status}"),
        )),
    }
}

/// Whether the repository of `root` says that `earlier` came before `later`.
/// It says nothing about commits it does not have.
pub(crate) fn came_before(root: &Path, earlier: &GitCommit, later: &GitCommit) -> bool {
    earlier != later
        && git_in(root)
            .args(["merge-base", "--is-ancestor"])
            .args([earlier.as_str(), later.as_str()])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
}

/// The commit a file is delivered from, with what the repository says about
/// `last`, the commit delivered before. `None` for a file that is not in a
/// commit as it is now: nobody can say which of two such files is newer.
pub(crate) fn commit_of(file: &Path, last: Option<&GitCommit>) -> Option<Commit> {
    let root = match file.parent() {
        Some(parent) if parent != Path::new("") => parent,
        Some(_) | None => Path::new("."),
    };
    let name = file.file_name()?;
    let run = |args: &[&OsStr]| {
        let output = git_in(root).args(args).output().ok()?;
        let text = String::from_utf8(output.stdout).ok()?;
        Some((output.status.code()?, text.trim().to_owned()))
    };
    let git = |args: &[&str]| run(&args.iter().map(OsStr::new).collect::<Vec<_>>());
    let succeeds = |answer: Option<(i32, String)>| answer.is_some_and(|(code, _)| code == 0);
    let tracked = ["ls-files", "--error-unmatch", "--"].map(OsStr::new);
    let as_committed = ["diff", "--quiet", "HEAD", "--"].map(OsStr::new);
    for args in [&tracked[..], &as_committed[..]] {
        if !succeeds(run(&[args, &[name]].concat())) {
            return None;
        }
    }
    let (_, head) = git(&["rev-parse", "HEAD"])?;
    let last = match last {
        None => LastDelivered::None,
        Some(last) => {
            let known = succeeds(git(&["cat-file", "-e", &format!("{last}^{{commit}}")]));
            let ancestor = git(&["merge-base", "--is-ancestor", last.as_str(), "HEAD"]);
            let shallow = git(&["rev-parse", "--is-shallow-repository"]);
            match ancestor {
                Some((0, _)) => LastDelivered::Included(last.clone()),
                // In a shallow clone the way to an older commit is cut.
                Some((1, _)) if known && shallow.is_some_and(|(_, text)| text == "false") => {
                    LastDelivered::NotIncluded(last.clone())
                }
                Some(_) | None => LastDelivered::Unknown(last.clone()),
            }
        }
    };
    Some(Commit {
        id: GitCommit::new(&head).ok()?,
        last,
    })
}
