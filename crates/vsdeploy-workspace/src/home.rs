//! Where this user's vsd state lives: Remote profiles and the user's
//! configuration under the XDG configuration directory, tickets and the names
//! it has seen under the XDG state directory. [`Home::from_environment`] is the one place of the
//! workspace that reads the environment; everything else is given a `Home`.
//! A development build keeps its own directories ([`crate::edition`]).
use crate::{edition::Edition, names::Names, remote::Remotes, ticket::Tickets};
use std::path::{Path, PathBuf};

/// Why the user's directories cannot be told.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum HomeError {
    #[error("set {variable} or HOME: vsd keeps {what} there")]
    Unset {
        variable: &'static str,
        what: &'static str,
    },
    #[error("{variable} must be an absolute path")]
    Relative { variable: &'static str },
}

/// The user's configuration and state directories.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Home {
    config: PathBuf,
    state: PathBuf,
}
impl Home {
    /// `config` and `state` are the XDG directories themselves, not vsd's
    /// subdirectories of them.
    pub fn new(config: PathBuf, state: PathBuf) -> Result<Self, HomeError> {
        if !config.is_absolute() {
            return Err(HomeError::Relative {
                variable: "XDG_CONFIG_HOME",
            });
        }
        if !state.is_absolute() {
            return Err(HomeError::Relative {
                variable: "XDG_STATE_HOME",
            });
        }
        Ok(Self { config, state })
    }

    /// `$XDG_CONFIG_HOME` (default `~/.config`) and `$XDG_STATE_HOME`
    /// (default `~/.local/state`); an empty variable counts as unset.
    pub fn from_environment() -> Result<Self, HomeError> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let directory = |variable: &'static str, default: &str, what: &'static str| {
            std::env::var_os(variable)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|home| home.join(default)))
                .ok_or(HomeError::Unset { variable, what })
        };
        Self::new(
            directory("XDG_CONFIG_HOME", ".config", "Remote profiles")?,
            directory("XDG_STATE_HOME", ".local/state", "tickets")?,
        )
    }

    /// The Remote profiles of this user.
    pub fn remotes(&self) -> Remotes {
        Remotes::new(&self.config)
    }

    /// The tickets of the operations this user sent from this machine.
    pub fn tickets(&self) -> Tickets {
        Tickets::new(&self.state)
    }

    /// The names this machine has seen, for completion.
    pub fn names(&self) -> Names {
        Names::new(&self.state)
    }

    /// The user's own configuration of vsd.
    pub fn user_config(&self) -> PathBuf {
        self.config
            .join(Edition::current().directory())
            .join("config.toml")
    }

    pub fn config(&self) -> &Path {
        &self.config
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The child of the test below: what the environment it was given
    /// resolves to.
    #[test]
    fn environment_resolution_child() {
        let Ok(case) = std::env::var("VSDEPLOY_TEST_ENV_CASE") else {
            return;
        };
        let home = Home::from_environment();
        match case.as_str() {
            "fallback" => {
                let home = home.unwrap();
                assert!(home.config().ends_with("home/.config"));
                assert!(
                    home.tickets()
                        .directory()
                        .ends_with("home/.local/state/vsdeploy/tickets")
                );
            }
            "xdg" => assert!(home.unwrap().config().ends_with("xdg")),
            "relative" => assert_eq!(
                home.unwrap_err(),
                HomeError::Relative {
                    variable: "XDG_CONFIG_HOME"
                }
            ),
            "missing-home" => assert!(matches!(home.unwrap_err(), HomeError::Unset { .. })),
            _ => panic!("unknown child case"),
        }
    }

    #[test]
    fn the_xdg_directories_are_read_in_isolated_process_environments() {
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path().join("home");
        let xdg = directory.path().join("xdg");
        for case in ["fallback", "xdg", "relative", "missing-home"] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--exact",
                    "home::tests::environment_resolution_child",
                    "--nocapture",
                ])
                .env("VSDEPLOY_TEST_ENV_CASE", case)
                .env_remove("XDG_CONFIG_HOME")
                .env_remove("XDG_STATE_HOME")
                .env_remove("HOME");
            match case {
                "fallback" => {
                    child.env("XDG_CONFIG_HOME", "").env("HOME", &home);
                }
                "xdg" => {
                    child.env("XDG_CONFIG_HOME", &xdg).env("HOME", &home);
                }
                "relative" => {
                    child.env("XDG_CONFIG_HOME", "relative").env("HOME", &home);
                }
                _ => {}
            }
            let output = child.output().unwrap();
            assert!(
                output.status.success(),
                "{case}: {}",
                String::from_utf8_lossy(&output.stdout)
            );
            // A renamed child test would otherwise run nothing and pass.
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(stdout.contains("running 1 test"), "{case}: {stdout}");
        }
    }
}
