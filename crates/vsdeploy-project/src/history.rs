//! What the Git repository of a Project says about the order of its commits.
use crate::{
    Bundle, Checks,
    capture::{SourceOptions, capture, git::git_in},
};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    path::{Path, PathBuf},
    time::Duration,
};
use vsdeploy_domain::{
    RelativePath,
    release::GitCommit,
    settings::{Commit, LastDelivered},
    source::InventoryEntry,
};

/// Whether the repository of `root` says that `earlier` came before `later`.
/// It says nothing about commits it does not have.
pub fn came_before(root: &Path, earlier: &GitCommit, later: &GitCommit) -> bool {
    earlier != later
        && git_in(root)
            .args(["merge-base", "--is-ancestor"])
            .args([earlier.as_str(), later.as_str()])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
}

/// What the repository says of the code in a directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkout {
    /// `None` when no branch is checked out.
    pub branch: Option<String>,
    pub commit: GitCommit,
    /// The files of the code that this commit does not have as they are
    /// here, or has and they are not here.
    pub uncommitted: usize,
}

/// How long Git may take to say it. It answers from its own files, but a
/// partial clone fetches what it lacks, and what it says is for a person only.
const GIT_ANSWERS_WITHIN: Duration = Duration::from_secs(10);

/// Git did not say in time what it knows of a directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoAnswer;

/// What `work` answers within `limit`. One that hangs is left on a thread of
/// its own, which does not keep the process from ending.
async fn within<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, NoAnswer> {
    let (send, answer) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || drop(send.send(work())));
    match tokio::time::timeout(limit, answer).await {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(_)) | Err(_) => Err(NoAnswer),
    }
}

/// Which commit the sources in `bundle`, captured from the directory `root`,
/// are of. `None` without a repository or a commit.
pub async fn checkout(
    root: PathBuf,
    bundle: &Bundle,
    checks: Checks,
) -> Result<Option<Checkout>, NoAnswer> {
    let generated = bundle.inventory.generated();
    let here: BTreeMap<RelativePath, InventoryEntry> = bundle
        .inventory
        .files()
        .iter()
        .filter(|(path, _)| !generated.contains(*path))
        .map(|(path, entry)| (path.clone(), *entry))
        .collect();
    within(GIT_ANSWERS_WITHIN, move || {
        checkout_sync(&root, &here, checks)
    })
    .await
}

fn checkout_sync(
    root: &Path,
    here: &BTreeMap<RelativePath, InventoryEntry>,
    checks: Checks,
) -> Option<Checkout> {
    let git = |args: &[&str]| {
        let mut command = git_in(root);
        let output = command.args(args).stderr(std::process::Stdio::null());
        let output = output.output().ok()?;
        let text = String::from_utf8(output.stdout).ok()?;
        output.status.success().then(|| text.trim().to_owned())
    };
    let commit = GitCommit::new(&git(&["rev-parse", "--verify", "HEAD^{commit}"])?).ok()?;
    let options = SourceOptions {
        revision: Some(commit.to_string()),
    };
    // A commit that has no Project here, or one that could not be published,
    // has none of these files as code.
    let there = capture(root, &options, checks).map(|capture| capture.files);
    let there: BTreeMap<RelativePath, InventoryEntry> = there
        .unwrap_or_default()
        .into_iter()
        .map(|(path, file)| (path, InventoryEntry::of(file.mode, &file.bytes)))
        .collect();
    let differs =
        |(path, entry): &(&RelativePath, &InventoryEntry)| there.get(*path) != Some(*entry);
    let changed = here.iter().filter(differs).count();
    let gone = there
        .keys()
        .filter(|path| !here.contains_key(*path))
        .count();
    Some(Checkout {
        branch: git(&["symbolic-ref", "--short", "-q", "HEAD"]),
        commit,
        uncommitted: changed + gone,
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(root: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn last(path: &Path, delivered: Option<&GitCommit>) -> Option<LastDelivered> {
        commit_of(path, delivered).map(|commit| commit.last)
    }

    /// A Git that hangs does not hold the deploy.
    #[tokio::test]
    async fn an_answer_is_waited_for_only_so_long() {
        let limit = Duration::from_millis(50);
        let (blocks, waits) = std::sync::mpsc::channel::<()>();
        let silent = within(limit, move || waits.recv().is_ok()).await;
        assert_eq!(silent, Err(NoAnswer));
        drop(blocks);
        assert_eq!(within(Duration::from_mins(1), || 1).await, Ok(1));
    }

    #[test]
    fn a_repository_says_which_commit_came_before() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        git(root, &["init", "-q"]);
        let commit = |message| {
            std::fs::write(root.join("file"), message).unwrap();
            git(root, &["add", "."]);
            git(root, &["commit", "-qm", message]);
            GitCommit::new(&git(root, &["rev-parse", "HEAD"])).unwrap()
        };
        let (first, second) = (commit("one"), commit("two"));
        assert!(came_before(root, &first, &second));
        assert!(!came_before(root, &second, &first));
        assert!(!came_before(root, &first, &first));
        let unknown: GitCommit = "0123456789012345678901234567890123456789".parse().unwrap();
        assert!(!came_before(root, &unknown, &second));
    }

    #[test]
    fn a_file_is_ordered_by_its_commit_and_the_last_one_delivered() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let path = root.join("web.toml");
        std::fs::write(&path, "one").unwrap();
        assert_eq!(last(&path, None), None, "no repository");
        git(root, &["init", "-q", "-b", "main"]);
        assert_eq!(last(&path, None), None, "not committed");
        let commit = |text: &str| {
            std::fs::write(&path, text).unwrap();
            git(root, &["add", "."]);
            git(root, &["commit", "-qm", text]);
            GitCommit::new(&git(root, &["rev-parse", "HEAD"])).unwrap()
        };
        let one = commit("one");
        let two = commit("two");
        assert_eq!(last(&path, None), Some(LastDelivered::None));
        assert_eq!(
            last(&path, Some(&one)),
            Some(LastDelivered::Included(one.clone()))
        );
        assert_eq!(
            last(&path, Some(&two)),
            Some(LastDelivered::Included(two.clone()))
        );
        std::fs::write(&path, "changed").unwrap();
        assert_eq!(last(&path, Some(&two)), None, "not as committed");
        git(root, &["checkout", "-q", "-f", one.as_str()]);
        assert_eq!(
            last(&path, Some(&two)),
            Some(LastDelivered::NotIncluded(two))
        );
        let foreign = GitCommit::new(&"a".repeat(40)).unwrap();
        assert_eq!(
            last(&path, Some(&foreign)),
            Some(LastDelivered::Unknown(foreign))
        );
        // A shallow clone does not know the way to older commits.
        git(root, &["checkout", "-q", "main", "--force"]);
        let clone = root.join("clone");
        let url = format!("file://{}", root.display());
        git(root, &["clone", "-q", "--depth", "1", &url, "clone"]);
        assert_eq!(
            last(&clone.join("web.toml"), Some(&one)),
            Some(LastDelivered::Unknown(one))
        );
    }
}
