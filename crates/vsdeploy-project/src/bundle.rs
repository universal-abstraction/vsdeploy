//! The source archive: captured files, prepared outputs and the inventory,
//! written as a reproducible tar file and hashed while it is written.
use super::{
    capture::{Files, SourceFile, SourceOptions, capture},
    description::{Checks, ConfigurationStatus, Publication},
    inspection::{check_definition, holds, report},
    prepare,
};
use crate::{Problems, ProjectError, ProjectId, Result, error::source};
use std::{
    collections::BTreeSet,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use vsdeploy_domain::{
    Digest, Hasher, RelativePath,
    release::SourceProvenance,
    source::{ARCHIVE_MAX_BYTES, FileMode, INVENTORY_PATH, InventoryEntry, SourceInventory},
};

#[derive(Debug)]
pub struct Bundle {
    pub path: tempfile::TempPath,
    pub size: u64,
    pub digest: Digest,
    pub project: Publication,
    pub inventory: SourceInventory,
}

/// Sets its flag when the future that holds it is dropped.
struct StopOnDrop(Arc<AtomicBool>);
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Capture, prepare and archive the sources of the Project at `root`.
/// Dropping the future stops the `[prepare]` command and removes the
/// temporary files; the runtime waits for that when it shuts down.
pub async fn bundle(root: PathBuf, options: SourceOptions, checks: Checks) -> Result<Bundle> {
    let stopped = Arc::new(AtomicBool::new(false));
    let _stop = StopOnDrop(stopped.clone());
    tokio::task::spawn_blocking(move || bundle_sync(&root, &options, checks, &stopped))
        .await
        .map_err(|_| ProjectError::Internal("Source capture worker failed"))?
}

/// The digest of the archive that [`bundle`] would make of the directory at
/// `root`; `None` when a `[prepare]` step has to run first to tell.
pub async fn directory_digest(root: PathBuf, checks: Checks) -> Result<Option<Digest>> {
    tokio::task::spawn_blocking(move || {
        let capture = capture(&root, &SourceOptions::default(), checks)?;
        if capture.project.manifest().sections().prepare().is_some() {
            return Ok(None);
        }
        let (_, _, digest) = write_archive(
            capture.project_id,
            capture.source,
            &capture.files,
            BTreeSet::new(),
            std::io::sink(),
        )?;
        Ok(Some(digest))
    })
    .await
    .map_err(|_| ProjectError::Internal("Source capture worker failed"))?
}

fn bundle_sync(
    root: &Path,
    options: &SourceOptions,
    checks: Checks,
    stopped: &AtomicBool,
) -> Result<Bundle> {
    let capture = capture(root, options, checks)?;
    let configuration = report(&capture, checks)?;
    if configuration.status != ConfigurationStatus::Configured {
        return Err(ProjectError::Configuration(Box::new(configuration)));
    }
    let required = capture.project.required_inputs();
    let project = capture.project.publication(capture.project_id)?;
    let mut files = capture.files;
    let sections = project.definition().sections();
    let generated = match sections.prepare() {
        Some(step) => prepare::run(step, sections.sources(), &mut files, stopped)?,
        None => BTreeSet::new(),
    };
    if let Some(path) = required.iter().find(|path| !files.contains_key(*path)) {
        return Err(source(format!(
            "{path} is neither among the selected sources nor an output of [prepare]"
        )));
    }
    let refused = project
        .definition()
        .refusals(&|directory| holds(&files, directory));
    if !refused.is_empty() {
        let refused = refused.iter().map(ToString::to_string).collect();
        return Err(ProjectError::Manifest(Problems::new(refused)));
    }
    check_definition(&project, &files, checks)?;
    if stopped.load(Ordering::Relaxed) {
        return Err(ProjectError::Interrupted);
    }
    let mut archive = tempfile::NamedTempFile::new()?;
    let (inventory, size, digest) = write_archive(
        project.project_id(),
        capture.source,
        &files,
        generated,
        archive.as_file_mut(),
    )?;
    Ok(Bundle {
        path: archive.into_temp_path(),
        size,
        digest,
        project,
        inventory,
    })
}

/// Write the members in path order with fixed owner, time and modes, then
/// their inventory, and hold them to every limit of an archive.
pub(super) fn write_archive(
    project_id: ProjectId,
    provenance: SourceProvenance,
    files: &Files,
    generated: BTreeSet<RelativePath>,
    output: impl Write,
) -> Result<(SourceInventory, u64, Digest)> {
    let entries = files
        .iter()
        .map(|(path, file)| (path.clone(), InventoryEntry::of(file.mode, &file.bytes)))
        .collect();
    let inventory = SourceInventory::new(project_id, provenance, entries, generated)?;
    let list = SourceFile {
        bytes: inventory.encode()?,
        mode: FileMode::Regular,
    };
    let mut writer = HashingWriter::new(output);
    {
        let mut archive = tar::Builder::new(&mut writer);
        let members = files
            .iter()
            .map(|(path, file)| (path.as_str(), file))
            .chain([(INVENTORY_PATH, &list)]);
        for (path, file) in members {
            let mut header = tar::Header::new_gnu();
            header.set_size(file.bytes.len() as u64);
            header.set_mode(file.mode.bits());
            header.set_uid(0);
            header.set_gid(0);
            header.set_mtime(0);
            header.set_cksum();
            archive.append_data(&mut header, path, file.bytes.as_slice())?;
        }
        archive.finish()?;
    }
    let (size, digest) = writer.finish()?;
    if size > ARCHIVE_MAX_BYTES {
        return Err(source(format!(
            "the source archive has {size} bytes; it may have at most {ARCHIVE_MAX_BYTES} (128 MiB)"
        )));
    }
    Ok((inventory, size, digest))
}

/// Counts and hashes the bytes written through it.
struct HashingWriter<W> {
    inner: W,
    hasher: Hasher,
    size: u64,
}
impl<W: Write> HashingWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: Hasher::default(),
            size: 0,
        }
    }
    fn finish(mut self) -> std::io::Result<(u64, Digest)> {
        self.inner.flush()?;
        Ok((self.size, self.hasher.finish()))
    }
}
impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let written = self.inner.write(data)?;
        self.hasher.update(&data[..written]);
        self.size += written as u64;
        Ok(written)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}
