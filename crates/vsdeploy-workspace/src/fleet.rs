//! Every Store of every Remote profile at once (D61): what they all run, and
//! which of them has a Project a person named. Each Store gets one session
//! of its own, a few servers at a time, and a server that does not answer costs a
//! bounded wait and hides no other.
use crate::{
    error::{Result, WorkspaceError},
    link::{Endpoint, Link},
    remote::{Remote, RemoteLoadError, RemoteName, Remotes},
    target::Target,
    ticket::Tickets,
};
use std::{sync::Arc, time::Duration};
use tokio::{sync::Semaphore, time::timeout};
use vsdeploy_domain::Version;
use vsdeploy_protocol::{
    Find, FoundProjects, Overview, OverviewRow, PageLimit, StoreDescribe, StoreDescription,
};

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

/// The Remote profiles of this machine, taken apart into servers and Stores.
#[derive(Debug, Default)]
pub struct Fleet {
    /// By the name of the profile.
    pub servers: Vec<Server>,
    /// The profiles that cannot be used, by name.
    pub broken: Vec<(String, RemoteLoadError)>,
}

/// One server: a Remote profile that can be used.
#[derive(Clone, Debug)]
pub struct Server {
    pub name: RemoteName,
    pub remote: Remote,
    /// The Stores the profile lists, which may be none.
    pub stores: Vec<Endpoint>,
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
                fleet.servers.push(Server::of(name, remote, &listed.path));
            }
        }
        Ok(fleet)
    }

    /// The one Store of `endpoint`, on its server.
    pub fn alone(endpoint: Endpoint) -> Self {
        let server = Server {
            name: endpoint.target().remote().clone(),
            remote: endpoint.remote().clone(),
            stores: vec![endpoint],
        };
        Self {
            servers: vec![server],
            broken: Vec::new(),
        }
    }

    pub fn stores(&self) -> impl Iterator<Item = &Endpoint> {
        self.servers.iter().flat_map(|server| &server.stores)
    }

    /// The Store to use where a person named none: the only one there is. A
    /// profile that cannot be read may list another.
    pub fn only(&self) -> Option<&Endpoint> {
        let mut stores = self.stores();
        match (stores.next(), stores.next()) {
            (Some(only), None) if self.broken.is_empty() => Some(only),
            _ => None,
        }
    }
}

impl Server {
    fn of(name: RemoteName, remote: Remote, path: &std::path::Path) -> Self {
        let stores = remote.stores().iter().map(|(store, entry)| {
            let target = Target::new(name.clone(), store.clone());
            Endpoint::listed(target, *entry, remote.clone(), path.to_path_buf())
        });
        Self {
            stores: stores.collect(),
            name,
            remote,
        }
    }
}

/// What the Stores of one server answered.
#[derive(Debug)]
pub struct Asked<T> {
    pub server: Server,
    /// By Store, in the order of the server's. After a failure of the server
    /// itself the rest were not asked.
    pub answers: Vec<Result<T>>,
    /// Why no Store of the server can answer.
    pub failed: Option<WorkspaceError>,
}
impl<T> Asked<T> {
    fn new(server: Server) -> Self {
        Self {
            server,
            answers: Vec::new(),
            failed: None,
        }
    }

    /// Take a connection that was tried; without one the reason is the
    /// Store's or the whole server's.
    fn connected(&mut self, link: Result<Link>) -> Option<Link> {
        match link {
            Ok(link) => return Some(link),
            Err(
                error @ (WorkspaceError::Unreachable { .. }
                | WorkspaceError::OtherVersion { .. }
                | WorkspaceError::Unanswered { .. }),
            ) => self.failed = Some(error),
            Err(error) => self.answers.push(Err(error)),
        }
        None
    }
}

/// Ask every Store, at most [`AT_ONCE`] servers at a time and the Stores of
/// one server after each other: a server that is down is waited for once.
/// The answers come in the order of `servers`.
async fn each<T, F, Asking>(
    servers: Vec<Server>,
    tickets: &Tickets,
    patience: Patience,
    ask: F,
) -> Vec<Asked<T>>
where
    T: Send + 'static,
    F: Fn(Link) -> Asking + Clone + Send + Sync + 'static,
    Asking: Future<Output = Result<T>> + Send,
{
    let turns = Arc::new(Semaphore::new(AT_ONCE));
    let asking: Vec<_> = servers
        .into_iter()
        .map(|server| {
            let (turns, tickets, ask) = (turns.clone(), tickets.clone(), ask.clone());
            let mut asked = Asked::new(server.clone());
            let task = tokio::spawn(async move {
                // The semaphore is never closed.
                let _turn = turns.acquire_owned().await;
                for endpoint in asked.server.stores.clone() {
                    let opening = Link::open_unasked(endpoint, tickets.clone());
                    let link = within(patience.connect, opening).await;
                    if let Some(link) = asked.connected(link) {
                        asked.answers.push(within(patience.answer, ask(link)).await);
                    } else if asked.failed.is_some() {
                        break;
                    }
                }
                asked
            });
            (server, task)
        })
        .collect();
    let mut answers = Vec::new();
    for (server, task) in asking {
        answers.push(task.await.unwrap_or_else(|_| Asked {
            failed: Some(WorkspaceError::Transport(
                "asking the server ended early".into(),
            )),
            ..Asked::new(server)
        }));
    }
    answers
}

async fn within<T>(limit: Duration, work: impl Future<Output = Result<T>>) -> Result<T> {
    timeout(limit, work).await.unwrap_or_else(|_| {
        let seconds = limit.as_secs();
        Err(WorkspaceError::Unanswered { seconds })
    })
}

/// What one Store says about itself and what it runs.
#[derive(Debug)]
pub struct StoreLook {
    /// The version of `vsd-server` that answered.
    pub server: Version,
    pub store: StoreDescription,
    pub rows: Vec<OverviewRow>,
}

async fn look(mut link: Link) -> Result<StoreLook> {
    let limit = PageLimit::new(PageLimit::MAX)?;
    let mut rows = Vec::new();
    let mut after = None;
    loop {
        let (page, _) = link.ask(Overview { limit, after }).await?;
        rows.extend(page.rows);
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    let (store, _) = link.ask(StoreDescribe {}).await?;
    Ok(StoreLook {
        server: link.server_version().clone(),
        store,
        rows,
    })
}

/// Everything each Store runs. A Store's session ends with its answer.
pub async fn overview(
    servers: Vec<Server>,
    tickets: &Tickets,
    patience: Patience,
) -> Vec<Asked<StoreLook>> {
    // A single Store is reached as every other command reaches it, so that
    // ssh may ask for a passphrase.
    if let [server] = servers.as_slice()
        && let [endpoint] = server.stores.as_slice()
    {
        let link = Link::open(endpoint.clone(), None, tickets.clone()).await;
        let mut asked = Asked::new(server.clone());
        if let Some(link) = asked.connected(link) {
            asked.answers.push(look(link).await);
        }
        return vec![asked];
    }
    each(servers, tickets, patience, look).await
}

/// The Projects each Store has under this name, with the open link to the
/// Store: the command goes on with one of them.
pub async fn search(
    servers: Vec<Server>,
    tickets: &Tickets,
    patience: Patience,
    query: Find,
) -> Vec<Asked<(Link, FoundProjects)>> {
    each(servers, tickets, patience, move |mut link: Link| {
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
