//! Files that never enter a source archive: private paths and content that looks
//! like credentials, keys, databases or Remote profiles.
use regex::{Regex, bytes};
use serde::{Deserialize, de::IgnoredAny};
use std::{path::Path, sync::LazyLock};
use vsdeploy_domain::manifest::MANIFEST_PATH;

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

/// A key that names a credential, with the quote of a JSON key, and its
/// value: in either quotes, or a bare word with the character after it.
#[allow(
    clippy::expect_used,
    reason = "a constant pattern; the tests of this module compile it"
)]
static SECRET: LazyLock<bytes::Regex> = LazyLock::new(|| {
    bytes::Regex::new(concat!(
        r"(?i)(?<key>password|token|api_key|secret_access_key|secret_key|secret)",
        r#"(?<json>["'])?\s*[:=]\s*"#,
        r#"(?:"(?<double>[^"\s]{16,})|'(?<single>[^'\s]{16,})|"#,
        r"(?<bare>[A-Za-z0-9_/+-]{16,})(?<after>[(\[])?)",
    ))
    .expect("constant secret pattern")
});

/// The rule that makes `path` private, for the person who selected it:
/// a path is no secret, so the error names it and the rule. A path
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
pub(super) fn content_rule(data: &[u8]) -> Option<String> {
    if data.starts_with(b"version https://git-lfs.github.com/spec/") {
        return Some(
            "it is a Git LFS pointer, not the file itself; run `git lfs pull` and publish the \
             directory instead of a Git revision"
                .into(),
        );
    }
    if data.windows(16).any(|window| window == b"PRIVATE KEY-----") {
        return Some("it holds a private key".into());
    }
    if data.starts_with(b"SQLite format 3\0") {
        return Some("it is an SQLite database".into());
    }
    if let Some((line, key)) = secret(data) {
        return Some(format!(
            "line {line} gives `{key}` a real-looking value; start an example value with CHANGEME"
        ));
    }
    if target_profile(data) {
        return Some("it looks like a Remote profile".into());
    }
    None
}

/// The line and the key of the first credential in `data`.
fn secret(data: &[u8]) -> Option<(usize, String)> {
    let found = SECRET.captures_iter(data).find(is_secret)?;
    let key = found.name("key")?;
    let before = &data[..key.start()];
    let line = before.split(|byte| *byte == b'\n').count();
    Some((line, String::from_utf8_lossy(key.as_bytes()).into_owned()))
}

fn is_secret(found: &bytes::Captures<'_>) -> bool {
    let text = |name| found.name(name).map(|value| value.as_bytes());
    let key = text("key").unwrap_or_default();
    let digit = |value: &[u8]| value.iter().any(u8::is_ascii_digit);
    if let Some(value) = text("double").or_else(|| text("single")) {
        // Words alone are a label, not a secret, except where a plain key
        // is given a word of the characters credentials are made of.
        let plain = text("json").is_none();
        let credential = |c: &u8| c.is_ascii_alphanumeric() || b"_/-".contains(c);
        return !example(value) && (digit(value) || plain && value.iter().take(16).all(credential));
    }
    let Some(value) = text("bare") else {
        return false;
    };
    // `token = session_token(user)` and `{token: sessionToken}` are code; an
    // environment file writes its keys in capitals.
    let mixed =
        value.iter().any(u8::is_ascii_lowercase) && value.iter().any(u8::is_ascii_uppercase);
    let identifier =
        !digit(value) && (mixed || value.contains(&b'_')) && key.iter().any(u8::is_ascii_lowercase);
    !example(value) && text("after").is_none() && !identifier
}

/// A value to be replaced, a reference to one kept elsewhere, or an address.
fn example(value: &[u8]) -> bool {
    let has = |part: &[u8]| value.windows(part.len()).any(|window| window == part);
    ["CHANGEME", "EXAMPLE", "$", "{", "<", "%"]
        .iter()
        .any(|start| value.starts_with(start.as_bytes()))
        || has(b"${")
        || has(b"{{")
        || has(b"://")
}

/// The message of a selected file the policy refuses: the file, the rule
/// and the way on.
pub(super) fn refused(path: &str, rule: &str) -> String {
    format!("{path} cannot be published: {rule}; exclude it in [sources] of {MANIFEST_PATH}")
}

/// The refusal of a selected path that no archive can carry.
pub(super) fn unusable_name(path: &str) -> String {
    format!(
        "\"{}\" cannot be published: a source path is UTF-8 without `\\` and control characters; \
         rename it or exclude it in [sources] of {MANIFEST_PATH}",
        path.escape_debug()
    )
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
    std::str::from_utf8(data).is_ok_and(|text| toml::from_str::<ProfileShape>(text).is_ok())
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
            assert!(path_rule(path, false).is_some(), "{path}");
        }
        for path in ["app.py", "config/.env.example", "deploy/project.toml"] {
            assert!(path_rule(path, false).is_none(), "{path}");
        }
    }

    #[test]
    fn private_content_is_recognized_whatever_the_name() {
        let profile = include_str!("../../../profiles/remote.example.toml");
        for data in [
            "-----BEGIN OPENSSH PRIVATE KEY-----",
            "SQLite format 3\0rest",
            "API_KEY = \"abcdefghijklmnopqrstuvwx\"",
            "API_KEY=abcdefgh_ijklmnopqrstuvwx",
            "token = abcdefghijklmnopqrstuvwx",
            r#"{"api_key": "sk_live_abcdefghijklmnop1234"}"#,
            r#"{"password": "abcdefghijklmnop1234"}"#,
            "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI/K7MDENG+bPxRfiCY",
            "SECRET_KEY = 'django-insecure-4x$kq!z'",
            r#"password="p@ssw0rd!with.many.symbols.9""#,
            "token: eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0",
            "version https://git-lfs.github.com/spec/v1\noid sha256:00",
            profile,
            "schema = 1\n[connection]\nhost = \"h\"\n",
        ] {
            assert!(content_rule(data.as_bytes()).is_some(), "{data}");
        }
        for data in [
            "token = CHANGEME_abcdefghijklmnop",
            "password: short",
            "print()",
            "schema = 4\n[project]\nname = \"app\"\n",
            "token = generate_session_token(user)",
            "token = sha256_of_the_session(user)",
            "const x = {token: authenticationToken}",
            "password: ${DATABASE_PASSWORD_2}",
            r#"password = "${DATABASE_PASSWORD_2}""#,
            r#"token: "https://auth.example.com/v2/token""#,
            r#"{"password": "Passwortwiederholung"}"#,
        ] {
            assert_eq!(content_rule(data.as_bytes()), None, "{data}");
        }
    }

    #[test]
    fn a_secret_is_named_by_its_line_and_never_shown() {
        let rule = content_rule(b"a = 1\n\n\"api_key\": \"sk_live_abcdefghijklmnop1234\"").unwrap();
        assert!(rule.starts_with("line 3 gives `api_key`"), "{rule}");
        assert!(!rule.contains("sk_live"), "{rule}");
    }
}
