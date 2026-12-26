//! Shared fixtures of the unit tests.

use vsdeploy_workspace::{StoreId, remote::Remote};

/// The example Remote profile, listing Store `main` with `id`.
pub(crate) fn fixture_remote(id: StoreId) -> Remote {
    Remote::parse(&fixture_profile(id)).unwrap()
}

/// The text of the example Remote profile, listing Store `main` with `id`.
pub(crate) fn fixture_profile(id: StoreId) -> String {
    include_str!("../../../profiles/remote.example.toml")
        .replace("# [stores.main]", "[stores.main]")
        .replace("# id = \"RETURNED_STORE_UUID\"", &format!("id = \"{id}\""))
        .replace("example.invalid", "unused.invalid")
        .replace("runtime_user = \"vsd\"", "runtime_user = \"runtime\"")
}
