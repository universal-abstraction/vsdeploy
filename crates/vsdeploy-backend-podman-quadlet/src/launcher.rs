//! The `user-manager` launcher (D5, B7): each operation's worker runs as a
//! transient unit of the runtime account's user manager, so it survives the
//! SSH session in every logind setting tried (A1, A1b), and stopping or losing
//! the unit stops every process of the worker. Needs linger and a running
//! user manager, which [`PodmanHost`] reports.
use crate::{
    native::{JOURNAL, QUADLET},
    runtime::run,
};
use std::path::{Path, PathBuf};
use vsdeploy_backend::{BackendError, Launcher, NativeCommand, Preparation, RuntimeAccount, Work};
use vsdeploy_domain::{
    OperationId, StoreId, StoreName,
    host::{FactName, Finding, HostFact},
};

/// How long the user manager gets to start or answer.
const SYSTEMD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Starts `vsd-server worker --store NAME OPERATION` as
/// `vsdeploy-STORE_ID-op-OPERATION.service`.
#[derive(Clone, Debug)]
pub struct UserManagerLauncher {
    binary: PathBuf,
    store: StoreId,
    store_name: StoreName,
    env: [(String, String); 2],
}
impl UserManagerLauncher {
    /// `binary` is the absolute path of the running `vsd-server`.
    pub fn new(
        account: &RuntimeAccount,
        binary: PathBuf,
        store: StoreId,
        store_name: StoreName,
    ) -> Self {
        Self {
            binary,
            store,
            store_name,
            env: user_manager_env(account),
        }
    }

    /// The unit of an operation's worker; it names only IDs (D14, D19).
    pub fn unit(&self, operation: OperationId) -> String {
        format!("vsdeploy-{}-op-{operation}.service", self.store)
    }

    fn command(&self, program: &str) -> NativeCommand {
        self.env
            .iter()
            .fold(NativeCommand::new(program), |command, (key, value)| {
                command.env(key, value)
            })
            .timeout(SYSTEMD_TIMEOUT)
    }
}

impl Launcher for UserManagerLauncher {
    fn launch(&self, operation: OperationId, work: &mut dyn Work) -> Result<(), BackendError> {
        let command = self
            .command("systemd-run")
            .args(["--user", "--quiet", "--collect", "--unit"])
            .arg(self.unit(operation))
            .args([
                // Started means the program runs, not only that it was forked.
                "--property=Type=exec",
                "--property=KillMode=control-group",
                "--property=TimeoutStopSec=30s",
                "--",
            ])
            .arg(self.binary.to_string_lossy())
            .args(["worker", "--store", self.store_name.as_str()])
            .arg(operation.to_string());
        let completed = work
            .run(&command)
            .map_err(|error| BackendError::failed(format!("systemd-run: {error}")))?;
        if !completed.success() {
            return Err(BackendError::failed("systemd-run"));
        }
        Ok(())
    }

    fn running(&self, operation: OperationId, work: &mut dyn Work) -> Result<bool, BackendError> {
        let command = self
            .command("systemctl")
            .args(["--user", "show", "--property=ActiveState", "--value"])
            .arg(self.unit(operation))
            .capture_output();
        let completed = work
            .run(&command)
            .map_err(|error| BackendError::failed(format!("systemctl show: {error}")))?;
        if !completed.success() {
            return Err(BackendError::failed("systemctl show"));
        }
        let state = String::from_utf8_lossy(&completed.output);
        // An unknown or collected unit reports `inactive`.
        Ok(!matches!(state.trim(), "inactive" | "failed"))
    }
}

/// The variables a command needs to reach the runtime account's user manager
/// and rootless Podman (D18).
pub(crate) fn user_manager_env(account: &RuntimeAccount) -> [(String, String); 2] {
    let runtime = format!("/run/user/{}", account.uid);
    [
        (
            "DBUS_SESSION_BUS_ADDRESS".into(),
            format!("unix:path={runtime}/bus"),
        ),
        ("XDG_RUNTIME_DIR".into(), runtime),
    ]
}

/// Where logind marks the accounts that have linger, by name.
const LINGER: &str = "/var/lib/systemd/linger";
/// The runtime directories of the running user managers, by user ID.
const RUNTIME: &str = "/run/user";

/// Linger and a running user manager, which rootless Podman, Quadlet and the
/// launcher need (D5): without them no operation is accepted.
fn accepts_operations_at(
    account: &RuntimeAccount,
    linger: &Path,
    runtime: &Path,
) -> Result<(), BackendError> {
    linger_at(account, linger)?;
    user_manager_at(account, runtime)
}

fn linger_at(account: &RuntimeAccount, linger: &Path) -> Result<(), BackendError> {
    if linger.join(&account.name).exists() {
        return Ok(());
    }
    Err(BackendError::refused(format!(
        "linger is not enabled for {name}; an administrator runs `loginctl enable-linger {name}`",
        name = account.name
    )))
}

fn user_manager_at(account: &RuntimeAccount, runtime: &Path) -> Result<(), BackendError> {
    let bus = runtime.join(account.uid.to_string()).join("bus");
    if bus.exists() {
        return Ok(());
    }
    Err(BackendError::refused(format!(
        "the user manager of {} is not running ({} is missing)",
        account.name,
        bus.display()
    )))
}

/// Linger of the runtime account: its user manager runs without a login (D5).
const LINGER_FACT: HostFact = HostFact::Backend(FactName::declared("linger"));
/// The runtime account's user manager runs.
const USER_MANAGER_FACT: HostFact = HostFact::Backend(FactName::declared("user_manager"));
/// Podman 5.2 or later.
const PODMAN_FACT: HostFact = HostFact::Backend(FactName::declared("podman"));
/// Podman's Quadlet generator, which turns the units vsd writes into services.
const QUADLET_FACT: HostFact = HostFact::Backend(FactName::declared("quadlet"));
/// `network-online.target`, which every service Quadlet generates waits for.
const NETWORK_FACT: HostFact = HostFact::Backend(FactName::declared("network"));
/// Persistent journal storage, which `vsd logs` reads.
const JOURNAL_FACT: HostFact = HostFact::Backend(FactName::declared("journal"));
/// Every Installation's network keeps the others out.
const ISOLATION_FACT: HostFact = HostFact::Backend(FactName::declared("isolation"));

/// What this backend needs of the host.
pub struct PodmanHost {
    account: RuntimeAccount,
}
impl PodmanHost {
    pub fn new(account: &RuntimeAccount) -> Self {
        Self {
            account: account.clone(),
        }
    }
}
impl vsdeploy_backend::Host for PodmanHost {
    fn findings(&self, work: &mut dyn Work) -> Vec<Finding> {
        let host = HostPaths {
            linger: Path::new(LINGER),
            runtime: Path::new(RUNTIME),
            journal: Path::new(JOURNAL),
            quadlet: Path::new(QUADLET),
        };
        host_findings_at(&self.account, &host, work)
    }
    fn accepts_operations(&self) -> Result<(), BackendError> {
        accepts_operations_at(&self.account, Path::new(LINGER), Path::new(RUNTIME))
    }
    fn preparation(&self) -> Preparation {
        preparation_at(&self.account, Path::new(LINGER))
    }
}

/// Linger is all an administrator sets up for this backend: the user manager
/// follows from it.
fn preparation_at(account: &RuntimeAccount, linger: &Path) -> Preparation {
    let name = &account.name;
    let mut preparation = Preparation::default();
    if linger_at(account, linger).is_ok() {
        preparation
            .in_place
            .push(format!("linger is enabled for {name}"));
    } else {
        preparation
            .commands
            .push(format!("sudo loginctl enable-linger {}", shell_word(name)));
    }
    preparation
}

/// `text` as one word of a POSIX shell, for a command a person runs.
fn shell_word(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Where the host keeps what the findings read.
struct HostPaths<'p> {
    linger: &'p Path,
    runtime: &'p Path,
    journal: &'p Path,
    quadlet: &'p Path,
}

fn quadlet_at(quadlet: &Path) -> Result<String, BackendError> {
    if quadlet.is_file() {
        return Ok(format!("{} makes the services", quadlet.display()));
    }
    Err(BackendError::refused(format!(
        "{} is missing, so no Plan can be prepared; Podman's package installs it",
        quadlet.display()
    )))
}

/// Whether the network counts as online: the units Quadlet generates wait up
/// to 90 s for it at every start, and nothing starts the target by itself.
fn network_online(work: &mut dyn Work) -> Result<String, BackendError> {
    let command = NativeCommand::new("systemctl")
        .args(["is-active", "network-online.target"])
        .timeout(SYSTEMD_TIMEOUT)
        .capture_output();
    let completed = run(work, &command, "systemctl is-active")?;
    if completed.success() {
        return Ok("network-online.target is active".to_owned());
    }
    Err(BackendError::refused(format!(
        "network-online.target is {}, so every start of a service first waits up to 90 s for it; \
         an administrator runs `systemctl add-wants multi-user.target network-online.target` and \
         `systemctl start network-online.target`",
        String::from_utf8_lossy(&completed.output).trim()
    )))
}

/// Whether an Installation of the account still has a network others reach.
fn isolated(podman: NativeCommand, work: &mut dyn Work) -> Result<String, BackendError> {
    let open = crate::networks::open(podman.timeout(SYSTEMD_TIMEOUT), work)?;
    if open.is_empty() {
        return Ok("no Installation reaches another's services by address".to_owned());
    }
    let open: Vec<String> = open.iter().map(ToString::to_string).collect();
    Err(BackendError::refused(format!(
        "the network of these Installations is from before 0.9.0 and lets others reach their \
         services by address; `vsd restart -i ID` closes it: {}",
        open.join(", ")
    )))
}

fn host_findings_at(
    account: &RuntimeAccount,
    host: &HostPaths<'_>,
    work: &mut dyn Work,
) -> Vec<Finding> {
    let HostPaths {
        linger,
        runtime,
        journal,
        quadlet,
    } = *host;
    let found = |fact, result: Result<String, BackendError>| match result {
        Ok(detail) => Finding::ok(fact, detail),
        Err(error) => Finding::problem(fact, error.to_string()),
    };
    let name = &account.name;
    let podman = user_manager_env(account)
        .into_iter()
        .fold(NativeCommand::new("podman"), |command, (key, value)| {
            command.env(key, value)
        });
    let version = crate::inspect::podman_version(podman.clone(), work);
    let isolation = version.is_ok().then(|| isolated(podman, work));
    let journal_found = if journal.is_dir() {
        Ok(format!("{} keeps the journal", journal.display()))
    } else {
        Err(BackendError::refused(format!(
            "no persistent journal, so `vsd logs` refuses; an administrator creates {} and \
             restarts systemd-journald",
            journal.display()
        )))
    };
    let mut findings = vec![
        found(
            LINGER_FACT,
            linger_at(account, linger).map(|()| format!("enabled for {name}")),
        ),
        found(
            USER_MANAGER_FACT,
            user_manager_at(account, runtime).map(|()| format!("runs for {name}")),
        ),
        found(
            PODMAN_FACT,
            version.map(|version| format!("Podman {version}")),
        ),
        found(QUADLET_FACT, quadlet_at(quadlet)),
        found(NETWORK_FACT, network_online(work)),
        found(JOURNAL_FACT, journal_found),
    ];
    findings.extend(isolation.map(|isolation| found(ISOLATION_FACT, isolation)));
    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsdeploy_backend::{Completed, RunError};

    struct Recorder {
        commands: Vec<NativeCommand>,
        answer: Vec<u8>,
        /// What `podman network ls` answers.
        networks: Vec<u8>,
        code: i32,
    }
    impl Recorder {
        fn answering(answer: &str, code: i32) -> Self {
            Self {
                commands: Vec::new(),
                answer: answer.into(),
                networks: b"[]".into(),
                code,
            }
        }
    }
    impl Work for Recorder {
        fn run(&mut self, command: &NativeCommand) -> Result<Completed, RunError> {
            self.commands.push(command.clone());
            let answer = if command
                .arguments()
                .starts_with(&["network".to_owned(), "ls".to_owned()])
            {
                self.networks.clone()
            } else {
                self.answer.clone()
            };
            let mut completed = Completed::new(Some(self.code), answer);
            if self.code != 0 {
                completed.log_tail = "lstat /run/user/1001: no such file or directory\n".into();
            }
            Ok(completed)
        }
        fn note(&mut self, _: &str) {}
        fn wait(&mut self, _: std::time::Duration) -> Result<(), RunError> {
            Ok(())
        }
        fn try_listen(&mut self, _: std::net::SocketAddr) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn account() -> RuntimeAccount {
        RuntimeAccount {
            name: "vsd".into(),
            uid: 1001,
            home: "/srv/vsd".into(),
        }
    }

    fn launcher() -> UserManagerLauncher {
        UserManagerLauncher::new(
            &account(),
            "/usr/local/bin/vsd-server".into(),
            StoreId::generate(),
            StoreName::new("main").unwrap(),
        )
    }

    #[test]
    fn a_worker_runs_as_a_transient_unit_named_by_ids() {
        let launcher = launcher();
        let operation = OperationId::generate();
        let mut work = Recorder::answering("", 0);
        launcher.launch(operation, &mut work).unwrap();
        let command = &work.commands[0];
        assert_eq!(command.program(), "systemd-run");
        let unit = launcher.unit(operation);
        assert!(
            unit.starts_with("vsdeploy-") && unit.ends_with(&format!("-op-{operation}.service"))
        );
        let words = command.arguments();
        let tail = &words[words.len() - 5..];
        assert_eq!(
            tail,
            [
                "/usr/local/bin/vsd-server",
                "worker",
                "--store",
                "main",
                &operation.to_string()
            ]
        );
        assert!(words.contains(&unit));
        assert!(
            words.iter().any(|word| word == "--property=Type=exec"),
            "a worker that cannot be executed is a failed launch"
        );
        assert!(
            command
                .environment()
                .contains(&("XDG_RUNTIME_DIR".into(), "/run/user/1001".into()))
        );
    }

    #[test]
    fn only_an_inactive_or_failed_unit_is_not_running() {
        let launcher = launcher();
        for (state, running) in [
            ("active\n", true),
            ("activating\n", true),
            ("deactivating\n", true),
            ("inactive\n", false),
            ("failed\n", false),
        ] {
            let mut work = Recorder::answering(state, 0);
            assert_eq!(
                launcher
                    .running(OperationId::generate(), &mut work)
                    .unwrap(),
                running,
                "{state}"
            );
        }
    }

    #[test]
    fn the_host_needs_linger_and_a_user_bus() {
        let root = tempfile::tempdir().unwrap();
        let (linger, runtime) = (root.path().join("linger"), root.path().join("run"));
        std::fs::create_dir_all(&linger).unwrap();
        std::fs::create_dir_all(runtime.join("1001")).unwrap();
        let error = accepts_operations_at(&account(), &linger, &runtime).unwrap_err();
        assert!(
            error.to_string().contains("loginctl enable-linger vsd"),
            "{error}"
        );
        std::fs::write(linger.join("vsd"), "").unwrap();
        let error = accepts_operations_at(&account(), &linger, &runtime).unwrap_err();
        assert!(error.to_string().contains("user manager"), "{error}");
        std::fs::write(runtime.join("1001/bus"), "").unwrap();
        assert!(accepts_operations_at(&account(), &linger, &runtime).is_ok());
    }

    #[test]
    fn an_administrator_enables_linger_once() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            preparation_at(&account(), root.path()),
            Preparation {
                in_place: Vec::new(),
                commands: vec!["sudo loginctl enable-linger 'vsd'".to_owned()],
            }
        );
        std::fs::write(root.path().join("vsd"), "").unwrap();
        assert_eq!(
            preparation_at(&account(), root.path()),
            Preparation {
                in_place: vec!["linger is enabled for vsd".to_owned()],
                commands: Vec::new(),
            }
        );
    }

    #[test]
    fn a_printed_command_quotes_the_account() {
        assert_eq!(shell_word("vsd"), "'vsd'");
        assert_eq!(shell_word("o'neil; id"), r"'o'\''neil; id'");
    }

    /// The published JSON and the printed names of this backend's facts.
    #[test]
    fn a_finding_is_written_with_the_name_of_its_fact() {
        for (fact, written, shown) in [
            (LINGER_FACT, "linger", "linger"),
            (USER_MANAGER_FACT, "user_manager", "user manager"),
            (PODMAN_FACT, "podman", "podman"),
            (QUADLET_FACT, "quadlet", "quadlet"),
            (NETWORK_FACT, "network", "network"),
            (JOURNAL_FACT, "journal", "journal"),
            (ISOLATION_FACT, "isolation", "isolation"),
        ] {
            assert_eq!(fact.name(), shown);
            let finding = Finding::ok(fact, "runs for vsd");
            assert_eq!(
                serde_json::to_string(&finding).unwrap(),
                format!(r#"{{"fact":"{written}","ok":true,"detail":"runs for vsd"}}"#)
            );
        }
    }

    /// `vsd doctor`'s facts of this backend: each one found or not, with
    /// what to do; Podman asked through the runtime account's user manager.
    #[test]
    fn doctor_reads_linger_the_user_manager_podman_and_the_journal() {
        let root = tempfile::tempdir().unwrap();
        let (linger, runtime) = (root.path().join("linger"), root.path().join("run"));
        let (journal, quadlet) = (root.path().join("journal"), root.path().join("quadlet"));
        let host = HostPaths {
            linger: &linger,
            runtime: &runtime,
            journal: &journal,
            quadlet: &quadlet,
        };
        std::fs::create_dir_all(&linger).unwrap();
        std::fs::create_dir_all(runtime.join("1001")).unwrap();
        let mut old = Recorder::answering("5.1.2\n", 0);
        let found = host_findings_at(&account(), &host, &mut old);
        let facts: Vec<HostFact> = found.iter().map(|finding| finding.fact.clone()).collect();
        assert_eq!(
            facts,
            [
                LINGER_FACT,
                USER_MANAGER_FACT,
                PODMAN_FACT,
                QUADLET_FACT,
                NETWORK_FACT,
                JOURNAL_FACT
            ]
        );
        let missing = found.iter().filter(|finding| !finding.ok).count();
        assert_eq!(missing, 5, "all but the network: {found:?}");
        assert!(
            found[2]
                .detail
                .as_str()
                .contains("Podman 5.2 or later is needed")
        );
        assert!(
            found[5]
                .detail
                .as_str()
                .contains("restarts systemd-journald")
        );
        let podman = &old.commands[0];
        assert!(
            podman
                .environment()
                .iter()
                .any(|(key, _)| key == "XDG_RUNTIME_DIR")
        );
        std::fs::write(linger.join("vsd"), "").unwrap();
        std::fs::write(runtime.join("1001/bus"), "").unwrap();
        std::fs::create_dir_all(&journal).unwrap();
        std::fs::write(&quadlet, "").unwrap();
        let mut current = Recorder::answering("5.4.2\n", 0);
        let found = host_findings_at(&account(), &host, &mut current);
        assert!(found.iter().all(|finding| finding.ok), "{found:?}");
        assert_eq!(found[2].detail.as_str(), "Podman 5.4.2");
    }

    /// An Installation whose network is from before 0.9.0 is named with what
    /// closes it.
    #[test]
    fn doctor_names_the_installations_others_reach() {
        let mut work = Recorder::answering("", 0);
        assert!(isolated(NativeCommand::new("podman"), &mut work).is_ok());
        let (old, new) = (StoreId::generate(), StoreId::generate());
        work.networks = format!(
            r#"[{{"name":"a","labels":{{"io.vsdeploy.installation":"{old}"}}}},{{"name":"b","labels":{{"io.vsdeploy.installation":"{new}"}},"options":{{"isolate":"strict"}}}}]"#
        )
        .into();
        let error = isolated(NativeCommand::new("podman"), &mut work).unwrap_err();
        let error = error.to_string();
        assert!(error.ends_with(&format!("closes it: {old}")), "{error}");
    }

    /// Podman cannot answer without the account's runtime directory: that is
    /// the reason to show, not a version nobody read.
    #[test]
    fn doctor_says_why_podman_did_not_answer_and_that_the_network_is_not_up() {
        let nowhere = Path::new("/nonexistent");
        let host = HostPaths {
            linger: nowhere,
            runtime: nowhere,
            journal: nowhere,
            quadlet: nowhere,
        };
        let mut broken = Recorder::answering("inactive\n", 1);
        let found = host_findings_at(&account(), &host, &mut broken);
        assert_eq!(
            found[2].detail.as_str(),
            "podman version failed: lstat /run/user/1001: no such file or directory"
        );
        let network = found[4].detail.as_str();
        assert!(
            network.starts_with("network-online.target is inactive"),
            "{network}"
        );
    }
}
