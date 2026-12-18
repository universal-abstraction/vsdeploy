//! The OpenSSH transport: `ssh` as a child process whose standard input and
//! output carry the session (docs/contracts/transport.md, T1 and T2).
use super::{AbsolutePath, Account, Connection, Failure, Launch, Transport};
use crate::error::{ClientError, Result};
use std::{num::NonZeroU16, process::Stdio};
use tokio::process::Command;

/// An SSH destination: a `Host` of the OpenSSH configuration, a host name or
/// an address; never an option and never `user@host` (the user is its own
/// field).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host(String);
impl Host {
    pub const LENGTH_RULE: &'static str =
        "host must have 1–255 bytes and must not start with '-' or '.'";
    pub const CHARACTER_RULE: &'static str = "host permits only ASCII letters, digits, '.', '-', '_' and ':'; \
         put the login user in connection.user";

    pub fn new(value: String) -> std::result::Result<Self, &'static str> {
        if value.is_empty() || value.len() > 255 || value.starts_with(['-', '.']) {
            return Err(Self::LENGTH_RULE);
        }
        if !value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-_:".contains(&c))
        {
            return Err(Self::CHARACTER_RULE);
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// How OpenSSH reaches the host. Each field is one `ssh` option; a field left
/// out is taken from the OpenSSH configuration, as `ssh` itself would.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshSettings {
    pub host: Host,
    /// Login user (`ssh -l`).
    pub user: Option<Account>,
    /// Port (`ssh -p`).
    pub port: Option<NonZeroU16>,
    /// Private key file (`ssh -i`).
    pub identity_file: Option<AbsolutePath>,
    /// OpenSSH configuration used instead of `~/.ssh/config` (`ssh -F`).
    pub ssh_config: Option<AbsolutePath>,
}
impl SshSettings {
    /// `user@host:port` as far as the settings say, for a message.
    pub fn destination(&self) -> String {
        let host = self.host.as_str();
        match (&self.user, self.port) {
            (Some(user), Some(port)) => format!("{}@{host}:{port}", user.as_str()),
            (Some(user), None) => format!("{}@{host}", user.as_str()),
            (None, Some(port)) => format!("{host}:{port}"),
            (None, None) => host.to_owned(),
        }
    }
}

/// Why an SSH command failed, read from its stderr; the text itself never
/// leaves this classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SshFailure {
    HostKey,
    Authorization,
    Hostname,
    Refused,
    TimedOut,
    Other,
}
impl SshFailure {
    pub(crate) fn of(text: &str) -> Self {
        if text.contains("Host key verification failed")
            || text.contains("REMOTE HOST IDENTIFICATION")
        {
            Self::HostKey
        } else if text.contains("Permission denied") || text.contains("password is required") {
            Self::Authorization
        } else if text.contains("Could not resolve hostname") {
            Self::Hostname
        } else if text.contains("Connection refused") {
            Self::Refused
        } else if text.contains("timed out") {
            Self::TimedOut
        } else {
            Self::Other
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::HostKey => "SSH host key verification failed",
            Self::Authorization => "SSH or sudo authorization was refused",
            Self::Hostname => "SSH hostname could not be resolved",
            Self::Refused => "SSH connection was refused",
            Self::TimedOut => "SSH connection timed out",
            Self::Other => {
                "SSH or server process failed; verify the Remote and authorization policy"
            }
        }
    }

    /// The remote command never started: nothing reached the server.
    pub fn before_command(self) -> bool {
        match self {
            Self::HostKey
            | Self::Authorization
            | Self::Hostname
            | Self::Refused
            | Self::TimedOut => true,
            Self::Other => false,
        }
    }
}
impl From<SshFailure> for Failure {
    fn from(failure: SshFailure) -> Self {
        Self {
            message: failure.message(),
            before_command: failure.before_command(),
        }
    }
}

fn classify(diagnostics: &str) -> Failure {
    SshFailure::of(diagnostics).into()
}

/// Quote one word for the remote POSIX shell that OpenSSH starts.
pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Reaches the vsd server of one host over OpenSSH.
#[derive(Clone, Debug)]
pub struct Ssh {
    settings: SshSettings,
    launch: Launch,
}
impl Ssh {
    pub fn new(settings: SshSettings, launch: Launch) -> Self {
        Self { settings, launch }
    }
    pub fn settings(&self) -> &SshSettings {
        &self.settings
    }
    pub fn launch(&self) -> &Launch {
        &self.launch
    }

    /// `ssh` arguments up to the destination: fixed safety options, then one
    /// option per field of the settings (transport.md, T1).
    pub(crate) fn args(&self) -> Vec<String> {
        let settings = &self.settings;
        let mut args: Vec<String> = ["-T", "-o", "BatchMode=yes", "-o", "ClearAllForwardings=yes"]
            .into_iter()
            .chain(["-o", "ConnectTimeout=10"])
            .map(String::from)
            .collect();
        let path = |path: &Option<AbsolutePath>| path.as_ref().map(|path| path.as_str().to_owned());
        let options = [
            ("-F", path(&settings.ssh_config)),
            ("-i", path(&settings.identity_file)),
            ("-l", settings.user.as_ref().map(|u| u.as_str().to_owned())),
            ("-p", settings.port.map(|port| port.to_string())),
        ];
        for (flag, value) in options {
            if let Some(value) = value {
                args.extend([flag.into(), value]);
            }
        }
        args.extend(["--".into(), settings.host.as_str().to_owned()]);
        args
    }

    /// The remote command line of a launch; every word is quoted.
    pub(crate) fn command(&self, server_args: &[&str]) -> String {
        self.launch
            .words(server_args)
            .iter()
            .map(|word| quote(word))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Run a shell command as the login user (installing the server binary
    /// only, D38); every value in it must already be quoted with [`quote`].
    pub fn open_shell(&self, command: &str) -> Result<Connection> {
        self.spawn(command)
    }

    fn spawn(&self, command: &str) -> Result<Connection> {
        let child = Command::new("ssh")
            .args(self.args())
            .arg(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| {
                ClientError::Transport(format!(
                    "cannot start `ssh` ({error}); vsd needs the OpenSSH client on PATH"
                ))
            })?;
        Connection::from_child(child, classify)
    }
}
impl Transport for Ssh {
    fn open(&self, arguments: &[&str]) -> Result<Connection> {
        self.spawn(&self.command(arguments))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_failures_are_classified_without_exposing_stderr() {
        for (stderr, expected) in [
            ("Host key verification failed.", "host key"),
            ("user@host: Permission denied (publickey).", "refused"),
            ("sudo: a password is required", "refused"),
            ("ssh: Could not resolve hostname x", "resolved"),
            (
                "connect to host x port 22: Connection refused",
                "was refused",
            ),
            (
                "connect to host x port 22: Connection timed out",
                "timed out",
            ),
            ("secret private detail", "verify the Remote"),
        ] {
            let failure = classify(stderr);
            assert!(
                failure.message.contains(expected),
                "{stderr}: {}",
                failure.message
            );
            assert!(!failure.message.contains("secret"));
            let started = SshFailure::of(stderr) == SshFailure::Other;
            assert_eq!(failure.before_command, !started, "{stderr}");
        }
    }

    /// The transport of `settings` with the server started through sudo.
    fn ssh(settings: SshSettings) -> Ssh {
        let launch = Launch {
            access: crate::transport::Access::Sudo {
                runtime_user: Account::new("runtime".into()).unwrap(),
            },
            binary: AbsolutePath::new("/usr/local/bin/vsd-server".into()).unwrap(),
        };
        Ssh::new(settings, launch)
    }

    fn host(name: &str) -> SshSettings {
        SshSettings {
            host: Host::new(name.into()).unwrap(),
            user: None,
            port: None,
            identity_file: None,
            ssh_config: None,
        }
    }

    #[test]
    fn remote_words_are_single_quoted_and_options_cannot_be_injected() {
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), "'it'\\''s'");
        let ssh = ssh(host("unused.invalid"));
        let args = ssh.args();
        assert_eq!(args[0], "-T");
        assert_eq!(args[args.len() - 2..], ["--", "unused.invalid"]);
        assert!(!args.contains(&"-F".to_owned()));
        assert_eq!(
            ssh.command(&["session"]),
            "'sudo' '-n' '-u' 'runtime' '--' '/usr/local/bin/vsd-server' 'session'"
        );
    }

    #[test]
    fn explicit_connection_fields_become_ssh_options_before_the_destination() {
        let path = |text: &str| AbsolutePath::new(text.into()).unwrap();
        let ssh = ssh(SshSettings {
            user: Some(Account::new("operator".into()).unwrap()),
            port: NonZeroU16::new(2222),
            identity_file: Some(path("/home/operator/.ssh/id_ed25519")),
            ssh_config: Some(path("/home/operator/.ssh/vsdeploy_config")),
            ..host("example.invalid")
        });
        let args = ssh.args();
        let tail = &args[args.iter().position(|arg| arg == "-F").unwrap()..];
        assert_eq!(
            tail,
            [
                "-F",
                "/home/operator/.ssh/vsdeploy_config",
                "-i",
                "/home/operator/.ssh/id_ed25519",
                "-l",
                "operator",
                "-p",
                "2222",
                "--",
                "example.invalid"
            ]
        );
        assert_eq!(
            ssh.settings().destination(),
            "operator@example.invalid:2222"
        );
    }

    #[test]
    fn a_destination_is_never_an_option_or_a_login() {
        for host in ["", "-oProxyCommand=x", ".hidden", "user@host", "bad host"] {
            assert!(Host::new(host.into()).is_err(), "{host}");
        }
        assert!(Host::new("a".repeat(256)).is_err());
        for host in ["192.0.2.1", "2001:db8::1", "my_vm"] {
            assert!(Host::new(host.into()).is_ok(), "{host}");
        }
    }
}
