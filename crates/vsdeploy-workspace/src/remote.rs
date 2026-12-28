//! Remote profiles: how a server is reached (a host and its runtime
//! account) and which Stores it holds (docs/contracts/transport.md). A
//! profile is read, never written. It gives the client its transport and
//! launch (D38); the client itself reads no file.
use crate::error::WorkspaceError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use vsdeploy_client::{
    ClientError,
    transport::{
        AbsolutePath, Access, Account, Launch,
        ssh::{Host, Ssh, SshSettings},
    },
};
use vsdeploy_domain::{StoreId, StoreName};

const REMOTE_SCHEMA: u32 = 2;

/// A commented profile to start from.
pub const EXAMPLE: &str = include_str!("../../../profiles/remote.example.toml");

#[derive(Debug, thiserror::Error)]
pub enum RemoteError {
    #[error("cannot decode Remote profile: {message}")]
    Decode {
        message: String,
        #[source]
        source: Box<toml::de::Error>,
    },
    #[error("Remote profile schema {0} is not supported; this vsd reads schema 2 profiles")]
    Schema(u32),
    #[error("{field}: {rule}")]
    InvalidField {
        field: &'static str,
        rule: &'static str,
    },
    #[error(
        "the Remote profile lists no Store {0}; add the [stores.{0}] entry that `vsd store show` \
         prints for a Store that exists, or `vsd store init` for a new one"
    )]
    UnknownStore(StoreName),
}

fn invalid(field: &'static str, rule: &'static str) -> RemoteError {
    RemoteError::InvalidField { field, rule }
}

fn decode_error(source: toml::de::Error, data: &str) -> RemoteError {
    let message = if let Some(span) = source.span() {
        let before = data.get(..span.start).unwrap_or(data);
        let line = before.bytes().filter(|&c| c == b'\n').count() + 1;
        let column = before
            .rsplit('\n')
            .next()
            .unwrap_or_default()
            .chars()
            .count()
            + 1;
        format!("{} at line {line}, column {column}", source.message())
    } else {
        source.message().to_owned()
    };
    RemoteError::Decode {
        message,
        source: Box::new(source),
    }
}

/// Why the profile of a Remote cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum RemoteLoadError {
    #[error("Remote profile is missing: {0}")]
    Missing(PathBuf),
    #[error("cannot read Remote profile {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid Remote profile {path}: {source}")]
    Decode {
        path: PathBuf,
        #[source]
        source: RemoteError,
    },
    /// A file among the profiles that no command can name.
    #[error("{path} is no Remote profile: {source}")]
    Name {
        path: PathBuf,
        #[source]
        source: InvalidRemoteName,
    },
    #[error("cannot resolve Remote profile path {path}: {source}")]
    Canonicalize {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

impl RemoteLoadError {
    /// The reason alone, for a place that already names the profile.
    pub fn reason(&self) -> String {
        match self {
            Self::Missing(_) => "missing".to_owned(),
            Self::Read { source, .. } | Self::Canonicalize { source, .. } => source.to_string(),
            Self::Decode {
                source: RemoteError::Decode { message, .. },
                ..
            } => message.clone(),
            Self::Decode { source, .. } => source.to_string(),
            Self::Name { source, .. } => source.to_string(),
        }
    }
}

/// A checked Remote profile. It is only built by parsing a profile, so every
/// value it holds passed the rules of its type.
#[derive(Clone, Debug)]
pub struct Remote {
    connection: SshSettings,
    launch: Launch,
    stores: BTreeMap<StoreName, StoreEntry>,
}

/// A Store the operator listed in the profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoreEntry {
    pub id: StoreId,
    /// Every mutation on this Target asks first (D31): a guard against the
    /// person's own mistake, which authorizes nothing.
    pub protected: bool,
}

impl Remote {
    pub fn parse(data: &str) -> Result<Self, RemoteError> {
        // The schema is read first so that an older profile gets this message
        // instead of a complaint about its fields.
        let probe: SchemaProbe = toml::from_str(data).map_err(|e| decode_error(e, data))?;
        if probe.schema != REMOTE_SCHEMA {
            return Err(RemoteError::Schema(probe.schema));
        }
        let raw: RemoteDocument = toml::from_str(data).map_err(|e| decode_error(e, data))?;
        let access = match raw.access {
            AccessDocument::Sudo { runtime_user } => Access::Sudo {
                runtime_user: runtime_account(runtime_user)?,
            },
            AccessDocument::Direct {} => {
                if raw.connection.user.as_deref() == Some("root") {
                    return Err(invalid(
                        "connection.user",
                        "direct access logs in as the runtime account, which must not be root",
                    ));
                }
                Access::Direct
            }
        };
        Ok(Self {
            connection: raw.connection.try_into()?,
            launch: Launch {
                access,
                binary: AbsolutePath::new(raw.server.binary)
                    .map_err(|rule| invalid("server.binary", rule))?,
            },
            stores: raw
                .stores
                .into_iter()
                .map(|(name, store)| {
                    let entry = StoreEntry {
                        id: store.id,
                        protected: store.protected,
                    };
                    (name, entry)
                })
                .collect(),
        })
    }
    /// How OpenSSH reaches the host.
    pub fn connection(&self) -> &SshSettings {
        &self.connection
    }
    /// How the server is started as the runtime account.
    pub fn launch(&self) -> &Launch {
        &self.launch
    }
    pub fn access(&self) -> &Access {
        &self.launch.access
    }
    /// Absolute path of `vsd-server` on the host.
    pub fn server(&self) -> &str {
        self.launch.binary.as_str()
    }
    /// The transport this profile describes.
    pub fn ssh(&self) -> Ssh {
        Ssh::new(self.connection.clone(), self.launch.clone())
    }
    /// `error` of a connection to this Remote that brought no answer.
    pub fn unreached(&self, error: ClientError) -> WorkspaceError {
        if let ClientError::Lost(failure) = error {
            WorkspaceError::Unreachable {
                destination: self.connection.destination(),
                failure,
                trial: self.ssh().trial(),
            }
        } else {
            error.into()
        }
    }
    /// The Stores the operator listed, by name.
    pub fn stores(&self) -> &BTreeMap<StoreName, StoreEntry> {
        &self.stores
    }
    /// The Store `name` as the profile lists it; every command except Store
    /// bootstrap needs a listed Store.
    pub fn store(&self, name: &StoreName) -> Result<StoreEntry, RemoteError> {
        self.stores
            .get(name)
            .copied()
            .ok_or_else(|| RemoteError::UnknownStore(name.clone()))
    }
}

impl TryFrom<ConnectionDocument> for SshSettings {
    type Error = RemoteError;
    fn try_from(raw: ConnectionDocument) -> std::result::Result<Self, RemoteError> {
        let port = match raw.port {
            Some(port) => Some(
                NonZeroU16::new(port)
                    .ok_or_else(|| invalid("connection.port", "port must be in 1–65535"))?,
            ),
            None => None,
        };
        let path = |value: Option<String>, field| {
            value
                .map(|value| AbsolutePath::new(value).map_err(|rule| invalid(field, rule)))
                .transpose()
        };
        Ok(Self {
            host: Host::new(raw.host).map_err(|rule| invalid("connection.host", rule))?,
            user: raw
                .user
                .map(|user| Account::new(user).map_err(|rule| invalid("connection.user", rule)))
                .transpose()?,
            port,
            identity_file: path(raw.identity_file, "connection.identity_file")?,
            ssh_config: path(raw.ssh_config, "connection.ssh_config")?,
        })
    }
}

#[derive(Deserialize)]
struct SchemaProbe {
    schema: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoteDocument {
    #[serde(rename = "schema")]
    _schema: u32,
    connection: ConnectionDocument,
    access: AccessDocument,
    server: ServerDocument,
    #[serde(default)]
    stores: BTreeMap<StoreName, StoreDocument>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConnectionDocument {
    host: String,
    user: Option<String>,
    port: Option<u16>,
    identity_file: Option<String>,
    ssh_config: Option<String>,
}
#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case", deny_unknown_fields)]
enum AccessDocument {
    Sudo { runtime_user: String },
    Direct {},
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerDocument {
    binary: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoreDocument {
    id: StoreId,
    #[serde(default)]
    protected: bool,
}

/// The account the server runs as; never root.
fn runtime_account(value: String) -> std::result::Result<Account, RemoteError> {
    let field = "access.runtime_user";
    if value == "root" {
        return Err(invalid(field, "the runtime account must not be root"));
    }
    Account::new(value).map_err(|rule| invalid(field, rule))
}

/// Name of a Remote profile in the XDG configuration directory; Remotes are
/// always chosen by name, never by a file path.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct RemoteName(String);
impl std::fmt::Display for RemoteName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
/// A text that is no Remote name.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("invalid Remote name {0:?}: expected 1–64 ASCII letters, digits, '_' or '-'")]
pub struct InvalidRemoteName(pub String);

impl std::str::FromStr for RemoteName {
    type Err = InvalidRemoteName;
    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        if value.is_empty()
            || value.len() > 64
            || !value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        {
            return Err(InvalidRemoteName(value.into()));
        }
        Ok(Self(value.into()))
    }
}
impl<'de> Deserialize<'de> for RemoteName {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}
/// A file among the Remote profiles.
#[derive(Debug)]
pub struct Listed {
    /// Its name without `.toml`; only a valid one names a Remote.
    pub name: String,
    pub path: PathBuf,
    pub profile: Result<Remote, RemoteLoadError>,
}

/// The Remote profiles of a user: `vsdeploy/remotes/NAME.toml` under the
/// XDG configuration directory ([`crate::home::Home::remotes`]).
#[derive(Clone, Debug)]
pub struct Remotes {
    directory: PathBuf,
}
impl Remotes {
    pub fn new(config_home: &Path) -> Self {
        Self {
            directory: config_home
                .join(crate::edition::Edition::current().directory())
                .join("remotes"),
        }
    }
    /// Where the profiles are.
    pub fn directory(&self) -> &Path {
        &self.directory
    }
    /// Every `*.toml` of the directory by name, each with its profile or why
    /// it cannot be used: one broken file hides no other. Without the
    /// directory there is none.
    pub fn list(&self) -> Result<Vec<Listed>, RemoteLoadError> {
        let unreadable = |source| RemoteLoadError::Read {
            path: self.directory.clone(),
            source,
        };
        let entries = match std::fs::read_dir(&self.directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => return Err(unreadable(source)),
        };
        let mut listed = Vec::new();
        for entry in entries {
            let path = entry.map_err(unreadable)?.path();
            if path.extension().is_none_or(|extension| extension != "toml") {
                continue;
            }
            let stem = path.file_stem().unwrap_or_default();
            let name = stem.to_string_lossy().into_owned();
            let profile = match name.parse::<RemoteName>() {
                Ok(remote) => self.load(&remote).map(|(_, profile)| profile),
                Err(source) => Err(RemoteLoadError::Name {
                    path: path.clone(),
                    source,
                }),
            };
            listed.push(Listed {
                name,
                path,
                profile,
            });
        }
        listed.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(listed)
    }
    pub fn path(&self, name: &RemoteName) -> PathBuf {
        self.directory.join(format!("{name}.toml"))
    }
    /// The profile of `name` and the file it was read from. Reading it
    /// never contacts the host.
    pub fn load(&self, name: &RemoteName) -> Result<(PathBuf, Remote), RemoteLoadError> {
        let path = self.path(name);
        let text = std::fs::read_to_string(&path).map_err(|source| {
            if source.kind() == std::io::ErrorKind::NotFound {
                RemoteLoadError::Missing(path.clone())
            } else {
                RemoteLoadError::Read {
                    path: path.clone(),
                    source,
                }
            }
        })?;
        let remote = Remote::parse(&text).map_err(|source| RemoteLoadError::Decode {
            path: path.clone(),
            source,
        })?;
        let resolved = path
            .canonicalize()
            .map_err(|source| RemoteLoadError::Canonicalize { path, source })?;
        Ok((resolved, remote))
    }
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
