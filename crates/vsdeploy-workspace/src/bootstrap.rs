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
use vsdeploy_protocol::{HostReport, StoreFacts};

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
    /// The verified upload in the login user's home.
    pub uploaded: String,
    pub sha256: Digest,
    /// The version installed before, when it could be asked.
    pub installed_version: Option<String>,
    /// Commands for an administrator, in order.
    pub commands: Vec<String>,
}

/// Check `binary` against its checksum file, upload it to
/// `~/.cache/vsdeploy/` of the login user, check its SHA-256 and version
/// there, and list the commands that install it, allow it in sudo (sudo
/// mode) and enable linger.
pub async fn install(remote: &Remote, binary: &ServerBinary) -> Result<Installation> {
    let (bytes, digest) = binary.read().await?;
    let staged = format!("vsd-server-{VERSION}");
    let script = format!(
        "set -e; umask 077; dir=\"$HOME/.cache/vsdeploy\"; mkdir -p \"$dir\"; \
         cat > \"$dir\"/{part}; chmod 0755 \"$dir\"/{part}; mv -f \"$dir\"/{part} \"$dir\"/{name}; \
         echo \"$dir\"/{name}; id -un; sha256sum \"$dir\"/{name} | cut -d ' ' -f 1; \"$dir\"/{name} --version",
        part = quote(&format!("{staged}.partial")),
        name = quote(&staged),
    );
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
    let [uploaded, login, sha256, version] = lines.as_slice() else {
        return Err(WorkspaceError::Transport(format!(
            "unexpected installation answer: {text:?}"
        )));
    };
    if *sha256 != digest.to_string() {
        return Err(WorkspaceError::Transport(arrived_damaged(
            remote, uploaded, sha256, &digest,
        )));
    }
    if *version != VERSION {
        return Err(WorkspaceError::Input(format!(
            "{} is vsd-server {version}, this client is {VERSION}; nothing was installed, \
             install vsd and vsd-server of one version with install.sh",
            binary.path.display()
        )));
    }
    Ok(Installation {
        version: VERSION.to_owned(),
        commands: commands(remote, uploaded, login),
        uploaded: (*uploaded).to_owned(),
        sha256: digest,
        installed_version: None,
    })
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
pub async fn server_version(remote: &Remote) -> Result<String> {
    let text = output(remote.ssh().open(&["--version"])?).await?;
    Ok(text.trim().to_owned())
}

/// What `vsd doctor` found on a Target's host.
#[derive(Debug, Serialize)]
pub struct Doctor {
    pub target: Target,
    pub client_version: &'static str,
    /// The version of `vsd-server`, when it answered.
    pub server_version: Option<String>,
    pub findings: Vec<Finding>,
}
impl Doctor {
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
        server_version: None,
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
    doctor.server_version = Some(server.clone());
    if server != VERSION {
        doctor.findings.push(Finding::problem(
            HostFact::Server,
            format!(
                "vsd-server {server}, this client {VERSION}; `vsd server upgrade {}` installs \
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

/// [`install`], reporting the version installed before.
pub async fn upgrade(remote: &Remote, binary: &ServerBinary) -> Result<Installation> {
    let installed = server_version(remote).await.ok();
    let mut installation = install(remote, binary).await?;
    installation.installed_version = installed;
    Ok(installation)
}

/// The administrator's commands: install the binary owned by root (the
/// runtime account must not be able to replace what sudo runs), allow exactly
/// it for the runtime account in sudo mode, and enable linger (D5).
fn commands(remote: &Remote, uploaded: &str, login: &str) -> Vec<String> {
    let target = remote.server();
    let mut commands = vec![format!(
        "sudo install -o root -g root -m 0755 {} {}",
        quote(uploaded),
        quote(target)
    )];
    let runtime = match remote.access() {
        Access::Sudo { runtime_user } => {
            let runtime_user = runtime_user.as_str();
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
        Access::Direct => login,
    };
    commands.push(format!("sudo loginctl enable-linger {}", quote(runtime)));
    commands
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

    #[test]
    fn the_sudo_rule_allows_only_the_server_binary_as_the_runtime_account() {
        let remote = crate::testing::fixture_remote(vsdeploy_domain::StoreId::generate());
        let commands = commands(&remote, "/home/admin/.cache/vsdeploy/vsd-server-1", "admin");
        assert_eq!(
            commands,
            [
                "sudo install -o root -g root -m 0755 '/home/admin/.cache/vsdeploy/vsd-server-1' '/usr/local/bin/vsd-server'",
                "echo 'admin ALL=(runtime) NOPASSWD: /usr/local/bin/vsd-server' | sudo tee '/etc/sudoers.d/vsdeploy-runtime' && sudo chmod 0440 '/etc/sudoers.d/vsdeploy-runtime' && sudo visudo -c",
                "sudo loginctl enable-linger 'runtime'",
            ]
        );
    }

    #[test]
    fn direct_access_needs_no_sudo_rule() {
        let profile = crate::testing::fixture_profile(vsdeploy_domain::StoreId::generate())
            .replace(
                "mode = \"sudo\"\nruntime_user = \"runtime\"",
                "mode = \"direct\"",
            );
        let remote = Remote::parse(&profile).unwrap();
        let commands = commands(&remote, "/srv/vsd/.cache/vsdeploy/vsd-server-1", "vsd");
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[1], "sudo loginctl enable-linger 'vsd'");
    }
}
