//! The installation config on this machine: what the server has, the file a
//! person may keep in Git (`deploy/installations/NAME.toml`), and the copy
//! vsd writes after each change. The rules are the domain's
//! ([`vsdeploy_domain::settings`]); the text is [`text`].
pub mod text;

use crate::{
    error::{Result, WorkspaceError},
    link::Link,
    private_files::{self, bounded_read},
    releases,
    target::InstallationOn,
    workdir::{copy, git},
};
use std::path::{Path, PathBuf};
use vsdeploy_domain::{
    InstallationId, InstallationName, NetworkName, ReleaseId,
    manifest::INSTALLATIONS_PATH,
    release::GitCommit,
    settings::{DeclaredSettings, Delivery, Setting, SettingsChange},
};
use vsdeploy_protocol::{
    InstallationDetail, InstallationSelector, InstallationShow, NetworkList, PageLimit,
    ReleaseList, SettingsView,
};

const MAX_BYTES: u64 = 256 * 1024;

/// The file of an Installation in the Project at `root`.
pub fn file_of(root: &Path, name: &InstallationName) -> PathBuf {
    root.join(INSTALLATIONS_PATH).join(format!("{name}.toml"))
}

fn unreadable(path: &Path, reason: impl std::fmt::Display) -> WorkspaceError {
    WorkspaceError::Input(format!("{}: {reason}", path.display()))
}

/// The text of a settings file; `None` when there is none.
pub fn read_text(path: &Path) -> Result<Option<String>> {
    match bounded_read(path, MAX_BYTES) {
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
        .map(|text| text::parse(&text).map_err(|reason| unreadable(path, reason)))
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
        match text::parse(&text) {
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
        commit: git::commit_of(path, delivered),
        overwrite,
    }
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

/// The text a person edits, in a private file that goes when it is dropped.
#[derive(Debug)]
pub struct Draft {
    file: tempfile::NamedTempFile,
    /// Keeps the directory from being swept meanwhile.
    _staging: private_files::Staging,
}
impl Draft {
    /// `root` is the working copy whose `.vsd/` holds the file.
    pub fn new(root: &Path, text: &str) -> Result<Self> {
        let staging = crate::workdir::staging(root)?;
        let file = tempfile::Builder::new()
            .suffix(".toml")
            .tempfile_in(staging.path())?;
        std::fs::write(file.path(), text)?;
        Ok(Self {
            file,
            _staging: staging,
        })
    }
    pub fn path(&self) -> &Path {
        self.file.path()
    }
    /// The values the text has now.
    pub fn read(&self) -> std::result::Result<SettingsChange, String> {
        let text = std::fs::read_to_string(self.path()).map_err(|error| error.to_string())?;
        text::parse(&text)
    }
}

/// Write the file at `path` from the server's values. A file that exists
/// keeps its comments and its order; `true` when something changed.
pub fn export(path: &Path, name: &InstallationName, view: &SettingsView) -> Result<bool> {
    let before = read_text(path)?;
    let text = match &before {
        Some(before) => text::refresh(before, view).map_err(|reason| unreadable(path, reason))?,
        None => text::file(name, view),
    };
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
    use std::process::Command;
    use vsdeploy_domain::settings::LastDelivered;

    fn git(root: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn last(path: &Path, delivered: Option<&GitCommit>) -> Option<LastDelivered> {
        let file = delivery(path, SettingsChange::default(), delivered, false);
        file.commit.map(|commit| commit.last)
    }

    #[test]
    fn a_file_is_ordered_by_its_commit_and_the_last_one_delivered() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let path = root.join("web.toml");
        std::fs::write(&path, "one").unwrap();
        assert_eq!(last(&path, None), None, "no repository");
        git(root, &["init", "-q", "-b", "main"]);
        assert_eq!(last(&path, None), None, "not committed");
        let commit = |text: &str| {
            std::fs::write(&path, text).unwrap();
            git(root, &["add", "."]);
            git(root, &["commit", "-qm", text]);
            GitCommit::new(&git(root, &["rev-parse", "HEAD"])).unwrap()
        };
        let one = commit("one");
        let two = commit("two");
        assert_eq!(last(&path, None), Some(LastDelivered::None));
        assert_eq!(
            last(&path, Some(&one)),
            Some(LastDelivered::Included(one.clone()))
        );
        assert_eq!(
            last(&path, Some(&two)),
            Some(LastDelivered::Included(two.clone()))
        );
        std::fs::write(&path, "changed").unwrap();
        assert_eq!(last(&path, Some(&two)), None, "not as committed");
        git(root, &["checkout", "-q", "-f", one.as_str()]);
        assert_eq!(
            last(&path, Some(&two)),
            Some(LastDelivered::NotIncluded(two))
        );
        let foreign = GitCommit::new(&"a".repeat(40)).unwrap();
        assert_eq!(
            last(&path, Some(&foreign)),
            Some(LastDelivered::Unknown(foreign))
        );
        // A shallow clone does not know the way to older commits.
        git(root, &["checkout", "-q", "main", "--force"]);
        let clone = root.join("clone");
        let url = format!("file://{}", root.display());
        git(root, &["clone", "-q", "--depth", "1", &url, "clone"]);
        assert_eq!(
            last(&clone.join("web.toml"), Some(&one)),
            Some(LastDelivered::Unknown(one))
        );
    }
}
