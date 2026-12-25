//! The commands of `vsd-server`, each a short wiring of core and backend.
use crate::account::RuntimeHost;
use std::path::Path;
use vsdeploy_backend::Work;
use vsdeploy_domain::{OperationId, StoreName, Version, manifest::BackendKind};
use vsdeploy_protocol::{
    HostPreparation, HostReport, PrepareAnswer, SessionEnd, StoreFacts, StoreNames,
};
use vsdeploy_server_core::{
    pipeline::{Deploy, Pipeline, PipelineError, Ports, RunOutcome, StoredCancel, SystemClock},
    process::{NeverCancelled, ProcessWork},
    queries::Probe,
    session::{self, Session, SessionError},
    store::{FoundStore, Store, StoreError},
};

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("{0}")]
    Host(String),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Pipeline(#[from] PipelineError),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error("cannot print the answer: {0}")]
    Output(#[from] serde_json::Error),
}

impl Error {
    /// The exit status that says it: a session's end has one of its own for
    /// each reason the client can name.
    pub(crate) fn status(&self) -> u8 {
        let end = match self {
            Self::Session(error) => error.end(),
            Self::Host(_) | Self::Store(_) | Self::Pipeline(_) | Self::Output(_) => None,
        };
        end.map_or(1, SessionEnd::status)
    }
}

fn version() -> Result<Version, Error> {
    Version::new(env!("CARGO_PKG_VERSION")).map_err(|error| Error::Host(error.to_string()))
}

/// Serve one session of Store `name` on standard input and output.
pub(crate) fn session(host: &RuntimeHost, name: &StoreName) -> Result<(), Error> {
    let (input, output) = (std::io::stdin(), std::io::stdout().lock());
    let version = version()?;
    let opened = session::open(&host.stores, name, &version, input, output)?;
    let Some((mut store, connection)) = opened else {
        return Ok(());
    };
    let info = store.info();
    let launcher = vsdeploy_backends::launcher(
        info.backend,
        &host.account,
        host.binary.clone(),
        info.id,
        name.clone(),
    );
    let mutations = vsdeploy_backends::host(info.backend, &host.account)
        .accepts_operations()
        .map_err(|error| error.to_string());
    let root = store.root().clone();
    let account = host.account.clone();
    let mut work_for = |operation| -> Result<Box<dyn Work>, PipelineError> {
        let work = ProcessWork::for_operation(&account, &root, operation, &NeverCancelled)?;
        Ok(Box::new(work))
    };
    let runtime = vsdeploy_backends::runtime(info.backend, &host.account, info.id);
    let mut reads = ProcessWork::for_reads(&host.account, &root);
    let probe = Probe {
        observation: &*runtime,
        logs: &*runtime,
        work: &mut reads,
    };
    let session = Session {
        store: &mut store,
        clock: &SystemClock,
        version,
        launcher: &*launcher,
        quiescence: &*runtime,
        work_for: &mut work_for,
        mutations,
        probe: Some(probe),
    };
    session::serve(session, connection)?;
    Ok(())
}

/// Run one accepted operation of Store `name` to its outcome.
pub(crate) fn worker(
    host: &RuntimeHost,
    name: &StoreName,
    operation: OperationId,
) -> Result<(), Error> {
    let mut store = Store::open(&host.stores, name)?;
    let info = store.info();
    let root = store.root().clone();
    let cancel = StoredCancel::open(&host.stores, name, operation)?;
    let mut work = ProcessWork::for_operation(&host.account, &root, operation, &cancel)?;
    let runtime = vsdeploy_backends::runtime(info.backend, &host.account, info.id);
    let mut pipeline = Pipeline::new(&mut store, &SystemClock, version()?);
    let deploy = Deploy {
        plans: &*runtime,
        resources: &*runtime,
        lifecycle: &*runtime,
    };
    let mut ports = Ports {
        artifacts: &*runtime,
        definitions: vsdeploy_backends::definitions(info.backend),
        quiescence: &*runtime,
        deploy: Some(deploy),
        work: &mut work,
    };
    match pipeline.run(operation, &mut ports)? {
        RunOutcome::Finished(state) | RunOutcome::AlreadyFinished(state) => {
            eprintln!("vsd-server: operation {operation}: {state:?}");
        }
    }
    Ok(())
}

/// The facts of the Store as it is on disk; a Store of an older schema stays
/// as it is.
pub(crate) fn store_show(host: &RuntimeHost, name: &StoreName) -> Result<(), Error> {
    let store = FoundStore::open(&host.stores, name)?;
    let info = store.info();
    print(&StoreFacts {
        name: name.clone(),
        id: info.id,
        backend: info.backend,
        schema: store.schema()?,
    })
}

fn print(value: &impl serde::Serialize) -> Result<(), Error> {
    println!("{}", serde_json::to_string(value)?);
    Ok(())
}

pub(crate) fn store_init(
    host: &RuntimeHost,
    name: &StoreName,
    backend: BackendKind,
) -> Result<(), Error> {
    let now = vsdeploy_server_core::pipeline::Clock::now(&SystemClock);
    Store::init(&host.stores, name, backend, now)?;
    store_show(host, name)
}

/// `doctor`: the facts the Store's backend (the default one while no Store
/// opens) needs of the host, then the Store's. It never fails for what it
/// finds; that is the report.
pub(crate) fn doctor(host: &RuntimeHost, name: &StoreName) -> Result<(), Error> {
    let backend = FoundStore::open(&host.stores, name)
        .map_or(vsdeploy_backends::DEFAULT, |store| store.info().backend);
    let mut work = ProcessWork::for_host(&host.account);
    let mut findings = vsdeploy_backends::host(backend, &host.account).findings(&mut work);
    findings.extend(vsdeploy_server_core::host::store_findings(
        &host.stores,
        name,
    ));
    print(&HostReport {
        server_version: version()?,
        findings,
    })
}

/// `prepare`: what an administrator sets up on this host so that `backend`
/// can work under `account`. Any user may ask, before the account can be
/// reached.
pub(crate) fn prepare(account: &str, backend: BackendKind) -> Result<(), Error> {
    print(&match crate::account::named(account) {
        Ok(Some(account)) => {
            let preparation = vsdeploy_backends::host(backend, &account).preparation();
            PrepareAnswer::Ready(HostPreparation {
                in_place: preparation.in_place,
                commands: preparation.commands,
            })
        }
        Ok(None) => PrepareAnswer::NoAccount,
        Err(error) => PrepareAnswer::Failed {
            reason: error.to_string(),
        },
    })
}

pub(crate) fn store_list(host: &RuntimeHost) -> Result<(), Error> {
    print(&StoreNames {
        stores: host.stores.names()?,
    })
}

pub(crate) fn store_backup(host: &RuntimeHost, name: &StoreName, file: &Path) -> Result<(), Error> {
    let store = FoundStore::open(&host.stores, name)?;
    let summary = store.backup(file)?;
    eprintln!(
        "vsd-server: Store {name} ({}) written to {} with {} members; \
         it holds configuration and history, not the Installations' volumes",
        summary.store,
        file.display(),
        summary.members
    );
    Ok(())
}

pub(crate) fn store_restore(
    host: &RuntimeHost,
    name: &StoreName,
    file: &Path,
) -> Result<(), Error> {
    Store::restore(&host.stores, name, file)?;
    store_show(host, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The client reads why a session ended from these numbers.
    #[test]
    fn a_session_ends_with_the_status_of_its_reason() {
        for (error, status) in [
            (Error::Session(SessionError::Idle), 3),
            (Error::Session(SessionError::Protocol(String::new())), 4),
            (Error::Session(std::io::Error::other("gone").into()), 1),
            (Error::Host(String::new()), 1),
        ] {
            assert_eq!(error.status(), status, "{error:?}");
        }
    }
}
