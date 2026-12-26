//! `.vsd/` stays out of Git, whenever Git appears.
use super::*;
use crate::workdir::context::{Change, Context};
use std::os::unix::fs::PermissionsExt;
use std::{fs, path::Path};
use vsdeploy_domain::{StoreId, release::GitCommit};

fn git(root: &Path, args: &[&str]) {
    let output = super::git::git_in(root).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn working_copy(root: &Path) -> WorkingCopy {
    fs::create_dir_all(root).unwrap();
    WorkingCopy::new(root.to_path_buf(), ProjectId::generate()).unwrap()
}

/// Write something private: the journal with one Target in it.
fn choose(copy: &WorkingCopy) {
    let context = Context::of("test/main".parse().unwrap(), StoreId::generate());
    let change = Change::Use {
        context,
        operation: None,
    };
    copy.journal().unwrap().apply(&[change], true).unwrap();
}

fn ignored(root: &Path) {
    git(
        root,
        &["check-ignore", "--quiet", "--no-index", ".vsd/context.toml"],
    );
}

#[test]
fn aliases_and_parent_segments_protect_the_physical_worktree() {
    for alias in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let checkout = temp.path().join("checkout");
        fs::create_dir(&checkout).unwrap();
        git(&checkout, &["init", "-q"]);
        let physical = working_copy(&checkout.join("project"));
        let selected = if alias {
            let path = temp.path().join("alias");
            std::os::unix::fs::symlink(physical.root(), &path).unwrap();
            path
        } else {
            fs::create_dir(checkout.join("child")).unwrap();
            checkout.join("child/../project")
        };
        choose(&working_copy(&selected));
        ignored(physical.root());
        let exclude = fs::read_to_string(checkout.join(".git/info/exclude")).unwrap();
        assert_eq!(
            exclude
                .lines()
                .filter(|line| *line == "/project/.vsd/")
                .count(),
            1
        );
        assert!(!exclude.contains("/alias/") && !exclude.contains("/child/../"));
    }
}

#[test]
fn trailing_space_and_nested_literal_paths_are_protected_after_git_appears() {
    let temp = tempfile::tempdir().unwrap();
    let checkout = temp.path().join("checkout ");
    let top = working_copy(&checkout);
    choose(&top);
    git(top.root(), &["init", "-q"]);
    // The next command that touches `.vsd/` protects it.
    assert!(top.journal().unwrap().read().unwrap().is_some());
    ignored(top.root());
    let nested = working_copy(&checkout.join("space #![]?*\\"));
    choose(&nested);
    ignored(nested.root());
    let text = fs::read_to_string(checkout.join(".git/info/exclude")).unwrap();
    assert_eq!(text.lines().filter(|line| *line == "/.vsd/").count(), 1);
    assert_eq!(
        text.lines().filter(|line| line.ends_with("/.vsd/")).count(),
        2
    );
}

/// A Project that becomes a Git work tree only after `.vsd/` was written
/// offers none of it to `git add`, before any further vsd command runs.
#[test]
fn private_files_written_before_git_init_are_never_offered_to_git_add() {
    let temp = tempfile::tempdir().unwrap();
    let copy = working_copy(&temp.path().join("project"));
    choose(&copy);
    fs::write(copy.root().join("app.py"), "print()\n").unwrap();
    git(copy.root(), &["init", "-q"]);
    let output = super::git::git_in(copy.root())
        .args(["add", "--dry-run", "-A"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let offered = String::from_utf8(output.stdout).unwrap();
    assert!(offered.contains("app.py"), "{offered}");
    assert!(!offered.contains(".vsd"), "{offered}");
    let mode = fs::metadata(copy.root().join(".vsd/.gitignore"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o077, 0);
}

#[test]
fn git_path_records_preserve_whitespace_and_rules_escape_literal_components() {
    use super::git::{git_path, literal_exclude_rule};
    let root = Path::new("/project");
    assert_eq!(
        git_path(root, b"/checkout \n".to_vec()).unwrap(),
        Path::new("/checkout ")
    );
    assert_eq!(
        git_path(root, b"/checkout\n\n".to_vec()).unwrap(),
        Path::new("/checkout\n")
    );
    assert_eq!(
        git_path(root, b"info/exclude\r\n".to_vec()).unwrap(),
        Path::new("info/exclude\r")
    );
    for bad in [b"".as_slice(), b"/no-lf", b"\n", b"\xff\n"] {
        assert!(git_path(root, bad.to_vec()).is_err());
    }
    assert_eq!(
        literal_exclude_rule(root, Path::new("a #![]?*\\")).unwrap(),
        r"/a\ \#\!\[\]\?\*\\/.vsd/"
    );
    assert!(literal_exclude_rule(root, Path::new("a\nb")).is_err());
}

#[test]
fn the_exclusion_keeps_what_the_user_wrote_and_a_tracked_private_file_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let copy = working_copy(&temp.path().join("project"));
    choose(&copy);
    git(copy.root(), &["init", "-q"]);
    let exclude = copy.root().join(".git/info/exclude");
    fs::write(&exclude, "# preserve user data").unwrap();
    copy.journal().unwrap();
    let content = fs::read_to_string(&exclude).unwrap();
    assert_eq!(content, "# preserve user data\n/.vsd/\n");
    copy.journal().unwrap();
    assert_eq!(content, fs::read_to_string(exclude).unwrap());
    assert!(!copy.root().join(".gitignore").exists());
    git(copy.root(), &["add", "-f", ".vsd/context.toml"]);
    let refused = copy.journal().unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("tracked .vsd/ must be removed"),
        "{refused}"
    );
}

#[test]
fn linked_worktrees_keep_separate_private_directories() {
    let temp = tempfile::tempdir().unwrap();
    let first = working_copy(&temp.path().join("first"));
    fs::write(first.root().join("file"), "x").unwrap();
    git(first.root(), &["init", "-q"]);
    git(first.root(), &["add", "file"]);
    git(
        first.root(),
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "first",
        ],
    );
    let second_root = temp.path().join("second");
    git(
        first.root(),
        &[
            "worktree",
            "add",
            "-qb",
            "second",
            second_root.to_str().unwrap(),
        ],
    );
    let second = working_copy(&second_root);
    choose(&first);
    assert!(second.journal().unwrap().read().unwrap().is_none());
    choose(&second);
    ignored(first.root());
    ignored(second.root());
}

#[test]
fn a_root_must_be_absolute_and_dot_vsd_a_real_directory() {
    assert!(WorkingCopy::new("relative".into(), ProjectId::generate()).is_err());
    let temp = tempfile::tempdir().unwrap();
    let copy = working_copy(temp.path());
    fs::write(temp.path().join(".vsd"), "not a directory").unwrap();
    let refused = copy.journal().unwrap_err();
    assert!(refused.to_string().contains("real directory"), "{refused}");
    // One vsd did not make private is refused until it is.
    fs::remove_file(temp.path().join(".vsd")).unwrap();
    fs::create_dir(temp.path().join(".vsd")).unwrap();
    let mode = |bits| {
        fs::set_permissions(temp.path().join(".vsd"), fs::Permissions::from_mode(bits)).unwrap();
    };
    mode(0o770);
    let refused = copy.journal().unwrap_err();
    assert!(refused.to_string().contains("chmod 700 .vsd"), "{refused}");
    mode(0o750);
    assert!(copy.journal().is_err(), "readable by the group");
    mode(0o700);
    copy.journal().unwrap();
}

/// The rule in `info/exclude` is not enough when another rule re-includes
/// `.vsd/`: a negation in `.gitignore`, which Git reads with precedence, or
/// one after the rule in `info/exclude` itself. Private access is refused.
#[test]
fn a_rule_that_reincludes_the_private_directory_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let copy = working_copy(&temp.path().join("project"));
    choose(&copy);
    git(copy.root(), &["init", "-q"]);
    // Re-including the directory alone exposes nothing: its own
    // `.gitignore` still ignores every file in it.
    fs::write(copy.root().join(".gitignore"), "!/.vsd/\n").unwrap();
    copy.journal().unwrap();
    ignored(copy.root());
    let own = copy.root().join(".vsd/.gitignore");
    fs::write(&own, "!*\n").unwrap();
    let refused = copy.journal().unwrap_err();
    assert!(
        refused.to_string().contains("re-includes .vsd/"),
        "{refused}"
    );
    fs::remove_file(copy.root().join(".gitignore")).unwrap();
    fs::remove_file(&own).unwrap();
    copy.journal().unwrap();
    fs::write(&own, "!*\n").unwrap();
    let exclude = copy.root().join(".git/info/exclude");
    let mut rules = fs::read_to_string(&exclude).unwrap();
    rules.push_str("!/.vsd/\n");
    fs::write(&exclude, rules).unwrap();
    assert!(copy.journal().is_err(), "a later negation re-includes it");
}

/// Git is run for the working copy's own repository: variables a Git hook
/// or an editor passes on, which point Git elsewhere, are removed.
#[test]
fn git_runs_for_the_working_copys_repository_only() {
    let command = super::git::git_in(Path::new("/project"));
    let removed: Vec<_> = command
        .get_envs()
        .filter(|(_, value)| value.is_none())
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect();
    for variable in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
    ] {
        assert!(removed.iter().any(|name| name == variable), "{variable}");
    }
}

#[test]
fn a_repository_says_which_commit_came_before() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "-q"]);
    let commit = |message| {
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        let make = [
            "commit",
            "-q",
            "--allow-empty",
            "--no-gpg-sign",
            "-m",
            message,
        ];
        git(root, &[&who[..], &make].concat());
        let head = super::git::git_in(root)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        let head = String::from_utf8(head.stdout).unwrap();
        head.trim().parse::<GitCommit>().unwrap()
    };
    let (first, second) = (commit("one"), commit("two"));
    assert!(super::git::came_before(root, &first, &second));
    assert!(!super::git::came_before(root, &second, &first));
    assert!(!super::git::came_before(root, &first, &first));
    let unknown: GitCommit = "0123456789012345678901234567890123456789".parse().unwrap();
    assert!(!super::git::came_before(root, &unknown, &second));
}
