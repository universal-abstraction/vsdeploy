//! The source archive: captured files, prepared outputs and the inventory,
//! written as a reproducible tar file and hashed while it is written.
use super::{
    capture::{Files, SourceFile, SourceOptions, capture},
    description::{Checks, ConfigurationStatus, Publication},
    inspection::{check_definition, report},
    prepare,
};
use crate::{ProjectError, Result, error::source};
use std::{
    collections::BTreeSet,
    io::Write,
    path::{Path, PathBuf},
};
use vsdeploy_domain::{
    Digest, Hasher,
    source::{ARCHIVE_MAX_BYTES, INVENTORY_PATH, InventoryEntry, SourceInventory},
};

#[derive(Debug)]
pub struct Bundle {
    pub path: tempfile::TempPath,
    pub size: u64,
    pub digest: Digest,
    pub project: Publication,
    pub inventory: SourceInventory,
}

pub async fn bundle(root: PathBuf, options: SourceOptions, checks: Checks) -> Result<Bundle> {
    tokio::task::spawn_blocking(move || bundle_sync(&root, &options, checks))
        .await
        .map_err(|_| ProjectError::Internal("Source capture worker failed"))?
}

fn bundle_sync(root: &Path, options: &SourceOptions, checks: Checks) -> Result<Bundle> {
    let capture = capture(root, options, checks)?;
    let configuration = report(&capture, checks)?;
    if configuration.status != ConfigurationStatus::Configured {
        return Err(ProjectError::Configuration(Box::new(configuration)));
    }
    let required = capture.project.required_inputs();
    let project = capture.project.publication(capture.project_id)?;
    let mut files = capture.files;
    let generated = match project.definition().sections().prepare() {
        Some(step) => prepare::run(step, &mut files)?,
        None => BTreeSet::new(),
    };
    if let Some(path) = required.iter().find(|path| !files.contains_key(*path)) {
        return Err(source(format!("The source snapshot misses {path}")));
    }
    check_definition(&project, &files, checks)?;
    let entries = files
        .iter()
        .map(|(path, file)| (path.clone(), InventoryEntry::of(file.mode, &file.bytes)))
        .collect();
    let inventory = SourceInventory::new(project.project_id(), capture.source, entries, generated)?;
    let (path, size, digest) = write_archive(&files, &inventory)?;
    Ok(Bundle {
        path,
        size,
        digest,
        project,
        inventory,
    })
}

/// Write members in path order with fixed owner, time and modes.
fn write_archive(
    files: &Files,
    inventory: &SourceInventory,
) -> Result<(tempfile::TempPath, u64, Digest)> {
    let manifest = SourceFile {
        bytes: inventory.encode()?,
        mode: vsdeploy_domain::source::FileMode::Regular,
    };
    let mut output = tempfile::NamedTempFile::new()?;
    let mut writer = HashingWriter::new(output.as_file_mut());
    {
        let mut archive = tar::Builder::new(&mut writer);
        let members = files
            .iter()
            .map(|(path, file)| (path.as_str(), file))
            .chain([(INVENTORY_PATH, &manifest)]);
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
        return Err(source("Source archive exceeds 128 MiB"));
    }
    Ok((output.into_temp_path(), size, digest))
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
