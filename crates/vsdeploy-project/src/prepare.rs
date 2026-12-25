//! The explicit preparation step: run once while bundling, in an isolated copy
//! of the captured sources; its outputs join the archive and cannot replace
//! captured files.
use super::{
    capture::{Budget, Files, SourceFile},
    filesystem::Directory,
    policy,
};
use crate::{Problems, ProjectError, Result, error::preparation};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use vsdeploy_domain::{
    RelativePath,
    check::clean_output,
    manifest::{PrepareStep, SourcePatterns},
    source::{FileMode, file_or_directory},
};

const DEFAULT_TIMEOUT: Duration = Duration::from_mins(2);

/// The newest bytes of a failed command's output that its error shows.
const OUTPUT_SHOWN: u64 = 4096;

/// Run `prepare` over `files` and add its outputs; returns their paths.
/// `patterns` allow the private names the Project publishes on purpose.
pub(super) fn run(
    prepare: &PrepareStep,
    patterns: &SourcePatterns,
    files: &mut Files,
    stopped: &AtomicBool,
) -> Result<BTreeSet<RelativePath>> {
    let workspace = tempfile::tempdir()?;
    let output = tempfile::tempdir()?;
    materialize(workspace.path(), files)?;
    execute(prepare, workspace.path(), output.path(), stopped)?;
    let mut outputs = Outputs {
        root: Directory::open(output.path())?,
        patterns,
        captured: files,
        budget: Budget::of(files)?,
        files: Files::new(),
        refused: Vec::new(),
    };
    for path in prepare.outputs() {
        if output
            .path()
            .join(path.as_str())
            .symlink_metadata()
            .is_err()
        {
            outputs.refused.push(format!(
                "[prepare] did not write its output {path} to the directory $VSDEPLOY_OUTPUT"
            ));
            continue;
        }
        outputs.collect(path.as_str())?;
    }
    let (generated, refused) = (outputs.files, outputs.refused);
    if !refused.is_empty() {
        return Err(ProjectError::Preparation(Problems::new(refused)));
    }
    if generated.is_empty() {
        return Err(preparation("the outputs of [prepare] hold no file"));
    }
    let paths = generated.keys().cloned().collect();
    files.extend(generated);
    Ok(paths)
}

fn materialize(workspace: &Path, files: &Files) -> Result<()> {
    for (name, file) in files {
        let path = workspace.join(name.as_str());
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, &file.bytes)?;
        fs::set_permissions(path, fs::Permissions::from_mode(file.mode.bits()))?;
    }
    Ok(())
}

/// The command as the leader of its own process group: what it started
/// ends with it, however it ends. A terminal's Ctrl-C does not reach the
/// group, so `stopped` ends it.
struct Group(Child);
impl Group {
    fn id(&self) -> Option<Pid> {
        i32::try_from(self.0.id()).ok().and_then(Pid::from_raw)
    }
    /// Whether the leader has ended. It is not reaped, so nothing else can
    /// take the group's number before the group is killed.
    fn ended(&self) -> Result<bool> {
        let Some(id) = self.id() else {
            return Ok(true);
        };
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        Ok(waitid(WaitId::Pid(id), options)?.is_some())
    }
    fn end(&mut self) -> std::io::Result<ExitStatus> {
        if let Some(id) = self.id() {
            let _ = kill_process_group(id, Signal::KILL);
        }
        self.0.wait()
    }
}

fn execute(
    prepare: &PrepareStep,
    workspace: &Path,
    output: &Path,
    stopped: &AtomicBool,
) -> Result<()> {
    let log = tempfile::tempfile()?;
    let program = prepare.command().program();
    let mut group = Group(
        Command::new(program)
            .args(prepare.command().args())
            .current_dir(workspace)
            .env("VSDEPLOY_OUTPUT", output)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log.try_clone()?))
            .process_group(0)
            .spawn()
            .map_err(|error| preparation(format!("[prepare] cannot run {program}: {error}")))?,
    );
    let timeout = prepare.timeout().unwrap_or(DEFAULT_TIMEOUT);
    let deadline = Instant::now() + timeout;
    let watched = loop {
        match group.ended() {
            Ok(false) => {}
            ended => break ended,
        }
        if stopped.load(Ordering::Relaxed) {
            break Err(ProjectError::Interrupted);
        }
        if Instant::now() > deadline {
            break Ok(false);
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let status = group.end()?;
    let reason = match watched? {
        true if status.success() => return Ok(()),
        true => format!("failed ({status})"),
        false => format!(
            "ran longer than {} seconds; [prepare].timeout sets the limit",
            timeout.as_secs()
        ),
    };
    let shown = newest(log)?;
    let shown = if shown.is_empty() {
        "it printed nothing".to_owned()
    } else {
        format!("the end of its output:\n{shown}")
    };
    Err(preparation(format!(
        "[prepare] {program} {reason}; {shown}"
    )))
}

/// The end of the command's output, from the start of a line, safe to print.
fn newest(mut log: File) -> Result<String> {
    let size = log.metadata()?.len();
    let start = size.saturating_sub(OUTPUT_SHOWN);
    log.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    log.take(OUTPUT_SHOWN).read_to_end(&mut bytes)?;
    let text = clean_output(&String::from_utf8_lossy(&bytes));
    let whole = match text.split_once('\n') {
        Some((_, rest)) if start > 0 => rest,
        _ => &text,
    };
    Ok(whole.trim_end().to_owned())
}

struct Outputs<'a> {
    root: Directory,
    patterns: &'a SourcePatterns,
    captured: &'a Files,
    budget: Budget,
    files: Files,
    refused: Vec<String>,
}
impl Outputs<'_> {
    fn collect(&mut self, name: &str) -> Result<()> {
        let metadata = self.root.metadata(name)?;
        if metadata.is_dir() {
            for child in self.root.directory(name)?.names()? {
                let path = format!("{name}/{}", child.to_string_lossy());
                if child.to_str().is_some() && RelativePath::new(&path).is_ok() {
                    self.collect(&path)?;
                } else {
                    self.refuse(
                        &path,
                        "its name is no UTF-8 path without `\\` and control characters",
                    );
                }
            }
            return Ok(());
        }
        let path = RelativePath::new(name)?;
        if self.files.contains_key(&path) {
            return Ok(());
        }
        let taken = file_or_directory(self.captured, &path);
        if metadata.is_symlink() {
            self.refuse(name, "it is a symbolic link");
        } else if !metadata.is_file() {
            self.refuse(name, "it is not a regular file");
        } else if self.captured.contains_key(&path) {
            self.refuse(
                name,
                "a captured source has the same path; exclude that one in [sources]",
            );
        } else if let Err(rule) = taken {
            self.refuse(name, &rule.to_string());
        } else {
            self.read(name, path, metadata.len())?;
        }
        Ok(())
    }

    fn read(&mut self, name: &str, path: RelativePath, size: u64) -> Result<()> {
        self.budget.admit(name, size)?;
        let (bytes, identity) = self.root.read(name, size)?;
        if let Some(rule) = private(name, &bytes, self.patterns.allows(name)) {
            self.refuse(name, &rule);
            return Ok(());
        }
        let file = SourceFile {
            bytes,
            mode: FileMode::from_bits(identity.mode),
        };
        self.files.insert(path, file);
        Ok(())
    }

    fn refuse(&mut self, name: &str, rule: &str) {
        self.refused.push(format!(
            "the [prepare] output {} cannot be published: {rule}",
            name.escape_debug()
        ));
    }
}

/// The rule that keeps an output private. The only exception to the rules of
/// captured files: a freshly generated database may be an output.
fn private(name: &str, bytes: &[u8], allowed: bool) -> Option<String> {
    let database = Path::new(name)
        .extension()
        .is_some_and(|extension| ["db", "sqlite", "sqlite3"].iter().any(|e| extension == *e));
    let (path, content) = if database {
        let content = bytes.strip_prefix(b"SQLite format 3\0").unwrap_or(bytes);
        (format!("{name}.artifact"), content)
    } else {
        (name.to_owned(), bytes)
    };
    policy::path_rule(&path, allowed).or_else(|| policy::content_rule(content))
}
