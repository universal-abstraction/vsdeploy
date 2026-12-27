//! Every Store of every Remote profile at once (D61): what they all run, and
//! which of them has a Project a person named. Each Store gets one session
//! of its own, a few at a time, and a server that does not answer costs a
//! bounded wait and hides no other.
use crate::{
    error::{Result, WorkspaceError},
    link::{Endpoint, Link},
    remote::{Remote, RemoteLoadError, Remotes},
    target::Target,
    ticket::Tickets,
};
use std::{sync::Arc, time::Duration};
use tokio::{sync::Semaphore, task::JoinSet, time::timeout};
use vsdeploy_protocol::{Find, FoundProjects, Overview, OverviewRow, PageLimit};

/// How many servers are asked at a time.
pub const AT_ONCE: usize = 4;

/// How long one server is waited for.
#[derive(Clone, Copy, Debug)]
pub struct Patience {
    /// To the open session.
    pub connect: Duration,
    /// From there to the whole answer.
    pub answer: Duration,
}
impl Default for Patience {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(5),
            answer: Duration::from_secs(15),
        }
    }
}

/// The Remote profiles of this machine, taken apart into Stores.
#[derive(Debug, Default)]
pub struct Fleet {
    /// Every Store a profile lists, by Target.
    pub stores: Vec<Endpoint>,
    /// The profiles that cannot be used, by name.
    pub broken: Vec<(String, RemoteLoadError)>,
}
impl Fleet {
    pub fn of(remotes: &Remotes) -> Result<Self> {
        let mut fleet = Self::default();
        for listed in remotes.list()? {
            let remote = match listed.profile {
                Ok(remote) => remote,
                Err(error) => {
                    fleet.broken.push((listed.name, error));
                    continue;
                }
            };
            // `list` read the profile by this name.
            if let Ok(name) = listed.name.parse() {
                fleet.add(&name, &remote, &listed.path);
            }
        }
        Ok(fleet)
    }

    fn add(&mut self, name: &crate::remote::RemoteName, remote: &Remote, path: &std::path::Path) {
        let stores = remote.stores().iter().map(|(store, entry)| {
            let target = Target::new(name.clone(), store.clone());
            Endpoint::listed(target, *entry, remote.clone(), path.to_path_buf())
        });
        self.stores.extend(stores);
    }

    /// The Store to use where a person named none: the only one there is. A
    /// profile that cannot be read may list another.
    pub fn only(&self) -> Option<&Endpoint> {
        match (self.stores.as_slice(), self.broken.as_slice()) {
            ([only], []) => Some(only),
            _ => None,
        }
    }
}

/// What one Store answered.
pub type Asked<T> = (Endpoint, Result<T>);

/// Ask each Store, at most [`AT_ONCE`] at a time; the answers come in the
/// order of `stores`.
async fn each<T, F, Asking>(
    stores: Vec<Endpoint>,
    tickets: &Tickets,
    patience: Patience,
    ask: F,
) -> Vec<Asked<T>>
where
    T: Send + 'static,
    F: Fn(Link) -> Asking + Clone + Send + 'static,
    Asking: Future<Output = Result<T>> + Send,
{
    let turns = Arc::new(Semaphore::new(AT_ONCE));
    let mut asking = JoinSet::new();
    for (index, endpoint) in stores.iter().cloned().enumerate() {
        let (turns, tickets, ask) = (turns.clone(), tickets.clone(), ask.clone());
        asking.spawn(async move {
            // The semaphore is never closed.
            let _turn = turns.acquire_owned().await;
            let link = within(patience.connect, Link::open_unasked(endpoint, tickets)).await;
            let answer = match link {
                Ok(link) => within(patience.answer, ask(link)).await,
                Err(error) => Err(error),
            };
            (index, answer)
        });
    }
    let mut answers: Vec<Option<Result<T>>> = stores.iter().map(|_| None).collect();
    while let Some(done) = asking.join_next().await {
        if let Ok((index, answer)) = done {
            answers[index] = Some(answer);
        }
    }
    let ended = || {
        Err(WorkspaceError::Transport(
            "asking the server ended early".into(),
        ))
    };
    let answers = answers.into_iter().map(|it| it.unwrap_or_else(ended));
    stores.into_iter().zip(answers).collect()
}

async fn within<T>(limit: Duration, work: impl Future<Output = Result<T>>) -> Result<T> {
    timeout(limit, work).await.unwrap_or_else(|_| {
        let seconds = limit.as_secs();
        Err(WorkspaceError::Unanswered { seconds })
    })
}

/// Everything the Store of `link` runs.
pub async fn look(link: &mut Link) -> Result<Vec<OverviewRow>> {
    let limit = PageLimit::new(PageLimit::MAX)?;
    let mut rows = Vec::new();
    let mut after = None;
    loop {
        let (page, _) = link.ask(Overview { limit, after }).await?;
        rows.extend(page.rows);
        after = page.next;
        if after.is_none() {
            return Ok(rows);
        }
    }
}

/// Everything each Store runs. The session of a Store ends with its answer.
pub async fn overview(
    stores: Vec<Endpoint>,
    tickets: &Tickets,
    patience: Patience,
) -> Vec<Asked<Vec<OverviewRow>>> {
    each(stores, tickets, patience, |mut link: Link| async move {
        look(&mut link).await
    })
    .await
}

/// The Projects each Store has under this name, with the open link to the
/// Store: the command goes on with one of them.
pub async fn search(
    stores: Vec<Endpoint>,
    tickets: &Tickets,
    patience: Patience,
    query: Find,
) -> Vec<Asked<(Link, FoundProjects)>> {
    each(stores, tickets, patience, move |mut link: Link| {
        let query = query.clone();
        async move {
            let found = find(&mut link, query).await?;
            Ok((link, found))
        }
    })
    .await
}

/// The Projects the Store of `link` has under this name.
pub async fn find(link: &mut Link, query: Find) -> Result<FoundProjects> {
    Ok(link.ask(query).await?.0)
}
