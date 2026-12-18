//! Releases of a Project on a Target: publish, list, show. Removal is with
//! the prunes (`crate::pruning`).
use crate::{
    error::Result,
    link::Link,
    operations::{Mutation, OperationAnswer},
    ticket::LocalEffect,
    workdir::copy::{LocalCopy, Placement},
};
use vsdeploy_domain::{
    ProjectName, ReleaseId, ReleaseSequence, operation::command::ReleasePublish, payload::Payload,
};
use vsdeploy_protocol::{PageLimit, ReleaseDetail, ReleaseList, ReleasePage, ReleaseShow};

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
pub struct Publish<'a> {
    /// Build every artifact again (D24).
    pub no_cache: bool,
    /// The configuration copy a person works on: once the publish
    /// succeeded it follows the new Release (the update path, D31). The
    /// effect is recorded in the ticket, so it is applied by whichever
    /// command learns the outcome (D33).
    pub follows: Option<&'a LocalCopy>,
    pub wait: bool,
}

/// Publish captured sources as a new Release.
pub async fn publish(
    link: &mut Link,
    publication: Publication<'_>,
    publish: Publish<'_>,
) -> Result<OperationAnswer> {
    let request = ReleasePublish {
        project_name: publication.project_name,
        package: publication.package,
        no_cache: publish.no_cache,
    };
    // A working copy without that copy has nothing to move.
    let followed = match publish.follows {
        Some(copy) => copy.load()?.map(|state| (copy, Placement::of(&state))),
        None => None,
    };
    let effect = followed.map(|(copy, from)| LocalEffect::Published {
        root: copy.root().to_path_buf(),
        installation: copy.installation(),
        name: copy.name().clone(),
        from,
    });
    let mutation = Mutation {
        request: request.into(),
        upload: Some(publication.archive),
        effect,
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
