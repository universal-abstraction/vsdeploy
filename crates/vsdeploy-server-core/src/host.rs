//! What `vsd doctor` reads about a Store on this host: that it
//! opens, and the free space a publish needs. The backend's own facts come
//! from its `Host` capability.
use crate::store::{FoundStore, SCHEMA, StoreError, StoresDir};
use std::path::Path;
use vsdeploy_domain::{
    StoreName,
    host::{Finding, HostFact},
};
use vsdeploy_protocol::PUBLISH_MIN_FREE_BYTES;

const MIB: u64 = 1024 * 1024;

/// Below this the database cannot be relied on to open or to commit: SQLite
/// needs room for its write-ahead log and shared memory even for a read.
pub(crate) const STORE_MIN_FREE_BYTES: u64 = MIB;

/// Whether the Store, as `opened`, can be used, and the free space of its
/// file system (of the nearest directory that exists, when there is no Store
/// yet).
pub fn store_findings(
    stores: &StoresDir,
    name: &StoreName,
    opened: Result<FoundStore, StoreError>,
) -> Vec<Finding> {
    let found = opened.and_then(|store| {
        let schema = store.schema()?;
        let update = if i64::from(schema) < SCHEMA {
            format!("; the next session updates it to {SCHEMA}")
        } else {
            String::new()
        };
        Ok(format!(
            "Store {name} {}, schema {schema}{update}",
            store.info().id
        ))
    });
    let store = match found {
        Ok(detail) => Finding::ok(HostFact::Store, detail),
        Err(StoreError::NotFound(_)) => Finding::no_store(name),
        Err(error) => Finding::problem(
            HostFact::Store,
            format!("Store {name} is there, but does not open: {error}"),
        ),
    };
    vec![store, free_space(stores.root(name).path())]
}

fn free_space(root: &Path) -> Finding {
    let Some(existing) = root.ancestors().find(|path| path.exists()) else {
        return Finding::problem(HostFact::FreeSpace, "no directory of the Store exists");
    };
    let available = match rustix::fs::statvfs(existing) {
        Ok(stats) => stats.f_bavail.saturating_mul(stats.f_frsize),
        Err(errno) => {
            return Finding::problem(
                HostFact::FreeSpace,
                format!(
                    "cannot read the free space of {}: {errno}",
                    existing.display()
                ),
            );
        }
    };
    free_space_of(available, existing)
}

fn free_space_of(available: u64, path: &Path) -> Finding {
    let shown = format!(
        "{} MiB free on the file system of {}",
        available / MIB,
        path.display()
    );
    if available >= PUBLISH_MIN_FREE_BYTES {
        return Finding::ok(HostFact::FreeSpace, shown);
    }
    if available < STORE_MIN_FREE_BYTES {
        return Finding::problem(
            HostFact::FreeSpace,
            format!(
                "{shown}: vsd cannot write to the Store, so most commands are refused, and \
                 what runs goes on. Remove other files there first, a few MiB are enough; then prune \
                 Releases"
            ),
        );
    }
    Finding::problem(
        HostFact::FreeSpace,
        format!(
            "{shown}; a publish needs {} MiB: prune Releases or remove images not used",
            PUBLISH_MIN_FREE_BYTES / MIB
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_store_and_little_space_are_problems() {
        let home = tempfile::tempdir().unwrap();
        let stores = StoresDir::of_home(home.path());
        let name = StoreName::new("main").unwrap();
        let found = store_findings(&stores, &name, FoundStore::open(&stores, &name));
        assert_eq!(found[0].fact, HostFact::Store);
        assert!(!found[0].ok);
        assert_eq!(found[0], Finding::no_store(&name));
        assert_eq!(found[1].fact, HostFact::FreeSpace);
        let little = free_space_of(MIB, Path::new("/srv"));
        assert!(!little.ok && little.detail.as_str().contains("a publish needs 2048 MiB"));
        assert!(free_space_of(PUBLISH_MIN_FREE_BYTES, Path::new("/srv")).ok);
    }

    /// A Store that does not open is not a missing one: nobody is to make a
    /// new one beside it.
    #[test]
    fn a_store_that_does_not_open_is_said_to_be_there() {
        let home = tempfile::tempdir().unwrap();
        let stores = StoresDir::of_home(home.path());
        let name = StoreName::new("main").unwrap();
        let broken = StoreError::Unsafe {
            path: "/srv/main".into(),
            reason: "is no directory",
        };
        let found = store_findings(&stores, &name, Err(broken));
        assert_eq!(
            found[0].detail.as_str(),
            "Store main is there, but does not open: /srv/main: is no directory"
        );
    }

    #[test]
    fn a_full_file_system_names_what_helps_without_the_store() {
        let full = free_space_of(STORE_MIN_FREE_BYTES - 1, Path::new("/srv"));
        assert!(!full.ok);
        assert_eq!(
            full.detail.as_str(),
            "0 MiB free on the file system of /srv: vsd cannot write to the Store, so most \
             commands are refused, and what runs goes on. Remove other files there first, a few \
             MiB are enough; then prune Releases"
        );
    }
}
