//! Removal and prune of Releases and Revisions through one mechanism: a
//! remove is one ordinary operation; a prune lists the entries, decides with
//! the shared retention rule (`vsdeploy_domain::retention`) and, once its
//! confirmation callback agrees, runs the same remove operation for each
//! entry it drops, oldest first, stopping at the first that does not
//! succeed (D11).
use crate::{
    deploy::{Chain, stopped},
    error::Result,
    link::Link,
    operations::{OperationAnswer, into_outcome},
    target::Target,
};
use serde::Serialize;
use vsdeploy_domain::{
    InstallationId, ReleaseId, ReleaseSequence, RevisionId, RevisionNumber, Timestamp, Version,
    operation::{
        OperationRequest,
        command::{ReleaseRemove, RevisionRemove},
    },
    retention::{Rank, Retention, retain},
};
use vsdeploy_protocol::{
    OperationView, PageLimit, ReleaseList, ReleaseUse, RevisionEntry, RevisionList,
};

/// What a person is shown about an entry a prune decided on: its number,
/// not only its ID, and what protects it from any prune.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Described {
    Release {
        sequence: ReleaseSequence,
        version: Version,
        created_at: Timestamp,
        /// The Installations whose Revisions use it, and which.
        used_by: Vec<ReleaseUse>,
    },
    Revision {
        number: RevisionNumber,
        release_sequence: ReleaseSequence,
        release_version: Version,
        created_at: Timestamp,
        held: Option<Held>,
    },
}
impl Described {
    /// Why no prune removes the entry; `None` when only `keep` keeps it.
    pub fn held(&self) -> Option<Held> {
        match self {
            Self::Release { used_by, .. } => (!used_by.is_empty()).then_some(Held::Used),
            Self::Revision { held, .. } => *held,
        }
    }
}

/// What protects an entry from every prune.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    /// The Revision runs now.
    Active,
    /// The Revision is prepared for the next Promote.
    Prepared,
    /// A Revision uses the Release.
    Used,
}

/// A prune's decision with what each entry is.
#[derive(Debug)]
pub struct Decision<Id> {
    pub retention: Retention<Id>,
    pub described: Vec<(Id, Described)>,
}
impl<Id: PartialEq> Decision<Id> {
    pub fn describe(&self, id: &Id) -> Option<&Described> {
        self.described
            .iter()
            .find_map(|(known, described)| (known == id).then_some(described))
    }
}

/// What a prune decided and, unless it only showed the decision, did.
#[derive(Debug, Serialize)]
pub struct Pruned<Id> {
    #[serde(flatten)]
    pub retention: Retention<Id>,
    /// The removals ran; `false` when the decision was only shown.
    pub applied: bool,
    /// The remove operations, in the order they ran.
    pub operations: Vec<OperationView>,
    /// What each entry is, for people; the JSON has the IDs.
    #[serde(skip)]
    pub described: Vec<(Id, Described)>,
    /// Where it ran.
    #[serde(skip)]
    pub target: Target,
    /// The Project, when the command named it.
    #[serde(skip)]
    pub project: Option<String>,
}
impl<Id: PartialEq> Pruned<Id> {
    pub fn describe(&self, id: &Id) -> Option<&Described> {
        self.described
            .iter()
            .find_map(|(known, described)| (known == id).then_some(described))
    }
}

/// Whether to go ahead with a decided prune; `false` stops it unchanged and
/// is what a preview answers. It is asked whether or not anything would be
/// removed; one that asks a person need not when nothing would be.
pub trait Confirm<Id>: AsyncFnMut(&Decision<Id>) -> Result<bool> {}
impl<Id, F: AsyncFnMut(&Decision<Id>) -> Result<bool>> Confirm<Id> for F {}

/// Remove a Release that nothing uses, and the images only it used.
pub async fn release_remove(
    link: &mut Link,
    release: ReleaseId,
    wait: bool,
) -> Result<OperationAnswer> {
    link.run(ReleaseRemove { release }, wait).await
}

/// Remove the prepared version nobody switched to, unless somebody did since
/// the command looked.
pub async fn drop_prepared(
    link: &mut Link,
    installation: InstallationId,
    revision: RevisionId,
    wait: bool,
) -> Result<OperationAnswer> {
    let request = RevisionRemove {
        installation,
        revision,
        prepared: true,
        unswitched: true,
    };
    link.run(request, wait).await
}

/// Remove a Revision that is not active. One a person names goes also when it
/// is prepared; a prune leaves that one.
pub async fn revision_remove(
    link: &mut Link,
    installation: InstallationId,
    revision: RevisionId,
    wait: bool,
) -> Result<OperationAnswer> {
    let request = RevisionRemove {
        installation,
        revision,
        prepared: true,
        unswitched: false,
    };
    link.run(request, wait).await
}

/// Keep the Releases a Revision uses and the newest `keep` of the others.
pub async fn release_prune(
    link: &mut Link,
    keep: usize,
    confirm: impl Confirm<ReleaseId>,
) -> Result<Pruned<ReleaseId>> {
    let limit = PageLimit::new(PageLimit::MAX)?;
    let mut entries = Vec::new();
    let mut described = Vec::new();
    let mut before = None;
    loop {
        let (page, _) = link.ask(ReleaseList { limit, before }).await?;
        for release in &page.releases {
            let rank = if release.used_by.is_empty() {
                Rank::Other
            } else {
                Rank::Protected
            };
            entries.push((release.id, rank));
            described.push((
                release.id,
                Described::Release {
                    sequence: release.sequence,
                    version: release.version.clone(),
                    created_at: release.created_at,
                    used_by: release.used_by.clone(),
                },
            ));
        }
        match page.next {
            Some(next) => before = Some(next),
            None => break,
        }
    }
    let decision = Decision {
        retention: retain(&entries, keep),
        described,
    };
    let request = |release| ReleaseRemove { release }.into();
    prune(link, decision, request, confirm).await
}

/// Keep the active and prepared Revisions and `keep` of the others: those
/// that have run first, then the rest, each newest first.
pub async fn revision_prune(
    link: &mut Link,
    installation: InstallationId,
    keep: usize,
    confirm: impl Confirm<RevisionId>,
) -> Result<Pruned<RevisionId>> {
    let limit = PageLimit::new(PageLimit::MAX)?;
    let mut entries = Vec::new();
    let mut described = Vec::new();
    let mut before = None;
    loop {
        let query = RevisionList {
            installation,
            limit,
            before,
        };
        let (page, _) = link.ask(query).await?;
        for entry in &page.revisions {
            entries.push((entry.revision.id, rank(entry)));
            described.push((
                entry.revision.id,
                Described::Revision {
                    number: entry.revision.number,
                    release_sequence: entry.release_sequence,
                    release_version: entry.release_version.clone(),
                    created_at: entry.revision.created_at,
                    held: held(entry),
                },
            ));
        }
        match page.next {
            Some(next) => before = Some(next),
            None => break,
        }
    }
    let decision = Decision {
        retention: retain(&entries, keep),
        described,
    };
    let request = |revision| RevisionRemove::of(installation, revision).into();
    prune(link, decision, request, confirm).await
}

/// What protects a Revision from `revision prune`.
fn held(entry: &RevisionEntry) -> Option<Held> {
    if entry.active {
        Some(Held::Active)
    } else if entry.prepared {
        Some(Held::Prepared)
    } else {
        None
    }
}

/// How strongly `revision prune` keeps a Revision.
fn rank(entry: &RevisionEntry) -> Rank {
    if held(entry).is_some() {
        Rank::Protected
    } else if entry.has_run {
        Rank::Preferred
    } else {
        Rank::Other
    }
}

/// Confirm a decision, then remove each dropped entry with its ordinary
/// remove operation, waiting for each outcome.
async fn prune<Id: Copy>(
    link: &mut Link,
    decision: Decision<Id>,
    request: impl Fn(Id) -> OperationRequest,
    mut confirm: impl Confirm<Id>,
) -> Result<Pruned<Id>> {
    // Asked also when nothing would be removed: a preview is the caller's
    // to say, and `applied` reports it either way.
    let go = link
        .interrupt
        .or(confirm(&decision))
        .await
        .unwrap_or_else(|| Err(link.interrupted()))?;
    let Decision {
        retention,
        described,
    } = decision;
    let mut steps = Vec::new();
    link.begin_chain(Chain::Prune);
    if go {
        for id in &retention.removed {
            // Stop at the first removal that did not succeed; it says why,
            // and the steps say what was removed before it.
            let answer = match link.run(request(*id), true).await {
                Ok(answer) => into_outcome(link.target(), answer),
                Err(error) => Err(error),
            };
            match answer {
                Ok(answer) => steps.push(answer),
                Err(error) => {
                    link.end_chain();
                    return Err(stopped(
                        Chain::Prune,
                        link.target(),
                        steps,
                        false,
                        (error, None),
                    ));
                }
            }
        }
    }
    link.end_chain();
    let operations = steps.into_iter().map(|step| step.operation).collect();
    Ok(Pruned {
        retention,
        applied: go,
        operations,
        described,
        target: link.target().clone(),
        project: None,
    })
}
