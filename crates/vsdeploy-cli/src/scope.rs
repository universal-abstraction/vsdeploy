//! Which value a command uses (D31, D34), decided before the server is
//! asked. Highest first: the value written in the command; an `@` form
//! written in the command; an environment variable (`VSD_TARGET`,
//! `VSD_INSTALLATION`); the top of the context journal. A written or
//! environment ancestor that differs from the top stops the top for what
//! lies under it, and a value taken from an entry brings its ancestors from
//! the same entry.
//!
//! This module only chooses; the one `Resolve` of the command then finds
//! what was chosen, and a stale choice fails there with the server's error.
use crate::{
    address::ProjectAddress,
    options::{At, OnInstallation, Written},
};
use vsdeploy_domain::{IdPrefix, ReleaseRef, RevisionRef, StoreId};
use vsdeploy_protocol::{
    InstallationSelector,
    selector::{ReleaseLookup, RevisionLookup},
};
use vsdeploy_workspace::{
    target::Target,
    workdir::context::{Entries, Entry, InstallationAt},
};

pub(crate) const TARGET_VARIABLE: &str = "VSD_TARGET";
pub(crate) const INSTALLATION_VARIABLE: &str = "VSD_INSTALLATION";

/// Why a command does not know where to act.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum ScopeError {
    #[error("no Target: {0}")]
    NoTarget(&'static str),
    #[error("no Installation: {hint}{known}")]
    NoInstallation { hint: &'static str, known: String },
    /// A removing command with `--yes` reads nothing from the journal, so
    /// an unattended removal never depends on local state (D31).
    #[error(
        "with --yes a removing command takes nothing from the context: write the value instead of an `@` form"
    )]
    Unattended,
    /// The journal recorded the Target for another Store than its Remote
    /// profile names now.
    #[error(
        "@{serial} was recorded for another Store than the profile of {target} names now; write the values, or choose again with `vsd context use {target}`"
    )]
    StoreChanged { serial: u32, target: Target },
    /// The command's object is required, or the context has none for it.
    #[error("name the {what}: the context has none for {place}")]
    NoObject { what: &'static str, place: String },
    #[error(
        "an `@` form reads the context, and this working copy has none; run `vsd context use REMOTE/STORE`"
    )]
    NoJournal,
    #[error("the context has no entry @{0}; see `vsd context list`")]
    NoEntry(u32),
    #[error("the context is empty; run `vsd context use REMOTE/STORE`")]
    Empty,
    #[error("no entry of the context has {what}{under}{nearest}")]
    NothingFits {
        what: &'static str,
        under: String,
        nearest: String,
    },
    #[error("@{serial} has no {what}")]
    Missing { serial: u32, what: &'static str },
    #[error("@{serial} is {entry}, but the command names {named}")]
    Mismatch {
        serial: u32,
        entry: String,
        named: String,
    },
    #[error("{option} and {address} name different Stores; leave one of them out")]
    TwoTargets { option: String, address: String },
    #[error("-t takes no `@` form next to a whole address, which names the Store {0}")]
    AtBesideAddress(Target),
    /// The context belongs to the Project of the directory (D61).
    #[error(
        "an `@` form reads the context of this directory's Project, and {0} is not in it; write the value"
    )]
    AtElsewhere(String),
    #[error("invalid input: {0}")]
    Address(String),
    /// Outside a Project nothing says which Installation is meant.
    #[error(
        "no Installation: outside a Project name one, as PROJECT/INSTALLATION; `vsd status` lists them all"
    )]
    Nameless,
    /// Outside a Project nothing says which one is meant.
    #[error(
        "no Project: outside a Project name one, with -p PROJECT or -p REMOTE/STORE/PROJECT; `vsd status` lists them all"
    )]
    Projectless,
    #[error("-p and {0} both name a Project; leave -p out")]
    TwoProjects(String),
    /// A command that needs the files or the context of its Project.
    #[error(
        "this command works in the directory of its Project, and {0} is in another one; go there, or pass -C DIR. An Installation of this directory's Project needs its name alone"
    )]
    AnotherProject(String),
    #[error("{variable}={value:?}: {reason}")]
    Variable {
        variable: &'static str,
        value: String,
        reason: String,
    },
}

impl ScopeError {
    /// None is chosen; `known` says which there are.
    pub(crate) fn not_chosen(known: String) -> Self {
        Self::NoInstallation {
            hint: INSTALLATION_HINT,
            known,
        }
    }

    /// The error's code in the JSON document and after `Error [`.
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::NoTarget(_) => "target_not_selected",
            Self::NoInstallation { .. } | Self::Nameless => "installation_not_selected",
            Self::Projectless => "project_not_selected",
            Self::NoObject { .. } => "object_not_selected",
            Self::Variable { .. }
            | Self::TwoTargets { .. }
            | Self::TwoProjects(_)
            | Self::AtBesideAddress(_)
            | Self::Address(_) => "invalid_input",
            Self::AnotherProject(_) => "another_project",
            Self::NoJournal
            | Self::NoEntry(_)
            | Self::Empty
            | Self::NothingFits { .. }
            | Self::Missing { .. }
            | Self::Mismatch { .. }
            | Self::AtElsewhere(_)
            | Self::Unattended
            | Self::StoreChanged { .. } => "context",
        }
    }
}

/// Where a value a command used came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    /// Written in the command as a value.
    Written,
    /// The command's own default, which the server finds: the newest
    /// Revision, the prepared Plan.
    Default,
    /// An environment variable.
    Variable(&'static str),
    /// The context journal: the entry with this serial.
    Entry(u32),
    /// The only Store the Remote profiles of this machine list.
    Only,
    /// Found on a server for the Project that was named: the Store that has
    /// it, or the only Installation of it.
    Found,
}
impl Origin {
    /// Whether the command itself says the value, or no other was possible:
    /// a person need not be asked whether they meant it.
    pub(crate) fn explicit(self) -> bool {
        match self {
            Self::Written | Self::Default | Self::Only => true,
            Self::Variable(_) | Self::Entry(_) | Self::Found => false,
        }
    }
}

/// A value with where it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Chosen<T> {
    pub(crate) value: T,
    pub(crate) origin: Origin,
}
impl<T> Chosen<T> {
    pub(crate) fn written(value: T) -> Self {
        Self {
            value,
            origin: Origin::Written,
        }
    }
    /// The default of a command that names nothing.
    pub(crate) fn default(value: T) -> Self {
        Self {
            value,
            origin: Origin::Default,
        }
    }
    fn entry(value: T, entry: &Entry) -> Self {
        Self {
            value,
            origin: Origin::Entry(entry.serial),
        }
    }
}

/// What the environment says about the scope; an empty variable is unset.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Variables {
    /// `VSD_TARGET`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) target: Option<String>,
    /// `VSD_INSTALLATION`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) installation: Option<String>,
}
impl Variables {
    pub(crate) fn read() -> Self {
        let variable = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
        Self {
            target: variable(TARGET_VARIABLE),
            installation: variable(INSTALLATION_VARIABLE),
        }
    }
}

/// The field of an entry an `@` form names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Field {
    Target,
    Installation,
    Release,
    Revision,
    Operation,
}
impl Field {
    fn what(self) -> &'static str {
        match self {
            Self::Target => "Target",
            Self::Installation => "Installation",
            Self::Release => "Release",
            Self::Revision => "Revision",
            Self::Operation => "operation",
        }
    }
    fn of(self, entry: &Entry) -> bool {
        match self {
            Self::Target => true,
            Self::Installation => entry.installation.is_some(),
            Self::Release => entry.release.is_some(),
            Self::Revision => entry.revision.is_some(),
            Self::Operation => entry.operation.is_some(),
        }
    }
    /// Whether the field lies under an Installation.
    fn under_installation(self) -> bool {
        match self {
            Self::Revision => true,
            Self::Target | Self::Installation | Self::Release | Self::Operation => false,
        }
    }
}

/// Whether a selector names the Installation an entry has.
fn selects(selector: &InstallationSelector, at: Option<&InstallationAt>) -> bool {
    let Some(at) = at else {
        return false;
    };
    match selector {
        InstallationSelector::Id(id) => *id == at.id,
        InstallationSelector::Prefix(prefix) => prefix.matches(at.id.as_uuid()),
        InstallationSelector::Name(name) => *name == at.name,
    }
}

/// Where an entry is, for a message: "web on prod/main".
fn whereabouts(entry: &Entry) -> String {
    match &entry.installation {
        Some(at) => format!("{} on {}", at.name, entry.target),
        None => entry.target.to_string(),
    }
}

/// An entry in a few words, for a message: "@7 web on prod/main".
pub(crate) fn brief(entry: &Entry) -> String {
    format!("@{} {}", entry.serial, whereabouts(entry))
}

/// Whether a command needs an Installation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wanted {
    /// The command acts on a Target.
    Target,
    /// The command acts on a Project.
    Project,
    /// The command acts on one Installation.
    Installation,
    /// The command acts on a Project and may be narrowed to an Installation, which never comes
    /// from the top of the journal (a filter is asked for, not implied).
    Filter,
}

/// What a command says about where it acts.
#[derive(Clone, Copy)]
pub(crate) struct Scope<'a> {
    pub(crate) on: &'a OnInstallation,
    pub(crate) wanted: Wanted,
    /// `-p`, on a command that acts on a whole Project.
    pub(crate) project: Option<&'a ProjectAddress>,
    /// The `@` form of the command's own object, with the field it names.
    pub(crate) object: Option<(At, Field)>,
    /// A removing command with `--yes`: nothing comes from the journal.
    pub(crate) unattended: bool,
}
impl<'a> Scope<'a> {
    /// A command of one Installation.
    pub(crate) fn installation(on: &'a OnInstallation) -> Self {
        Self {
            on,
            wanted: Wanted::Installation,
            project: None,
            object: None,
            unattended: false,
        }
    }
    /// A command of a Target; `on` names no Installation.
    pub(crate) fn target(on: &'a OnInstallation) -> Self {
        Self {
            wanted: Wanted::Target,
            ..Self::installation(on)
        }
    }
    /// A command of a whole Project; `on` names no Installation.
    pub(crate) fn project(on: &'a OnInstallation, project: Option<&'a ProjectAddress>) -> Self {
        Self {
            wanted: Wanted::Project,
            project,
            ..Self::installation(on)
        }
    }
    /// A command of a whole Project that `-i` may narrow.
    pub(crate) fn filter(on: &'a OnInstallation, project: Option<&'a ProjectAddress>) -> Self {
        Self {
            wanted: Wanted::Filter,
            ..Self::project(on, project)
        }
    }
    #[must_use]
    pub(crate) fn object(self, at: Option<At>, field: Field) -> Self {
        Self {
            object: at.map(|at| (at, field)),
            ..self
        }
    }
    #[must_use]
    pub(crate) fn unattended(self, yes: bool) -> Self {
        Self {
            unattended: yes,
            ..self
        }
    }
}

/// What a command itself names in the Project of its directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct On {
    pub(crate) target: Option<Written<Target>>,
    pub(crate) installation: Option<Written<InstallationSelector>>,
}

/// Where a command acts, as far as local sources say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) target: Chosen<Target>,
    pub(crate) installation: Option<Chosen<InstallationSelector>>,
    /// The entry the command's object may come from: the one an `@` form
    /// named, else the top while every chosen ancestor agrees with it.
    lineage: Option<Entry>,
    /// The object's `@` form named this entry.
    object: Option<Entry>,
    /// The Project, when it is not the directory's: as an address names it.
    project: Option<String>,
}

/// The local sources of a command's scope.
#[derive(Clone, Debug)]
pub(crate) struct Sources<'a> {
    pub(crate) journal: Option<&'a Entries>,
    pub(crate) variables: FromVariables,
    /// A removing command with `--yes`: nothing comes from the journal.
    pub(crate) unattended: bool,
}

const TARGET_HINT: &str =
    "pass -t REMOTE/STORE, set VSD_TARGET, or choose one with `vsd context use REMOTE/STORE`";
const INSTALLATION_HINT: &str = "pass -i INSTALLATION, set VSD_INSTALLATION, or choose one with `vsd context use -i INSTALLATION`; `vsd installation create NAME` makes the first one";
const UNATTENDED_TARGET: &str = "with --yes a removing command takes nothing from the context; pass -t REMOTE/STORE or set VSD_TARGET";
const UNATTENDED_INSTALLATION: &str = "with --yes a removing command takes nothing from the context; pass -i INSTALLATION or set VSD_INSTALLATION";

/// The ancestors a command names: written, or from the environment.
#[derive(Default)]
struct Named {
    target: Option<Target>,
    installation: Option<InstallationSelector>,
}

impl Sources<'_> {
    fn entries(&self) -> Result<&Entries, ScopeError> {
        if self.unattended {
            return Err(ScopeError::Unattended);
        }
        self.journal.ok_or(ScopeError::NoJournal)
    }

    /// The current context, for a command that may take from it.
    fn top(&self) -> Option<&Entry> {
        self.journal
            .filter(|_| !self.unattended)
            .and_then(Entries::top)
    }

    /// The entry an `@` form names for `field`. A smart `@` is the newest
    /// entry under the ancestors the command names, written or from the
    /// variables (`named`); `@0` and `@N` bring their own ancestors, and only
    /// a written one that differs is an error (`written`): an `@` form
    /// written in the command is stronger than a variable (D31).
    fn entry(
        &self,
        at: At,
        field: Field,
        named: &Named,
        written: &Named,
    ) -> Result<&Entry, ScopeError> {
        let entries = self.entries()?;
        // The named ancestors of the field: a Release and an operation
        // belong to the Target, a Revision to its Installation too (D31).
        let fits = |entry: &Entry, named: &Named| {
            named
                .target
                .as_ref()
                .is_none_or(|target| entry.target == *target)
                && (!field.under_installation()
                    || named
                        .installation
                        .as_ref()
                        .is_none_or(|selector| selects(selector, entry.installation.as_ref())))
        };
        let entry = match at {
            At::Top => entries.top().ok_or(ScopeError::Empty)?,
            At::Serial(serial) => entries.serial(serial).ok_or(ScopeError::NoEntry(serial))?,
            At::Smart => {
                return entries
                    .newest(|entry| field.of(entry) && fits(entry, named))
                    .ok_or_else(|| nothing_fits(entries, field, named));
            }
        };
        if !field.of(entry) {
            return Err(ScopeError::Missing {
                serial: entry.serial,
                what: field.what(),
            });
        }
        if !fits(entry, written) {
            return Err(ScopeError::Mismatch {
                serial: entry.serial,
                entry: whereabouts(entry),
                named: spelled(written),
            });
        }
        Ok(entry)
    }

    /// The Target a command writes: a value or an `@` form.
    fn named_target(&self, on: &On) -> Result<Option<Chosen<Target>>, ScopeError> {
        Ok(match &on.target {
            Some(Written::Value(target)) => Some(Chosen::written(target.clone())),
            Some(Written::At(at)) => {
                let none = Named::default();
                let entry = self.entry(*at, Field::Target, &none, &none)?;
                Some(Chosen::entry(entry.target.clone(), entry))
            }
            None => None,
        })
    }

    /// The Installation a command writes, with the entry an `@` form took
    /// it from.
    fn named_installation(
        &self,
        on: &On,
        named: &Named,
        written: &Named,
    ) -> Result<(Option<Chosen<InstallationSelector>>, Option<&Entry>), ScopeError> {
        Ok(match &on.installation {
            Some(Written::Value(selector)) => (Some(Chosen::written(selector.clone())), None),
            Some(Written::At(at)) => {
                let entry = self.entry(*at, Field::Installation, named, written)?;
                (entry_installation(entry), Some(entry))
            }
            None => (None, None),
        })
    }

    /// Where a command acts. `object` is the `@` form of the command's own
    /// object, if it was written as one, with the field it names.
    pub(crate) fn place(
        &self,
        on: &On,
        wanted: Wanted,
        object: Option<(At, Field)>,
    ) -> Result<Place, ScopeError> {
        // A filter is asked for, never implied.
        let mut variables = self.variables.clone();
        variables.installation = variables
            .installation
            .filter(|_| wanted == Wanted::Installation);
        let target = self.named_target(on)?;
        let mut written = Named {
            target: value(target.as_ref()),
            installation: None,
        };
        let mut named = Named {
            target: written
                .target
                .clone()
                .or_else(|| value(variables.target.as_ref())),
            installation: None,
        };
        let (installation, anchor) = self.named_installation(on, &named, &written)?;
        // An Installation taken from an entry brings its Target, as strong
        // as a written one: the object's entry must be on it.
        if let Some(entry) = anchor {
            let target = written.target.get_or_insert_with(|| entry.target.clone());
            named.target = Some(target.clone());
        }
        written.installation = value(installation.as_ref());
        named.installation = written
            .installation
            .clone()
            .or_else(|| value(variables.installation.as_ref()));
        // The object's own `@` form: its entry gives the ancestors that are
        // still open.
        let object = match object {
            Some((at, field)) => Some((self.entry(at, field, &named, &written)?, field)),
            None => None,
        };
        let draft = Draft {
            target,
            installation,
            anchor,
            object,
            variables,
        };
        self.complete(draft, wanted)
    }

    /// Fill what the command left open: from the entry an `@` form named,
    /// then from the variables, else from the top while the chosen
    /// ancestors agree with it.
    fn complete(&self, draft: Draft<'_>, wanted: Wanted) -> Result<Place, ScopeError> {
        let Draft {
            target,
            mut installation,
            anchor,
            object,
            variables,
        } = draft;
        if installation.is_none() && matches!(wanted, Wanted::Installation | Wanted::Filter) {
            installation = object
                .filter(|(_, field)| field.under_installation())
                .and_then(|(entry, _)| entry_installation(entry));
        }
        if installation.is_none() {
            installation = variables.installation;
        }
        let object = object.map(|(entry, _)| entry);
        // The Target comes from the Installation's entry first: the
        // object's entry is on the same Target (`place`).
        let target_entry = anchor.or(object);
        let anchor = object.or(anchor);
        let top = self.top();
        let (no_target, no_installation) = if self.unattended {
            (UNATTENDED_TARGET, UNATTENDED_INSTALLATION)
        } else {
            (TARGET_HINT, INSTALLATION_HINT)
        };
        let from_entry = |entry: &Entry| Chosen::entry(entry.target.clone(), entry);
        let target = match (target, target_entry.map(from_entry), variables.target) {
            (Some(target), _, _) | (None, Some(target), _) | (None, None, Some(target)) => target,
            (None, None, None) => top.map(from_entry).ok_or(ScopeError::NoTarget(no_target))?,
        };
        // The top still speaks for what lies under the Target only while
        // the Target is the top's.
        let top = top.filter(|entry| entry.target == target.value);
        if installation.is_none() && wanted == Wanted::Installation {
            installation = Some(top.and_then(entry_installation).ok_or_else(|| {
                ScopeError::NoInstallation {
                    hint: no_installation,
                    known: known_installations(
                        self.journal.filter(|_| !self.unattended),
                        &target.value,
                    ),
                }
            })?);
        }
        let agrees = |entry: &&Entry| match (&installation, wanted) {
            (Some(chosen), _) => selects(&chosen.value, entry.installation.as_ref()),
            (None, Wanted::Target | Wanted::Project | Wanted::Filter) => true,
            (None, Wanted::Installation) => false,
        };
        Ok(Place {
            lineage: anchor.or(top.filter(agrees)).cloned(),
            object: object.cloned(),
            project: None,
            target,
            installation,
        })
    }
}

/// What a command names itself, before the context fills the rest.
struct Draft<'a> {
    target: Option<Chosen<Target>>,
    installation: Option<Chosen<InstallationSelector>>,
    /// The entry the Installation's `@` form named.
    anchor: Option<&'a Entry>,
    /// The entry the object's `@` form named, and the field it named.
    object: Option<(&'a Entry, Field)>,
    /// What the variables name, for what is still open.
    variables: FromVariables,
}

/// The values of the variables, weaker than anything written (D31).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FromVariables {
    pub(crate) target: Option<Chosen<Target>>,
    pub(crate) installation: Option<Chosen<InstallationSelector>>,
}

/// The value of a choice, if one was made.
fn value<T: Clone>(chosen: Option<&Chosen<T>>) -> Option<T> {
    chosen.map(|chosen| chosen.value.clone())
}

fn entry_installation(entry: &Entry) -> Option<Chosen<InstallationSelector>> {
    entry
        .installation
        .as_ref()
        .map(|at| Chosen::entry(InstallationSelector::Id(at.id), entry))
}

/// What the command names, for a message: "web on prod/main".
fn spelled(named: &Named) -> String {
    let installation = named.installation.as_ref().map(|selector| match selector {
        InstallationSelector::Id(id) => id.to_string(),
        InstallationSelector::Prefix(prefix) => prefix.to_string(),
        InstallationSelector::Name(name) => name.to_string(),
    });
    match (installation, &named.target) {
        (Some(installation), Some(target)) => format!("{installation} on {target}"),
        (Some(installation), None) => installation,
        (None, Some(target)) => target.to_string(),
        (None, None) => String::new(),
    }
}

/// " of web on prod/main", " on prod/main": the ancestors an entry must
/// have to fit.
fn under(named: &Named) -> String {
    match (&named.installation, &named.target) {
        (Some(_), _) => format!(" of {}", spelled(named)),
        (None, Some(_)) => format!(" on {}", spelled(named)),
        (None, None) => String::new(),
    }
}

fn nearest(entries: &Entries) -> String {
    let listed: Vec<String> = entries.all().iter().take(3).map(brief).collect();
    if listed.is_empty() {
        String::new()
    } else {
        format!("; the newest entries are {}", listed.join(", "))
    }
}

fn nothing_fits(entries: &Entries, field: Field, named: &Named) -> ScopeError {
    ScopeError::NothingFits {
        what: match field {
            Field::Target => "a Target",
            Field::Installation => "an Installation",
            Field::Release => "a Release",
            Field::Revision => "a Revision",
            Field::Operation => "an operation",
        },
        under: under(named),
        nearest: nearest(entries),
    }
}

/// The Installations the context knows on a Target, for the message of a
/// command that has none.
fn known_installations(journal: Option<&Entries>, target: &Target) -> String {
    let mut known: Vec<String> = Vec::new();
    for entry in journal.map_or(&[][..], Entries::all) {
        let name = entry.installation.as_ref().map(|at| at.name.to_string());
        if let Some(name) = name
            && entry.target == *target
            && !known.contains(&name)
        {
            known.push(name);
        }
    }
    known.truncate(5);
    if known.is_empty() {
        String::new()
    } else {
        format!("; the context knows {} on {target}", known.join(", "))
    }
}

/// How a command's object is taken when it is not written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unwritten {
    /// From the context; a command that needs it fails without one.
    Context,
    /// Never from the context: the default the command names.
    Default,
}

impl Place {
    /// A place outside the directory's Project, which the context says
    /// nothing about.
    pub(crate) fn elsewhere(
        target: Chosen<Target>,
        project: &str,
        installation: Option<Chosen<InstallationSelector>>,
    ) -> Self {
        Self {
            project: Some(project.to_owned()),
            installation,
            ..Self::store(target)
        }
    }

    /// A Store alone, outside of every Project.
    pub(crate) fn store(target: Chosen<Target>) -> Self {
        Self {
            target,
            installation: None,
            lineage: None,
            object: None,
            project: None,
        }
    }

    /// The entry the command continues: what lies under its scope there is
    /// the context of the command.
    pub(crate) fn lineage(&self) -> Option<&Entry> {
        self.lineage.as_ref()
    }

    /// Check the place against the Store its Target's profile names. An
    /// entry recorded for another Store says nothing about this one: a
    /// value taken from it is an error, and what was only implied by it is
    /// dropped.
    pub(crate) fn on_store(
        mut self,
        store: StoreId,
        journal: Option<&Entries>,
    ) -> Result<Self, ScopeError> {
        let recorded = |serial: u32| {
            journal
                .and_then(|entries| entries.serial(serial))
                .map(|entry| entry.store)
        };
        let origins = [
            Some(self.target.origin),
            self.installation.as_ref().map(|chosen| chosen.origin),
            self.object
                .as_ref()
                .map(|entry| Origin::Entry(entry.serial)),
        ];
        for origin in origins.into_iter().flatten() {
            if let Origin::Entry(serial) = origin
                && recorded(serial).is_some_and(|other| other != store)
            {
                return Err(ScopeError::StoreChanged {
                    serial,
                    target: self.target.value.clone(),
                });
            }
        }
        self.lineage = self.lineage.filter(|entry| entry.store == store);
        Ok(self)
    }

    /// Where the command acts, for a message.
    pub(crate) fn describe(&self) -> String {
        match &self.installation {
            Some(Chosen {
                value: InstallationSelector::Name(name),
                ..
            }) => format!("{name} on {}", self.target.value),
            Some(_) | None => self.whole(),
        }
    }

    /// The Store with the Project that is not the directory's:
    /// "box/main/app", or "box/main".
    pub(crate) fn whole(&self) -> String {
        match &self.project {
            Some(project) => format!("{}/{project}", self.target.value),
            None => self.target.value.to_string(),
        }
    }

    /// The entry the command's object comes from when it is not written as
    /// a value.
    fn source(&self, written_at: bool, unwritten: Unwritten) -> Option<&Entry> {
        if written_at {
            return self.object.as_ref();
        }
        match unwritten {
            Unwritten::Context => self.lineage.as_ref(),
            Unwritten::Default => None,
        }
    }

    /// The Revision a command names, as the lookup of its Installation.
    pub(crate) fn revision(
        &self,
        written: Option<&Written<RevisionRef>>,
        unwritten: Unwritten,
    ) -> Option<Chosen<RevisionLookup>> {
        if let Some(Written::Value(revision)) = written {
            return Some(Chosen::written(RevisionLookup::Named(revision.clone())));
        }
        let entry = self.source(written.is_some(), unwritten)?;
        let id = whole(entry.revision.as_ref()?.id)?;
        Some(Chosen::entry(
            RevisionLookup::Named(RevisionRef::Id(id)),
            entry,
        ))
    }

    /// The Release a command names.
    pub(crate) fn release(
        &self,
        written: Option<&Written<ReleaseRef>>,
        unwritten: Unwritten,
    ) -> Option<Chosen<ReleaseLookup>> {
        if let Some(Written::Value(release)) = written {
            return Some(Chosen::written(ReleaseLookup::Named(release.clone())));
        }
        let entry = self.source(written.is_some(), unwritten)?;
        let id = whole(entry.release.as_ref()?.id)?;
        Some(Chosen::entry(
            ReleaseLookup::Named(ReleaseRef::Id(id)),
            entry,
        ))
    }

    /// The operation a command names: written, or the last one sent with
    /// the context.
    pub(crate) fn operation(
        &self,
        written: Option<&Written<IdPrefix>>,
        unwritten: Unwritten,
    ) -> Option<Chosen<IdPrefix>> {
        if let Some(Written::Value(operation)) = written {
            return Some(Chosen::written(operation.clone()));
        }
        let entry = self.source(written.is_some(), unwritten)?;
        Some(Chosen::entry(whole(entry.operation?)?, entry))
    }

    /// The Installation the command names as its own object
    /// (`installation show [INSTALLATION]`), else the context's.
    pub(crate) fn required<T>(
        &self,
        chosen: Option<Chosen<T>>,
        what: &'static str,
    ) -> Result<Chosen<T>, ScopeError> {
        chosen.ok_or_else(|| ScopeError::NoObject {
            what,
            place: self.describe(),
        })
    }
}

/// A whole ID as the reference a lookup takes.
fn whole(id: impl std::fmt::Display) -> Option<IdPrefix> {
    id.to_string().parse().ok()
}

#[cfg(test)]
#[path = "scope_tests.rs"]
mod tests;
