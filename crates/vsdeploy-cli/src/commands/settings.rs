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
    InstallationName, LogicalName, NetworkName,
    installation::RunIntent,
    operation::{OperationKind, OperationResult, OperationState},
    settings::{Connection, Setting, SettingKey, SettingsChange, SettingsInput},
};
use vsdeploy_protocol::{InstallationDetail, PlanView, SettingsView};
use vsdeploy_workspace::{
    WorkspaceError,
    deploy::{self, DeployView, NextRevision, PromoteOptions, Then},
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
    Ok(SettingsInput { change, file })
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
    let mut existing = None;
    for network in declared.network_names() {
        if given.get(&SettingKey::Network(network.clone())).is_some() {
            continue;
        }
        let names = match &existing {
            Some(names) => names,
            None => existing.insert(settings::networks(&mut stage.link).await?),
        };
        answers.push(Setting::Network {
            network: network.clone(),
            connection: ask_network(network, names).await?,
        });
    }
    Ok(answers.into_iter().collect())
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
    change: SettingsChange,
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
            difference(&detail.settings, &change);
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
        settings: change.into(),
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
                    "vsd: {} stays as the server has it: it was changed there, and the file \
                     still says {}. `vsd installation export` brings the file up to date",
                    setting.key(),
                    setting.value()
                );
            }
            for key in &done.unknown {
                eprintln!("vsd: the file names {key}, which this Release does not declare");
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
        let now = settings::of(&mut stage.link, installation.id).await?;
        let theirs = text::complete(&now.settings);
        let meanwhile = changes
            .iter()
            .map(Setting::key)
            .find(|key| theirs.get(key) != values.get(key));
        if let Some(key) = meanwhile {
            return Err(CliError::Usage(format!(
                "{key} was changed by somebody else while you edited; nothing was changed, run \
                 the command again"
            )));
        }
        match change(stage, installation, &now, changes, how).await {
            Ok(view) => return Ok(Some(view)),
            Err(error) if refused_change(&error) => again(error).await?,
            Err(error) => return Err(error),
        }
    }
}

/// Whether the server refused the values themselves, so another text helps.
fn refused_change(error: &CliError) -> bool {
    matches!(
        error.cause(),
        Some((WorkspaceError::OperationFailed { operation, .. }, _))
            if operation.kind == OperationKind::InstallationConfigure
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

/// Say that the Project's file of the Installation has other values than
/// the ones a plain deploy takes.
pub(super) async fn other_file_hint(
    stage: &mut Stage<'_>,
    installation: &BoundInstallation,
) -> Result<()> {
    let path = settings::file_of(stage.site.copy()?.root(), &installation.name);
    let Some(file) = settings::read(&path)? else {
        return Ok(());
    };
    let detail = settings::of(&mut stage.link, installation.id).await?;
    let server = text::complete(&detail.settings);
    let differ: Vec<String> = file
        .iter()
        .filter(|setting| server.get(&setting.key()) != Some(setting))
        .filter(|setting| detail.settings.declared.declares(&setting.key()))
        .map(|setting| setting.key().to_string())
        .collect();
    if !differ.is_empty() {
        let path = typed(&path);
        eprintln!(
            "vsd: the server has other values than {path} ({}), and this deploys the server's; \
             `vsd deploy --settings {path}` sends the file, `vsd installation export` updates it",
            differ.join(", ")
        );
    }
    Ok(())
}
