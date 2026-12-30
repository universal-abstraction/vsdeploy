//! What a publish takes from a Project directory, what it refuses and how it
//! says so.
use super::{checks, commit, git};
use crate::{self as project, ConfigurationStatus, ProjectError, SourceOptions};
use std::{
    fs,
    os::unix::{
        ffi::OsStrExt,
        fs::{PermissionsExt, symlink},
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// A Project of one service with the given `[sources]` and further sections.
struct App(tempfile::TempDir);
impl App {
    fn new(include: &str, more: &str) -> Self {
        let app = Self(tempfile::tempdir().unwrap());
        app.write(
            "deploy/.project-id",
            "11111111-1111-4111-8111-111111111111\n",
        );
        app.write("Containerfile", "FROM docker.io/library/alpine:3.22\n");
        app.write(
            "deploy/project.toml",
            &format!(
                r#"schema = 4
[project]
name = "app"
version = "1"
[artifacts.app]
kind = "oci-image"
image = "docker.io/library/alpine:3.22@sha256:{}"
[services.web]
artifact = "app"
limits = {{ memory = "64m" }}
[sources]
include = ["deploy/**", {include}]
{more}"#,
                "0".repeat(64)
            ),
        );
        app
    }
    fn root(&self) -> PathBuf {
        self.0.path().to_path_buf()
    }
    fn at(&self, path: &str) -> PathBuf {
        self.0.path().join(path)
    }
    fn write(&self, path: &str, text: &str) {
        let path = self.at(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fn committed(self) -> Self {
        git(self.0.path(), &["init", "-q"]);
        commit(self.0.path());
        self
    }
    async fn files(&self, options: SourceOptions) -> Vec<String> {
        let inspection = project::inspect(self.root(), options, checks())
            .await
            .unwrap();
        let sources = inspection.files.iter().map(ToString::to_string);
        sources
            .filter(|path| !path.starts_with("deploy/"))
            .collect()
    }
    async fn refusal(&self, options: SourceOptions) -> ProjectError {
        project::inspect(self.root(), options, checks())
            .await
            .unwrap_err()
    }
    async fn bundle(&self) -> project::Result<project::Bundle> {
        project::bundle(self.root(), directory(), checks()).await
    }
    /// The mode and the bytes of a member of the bundle.
    fn member(bundle: &project::Bundle, path: &str) -> (u32, u64) {
        let mut archive = tar::Archive::new(fs::File::open(&bundle.path).unwrap());
        let entry = archive
            .entries()
            .unwrap()
            .map(Result::unwrap)
            .find(|entry| entry.path().unwrap() == Path::new(path))
            .unwrap();
        (entry.header().mode().unwrap(), entry.size())
    }
}
fn directory() -> SourceOptions {
    SourceOptions::default()
}
fn head() -> SourceOptions {
    SourceOptions {
        revision: Some("HEAD".into()),
    }
}
fn prepared(outputs: &str, script: &str) -> String {
    format!(
        "[prepare]\ncommand = [\"sh\", \"-c\", '''{script}''']\noutputs = [{outputs}]\ntimeout = \"1s\"\n"
    )
}

#[tokio::test]
async fn what_no_pattern_selects_does_not_stop_a_capture() {
    let app = App::new("\"*.txt\", \"*/*.txt\"", "");
    app.write("a.txt", "a");
    app.write("we\\ird", "");
    app.write("sub/b.txt", "b");
    fs::write(
        app.0
            .path()
            .join(std::ffi::OsStr::from_bytes(b"latin-\xe9")),
        "",
    )
    .unwrap();
    symlink("a.txt", app.at("link")).unwrap();
    symlink("sub", app.at("linked")).unwrap();
    fs::create_dir(app.at("directory.txt")).unwrap();
    assert_eq!(app.files(directory()).await, ["a.txt", "sub/b.txt"]);
    // A file could be meant below the link, so `check` tells it is passed.
    let inspection = project::inspect(app.root(), directory(), checks())
        .await
        .unwrap();
    let said = &inspection.configuration.advice;
    assert!(
        said.iter()
            .any(|line| line.starts_with("linked is a symbolic link")),
        "{said:?}"
    );
    let app = app.committed();
    assert_eq!(app.files(head()).await, ["a.txt", "sub/b.txt"]);
}

#[tokio::test]
async fn every_refused_source_is_named_at_once() {
    let app = App::new("\"app/**\", \"web\"", "");
    app.write("app/.env", "A=1");
    app.write("app/we\\ird", "");
    app.write(
        "app/settings.json",
        "{\n\"api_key\": \"sk_live_abcdefghijklmnop12\"}",
    );
    app.write("web/index.html", "");
    symlink("settings.json", app.at("app/link")).unwrap();
    let app = app.committed();
    for options in [directory(), head()] {
        let error = app.refusal(options).await;
        assert_eq!(error.code(), "project_source");
        let problems = error.problems();
        assert_eq!(problems.len(), 5, "{problems:#?}");
        for part in [
            "app/.env cannot be published: an .env file",
            "app/link cannot be published: it is a symbolic link",
            "app/settings.json cannot be published: line 2 gives `api_key`",
            "\"app/we\\\\ird\" cannot be published",
            "web is a directory; to publish its files, write \"web/**\"",
        ] {
            assert!(problems.iter().any(|line| line.contains(part)), "{part}");
        }
        assert!(!error.to_string().contains("sk_live"));
    }
}

#[tokio::test]
async fn git_says_why_a_revision_cannot_be_read() {
    let app = App::new("\"a\"", "");
    let error = app.refusal(head()).await.to_string();
    assert!(error.contains("not a git repository"), "{error}");
    let app = app.committed();
    let revision = Some("no-such-tag".into());
    let error = app.refusal(SourceOptions { revision }).await.to_string();
    assert!(error.contains("no-such-tag"), "{error}");
}

#[tokio::test]
async fn a_check_refuses_what_a_publish_refuses() {
    // The list of these files is larger than an inventory may be.
    let app = App::new("\"many/**\"", "");
    let long = ["d"; 4].map(|part| part.repeat(250)).join("/");
    fs::create_dir_all(app.at(&format!("many/{long}"))).unwrap();
    for number in 0..4100 {
        fs::write(app.at(&format!("many/{long}/{number}")), "").unwrap();
    }
    let inspection = project::inspect(app.root(), directory(), checks())
        .await
        .unwrap();
    assert_eq!(
        inspection.configuration.status,
        ConfigurationStatus::Invalid
    );
    assert!(
        inspection.configuration.problems[0].contains("the list of 4102 source files"),
        "{:?}",
        inspection.configuration.problems
    );
    assert!(app.bundle().await.is_err());
}

#[tokio::test]
async fn a_health_check_of_the_containerfile_alone_is_warned_about() {
    let app = App::new("\"Containerfile\"", "");
    let manifest = fs::read_to_string(app.at("deploy/project.toml")).unwrap();
    let image = manifest
        .lines()
        .find(|line| line.starts_with("image"))
        .unwrap();
    let build = "build = { context = \".\", file = \"Containerfile\", pull = \"refresh\", memory = \"512m\", cpus = 1.0 }";
    app.write("deploy/project.toml", &manifest.replace(image, build));
    for (text, warned) in [
        (
            "FROM docker.io/library/alpine:3.22\nHEALTHCHECK CMD true\n",
            true,
        ),
        (
            "FROM docker.io/library/alpine:3.22\nHEALTHCHECK NONE\n",
            false,
        ),
    ] {
        app.write("Containerfile", text);
        let inspection = project::inspect(app.root(), directory(), checks())
            .await
            .unwrap();
        let report = inspection.configuration;
        assert_eq!(report.status, ConfigurationStatus::Configured, "{report:?}");
        let said = report
            .advice
            .iter()
            .any(|line| line.contains("HEALTHCHECK of Containerfile"));
        assert_eq!(said, warned, "{report:?}");
    }
}

/// A module next to a published one is easily left out of `include`; what
/// is excluded, or is of another kind, was left out on purpose.
#[tokio::test]
async fn a_file_like_the_published_ones_next_to_them_is_warned_about() {
    let app = App::new("\"app.py\", \"lib/a.py\"", "");
    for file in [
        "app.py",
        "helpers.py",
        "README.md",
        "lib/a.py",
        "lib/b.py",
        "tests/t.py",
    ] {
        app.write(file, "");
    }
    let advice = async || {
        let inspected = project::inspect(app.root(), directory(), checks()).await;
        inspected.unwrap().configuration.advice.join("\n")
    };
    let told = advice().await;
    assert!(
        told.contains("are: helpers.py, lib/b.py; add them to include"),
        "{told}"
    );
    let manifest = fs::read_to_string(app.at("deploy/project.toml")).unwrap();
    let excluded = "exclude = [\"helpers.py\", \"lib/b.py\"]\n";
    app.write(
        "deploy/project.toml",
        &manifest.replace("[sources]\n", &format!("[sources]\n{excluded}")),
    );
    assert_eq!(advice().await, "");
}

/// Adding a symbolic link to `include` would only be refused.
#[tokio::test]
async fn a_link_next_to_the_published_files_is_not_recommended() {
    let app = App::new("\"app.py\"", "");
    app.write("app.py", "");
    symlink("app.py", app.at("helpers.py")).unwrap();
    let app = app.committed();
    for source in [directory(), head()] {
        let inspected = project::inspect(app.root(), source, checks()).await;
        assert_eq!(inspected.unwrap().configuration.advice.join("\n"), "");
    }
}

/// Nothing has checked the name of a file that is not published.
#[tokio::test]
async fn a_warning_shows_the_control_characters_of_a_name() {
    let app = App::new("\"app.py\"", "");
    app.write("app.py", "");
    app.write("\u{1b}[2Jhelpers.py", "");
    let inspected = project::inspect(app.root(), directory(), checks()).await;
    let advice = inspected.unwrap().configuration.advice.join("\n");
    assert!(
        advice.contains("are: \\u{1b}[2Jhelpers.py; add"),
        "{advice}"
    );
}

/// A Release that CI published from a commit has the very package a clean
/// directory at that commit has, once the archive names the commit.
#[tokio::test]
async fn a_directory_is_recognised_as_the_code_of_a_commit() {
    let app = App::new("\"a\", \"b\"", "");
    app.write("a", "a");
    app.write("b", "b");
    let app = app.committed();
    let released = project::bundle(app.root(), head(), checks()).await.unwrap();
    let vsdeploy_domain::release::SourceProvenance::Git { commit } = released.inventory.source()
    else {
        panic!("the bundle of a commit names it");
    };
    let here = app.bundle().await.unwrap();
    assert_ne!(here.digest, released.digest);
    assert_eq!(here.digest_as_commit(commit).unwrap(), released.digest);
    app.write("b", "other");
    let here = app.bundle().await.unwrap();
    assert_ne!(here.digest_as_commit(commit).unwrap(), released.digest);
}

/// Only what is published counts: neither a file no pattern selects nor the
/// output of a preparation is an uncommitted change of the code.
#[tokio::test]
async fn a_directory_says_which_commit_it_is_and_what_is_not_in_it() {
    let app = App::new("\"a\", \"b\", \"c\"", "");
    for name in ["a", "b", "c"] {
        app.write(name, name);
    }
    let bundle = app.bundle().await.unwrap();
    assert_eq!(
        project::checkout(app.root(), &bundle, checks()).await,
        Ok(None)
    );
    let app = app.committed();
    git(&app.root(), &["checkout", "-q", "-b", "feature/x"]);
    app.write("notes", "not published");
    let clean = project::checkout(app.root(), &app.bundle().await.unwrap(), checks())
        .await
        .unwrap();
    let clean = clean.unwrap();
    assert_eq!(clean.branch.as_deref(), Some("feature/x"));
    assert_eq!(clean.uncommitted, 0);
    app.write("a", "edited");
    fs::remove_file(app.at("c")).unwrap();
    let edited = project::checkout(app.root(), &app.bundle().await.unwrap(), checks())
        .await
        .unwrap();
    assert_eq!(edited.unwrap().uncommitted, 2);
    commit(&app.root());
    git(&app.root(), &["checkout", "-q", "--detach"]);
    let detached = project::checkout(app.root(), &app.bundle().await.unwrap(), checks())
        .await
        .unwrap();
    let detached = detached.unwrap();
    assert_eq!((detached.branch, detached.uncommitted), (None, 0));
    assert_ne!(detached.commit, clean.commit);
}

#[tokio::test]
async fn a_failed_preparation_shows_its_status_and_the_end_of_its_output() {
    let script =
        "yes filler | head -n 9000; printf \"\\033[31mno module foo\\033[0m\\n\" >&2; exit 7";
    let app = App::new("\"a\"", &prepared("\"out\"", script));
    let error = app.bundle().await.unwrap_err();
    assert_eq!(error.code(), "project_prepare");
    let text = error.to_string();
    assert!(text.contains("exit status: 7"), "{text}");
    assert!(text.ends_with("filler\nno module foo"), "{text}");
    assert!(text.len() < 5000);
}

#[tokio::test]
async fn nothing_a_preparation_started_outlives_it() {
    let marks = tempfile::tempdir().unwrap();
    let mark = marks.path().join("mark").display().to_string();
    // One ends by the timeout, one by itself; a child of each would write.
    for (end, fails) in [("sleep 30", true), ("true", false)] {
        let script = format!("(sleep 2; touch {mark}) & echo x > \"$VSDEPLOY_OUTPUT/out\"; {end}");
        let app = App::new("\"a\"", &prepared("\"out\"", &script));
        assert_eq!(app.bundle().await.is_err(), fails);
    }
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(!Path::new(&mark).exists());
}

#[tokio::test]
async fn a_dropped_bundle_stops_its_preparation() {
    let marks = tempfile::tempdir().unwrap();
    let (started, late) = (marks.path().join("started"), marks.path().join("late"));
    let script = format!(
        "pwd > {}; sleep 0.8; touch {}",
        started.display(),
        late.display()
    );
    let app = App::new("\"a\"", &prepared("\"out\"", &script));
    let begun = Instant::now();
    tokio::select! {
        _ = app.bundle() => panic!("the bundle ended first"),
        () = async {
            while !fs::read_to_string(&started).is_ok_and(|text| text.ends_with('\n')) {
                assert!(begun.elapsed() < Duration::from_secs(20));
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        } => {}
    }
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(!late.exists());
    let workspace = fs::read_to_string(&started).unwrap();
    assert!(!Path::new(workspace.trim()).exists());
}

#[tokio::test]
async fn an_output_keeps_its_execute_bit_and_obeys_the_rules_of_sources() {
    let script = "cd \"$VSDEPLOY_OUTPUT\"; mkdir out; echo x > out/tool; chmod 755 out/tool; \
                  echo x > out/ca.pem; echo x > out/data";
    let step = prepared("\"out\"", script);
    let app = App::new("\"a\"", &step);
    let text = app.bundle().await.unwrap_err().to_string();
    assert!(
        text.contains("output out/ca.pem cannot be published"),
        "{text}"
    );
    let app = App::new("\"a\"", &format!("allow = [\"out/**\"]\n{step}"));
    let bundle = app.bundle().await.unwrap();
    assert_eq!(App::member(&bundle, "out/tool"), (0o755, 2));
    assert_eq!(App::member(&bundle, "out/data"), (0o644, 2));
}

#[tokio::test]
async fn an_output_is_never_inside_a_captured_file() {
    let script = "mkdir \"$VSDEPLOY_OUTPUT/app\"; echo x > \"$VSDEPLOY_OUTPUT/app/index\"";
    let app = App::new("\"app\"", &prepared("\"app\", \"other\"", script));
    app.write("app", "");
    let error = app.bundle().await.unwrap_err();
    let [inside, absent] = error.problems() else {
        panic!("{error}")
    };
    assert!(
        inside.contains("both a source file and a directory"),
        "{inside}"
    );
    assert!(
        absent.contains("did not write its output other"),
        "{absent}"
    );
}

#[tokio::test]
async fn new_files_have_the_permissions_of_the_umask() {
    let app = tempfile::tempdir().unwrap();
    project::init(app.path().into(), Some("app".into()), checks())
        .await
        .unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let plain = app.path().join("plain");
    fs::write(&plain, "").unwrap();
    assert_eq!(mode(&app.path().join("deploy/project.toml")), mode(&plain));
}

#[tokio::test]
async fn a_directory_whose_name_is_no_project_name_asks_for_one() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("n".repeat(200));
    fs::create_dir(&root).unwrap();
    let error = project::init(root, None, checks()).await.unwrap_err();
    assert!(
        error.to_string().contains("give it another name"),
        "{error}"
    );
}
