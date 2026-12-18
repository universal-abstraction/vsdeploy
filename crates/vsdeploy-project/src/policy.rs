//! Files that never enter a source archive: private paths and content that looks
//! like credentials, keys, databases or Remote profiles.
use regex::{Regex, bytes};
use serde::{Deserialize, de::IgnoredAny};
use std::{path::Path, sync::LazyLock};

/// Directories no Project may publish, whatever `[sources] allow` says: Git's
/// own and the working copy's private state (configuration copies, D31).
const NEVER_PUBLISHED: &[&str] = &[".git", ".vsd"];
/// Directories that usually hold caches, local state or secrets; a Project
/// may allow a path in them (`[sources] allow`).
const PRIVATE_DIRECTORIES: &[&str] = &[
    ".venv",
    ".uv-cache",
    ".cargo-home",
    "target",
    ".out",
    "__pycache__",
    "secrets",
    "profiles",
    "backups",
];
const PRIVATE_NAMES: &[&str] = &["id_rsa", "id_ed25519", "deploy.local.toml"];

#[allow(
    clippy::expect_used,
    reason = "a constant pattern; the tests of this module compile it"
)]
static PRIVATE_FILE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\.(env|key|pem|p12|db|sqlite3?)(-(wal|shm|journal))?$")
        .expect("constant private-file pattern")
});

#[allow(
    clippy::expect_used,
    reason = "a constant pattern; the tests of this module compile it"
)]
static SECRET: LazyLock<bytes::Regex> = LazyLock::new(|| {
    bytes::Regex::new(r#"(?i)(password|token|api_key|secret)\s*[:=]\s*["']?([A-Za-z0-9_/-]{16,})"#)
        .expect("constant secret pattern")
});

/// Whether `path` names a private file, whatever its content.
pub(super) fn private_path(path: &str) -> bool {
    path_rule(path, false).is_some()
}

/// The rule that makes `path` private, for the person who selected it
///: a path is no secret, so the error names it and the rule. A path
/// the Project allows (`allowed`) passes every rule of its name except the
/// directories no Project publishes.
pub(super) fn path_rule(path: &str, allowed: bool) -> Option<String> {
    if let Some(directory) = path.split('/').find(|part| NEVER_PUBLISHED.contains(part)) {
        return Some(format!(
            "`{directory}` is never published, whatever [sources] allow says"
        ));
    }
    if allowed {
        return None;
    }
    let allow = "; list it in [sources] allow if it is meant to be published";
    let file = Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_lowercase();
    if let Some(directory) = path
        .split('/')
        .find(|part| PRIVATE_DIRECTORIES.contains(part))
    {
        return Some(format!(
            "it is inside a private directory `{directory}`{allow}"
        ));
    }
    if file.starts_with(".env") && !file.ends_with(".example") {
        return Some(format!(
            "an .env file is private unless it ends with .example{allow}"
        ));
    }
    if PRIVATE_FILE.is_match(&file) || PRIVATE_NAMES.contains(&file.as_str()) {
        return Some(format!("`{file}` is a private file type or name{allow}"));
    }
    None
}

/// The rule private `data` matches, never its content.
pub(super) fn content_rule(data: &[u8]) -> Option<&'static str> {
    if data.windows(16).any(|window| window == b"PRIVATE KEY-----") {
        return Some("it holds a private key");
    }
    if data.starts_with(b"SQLite format 3\0") {
        return Some("it is an SQLite database");
    }
    if SECRET
        .captures_iter(data)
        .any(|capture| !capture[2].starts_with(b"CHANGEME") && !capture[2].starts_with(b"EXAMPLE"))
    {
        return Some(
            "it assigns a password, token, api_key or secret a real-looking value; start example values with CHANGEME",
        );
    }
    if target_profile(data) {
        return Some("it looks like a Remote profile");
    }
    None
}

/// The message of a selected file the policy refuses: the file, the rule
/// and the ways on.
pub(super) fn refused(path: &str, rule: &str) -> String {
    format!(
        "{path} cannot be published: {rule}; exclude it in [sources] of deploy/project.toml or rename it"
    )
}

/// Whether `data` looks private: a key, a database, a secret assignment with a
/// real-looking value, or a Remote profile under any name.
pub(super) fn private_content(data: &[u8]) -> bool {
    content_rule(data).is_some()
}

/// The top-level shape of a Remote profile of any schema: a schema number and
/// a `[connection]` table. Detection is about privacy, not about reading it.
#[derive(Deserialize)]
struct ProfileShape {
    #[serde(rename = "schema")]
    _schema: i64,
    #[serde(rename = "connection")]
    _connection: IgnoredAny,
}

fn target_profile(data: &[u8]) -> bool {
    std::str::from_utf8(data)
        .ok()
        .is_some_and(|text| toml::from_str::<ProfileShape>(text).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_paths_are_recognized_by_directory_and_name() {
        for path in [
            ".git/config",
            "a/.vsd/x",
            "config/.env",
            "keys/server.pem",
            "db.sqlite3-wal",
            "id_rsa",
        ] {
            assert!(private_path(path), "{path}");
        }
        for path in ["app.py", "config/.env.example", "deploy/project.toml"] {
            assert!(!private_path(path), "{path}");
        }
    }

    #[test]
    fn private_content_is_recognized_whatever_the_name() {
        let profile = include_str!("../../../profiles/remote.example.toml");
        for data in [
            b"-----BEGIN OPENSSH PRIVATE KEY-----".as_slice(),
            b"SQLite format 3\0rest",
            b"API_KEY = \"abcdefghijklmnopqrstuvwx\"",
            profile.as_bytes(),
            b"schema = 1\n[connection]\nhost = \"h\"\n",
        ] {
            assert!(private_content(data), "{}", String::from_utf8_lossy(data));
        }
        for data in [
            b"token = CHANGEME_abcdefghijklmnop".as_slice(),
            b"password: short",
            b"print()",
            b"schema = 4\n[project]\nname = \"app\"\n",
        ] {
            assert!(!private_content(data), "{}", String::from_utf8_lossy(data));
        }
    }
}
