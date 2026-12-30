//! The first deploy of a Project to a Store (D70): the Installation is made on
//! the way, by the same steps a person can run one by one, `release publish`
//! and `installation create`. Only a person who is asked makes one, and never
//! beside others: there a name nobody knows is a mistyped one.
use super::{
    code::Code,
    deploy::{Content, Going},
    settings,
};
use crate::{
    confirm::{self, UNCHANGED},
    elsewhere::Effect,
    error::{CliError, Result},
    options::{At, OnInstallation},
    progress::Ui,
    run::{Action, Site, Stage, on_target},
    scope::{Chosen, Field, Origin, Scope, ScopeError, Unwritten},
};
use std::path::PathBuf;
use vsdeploy_domain::{
    InstallationName, Remedy,
    settings::{SettingsChange, SettingsInput},
};
use vsdeploy_project::installations::delivery;
use vsdeploy_protocol::{InstallationSelector, PageLimit, selector::Lookup};
use vsdeploy_workspace::{
    WorkspaceError, deploy, installations, operations::OperationAnswer, references,
    settings::of_new,
};

/// Where a `deploy` or `prepare` acts. In the directory of a Project that may
/// have no Installation yet, the place may name none.
pub(super) async fn reach<'a>(
    ui: &'a Ui,
    on: &OnInstallation,
    object: Option<At>,
    yes: bool,
) -> Result<Stage<'a>> {
    let scope = Scope::installation(on).object(object, Field::Release);
    let error = match Stage::reach(ui, scope, Effect::Changes).await {
        Err(error @ CliError::Scope(ScopeError::NoInstallation { .. }))
            if !yes && confirm::terminal() =>
        {
            error
        }
        reached => return reached,
    };
    let target = on_target(&on.on);
    let scope = Scope::target(&target).object(object, Field::Release);
    // Outside of every Project the first error says what is missing.
    let Ok(site) = Site::find() else {
        return Err(error);
    };
    let Ok(place) = site.place(&scope) else {
        return Err(error);
    };
    Stage::at(ui, site, place).await
}

/// The name of the one to make, when the Installation the command names is not
/// there and the server says that one can be made.
pub(super) fn unknown(error: &CliError) -> Option<InstallationName> {
    match error.workspace().and_then(WorkspaceError::remedy) {
        Some(Remedy::CreateInstallation(name)) => Some(name),
        _ => None,
    }
}

/// Agree with a person on the name, and on the server it is made on.
async fn name(stage: &Stage<'_>, named: Option<InstallationName>) -> Result<InstallationName> {
    let target = &stage.place.target.value;
    let project = stage.site.work.as_ref().and_then(|work| work.name());
    let project = project.unwrap_or("The Project");
    let none = format!("{project} has no Installation on {target} yet.");
    if let Some(name) = named {
        let prompt = format!("{none} Create {name} there?");
        confirm::agree(&prompt, UNCHANGED).await?;
        return Ok(name);
    }
    eprintln!("{none}");
    loop {
        let answer = confirm::line("Name of the first one, for example production:").await?;
        if answer.is_empty() {
            let refusal = format!("no name was given; {UNCHANGED}");
            return Err(WorkspaceError::NotConfirmed(refusal).into());
        }
        match InstallationName::new(answer) {
            Ok(name) => return Ok(name),
            Err(reason) => eprintln!("{reason}"),
        }
    }
}

/// The values it starts with: the options (`change`), the settings `file`, and
/// answers.
async fn values(
    stage: &mut Stage<'_>,
    file: Option<(PathBuf, SettingsChange)>,
    mut change: SettingsChange,
) -> Result<SettingsInput> {
    if let Some(view) = of_new(&mut stage.link).await? {
        let mut given = change.clone();
        given.extend(file.iter().flat_map(|(_, values)| values.iter().cloned()));
        let answers = settings::ask(stage, &view, &given).await?;
        change.extend(answers.iter().cloned());
    }
    if let Some((path, values)) = &file {
        eprintln!("Values from {}:", settings::typed(path));
        settings::show(values);
    }
    Ok(SettingsInput {
        change,
        file: file.map(|(path, values)| delivery(&path, values, None, false)),
        seen: None,
    })
}

/// Refuse unless the Project has none here.
async fn none_there(stage: &mut Stage<'_>) -> Result<()> {
    let limit = PageLimit::new(5).map_err(WorkspaceError::from)?;
    let there = installations::list(&mut stage.link, limit, None).await?;
    if there.installations.is_empty() {
        return Ok(());
    }
    let mut names: Vec<&str> = there
        .installations
        .iter()
        .map(|row| row.summary.name.as_str())
        .collect();
    names.sort_unstable();
    let more = if there.next.is_some() { ", …" } else { "" };
    let target = &stage.place.target.value;
    Err(ScopeError::not_chosen(format!("; {target} has {}{more}", names.join(", "))).into())
}

/// Make the first Installation, with the code it gets. `named` is what the
/// command calls it; `missing` is the error of a command that asks nobody. Its
/// steps are added to `made`.
pub(super) async fn make(
    stage: &mut Stage<'_>,
    named: Option<InstallationName>,
    missing: Option<CliError>,
    (content, going): (&Content, &Going),
    made: &mut Vec<OperationAnswer>,
) -> Result<Code> {
    if named.is_none() {
        none_there(stage).await?;
    }
    let action = Action {
        installation: None,
        ..going.action(None, None)
    };
    if stage.site.work.is_none() || !stage.asking_about(&action, true).asks() {
        let missing = missing.unwrap_or_else(|| ScopeError::not_chosen(String::new()).into());
        return Err(missing);
    }
    let name = name(stage, named).await?;
    // A mistake in them is found before anything is made.
    let file = settings::file_of_new(stage, &name, content.settings.as_deref())?;
    let change = content.values.change()?;
    let chosen = stage
        .place
        .release(content.release.as_ref(), Unwritten::Default);
    let mut code = match chosen {
        Some(chosen) => {
            let lookup = Lookup::Release(chosen.value);
            let [found] = stage.resolve([lookup], chosen.origin).await?;
            Code::Named(references::release(found)?.id)
        }
        None => Code::here(stage, None).await?,
    };
    let place = stage.context(None);
    stage.link.record(place);
    let (_, published) = code.published(stage, going.then).await?;
    made.extend(published);
    // Ctrl-C at a question ends the chain with what it published.
    let interrupt = &stage.ui.interrupt;
    let values = match interrupt.or(values(stage, file, change)).await {
        Some(values) => values?,
        None => return Err(stage.link.interrupted().into()),
    };
    let steps = std::mem::take(made);
    let (id, steps) = deploy::install(&mut stage.link, going.then, steps, (name, values)).await?;
    *made = steps;
    settings::keep_copy(stage, id).await;
    stage.place.installation = Some(Chosen {
        value: InstallationSelector::Id(id),
        origin: Origin::Written,
    });
    Ok(code)
}
