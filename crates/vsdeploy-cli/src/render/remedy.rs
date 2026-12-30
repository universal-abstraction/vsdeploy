//! The commands and options behind what a rule says a person can do: the core
//! names the way on ([`Remedy`]), this turns it into words of `vsd`.
use super::advice::scope;
use crate::address::shell;
use vsdeploy_domain::{
    ConfigName, InstallationName, LogicalName, NetworkName, OperationId, ReleaseSequence, Remedy,
    RevisionNumber, settings::HostBinding,
};
use vsdeploy_protocol::OperationView;
use vsdeploy_workspace::target::{InstallationOn, Target, project_part};

/// Where the commands act: " -i box/main/app/web", or each part as far as
/// the error knows it.
pub(super) struct Place {
    store: String,
    installation: String,
    /// The same for a command that takes the Installation as its argument.
    argument: String,
    /// The Installation by its whole address, for the command as it was typed.
    address: Option<InstallationOn>,
}
impl Place {
    pub(super) fn new(target: Option<&Target>, installation: Option<&InstallationName>) -> Self {
        let store = target.map_or_else(String::new, |target| format!(" -t {target}"));
        let on = installation.map_or_else(String::new, |name| format!(" -i {name}"));
        let argument = installation.map_or_else(String::new, |name| format!(" {name}"));
        Self {
            argument: format!("{argument}{store}"),
            installation: format!("{store}{on}"),
            store,
            address: None,
        }
    }

    /// The command a person typed with `option`, which allows what was refused;
    /// the option alone where the command or its place is not known.
    fn allowing(&self, option: &str, why: &str) -> String {
        let typed = &crate::output::presentation().typed;
        self.address
            .as_ref()
            .and_then(|on| typed.allowing(option, on))
            .unwrap_or_else(|| format!("{option}, {why}"))
    }

    /// Where `operation` acts.
    pub(super) fn of(target: &Target, operation: &OperationView) -> Self {
        InstallationOn::of(operation, target)
            .map_or_else(|| Self::new(Some(target), None), Self::at)
    }

    pub(super) fn at(on: InstallationOn) -> Self {
        let place = Self::new(Some(&on.target), None);
        Self {
            installation: format!(" {}", scope(&on)),
            argument: match on.project {
                Some(_) => format!(" {}", shell(&on)),
                None => format!(" {}{}", on.name, place.store),
            },
            address: Some(on),
            ..place
        }
    }
}

type Lines = Vec<(&'static str, String)>;

fn one(remedy: impl Into<String>) -> Lines {
    vec![("try", remedy.into())]
}
fn two(remedy: impl Into<String>, other: impl Into<String>) -> Lines {
    vec![("try", remedy.into()), ("or", other.into())]
}

/// The refused command again, with the option that allows it.
fn allow(place: &Place, option: &str, why: &str) -> Lines {
    vec![("allow it", place.allowing(option, why))]
}

fn wait_for(operation: OperationId, store: &str) -> Lines {
    vec![
        (
            "wait",
            format!("vsd operation show {operation} --wait{store}"),
        ),
        ("or", format!("vsd operation cancel {operation}{store}")),
    ]
}

fn settle(revision: RevisionNumber, on: &str) -> Lines {
    two(
        format!(
            "vsd deploy --revision {}{on}, which starts it",
            revision.get()
        ),
        format!("vsd revision rm {}{on}, which drops it", revision.get()),
    )
}

/// The port is kept by a version of another Installation that does not run.
fn drop_prepared(project: &str, installation: &InstallationName, store: &str) -> Lines {
    let of = shell(format!("{project}/{installation}"));
    two(
        "another host port: --port SERVICE.PORT=HOST",
        format!("vsd prepare --drop -i {of}{store}, which drops that version"),
    )
}

fn choose_settings(argument: &str, place: &Place) -> Lines {
    two(
        format!(
            "vsd installation export{argument} --file FILE, which writes the server's into the file"
        ),
        overwrite(place),
    )
}

fn overwrite(place: &Place) -> String {
    place.allowing("--overwrite", "which sends the values of the file anyway")
}

/// The `try` and `or` lines of `remedy`.
pub(super) fn lines(remedy: &Remedy, place: &Place) -> Lines {
    let Place {
        store,
        installation: on,
        argument,
        ..
    } = place;
    match remedy {
        Remedy::CreateNetwork(network) => create_network(network, store),
        Remedy::DisconnectMembers => disconnect(store),
        Remedy::AnswerNetworks(networks) => answer(networks),
        Remedy::DeclareNetwork(network) => one(format!(
            "a new network starts in deploy/project.toml (`networks = [\"{network}\"]` of a \
             service), then vsd release publish and vsd deploy with the new Release"
        )),
        Remedy::MovePort {
            service,
            port,
            host,
        } => move_port((service, port), *host),
        Remedy::DropPrepared {
            project,
            id,
            installation,
        } => drop_prepared(&project_part(project, *id), installation, store),
        Remedy::ChooseAlias => one(
            "--alias SERVICE.NETWORK=NAME, for another name (in a settings file: \
             `NETWORK = [\"NAME\"]` under [aliases.SERVICE])",
        ),
        Remedy::ChooseSettings => choose_settings(argument, place),
        Remedy::SendNewestFile => two("deploy the newest commit", overwrite(place)),
        Remedy::FetchHistory => two(
            "git fetch --unshallow, for the whole history (`fetch-depth: 0` of actions/checkout)",
            overwrite(place),
        ),
        Remedy::SettleRevision(revision) => settle(*revision, on),
        Remedy::AllowRolledBack => two(
            "a Release with the fix",
            place.allowing("--allow-rolled-back", "which takes that code again"),
        ),
        Remedy::PushForRelease(release) => push_for_release(*release),
        Remedy::AllowDowngrade => allow(place, "--allow-downgrade", "to go back to its code"),
        Remedy::AllowRestart(service) => {
            allow(place, &format!("--restart {service}"), "which allows it")
        }
        Remedy::Restart => restart(on),
        Remedy::StartOrRunOnce(service) => start_or_run(service, place),
        Remedy::AddConfig(config) => add_config(config, on),
        Remedy::PullFirst => {
            one("this command again, which compares the files here with what is installed now")
        }
        Remedy::WaitFor(operation) => wait_for(*operation, store),
        Remedy::LookAtWhatRuns => one(format!("vsd status{on}, which says what runs")),
        Remedy::CreateInstallation(name) => one(format!("vsd installation create {name}{store}")),
        Remedy::PublishRelease => one(format!("vsd release publish{store}")),
        Remedy::PushConfig => one(format!("vsd deploy{on}")),
        Remedy::Prepare => one(format!("vsd prepare{on}")),
    }
}

fn disconnect(store: &str) -> Lines {
    two(
        format!("vsd installation set NAME --network NETWORK=false{store}, for each of them"),
        format!("vsd installation rm NAME{store}"),
    )
}

fn start_or_run(service: &LogicalName, place: &Place) -> Lines {
    let (on, argument) = (&place.installation, &place.argument);
    two(
        format!("vsd start{argument}"),
        format!("vsd run{on} {service} COMMAND, which gives it a container of its own"),
    )
}

fn create_network(network: &NetworkName, store: &str) -> Lines {
    one(format!("vsd network create {network}{store}"))
}

fn push_for_release(release: ReleaseSequence) -> Lines {
    two(
        format!("--release {}, which keeps the code", release.get()),
        "--allow-rolled-back, which takes the code that was left again",
    )
}

fn restart(on: &str) -> Lines {
    one(format!(
        "vsd restart{on}, which stops every service and puts back what vsd installed, then this \
         command again"
    ))
}

fn add_config(config: &ConfigName, on: &str) -> Lines {
    two(
        format!(
            "vsd config edit {config}{on}, which starts it from its example, then this command again"
        ),
        format!(
            "in CI, which has no such file: vsd deploy --release N{on} once from the directory that \
             has it, with N from `vsd release list`"
        ),
    )
}

fn move_port((service, port): (&LogicalName, &LogicalName), host: HostBinding) -> Lines {
    two(
        format!("--port SERVICE.PORT={host}, which publishes another one there"),
        format!(
            "--port {service}.{port}=false, which closes it (in a settings file: `{port} = \
             false` under [ports.{service}])"
        ),
    )
}

/// Each network of the Release with its option.
fn answer(networks: &[LogicalName]) -> Lines {
    let options = |value: &str| {
        let options: Vec<String> = networks
            .iter()
            .map(|network| format!("--network {network}={value}"))
            .collect();
        options.join(" ")
    };
    let first = networks.first().map_or("NAME", LogicalName::as_str);
    two(
        format!(
            "{}, with the network of the server it is (in a settings file: \
             `{first} = \"NETWORK\"` under [networks])",
            options("NETWORK")
        ),
        format!("{}, to stay out of it", options("false")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsdeploy_domain::ProjectId;

    /// A command says where it acts as far as the error knows it.
    #[test]
    fn a_remedy_is_a_command_for_the_place_of_the_error() {
        let target = "box/main".parse().unwrap();
        let name = "web".parse().unwrap();
        let web = Place::new(Some(&target), Some(&name));
        assert_eq!(
            lines(&Remedy::PushConfig, &web),
            one("vsd deploy -t box/main -i web")
        );
        assert_eq!(
            lines(&Remedy::ChooseSettings, &web)[0].1,
            "vsd installation export web -t box/main --file FILE, which writes the server's into the file"
        );
        assert_eq!(
            lines(&Remedy::CreateNetwork("edge".parse().unwrap()), &web),
            one("vsd network create edge -t box/main")
        );
        // The Installation is in the operation: only the Store is to be named.
        let id = crate::render::fixed_id::<OperationId>(63);
        assert_eq!(
            lines(&Remedy::WaitFor(id), &web),
            [
                (
                    "wait",
                    format!("vsd operation show {id} --wait -t box/main")
                ),
                ("or", format!("vsd operation cancel {id} -t box/main")),
            ]
        );
        assert_eq!(
            lines(&Remedy::PushConfig, &Place::new(None, None)),
            one("vsd deploy")
        );
        let kept = Remedy::DropPrepared {
            project: "app".parse().unwrap(),
            id: ProjectId::generate(),
            installation: "staging".parse().unwrap(),
        };
        assert_eq!(
            lines(&kept, &web)[1].1,
            "vsd prepare --drop -i app/staging -t box/main, which drops that version"
        );
        // A name with a `/` is no part of an address.
        let id = ProjectId::generate();
        let kept = Remedy::DropPrepared {
            project: "team/app".parse().unwrap(),
            id,
            installation: "staging".parse().unwrap(),
        };
        assert_eq!(
            lines(&kept, &web)[1].1,
            format!("vsd prepare --drop -i {id}/staging -t box/main, which drops that version")
        );
        let names = ["edge", "mon"].map(|name| name.parse().unwrap());
        let answers = lines(&Remedy::AnswerNetworks(names.into()), &web);
        assert_eq!(
            answers[1].1,
            "--network edge=false --network mon=false, to stay out of it"
        );
    }
}
