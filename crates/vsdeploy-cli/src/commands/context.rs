//! `vsd context`: the journal of where this working copy's commands acted
//! (D31). `use` is the one command that chooses without doing anything
//! else; with `project init|scaffold` it is also what creates the journal.
use crate::{
    error::{CliError, Result},
    options::At,
    output,
    progress::Ui,
    run,
    scope::Variables,
};
use clap::Subcommand;
use serde::Serialize;
use std::str::FromStr;
use vsdeploy_protocol::{InstallationSelector, selector::Lookup};
use vsdeploy_workspace::{
    home::Home,
    link::{Endpoint, Link},
    references,
    target::Target,
    workdir::{
        WorkingCopy,
        context::{Change, Context, Entries, Entry, InstallationAt, Journal},
    },
};

#[derive(Subcommand)]
pub(crate) enum ContextCommand {
    /// Show the current context: where a command acts that names nothing
    Show,
    /// List the journal's entries, newest first
    #[command(visible_alias = "ls")]
    List,
    /// Choose where the next commands act
    ///
    /// A Target alone takes what the journal last held on it. With -i the
    /// Installation is looked up on the Target's server, so a wrong name is
    /// refused here and not by the next command. @N returns to an earlier
    /// entry, - to the one before the current.
    #[command(after_help = "Examples:\n  vsd context use box/main\n  \
                            vsd context use box/main -i staging\n  vsd context use -i web\n  \
                            vsd context use @3\n  vsd context use -")]
    Use {
        /// A Target, an entry of the journal (@N), or - for the entry
        /// before the current one [default: the current Target]
        #[arg(value_name = "REMOTE/STORE|@N|-", allow_hyphen_values = true)]
        place: Option<Where>,
        /// The Installation, by name, ID or ID prefix
        #[arg(short = 'i', long, value_name = "INSTALLATION")]
        installation: Option<InstallationSelector>,
    },
}

/// What `context use` is given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Where {
    Target(Target),
    /// `@N`, `@0`.
    Entry(At),
    /// `-`: the entry below the top.
    Previous,
}
impl FromStr for Where {
    type Err = String;
    fn from_str(text: &str) -> std::result::Result<Self, String> {
        if text == "-" {
            return Ok(Self::Previous);
        }
        match text.parse::<crate::options::Written<Target>>()? {
            crate::options::Written::Value(target) => Ok(Self::Target(target)),
            crate::options::Written::At(at) => Ok(Self::Entry(at)),
        }
    }
}

/// The current context and what a command reads before it.
#[derive(Debug, Serialize)]
pub(crate) struct ContextView {
    /// The top of the journal; `None` without a journal or with an empty
    /// one.
    pub(crate) context: Option<Entry>,
    /// The scope variables of the environment that are set.
    pub(crate) variables: Variables,
}

/// The journal, newest first.
#[derive(Debug, Serialize)]
pub(crate) struct ContextList {
    pub(crate) entries: Vec<Entry>,
}

fn current(entries: Option<&Entries>) -> ContextView {
    ContextView {
        context: entries.and_then(Entries::top).cloned(),
        variables: Variables::read(),
    }
}

pub(crate) async fn run(command: Option<ContextCommand>, ui: &Ui) -> Result<()> {
    let copy = run::working_copy()?;
    let journal = copy.journal()?;
    match command.unwrap_or(ContextCommand::Show) {
        ContextCommand::Show => output::result(&current(journal.read()?.as_ref()), ui.format),
        ContextCommand::List => {
            let entries = journal.read()?.map(|entries| entries.all().to_vec());
            let view = ContextList {
                entries: entries.unwrap_or_default(),
            };
            output::result(&view, ui.format)
        }
        ContextCommand::Use {
            place,
            installation,
        } => {
            let entries = choose(&copy, &journal, place, installation).await?;
            output::result(&current(entries.as_ref()), ui.format)
        }
    }
}

/// Apply a choice; the answer is the journal afterwards.
async fn choose(
    copy: &WorkingCopy,
    journal: &Journal,
    place: Option<Where>,
    installation: Option<InstallationSelector>,
) -> Result<Option<Entries>> {
    let entries = journal.read()?;
    let target = match (place, &installation) {
        (Some(Where::Previous | Where::Entry(_)), Some(_)) => {
            return Err(CliError::Usage(
                "-i goes with a Target; an entry of the journal has its own Installation".into(),
            ));
        }
        (Some(Where::Previous), None) => {
            let previous = entries.as_ref().and_then(Entries::previous);
            let serial = previous.map(|entry| entry.serial).ok_or_else(|| {
                CliError::Usage("the context has no entry before the current one".into())
            })?;
            return Ok(journal.apply(&[Change::Raise(serial)], false)?);
        }
        (Some(Where::Entry(At::Serial(serial))), None) => {
            return Ok(journal.apply(&[Change::Raise(serial)], false)?);
        }
        // `@0` and `@` name the top: nothing changes.
        (Some(Where::Entry(At::Top | At::Smart)), None) => return Ok(entries),
        (Some(Where::Target(target)), _) => target,
        (None, _) => {
            let top = entries.as_ref().and_then(Entries::top);
            top.map(|entry| entry.target.clone()).ok_or_else(|| {
                CliError::Usage(
                    "no Target yet: name one, as in `vsd context use REMOTE/STORE`".into(),
                )
            })?
        }
    };
    let context = switched(copy, entries.as_ref(), target, installation).await?;
    let change = Change::Use {
        context,
        operation: None,
    };
    Ok(journal.apply(&[change], true)?)
}

/// The context of a Target, and of an Installation on it if one is named:
/// what the journal last held there, else nothing under it yet. The Remote
/// profile must exist and list the Store; only an Installation is looked
/// up on the server.
async fn switched(
    copy: &WorkingCopy,
    entries: Option<&Entries>,
    target: Target,
    installation: Option<InstallationSelector>,
) -> Result<Context> {
    let home = Home::from_environment()?;
    let endpoint = Endpoint::of(&home.remotes(), target.clone())?;
    let store = endpoint.store();
    let held = |fits: &dyn Fn(&Entry) -> bool| {
        entries
            .and_then(|entries| entries.newest(|entry| entry.store == store && fits(entry)))
            .map(Entry::context)
    };
    let Some(selector) = installation else {
        let mut context = held(&|_| true).unwrap_or_else(|| Context::of(target.clone(), store));
        context.target = target;
        return Ok(context);
    };
    let mut link = Link::open(endpoint, Some(copy.project()), home.tickets()).await?;
    let [found] = link.resolve([Lookup::Installation(selector)]).await?;
    run::closed(link, ()).await;
    let bound = references::installation(found)?;
    let of_installation = |entry: &Entry| {
        entry
            .installation
            .as_ref()
            .is_some_and(|at| at.id == bound.id)
    };
    let mut context = held(&of_installation).unwrap_or_else(|| Context::of(target.clone(), store));
    context.target = target;
    context.installation = Some(InstallationAt {
        id: bound.id,
        name: bound.name,
    });
    Ok(context)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn use_takes_a_target_an_entry_or_the_one_before() {
        let parse = |text: &str| text.parse::<Where>();
        assert_eq!(parse("-").unwrap(), Where::Previous);
        assert_eq!(parse("@3").unwrap(), Where::Entry(At::Serial(3)));
        assert_eq!(parse("@0").unwrap(), Where::Entry(At::Top));
        assert_eq!(
            parse("box/main").unwrap(),
            Where::Target("box/main".parse().unwrap())
        );
        assert!(parse("box").is_err());
        assert!(parse("--").is_err());
    }
}
