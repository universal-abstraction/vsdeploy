//! The person's own settings of vsd, in `$XDG_CONFIG_HOME/vsdeploy/config.toml`
//! ([`crate::home::Home::user_config`]). They belong to the person, not to a
//! working copy: how careful a front end is with their commands (D31).
use serde::Deserialize;
use std::path::{Path, PathBuf};

const SCHEMA: u32 = 1;
const MAX_BYTES: u64 = 64 * 1024;

/// When a command that changes what runs, or removes something, asks first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confirm {
    /// When a value of its scope came from the journal or the environment.
    #[default]
    ContextUsed,
    /// Always.
    All,
    /// Never, except where no setting applies: a removal whose scope was
    /// not written, and a protected Target.
    Never,
}

#[derive(Debug, thiserror::Error)]
#[error("{}: {reason}", path.display())]
pub struct UserConfigError {
    pub path: PathBuf,
    pub reason: String,
}

/// The settings; a missing file is the defaults.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UserConfig {
    pub confirm: Confirm,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    schema: u32,
    #[serde(default)]
    confirm: Confirm,
}

impl UserConfig {
    pub fn load(path: &Path) -> Result<Self, UserConfigError> {
        let invalid = |reason: String| UserConfigError {
            path: path.to_path_buf(),
            reason,
        };
        let info = match std::fs::metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(invalid(error.to_string())),
            Ok(info) => info,
        };
        if !info.is_file() || info.len() > MAX_BYTES {
            return Err(invalid("it must be a small regular file".to_owned()));
        }
        let text = std::fs::read_to_string(path).map_err(|error| invalid(error.to_string()))?;
        let document: Document =
            toml::from_str(&text).map_err(|error| invalid(error.message().to_owned()))?;
        if document.schema != SCHEMA {
            return Err(invalid(format!(
                "schema {} is not supported; this vsd reads schema {SCHEMA}",
                document.schema
            )));
        }
        Ok(Self {
            confirm: document.confirm,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_is_the_defaults_and_a_wrong_one_says_why() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        assert_eq!(
            UserConfig::load(&path).unwrap().confirm,
            Confirm::ContextUsed
        );
        std::fs::write(&path, "schema = 1\nconfirm = \"all\"\n").unwrap();
        assert_eq!(UserConfig::load(&path).unwrap().confirm, Confirm::All);
        std::fs::write(&path, "schema = 1\nconfirm = \"never\"\n").unwrap();
        assert_eq!(UserConfig::load(&path).unwrap().confirm, Confirm::Never);
        for (text, reason) in [
            ("schema = 2\n", "schema 2 is not supported"),
            ("schema = 1\nconfirm = \"sometimes\"\n", "unknown variant"),
            ("schema = 1\ncolor = true\n", "unknown field"),
        ] {
            std::fs::write(&path, text).unwrap();
            let error = UserConfig::load(&path).unwrap_err().to_string();
            assert!(error.contains(reason), "{error}");
        }
    }
}
