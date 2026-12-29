//! The names of Projects and Installations this machine has seen on its
//! Stores, for a shell that completes an address (D61). Commands that learn
//! names from a server keep them here; pressing TAB reads them and asks
//! nobody. The file is a convenience and never an authority: a server
//! resolves every name again, a file that cannot be read is empty, and one
//! that cannot be written fails no command.
use crate::{edition::Edition, link::Endpoint, private_files, target::Target, ticket::Tickets};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use vsdeploy_domain::{InstallationName, ProjectId, ProjectName, StoreId};

/// Of the file; another one is not read.
const SCHEMA: u32 = 1;
const MAX_BYTES: u64 = 8 * 1024 * 1024;

/// A Store and what it had when it was last asked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownStore {
    pub target: Target,
    /// The Store that had them: another one may have the Target by now.
    pub store: StoreId,
    pub projects: Vec<KnownProject>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownProject {
    pub id: ProjectId,
    pub name: ProjectName,
    pub installations: Vec<InstallationName>,
}

#[derive(Serialize, Deserialize)]
struct File {
    schema: u32,
    stores: Vec<KnownStore>,
}

/// The file with the names.
#[derive(Clone, Debug)]
pub struct Names {
    path: PathBuf,
}
impl Names {
    /// The names under the XDG state directory `state_home`
    /// ([`crate::home::Home::names`]).
    pub fn new(state_home: &Path) -> Self {
        Self {
            path: state_home
                .join(Edition::current().directory())
                .join("names.json"),
        }
    }

    /// The names of the state directory that holds these tickets.
    pub(crate) fn beside(tickets: &Tickets) -> Self {
        Self {
            path: tickets.directory().with_file_name("names.json"),
        }
    }

    pub fn read(&self) -> Vec<KnownStore> {
        let file = private_files::bounded_read(&self.path, MAX_BYTES).ok();
        let file = file.and_then(|bytes| serde_json::from_slice::<File>(&bytes).ok());
        file.filter(|file| file.schema == SCHEMA)
            .map_or_else(Vec::new, |file| file.stores)
    }

    /// Everything a Store has: what it does not name any more is forgotten.
    pub fn whole(&self, target: &Target, store: StoreId, projects: &[KnownProject]) {
        self.change(|stores| projects.clone_into(entry(stores, target, store)));
    }

    /// A Project with all its Installations.
    pub fn project(&self, endpoint: &Endpoint, project: &KnownProject) {
        self.change(|stores| {
            let projects = entry(stores, endpoint.target(), endpoint.store());
            projects.retain(|known| known.id != project.id);
            projects.push(project.clone());
        });
    }

    /// One Installation; the others of its Project stay.
    pub fn installation(
        &self,
        endpoint: &Endpoint,
        (id, name): (ProjectId, &ProjectName),
        installation: &InstallationName,
    ) {
        self.change(|stores| {
            let projects = entry(stores, endpoint.target(), endpoint.store());
            let known = projects.iter_mut().find(|known| known.id == id);
            let Some(project) = known else {
                projects.push(KnownProject {
                    id,
                    name: name.clone(),
                    installations: vec![installation.clone()],
                });
                return;
            };
            if !project.installations.contains(installation) {
                project.installations.push(installation.clone());
            }
        });
    }

    /// An Installation the Store does not have any more.
    pub fn forget(&self, endpoint: &Endpoint, project: ProjectId, installation: &InstallationName) {
        self.change(|stores| {
            for known in entry(stores, endpoint.target(), endpoint.store()) {
                if known.id == project {
                    known.installations.retain(|name| name != installation);
                }
            }
        });
    }

    /// Most commands learn nothing new and only read the file.
    fn change(&self, change: impl Fn(&mut Vec<KnownStore>)) {
        let changed = || {
            let before = self.read();
            let mut after = before.clone();
            change(&mut after);
            (after != before).then_some(after)
        };
        if changed().is_none() {
            return;
        }
        let written = || {
            let directory = self.path.parent().unwrap_or(Path::new(""));
            private_files::create_dir(directory)?;
            let _lock = private_files::lock_soon(&self.path.with_extension("lock"))?;
            // Another command may have written meanwhile.
            let Some(stores) = changed() else {
                return Ok(());
            };
            let schema = SCHEMA;
            let bytes = serde_json::to_vec(&File { schema, stores })?;
            private_files::replace(directory, &self.path, &bytes)
        };
        // Without the file TAB offers less; that is no fault of the command.
        written().unwrap_or(());
    }
}

/// The Projects known of a Store. What another Store had under this Target
/// is dropped.
fn entry<'a>(
    stores: &'a mut Vec<KnownStore>,
    target: &Target,
    store: StoreId,
) -> &'a mut Vec<KnownProject> {
    stores.retain(|known| known.target != *target || known.store == store);
    let at = stores.iter().position(|known| known.target == *target);
    let at = at.unwrap_or_else(|| {
        stores.push(KnownStore {
            target: target.clone(),
            store,
            projects: Vec::new(),
        });
        stores.len() - 1
    });
    &mut stores[at].projects
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str, installations: &[&str]) -> KnownProject {
        KnownProject {
            id: ProjectId::generate(),
            name: name.parse().unwrap(),
            installations: installations.iter().map(|it| it.parse().unwrap()).collect(),
        }
    }

    #[test]
    fn a_whole_answer_replaces_what_was_known_and_another_store_starts_anew() {
        let state = tempfile::tempdir().unwrap();
        let names = Names::new(state.path());
        assert_eq!(names.read(), []);
        let (target, store) = ("box/main".parse().unwrap(), StoreId::generate());
        let (app, shop) = (project("app", &["web"]), project("shop", &[]));
        names.whole(&target, store, &[app, shop.clone()]);
        assert_eq!(names.read()[0].projects.len(), 2);
        names.whole(&target, store, std::slice::from_ref(&shop));
        assert_eq!(names.read()[0].projects, [shop]);
        // The profile names a new Store under the same Target.
        let new = StoreId::generate();
        names.whole(&target, new, &[]);
        let stores = names.read();
        assert_eq!(stores.len(), 1);
        assert_eq!((stores[0].store, stores[0].projects.len()), (new, 0));
    }

    #[test]
    fn a_file_that_cannot_be_used_is_empty_and_stops_nothing() {
        let state = tempfile::tempdir().unwrap();
        let names = Names::new(state.path());
        let learn = || {
            let target = "box/main".parse().unwrap();
            names.whole(&target, StoreId::generate(), &[]);
        };
        std::fs::create_dir(state.path().join("vsdeploy")).unwrap();
        for text in ["{", r#"{"schema": 2, "stores": []}"#] {
            std::fs::write(&names.path, text).unwrap();
            assert!(names.read().is_empty(), "{text}");
            learn();
            assert_eq!(names.read().len(), 1, "{text}");
        }
        std::fs::remove_dir_all(state.path().join("vsdeploy")).unwrap();
        std::fs::write(state.path().join("vsdeploy"), "").unwrap();
        learn();
        assert_eq!(names.read(), []);
    }
}
