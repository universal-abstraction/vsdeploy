//! The installation config at the command line: what `installation create`
//! asks, `installation edit`, `set` and `export`, and the settings file of
//! `deploy`. The values are the server's; a change is a new Revision that
//! is deployed at once.
use super::deploy::{Making, consent, named};
use crate::{
    confirm::{self, Weight},
    error::{CliError, Result},
    options::host_binding,
    run::{Action, Stage},
};
use std::path::{Path, PathBuf};
use vsdeploy_domain::{
    InstallationName, LogicalName, NetworkName, ReleaseId,
    installation::RunIntent,
    operation::{OperationKind, OperationResult, OperationState},
    settings::{Connection, DeclaredSettings, Setting, SettingKey, SettingsChange, SettingsInput},
};
use vsdeploy_protocol::{InstallationDetail, NetworkDetail, PlanView, SettingsView};
use vsdeploy_workspace::{
    WorkspaceError,
    deploy::{self, DeployView, NextRevision, PromoteOptions, Then},
    networks,
    references::BoundInstallation,
    settings::{self, Draft, text},
};

/// The settings file of `create`: the one named, which must be there, or
/// the Project's own for this name.
pub(super) fn file_of_new(
    stage: &Stage<'_>,
    name: &InstallationName,
    given: Option<&Path>,
) -> Result<Option<(PathBuf, SettingsChange)>> {
    let own = settings::file_of(stage.site.copy()?.root(), name);
    let path = given.map_or(own, Path::to_path_buf);
    match (settings::read(&path)?, given) {
        (Some(values), _) => Ok(Some((path, values))),
        (None, None) => Ok(None),
        (None, Some(path)) => Err(missing(path)),
    }
}

fn missing(path: &Path) -> CliError {
    CliError::Usage(format!("{} does not exist", path.display()))
}

/// What `deploy` says about settings: its file and its options.
pub(super) fn input(
    file: Option<&Path>,
    overwrite: bool,
    change: SettingsChange,
    view: &SettingsView,
) -> Result<SettingsInput> {
    let file = match file {
        None => None,
        Some(path) => {
            let values = settings::read(path)?.ok_or_else(|| missing(path))?;
            let delivered = view.delivered.as_ref();
            Some(settings::delivery(path, values, delivered, overwrite))
        }
    };
    Ok(SettingsInput {
        change,
        file,
        seen: None,
    })
}

/// Ask for every value of a new Installation that nothing says yet.
pub(super) async fn ask(
    stage: &mut Stage<'_>,
    view: &SettingsView,
    given: &SettingsChange,
) -> Result<SettingsChange> {
    let declared = &view.declared;
    let mut answers = Vec::new();
    for (service, ports) in &declared.ports {
        for (port, inside) in ports {
            let key = SettingKey::Port {
                service: service.clone(),
                port: port.clone(),
            };
            if given.get(&key).is_some() {
                continue;
            }
            let prompt = format!(
                "Port {service}.{port} ({inside} in the container): publish it on the server at \
                 port or ADDRESS:PORT (Enter: not at all):"
            );
            let host = until_valid(&prompt, |answer| match answer {
                "" | "false" => Ok(None),
                answer => host_binding(answer).map(Some),
            });
            answers.push(Setting::Port {
                service: service.clone(),
                port: port.clone(),
                host: host.await?,
            });
        }
    }
    answers.extend(ask_networks(stage, declared, given).await?);
    Ok(answers.into_iter().collect())
}

/// Before a Revision of `release`: ask which networks of the server the ones
/// are that no option and no earlier answer names, if a person can be asked.
/// Without an answer the server refuses the Revision.
pub(super) async fn ask_new_networks(
    stage: &mut Stage<'_>,
    installation: &BoundInstallation,
    release: ReleaseId,
    change: &mut SettingsChange,
) -> Result<()> {
    if !confirm::terminal() {
        return Ok(());
    }
    let (declared, mut known) =
        settings::for_release(&mut stage.link, installation.id, release).await?;
    known.extend(change.iter().cloned());
    let answers = ask_networks(stage, &declared, &known).await?;
    change.extend(answers);
    Ok(())
}

/// Ask for every declared network `given` does not answer, and for other
/// names where another Installation has the Project's there.
async fn ask_networks(
    stage: &mut Stage<'_>,
    declared: &DeclaredSettings,
    given: &SettingsChange,
) -> Result<Vec<Setting>> {
    let mut answers = Vec::new();
    let mut existing = None;
    for network in declared.network_names() {
        if given.get(&SettingKey::Network(network.clone())).is_some() {
            continue;
        }
        let names = match &existing {
            Some(names) => names,
            None => existing.insert(settings::networks(&mut stage.link).await?),
        };
        let connection = ask_network(network, names).await?;
        if let Connection::Network(target) = &connection {
            let detail = networks::show(&mut stage.link, target.clone()).await?;
            answers.extend(ask_aliases(network, declared, given, &detail).await?);
        }
        answers.push(Setting::Network {
            network: network.clone(),
            connection,
        });
    }
    Ok(answers)
}

/// Two services by one name on one network would share the traffic: the
/// server refuses that, so the second one gets a name of its own here.
async fn ask_aliases(
    network: &LogicalName,
    declared: &DeclaredSettings,
    given: &SettingsChange,
    there: &NetworkDetail,
) -> Result<Vec<Setting>> {
    let mut answers = Vec::new();
    for (service, networks) in &declared.networks {
        let key = SettingKey::Aliases {
            service: service.clone(),
            network: network.clone(),
        };
        let (Some(names), None) = (networks.get(network), given.get(&key)) else {
            continue;
        };
        let taken = names.iter().find_map(|name| {
            let mut members = there.members.iter();
            let member = members.find(|member| member.aliases.contains(name))?;
            Some((name, member))
        });
        let Some((name, member)) = taken else {
            continue;
        };
        let prompt = format!(
            "On {} the name {name} is Installation {}'s: what is {service} called there (for \
             example {name}-2)?",
            there.summary.name, member.installation_name
        );
        let own = until_valid(&prompt, |answer| {
            LogicalName::new(answer).map_err(|error| error.to_string())
        });
        answers.push(Setting::Aliases {
            service: service.clone(),
            network: network.clone(),
            names: Some([own.await?].into()),
        });
    }
    Ok(answers)
}

async fn ask_network(network: &LogicalName, existing: &[NetworkName]) -> Result<Connection> {
    let names: Vec<&str> = existing.iter().map(NetworkName::as_str).collect();
    let same = existing
        .iter()
        .find(|name| name.as_str() == network.as_str());
    let has = if names.is_empty() {
        "the server has none yet, `vsd network create NAME` makes one".to_owned()
    } else {
        format!("the server has {}", names.join(", "))
    };
    let enter = if same.is_some() {
        format!("Enter: {network}; false: none")
    } else {
        "Enter: none".to_owned()
    };
    let prompt = format!("Network {network}: which network of the server is it? {has} ({enter}):");
    let connection = until_valid(&prompt, |answer| match answer {
        "" => Ok(same.map_or(Connection::Out, |name| Connection::Network(name.clone()))),
        "false" => Ok(Connection::Out),
        answer => existing
            .iter()
            .find(|name| name.as_str() == answer)
            .map(|name| Connection::Network(name.clone()))
            .ok_or_else(|| format!("no network {answer}: {has}")),
    });
    connection.await
}

async fn until_valid<T>(
    prompt: &str,
    read: impl Fn(&str) -> std::result::Result<T, String>,
) -> Result<T> {
    loop {
        match read(&confirm::line(prompt).await?) {
            Ok(value) => return Ok(value),
            Err(reason) => eprintln!("{reason}"),
        }
    }
}

/// A path as a person would type it here.
pub(super) fn typed(path: &Path) -> std::path::Display<'_> {
    let here = std::env::current_dir().ok();
    let inside = here.and_then(|here| path.strip_prefix(here).ok());
    inside.unwrap_or(path).display()
}

/// One line per value, for a person.
pub(super) fn show(values: &SettingsChange) {
    for setting in values.iter() {
        eprintln!("  {}: {}", setting.key(), setting.value());
    }
}

/// How `installation set` and `edit` go on.
pub(super) struct Changing {
    pub(super) command: &'static str,
    pub(super) no_deploy: bool,
    pub(super) restart: Vec<LogicalName>,
    pub(super) yes: bool,
}

/// Change the values: a new Revision, deployed at once where something
/// runs. Where nothing runs, it waits for the next deploy: a change of a
/// port starts nothing.
pub(super) async fn change(
    stage: &mut Stage<'_>,
    installation: &BoundInstallation,
    detail: &InstallationDetail,
    input: SettingsInput,
    how: &Changing,
) -> Result<DeployView> {
    let summary = &detail.summary;
    let runs = summary.active.is_some() && summary.run_intent == RunIntent::Started;
    let then = if runs && !how.no_deploy {
        Then::DeployChange
    } else {
        Then::Keep
    };
    let action = Action {
        command: how.command,
        weight: match then {
            Then::Deploy | Then::DeployChange => Weight::Runs,
            Then::Keep => Weight::Changes,
        },
        installation: Some(installation),
        object: None,
        yes: how.yes,
    };
    eprintln!("{}", stage.acting(&action));
    let asking = stage.asking(&action);
    match then {
        // The question comes with the table of the Plan.
        Then::Deploy | Then::DeployChange => asking.possible()?,
        Then::Keep => {
            difference(&detail.settings, &input.change);
            asking.ask().await?;
        }
    }
    let context = stage.context(Some(installation));
    stage.link.record(context);
    let copy = stage.copy(installation)?;
    let (format, on) = (stage.format(), stage.on(installation));
    let consent = async |plan: &PlanView| consent(&asking, format, &on, Making::Change, plan).await;
    let next = NextRevision {
        release: None,
        settings: input,
        then,
        options: PromoteOptions {
            restart: named(how.restart.clone()),
            ..PromoteOptions::default()
        },
    };
    let link = &mut stage.link;
    let on = (installation, Some(&copy));
    let view = deploy::configure(link, on, next, consent).await?;
    changed(stage, installation, &view).await;
    file_left_behind(stage, installation).await;
    if then == Then::Keep && made_a_revision(&view) {
        eprintln!("Not deployed yet: `vsd deploy` does it");
    }
    Ok(view)
}

fn made_a_revision(view: &DeployView) -> bool {
    view.steps.iter().any(|step| {
        matches!(&step.operation.state, OperationState::Succeeded {
            result: OperationResult::Configured(done),
        } if done.revision.is_some())
    })
}

/// Each value before and after, where no table will say it.
fn difference(view: &SettingsView, change: &SettingsChange) {
    let now = text::complete(view);
    for setting in change.iter() {
        let before = now
            .get(&setting.key())
            .map_or_else(|| "not answered".to_owned(), Setting::value);
        eprintln!("  {}: {before} → {}", setting.key(), setting.value());
    }
}

/// After a change: what a file did not bring, and the copy for a lost
/// server. The change stands whatever this machine could write.
pub(super) async fn changed(
    stage: &mut Stage<'_>,
    installation: &BoundInstallation,
    view: &DeployView,
) {
    for step in &view.steps {
        if let OperationState::Succeeded {
            result: OperationResult::Configured(done),
        } = &step.operation.state
        {
            for setting in &done.kept {
                eprintln!(
                    "vsd: {} stays as the server has it: a command or a rollback changed it \
                     there since the file brought {}. --overwrite sends the file's value again, \
                     `vsd installation export` writes the server's into the file",
                    setting.key(),
                    setting.value()
                );
            }
        }
    }
    keep_copy(stage, installation.id).await;
}

pub(super) async fn keep_copy(stage: &mut Stage<'_>, id: vsdeploy_domain::InstallationId) {
    let Some(work) = &stage.site.work else {
        return;
    };
    match settings::keep_copy(&mut stage.link, work.copy.root(), id).await {
        Ok(None) => {}
        Ok(Some(path)) => eprintln!(
            "A copy of the values is kept in {}, in case the server is lost",
            typed(&path)
        ),
        Err(error) => eprintln!("vsd: cannot keep a copy of the values here: {error}"),
    }
}

/// `installation edit`: the values as a text in the person's editor, until
/// it can be used.
pub(super) async fn edit(
    stage: &mut Stage<'_>,
    installation: &BoundInstallation,
    how: &Changing,
) -> Result<Option<DeployView>> {
    let before = settings::of(&mut stage.link, installation.id).await?;
    let networks = settings::networks(&mut stage.link).await?;
    let on = stage.on(installation);
    let text = text::editable(&on, &before.settings, &networks);
    let draft = Draft::new(stage.site.copy()?.root(), &text)?;
    let values = text::complete(&before.settings);
    loop {
        super::config::run_editor(draft.path()).await?;
        let edited = match draft.read() {
            Ok(edited) => edited,
            Err(reason) => {
                again(CliError::Usage(reason)).await?;
                continue;
            }
        };
        let (changes, gone) = text::edited(&values, &edited);
        for setting in gone {
            eprintln!(
                "vsd: {} has no line any more and stays {}; write false to take it away",
                setting.key(),
                setting.value()
            );
        }
        if changes.is_empty() {
            return Ok(None);
        }
        let input = SettingsInput {
            change: changes,
            file: None,
            seen: Some(values.clone()),
        };
        let now = settings::of(&mut stage.link, installation.id).await?;
        let error = match change(stage, installation, &now, input, how).await {
            Ok(view) => return Ok(Some(view)),
            Err(error) if refused_change(&error) => error,
            Err(error) => return Err(error),
        };
        // The text shows values the server has no more: a new one is needed.
        let now = settings::of(&mut stage.link, installation.id).await?;
        if now.settings.values != before.settings.values {
            return Err(error);
        }
        again(error).await?;
    }
}

/// Whether the server refused the change and nothing of it is left, so another
/// text helps.
fn refused_change(error: &CliError) -> bool {
    matches!(
        error.cause(),
        Some((WorkspaceError::OperationFailed { operation, .. }, _))
            if operation.kind == OperationKind::InstallationConfigure || error.withdrawn()
    )
}

/// Say what is wrong and edit again, if a person can be asked.
async fn again(error: CliError) -> Result<()> {
    if !confirm::terminal() {
        return Err(error);
    }
    eprint!("{}", crate::render::errors::human(&error));
    match confirm::line("Edit again? [Y/n]").await?.as_str() {
        "n" | "N" | "no" => Err(error),
        _ => Ok(()),
    }
}

/// The Project's file of the Installation and what it says otherwise than the
/// server, if anything.
async fn other_file(
    stage: &mut Stage<'_>,
    installation: &BoundInstallation,
) -> Result<Option<(PathBuf, String)>> {
    let path = settings::file_of(stage.site.copy()?.root(), &installation.name);
    let Some(file) = settings::read(&path)? else {
        return Ok(None);
    };
    let detail = settings::of(&mut stage.link, installation.id).await?;
    let server = text::complete(&detail.settings);
    let differ: Vec<String> = file
        .iter()
        .filter(|setting| server.get(&setting.key()) != Some(setting))
        .filter(|setting| detail.settings.declared.declares(&setting.key()))
        .map(|setting| setting.key().to_string())
        .collect();
    Ok((!differ.is_empty()).then(|| (path, differ.join(", "))))
}

/// Say that the Project's file of the Installation has other values than
/// the ones a plain deploy takes.
pub(super) async fn other_file_hint(
    stage: &mut Stage<'_>,
    installation: &BoundInstallation,
) -> Result<()> {
    if let Some((path, differ)) = other_file(stage, installation).await? {
        let path = typed(&path);
        eprintln!(
            "vsd: the server has other values than {path} ({differ}), and this deploys the \
             server's; `vsd deploy --settings {path}` sends the file, `vsd installation export` \
             updates it"
        );
    }
    Ok(())
}

/// After a change at the server: the file a person keeps in Git does not know
/// it. The change stands, so a file that cannot be read is no error here.
async fn file_left_behind(stage: &mut Stage<'_>, installation: &BoundInstallation) {
    match other_file(stage, installation).await {
        Ok(Some((path, differ))) => eprintln!(
            "vsd: {} still says otherwise ({differ}); `vsd installation export` updates it",
            typed(&path)
        ),
        Ok(None) => {}
        Err(error) => eprintln!("vsd: cannot compare the settings file here: {error}"),
    }
}
