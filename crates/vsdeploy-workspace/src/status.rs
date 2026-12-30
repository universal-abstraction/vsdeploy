//! What `vsd status` puts side by side: what the server has of an
//! Installation, and how the config files in this working copy differ. It
//! changes nothing on the server and asks only what other
//! commands ask, too.
use crate::{
    config,
    error::Result,
    history, installations,
    link::Link,
    releases,
    workdir::copy::{CopyError, LocalCopy},
};
use serde::Serialize;
use vsdeploy_domain::{ConfigName, InstallationId, ReleaseId, RevisionId, Version};
use vsdeploy_protocol::{
    InstallationDetail, PageLimit,
    selector::{ReleaseLabel, RevisionLabel},
};

/// A Revision with its number and Release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RevisionAnswer {
    pub id: RevisionId,
    #[serde(flatten)]
    pub label: RevisionLabel,
}

/// A Release with its number and version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReleaseAnswer {
    pub id: ReleaseId,
    #[serde(flatten)]
    pub label: ReleaseLabel,
}

/// What the server has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ServerSide {
    /// The version of `vsd-server`.
    pub version: Version,
    /// The Installation with what runs, observed now.
    pub installation: InstallationDetail,
    /// The Revision of the prepared Plan.
    pub prepared: Option<RevisionAnswer>,
    /// The newest Revision: what `deploy` takes.
    pub newest_revision: Option<RevisionAnswer>,
    /// The newest Release of the Project.
    pub newest_release: Option<ReleaseAnswer>,
}
impl ServerSide {
    /// Whether the newest Revision is not the active one.
    pub fn revision_waits(&self) -> bool {
        let active = self.installation.summary.active.as_ref();
        self.newest_revision.as_ref().is_some_and(|newest| {
            active.is_none_or(|active| active.selection.revision() != newest.id)
        })
    }

    /// Whether the newest Release is not the active Revision's.
    pub fn release_waits(&self) -> bool {
        let active = self.installation.summary.active.as_ref();
        self.newest_release
            .as_ref()
            .is_some_and(|newest| active.is_none_or(|active| active.release != newest.id))
    }
}

/// The config files of the Installation in this working copy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum CopySide {
    /// There are none.
    Absent,
    /// They cannot be used.
    Unusable {
        reason: String,
    },
    Present(CopyAnswer),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct CopyAnswer {
    /// The files here.
    pub files: Vec<ConfigName>,
    /// How they stand to the installed ones; `None` when the server was not
    /// asked.
    pub compared: Option<Compared>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Compared {
    /// Edited here.
    pub edited: Vec<ConfigName>,
    /// Edited here, and changed on the server since.
    pub conflicts: Vec<ConfigName>,
    /// Without an edit, and older than the installed ones: the next `config
    /// edit` or `deploy` brings them up to date.
    pub behind: Vec<ConfigName>,
}

/// The server's side: what runs, what is prepared, what is newest.
pub async fn server(link: &mut Link, installation: InstallationId) -> Result<ServerSide> {
    let detail = installations::show(link, installation).await?;
    let newest_revision = match detail.summary.latest_revision {
        Some(id) => Some(revision(link, installation, id).await?),
        None => None,
    };
    let prepared = match detail.summary.prepared.map(|prepared| prepared.revision()) {
        Some(id) if newest_revision.as_ref().is_some_and(|it| it.id == id) => {
            newest_revision.clone()
        }
        Some(id) => Some(revision(link, installation, id).await?),
        None => None,
    };
    let page = releases::list(link, PageLimit::new(1)?, None).await?;
    let newest_release = page
        .releases
        .into_iter()
        .next()
        .map(|release| ReleaseAnswer {
            id: release.id,
            label: ReleaseLabel {
                sequence: release.sequence,
                version: release.version,
            },
        });
    Ok(ServerSide {
        version: link.server_version().clone(),
        installation: detail,
        prepared,
        newest_revision,
        newest_release,
    })
}

async fn revision(
    link: &mut Link,
    installation: InstallationId,
    revision: RevisionId,
) -> Result<RevisionAnswer> {
    let entry = history::revision_show(link, installation, revision).await?;
    Ok(RevisionAnswer {
        id: entry.revision.id,
        label: RevisionLabel {
            number: entry.revision.number,
            release: entry.revision.release,
            release_label: ReleaseLabel {
                sequence: entry.release_sequence,
                version: entry.release_version,
            },
        },
    })
}

/// The files here, without the server.
pub fn local(copy: &LocalCopy) -> CopySide {
    side(present(copy))
}

fn side(answer: std::result::Result<Option<CopyAnswer>, CopyError>) -> CopySide {
    match answer {
        Ok(Some(answer)) => CopySide::Present(answer),
        Ok(None) => CopySide::Absent,
        Err(error) => CopySide::Unusable {
            reason: error.to_string(),
        },
    }
}

fn present(copy: &LocalCopy) -> std::result::Result<Option<CopyAnswer>, CopyError> {
    if copy.load()?.is_none() {
        return Ok(None);
    }
    Ok(Some(CopyAnswer {
        files: copy.read()?.into_keys().collect(),
        compared: None,
    }))
}

/// The files here next to what the server has. Files that cannot be used are
/// part of the answer, not its end.
pub async fn copy(link: &mut Link, copy: &LocalCopy) -> Result<CopySide> {
    let mut answer = match present(copy) {
        Ok(Some(answer)) => answer,
        other => return Ok(side(other)),
    };
    let over = config::over(link, copy.installation()).await?;
    Ok(side(copy.look(&over.installed).map(|standing| {
        answer.compared = standing.map(|standing| Compared {
            edited: standing.edited.into_keys().collect(),
            conflicts: standing.conflicts,
            behind: standing.behind,
        });
        Some(answer)
    })))
}
