//! Validated values. Each type checks its rule once, in its constructor; a value
//! that exists is valid.
use std::{fmt, path::Path, str::FromStr};

/// A value that breaks the rule of its type.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid {kind}: {rule}")]
pub struct ValueError {
    kind: &'static str,
    rule: &'static str,
}
impl ValueError {
    pub const fn new(kind: &'static str, rule: &'static str) -> Self {
        Self { kind, rule }
    }
    pub fn kind(&self) -> &'static str {
        self.kind
    }
    pub fn rule(&self) -> &'static str {
        self.rule
    }
}

macro_rules! text_value {
    ($($(#[$meta:meta])* $name:ident = $kind:literal, $check:path;)+) => {$(
        $(#[$meta])*
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);
        impl $name {
            pub fn new(value: impl Into<String>) -> Result<Self, ValueError> {
                let value = value.into();
                $check(&value).map_err(|rule| ValueError::new($kind, rule))?;
                Ok(Self(value))
            }
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({:?})", stringify!($name), self.0)
            }
        }
        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }
        impl std::borrow::Borrow<str> for $name {
            fn borrow(&self) -> &str {
                &self.0
            }
        }
        impl FromStr for $name {
            type Err = ValueError;
            fn from_str(value: &str) -> Result<Self, Self::Err> {
                Self::new(value)
            }
        }
        impl TryFrom<String> for $name {
            type Error = ValueError;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }
        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                crate::text_serde::serialize(stringify!($name), self, serializer)
            }
        }
        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                crate::text_serde::deserialize(stringify!($name), deserializer)
            }
        }
    )+};
}

type Rule = Result<(), &'static str>;

fn label(value: &str) -> Rule {
    if value.is_empty() || value.chars().count() > 80 {
        return Err("expected 1 to 80 characters");
    }
    if value.chars().any(char::is_control) {
        return Err("control characters are not allowed");
    }
    Ok(())
}

fn log_pattern(value: &str) -> Rule {
    if value.is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
        return Err("expected 1 to 256 bytes without control characters");
    }
    Ok(())
}

fn log_cursor(value: &str) -> Rule {
    let printable = |c: char| c.is_ascii_graphic();
    if value.is_empty() || value.len() > 512 || !value.chars().all(printable) {
        return Err("expected 1 to 512 printable ASCII characters");
    }
    Ok(())
}

fn version(value: &str) -> Rule {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 {
        return Err("expected 1 to 128 characters");
    }
    if !bytes[0].is_ascii_alphanumeric()
        || !bytes
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(c))
    {
        return Err("expected ASCII letters, digits and '._+-', starting with a letter or digit");
    }
    Ok(())
}

fn logical(value: &str) -> Rule {
    let bytes = value.as_bytes();
    if bytes.len() > 48
        || !bytes.first().is_some_and(u8::is_ascii_lowercase)
        || !bytes
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
    {
        return Err("expected [a-z][a-z0-9-]{0,47}");
    }
    Ok(())
}

fn store_name(value: &str) -> Rule {
    let bytes = value.as_bytes();
    if bytes.len() > 32
        || !bytes.first().is_some_and(u8::is_ascii_lowercase)
        || !bytes
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
    {
        return Err("expected [a-z][a-z0-9-]{0,31}");
    }
    Ok(())
}

fn basename(value: &str) -> Rule {
    if value.is_empty() || value.len() > 255 {
        return Err("expected 1 to 255 bytes");
    }
    if matches!(value, "." | "..") || value.contains(['/', '\\']) {
        return Err("expected a file name without directories");
    }
    if value.chars().any(char::is_control) {
        return Err("control characters are not allowed");
    }
    Ok(())
}

fn relative(value: &str) -> Rule {
    if value.is_empty()
        || value.chars().any(char::is_control)
        || value.contains('\\')
        || value.split('/').any(|part| matches!(part, "" | "." | ".."))
        || Path::new(value)
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err("expected a canonical Project-relative path, such as deploy/Containerfile");
    }
    Ok(())
}

/// D35: the grammar of the other typed names, so a name needs no quoting and
/// cannot be an `@` form, an option or a number; D27a: never an ID prefix.
fn installation_name(value: &str) -> Rule {
    logical(value)?;
    if value.parse::<crate::reference::IdPrefix>().is_ok() {
        return Err(
            "a name must not look like an ID (only hex digits and dashes, 4 or more digits)",
        );
    }
    Ok(())
}

fn single_line(value: &str) -> Rule {
    if value.trim().is_empty() || value.chars().count() > 1024 {
        return Err("expected 1 to 1024 characters");
    }
    if value.chars().any(char::is_control) {
        return Err("control characters are not allowed");
    }
    Ok(())
}

fn env_name(value: &str) -> Rule {
    let bytes = value.as_bytes();
    if bytes.len() > 128
        || !bytes
            .first()
            .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
        || !bytes
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'_')
    {
        return Err("expected [A-Za-z_][A-Za-z0-9_]{0,127}");
    }
    Ok(())
}

fn mount_path(value: &str) -> Rule {
    let Some(rest) = value.strip_prefix('/') else {
        return Err("expected an absolute path");
    };
    if value.len() > 1024
        || rest.is_empty()
        || rest.split('/').any(|part| matches!(part, "" | "." | ".."))
        || value
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || ":,%\\\"'".contains(c))
    {
        return Err(
            "expected a canonical absolute path below / without whitespace, quotes, ':', ',', '%' or '\\'",
        );
    }
    Ok(())
}

fn container_user(value: &str) -> Rule {
    let number = |part: &str| {
        !part.is_empty()
            && part.len() <= 10
            && part.bytes().all(|c| c.is_ascii_digit())
            && (part == "0" || !part.starts_with('0'))
            && part.parse::<u32>().is_ok()
    };
    let mut parts = value.split(':');
    let valid = parts.next().is_some_and(number)
        && parts.next().is_none_or(number)
        && parts.next().is_none();
    if !valid {
        return Err("expected a numeric UID[:GID], such as \"1000:1000\"");
    }
    Ok(())
}

fn image_reference(text: &str) -> Rule {
    let (name, digest) = text
        .split_once("@sha256:")
        .ok_or("pin the image by digest: write docker.io/library/postgres:17@sha256:DIGEST; `skopeo inspect --format '{{.Digest}}' docker://IMAGE` prints the digest")?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("the digest after @sha256: has 64 lowercase hex digits");
    }
    let (host, path) = name
        .split_once('/')
        .ok_or("name the registry host, such as docker.io/library/postgres")?;
    let qualified = host.contains('.') || host.contains(':') || host == "localhost";
    let path = path.rsplit_once(':').map_or(path, |(path, tag)| {
        if tag.is_empty() || tag.contains('/') {
            ""
        } else {
            path
        }
    });
    let path_ok = !path.is_empty()
        && path.split('/').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
        });
    if !qualified || !path_ok || text.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(
            "expected a fully qualified image, such as docker.io/library/postgres:17@sha256:…",
        );
    }
    Ok(())
}

text_value! {
    /// A pattern a log line's message must match, in the backend's pattern
    /// language; 1 to 256 bytes, no control characters.
    LogPattern = "log pattern", log_pattern;
    /// Where a log read ended (D21): a token the backend issues with each
    /// answer and alone gives meaning to; the client and the core only carry
    /// it back. 1 to 512 printable ASCII characters.
    LogCursor = "log cursor", log_cursor;
    /// Display name of a Project; a label, never an identity.
    ProjectName = "Project name", label;
    /// Name of an Installation, never an identity: `[a-z][a-z0-9-]{0,47}`
    /// (D35). It is unique among the Project's Installations that are not
    /// removed, and it never looks like an ID prefix, so a name and an ID
    /// cannot be confused (D27a).
    InstallationName = "Installation name", installation_name;
    /// Application or server version text; display only.
    Version = "version", version;
    /// Name of a service, artifact or resource: `[a-z][a-z0-9-]{0,47}`.
    LogicalName = "logical name", logical;
    /// Name of a network of a Store: `[a-z][a-z0-9-]{0,47}`; unique among the
    /// Store's networks that are not removed.
    NetworkName = "network name", logical;
    /// Name of a Store within its runtime account: `[a-z][a-z0-9-]{0,31}`; it
    /// is also its directory name (docs/contracts/store.md, S1).
    StoreName = "Store name", store_name;
    /// Name of a configuration file: a safe file basename.
    ConfigName = "config name", basename;
    /// Canonical Project-relative path: no `..`, no absolute paths.
    RelativePath = "relative path", relative;
    /// One line of human-readable text, such as a failure reason.
    Reason = "reason", single_line;
    /// Name of an environment variable: `[A-Za-z_][A-Za-z0-9_]{0,127}`.
    EnvName = "environment variable name", env_name;
    /// An absolute path inside a container where something is mounted; it
    /// contains nothing that the mount syntax of a backend could split.
    MountPath = "mount path", mount_path;
    /// The numeric `UID[:GID]` a container process runs as; root is allowed,
    /// because rootless containers map it to the runtime account.
    ContainerUser = "container user", container_user;
    /// A fully qualified registry image fixed by digest, such as
    /// `docker.io/library/postgres:17.9-alpine@sha256:…`: a registry host
    /// (with a dot, a port or `localhost`), a path, an optional tag and
    /// `@sha256:` with 64 lowercase hex digits. Pulling it always yields the
    /// same content.
    ImageReference = "image reference", image_reference;
}

impl Version {
    /// Whether both are plain numbers (`1.10` or `v1.9.2`) and this one is the
    /// lower. The text is a label: nothing is said about any other form.
    pub fn precedes(&self, other: &Self) -> bool {
        let numbers = |version: &Self| -> Option<Vec<u64>> {
            let text = version.as_str();
            let text = text.strip_prefix('v').unwrap_or(text);
            text.split('.').map(|part| part.parse().ok()).collect()
        };
        matches!((numbers(self), numbers(other)), (Some(own), Some(other)) if own < other)
    }
}

impl MountPath {
    /// Whether one of the paths lies inside the other or both are equal.
    pub fn overlaps(&self, other: &Self) -> bool {
        let inside =
            |a: &str, b: &str| a == b || a.strip_prefix(b).is_some_and(|r| r.starts_with('/'));
        inside(self.as_str(), other.as_str()) || inside(other.as_str(), self.as_str())
    }
}

impl ImageReference {
    /// The whole grammar of the registry host, the path and the tag. The type
    /// itself asks for less, because earlier vsd published Releases with it;
    /// what is published now must keep this, too.
    pub fn check_names(&self) -> Result<(), &'static str> {
        let name = self.0.split_once('@').map_or(&*self.0, |(name, _)| name);
        let (host, path) = name.split_once('/').unwrap_or(("", name));
        let (path, tag) = match path.rsplit_once(':') {
            Some((path, tag)) => (path, Some(tag)),
            None => (path, None),
        };
        let (host, port) = match host.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (host, None),
        };
        let edges = |part: &str| {
            let plain = |byte: Option<u8>| {
                byte.is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            };
            plain(part.bytes().next()) && plain(part.bytes().last())
        };
        let host_ok = host.split('.').all(|label| {
            edges(label)
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        });
        if !host_ok || port.is_some_and(|port| port.parse::<u16>().is_err()) {
            return Err(
                "expected a registry host in lowercase with an optional port, such as docker.io or registry.example.org:5000",
            );
        }
        if !path.split('/').all(edges) {
            return Err("a part of the image's path starts and ends with a letter or a digit");
        }
        let tag_ok = |tag: &str| {
            tag.len() <= 128
                && !tag.starts_with(['.', '-'])
                && tag
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        };
        if !tag.is_none_or(tag_ok) {
            return Err(
                "a tag has at most 128 letters, digits and '._-' and does not start with '.' or '-'",
            );
        }
        Ok(())
    }
}

impl ContainerUser {
    /// The UID and, when given, the GID.
    pub fn ids(&self) -> (u32, Option<u32>) {
        let mut parts = self.0.split(':');
        let id = |part: Option<&str>| part.and_then(|text| text.parse().ok());
        (id(parts.next()).unwrap_or(0), id(parts.next()))
    }
}

impl Reason {
    /// A reason from any text, such as an error message: control characters
    /// become spaces and the text is cut to the limit; empty text becomes
    /// "unknown reason".
    pub fn lossy(text: &str) -> Self {
        let line: String = text
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(1024)
            .collect();
        let line = if line.trim().is_empty() {
            "unknown reason".to_owned()
        } else {
            line
        };
        Self(line)
    }
}

/// A command line: a non-empty list of non-empty arguments without NUL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Argv(Vec<String>);
impl Argv {
    pub fn new(words: Vec<String>) -> Result<Self, ValueError> {
        if words.is_empty() || words.iter().any(|w| w.is_empty() || w.contains('\0')) {
            return Err(ValueError::new(
                "command",
                "expected non-empty arguments without NUL",
            ));
        }
        Ok(Self(words))
    }
    pub fn program(&self) -> &str {
        self.0.first().map_or("", String::as_str)
    }
    pub fn args(&self) -> &[String] {
        self.0.get(1..).unwrap_or_default()
    }
    pub fn words(&self) -> &[String] {
        &self.0
    }
}

/// SHA-256 of a payload.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest([u8; 32]);
impl Digest {
    pub fn of(data: &[u8]) -> Self {
        let mut hasher = Hasher::default();
        hasher.update(data);
        hasher.finish()
    }
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}
/// A secret key of one Store: names derived with it reveal nothing about the
/// content they name (mounted configuration files, docs/server.md B8).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct StoreKey([u8; 32]);
impl StoreKey {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
    /// HMAC-SHA256 of `data` with this key (RFC 2104).
    pub fn name_of(&self, data: &[u8]) -> Digest {
        let pad = |byte: u8| {
            let mut block = [byte; 64];
            for (slot, key) in block.iter_mut().zip(self.0) {
                *slot ^= key;
            }
            block
        };
        let mut inner = Hasher::default();
        inner.update(&pad(0x36));
        inner.update(data);
        let inner = inner.finish();
        let mut outer = Hasher::default();
        outer.update(&pad(0x5c));
        outer.update(inner.as_bytes());
        outer.finish()
    }
}
impl fmt::Debug for StoreKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StoreKey(..)")
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}
impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Digest({self})")
    }
}
impl FromStr for Digest {
    type Err = ValueError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let invalid = || ValueError::new("digest", "expected 64 lowercase hexadecimal characters");
        let bytes = value.as_bytes();
        if bytes.len() != 64
            || !bytes
                .iter()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
        {
            return Err(invalid());
        }
        let mut digest = [0; 32];
        for (target, pair) in digest.iter_mut().zip(bytes.as_chunks::<2>().0) {
            let text = std::str::from_utf8(pair).map_err(|_| invalid())?;
            *target = u8::from_str_radix(text, 16).map_err(|_| invalid())?;
        }
        Ok(Self(digest))
    }
}

/// Incremental SHA-256 of a payload that arrives or is written in pieces.
#[derive(Clone, Default)]
pub struct Hasher(sha2::Sha256);
impl Hasher {
    pub fn update(&mut self, data: &[u8]) {
        sha2::Digest::update(&mut self.0, data);
    }
    pub fn finish(self) -> Digest {
        Digest(sha2::Digest::finalize(self.0).into())
    }
}

impl serde::Serialize for Digest {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::text_serde::serialize("Digest", self, serializer)
    }
}
impl<'de> serde::Deserialize<'de> for Digest {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::text_serde::deserialize("Digest", deserializer)
    }
}

/// Generation of a Draft: increases by one with every edit.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct DraftGeneration(u64);
impl DraftGeneration {
    pub const INITIAL: Self = Self(0);
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    pub const fn get(self) -> u64 {
        self.0
    }
    pub(crate) fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}
impl fmt::Display for DraftGeneration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Publication order of Releases in a Store; used by the downgrade guard.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct ReleaseSequence(u64);
impl ReleaseSequence {
    /// The number of a Project's first Release.
    pub const FIRST: Self = Self(1);
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    pub const fn get(self) -> u64 {
        self.0
    }
    /// The number after this one.
    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}
impl fmt::Display for ReleaseSequence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// The number of a Revision within its Installation (D29): 1 for the first,
/// one more for each Revision created after it, never reused.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct RevisionNumber(u64);
impl RevisionNumber {
    pub const FIRST: Self = Self(1);
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    pub const fn get(self) -> u64 {
        self.0
    }
    /// The number after this one.
    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}
impl fmt::Display for RevisionNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// Runtime copy of an Installation in native names (D14).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InstanceIndex(u32);
impl InstanceIndex {
    /// The only instance of the first release.
    pub const FIRST: Self = Self(0);
    pub const fn get(self) -> u32 {
        self.0
    }
}
impl fmt::Display for InstanceIndex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// `1h15m` as seconds; `None` unless every part is digits and a unit, the
/// units go from hours down, and each appears once.
pub(crate) fn parse_duration(text: &str) -> Option<std::time::Duration> {
    const UNITS: [(char, u64); 3] = [('h', 3600), ('m', 60), ('s', 1)];
    let mut rest = text;
    let mut total: u64 = 0;
    let mut next_unit = 0;
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !c.is_ascii_digit())?;
        let (number, tail) = rest.split_at(digits);
        let unit = tail.chars().next()?;
        let index = UNITS[next_unit..].iter().position(|(u, _)| *u == unit)? + next_unit;
        let value: u64 = number.parse().ok()?;
        total = total.checked_add(value.checked_mul(UNITS[index].1)?)?;
        next_unit = index + 1;
        rest = &tail[unit.len_utf8()..];
    }
    (!text.is_empty()).then(|| std::time::Duration::from_secs(total))
}

/// A point in time, in milliseconds since the Unix epoch. The domain never reads
/// the clock; callers pass the time in.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct Timestamp(u64);
impl Timestamp {
    pub const fn from_unix_millis(value: u64) -> Self {
        Self(value)
    }
    pub const fn unix_millis(self) -> u64 {
        self.0
    }
    /// `YYYY-MM-DDTHH:MM:SS.mmmZ` (UTC, proleptic Gregorian).
    pub fn rfc3339(self) -> String {
        let seconds = self.0 / 1000;
        let days = i64::try_from(seconds / 86_400).unwrap_or(i64::MAX / 2);
        let of_day = seconds % 86_400;
        let (year, month, day) = civil_from_days(days);
        format!(
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
            of_day / 3600,
            of_day % 3600 / 60,
            of_day % 60,
            self.0 % 1000
        )
    }
}

impl Timestamp {
    /// The form [`Timestamp::rfc3339`] writes, with or without the
    /// milliseconds: `2026-11-24T18:45:00Z`, `2026-11-24T18:45:00.123Z`. UTC
    /// only, so a time copied from vsd's output reads back the same.
    pub fn parse_rfc3339(text: &str) -> Option<Self> {
        let text = text.strip_suffix('Z')?;
        let (date, time) = text.split_once('T')?;
        let (clock, millis) = match time.split_once('.') {
            Some((clock, fraction)) if fraction.len() == 3 => (clock, number(fraction)?),
            Some(_) => return None,
            None => (time, 0),
        };
        let fields = |part: &str, widths: [usize; 3], separator: char| -> Option<[u64; 3]> {
            let mut values = [0; 3];
            let mut parts = part.split(separator);
            for (value, width) in values.iter_mut().zip(widths) {
                let field = parts.next().filter(|field| field.len() == width)?;
                *value = number(field)?;
            }
            parts.next().is_none().then_some(values)
        };
        let [year, month, day] = fields(date, [4, 2, 2], '-')?;
        let [hour, minute, second] = fields(clock, [2, 2, 2], ':')?;
        if !(1..=12).contains(&month)
            || !(1..=days_in_month(year, month)).contains(&day)
            || hour > 23
            || minute > 59
            || second > 59
            || year < 1970
        {
            return None;
        }
        let days = u64::try_from(days_from_civil(
            i64::try_from(year).ok()?,
            i64::try_from(month).ok()?,
            i64::try_from(day).ok()?,
        ))
        .ok()?;
        let seconds = days * 86_400 + hour * 3600 + minute * 60 + second;
        Some(Self(seconds.checked_mul(1000)?.checked_add(millis)?))
    }
}

/// Decimal digits only.
fn number(text: &str) -> Option<u64> {
    text.bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| text.parse().ok())
        .flatten()
}

fn days_in_month(year: u64, month: u64) -> u64 {
    match month {
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The day count since 1970-01-01 of a calendar date: the inverse of
/// [`civil_from_days`], after the same description by Howard Hinnant.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let shifted_month = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The calendar date of a day count since 1970-01-01, after the well-known
/// "days from civil" inversion by Howard Hinnant (an algorithm description,
/// no code copied).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_allow_unicode_up_to_80_characters_without_controls() {
        assert!(ProjectName::new("Приложение".repeat(8)).is_ok());
        assert!(ProjectName::new("x".repeat(81)).is_err());
        assert!(ProjectName::new("").is_err());
        let id = "123e4567-e89b-12d3-a456-426614174000";
        assert!(ProjectName::new(id).is_ok());
        assert_eq!(ProjectName::new("").unwrap_err().kind(), "Project name");
    }

    /// D35: an Installation name is typed in commands, so it has the grammar
    /// of the other typed names and collides with no other form of a value.
    #[test]
    fn installation_names_are_typed_names_and_never_look_like_another_value() {
        for name in ["abc", "staging", "cafe-1x", "a-b-c", "web2"] {
            assert!(InstallationName::new(name).is_ok(), "{name}");
        }
        let id = "123e4567-e89b-12d3-a456-426614174000";
        assert!(InstallationName::new(id).is_err(), "never an ID");
        for prefix_like in ["cafe", "dead-beef", "abcdef"] {
            assert!(InstallationName::new(prefix_like).is_err(), "{prefix_like}");
        }
        for other in [
            "",
            "main staging",
            "Web",
            "@",
            "@0",
            "@57",
            "5",
            "12",
            "#6",
            "-x",
            "--yes",
            "a/b",
            "bad\u{7f}name",
        ] {
            assert!(InstallationName::new(other).is_err(), "{other:?}");
        }
        assert!(InstallationName::new("a".repeat(49)).is_err());
    }

    #[test]
    fn logical_names_follow_their_grammar() {
        for valid in ["a", "app", "web-db2", &format!("a{}", "b".repeat(47))] {
            assert!(LogicalName::new(valid).is_ok(), "{valid}");
        }
        for invalid in ["", "App", "1app", "-app", "app_x", "../a", &"a".repeat(49)] {
            assert!(LogicalName::new(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn store_names_are_short_directory_names() {
        for valid in ["main", "team-b2", &format!("a{}", "b".repeat(31))] {
            assert!(StoreName::new(valid).is_ok(), "{valid}");
        }
        for invalid in ["", "Main", "2nd", "-x", "a_b", "a/b", "..", &"a".repeat(33)] {
            assert!(StoreName::new(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn config_names_are_safe_basenames() {
        for valid in ["settings.json", ".env.example", "a b"] {
            assert!(ConfigName::new(valid).is_ok(), "{valid}");
        }
        for invalid in ["", ".", "..", "a/b", "a\\b", "bad\nname", &"x".repeat(256)] {
            assert!(ConfigName::new(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn relative_paths_are_canonical_and_stay_inside_the_project() {
        for valid in ["a", "deploy/Containerfile", ".hidden/x"] {
            assert!(RelativePath::new(valid).is_ok(), "{valid}");
        }
        for invalid in [
            "", "/a", "a/", "a//b", "./a", "a/./b", "a/../b", "..", "a\\b", "a\nb",
        ] {
            assert!(RelativePath::new(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn versions_and_reasons_have_bounded_text() {
        assert!(Version::new("1.0.0+build-2").is_ok());
        for invalid in ["", ".1", "1 0", &"1".repeat(129)] {
            assert!(Version::new(invalid).is_err(), "{invalid}");
        }
        assert!(Reason::new("check failed").is_ok());
        assert!(Reason::new(" ").is_err());
        assert!(Reason::new("two\nlines").is_err());
        assert_eq!(Reason::lossy("two\nlines").as_str(), "two lines");
        assert_eq!(Reason::lossy(" \n").as_str(), "unknown reason");
        assert_eq!(Reason::lossy(&"x".repeat(2000)).as_str().len(), 1024);
    }

    #[test]
    fn argv_needs_non_empty_words_without_nul() {
        let argv = Argv::new(vec!["python".into(), "app.py".into()]).unwrap();
        assert_eq!(argv.program(), "python");
        assert_eq!(argv.args(), ["app.py".to_owned()]);
        assert!(Argv::new(Vec::new()).is_err());
        assert!(Argv::new(vec![String::new()]).is_err());
        assert!(Argv::new(vec!["a\0b".into()]).is_err());
    }

    #[test]
    fn digests_are_sha256_in_lowercase_hex() {
        let digest = Digest::of(b"abc");
        let text = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(digest.to_string(), text);
        assert_eq!(text.parse::<Digest>().unwrap(), digest);
        assert!(text.to_uppercase().parse::<Digest>().is_err());
        assert!(text[1..].parse::<Digest>().is_err());
        assert_eq!(Digest::from_bytes(*digest.as_bytes()), digest);
    }

    #[test]
    fn counters_start_where_the_model_says() {
        assert_eq!(DraftGeneration::INITIAL.get(), 0);
        assert_eq!(
            DraftGeneration::INITIAL.next(),
            Some(DraftGeneration::new(1))
        );
        assert_eq!(DraftGeneration::new(u64::MAX).next(), None);
        assert_eq!(InstanceIndex::FIRST.get(), 0);
        assert!(ReleaseSequence::new(2) > ReleaseSequence::new(1));
    }

    #[test]
    fn only_versions_of_plain_numbers_have_an_order() {
        let precedes = |one: &str, other: &str| {
            Version::new(one)
                .unwrap()
                .precedes(&Version::new(other).unwrap())
        };
        assert!(precedes("1.9.0", "v1.10.0"));
        assert!(!precedes("1.10.0", "1.9.0"));
        assert!(!precedes("1.0.0", "1.0.0"));
        assert!(!precedes("1.0.0-rc1", "1.0.0"));
        assert!(!precedes("nightly", "stable"));
    }

    #[test]
    fn text_values_validate_when_deserialized() {
        assert!(serde_json::from_str::<LogicalName>("\"app\"").is_ok());
        assert!(serde_json::from_str::<LogicalName>("\"App\"").is_err());
    }
}

#[cfg(test)]
mod keyed_tests {
    use super::StoreKey;

    #[test]
    fn keyed_names_are_hmac_sha256() {
        // RFC 4231, test case 2 needs a 4-byte key; with a 32-byte key of
        // 0x0b the result below was computed with Python's hmac module.
        let key = StoreKey::from_bytes([0x0b; 32]);
        assert_eq!(
            key.name_of(b"Hi There").to_string(),
            "198a607eb44bfbc69903a0f1cf2bbdc5ba0aa3f3d9ae3c1c7a3b1696a0b68cf7"
        );
        assert_ne!(
            key.name_of(b"a"),
            StoreKey::from_bytes([1; 32]).name_of(b"a")
        );
        assert_eq!(format!("{key:?}"), "StoreKey(..)");
    }
}
