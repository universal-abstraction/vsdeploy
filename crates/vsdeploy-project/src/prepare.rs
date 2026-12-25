//! The explicit preparation step: run once while bundling, in an isolated copy
//! of the captured sources; its outputs join the archive and cannot replace
//! captured files.
use super::{
    capture::{Budget, Files, SourceFile},
    filesystem::Directory,
    policy,
};
use crate::{Result, error::preparation};
use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use vsdeploy_domain::{RelativePath, manifest::PrepareStep, source::FileMode};

const DEFAULT_TIMEOUT: Duration = Duration::from_mins(2);

/// Run `prepare` over `files` and add its outputs; returns their paths.
pub(super) fn run(prepare: &PrepareStep, files: &mut Files) -> Result<BTreeSet<RelativePath>> {
    let workspace = tempfile::tempdir()?;
    let output = tempfile::tempdir()?;
    materialize(workspace.path(), files)?;
    execute(prepare, workspace.path(), output.path())?;
    let mut outputs = Outputs {
        root: Directory::open(output.path())?,
        budget: Budget::of(files)?,
        files: Files::new(),
    };
    for path in prepare.outputs() {
        outputs.collect(path.as_str())?;
    }
    if outputs.files.is_empty() || outputs.files.keys().any(|path| files.contains_key(path)) {
        return Err(preparation(
            "Generated outputs are empty or overlap captured sources",
        ));
    }
    let generated = outputs.files.keys().cloned().collect();
    files.extend(outputs.files);
    Ok(generated)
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

fn execute(prepare: &PrepareStep, workspace: &Path, output: &Path) -> Result<()> {
    let log = tempfile::tempfile()?;
    let mut child = Command::new(prepare.command().program())
        .args(prepare.command().args())
        .current_dir(workspace)
        .env("VSDEPLOY_OUTPUT", output)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log))
        .spawn()?;
    let deadline = Instant::now() + prepare.timeout().unwrap_or(DEFAULT_TIMEOUT);
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(preparation("Application source preparation failed"))
            };
        }
        if Instant::now() > deadline {
            child.kill()?;
            let _ = child.wait();
            return Err(preparation("Application source preparation timed out"));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct Outputs {
    root: Directory,
    budget: Budget,
    files: Files,
}
impl Outputs {
    fn collect(&mut self, name: &str) -> Result<()> {
        let path = RelativePath::new(name)?;
        let metadata = self.root.metadata(name)?;
        if metadata.file_type().is_symlink() {
            return Err(preparation("Generated output links are forbidden"));
        }
        if metadata.is_dir() {
            for child in self.root.directory(name)?.names()? {
                let child = child
                    .into_string()
                    .map_err(|_| preparation("Prepare outputs must have UTF-8 names"))?;
                self.collect(&format!("{name}/{child}"))?;
            }
            return Ok(());
        }
        if !metadata.is_file() {
            return Err(preparation("Special generated output file"));
        }
        if self.files.contains_key(&path) {
            return Ok(());
        }
        let bytes = self.root.read(name, self.budget.remaining())?.0;
        if generated_private(name, &bytes) {
            return Err(preparation("Private generated output selected"));
        }
        self.budget.admit(bytes.len() as u64)?;
        let file = SourceFile {
            bytes,
            mode: FileMode::Regular,
        };
        self.files.insert(path, file);
        Ok(())
    }
}

/// The only policy exception: a freshly generated database file may be an output.
fn generated_private(name: &str, bytes: &[u8]) -> bool {
    let database = Path::new(name)
        .extension()
        .is_some_and(|extension| ["db", "sqlite", "sqlite3"].iter().any(|e| extension == *e));
    let (path, content) = if database {
        let content = bytes.strip_prefix(b"SQLite format 3\0").unwrap_or(bytes);
        (format!("{name}.artifact"), content)
    } else {
        (name.to_owned(), bytes)
    };
    policy::private_path(&path) || policy::private_content(content)
}
