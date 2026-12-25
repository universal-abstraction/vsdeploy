//! How a session reaches a server (D38). A [`Transport`] starts `vsd-server`
//! as the runtime account and carries its standard input and output; the
//! session and everything above it see only the [`Connection`] it answers.
//! A [`Launch`] is the other half: the words that start the server binary as
//! the runtime account, which a transport runs wherever it reaches. OpenSSH
//! is one transport ([`ssh`]).
pub mod ssh;

use crate::error::{ClientError, Result};
use std::{
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    process::{Child, ChildStderr},
    task::JoinHandle,
};
use vsdeploy_protocol::SessionEnd;

/// Bytes of a transport's diagnostics kept to say why it failed; they are
/// classified, never shown.
const DIAGNOSTICS_TAIL: usize = 8192;

/// How long a carrier may take to exit once its streams ended, and a whole
/// connection to end once everything was answered.
pub(crate) const ENDS_WITHIN: Duration = Duration::from_secs(5);
/// How long to wait for the rest of the diagnostics of a carrier that exited:
/// another process may hold its standard error open.
const DIAGNOSTICS_WITHIN: Duration = Duration::from_millis(200);

pub type Reader = Pin<Box<dyn AsyncRead + Send>>;
pub type Writer = Pin<Box<dyn AsyncWrite + Send>>;

/// Starts the server on the far side and carries its session.
pub trait Transport: Send + Sync {
    /// Start `vsd-server ARGUMENTS…` as the runtime account and answer its
    /// standard input and output. Must be called inside a Tokio runtime.
    fn open(&self, arguments: &[&str]) -> Result<Connection>;
}

/// How far a connection had come when its far end went away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The host was not reached or refused the login: nothing ran there.
    Connecting,
    /// The host was reached, but it did not start the server.
    Starting,
    /// The server ran, or may have.
    Running,
}

/// Why the far end of a transport went away, as a transport classifies it;
/// what it printed is never shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub message: &'static str,
    pub stage: Stage,
}
impl Failure {
    pub const fn connecting(message: &'static str) -> Self {
        Self::at(Stage::Connecting, message)
    }
    pub const fn starting(message: &'static str) -> Self {
        Self::at(Stage::Starting, message)
    }
    pub const fn running(message: &'static str) -> Self {
        Self::at(Stage::Running, message)
    }
    const fn at(stage: Stage, message: &'static str) -> Self {
        Self { message, stage }
    }
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message)
    }
}

/// How the process that carried a connection ended.
#[derive(Clone, Copy, Debug)]
pub struct Exit<'a> {
    /// Its exit status; `None` when a signal ended it or it still runs.
    pub status: Option<i32>,
    /// The end of what it printed on standard error.
    pub diagnostics: &'a str,
}

/// How a transport reads the end of its carrier.
pub type Classify = fn(Exit<'_>) -> Failure;

/// Why a server that ran ended before its client did, by the exit status it
/// gave. Every transport passes that on, so this is the same for all.
pub(crate) fn ended_by_server(status: Option<i32>) -> Option<Failure> {
    Some(match SessionEnd::of(status?)? {
        SessionEnd::Idle => Failure::running(
            "the server heard nothing from this machine for a minute and ended the session",
        ),
        SessionEnd::Violation => Failure::running(
            "the server ended the session: it received what the protocol does not allow",
        ),
    })
}

/// The words that start the server binary as the runtime account (D18).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub access: Access,
    /// Absolute path of `vsd-server` on the host.
    pub binary: AbsolutePath,
}
impl Launch {
    /// `[sudo -n -u RUNTIME --] BINARY ARGUMENTS…`, one word each.
    pub fn words<'a>(&'a self, arguments: &[&'a str]) -> Vec<&'a str> {
        let mut words: Vec<&str> = match &self.access {
            Access::Sudo { runtime_user } => {
                vec!["sudo", "-n", "-u", runtime_user.as_str(), "--"]
            }
            Access::Direct => Vec::new(),
        };
        words.push(self.binary.as_str());
        words.extend(arguments);
        words
    }
}

/// How the login reaches the runtime account (D18).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    /// Log in as an administrator, then `sudo -n -u RUNTIME`.
    Sudo { runtime_user: Account },
    /// Log in as the runtime account itself; no sudo rule.
    Direct,
}

/// An account name: 1–32 bytes of ASCII letters, digits, `_`, `.` and `-`,
/// starting with a letter or `_`, so it can never become an option.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account(String);
impl Account {
    pub const RULE: &'static str = "account must have 1–32 bytes of letters, digits, '_', '.' and '-', \
         starting with a letter or '_'";

    pub fn new(value: String) -> std::result::Result<Self, &'static str> {
        let first = value.bytes().next();
        if value.len() > 32
            || !first.is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
            || !value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
        {
            return Err(Self::RULE);
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A normalized absolute path: no empty, `.` or `..` segments, no trailing
/// slash and no control characters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbsolutePath(String);
impl AbsolutePath {
    pub const RULE: &'static str =
        "path must be absolute and normalized, without control characters";

    pub fn new(value: String) -> std::result::Result<Self, &'static str> {
        let normalized = value.len() > 1
            && value.starts_with('/')
            && value
                .split('/')
                .skip(1)
                .all(|part| !matches!(part, "" | "." | ".."));
        if !normalized || value.chars().any(char::is_control) {
            return Err(Self::RULE);
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The process that carries a connection, and what it says about its end.
struct Carrier {
    child: Child,
    /// The tail of its standard error, as far as it was read.
    diagnostics: Arc<Mutex<Vec<u8>>>,
    reader: JoinHandle<()>,
    classify: Classify,
}
impl Carrier {
    /// Why it ended: waits briefly for its exit, then classifies that and
    /// what it said.
    async fn failure(&mut self) -> Failure {
        let status = match tokio::time::timeout(ENDS_WITHIN, self.child.wait()).await {
            Ok(Ok(status)) => status.code(),
            Ok(Err(_)) | Err(_) => None,
        };
        let _ = tokio::time::timeout(DIAGNOSTICS_WITHIN, &mut self.reader).await;
        let tail = self
            .diagnostics
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        (self.classify)(Exit {
            status,
            diagnostics: &String::from_utf8_lossy(&tail),
        })
    }
}
impl Drop for Carrier {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// Keep the newest bytes of a carrier's standard error in `tail`.
async fn read_diagnostics(mut stderr: ChildStderr, tail: Arc<Mutex<Vec<u8>>>) {
    let mut buffer = [0; 4096];
    while let Ok(size @ 1..) = stderr.read(&mut buffer).await {
        let mut tail = tail.lock().unwrap_or_else(PoisonError::into_inner);
        tail.extend_from_slice(&buffer[..size]);
        let excess = tail.len().saturating_sub(DIAGNOSTICS_TAIL);
        tail.drain(..excess);
    }
}

/// The two byte streams of one started server and what tells how it ended.
pub struct Connection {
    pub(crate) output: Reader,
    pub(crate) input: Option<Writer>,
    carrier: Option<Carrier>,
}
impl Connection {
    /// A connection over streams that no process of this client carries
    /// (tests, a transport that is not a child process).
    pub fn from_streams(input: Writer, output: Reader) -> Self {
        Self {
            output,
            input: Some(input),
            carrier: None,
        }
    }

    /// A connection carried by a child process: its standard input and
    /// output are the streams, `classify` reads why it ended.
    pub(crate) fn from_child(mut child: Child, classify: Classify) -> Result<Self> {
        let missing = |stream: &str| ClientError::Transport(format!("missing {stream}"));
        let stdin = child.stdin.take().ok_or_else(|| missing("input"))?;
        let stdout = child.stdout.take().ok_or_else(|| missing("output"))?;
        let stderr = child.stderr.take().ok_or_else(|| missing("diagnostics"))?;
        let diagnostics = Arc::default();
        let reader = tokio::spawn(read_diagnostics(stderr, Arc::clone(&diagnostics)));
        Ok(Self {
            output: Box::pin(stdout),
            input: Some(Box::pin(stdin)),
            carrier: Some(Carrier {
                child,
                diagnostics,
                reader,
                classify,
            }),
        })
    }

    /// Why the far end went away. Nothing can be sent afterwards.
    pub(crate) async fn failure(&mut self) -> Failure {
        self.input.take();
        match &mut self.carrier {
            Some(carrier) => carrier.failure().await,
            None => Failure::running("the connection to the server ended"),
        }
    }

    /// Send `input`, then answer everything the far end prints, at most
    /// `limit` bytes: a command that is no session.
    pub async fn exchange(mut self, input: &[u8], limit: u64) -> Result<Vec<u8>> {
        if let Some(mut writer) = self.input.take()
            && (writer.write_all(input).await.is_err() || writer.shutdown().await.is_err())
        {
            return Err(ClientError::Lost(self.failure().await));
        }
        let mut bytes = Vec::new();
        let read = (&mut self.output).take(limit).read_to_end(&mut bytes).await;
        if read.is_err() {
            return Err(ClientError::Lost(self.failure().await));
        }
        self.finish().await?;
        Ok(bytes)
    }

    /// End the connection: nothing more may arrive, and its carrier must
    /// have ended well. What else holds the carrier's standard error open
    /// does not matter then.
    pub(crate) async fn finish(&mut self) -> Result<()> {
        self.input.take();
        let ended = async {
            let mut extra = [0; 1];
            match self.output.read(&mut extra).await {
                Ok(0) => {}
                Ok(_) => {
                    return Err(ClientError::Transport(
                        "trailing bytes after response".into(),
                    ));
                }
                Err(_) => return Ok(false),
            }
            Ok(match &mut self.carrier {
                Some(carrier) => carrier.child.wait().await.is_ok_and(|exit| exit.success()),
                None => true,
            })
        };
        match tokio::time::timeout(ENDS_WITHIN, ended).await {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false)) => Err(ClientError::Lost(self.failure().await)),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(ClientError::Lost(STILL_OPEN)),
        }
    }
}

/// Everything was answered, but the far end did not close the connection.
pub(crate) const STILL_OPEN: Failure = Failure::running("the connection did not end in time");

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(access: Access) -> Launch {
        Launch {
            access,
            binary: AbsolutePath::new("/usr/local/bin/vsd-server".into()).unwrap(),
        }
    }

    #[test]
    fn a_launch_is_the_same_words_for_every_transport() {
        let sudo = launch(Access::Sudo {
            runtime_user: Account::new("vsd".into()).unwrap(),
        });
        assert_eq!(
            sudo.words(&["session", "--store", "main"]),
            [
                "sudo",
                "-n",
                "-u",
                "vsd",
                "--",
                "/usr/local/bin/vsd-server",
                "session",
                "--store",
                "main"
            ]
        );
        assert_eq!(
            launch(Access::Direct).words(&["--version"]),
            ["/usr/local/bin/vsd-server", "--version"]
        );
    }

    #[test]
    fn account_names_and_paths_cannot_become_options() {
        for account in ["-x", "9lives", "", "with space", "a@b", &"a".repeat(33)] {
            assert!(Account::new(account.into()).is_err(), "{account}");
        }
        for account in ["vsd", "_svc", "deploy.user-1"] {
            assert!(Account::new(account.into()).is_ok(), "{account}");
        }
        for path in ["relative", "/", "/a/", "/a/../b", "/a\nb", "/usr//bin/x"] {
            assert!(AbsolutePath::new(path.into()).is_err(), "{path}");
        }
        assert!(AbsolutePath::new("/usr/local/bin/vsd-server".into()).is_ok());
    }
}
