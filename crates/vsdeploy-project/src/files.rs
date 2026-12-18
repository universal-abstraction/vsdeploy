//! Private local output files.
use crate::{ProjectError, Result};
use std::path::{Path, PathBuf};

/// Copy `source` to a new file at `destination`; an existing file is refused.
pub async fn save_private(source: &Path, destination: &Path) -> Result<()> {
    let source = PathBuf::from(source);
    let destination = PathBuf::from(destination);
    tokio::task::spawn_blocking(move || {
        use std::io::Write;
        let parent = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut output = tempfile::NamedTempFile::new_in(parent)?;
        let mut input = std::fs::File::open(source)?;
        std::io::copy(&mut input, &mut output)?;
        output.flush()?;
        output.as_file().sync_all()?;
        output
            .persist_noclobber(destination)
            .map_err(|e| ProjectError::Io(e.error))?;
        Ok(())
    })
    .await
    .map_err(|_| ProjectError::Internal("file worker failed"))?
}
