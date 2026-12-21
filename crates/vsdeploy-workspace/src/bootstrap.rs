//! Commands that prepare a server before any session: installing the server
//! binary (transport.md, T5) and creating or showing a Store. vsd never changes
//! host policy itself: installation uploads and verifies the binary, then
//! prints the commands an administrator runs once. Uploading is a file copy
//! as the login user, which only the SSH transport needs (D38); the front
//! end says which binary.
use crate::{
    VERSION,
    error::{Result, WorkspaceError},
    remote::Remote,
    server_binary::ServerBinary,
    target::Target,
};
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use vsdeploy_client::transport::{Access, Connection, Failure, Transport, ssh::quote};
use vsdeploy_domain::{
    Digest,
    host::{Finding, HostFact},
};
use vsdeploy_protocol::{HostReport, ServerBuild, StoreFacts};

/// Largest answer of a bootstrap command.
const OUTPUT_MAX: u64 = 64 * 1024;

/// Read the whole standard output of a finished SSH command.
async fn output(mut connection: Connection) -> Result<String> {
    connection.input.take();
    let mut bytes = Vec::new();
    (&mut connection.output)
        .take(OUTPUT_MAX)
        .read_to_end(&mut bytes)
        .await?;
    connection.finish().await?;
    String::from_utf8(bytes)
        .map_err(|_| WorkspaceError::Transport("the server printed invalid UTF-8".into()))
}

/// A Store and the line its Remote profile needs.
#[derive(Debug, Serialize)]
pub struct StoreAnswer {
    pub target: Target,
    #[serde(flatten)]
    pub store: StoreFacts,
    pub profile_entry: String,
}

async fn store_command(remote: &Remote, target: &Target, args: &[&str]) -> Result<StoreAnswer> {
    let text = output(remote.ssh().open(args)?).await?;
    let store: StoreFacts = serde_json::from_str(text.trim()).map_err(|error| {
        WorkspaceError::Transport(format!("cannot read the Store facts: {error}"))
    })?;
    Ok(StoreAnswer {
        target: target.clone(),
        profile_entry: format!("[stores.{}]\nid = \"{}\"", store.name, store.id),
        store,
    })
}

/// Create the Store of `target` on its Remote (the Store need not be listed).
pub async fn store_init(remote: &Remote, target: &Target) -> Result<StoreAnswer> {
    let name = target.store().as_str();
    store_command(
        remote,
        target,
        &["store", "init", name, "--backend", "podman-quadlet"],
    )
    .await
}

pub async fn store_show(remote: &Remote, target: &Target) -> Result<StoreAnswer> {
    store_command(remote, target, &["store", "show", target.store().as_str()]).await
}

/// What an installation did and what the administrator runs next.
#[derive(Debug, Serialize)]
pub struct Installation {
    pub version: String,
    pub protocol: u32,
    /// The verified upload in the login user's home.
    pub uploaded: String,
    pub sha256: Digest,
    /// The version installed before, when it answered.
    pub installed_version: Option<String>,
    /// The protocol of that server; `None` also for one of protocol 30 or
    /// older, which does not print it.
    pub installed_protocol: Option<u32>,
    /// Commands for an administrator, in order: only those still needed.
    pub commands: Vec<String>,
    /// What is already in order and needs no command.
    pub in_place: Vec<String>,
}

/// What the server holds before the administrator acts.
#[derive(Debug, Default)]
struct HostState {
    /// The SHA-256 of the profile's `server.binary`, when it exists.
    installed_sha256: Option<String>,
    /// The server ran through the launch (sudo in sudo mode): its rule works.
    launches: bool,
    /// Linger is enabled for the runtime account.
    linger: bool,
}

/// Check `binary` against its checksum file, upload it to
/// `~/.cache/vsdeploy/` of the login user, check its SHA-256 and build there,
/// and list those of the commands that install it, allow it in sudo (sudo
/// mode) and enable linger which the server still needs.
pub async fn install(remote: &Remote, binary: &ServerBinary) -> Result<Installation> {
    let before = server_version(remote).await.ok();
    let (bytes, digest) = binary.read().await?;
    let script = upload_script(remote);
    let mut connection = remote.ssh().open_shell(&script)?;
    let written = match connection.input.as_mut() {
        Some(input) => match input.write_all(&bytes).await {
            Ok(()) => input.shutdown().await,
            Err(error) => Err(error),
        },
        None => Ok(()),
    };
    if written.is_err() {
        // The write fails when ssh ended: say why it ended, not "Broken pipe".
        return Err(upload_failed(remote, connection.failure().await));
    }
    let text = output(connection).await?;
    let lines: Vec<&str> = text.lines().collect();
    let [uploaded, login, sha256, version, installed, linger] = lines.as_slice() else {
        return Err(WorkspaceError::Transport(format!(
            "unexpected installation answer: {text:?}"
        )));
    };
    if *sha256 != digest.to_string() {
        return Err(WorkspaceError::Transport(arrived_damaged(
            remote, uploaded, sha256, &digest,
        )));
    }
    let current = ServerBuild::current(VERSION);
    if ServerBuild::parse(version).as_ref() != Some(&current) {
        return Err(WorkspaceError::Input(other_build(
            binary, version, &current,
        )));
    }
    let state = HostState {
        installed_sha256: (*installed != "-").then(|| (*installed).to_owned()),
        launches: before.is_some(),
        linger: *linger == "linger",
    };
    let (commands, in_place) = steps(remote, uploaded, login, &digest, &state);
    Ok(Installation {
        version: VERSION.to_owned(),
        protocol: vsdeploy_protocol::PROTOCOL,
        commands,
        in_place,
        uploaded: (*uploaded).to_owned(),
        sha256: digest,
        installed_version: before.as_ref().map(|build| build.version.clone()),
        installed_protocol: before.and_then(|build| build.protocol),
    })
}

/// The shell script that receives the binary on standard input: it prints
/// where it put it, the login user, its SHA-256 and `--version`, then the
/// SHA-256 of the profile's `server.binary` (`-` when absent) and whether
/// linger is enabled for the runtime account.
fn upload_script(remote: &Remote) -> String {
    let staged = format!("vsd-server-{VERSION}");
    let runtime = runtime_account(remote);
    format!(
        "set -e; umask 077; dir=\"$HOME/.cache/vsdeploy\"; mkdir -p \"$dir\"; \
         cat > \"$dir\"/{part}; chmod 0755 \"$dir\"/{part}; mv -f \"$dir\"/{part} \"$dir\"/{name}; \
         echo \"$dir\"/{name}; id -un; sha256sum \"$dir\"/{name} | cut -d ' ' -f 1; \"$dir\"/{name} --version; \
         if [ -f {target} ]; then sha256sum {target} | cut -d ' ' -f 1; else echo -; fi; \
         if [ -e /var/lib/systemd/linger/{linger} ]; then echo linger; else echo no-linger; fi",
        part = quote(&format!("{staged}.partial")),
        name = quote(&staged),
        target = quote(remote.server()),
        // The runtime account, or the login user in direct mode.
        linger = runtime.map_or_else(|| "\"$(id -un)\"".to_owned(), quote),
    )
}

/// The binary to upload is another build than this client: a `vsd-server`
/// left from an earlier install, or a version that differs.
fn other_build(binary: &ServerBinary, answered: &str, current: &ServerBuild) -> String {
    let theirs = ServerBuild::parse(answered)
        .map_or_else(|| format!("{answered:?}"), |build| build.to_string());
    format!(
        "{} is vsd-server {theirs}, this client is {current}; nothing was installed, \
         install vsd and vsd-server of one build with install.sh",
        binary.path.display()
    )
}

/// The copy on the server is not the file sent: say where, both digests,
/// and that nothing was installed.
fn arrived_damaged(remote: &Remote, uploaded: &str, there: &str, here: &Digest) -> String {
    format!(
        "{uploaded} on {} differs from the file sent (SHA-256 {there} there, {here} here); \
         nothing was installed, run the command again",
        remote.connection().destination()
    )
}

/// An upload that `ssh` ended: why, how the client reached the Remote, and
/// what is known to have arrived.
fn upload_failed(remote: &Remote, failure: Failure) -> WorkspaceError {
    let connection = remote.connection();
    let destination = connection.destination();
    let config = connection.ssh_config.as_ref().map_or_else(
        || "OpenSSH's own configuration, ~/.ssh/config".to_owned(),
        |path| format!("ssh config {}", path.as_str()),
    );
    let arrived = if failure.before_command {
        "the upload did not start, nothing reached the server"
    } else {
        "the upload did not finish; nothing was installed, a partial copy may remain in ~/.cache/vsdeploy"
    };
    WorkspaceError::Transport(format!(
        "{} while uploading vsd-server to {destination} ({config}); {arrived}",
        failure.message
    ))
}

/// The version of the `vsd-server` a Remote runs, asked without a session:
/// it answers also when the client's version differs, which is when a
/// person asks.
pub async fn server_version(remote: &Remote) -> Result<ServerBuild> {
    let text = output(remote.ssh().open(&["--version"])?).await?;
    ServerBuild::parse(text.trim()).ok_or_else(|| {
        WorkspaceError::Transport(format!("vsd-server answered --version with {text:?}"))
    })
}

/// What `vsd doctor` found on a Target's host.
#[derive(Debug, Serialize)]
pub struct Doctor {
    pub target: Target,
    pub client_version: &'static str,
    pub client_protocol: u32,
    /// The version of `vsd-server`, when it answered.
    pub server_version: Option<String>,
    /// Its protocol; `None` also for one of protocol 30 or older.
    pub server_protocol: Option<u32>,
    pub findings: Vec<Finding>,
}
impl Doctor {
    /// The client's build, as `--version` would name it.
    pub fn client(&self) -> ServerBuild {
        ServerBuild {
            version: self.client_version.to_owned(),
            protocol: Some(self.client_protocol),
        }
    }

    /// The server's build, when it answered.
    pub fn server(&self) -> Option<ServerBuild> {
        self.server_version.as_ref().map(|version| ServerBuild {
            version: version.clone(),
            protocol: self.server_protocol,
        })
    }

    /// The findings that are not in order.
    pub fn problems(&self) -> usize {
        self.findings.iter().filter(|finding| !finding.ok).count()
    }
}

/// Read the host facts of `target` without a session, so it answers also
/// where no session can start: first that `vsd-server` runs and is of this
/// client's version (D17), then what it reads of the host and the Store.
pub async fn doctor(remote: &Remote, target: &Target) -> Result<Doctor> {
    let mut doctor = Doctor {
        target: target.clone(),
        client_version: VERSION,
        client_protocol: vsdeploy_protocol::PROTOCOL,
        server_version: None,
        server_protocol: None,
        findings: Vec::new(),
    };
    let server = match server_version(remote).await {
        Ok(version) => version,
        Err(error) => {
            doctor.findings.push(Finding::problem(
                HostFact::Server,
                format!(
                    "vsd-server does not answer ({error}); `vsd server install {}` installs it",
                    target.remote()
                ),
            ));
            return Ok(doctor);
        }
    };
    doctor.server_version = Some(server.version.clone());
    doctor.server_protocol = server.protocol;
    let current = ServerBuild::current(VERSION);
    if server != current {
        doctor.findings.push(Finding::problem(
            HostFact::Server,
            format!(
                "vsd-server {server}, this client {current}; `vsd server upgrade {}` installs \
                 this one",
                target.remote()
            ),
        ));
        return Ok(doctor);
    }
    doctor.findings.push(Finding::ok(
        HostFact::Server,
        format!("vsd-server {server}"),
    ));
    let store = target.store().as_str();
    let text = output(remote.ssh().open(&["doctor", "--store", store])?).await?;
    let report: HostReport = serde_json::from_str(text.trim()).map_err(|error| {
        WorkspaceError::Transport(format!("cannot read the host report: {error}"))
    })?;
    doctor.findings.extend(report.findings);
    Ok(doctor)
}

/// [`install`] onto a server that has one: the same steps, since both report
/// the build installed before and print only what is still needed.
pub async fn upgrade(remote: &Remote, binary: &ServerBinary) -> Result<Installation> {
    install(remote, binary).await
}

/// The runtime account in sudo mode; `None` when it is the login user.
fn runtime_account(remote: &Remote) -> Option<&str> {
    match remote.access() {
        Access::Sudo { runtime_user } => Some(runtime_user.as_str()),
        Access::Direct => None,
    }
}

/// The administrator's commands that `state` still needs, and what is in
/// place: install the binary owned by root (the runtime account must not be
/// able to replace what sudo runs) unless the installed one is this upload,
/// allow exactly it for the runtime account in sudo mode unless the server
/// already launches through sudo, and enable linger unless it is (D5).
fn steps(
    remote: &Remote,
    uploaded: &str,
    login: &str,
    digest: &Digest,
    state: &HostState,
) -> (Vec<String>, Vec<String>) {
    let target = remote.server();
    let (mut commands, mut in_place) = (Vec::new(), Vec::new());
    if state.installed_sha256.as_deref() == Some(digest.to_string().as_str()) {
        in_place.push(format!("{target} is this build"));
    } else {
        commands.push(format!(
            "sudo install -o root -g root -m 0755 {} {}",
            quote(uploaded),
            quote(target)
        ));
    }
    let runtime = match runtime_account(remote) {
        Some(runtime_user) if state.launches => {
            in_place.push(format!(
                "the sudo rule lets {login} run it as {runtime_user}"
            ));
            runtime_user
        }
        Some(runtime_user) => {
            let rule = format!("{login} ALL=({runtime_user}) NOPASSWD: {target}");
            let file = format!("/etc/sudoers.d/vsdeploy-{runtime_user}");
            commands.push(format!(
                "echo {} | sudo tee {} && sudo chmod 0440 {} && sudo visudo -c",
                quote(&rule),
                quote(&file),
                quote(&file)
            ));
            runtime_user
        }
        None => login,
    };
    if state.linger {
        in_place.push(format!("linger is enabled for {runtime}"));
    } else {
        commands.push(format!("sudo loginctl enable-linger {}", quote(runtime)));
    }
    (commands, in_place)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsdeploy_client::transport::ssh::SshFailure;

    #[test]
    fn an_upload_ssh_ended_says_why_where_and_what_arrived() {
        let remote = crate::testing::fixture_remote(vsdeploy_domain::StoreId::generate());
        let error = upload_failed(&remote, SshFailure::Hostname.into()).to_string();
        assert!(
            error.starts_with(
                "transport failure: SSH hostname could not be resolved while uploading vsd-server to unused.invalid (OpenSSH's own configuration, ~/.ssh/config); "
            ),
            "{error}"
        );
        assert!(
            error.ends_with("the upload did not start, nothing reached the server"),
            "{error}"
        );
        let error = upload_failed(&remote, SshFailure::Other.into()).to_string();
        assert!(error.contains("a partial copy may remain"), "{error}");
    }

    #[test]
    fn a_copy_damaged_on_the_way_names_both_digests() {
        let remote = crate::testing::fixture_remote(vsdeploy_domain::StoreId::generate());
        let here = Digest::of(b"sent");
        let error = arrived_damaged(
            &remote,
            "/home/admin/.cache/vsdeploy/vsd-server-1",
            "00ff",
            &here,
        );
        assert_eq!(
            error,
            format!(
                "/home/admin/.cache/vsdeploy/vsd-server-1 on unused.invalid differs from the file sent \
                 (SHA-256 00ff there, {here} here); nothing was installed, run the command again"
            )
        );
    }

    const UPLOADED: &str = "/home/admin/.cache/vsdeploy/vsd-server-1";

    fn fresh() -> HostState {
        HostState::default()
    }

    #[test]
    fn a_fresh_host_needs_every_step_and_the_sudo_rule_allows_only_the_server() {
        let remote = crate::testing::fixture_remote(vsdeploy_domain::StoreId::generate());
        let (commands, in_place) = steps(&remote, UPLOADED, "admin", &Digest::of(b"new"), &fresh());
        assert_eq!(
            commands,
            [
                "sudo install -o root -g root -m 0755 '/home/admin/.cache/vsdeploy/vsd-server-1' '/usr/local/bin/vsd-server'",
                "echo 'admin ALL=(runtime) NOPASSWD: /usr/local/bin/vsd-server' | sudo tee '/etc/sudoers.d/vsdeploy-runtime' && sudo chmod 0440 '/etc/sudoers.d/vsdeploy-runtime' && sudo visudo -c",
                "sudo loginctl enable-linger 'runtime'",
            ]
        );
        assert!(in_place.is_empty(), "{in_place:?}");
    }

    /// An upgrade over a working install replaces only the binary: the sudo
    /// rule and linger are not printed again.
    #[test]
    fn an_upgrade_prints_only_the_install_of_the_new_binary() {
        let remote = crate::testing::fixture_remote(vsdeploy_domain::StoreId::generate());
        let state = HostState {
            installed_sha256: Some(Digest::of(b"old").to_string()),
            launches: true,
            linger: true,
        };
        let (commands, in_place) = steps(&remote, UPLOADED, "admin", &Digest::of(b"new"), &state);
        assert_eq!(
            commands,
            [
                "sudo install -o root -g root -m 0755 '/home/admin/.cache/vsdeploy/vsd-server-1' '/usr/local/bin/vsd-server'"
            ]
        );
        assert_eq!(
            in_place,
            [
                "the sudo rule lets admin run it as runtime",
                "linger is enabled for runtime",
            ]
        );
    }

    #[test]
    fn the_same_binary_installed_needs_no_command() {
        let remote = crate::testing::fixture_remote(vsdeploy_domain::StoreId::generate());
        let digest = Digest::of(b"same");
        let state = HostState {
            installed_sha256: Some(digest.to_string()),
            launches: true,
            linger: true,
        };
        let (commands, in_place) = steps(&remote, UPLOADED, "admin", &digest, &state);
        assert!(commands.is_empty(), "{commands:?}");
        assert_eq!(in_place[0], "/usr/local/bin/vsd-server is this build");
    }

    /// A binary that is in place but does not launch through sudo needs the
    /// rule; linger is asked on its own.
    #[test]
    fn a_server_that_does_not_launch_needs_the_sudo_rule_again() {
        let remote = crate::testing::fixture_remote(vsdeploy_domain::StoreId::generate());
        let digest = Digest::of(b"same");
        let state = HostState {
            installed_sha256: Some(digest.to_string()),
            launches: false,
            linger: false,
        };
        let (commands, _) = steps(&remote, UPLOADED, "admin", &digest, &state);
        assert_eq!(commands.len(), 2);
        assert!(commands[0].contains("sudo tee"), "{commands:?}");
        assert_eq!(commands[1], "sudo loginctl enable-linger 'runtime'");
    }

    #[test]
    fn direct_access_needs_no_sudo_rule() {
        let profile = crate::testing::fixture_profile(vsdeploy_domain::StoreId::generate())
            .replace(
                "mode = \"sudo\"\nruntime_user = \"runtime\"",
                "mode = \"direct\"",
            );
        let remote = Remote::parse(&profile).unwrap();
        let (commands, _) = steps(
            &remote,
            "/srv/vsd/.cache/vsdeploy/vsd-server-1",
            "vsd",
            &Digest::of(b"new"),
            &fresh(),
        );
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[1], "sudo loginctl enable-linger 'vsd'");
    }

    /// A binary of another build is refused before anything is
    /// installed, also when only the protocol differs.
    #[test]
    fn a_binary_of_another_protocol_is_refused() {
        let binary = ServerBinary::named("/opt/vsd/libexec/vsdeploy/vsd-server".into());
        let error = other_build(&binary, VERSION, &ServerBuild::current(VERSION));
        assert_eq!(
            error,
            format!(
                "/opt/vsd/libexec/vsdeploy/vsd-server is vsd-server {VERSION} (protocol 30 or older), \
                 this client is {VERSION} (protocol {}); nothing was installed, install vsd and \
                 vsd-server of one build with install.sh",
                vsdeploy_protocol::PROTOCOL
            )
        );
    }
}
