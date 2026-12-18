//! How a session reaches a server (D38). A [`Transport`] starts `vsd-server`
//! as the runtime account and carries its standard input and output; the
//! session and everything above it see only the [`Connection`] it answers.
//! A [`Launch`] is the other half: the words that start the server binary as
//! the runtime account, which a transport runs wherever it reaches. OpenSSH
//! is one transport ([`ssh`]).
pub mod ssh;

use crate::error::{ClientError, Result};
use std::{pin::Pin, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite},
    process::Child,
    task::JoinHandle,
};

/// Bytes of a transport's diagnostics kept to say why it failed; they are
/// classified, never shown.
const DIAGNOSTICS_TAIL: usize = 8192;

pub type Reader = Pin<Box<dyn AsyncRead + Send>>;
pub type Writer = Pin<Box<dyn AsyncWrite + Send>>;

/// Starts the server on the far side and carries its session.
pub trait Transport: Send + Sync {
    /// Start `vsd-server ARGUMENTS…` as the runtime account and answer its
    /// standard input and output. Must be called inside a Tokio runtime.
    fn open(&self, arguments: &[&str]) -> Result<Connection>;
}

/// Why the far end of a transport went away, as a transport classifies it;
/// what it printed is never shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub message: &'static str,
    /// The server command never started: nothing reached the server.
    pub before_command: bool,
}

/// How a transport reads its own diagnostics.
pub type Classify = fn(&str) -> Failure;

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

/// The two byte streams of one started server and what tells how it ended.
pub struct Connection {
    pub output: Reader,
    pub input: Option<Writer>,
    child: Option<Child>,
    diagnostics: Option<JoinHandle<Vec<u8>>>,
    classify: Classify,
}
impl Connection {
    /// A connection over streams that no process of this client carries
    /// (tests, a transport that is not a child process).
    pub fn from_streams(input: Writer, output: Reader) -> Self {
        Self {
            output,
            input: Some(input),
            child: None,
            diagnostics: None,
            classify: unclassified,
        }
    }

    /// A connection carried by a child process: its standard input and
    /// output are the streams, the tail of its standard error says why it
    /// failed, read by `classify`.
    pub(crate) fn from_child(mut child: Child, classify: Classify) -> Result<Self> {
        let missing = |stream: &str| ClientError::Transport(format!("missing {stream}"));
        let stdin = child.stdin.take().ok_or_else(|| missing("input"))?;
        let stdout = child.stdout.take().ok_or_else(|| missing("output"))?;
        let mut stderr = child.stderr.take().ok_or_else(|| missing("diagnostics"))?;
        let diagnostics = tokio::spawn(async move {
            let mut tail = Vec::new();
            let mut buffer = [0; 4096];
            while let Ok(size) = stderr.read(&mut buffer).await {
                if size == 0 {
                    break;
                }
                tail.extend_from_slice(&buffer[..size]);
                if tail.len() > DIAGNOSTICS_TAIL {
                    tail.drain(..tail.len() - DIAGNOSTICS_TAIL);
                }
            }
            tail
        });
        Ok(Self {
            output: Box::pin(stdout),
            input: Some(Box::pin(stdin)),
            child: Some(child),
            diagnostics: Some(diagnostics),
            classify,
        })
    }

    /// Why the far end went away, for a message.
    pub async fn diagnostic(&mut self) -> &'static str {
        self.classified().await.message
    }

    /// Why the far end went away while the client still wrote to it: waits
    /// briefly for the carrier to exit, then classifies what it said.
    pub async fn failure(&mut self) -> Failure {
        self.input.take();
        if let Some(child) = &mut self.child {
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
        }
        self.classified().await
    }

    async fn classified(&mut self) -> Failure {
        let mut bytes = Vec::new();
        if let Some(mut task) = self.diagnostics.take() {
            match tokio::time::timeout(Duration::from_millis(200), &mut task).await {
                Ok(result) => bytes = result.unwrap_or_default(),
                Err(_) => task.abort(),
            }
        }
        (self.classify)(&String::from_utf8_lossy(&bytes))
    }

    /// End the connection: nothing more may arrive, and its carrier must
    /// have ended well.
    pub async fn finish(&mut self) -> Result<()> {
        self.input.take();
        let mut extra = [0; 1];
        if self.output.read(&mut extra).await? != 0 {
            return Err(ClientError::Transport(
                "trailing bytes after response".into(),
            ));
        }
        if let Some(child) = &mut self.child
            && !child.wait().await?.success()
        {
            return Err(ClientError::Transport(self.diagnostic().await.into()));
        }
        if let Some(diagnostics) = self.diagnostics.take() {
            let _ = diagnostics.await;
        }
        Ok(())
    }
}
impl Drop for Connection {
    fn drop(&mut self) {
        if let Some(worker) = self.diagnostics.take() {
            worker.abort();
        }
    }
}

/// The failure of a connection without a carrier to ask.
fn unclassified(_: &str) -> Failure {
    Failure {
        message: "the connection to the server ended",
        before_command: false,
    }
}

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
