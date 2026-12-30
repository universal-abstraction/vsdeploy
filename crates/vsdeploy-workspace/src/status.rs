//! What `vsd status` puts side by side: what the server has of an
//! Installation, and what the configuration copy in this working copy is
//! based on. It changes nothing on the server and asks only what other
//! commands ask, too.
use crate::{
    config,
    error::{Result, WorkspaceError},
    history, installations,
    link::Link,
    references::BoundInstallation,
    releases, settings,
    workdir::copy::{Base, LocalChanges, LocalCopy},
};
use serde::Serialize;
use vsdeploy_domain::{
    ConfigName, InstallationId, OperationId, ReleaseId, RevisionId, RevisionNumber, Version,
};
use vsdeploy_protocol::{
    ErrorCode, InstallationDetail, PageLimit, ReleaseSummary,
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

/// What the copy has that the Revision it is based on does not.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Unpushed {
    pub files: Vec<ConfigName>,
    pub release: bool,
}
impl From<LocalChanges> for Unpushed {
    fn from(changes: LocalChanges) -> Self {
        let LocalChanges { files, release } = changes;
        Self { files, release }
    }
}

/// The configuration copy of the Installation in this working copy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum CopySide {
    /// There is none.
    Absent,
    /// It cannot be used, or an outcome could not be applied to it.
    Unusable {
        reason: String,
    },
    Present(CopyAnswer),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CopyAnswer {
    /// The Release a push of it sends.
    pub release: ReleaseId,
    /// `None` when the server was not asked or has it no longer.
    pub release_label: Option<ReleaseLabel>,
    /// The Revision it is based on; `None` for a copy that was never pushed
    /// or pulled.
    pub base: Option<RevisionNumber>,
    pub unpushed: Unpushed,
    /// Whether the server would refuse a push, because the Installation has
    /// a newer Revision with other files or another Release than the copy
    /// knows (D29); `None` when the server was not asked.
    pub outdated: Option<bool>,
    /// Operations this machine sent that still run and will change the copy.
    pub awaits: Vec<OperationId>,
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

/// The copy as its files say, without the server.
pub fn local(copy: &LocalCopy) -> CopySide {
    looked_at(copy).0
}

/// The copy and the base it stands on, of one look.
fn looked_at(copy: &LocalCopy) -> (CopySide, Option<Base>) {
    match copy.look() {
        Ok(None) => (CopySide::Absent, None),
        Ok(Some((state, changes))) => {
            let answer = CopyAnswer {
                release: state.release,
                release_label: None,
                base: state.base.map(|base| base.number),
                unpushed: changes.into(),
                outdated: None,
                awaits: Vec::new(),
            };
            (CopySide::Present(answer), state.base)
        }
        Err(error) => {
            let reason = error.to_string();
            (CopySide::Unusable { reason }, None)
        }
    }
}

/// The copy next to what the server has. The outcome of an operation this
/// machine sent and did not wait for is learned first (D33), so a push that
/// succeeded does not show as unpushed. A copy that cannot be used is part
/// of the answer, not its end.
pub async fn copy(
    link: &mut Link,
    copy: &LocalCopy,
    installation: &BoundInstallation,
) -> Result<CopySide> {
    let running = match link.catch_up(copy).await {
        Ok(running) => running,
        Err(
            error @ (WorkspaceError::Copy(_)
            | WorkspaceError::CopyBehind { .. }
            | WorkspaceError::Ticket { .. }),
        ) => {
            return Ok(CopySide::Unusable {
                reason: error.to_string(),
            });
        }
        Err(error) => return Err(error),
    };
    let (mut side, base) = looked_at(copy);
    if let CopySide::Present(answer) = &mut side {
        answer.awaits = running.operations().collect();
        let (named, _) = config::base_to_name(link, installation, base).await?;
        let now = settings::of(link, installation.id).await?;
        let newest = now.latest_revision.map(|newest| newest.number);
        let active = now.summary.active.map(|active| active.revision_number);
        answer.outdated = Some(active.or(newest) > named);
        answer.release_label = release_label(link, answer.release).await?;
    }
    Ok(side)
}

fn label(release: ReleaseSummary) -> ReleaseLabel {
    ReleaseLabel {
        sequence: release.sequence,
        version: release.version,
    }
}

/// A Release's number and version; `None` for one that was removed.
async fn release_label(link: &mut Link, release: ReleaseId) -> Result<Option<ReleaseLabel>> {
    match releases::show(link, release).await {
        Ok(detail) => Ok(Some(label(detail.summary))),
        Err(WorkspaceError::Server {
            code: ErrorCode::NotFound,
            ..
        }) => Ok(None),
        Err(error) => Err(error),
    }
}
