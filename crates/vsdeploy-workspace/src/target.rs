//! A Target: one Store on one Remote, written `REMOTE/STORE`. Every server
//! command addresses exactly one Target (docs/contracts/transport.md).
use crate::remote::RemoteName;
use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};
use vsdeploy_domain::{InstallationName, ProjectId, ProjectName, StoreName};
use vsdeploy_protocol::OperationView;

/// Both parts are always given; a Store is never implied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    remote: RemoteName,
    store: StoreName,
}
impl Target {
    pub fn new(remote: RemoteName, store: StoreName) -> Self {
        Self { remote, store }
    }
    pub fn remote(&self) -> &RemoteName {
        &self.remote
    }
    pub fn store(&self) -> &StoreName {
        &self.store
    }
}
impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.remote, self.store)
    }
}

/// An Installation as a person names it, with the Target it is on: what an
/// error about it carries, so a command that acts on it can be written out
/// in full whatever the context is. With its Project it is an address,
/// `REMOTE/STORE/PROJECT/INSTALLATION`, which works in any directory (D61).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallationOn {
    pub target: Target,
    /// The Project as an address names it ([`project_part`]); `None` where
    /// only the Project's own directory knows it.
    pub project: Option<String>,
    pub name: InstallationName,
}
impl InstallationOn {
    /// The Installation an operation acts on, when the server named it.
    pub fn of(view: &OperationView, target: &Target) -> Option<Self> {
        let project = view.project_name.as_ref().zip(view.scope.project_id());
        Some(Self {
            target: target.clone(),
            project: project.map(|(name, id)| project_part(name, id)),
            name: view.installation_name.clone()?,
        })
    }
}
impl fmt::Display for InstallationOn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.project {
            Some(project) => write!(f, "{}/{project}/{}", self.target, self.name),
            None => write!(f, "{} on {}", self.name, self.target),
        }
    }
}

/// A Project as a part of an address: its name, or its ID when the name has
/// a `/`, which separates the parts.
pub fn project_part(name: &ProjectName, id: ProjectId) -> String {
    if name.as_str().contains('/') {
        id.to_string()
    } else {
        name.to_string()
    }
}

/// A text that is no Target.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("invalid Target {0:?}: expected REMOTE/STORE, such as box/main")]
pub struct InvalidTarget(pub String);

impl FromStr for Target {
    type Err = InvalidTarget;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidTarget(value.into());
        let (remote, store) = value.split_once('/').ok_or_else(invalid)?;
        Ok(Self {
            remote: remote.parse().map_err(|_| invalid())?,
            store: StoreName::new(store).map_err(|_| invalid())?,
        })
    }
}
impl Serialize for Target {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}
impl<'de> Deserialize<'de> for Target {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_takes_the_id_of_a_project_whose_name_has_a_slash() {
        let id = ProjectId::generate();
        let part = |name: &str| project_part(&name.parse().unwrap(), id);
        assert_eq!(part("My app"), "My app");
        assert_eq!(part("team/app"), id.to_string());
        let mut on = InstallationOn {
            target: "box/main".parse().unwrap(),
            project: Some(part("app")),
            name: "web".parse().unwrap(),
        };
        assert_eq!(on.to_string(), "box/main/app/web");
        on.project = None;
        assert_eq!(on.to_string(), "web on box/main");
    }

    #[test]
    fn a_target_names_a_remote_and_a_store_and_shows_both() {
        let target: Target = "box/main".parse().unwrap();
        assert_eq!(target.remote().to_string(), "box");
        assert_eq!(target.store().as_str(), "main");
        assert_eq!(target.to_string(), "box/main");
        for invalid in [
            "box",
            "box/",
            "/main",
            "box/main/x",
            "box/Main",
            "b x/main",
            "./box.toml",
        ] {
            let error = invalid.parse::<Target>().unwrap_err();
            assert_eq!(error, InvalidTarget(invalid.to_owned()));
        }
    }
}
