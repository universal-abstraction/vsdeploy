//! The installation config at the command line: what `installation create`
//! asks, `installation edit`, `set` and `export`, and the settings file of
//! `deploy`. The values are the server's; a change is a new Revision that
//! is deployed at once.
use super::deploy::{Making, consent, named, say_displaced};
use crate::{
    confirm::{self, Weight},
    error::{CliError, Result},
    options::host_binding,
    run::{Action, Stage},
};
use std::path::{Path, PathBuf};
use vsdeploy_domain::{
    InstallationName, LogicalName, NetworkName, ReleaseId,
    settings::{Connection, DeclaredSettings, Setting, SettingKey, SettingsChange, SettingsInput},
};
use vsdeploy_project::installations;
use vsdeploy_protocol::{InstallationDetail, NetworkDetail, PlanView, SettingsView};
use vsdeploy_workspace::{
    config::Carried,
    deploy::{self, DeployView, NextRevision, PromoteOptions, Standing, Then},
    networks,
    references::BoundInstallation,
    settings::{self, Draft, Edited, text},
    target::InstallationOn,
};

/// The settings file of `create`: the one named, which must be there, or
/// the Project's own for this name.
pub(super) fn file_of_new(
    stage: &Stage<'_>,
    name: &InstallationName,
    given: Option<&Path>,
) -> Result<Option<(PathBuf, SettingsChange)>> {
    let own = installations::file_of(stage.site.copy()?.root(), name);
    let path = given.map_or(own, Path::to_path_buf);
    match (installations::read(&path)?, given) {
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
            let values = installations::read(path)?.ok_or_else(|| missing(path))?;
            let delivered = view.delivered.as_ref();
            Some(installations::delivery(path, values, delivered, overwrite))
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
        let Some((name, member)) = networks::taken(there, names) else {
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
    /// The files edited here, for `config apply`.
    pub(super) files: Option<Carried>,
}

/// The installed Release with the values of `input` and the files of `how`.
fn next_of(how: &Changing, input: SettingsInput, then: Then) -> NextRevision {
    NextRevision {
        before: Vec::new(),
        release: None,
        files: how.files.clone(),
        settings: input,
        then,
        options: PromoteOptions {
            restart: named(how.restart.clone()),
            ..PromoteOptions::default()
        },
    }
}

/// Change the values: a new Revision, deployed as [`Then::after_change`]
/// says.
pub(super) async fn change(
    stage: &mut Stage<'_>,
    installation: &BoundInstallation,
    detail: &InstallationDetail,
    input: SettingsInput,
    how: &Changing,
) -> Result<DeployView> {
    let runs = detail.summary.active.is_some() && !how.no_deploy;
    let action = Action {
        command: how.command,
        weight: if runs { Weight::Runs } else { Weight::Changes },
        installation: Some(installation),
        object: None,
        yes: how.yes,
    };
    eprintln!("{}", stage.acting(&action));
    let mut asking = stage.asking_about(&action, how.files.is_some());
    if let Some(files) = &how.files {
        asking.unedited.clone_from(&files.unedited);
    }
    let on = stage.on(installation);
    let then = Then::after_change(&on, &detail.summary, (how.no_deploy, asking.asks()))?;
    if then != Then::Keep {
        say_displaced(detail, None);
    }
    match then {
        // The question comes with the table of the Plan.
        Then::Deploy | Then::DeployChange => asking.possible()?,
        Then::Keep | Then::Prepare { .. } | Then::PrepareChange => {
            difference(&detail.settings, &input.change);
            asking.ask().await?;
        }
    }
    let context = stage.context(Some(installation));
    stage.link.record(context);
    let copy = stage.copy_here(installation)?;
    let ui = stage.ui;
    let consent = async |plan: &PlanView, now: &Standing| {
        consent(&asking, ui, &on, Making::Change, (plan, now)).await
    };
    let next = next_of(how, input, then);
    let link = &mut stage.link;
    let of = (installation, copy.as_ref());
    let view = deploy::configure(link, of, next, consent).await?;
    ui.progress.outcome();
    if how.files.is_none() {
        changed(stage, installation, (&view, None)).await;
        file_left_behind(stage, installation).await;
    }
    match then {
        Then::Keep => {
            let on = crate::render::advice::scope(&on);
            eprintln!("Nothing is deployed yet: `vsd deploy {on}` does it, with these values");
        }
        Then::PrepareChange | Then::Prepare { .. } if view.prepared() => prepared(&on),
        Then::Deploy | Then::DeployChange | Then::Prepare { .. } | Then::PrepareChange => {}
    }
    Ok(view)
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

/// How to go on with a version that is only prepared.
pub(super) fn prepared(on: &InstallationOn) {
    let on = crate::render::advice::scope(on);
    eprintln!("Nothing runs differently yet. Next: vsd check {on}, then vsd promote {on}");
}

/// What a settings file did not bring. The server says it of a change of the
/// settings alone; a Revision with files is compared with the file `sent`.
async fn kept(
    stage: &mut Stage<'_>,
    installation: &BoundInstallation,
    (view, sent): (&DeployView, Option<&SettingsInput>),
) -> Result<Vec<Setting>> {
    if let Some(done) = view.configured() {
        return Ok(done.kept.clone());
    }
    let Some((file, change)) = sent.and_then(|it| Some((it.file.as_ref()?, &it.change))) else {
        return Ok(Vec::new());
    };
    let link = &mut stage.link;
    let differ = settings::differing(link, installation.id, &file.values).await?;
    let differ = differ.iter().filter(|key| change.get(key).is_none());
    // What the file has, as the server answers it for a change of its own.
    Ok(differ
        .filter_map(|key| file.values.get(key).cloned())
        .collect())
}

/// After a change: what a file did not bring, and the copy for a lost
/// server. The change stands whatever this machine could write.
pub(super) async fn changed(
    stage: &mut Stage<'_>,
    installation: &BoundInstallation,
    done: (&DeployView, Option<&SettingsInput>),
) {
    let kept = kept(stage, installation, done).await;
    let kept = kept.unwrap_or_else(|error| {
        eprintln!("vsd: cannot compare the settings file with the server: {error}");
        Vec::new()
    });
    let on = crate::address::shell(stage.on(installation));
    for setting in kept {
        eprintln!(
            "vsd: {} stays as the server has it: a command or a rollback changed it there since \
             the file brought {}. --overwrite sends the file's value again, `vsd installation \
             export {on} --file FILE` writes the server's into the file",
            setting.key(),
            setting.value()
        );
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
    let work = stage.site.work.as_ref();
    let draft = Draft::new(work.map(|work| work.copy.root()), &text)?;
    let shown = Edited::of(&before);
    loop {
        super::config::run_editor(draft.path(), stage.ui).await?;
        let edited = match draft.read() {
            Ok(edited) => edited,
            Err(reason) => {
                again(CliError::Usage(reason)).await?;
                continue;
            }
        };
        let (input, gone) = shown.change(&edited);
        for setting in gone {
            eprintln!(
                "vsd: {} has no line any more and stays {}; write false to take it away",
                setting.key(),
                setting.value()
            );
        }
        if input.is_empty() {
            return Ok(None);
        }
        let now = settings::of(&mut stage.link, installation.id).await?;
        let error = match change(stage, installation, &now, input, how).await {
            Ok(view) => return Ok(Some(view)),
            Err(error) => error,
        };
        let go_on = match error.workspace() {
            Some(cause) => shown.can_go_on(&mut stage.link, cause).await?,
            None => false,
        };
        if !go_on {
            return Err(error);
        }
        again(error).await?;
    }
}

/// Say what is wrong and edit again, if a person can be asked.
async fn again(error: CliError) -> Result<()> {
    if !confirm::terminal() {
        return Err(error);
    }
    crate::output::tell(&error);
    match confirm::line("Edit again? [Y/n]").await?.as_str() {
        "n" | "N" | "no" => Err(error),
        _ => Ok(()),
    }
}

/// The Project's file of the Installation, if it says otherwise than the
/// server, and the names of the values that differ.
async fn other_file(
    stage: &mut Stage<'_>,
    installation: &BoundInstallation,
) -> Result<Option<(PathBuf, String)>> {
    let Some(work) = &stage.site.work else {
        return Ok(None);
    };
    let path = installations::file_of(work.copy.root(), &installation.name);
    let Some(file) = installations::read(&path)? else {
        return Ok(None);
    };
    let differ = settings::differing(&mut stage.link, installation.id, &file).await?;
    let names: Vec<String> = differ.iter().map(SettingKey::to_string).collect();
    Ok((!names.is_empty()).then(|| (path, names.join(", "))))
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
