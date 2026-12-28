//! The installation config between a person and the server: what the server
//! has, the text a person edits, and the copy vsd writes after each change. The
//! file a Project keeps in Git is `vsdeploy-project`'s. The rules are the domain's
//! ([`vsdeploy_domain::settings`]); the text is [`text`].
pub mod text;

use crate::{
    error::{Result, WorkspaceError},
    link::Link,
    private_files, releases,
    target::InstallationOn,
    workdir::copy,
};
use std::path::{Path, PathBuf};
use vsdeploy_domain::{
    InstallationId, NetworkName, ReleaseId,
    operation::OperationKind,
    settings::{DeclaredSettings, Setting, SettingKey, SettingsChange, SettingsInput},
};
use vsdeploy_protocol::{
    InstallationDetail, InstallationSelector, InstallationShow, NetworkList, PageLimit,
    ReleaseList, SettingsView,
};

fn unreadable(path: &Path, reason: impl std::fmt::Display) -> WorkspaceError {
    WorkspaceError::Input(format!("{}: {reason}", path.display()))
}

/// An Installation with its settings, without observing what runs.
pub async fn of(link: &mut Link, installation: InstallationId) -> Result<InstallationDetail> {
    let query = InstallationShow {
        installation: InstallationSelector::Id(installation),
        observe: false,
    };
    let (detail, _) = link.ask(query).await?;
    Ok(*detail)
}

/// What an Installation that does not exist yet has to settle.
pub async fn of_new(link: &mut Link) -> Result<Option<SettingsView>> {
    let Some(release) = newest_release(link).await? else {
        return Ok(None);
    };
    let release = releases::show(link, release).await?;
    Ok(Some(SettingsView {
        values: SettingsChange::default(),
        waiting: SettingsChange::default(),
        declared: release.declared,
        release: Some(release.summary.sequence),
        delivered: None,
    }))
}

/// What a Revision of `release` declares, and the values the Installation has
/// for it already.
pub async fn for_release(
    link: &mut Link,
    installation: InstallationId,
    release: ReleaseId,
) -> Result<(DeclaredSettings, SettingsChange)> {
    let declared = releases::show(link, release).await?.declared;
    let SettingsView {
        mut values,
        waiting,
        ..
    } = of(link, installation).await?.settings;
    let more = waiting
        .iter()
        .filter(|one| values.get(&one.key()).is_none());
    let more: Vec<Setting> = more.cloned().collect();
    values.extend(more);
    Ok((declared, values))
}

/// The Project's newest Release.
pub async fn newest_release(link: &mut Link) -> Result<Option<ReleaseId>> {
    let query = ReleaseList {
        limit: PageLimit::new(1)?,
        before: None,
    };
    let (page, _) = link.ask(query).await?;
    Ok(page.releases.first().map(|release| release.id))
}

/// The names of the Store's networks, for a person who chooses one.
pub async fn networks(link: &mut Link) -> Result<Vec<NetworkName>> {
    let query = NetworkList {
        limit: PageLimit::new(PageLimit::MAX)?,
        after: None,
    };
    let (page, _) = link.ask(query).await?;
    let names = page.networks.into_iter();
    Ok(names.map(|network| network.name).collect())
}

/// The values of `file` the server has otherwise, of those its Release has a
/// use for.
pub async fn differing(
    link: &mut Link,
    installation: InstallationId,
    file: &SettingsChange,
) -> Result<Vec<SettingKey>> {
    let server = of(link, installation).await?.settings;
    Ok(differences(file, &server))
}

fn differences(file: &SettingsChange, server: &SettingsView) -> Vec<SettingKey> {
    let values = text::complete(server);
    file.iter()
        .filter(|setting| values.get(&setting.key()) != Some(setting))
        .map(Setting::key)
        .filter(|key| server.declared.declares(key))
        .collect()
}

/// The values a person edits, as the server had them when the text was made.
#[derive(Clone, Debug)]
pub struct Edited {
    installation: InstallationId,
    had: SettingsChange,
    shown: SettingsChange,
}
impl Edited {
    pub fn of(before: &InstallationDetail) -> Self {
        Self {
            installation: before.summary.id,
            had: before.settings.values.clone(),
            shown: text::complete(&before.settings),
        }
    }
    /// What the edited text changes, for the server to refuse where somebody
    /// changed the same value meanwhile, and the values without a line, which
    /// stay.
    pub fn change(&self, after: &SettingsChange) -> (SettingsInput, Vec<Setting>) {
        let (change, gone) = text::edited(&self.shown, after);
        let input = SettingsInput {
            change,
            file: None,
            seen: Some(self.shown.clone()),
        };
        (input, gone)
    }
    /// After a change that ended with `error`: whether the same text can be
    /// corrected and sent again. Nothing of the change is left, and the text
    /// still shows what the server has.
    pub async fn can_go_on(&self, link: &mut Link, error: &WorkspaceError) -> Result<bool> {
        let refused = matches!(
            error.parts().0,
            WorkspaceError::OperationFailed { operation, .. }
                if operation.kind == OperationKind::InstallationConfigure || error.withdrawn()
        );
        Ok(refused && of(link, self.installation).await?.settings.values == self.had)
    }
}

/// The text a person edits, in a private file that goes when it is dropped.
#[derive(Debug)]
pub struct Draft {
    file: tempfile::NamedTempFile,
    /// Keeps the directory from being swept meanwhile.
    _staging: Option<private_files::Staging>,
    /// The directory of a file outside every working copy.
    _own: Option<tempfile::TempDir>,
}
impl Draft {
    /// `root` is the working copy whose `.vsd/` holds the file; without one
    /// it lies in a private temporary directory.
    pub fn new(root: Option<&Path>, text: &str) -> Result<Self> {
        let file_in = |directory: &Path| {
            let mut file = tempfile::Builder::new();
            file.suffix(".toml").tempfile_in(directory)
        };
        let (file, staging, own) = if let Some(root) = root {
            let staging = crate::workdir::staging(root)?;
            (file_in(staging.path())?, Some(staging), None)
        } else {
            let own = tempfile::tempdir()?;
            (file_in(own.path())?, None, Some(own))
        };
        std::fs::write(file.path(), text)?;
        Ok(Self {
            file,
            _staging: staging,
            _own: own,
        })
    }
    pub fn path(&self) -> &Path {
        self.file.path()
    }
    /// The values the text has now.
    pub fn read(&self) -> std::result::Result<SettingsChange, String> {
        let text = std::fs::read_to_string(self.path()).map_err(|error| error.to_string())?;
        vsdeploy_domain::settings::text::parse(&text)
    }
}

/// Keep what the server has now in `.vsd/`, for a server that is lost. vsd
/// never reads it back. `Some` names the file when it is a new one.
pub async fn keep_copy(
    link: &mut Link,
    root: &Path,
    installation: InstallationId,
) -> Result<Option<PathBuf>> {
    let detail = of(link, installation).await?;
    let on = InstallationOn {
        target: link.target().clone(),
        project: None,
        name: detail.summary.name,
    };
    let path = copy::directory_of(root, ".vsd/installations", &on.target)
        .join(format!("{}.toml", on.name));
    let text = text::kept(&on, &detail.settings);
    let new = !path.exists();
    let write = || -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            private_files::create_dir(parent)?;
        }
        let staging = crate::workdir::staging(root)?;
        private_files::replace(staging.path(), &path, text.as_bytes())
    };
    write().map_err(|error| unreadable(&path, error))?;
    Ok(new.then_some(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(name: &str, host: Option<&str>) -> Setting {
        Setting::Port {
            service: "app".parse().unwrap(),
            port: name.parse().unwrap(),
            host: host.map(|host| host.parse().unwrap()),
        }
    }

    /// Ports `http` and `admin` are declared, `http` is published.
    fn view() -> SettingsView {
        let ports = [("http", 80), ("admin", 81)].map(|(name, port)| (name.parse().unwrap(), port));
        SettingsView {
            values: [port("http", Some("127.0.0.1:8080"))].into_iter().collect(),
            waiting: SettingsChange::default(),
            declared: DeclaredSettings {
                ports: [("app".parse().unwrap(), ports.into())].into(),
                networks: std::collections::BTreeMap::new(),
            },
            release: None,
            delivered: None,
        }
    }

    #[test]
    fn a_file_differs_only_in_values_the_release_has_a_use_for() {
        let differ = |file: [Setting; 3]| differences(&file.into_iter().collect(), &view());
        let old = || port("old", Some("127.0.0.1:1"));
        let same = port("http", Some("127.0.0.1:8080"));
        assert_eq!(differ([same, port("admin", None), old()]), []);
        let open = port("admin", Some("127.0.0.1:8081"));
        let key = open.key();
        assert_eq!(
            differ([port("http", Some("127.0.0.1:8080")), open, old()]),
            [key]
        );
    }
}
