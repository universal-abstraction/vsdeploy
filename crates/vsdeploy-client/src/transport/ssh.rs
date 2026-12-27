//! The OpenSSH transport: `ssh` as a child process whose standard input and
//! output carry the session (docs/contracts/transport.md, T1 and T2).
use super::{AbsolutePath, Account, Classify, Connection, Exit, Failure, Launch, Transport};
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

/// The exit status of `ssh` when it failed itself; any other is the remote
/// command's.
const SSH_FAILED: i32 = 255;

const LOST: Failure = Failure::running("the SSH connection was lost");
/// What `ssh` says when a connection that stood breaks. The last two it also
/// says before the login, so they do not tell that nothing ran.
const LOST_WORDS: [&str; 6] = [
    "not responding",
    "client_loop:",
    "Read from remote host",
    "closed by remote host",
    "Connection reset by",
    "Connection closed by",
];
/// What `ssh` says when it does not get in, and what that means.
const REFUSALS: [(&str, Failure); 10] = [
    ("Host key verification failed", HOST_KEY),
    ("REMOTE HOST IDENTIFICATION", HOST_KEY),
    ("Permission denied (", LOGIN),
    ("Too many authentication failures", LOGIN),
    (
        "Could not resolve hostname",
        Failure::connecting("SSH hostname could not be resolved"),
    ),
    (
        "Connection refused",
        Failure::connecting("SSH connection was refused"),
    ),
    ("No route to host", UNREACHABLE),
    ("Network is unreachable", UNREACHABLE),
    (
        "kex_exchange_identification",
        Failure::connecting("the SSH server closed the connection before the login"),
    ),
    ("timed out", Failure::connecting("SSH connection timed out")),
];
const HOST_KEY: Failure = Failure::connecting("SSH host key verification failed");
const LOGIN: Failure = Failure::connecting("SSH refused the login");
const UNREACHABLE: Failure = Failure::connecting("SSH could not reach the host");

/// Why `ssh` itself failed, by the words it is known to use.
fn ssh_failed(said: &str) -> Failure {
    // "Read from remote host h: Connection timed out" is a lost connection.
    let refusal = REFUSALS.into_iter().find(|(words, _)| said.contains(words));
    let lost = LOST_WORDS.iter().any(|words| said.contains(words));
    match refusal {
        Some((_, failure)) if !lost || said.contains("kex_exchange_identification") => failure,
        _ if lost => LOST,
        Some(_) | None => {
            Failure::running("the SSH connection ended, and `ssh` gave no reason vsd knows")
        }
    }
}

/// Why a `vsd-server` started over SSH ended. The status says who failed;
/// `sudo` and `vsd-server` both use 1 and start their lines with their name.
fn server_ended(exit: Exit<'_>) -> Failure {
    let said = exit.diagnostics;
    if let Some(error) = own_error(&exit) {
        return Failure::refused(error);
    }
    let says = |program: &str| said.lines().any(|line| line.starts_with(program));
    match exit.status {
        None | Some(SSH_FAILED) => ssh_failed(said),
        Some(NO_SSH) if said.contains(NO_SSH_SAID) => NOT_INSTALLED,
        Some(127) if said.contains("sudo: ") => {
            Failure::starting("sudo is not installed on the server")
        }
        Some(127) => MISSING,
        Some(126) => Failure::starting("the server may not execute the profile's server.binary"),
        Some(_) if says("sudo:") && said.contains(": command not found") => MISSING,
        Some(_) if says("sudo:") || says("Sorry, user") => Failure::starting(
            "sudo did not start vsd-server: its rule is missing, asks for a password, or names \
             another login, account or binary",
        ),
        Some(_) => Failure::running("vsd-server ended without a reason"),
    }
}
/// The longest error of the server that is shown.
const OWN_ERROR_MAX: usize = 1000;

/// The error `vsd-server` ended with, from the last line that starts with its
/// name. Another status than its own is somebody else's end.
fn own_error(exit: &Exit<'_>) -> Option<String> {
    if !matches!(exit.status, Some(1..=125)) {
        return None;
    }
    let error = exit
        .diagnostics
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("vsd-server: "))?;
    let shown = error.chars().filter(|c| !c.is_control());
    Some(shown.take(OWN_ERROR_MAX).collect())
}

const MISSING: Failure =
    Failure::starting("the server has no executable vsd-server at the profile's server.binary");

/// Why a shell command over SSH ended.
fn shell_ended(exit: Exit<'_>) -> Failure {
    match exit.status {
        None | Some(SSH_FAILED) => ssh_failed(exit.diagnostics),
        Some(NO_SSH) if exit.diagnostics.contains(NO_SSH_SAID) => NOT_INSTALLED,
        Some(_) => Failure::running("a command of the login user failed on the server"),
    }
}

/// Quote one word for the remote POSIX shell that OpenSSH starts.
pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Starts `ssh` with the arguments after its name. Ctrl-C in a terminal
/// reaches every process of the command, and an `ssh` that ends at it takes
/// the session along before `vsd` can finish or say anything. OpenSSH leaves
/// an ignored signal ignored; it ends when `vsd` closes its input. A process
/// group of its own would do that too, but then nothing behind `ssh` (a jump
/// host that asks for a password) could read from the terminal.
const LAUNCHER: &str = r#"trap '' INT
command -v ssh >/dev/null || { echo 'vsd: no ssh on PATH' >&2; exit 254; }
exec ssh "$@""#;
/// [`LAUNCHER`] for an `ssh` that must not ask: without a terminal of its
/// own neither it nor a jump host behind it finds one to ask on, and they
/// fail at once. `BatchMode` alone does not reach the jump host. Without
/// `setsid` (macOS) such a jump host may still ask.
const UNASKED: &str = r#"trap '' INT
SSH_ASKPASS_REQUIRE=never
export SSH_ASKPASS_REQUIRE
command -v ssh >/dev/null || { echo 'vsd: no ssh on PATH' >&2; exit 254; }
command -v setsid >/dev/null && exec setsid ssh "$@"
exec ssh "$@""#;
/// The exit status of [`LAUNCHER`] without `ssh` and what it says then: a
/// command on the server may end with the same status.
const NO_SSH: i32 = 254;
const NO_SSH_SAID: &str = "vsd: no ssh on PATH";
const NOT_INSTALLED: Failure =
    Failure::connecting("vsd needs the OpenSSH client, and there is no `ssh` on PATH");

/// Reaches the vsd server of one host over OpenSSH.
#[derive(Clone, Debug)]
pub struct Ssh {
    settings: SshSettings,
    launch: Launch,
    /// The script that starts `ssh`.
    launcher: &'static str,
}
impl Ssh {
    pub fn new(settings: SshSettings, launch: Launch) -> Self {
        Self {
            settings,
            launch,
            launcher: LAUNCHER,
        }
    }

    /// The same, without a terminal to ask a person on: for one of several
    /// connections made at once.
    #[must_use]
    pub fn unasked(self) -> Self {
        Self {
            launcher: UNASKED,
            ..self
        }
    }

    /// `ssh` arguments up to the destination: fixed safety options, then one
    /// option per field of the settings (transport.md, T1).
    pub(crate) fn args(&self) -> Vec<String> {
        let mut args: Vec<String> = ["-T", "-o", "BatchMode=yes", "-o", "ClearAllForwardings=yes"]
            .into_iter()
            .chain(["-o", "ConnectTimeout=10"])
            // A silent connection ends after about a minute, as it does for
            // the server (`vsdeploy_protocol::IDLE`): without this, `ssh`
            // waits until TCP gives up.
            .chain(["-o", "ServerAliveInterval=15"])
            .chain(["-o", "ServerAliveCountMax=3"])
            .map(String::from)
            .collect();
        args.extend(self.destination());
        args
    }

    /// The options of the settings and the destination.
    fn destination(&self) -> Vec<String> {
        let settings = &self.settings;
        let mut args = Vec::new();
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

    /// The command a person runs to see what `ssh` itself says.
    pub fn trial(&self) -> String {
        let plain = |word: &String| {
            word.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"/._-:".contains(&c))
        };
        let words = self
            .destination()
            .into_iter()
            .map(|word| if plain(&word) { word } else { quote(&word) });
        let words: Vec<String> = words.collect();
        format!("ssh -o BatchMode=yes {} true", words.join(" "))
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
        self.spawn(command, shell_ended)
    }

    fn spawn(&self, command: &str, classify: Classify) -> Result<Connection> {
        let child = Command::new("sh")
            .args(["-c", self.launcher, "ssh"])
            .args(self.args())
            .arg(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| {
                ClientError::Transport(format!("cannot start `sh`, which starts `ssh`: {error}"))
            })?;
        Connection::from_child(child, classify)
    }
}
impl Transport for Ssh {
    fn open(&self, arguments: &[&str]) -> Result<Connection> {
        self.spawn(&self.command(arguments), server_ended)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::transport::Stage;

    /// An exit status, what was said, how far the connection came and a part
    /// of the message. The words are those of OpenSSH 9.6 and sudo 1.9.
    const ENDS: &[(i32, &str, Stage, &str)] = &[
        (
            255,
            "Host key verification failed.",
            Stage::Connecting,
            "host key",
        ),
        (
            255,
            "h: Permission denied (publickey,password).",
            Stage::Connecting,
            "refused the login",
        ),
        (
            255,
            "ssh: Could not resolve hostname x: Name or service not known",
            Stage::Connecting,
            "resolved",
        ),
        (
            255,
            "ssh: connect to host x port 22: Connection refused",
            Stage::Connecting,
            "was refused",
        ),
        (
            255,
            "ssh: connect to host x port 22: Connection timed out",
            Stage::Connecting,
            "timed out",
        ),
        (
            255,
            "Connection timed out during banner exchange",
            Stage::Connecting,
            "timed out",
        ),
        (
            255,
            "kex_exchange_identification: Connection closed by remote host",
            Stage::Connecting,
            "before the login",
        ),
        (
            255,
            "Timeout, server x not responding.",
            Stage::Running,
            "lost",
        ),
        (
            255,
            "Read from remote host x: Connection timed out",
            Stage::Running,
            "lost",
        ),
        (
            255,
            "Connection to x closed by remote host.",
            Stage::Running,
            "lost",
        ),
        (255, "secret private detail", Stage::Running, "no reason"),
        (
            127,
            "bash: line 1: /usr/local/bin/vsd-server: No such file or directory",
            Stage::Starting,
            "has no executable vsd-server",
        ),
        (
            127,
            "bash: line 1: sudo: command not found",
            Stage::Starting,
            "sudo is not installed",
        ),
        (
            126,
            "bash: line 1: /usr/local/bin/vsd-server: Permission denied",
            Stage::Starting,
            "may not execute",
        ),
        (
            1,
            "sudo: a password is required",
            Stage::Starting,
            "its rule",
        ),
        (1, "sudo: требуется пароль", Stage::Starting, "its rule"),
        (
            1,
            "sudo: /usr/local/bin/vsd-server: command not found",
            Stage::Starting,
            "has no executable vsd-server",
        ),
        (
            1,
            "sudo: unable to resolve host x\nvsd-server: Permission denied (os error 13)",
            Stage::Refused,
            "Permission denied (os error 13)",
        ),
        (
            254,
            "vsd: no ssh on PATH",
            Stage::Connecting,
            "needs the OpenSSH client",
        ),
        (
            1,
            "secret of a login shell\nvsd-server: Store main already exists",
            Stage::Refused,
            "Store main already exists",
        ),
        (254, "", Stage::Running, "without a reason"),
        (
            101,
            "thread 'main' panicked",
            Stage::Running,
            "without a reason",
        ),
    ];

    #[test]
    fn the_end_of_a_connection_names_who_failed() {
        for &(status, said, stage, message) in ENDS {
            let failure = server_ended(Exit {
                status: Some(status),
                diagnostics: said,
            });
            assert_eq!(failure.stage, stage, "{said}: {failure}");
            assert!(failure.message.contains(message), "{said}: {failure}");
            assert!(!failure.message.contains("secret"), "{failure}");
            assert!(!failure.message.contains("/usr/local/bin"), "{failure}");
        }
    }

    /// Words of a remote command are none of `ssh`: its own refusal of a
    /// file does not mean that nothing reached the server.
    #[test]
    fn a_failed_shell_command_is_no_refused_login() {
        let failure = shell_ended(Exit {
            status: Some(1),
            diagnostics: "mkdir: cannot create directory: Permission denied",
        });
        assert_eq!(failure.stage, Stage::Running);
        assert!(!failure.message.contains("SSH"), "{failure}");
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
            ssh.trial(),
            "ssh -o BatchMode=yes -F /home/operator/.ssh/vsdeploy_config -i \
             /home/operator/.ssh/id_ed25519 -l operator -p 2222 -- example.invalid true"
        );
        assert_eq!(ssh.settings.destination(), "operator@example.invalid:2222");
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
