//! Releases of a Project on a Target: publish, list, show. Removal is with
//! the prunes (`crate::pruning`).
use crate::{
    error::Result,
    link::Link,
    operations::{Mutation, OperationAnswer},
};
use vsdeploy_domain::{
    Digest, ProjectName, ReleaseId, ReleaseSequence,
    operation::command::ReleasePublish,
    payload::Payload,
    release::{GitCommit, SourceProvenance},
};
use vsdeploy_protocol::{
    ArtifactView, PageLimit, ReleaseDetail, ReleaseList, ReleasePage, ReleaseShow, ReleaseSummary,
};

/// The captured sources of a Project, ready to publish: the archive file
/// with its size and digest, and the Project's name in it. A front end
/// captures them (`vsdeploy-project`); this crate only sends them.
#[derive(Clone, Debug)]
pub struct Publication<'a> {
    pub project_name: ProjectName,
    pub package: Payload,
    pub archive: &'a std::path::Path,
}

/// How a publish is sent.
#[derive(Clone, Copy, Debug, Default)]
pub struct Publish {
    /// Build every artifact again (D24).
    pub no_cache: bool,
    pub wait: bool,
}

/// Publish captured sources as a new Release.
pub async fn publish(
    link: &mut Link,
    publication: Publication<'_>,
    publish: Publish,
) -> Result<OperationAnswer> {
    let request = ReleasePublish {
        project_name: publication.project_name,
        package: publication.package,
        no_cache: publish.no_cache,
    };
    let mutation = Mutation {
        request: request.into(),
        upload: Some(publication.archive),
    };
    link.run(mutation, publish.wait).await
}

/// One page of the Project's Releases, newest first; `before` is the
/// number of the last Release of the page before.
pub async fn list(
    link: &mut Link,
    limit: PageLimit,
    before: Option<ReleaseSequence>,
) -> Result<ReleasePage> {
    Ok(link.ask(ReleaseList { limit, before }).await?.0)
}

pub async fn show(link: &mut Link, release: ReleaseId) -> Result<ReleaseDetail> {
    let (detail, _) = link.ask(ReleaseShow { release }).await?;
    Ok(*detail)
}

/// The code in a directory, as an archive that is not published yet.
#[derive(Clone, Copy)]
pub struct CodeHere<'a> {
    /// The digest of its archive.
    pub package: Digest,
    /// The digest the archive would have as the source of a commit: a
    /// Release of a Git commit names the commit in its archive.
    pub as_commit: &'a (dyn Fn(&GitCommit) -> Option<Digest> + Sync),
}
impl CodeHere<'_> {
    fn is_of(&self, release: &ReleaseSummary) -> bool {
        match &release.source {
            SourceProvenance::Directory => release.package == self.package,
            SourceProvenance::Git { commit } => (self.as_commit)(commit) == Some(release.package),
        }
    }
}

/// The Release that has the code `here` already: the `installed` one, else the
/// newest of them. The same code gets no second Release: under a new number
/// nothing would say that a rollback left it, or that it is older than what
/// runs.
pub async fn with_code(
    link: &mut Link,
    here: CodeHere<'_>,
    installed: Option<ReleaseId>,
) -> Result<Option<ReleaseSummary>> {
    let mut found: Option<ReleaseSummary> = None;
    let mut before = None;
    loop {
        let page = list(link, PageLimit::FULL, before).await?;
        for release in page.releases {
            if (found.is_none() || Some(release.id) == installed) && here.is_of(&release) {
                if installed.is_none() || Some(release.id) == installed {
                    return Ok(Some(release));
                }
                found = Some(release);
            }
        }
        before = page.next;
        if before.is_none() {
            return Ok(found);
        }
    }
}

/// Where a Release has an artifact's image from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtifactOrigin {
    /// An earlier publish made it from the same inputs (D24).
    Reused,
    /// This publish pulled it from a registry.
    Pulled,
    /// This publish built it.
    Built,
}

pub fn origin_of(release: &ReleaseSummary, artifact: &ArtifactView) -> ArtifactOrigin {
    if artifact.made_by != release.created_by {
        ArtifactOrigin::Reused
    } else if artifact.pulled.is_some() {
        ArtifactOrigin::Pulled
    } else {
        ArtifactOrigin::Built
    }
}
