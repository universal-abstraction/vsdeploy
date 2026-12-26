//! The files a Project keeps for its Installations
//! (`deploy/installations/NAME.toml`): the ports and networks each one has on
//! its server. They are no sources of a Release. The domain reads their text
//! ([`vsdeploy_domain::settings::text`]).
use crate::{ProjectError, Result, history::commit_of};
use std::{
    io::Read as _,
    path::{Path, PathBuf},
};
use vsdeploy_domain::{
    InstallationName,
    manifest::INSTALLATIONS_PATH,
    release::GitCommit,
    settings::{DeclaredSettings, Delivery, SettingsChange, text::parse},
};

const MAX_BYTES: u64 = 256 * 1024;

/// The file of an Installation in the Project at `root`.
pub fn file_of(root: &Path, name: &InstallationName) -> PathBuf {
    root.join(INSTALLATIONS_PATH).join(format!("{name}.toml"))
}

fn unreadable(path: &Path, reason: impl std::fmt::Display) -> ProjectError {
    ProjectError::InstallationFile {
        path: path.to_owned(),
        reason: reason.to_string(),
    }
}

fn bounded(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path)?;
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        let reason = format!("larger than {MAX_BYTES} bytes");
        return Err(std::io::Error::other(reason));
    }
    Ok(bytes)
}

/// The text of a settings file; `None` when there is none.
fn read_text(path: &Path) -> Result<Option<String>> {
    match bounded(path) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| unreadable(path, "not UTF-8")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(unreadable(path, error)),
    }
}

/// The values of a settings file; `None` when there is none.
pub fn read(path: &Path) -> Result<Option<SettingsChange>> {
    read_text(path)?
        .map(|text| parse(&text).map_err(|reason| unreadable(path, reason)))
        .transpose()
}

/// Every settings file of the Project at `root` that cannot be delivered with
/// a Release that has `declared`, with what is wrong.
pub fn problems(root: &Path, declared: &DeclaredSettings) -> Result<Vec<String>> {
    let directory = root.join(INSTALLATIONS_PATH);
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(unreadable(&directory, error)),
    };
    let mut paths = entries
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.retain(|path| {
        path.extension()
            .is_some_and(|extension| extension == "toml")
    });
    paths.sort();
    let mut problems = Vec::new();
    for path in paths {
        let Some(text) = read_text(&path)? else {
            continue;
        };
        let name = path.strip_prefix(root).unwrap_or(&path).display();
        match parse(&text) {
            Ok(values) => problems.extend(values.iter().filter_map(|setting| {
                let wrong = declared.expects(setting).err()?;
                Some(format!("{name}: {wrong}"))
            })),
            Err(reason) => problems.push(format!("{name}: {reason}")),
        }
    }
    Ok(problems)
}

/// A settings file as a command delivers it. `delivered` is the commit the
/// server got one from last.
pub fn delivery(
    path: &Path,
    values: SettingsChange,
    delivered: Option<&GitCommit>,
    overwrite: bool,
) -> Delivery {
    Delivery {
        values,
        commit: commit_of(path, delivered),
        overwrite,
    }
}

/// Change the file at `path` to what `text` makes of the one there is;
/// `true` when something changed.
pub fn rewrite(
    path: &Path,
    text: impl FnOnce(Option<&str>) -> std::result::Result<String, String>,
) -> Result<bool> {
    let before = read_text(path)?;
    let text = text(before.as_deref()).map_err(|reason| unreadable(path, reason))?;
    if before.as_deref() == Some(text.as_str()) {
        return Ok(false);
    }
    let write = || -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, &text)
    };
    write().map_err(|error| unreadable(path, error))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_written_only_when_its_text_changes() {
        let root = tempfile::tempdir().unwrap();
        let path = file_of(root.path(), &"web".parse().unwrap());
        assert_eq!(read(&path).unwrap(), None);
        let text = "[ports.app]\nhttp = 80\n";
        let write = |text: &str| rewrite(&path, |_| Ok(text.to_owned())).unwrap();
        assert!(write(text));
        assert!(!write(text));
        assert_eq!(read(&path).unwrap(), Some(parse(text).unwrap()));
        let refused = rewrite(&path, |before| {
            assert_eq!(before, Some(text));
            Err("by hand".into())
        });
        let refused = refused.unwrap_err();
        assert_eq!(refused.code(), "invalid_input");
        let says = format!("invalid input: {}: by hand", path.display());
        assert_eq!(refused.to_string(), says);
    }
}
