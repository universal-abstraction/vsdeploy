//! What a shell may complete an address with (D61). The completion scripts
//! (`crate::commands::completions`) ask `vsd __complete WORD…` for the word
//! being typed. The answer comes from the Remote profiles, the names this
//! machine has seen ([`Names`](vsdeploy_workspace::names::Names)), the journal
//! of the Project directory, its manifest and configuration copies, and the
//! operation tickets; no server is asked, however often TAB is pressed. For
//! any other word there is no answer, and the script completes it by itself.
use crate::{
    address::{self, Address, ProjectAddress},
    bash_line::Line,
    commands::context::Where,
    options::Written,
    scope::{INSTALLATION_VARIABLE, TARGET_VARIABLE},
};
use clap::{Arg, Command};
use std::{
    any::TypeId,
    collections::BTreeSet,
    path::{Path, PathBuf},
};
use vsdeploy_domain::{ConfigName, IdPrefix, LogicalName, ProjectId, ReleaseRef, RevisionRef};
use vsdeploy_protocol::InstallationSelector;
use vsdeploy_workspace::{
    fleet::Fleet,
    home::Home,
    names::{KnownProject, KnownStore},
    remote::RemoteName,
    target::{Target, project_part},
    ticket::Ticket,
    workdir::{
        WorkingCopy,
        context::{Entry, InstallationAt},
    },
};

/// The first argument of the call; no person types it, so no help lists it.
pub(crate) const ASK: &str = "__complete";

/// After [`ASK`] when bash asks, with its line up to the cursor and the end
/// of it that bash replaces instead of the words ([`Line`]).
const BASH: &str = "--bash";

/// The most operations offered at once.
const OPERATIONS: usize = 10;

/// What a value names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Remote,
    Target,
    Project,
    Installation,
    Release,
    Revision,
    Operation,
    Service,
    Config,
}
impl Kind {
    /// By the type of the value, as the command line declares it.
    fn of(arg: &Arg) -> Option<Self> {
        let value = arg.get_value_parser().type_id();
        let is = |types: &[TypeId]| types.iter().any(|it| value == *it);
        if is(&[TypeId::of::<RemoteName>()]) {
            Some(Self::Remote)
        } else if is(&[TypeId::of::<Written<Target>>(), TypeId::of::<Where>()]) {
            Some(Self::Target)
        } else if is(&[TypeId::of::<ProjectAddress>()]) {
            Some(Self::Project)
        } else if is(&[TypeId::of::<Written<Address>>(), TypeId::of::<Address>()]) {
            Some(Self::Installation)
        } else if is(&[TypeId::of::<Written<ReleaseRef>>()]) {
            Some(Self::Release)
        } else if is(&[TypeId::of::<Written<RevisionRef>>()]) {
            Some(Self::Revision)
        } else if is(&[TypeId::of::<Written<IdPrefix>>()]) {
            Some(Self::Operation)
        } else if is(&[TypeId::of::<LogicalName>()]) {
            Some(Self::Service)
        } else if is(&[TypeId::of::<ConfigName>()]) {
            Some(Self::Config)
        } else {
            None
        }
    }
}

/// The word being typed and what the line says before it.
#[derive(Debug, Default, PartialEq, Eq)]
struct Asked {
    kind: Option<Kind>,
    typed: String,
    /// What the same word says before it: `--target=`.
    before: String,
    /// The command takes the Installations of its directory's Project alone.
    own_only: bool,
    target: Option<String>,
    installation: Option<String>,
    project: Option<String>,
    directory: Option<PathBuf>,
}

/// Read a line as clap would, up to the last word, which is not complete.
fn asked(root: &Command, words: &[String]) -> Asked {
    let mut asked = Asked::default();
    let Some((typed, before)) = words.split_last() else {
        return asked;
    };
    asked.typed.clone_from(typed);
    let mut command = root;
    let mut positionals = 0;
    // The option whose value is the next word.
    let mut open: Option<&Arg> = None;
    for word in before {
        if let Some(arg) = open.take() {
            asked.option(arg, word);
        } else if let Some((arg, value)) = option(root, command, word) {
            match value {
                Some(value) => asked.option(arg, value),
                None if arg.get_action().takes_values() => open = Some(arg),
                None => {}
            }
        } else if let Some(inner) = command.find_subcommand(word) {
            asked.own_only |= matches!(inner.get_name(), "config" | "context");
            command = inner;
        } else if !word.starts_with('-') {
            match command.get_positionals().nth(positionals) {
                // The command of `exec` and `run` has options of its own.
                Some(arg) if arg.is_trailing_var_arg_set() => return asked,
                Some(arg) if Kind::of(arg) == Some(Kind::Installation) => {
                    asked.installation = Some(word.clone());
                }
                _ => {}
            }
            positionals += 1;
        }
    }
    let here = if open.is_some() {
        open
    } else if let Some((arg, value)) = option(root, command, typed) {
        // `--target=bo`: the shell replaces the whole word.
        value.map(|value| {
            typed[..typed.len() - value.len()].clone_into(&mut asked.before);
            value.clone_into(&mut asked.typed);
            arg
        })
    } else if typed.starts_with('-') {
        None
    } else {
        command.get_positionals().nth(positionals)
    };
    asked.kind = here.and_then(Kind::of);
    asked
}

impl Asked {
    fn option(&mut self, arg: &Arg, value: &str) {
        match arg.get_id().as_str() {
            "target" => self.target = Some(value.to_owned()),
            "installation" => self.installation = Some(value.to_owned()),
            "project" => self.project = Some(value.to_owned()),
            "directory" => self.directory = Some(value.into()),
            _ => {}
        }
    }
}

/// The option `word` names, with the value written in the same word.
fn option<'a, 'w>(
    root: &'a Command,
    command: &'a Command,
    word: &'w str,
) -> Option<(&'a Arg, Option<&'w str>)> {
    let args = || command.get_arguments().chain(root.get_arguments());
    if let Some(long) = word.strip_prefix("--") {
        let (name, value) = match long.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (long, None),
        };
        let arg = args().find(|arg| arg.get_long() == Some(name))?;
        return Some((arg, value));
    }
    let short = word.strip_prefix('-')?;
    let name = short.chars().next()?;
    let arg = args().find(|arg| arg.get_short() == Some(name))?;
    let value = &short[name.len_utf8()..];
    Some((arg, Some(value).filter(|value| !value.is_empty())))
}

/// What this machine knows.
struct Known {
    remotes: Vec<String>,
    /// Every Store of the profiles, with the names seen there.
    stores: Vec<KnownStore>,
    /// The Project of the directory.
    own: Option<Own>,
    /// What the variables name, as `-t` and `-i` would.
    variables: (Option<String>, Option<String>),
    /// The operations sent from this machine, newest first.
    tickets: Vec<Ticket>,
}

struct Own {
    id: ProjectId,
    name: Option<String>,
    /// The journal, newest first.
    entries: Vec<Entry>,
    /// What the manifest declares.
    services: Vec<LogicalName>,
    configs: Vec<ConfigName>,
    copy: WorkingCopy,
}
impl Own {
    fn read() -> Option<Self> {
        let found = vsdeploy_project::locate(Path::new(".")).ok()?;
        let copy = WorkingCopy::new(found.root, found.project_id).ok()?;
        // Asking for the journal would make the directory it is in.
        let has = copy.root().join(".vsd").is_dir();
        let journal = has.then(|| copy.journal().ok()?.read().ok()?).flatten();
        Some(Self {
            id: found.project_id,
            name: found.name,
            entries: journal.map_or_else(Vec::new, |entries| entries.all().to_vec()),
            services: found.services,
            configs: found.configs,
            copy,
        })
    }

    /// The configs of the copy of an Installation: its Release may have
    /// others than the manifest declares now.
    fn copied(&self, target: &Target, installation: &InstallationAt) -> Vec<ConfigName> {
        // Asking for a copy would write into the directory it is in.
        if !self.copy.root().join(".vsd").is_dir() {
            return Vec::new();
        }
        let copy = self.copy.copy(target, installation.id, &installation.name);
        copy.map_or_else(|_| Vec::new(), |copy| copy.known_configs())
    }
}

impl Known {
    fn read(asked: &Asked) -> Option<Self> {
        if let Some(directory) = &asked.directory {
            // The shell has not replaced a `~` yet.
            let directory = match directory.strip_prefix("~") {
                Ok(rest) => std::env::home_dir()?.join(rest),
                Err(_) => directory.clone(),
            };
            std::env::set_current_dir(directory).ok()?;
        }
        let home = Home::from_environment().ok()?;
        let fleet = Fleet::of(&home.remotes()).ok()?;
        let mut seen = home.names().read();
        let stores = fleet.stores().map(|endpoint| {
            let (target, store) = (endpoint.target(), endpoint.store());
            let at = seen
                .iter()
                .position(|known| known.target == *target && known.store == store);
            at.map_or_else(
                || KnownStore {
                    target: target.clone(),
                    store,
                    projects: Vec::new(),
                },
                |at| seen.swap_remove(at),
            )
        });
        let stores = stores.collect();
        let tickets = (asked.kind == Some(Kind::Operation)).then(|| home.tickets().list(false));
        let tickets = tickets.and_then(Result::ok);
        let variable = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
        Some(Self {
            stores,
            remotes: fleet.servers.iter().map(|it| it.name.to_string()).collect(),
            own: Own::read(),
            variables: (variable(TARGET_VARIABLE), variable(INSTALLATION_VARIABLE)),
            tickets: tickets.map_or_else(Vec::new, |listed| {
                listed.tickets.into_iter().rev().collect()
            }),
        })
    }

    /// Everything the word can become, in order.
    fn candidates(&self, asked: &Asked) -> BTreeSet<String> {
        let all: Vec<String> = match asked.kind {
            None => Vec::new(),
            Some(Kind::Remote) => self.remotes.clone(),
            Some(Kind::Target) => self.stores.iter().map(|it| it.target.to_string()).collect(),
            Some(Kind::Project) => return self.addresses(asked).collect(),
            Some(Kind::Installation) => return self.installations(asked),
            Some(Kind::Release) => self.releases(asked),
            Some(Kind::Revision) => self.revisions(asked),
            Some(Kind::Operation) => self.operations(asked),
            Some(Kind::Service) => self.services(asked),
            Some(Kind::Config) => self.configs(asked),
        };
        let fits = all.into_iter().filter(|it| it.starts_with(&asked.typed));
        fits.collect()
    }

    /// The Stores the command may act on.
    fn stores<'a>(&'a self, asked: &'a Asked) -> impl Iterator<Item = &'a KnownStore> {
        let named = |it: &&KnownStore| {
            let target = asked.target.as_ref();
            target.is_none_or(|target| *target == it.target.to_string())
        };
        self.stores.iter().filter(named)
    }

    /// In a Project directory a word is one of its Installations, and the
    /// ones of other Projects come once something is typed.
    fn installations(&self, asked: &Asked) -> BTreeSet<String> {
        let projects = self.stores(asked).flat_map(|store| &store.projects);
        let id = self.own.as_ref().map(|own| own.id);
        let own = projects.filter(|project| Some(project.id) == id);
        let own = own.flat_map(|project| &project.installations);
        let own = own.map(ToString::to_string);
        let mut names: BTreeSet<String> =
            own.filter(|name| name.starts_with(&asked.typed)).collect();
        if !asked.own_only && (self.own.is_none() || !asked.typed.is_empty()) {
            names.extend(self.addresses(asked));
        }
        names
    }

    /// The directory's Project, with the Target and the Installation the
    /// line or a variable names in it; `None` when they name another Project.
    fn named(&self, asked: &Asked) -> Option<(&Own, Option<String>, Option<InstallationSelector>)> {
        let own = self.own.as_ref()?;
        let named = address::Own {
            id: own.id,
            name: own.name.as_deref(),
        };
        let mut target = asked.target.clone();
        if let Some(project) = &asked.project {
            let project: ProjectAddress = project.parse().ok()?;
            if !project.names(&named) {
                return None;
            }
            target = target.or(project.target().map(ToString::to_string));
        }
        let (target_variable, installation_variable) = &self.variables;
        let address = asked.installation.as_ref();
        let installation = match address.or(installation_variable.as_ref()) {
            None => None,
            Some(address) => {
                let address: Address = address.parse().ok()?;
                target = target.or(address.target().map(ToString::to_string));
                Some(address.within(&named).ok()??)
            }
        };
        Some((
            own,
            target.or_else(|| target_variable.clone()),
            installation,
        ))
    }

    /// The entries of the journal for the Store the command acts on, and the
    /// Installation it names. Numbers count from one in every Store and
    /// Installation, so without a place there are none.
    fn place(&self, asked: &Asked) -> Option<(Vec<&Entry>, Option<InstallationSelector>)> {
        let (own, target, installation) = self.named(asked)?;
        let target = match target {
            Some(target) => target,
            None => own.entries.first()?.target.to_string(),
        };
        let known = |entry: &&Entry| {
            let mut stores = self.stores.iter();
            entry.target.to_string() == target
                && stores.any(|it| it.target == entry.target && it.store == entry.store)
        };
        Some((own.entries.iter().filter(known).collect(), installation))
    }

    fn releases(&self, asked: &Asked) -> Vec<String> {
        let Some((entries, _)) = self.place(asked) else {
            return Vec::new();
        };
        let releases = entries.iter().filter_map(|entry| entry.release.as_ref());
        releases.map(|it| it.number.get().to_string()).collect()
    }

    /// The Installation the command acts on, the named one, else the last
    /// one worked with, and the entries of its Store.
    fn meant(&self, asked: &Asked) -> Option<(Vec<&Entry>, &Target, &InstallationAt)> {
        let (entries, named) = self.place(asked)?;
        let meant = entries.iter().find_map(|entry| {
            let it = entry.installation.as_ref()?;
            let fits = named.as_ref().is_none_or(|named| names(named, it));
            fits.then_some((&entry.target, it))
        });
        let (target, installation) = meant?;
        Some((entries, target, installation))
    }

    fn revisions(&self, asked: &Asked) -> Vec<String> {
        let Some((entries, _, meant)) = self.meant(asked) else {
            return Vec::new();
        };
        let its = |entry: &&&Entry| {
            entry
                .installation
                .as_ref()
                .is_some_and(|it| it.id == meant.id)
        };
        let revisions = entries.iter().filter(its);
        let revisions = revisions.filter_map(|entry| entry.revision.as_ref());
        revisions.map(|it| it.number.get().to_string()).collect()
    }

    /// What the manifest says now; the running Release may have others.
    fn services(&self, asked: &Asked) -> Vec<String> {
        let own = self.named(asked).map(|(own, ..)| own);
        let services = own.into_iter().flat_map(|own| &own.services);
        services.map(ToString::to_string).collect()
    }

    fn configs(&self, asked: &Asked) -> Vec<String> {
        let Some((own, ..)) = self.named(asked) else {
            return Vec::new();
        };
        let meant = self.meant(asked);
        let copied = meant.map(|(_, target, meant)| own.copied(target, meant));
        let configs = own.configs.iter().chain(copied.iter().flatten());
        configs.map(ToString::to_string).collect()
    }

    /// The newest ones that fit: a list of all would fill the screen.
    fn operations(&self, asked: &Asked) -> Vec<String> {
        let own = self.own.as_ref().map(|own| own.id);
        let fits = |ticket: &&Ticket| {
            let target = asked.target.as_ref();
            (own.is_none() || ticket.project.is_none() || ticket.project == own)
                && target.is_none_or(|target| *target == ticket.target.to_string())
        };
        let tickets = self.tickets.iter().filter(fits);
        let ids = tickets.map(|ticket| ticket.operation.to_string());
        let ids = ids.filter(|id| id.starts_with(&asked.typed));
        ids.take(OPERATIONS).collect()
    }

    /// The addresses of the Projects, or of what is in them, that fit: short
    /// ones, and whole ones where a short one leaves the Store open (a
    /// change refuses it then) or a person began to write one. What is typed
    /// may be the beginning of the short one all the same.
    fn addresses(&self, asked: &Asked) -> impl Iterator<Item = String> {
        let several = self.stores(asked).count() > 1;
        let mut addresses = Vec::new();
        for KnownStore {
            target, projects, ..
        } in self.stores(asked)
        {
            for project in projects {
                let name = part(project, projects);
                let ends = if asked.kind == Some(Kind::Project) {
                    vec![name]
                } else {
                    let installations = project.installations.iter();
                    installations.map(|it| format!("{name}/{it}")).collect()
                };
                for end in ends {
                    let whole = format!("{target}/{end}");
                    // `@` begins an entry of the journal.
                    let short = !several && !end.starts_with('@');
                    if end.starts_with(&asked.typed) {
                        addresses.push(if short { end } else { whole });
                    } else if (several || asked.typed.contains('/'))
                        && whole.starts_with(&asked.typed)
                    {
                        addresses.push(whole);
                    }
                }
            }
        }
        addresses.into_iter()
    }
}

/// Whether a selector means this Installation, as the server would say.
fn names(selector: &InstallationSelector, installation: &InstallationAt) -> bool {
    match selector {
        InstallationSelector::Id(id) => *id == installation.id,
        InstallationSelector::Prefix(prefix) => prefix.matches(installation.id.as_uuid()),
        InstallationSelector::Name(name) => *name == installation.name,
    }
}

/// A Project as an address names it: by its ID where another one of the
/// Store has its name.
fn part(project: &KnownProject, projects: &[KnownProject]) -> String {
    let named = projects.iter().filter(|it| it.name == project.name);
    if named.count() > 1 {
        return project.id.to_string();
    }
    project_part(&project.name, project.id)
}

/// Answer the script: one candidate per line. `false` leaves the word to it.
pub(crate) fn answer(words: &[String]) -> crate::error::Result<bool> {
    let (line, replaced) = match words {
        [bash, line, replaced] if bash == BASH => (Some(Line::read(line)), replaced.as_str()),
        _ => (None, ""),
    };
    let asked = asked(
        &crate::help::command(),
        line.as_ref().map_or(words, |line| &line.words),
    );
    if asked.kind.is_none() {
        return Ok(false);
    }
    let Some(known) = Known::read(&asked) else {
        return Ok(false);
    };
    let mut any = false;
    for candidate in known.candidates(&asked) {
        let candidate = format!("{}{candidate}", asked.before);
        let text = match &line {
            Some(line) => line.write(&candidate, replaced),
            None => Some(candidate),
        };
        if let Some(text) = text {
            crate::output::line(&text)?;
            any = true;
        }
    }
    Ok(any)
}

#[cfg(test)]
#[path = "candidates_tests.rs"]
mod tests;
