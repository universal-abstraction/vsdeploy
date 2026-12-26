//! What `vsd doctor` reads about a Store on this host: that it
//! opens, and the free space a publish needs. The backend's own facts come
//! from its `Host` capability.
use crate::{
    operations::PUBLISH_MIN_FREE_BYTES,
    store::{FoundStore, SCHEMA, StoreError, StoresDir},
};
use std::path::Path;
use vsdeploy_domain::{
    StoreName,
    host::{Finding, HostFact},
};

const MIB: u64 = 1024 * 1024;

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
        Err(StoreError::NotFound(_)) => Finding::problem(
            HostFact::Store,
            format!("Store {name} does not exist; `vsd store init REMOTE/{name}` creates it"),
        ),
        Err(error) => Finding::problem(HostFact::Store, error.to_string()),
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
    fn a_missing_store_and_little_space_say_what_to_do() {
        let home = tempfile::tempdir().unwrap();
        let stores = StoresDir::of_home(home.path());
        let name = StoreName::new("main").unwrap();
        let found = store_findings(&stores, &name, FoundStore::open(&stores, &name));
        assert_eq!(found[0].fact, HostFact::Store);
        assert!(!found[0].ok);
        assert!(
            found[0]
                .detail
                .as_str()
                .contains("vsd store init REMOTE/main")
        );
        assert_eq!(found[1].fact, HostFact::FreeSpace);
        let little = free_space_of(MIB, Path::new("/srv"));
        assert!(!little.ok && little.detail.as_str().contains("a publish needs 2048 MiB"));
        assert!(free_space_of(PUBLISH_MIN_FREE_BYTES, Path::new("/srv")).ok);
    }
}
