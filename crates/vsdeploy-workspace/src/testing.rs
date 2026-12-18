//! Shared fixtures of the unit tests.

use crate::{StoreId, remote::Remote};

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

/// Wait until another thread is blocked on the `flock` of `path`, as
/// `/proc/locks` shows a waiter (`->`) on its inode; fail after 10 s. A test
/// of what a command does once it has a lock another one holds needs the
/// command to be at the lock, not merely started: a fixed sleep would let it
/// pass without testing anything.
pub(crate) fn wait_for_a_waiter(path: &std::path::Path) {
    use std::os::unix::fs::MetadataExt as _;
    let metadata = std::fs::metadata(path).unwrap();
    let dev = metadata.dev();
    let (major, minor) = (rustix::fs::major(dev), rustix::fs::minor(dev));
    let file = format!("{major:02x}:{minor:02x}:{}", metadata.ino());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let locks = std::fs::read_to_string("/proc/locks").unwrap();
        let waiting = locks.lines().any(|line| {
            let mut words = line.split_whitespace().skip(1);
            words.next() == Some("->") && words.any(|word| word == file)
        });
        if waiting {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "nothing waits for the lock of {}",
            path.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
