//! Commands that prepare a server before any session: installing the server
//! binary (transport.md, T5) and creating or showing a Store. vsd never changes
//! host policy itself: installation uploads and verifies the binary, then
//! prints the commands an administrator runs once. Uploading is a file copy
//! as the login user, which only the SSH transport needs (D38); the front
//! end says which binary.
use crate::server_binary::ServerBinary;
use serde::Serialize;
use vsdeploy_client::{
    ClientError,
    transport::{Access, Failure, Stage, Transport, ssh::quote},
};
use vsdeploy_domain::{
    Digest, StoreId, StoreName,
    host::{Finding, HostFact},
};
use vsdeploy_protocol::{
    ErrorCode, HostPreparation, HostReport, PrepareAnswer, ServerBuild, StoreFacts,
};
use vsdeploy_workspace::{
    Result, VERSION, WorkspaceError,
    remote::{Remote, RemoteName},
    target::Target,
};

/// Largest answer of a bootstrap command.
const OUTPUT_MAX: u64 = 64 * 1024;

/// What `vsd-server ARGUMENTS…` of a Remote prints.
async fn ask(remote: &Remote, arguments: &[&str]) -> Result<String> {
    let connection = remote.ssh().open(arguments)?;
    let answered = connection.exchange(&[], OUTPUT_MAX).await;
    text(answered.map_err(|error| remote.unreached(error))?)
}

fn text(bytes: Vec<u8>) -> Result<String> {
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

/// Run a Store command on a server of this client's build; another one is not
/// asked, since its answers and the Store it would create may differ.
async fn store_command(remote: &Remote, target: &Target, args: &[&str]) -> Result<StoreAnswer> {
    let (server, current) = (server_version(remote).await?, ServerBuild::current(VERSION));
    if server != current {
        return Err(WorkspaceError::Server {
            code: ErrorCode::VersionMismatch,
            message: other_server(&server, &current, target.remote()),
            candidates: Vec::new(),
            remedy: None,
        });
    }
    let store = store_facts(remote, args).await?;
    Ok(StoreAnswer {
        target: target.clone(),
        profile_entry: profile_entry(&store),
        store,
    })
}

async fn store_facts(remote: &Remote, args: &[&str]) -> Result<StoreFacts> {
    let text = ask(remote, args).await?;
    serde_json::from_str(text.trim())
        .map_err(|error| WorkspaceError::Transport(format!("cannot read the Store facts: {error}")))
}

/// The lines a Remote profile lists a Store with.
fn profile_entry(store: &StoreFacts) -> String {
    format!("[stores.{}]\nid = \"{}\"", store.name, store.id)
}

/// The two builds and which side to change: the older one, or, when their
/// protocols are the same, the server.
fn other_server(server: &ServerBuild, client: &ServerBuild, remote: &RemoteName) -> String {
    format!(
        "vsd-server {server}, this client {client}; {}",
        align(server, client, remote)
    )
}

/// How to make the server and the client one build, by which is older: an
/// older server put over a newer one cannot open the Stores that one updated.
pub fn align(server: &ServerBuild, client: &ServerBuild, remote: &RemoteName) -> String {
    if server.speaks_newer_than(client) {
        format!("upgrade vsd on this machine to {}", server.version)
    } else {
        format!("`vsd server upgrade {remote}` installs this client's version")
    }
}

/// Create the Store of `target` on its Remote (the Store need not be listed).
pub async fn store_init(remote: &Remote, target: &Target) -> Result<StoreAnswer> {
    let name = target.store().as_str();
    let refused = match store_command(remote, target, &["store", "init", name]).await {
        Err(refused) if answered(&refused) => refused,
        other => return other,
    };
    // The server says why only in words, so it is asked whether the Store is
    // there: a person who repeats the command wants its profile entry.
    if store_facts(remote, &["store", "show", name]).await.is_err() {
        return Err(refused);
    }
    Err(WorkspaceError::Server {
        code: ErrorCode::Refused,
        message: format!(
            "Store {target} exists already; `vsd store show -t {target}` prints its entry for \
             the Remote profile"
        ),
        candidates: Vec::new(),
        remedy: None,
    })
}

/// Whether the server itself refused, as opposed to one that was not reached.
fn answered(error: &WorkspaceError) -> bool {
    matches!(error, WorkspaceError::Unreachable { failure, .. } if failure.stage == Stage::Refused)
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
    /// The SHA-256 of the profile's `server.binary`, when it exists and the
    /// login user can read it.
    installed_sha256: Option<String>,
    /// `server.binary` is owned by root, writable by nobody else and
    /// executable by others, as `sudo install -o root -g root -m 0755` leaves
    /// it: the runtime account cannot replace what sudo runs.
    installed_protected: bool,
    /// In sudo mode: sudo lets the login user run `server.binary` with any
    /// arguments as the runtime account, as the rule vsd prints does. A rule
    /// for `--version` alone would not start a session.
    sudo_rule: bool,
    /// What the server's backend needs of the host for the runtime account.
    preparation: HostPreparation,
}

/// Check `binary` against its checksum file, upload it to
/// `~/.cache/vsdeploy/` of the login user, check its SHA-256 and build there,
/// and list those of the commands that install it, allow it in sudo (sudo
/// mode) and prepare the host for its backend which the server still needs.
/// A server that speaks a newer protocol than this client is left alone
/// unless `allow_downgrade`.
pub async fn install(
    remote: &Remote,
    binary: &ServerBinary,
    allow_downgrade: bool,
) -> crate::Result<Installation> {
    if runtime_account(remote).is_some() {
        expressible_in_sudoers(remote.server())?;
    }
    let (bytes, digest) = binary.read().await?;
    let text = upload(remote, &upload_script(remote, &digest), &bytes).await?;
    let Answer {
        uploaded,
        login,
        installed,
        state,
    } = answer(remote, binary, &digest, allow_downgrade, &text)?;
    let (commands, in_place) = steps(remote, uploaded, login, &digest, state);
    Ok(Installation {
        version: VERSION.to_owned(),
        protocol: vsdeploy_protocol::PROTOCOL,
        commands,
        in_place,
        uploaded: uploaded.to_owned(),
        sha256: digest,
        installed_version: installed.as_ref().map(|build| build.version.clone()),
        installed_protocol: installed.and_then(|build| build.protocol),
    })
}

/// What [`upload_script`] printed, once the upload is known to be good.
#[derive(Debug)]
struct Answer<'a> {
    /// Where the upload is.
    uploaded: &'a str,
    /// The login user.
    login: &'a str,
    /// The build of the profile's `server.binary`, when it answered.
    installed: Option<ServerBuild>,
    state: HostState,
}

/// Read what [`upload_script`] printed. A damaged copy is refused first, then
/// an upload of another build, then a downgrade; only a server of this build
/// is known to answer what its backend needs.
fn answer<'a>(
    remote: &Remote,
    binary: &ServerBinary,
    digest: &Digest,
    allow_downgrade: bool,
    text: &'a str,
) -> Result<Answer<'a>> {
    let unexpected =
        || WorkspaceError::Transport(format!("unexpected installation answer: {text:?}"));
    let (sha256, rest) = text.split_once('\n').ok_or_else(unexpected)?;
    if sha256 != digest.to_string() {
        return Err(WorkspaceError::Transport(arrived_damaged(
            remote, sha256, digest,
        )));
    }
    let parts: Vec<&str> = rest.splitn(8, '\n').collect();
    let [
        uploaded,
        login,
        version,
        installed_sha256,
        protection,
        installed,
        sudo_rule,
        preparation,
    ] = parts.as_slice()
    else {
        return Err(unexpected());
    };
    let current = ServerBuild::current(VERSION);
    if ServerBuild::parse(version).as_ref() != Some(&current) {
        return Err(WorkspaceError::Input(other_build(
            binary, version, &current,
        )));
    }
    let installed = ServerBuild::parse(installed).filter(|_| *installed != "-");
    if let Some(installed) = &installed
        && installed.speaks_newer_than(&current)
        && !allow_downgrade
    {
        return Err(WorkspaceError::Input(downgrade(
            remote, installed, &current,
        )));
    }
    let account = runtime_account(remote).unwrap_or(login);
    Ok(Answer {
        uploaded,
        login,
        installed,
        state: HostState {
            installed_sha256: (*installed_sha256 != "-").then(|| (*installed_sha256).to_owned()),
            installed_protected: protected(protection),
            sudo_rule: *sudo_rule == "sudo-rule",
            preparation: preparation_for(remote, binary, account, preparation.trim())?,
        },
    })
}

/// What the uploaded server answered to `prepare` for `account`. Anything but
/// an answer is shown as it is: a guess at its cause would send the person to
/// the wrong place.
fn preparation_for(
    remote: &Remote,
    binary: &ServerBinary,
    account: &str,
    text: &str,
) -> Result<HostPreparation> {
    let destination = remote.connection().destination();
    let reason = match serde_json::from_str(text) {
        Ok(PrepareAnswer::Ready(preparation)) => return Ok(preparation),
        Ok(PrepareAnswer::NoAccount) => format!(
            "{destination} does not have the runtime account {account}; nothing was installed, \
             create the account and run the command again"
        ),
        Ok(PrepareAnswer::Failed { reason }) => format!(
            "{destination} cannot say what the runtime account {account} needs: {reason}; nothing \
             was installed"
        ),
        Err(_) => format!(
            "{} did not say on {destination} what the runtime account {account} needs, it printed \
             {text:?}; nothing was installed. If it is of another build than vsd, install both \
             with install.sh",
            binary.path.display()
        ),
    };
    Err(WorkspaceError::Input(reason))
}

/// Run `script` with `bytes` on its standard input and return what it printed.
async fn upload(remote: &Remote, script: &str, bytes: &[u8]) -> Result<String> {
    let connection = remote.ssh().open_shell(script)?;
    match connection.exchange(bytes, OUTPUT_MAX).await {
        Ok(printed) => text(printed),
        Err(ClientError::Lost(failure)) => Err(upload_failed(remote, &failure)),
        Err(error) => Err(error.into()),
    }
}

/// The shell command that receives the binary on standard input. It prints the
/// SHA-256 of what arrived and, only when that is `digest`, one line each:
///
/// - where it put the binary, the login user and its `--version`;
/// - of the profile's `server.binary`, `-` for what the login user cannot
///   learn: the SHA-256, the owner and mode, and `--version`;
/// - whether sudo lets the login user run it with any arguments as the runtime
///   account (`-` in direct mode);
///
/// then, on one line or more, what the uploaded server says its backend needs
/// of the host for the runtime account, or why it does not say.
///
/// Every upload arrives in a file of its own, which is removed however the
/// script ends, and is renamed only once its SHA-256 is right: two uploads
/// never mix, and a damaged one never replaces a good one. The final name has
/// the version and SHA-256, so a later upload of another build never replaces
/// the file a printed `sudo install` line names.
fn upload_script(remote: &Remote, digest: &Digest) -> String {
    let short: String = digest.to_string().chars().take(12).collect();
    let runtime = runtime_account(remote);
    let target = quote(remote.server());
    let direct = format!("build=$({target} --version 2>/dev/null) || build=");
    // `sudo -l COMMAND ARGS` answers whether the rule allows exactly that,
    // without running it; an argument the server never takes stands for any.
    // It answers also for a rule that asks for a password, so the server is
    // run too.
    let installed = runtime.map_or_else(
        || format!("rule=-; {direct}"),
        |runtime| {
            let sudo = format!("sudo -n -u {} --", quote(runtime));
            let listed = format!("sudo -n -l -u {} --", quote(runtime));
            format!(
                "rule=no-sudo-rule; \
                 if build=$({sudo} {target} --version 2>/dev/null); then \
                 if {listed} {target} --vsdeploy-any-argument >/dev/null 2>&1; then rule=sudo-rule; fi; \
                 else {direct}; fi"
            )
        },
    );
    let script = format!(
        "set -e; umask 077; dir=\"$HOME/.cache/vsdeploy\"; mkdir -p \"$dir\"; \
         part=$(mktemp \"$dir/upload.XXXXXXXX\"); \
         trap 'rm -f \"$part\"' EXIT; trap 'exit 1' HUP INT PIPE TERM; \
         cat > \"$part\"; sum=$(sha256sum < \"$part\" | cut -d ' ' -f 1); echo \"$sum\"; \
         [ \"$sum\" = {digest} ] || exit 0; \
         server=\"$dir\"/{name}; chmod 0755 \"$part\"; mv -f \"$part\" \"$server\"; \
         echo \"$server\"; id -un; \"$server\" --version; \
         if [ -f {target} ] && [ -r {target} ]; then sha256sum < {target} | cut -d ' ' -f 1; else echo -; fi; \
         if [ -e {target} ]; then stat -L -c '%u %a' {target}; else echo -; fi; \
         {installed}; echo \"${{build:--}}\"; echo \"$rule\"; \
         \"$server\" prepare --account {account} 2>&1 || echo \"exit code $?\"",
        name = quote(&format!("vsd-server-{VERSION}-{short}")),
        // The runtime account, or the login user in direct mode.
        account = runtime.map_or_else(|| "\"$(id -un)\"".to_owned(), quote),
    );
    // The login shell may be no POSIX shell.
    format!("exec sh -c {}", quote(&script))
}

/// `stat -c '%u %a'` of `server.binary` as `sudo install -o root -m 0755`
/// leaves it: owned by root, writable by no one else, executable by others.
fn protected(stat: &str) -> bool {
    let Some((owner, mode)) = stat.split_once(' ') else {
        return false;
    };
    let Ok(mode) = u32::from_str_radix(mode, 8) else {
        return false;
    };
    owner == "0" && mode & 0o022 == 0 && mode & 0o001 != 0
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

/// The server installed on the host speaks a newer protocol than this client.
fn downgrade(remote: &Remote, installed: &ServerBuild, current: &ServerBuild) -> String {
    format!(
        "{} runs vsd-server {installed}, newer than this client {current}, which could not open \
         the Stores a newer server updated; nothing was installed. Upgrade vsd on this machine to \
         {}, or go back on purpose with --allow-downgrade",
        remote.connection().destination(),
        installed.version
    )
}

/// The copy that arrived is not the file sent: both digests, and that nothing
/// is left of it.
fn arrived_damaged(remote: &Remote, there: &str, here: &Digest) -> String {
    format!(
        "the copy of vsd-server on {} differs from the file sent (SHA-256 {there} there, {here} \
         here); it was removed and nothing was installed, run the command again",
        remote.connection().destination()
    )
}

/// An upload that `ssh` ended: why, how the client reached the Remote, and
/// what is known to have arrived.
fn upload_failed(remote: &Remote, failure: &Failure) -> WorkspaceError {
    let connection = remote.connection();
    let destination = connection.destination();
    let config = connection.ssh_config.as_ref().map_or_else(
        || "OpenSSH's own configuration, ~/.ssh/config".to_owned(),
        |path| format!("ssh config {}", path.as_str()),
    );
    let arrived = match failure.stage {
        Stage::Connecting => "the upload did not start, nothing reached the server",
        Stage::Starting | Stage::Running | Stage::Refused => {
            "the upload did not finish; nothing was installed"
        }
    };
    WorkspaceError::Transport(format!(
        "{failure} while uploading vsd-server to {destination} ({config}); {arrived}"
    ))
}

/// The version of the `vsd-server` a Remote runs, asked without a session:
/// it answers also when the client's version differs, which is when a
/// person asks.
pub async fn server_version(remote: &Remote) -> Result<ServerBuild> {
    let text = ask(remote, &["--version"]).await?;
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
            let silent = no_answer(&error, target.remote());
            doctor
                .findings
                .push(Finding::problem(HostFact::Server, silent));
            return Ok(doctor);
        }
    };
    doctor.server_version = Some(server.version.clone());
    doctor.server_protocol = server.protocol;
    let current = ServerBuild::current(VERSION);
    if server != current {
        doctor.findings.push(Finding::problem(
            HostFact::Server,
            other_server(&server, &current, target.remote()),
        ));
        return Ok(doctor);
    }
    doctor.findings.push(Finding::ok(
        HostFact::Server,
        format!("vsd-server {server}"),
    ));
    let store = target.store().as_str();
    let text = ask(remote, &["doctor", "--store", store]).await?;
    let report: HostReport = serde_json::from_str(text.trim()).map_err(|error| {
        WorkspaceError::Transport(format!("cannot read the host report: {error}"))
    })?;
    doctor.findings.extend(report.findings);
    for finding in &mut doctor.findings {
        if finding.fact == HostFact::Store
            && finding.ok
            && let Some(id) = report.store
            && let Some(problem) = not_in_profile(remote, target.store(), id)
        {
            *finding = Finding::problem(HostFact::Store, problem);
        } else if finding.fact == HostFact::Store && !finding.ok {
            let detail = &finding.detail;
            let detail = format!("{detail}; `vsd store init {target}` makes a new Store");
            *finding = Finding::problem(HostFact::Store, detail);
        }
    }
    Ok(doctor)
}

/// Why `vsd-server` did not say its version, and what to do: an install helps
/// only where the host was reached and did not start it.
fn no_answer(error: &WorkspaceError, remote: &RemoteName) -> String {
    let WorkspaceError::Unreachable { failure, trial, .. } = error else {
        return error.to_string();
    };
    match failure.stage {
        Stage::Connecting => {
            format!("{failure}; vsd-server was not asked, `{trial}` shows what ssh says")
        }
        Stage::Starting => {
            format!("{failure}; `vsd server install {remote}` prints what the server still needs")
        }
        Stage::Running => format!("vsd-server did not answer: {failure}"),
        Stage::Refused => format!("vsd-server ended with an error: {failure}"),
    }
}

/// Why the session of any command would refuse the Store the server has: the
/// profile names another one, or none.
fn not_in_profile(remote: &Remote, name: &StoreName, there: StoreId) -> Option<String> {
    match remote.store(name) {
        Ok(entry) if entry.id == there => None,
        Ok(entry) => Some(format!(
            "the server's Store {name} is {there}, but the Remote profile names {}: every command \
             is refused. If this is the Store you mean, write id = \"{there}\" under [stores.{name}]",
            entry.id
        )),
        Err(_) => Some(format!(
            "the server has Store {name} ({there}), but the Remote profile does not list it: add \
             [stores.{name}] with id = \"{there}\""
        )),
    }
}

/// [`install`] onto a server that has one: the same steps, since both report
/// the build installed before and print only what is still needed.
pub async fn upgrade(
    remote: &Remote,
    binary: &ServerBinary,
    allow_downgrade: bool,
) -> crate::Result<Installation> {
    install(remote, binary, allow_downgrade).await
}

/// The characters a sudoers command takes as a pattern. sudo refuses a rule
/// that escapes one, and a rule that does not would allow other commands.
const SUDOERS_PATTERN: [char; 5] = ['*', '?', '[', ']', '\\'];

/// Refuse a `server.binary` no sudoers rule can name.
fn expressible_in_sudoers(server: &str) -> Result<()> {
    server
        .chars()
        .find(|c| SUDOERS_PATTERN.contains(c))
        .map_or(Ok(()), |c| {
            Err(WorkspaceError::Input(format!(
                "server.binary {server:?} contains {c}, which a sudoers rule cannot name; choose \
                 another path in the Remote profile"
            )))
        })
}

/// One word of a sudoers rule: what sudoers would read as syntax, escaped.
fn sudoers_word(word: &str) -> String {
    let mut escaped = String::with_capacity(word.len());
    for c in word.chars() {
        if matches!(c, ' ' | ',' | ':' | '=' | '#' | '\\') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// The command that lets `login` run `server` as `runtime`. The rule is
/// written under a name with a dot, which sudo ignores, and renamed only once
/// `visudo` accepts it: a broken rule would stop sudo on the whole host. The
/// file is named after the rule, so the rule of another login user, runtime
/// account or path is never replaced.
fn sudo_rule(login: &str, runtime: &str, server: &str) -> String {
    let rule = format!(
        "{} ALL=({}) NOPASSWD: {}",
        sudoers_word(login),
        sudoers_word(runtime),
        sudoers_word(server)
    );
    let short: String = Digest::of(rule.as_bytes())
        .to_string()
        .chars()
        .take(8)
        .collect();
    let accounts = format!("{login}-{runtime}").replace(
        |c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_',
        "_",
    );
    let file = quote(&format!("/etc/sudoers.d/vsdeploy-{accounts}-{short}"));
    let new = quote(&format!("/etc/sudoers.d/vsdeploy-{accounts}-{short}.new"));
    format!(
        "printf '%s\\n' {} | sudo tee {new} && sudo chmod 0440 {new} && sudo visudo -cf {new} && \
         sudo mv {new} {file}",
        quote(&rule)
    )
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
/// able to replace what sudo runs) unless the installed one is this upload
/// and protected so, allow exactly it for the runtime account in sudo mode
/// unless sudo already allows it with any arguments, and prepare the host as
/// the server's backend says.
fn steps(
    remote: &Remote,
    uploaded: &str,
    login: &str,
    digest: &Digest,
    state: HostState,
) -> (Vec<String>, Vec<String>) {
    let target = remote.server();
    let (mut commands, mut in_place) = (Vec::new(), Vec::new());
    if state.installed_protected
        && state.installed_sha256.as_deref() == Some(digest.to_string().as_str())
    {
        in_place.push(format!("{target} is this build"));
    } else {
        commands.push(format!(
            "sudo install -o root -g root -m 0755 {} {}",
            quote(uploaded),
            quote(target)
        ));
    }
    match runtime_account(remote) {
        Some(runtime_user) if state.sudo_rule => {
            in_place.push(format!(
                "the sudo rule lets {login} run it as {runtime_user}"
            ));
        }
        Some(runtime_user) => {
            commands.push(sudo_rule(login, runtime_user, target));
        }
        None => {}
    }
    in_place.extend(state.preparation.in_place);
    commands.extend(state.preparation.commands);
    (commands, in_place)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upload_ssh_ended_says_why_where_and_what_arrived() {
        let remote = crate::testing::fixture_remote(vsdeploy_domain::StoreId::generate());
        let error = upload_failed(
            &remote,
            &Failure::connecting("SSH hostname could not be resolved"),
        )
        .to_string();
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
        let error =
            upload_failed(&remote, &Failure::running("the SSH connection was lost")).to_string();
        assert!(
            error.ends_with("the upload did not finish; nothing was installed"),
            "{error}"
        );
    }

    /// Only a host that was reached and has no server lacks an install.
    #[test]
    fn a_server_that_does_not_answer_gets_the_advice_of_its_cause() {
        let remote = crate::testing::fixture_remote(vsdeploy_domain::StoreId::generate());
        let name: RemoteName = "box".parse().unwrap();
        let said = |failure| {
            let error = remote.unreached(ClientError::Lost(failure));
            no_answer(&error, &name)
        };
        let login = said(Failure::connecting("SSH refused the login"));
        assert_eq!(
            login,
            "SSH refused the login; vsd-server was not asked, `ssh -o BatchMode=yes -- \
             unused.invalid true` shows what ssh says"
        );
        let missing = said(Failure::starting("no vsd-server"));
        assert!(missing.contains("vsd server install box"), "{missing}");
        let ended = said(Failure::running("it ended"));
        assert_eq!(ended, "vsd-server did not answer: it ended");
    }

    /// The handshake refuses a Store of another ID, so a report that calls it
    /// fine would send the person to the wrong place.
    #[test]
    fn a_store_the_profile_does_not_name_is_a_problem() {
        let listed = vsdeploy_domain::StoreId::generate();
        let remote = crate::testing::fixture_remote(listed);
        let problem = |name: &str, id| not_in_profile(&remote, &name.parse().unwrap(), id);
        assert_eq!(problem("main", listed), None);
        let other = vsdeploy_domain::StoreId::generate();
        let another = problem("main", other).unwrap();
        assert!(another.contains(&format!("is {other}")), "{another}");
        assert!(another.contains(&format!("names {listed}")), "{another}");
        let unlisted = problem("spare", other).unwrap();
        assert!(unlisted.contains("does not list it"), "{unlisted}");
    }

    #[test]
    fn a_copy_damaged_on_the_way_names_both_digests() {
        let remote = crate::testing::fixture_remote(vsdeploy_domain::StoreId::generate());
        let here = Digest::of(b"sent");
        assert_eq!(
            arrived_damaged(&remote, "00ff", &here),
            format!(
                "the copy of vsd-server on unused.invalid differs from the file sent (SHA-256 00ff \
                 there, {here} here); it was removed and nothing was installed, run the command again"
            )
        );
    }

    const UPLOADED: &str = "/home/admin/.cache/vsdeploy/vsd-server-1";

    fn unprepared() -> HostPreparation {
        HostPreparation {
            in_place: Vec::new(),
            commands: vec!["sudo prepare-example 'runtime'".to_owned()],
        }
    }

    fn prepared() -> HostPreparation {
        HostPreparation {
            in_place: vec!["example is ready for runtime".to_owned()],
            commands: Vec::new(),
        }
    }

    fn fresh() -> HostState {
        HostState {
            preparation: unprepared(),
            ..HostState::default()
        }
    }

    #[test]
    fn a_fresh_host_needs_every_step_and_the_sudo_rule_allows_only_the_server() {
        let remote = crate::testing::fixture_remote(vsdeploy_domain::StoreId::generate());
        let (commands, in_place) = steps(&remote, UPLOADED, "admin", &Digest::of(b"new"), fresh());
        assert_eq!(
            commands,
            [
                "sudo install -o root -g root -m 0755 '/home/admin/.cache/vsdeploy/vsd-server-1' '/usr/local/bin/vsd-server'",
                "printf '%s\\n' 'admin ALL=(runtime) NOPASSWD: /usr/local/bin/vsd-server' | sudo tee '/etc/sudoers.d/vsdeploy-admin-runtime-1f9b74c1.new' && sudo chmod 0440 '/etc/sudoers.d/vsdeploy-admin-runtime-1f9b74c1.new' && sudo visudo -cf '/etc/sudoers.d/vsdeploy-admin-runtime-1f9b74c1.new' && sudo mv '/etc/sudoers.d/vsdeploy-admin-runtime-1f9b74c1.new' '/etc/sudoers.d/vsdeploy-admin-runtime-1f9b74c1'",
                "sudo prepare-example 'runtime'",
            ]
        );
        assert!(in_place.is_empty(), "{in_place:?}");
    }

    /// An upgrade over a working install replaces only the binary: the sudo
    /// rule and the host preparation are not printed again.
    #[test]
    fn an_upgrade_prints_only_the_install_of_the_new_binary() {
        let remote = crate::testing::fixture_remote(vsdeploy_domain::StoreId::generate());
        let state = HostState {
            installed_sha256: Some(Digest::of(b"old").to_string()),
            installed_protected: true,
            sudo_rule: true,
            preparation: prepared(),
        };
        let (commands, in_place) = steps(&remote, UPLOADED, "admin", &Digest::of(b"new"), state);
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
                "example is ready for runtime",
            ]
        );
    }

    #[test]
    fn the_same_binary_installed_needs_no_command() {
        let remote = crate::testing::fixture_remote(vsdeploy_domain::StoreId::generate());
        let digest = Digest::of(b"same");
        let state = HostState {
            installed_sha256: Some(digest.to_string()),
            installed_protected: true,
            sudo_rule: true,
            preparation: prepared(),
        };
        let (commands, in_place) = steps(&remote, UPLOADED, "admin", &digest, state);
        assert!(commands.is_empty(), "{commands:?}");
        assert_eq!(in_place[0], "/usr/local/bin/vsd-server is this build");
    }

    /// A binary that is in place but that sudo does not let the login user
    /// run with any arguments (a rule for `--version` alone) needs the rule;
    /// the host preparation is asked on its own.
    #[test]
    fn a_server_that_does_not_launch_needs_the_sudo_rule_again() {
        let remote = crate::testing::fixture_remote(vsdeploy_domain::StoreId::generate());
        let digest = Digest::of(b"same");
        let state = HostState {
            installed_sha256: Some(digest.to_string()),
            installed_protected: true,
            sudo_rule: false,
            preparation: unprepared(),
        };
        let (commands, _) = steps(&remote, UPLOADED, "admin", &digest, state);
        assert_eq!(commands.len(), 2);
        assert!(commands[0].contains("sudo tee"), "{commands:?}");
        assert_eq!(commands[1], "sudo prepare-example 'runtime'");
    }

    /// The right bytes are not enough: a binary the runtime account could
    /// replace, or that others cannot execute, is installed again.
    #[test]
    fn the_same_binary_unprotected_is_installed_again() {
        let remote = crate::testing::fixture_remote(vsdeploy_domain::StoreId::generate());
        let digest = Digest::of(b"same");
        let state = HostState {
            installed_sha256: Some(digest.to_string()),
            installed_protected: false,
            sudo_rule: true,
            preparation: prepared(),
        };
        let (commands, _) = steps(&remote, UPLOADED, "admin", &digest, state);
        assert_eq!(commands.len(), 1);
        assert!(
            commands[0].starts_with("sudo install -o root"),
            "{commands:?}"
        );
        assert!(protected("0 755") && protected("0 555"));
        for stat in ["0 644", "1101 755", "0 775", "0 757", "0 750", "-", "0 x"] {
            assert!(!protected(stat), "{stat}");
        }
    }

    /// One host for [`upload_script`]: a home and a `server.binary`.
    struct Host {
        root: tempfile::TempDir,
        remote: Remote,
    }

    impl Host {
        fn new(access: &str) -> Self {
            let root = tempfile::tempdir().unwrap();
            let server = root.path().join("vsd server's");
            let profile = crate::testing::fixture_profile(vsdeploy_domain::StoreId::generate())
                .replace("/usr/local/bin/vsd-server", server.to_str().unwrap())
                .replace("mode = \"sudo\"\nruntime_user = \"runtime\"", access);
            Self {
                root,
                remote: Remote::parse(&profile).unwrap(),
            }
        }

        fn direct() -> Self {
            Self::new("mode = \"direct\"")
        }

        fn write(path: &std::path::Path, text: &str) {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::write(path, text).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        /// Upload `sent` as if it were `expected`.
        fn upload(&self, expected: &str, sent: &str) -> String {
            use std::io::Write as _;
            let digest = Digest::of(expected.as_bytes());
            let path = format!("{}/bin:/usr/bin:/bin", self.root.path().display());
            let mut shell = std::process::Command::new("sh")
                .args(["-c", &upload_script(&self.remote, &digest)])
                .env("HOME", self.root.path())
                .env("PATH", path)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let mut input = shell.stdin.take().unwrap();
            input.write_all(sent.as_bytes()).unwrap();
            drop(input);
            let output = shell.wait_with_output().unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap()
        }

        fn read<'a>(&self, sent: &str, allow_downgrade: bool, text: &'a str) -> Result<Answer<'a>> {
            let binary = ServerBinary::named("/opt/vsd-server".into());
            let digest = Digest::of(sent.as_bytes());
            answer(&self.remote, &binary, &digest, allow_downgrade, text)
        }

        fn cached(&self) -> Vec<String> {
            let cache = self.root.path().join(".cache/vsdeploy");
            let mut names: Vec<String> = std::fs::read_dir(cache)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    /// A stand-in for `vsd-server`: its `--version` and its `prepare`.
    fn server(version: &str, prepare: &str) -> String {
        format!(
            "#!/bin/sh\ncase $1 in --version) echo '{version}';; prepare) {prepare};; *) exit 2;; esac\n"
        )
    }

    const READY: &str =
        r#"echo '{"ready":{"in_place":["example is ready for runtime"],"commands":[]}}'"#;

    fn this_build() -> String {
        ServerBuild::current(VERSION).line()
    }

    #[test]
    fn an_upload_is_checked_then_kept_under_its_digest_and_reports_the_host() {
        let host = Host::direct();
        let sent = server(&this_build(), READY);
        let text = host.upload(&sent, &sent);
        let answer = host.read(&sent, false, &text).unwrap();
        let short = &Digest::of(sent.as_bytes()).to_string()[..12];
        let name = format!("vsd-server-{VERSION}-{short}");
        assert!(answer.uploaded.ends_with(&name), "{text}");
        assert_eq!(std::fs::read_to_string(answer.uploaded).unwrap(), sent);
        assert_eq!(host.cached(), [name]);
        assert_eq!(answer.installed, None);
        assert_eq!(answer.state.installed_sha256, None);
        assert!(!answer.state.installed_protected);
        assert_eq!(answer.state.preparation, prepared());

        // The same again, over an installed server.
        Host::write(host.remote.server().as_ref(), &server("0.8.0", "exit 2"));
        let text = host.upload(&sent, &sent);
        let answer = host.read(&sent, false, &text).unwrap();
        assert_eq!(answer.installed, ServerBuild::parse("0.8.0"));
        assert!(answer.state.installed_sha256.is_some());
        assert_eq!(host.cached().len(), 1);
    }

    /// A damaged copy is never run, never kept, and leaves the good one of an
    /// earlier upload alone.
    #[test]
    fn a_damaged_upload_is_removed_without_being_run() {
        let host = Host::direct();
        let sent = server(&this_build(), READY);
        host.upload(&sent, &sent);
        let good = host.cached();
        let ran = host.root.path().join("ran");
        let damaged = format!("#!/bin/sh\ntouch '{}'\n", ran.display());
        for damaged in [damaged.as_str(), &sent[..20], ""] {
            let text = host.upload(&sent, damaged);
            let error = host.read(&sent, false, &text).unwrap_err().to_string();
            assert!(error.contains("differs from the file sent"), "{error}");
            assert_eq!(host.cached(), good);
        }
        assert!(!ran.exists());
    }

    /// sudo as three hosts have it: a rule for any arguments, a rule for
    /// `--version` alone, and one that asks for a password.
    #[test]
    fn the_sudo_rule_counts_only_when_sudo_runs_the_server_with_any_arguments() {
        let sent = server(&this_build(), READY);
        for (version_runs, any_listed, expected) in [
            (true, true, true),
            (true, false, false),
            (false, true, false),
        ] {
            let host = Host::new("mode = \"sudo\"\nruntime_user = \"runtime\"");
            Host::write(host.remote.server().as_ref(), &server("0.8.0", "exit 2"));
            let bin = host.root.path().join("bin");
            std::fs::create_dir(&bin).unwrap();
            let sudo = format!(
                "#!/bin/sh\ncase \"$*\" in \"-n -l -u runtime -- \"*--vsdeploy-any-argument) {any_listed};; \
                 \"-n -u runtime -- \"*--version) shift 4; {version_runs} && \"$@\";; *) exit 9;; esac\n"
            );
            Host::write(&bin.join("sudo"), &sudo);
            let text = host.upload(&sent, &sent);
            let answer = host.read(&sent, false, &text).unwrap();
            assert_eq!(answer.state.sudo_rule, expected, "{text}");
            assert_eq!(answer.installed, ServerBuild::parse("0.8.0"), "{text}");
        }
    }

    /// Going back to an older server is refused unless it is asked for: it
    /// could not open the Stores the newer one updated.
    #[test]
    fn a_newer_installed_server_is_replaced_only_on_purpose() {
        let host = Host::direct();
        let newer = format!("9.0.0 protocol {}", vsdeploy_protocol::PROTOCOL + 1);
        Host::write(host.remote.server().as_ref(), &server(&newer, "exit 2"));
        let sent = server(&this_build(), READY);
        let text = host.upload(&sent, &sent);
        let error = host.read(&sent, false, &text).unwrap_err();
        assert!(matches!(error, WorkspaceError::Input(_)), "{error:?}");
        let error = error.to_string();
        for part in ["9.0.0", "nothing was installed", "--allow-downgrade"] {
            assert!(error.contains(part), "{error}");
        }
        let answer = host.read(&sent, true, &text).unwrap();
        assert_eq!(answer.installed, ServerBuild::parse(&newer));
    }

    /// An upload of another build may not know `prepare`: the person must
    /// learn of the build, not of an account.
    #[test]
    fn an_upload_that_cannot_say_what_the_host_needs_is_refused_with_its_words() {
        let host = Host::direct();
        for (version, prepare, expected) in [
            ("0.8.0", READY, "install vsd and"),
            (
                &this_build(),
                r#"echo '"no_account"'"#,
                "does not have the runtime account",
            ),
            (
                &this_build(),
                r#"echo '{"failed":{"reason":"the database is gone"}}'"#,
                "the database is gone; nothing",
            ),
            (
                &this_build(),
                "echo first; echo second >&2; exit 2",
                r"first\nsecond\nexit code 2",
            ),
        ] {
            let sent = server(version, prepare);
            let text = host.upload(&sent, &sent);
            let error = host.read(&sent, false, &text).unwrap_err();
            assert!(matches!(error, WorkspaceError::Input(_)), "{error:?}");
            let error = error.to_string();
            assert!(error.contains(expected), "{error}");
            assert!(error.contains("nothing was installed"), "{error}");
        }
        for text in ["", "one line"] {
            let error = host.read("", false, text).unwrap_err();
            assert!(matches!(error, WorkspaceError::Transport(_)), "{error:?}");
        }
    }

    /// What sudoers reads as syntax is escaped, and no other rule's file is
    /// replaced.
    #[test]
    fn a_sudo_rule_names_exactly_its_server_in_a_file_of_its_own() {
        let command = sudo_rule("DOM\\ann.b", "runtime", "/opt/a b,c:d=e#f/vsd-server");
        assert!(
            command
                .contains(r"'DOM\\ann.b ALL=(runtime) NOPASSWD: /opt/a\ b\,c\:d\=e\#f/vsd-server'"),
            "{command}"
        );
        assert!(
            command.contains("'/etc/sudoers.d/vsdeploy-DOM_ann_b-runtime-"),
            "{command}"
        );
        let file = |login, runtime, server| {
            let command = sudo_rule(login, runtime, server);
            command.rsplit(' ').next().unwrap().to_owned()
        };
        let files = std::collections::BTreeSet::from([
            file("ann", "vsd", "/opt/vsd-server"),
            file("bob", "vsd", "/opt/vsd-server"),
            file("ann", "vsd2", "/opt/vsd-server"),
            file("ann", "vsd", "/opt/2/vsd-server"),
            file("ann-vsd", "x", "/opt/vsd-server"),
            file("ann", "vsd-x", "/opt/vsd-server"),
        ]);
        assert_eq!(files.len(), 6, "{files:?}");
    }

    #[test]
    fn a_server_path_sudoers_reads_as_a_pattern_is_refused() {
        expressible_in_sudoers("/opt/a b,c:d=e#f/vsd-server").unwrap();
        for path in ["/opt/*/s", "/opt/a?", "/opt/[a]", "/opt/a\\b"] {
            let error = expressible_in_sudoers(path).unwrap_err().to_string();
            assert!(error.contains("choose another path"), "{error}");
        }
    }

    #[test]
    fn the_older_side_is_the_one_to_upgrade() {
        let remote: RemoteName = "prod".parse().unwrap();
        let build = |line| ServerBuild::parse(line).unwrap();
        let client = build("0.9.0 protocol 31");
        assert_eq!(
            align(&build("0.8.0"), &client, &remote),
            "`vsd server upgrade prod` installs this client's version"
        );
        assert_eq!(
            align(&build("0.10.0 protocol 32"), &client, &remote),
            "upgrade vsd on this machine to 0.10.0"
        );
    }

    /// The published JSON of `vsd server install`: its keys, and the order of
    /// the commands and of what is in place.
    #[test]
    fn an_installation_is_written_with_the_same_keys_and_order() {
        let remote = crate::testing::fixture_remote(vsdeploy_domain::StoreId::generate());
        let digest = Digest::of(b"same");
        let json = |state: HostState| {
            let (commands, in_place) = steps(&remote, UPLOADED, "admin", &digest, state);
            serde_json::to_string(&Installation {
                version: "0.9.0".to_owned(),
                protocol: 31,
                uploaded: UPLOADED.to_owned(),
                sha256: digest,
                installed_version: None,
                installed_protocol: None,
                commands,
                in_place,
            })
            .unwrap()
        };
        let head = format!(
            r#"{{"version":"0.9.0","protocol":31,"uploaded":"{UPLOADED}","sha256":"{digest}","installed_version":null,"installed_protocol":null,"#
        );
        assert_eq!(
            json(fresh()),
            format!(
                r#"{head}"commands":["sudo install -o root -g root -m 0755 '{UPLOADED}' '/usr/local/bin/vsd-server'","printf '%s\\n' 'admin ALL=(runtime) NOPASSWD: /usr/local/bin/vsd-server' | sudo tee '/etc/sudoers.d/vsdeploy-admin-runtime-1f9b74c1.new' && sudo chmod 0440 '/etc/sudoers.d/vsdeploy-admin-runtime-1f9b74c1.new' && sudo visudo -cf '/etc/sudoers.d/vsdeploy-admin-runtime-1f9b74c1.new' && sudo mv '/etc/sudoers.d/vsdeploy-admin-runtime-1f9b74c1.new' '/etc/sudoers.d/vsdeploy-admin-runtime-1f9b74c1'","sudo prepare-example 'runtime'"],"in_place":[]}}"#
            )
        );
        let ready = HostState {
            installed_sha256: Some(digest.to_string()),
            installed_protected: true,
            sudo_rule: true,
            preparation: prepared(),
        };
        assert_eq!(
            json(ready),
            format!(
                r#"{head}"commands":[],"in_place":["/usr/local/bin/vsd-server is this build","the sudo rule lets admin run it as runtime","example is ready for runtime"]}}"#
            )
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
        let (commands, _) = steps(
            &remote,
            "/srv/vsd/.cache/vsdeploy/vsd-server-1",
            "vsd",
            &Digest::of(b"new"),
            fresh(),
        );
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[1], "sudo prepare-example 'runtime'");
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
