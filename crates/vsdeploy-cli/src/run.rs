//! What a command that reaches a server does around its own work, once
//! for all of them (D31, D33): find the working copy and where the command
//! acts ([`Site`]), open the one link to that Target ([`Stage`]), resolve
//! what the person named, say what the command acts on, ask if its policy
//! says so, and have its operations recorded in the context journal.
use crate::{
    confirm::{Asking, Policy, Weight},
    error::{CliError, Result},
    options::{OnInstallation, OnTarget},
    output::{self, Format},
    progress::Ui,
    render::Render,
    scope::{Chosen, Origin, Place, Scope, Sources, Variables},
};
use std::path::Path;
use vsdeploy_backends::manifest_definitions;
use vsdeploy_domain::{ReleaseId, RevisionId};
use vsdeploy_project as project;
use vsdeploy_protocol::{
    InstallationSelector, OperationView,
    selector::{Found, Lookup, ReleaseLabel, ReleaseLookup, RevisionLabel, RevisionLookup},
};
use vsdeploy_workspace::{
    home::Home,
    link::{Answer, Endpoint, Link},
    operations::{self, OperationAnswer},
    references::{self, BoundInstallation, BoundRelease, BoundRevision},
    releases,
    user::UserConfig,
    workdir::{
        WorkingCopy,
        context::{
            Change, Context, Entries, Entry, InstallationAt, Journal, ReleaseAt, RevisionAt,
        },
        copy::LocalCopy,
    },
};

/// The working copy of the Project the command runs in: the current
/// directory or the nearest parent with one, after `-C` changed into its
/// directory.
pub(crate) fn working_copy() -> Result<WorkingCopy> {
    let found = project::discover(Path::new("."), false, manifest_definitions())?;
    let name = found.name.parse()?;
    Ok(WorkingCopy::new(found.root, found.project_id, name)?)
}

/// What a command finds on this machine before it reaches a server: the
/// person's directories and settings, the working copy with its journal as
/// it is now, and the scope variables of the environment.
pub(crate) struct Site {
    pub(crate) home: Home,
    pub(crate) user: UserConfig,
    pub(crate) copy: WorkingCopy,
    pub(crate) journal: Journal,
    entries: Option<Entries>,
    variables: Variables,
}

impl Site {
    /// The site of the Project the command runs in. A journal that cannot
    /// be read is not used, and the command says so: every command works
    /// without it when its values are given (D31).
    pub(crate) fn find() -> Result<Self> {
        let copy = working_copy()?;
        let home = Home::from_environment()?;
        let user = UserConfig::load(&home.user_config())?;
        let journal = copy.journal()?;
        let entries = journal.read().unwrap_or_else(|error| {
            eprintln!("vsd: the context is not used: {error}");
            None
        });
        Ok(Self {
            home,
            user,
            copy,
            journal,
            entries,
            variables: Variables::read(),
        })
    }

    /// The journal as it was when the command started.
    pub(crate) fn entries(&self) -> Option<&Entries> {
        self.entries.as_ref()
    }

    fn top(&self) -> Option<u32> {
        self.entries()
            .and_then(Entries::top)
            .map(|entry| entry.serial)
    }

    /// Where a command acts, by what it names, the environment and the
    /// journal.
    pub(crate) fn place(&self, scope: &Scope<'_>) -> Result<Place> {
        let sources = Sources {
            journal: self.entries(),
            variables: &self.variables,
            unattended: scope.unattended,
        };
        Ok(sources.place(scope.on, scope.wanted, scope.object)?)
    }

    /// Where a value came from that the command did not say itself: the
    /// current context, another entry of the journal, a variable.
    fn origin(&self, origin: Origin) -> String {
        match origin {
            Origin::Written | Origin::Default => String::new(),
            Origin::Variable(variable) => format!(" ({variable})"),
            Origin::Entry(serial) if Some(serial) == self.top() => " (context)".to_owned(),
            Origin::Entry(serial) => format!(" (@{serial})"),
        }
    }
}

/// The scope options of a command of a Target, as a scope without an
/// Installation.
pub(crate) fn on_target(on: &OnTarget) -> OnInstallation {
    OnInstallation {
        on: on.clone(),
        installation: None,
    }
}

/// What a mutating command does, for the line it prints and the question
/// it may ask.
pub(crate) struct Action<'a> {
    /// The command as a person types it: "deploy", "config push".
    pub(crate) command: &'static str,
    pub(crate) weight: Weight,
    /// The Installation it acts on, if it is a command of one.
    pub(crate) installation: Option<&'a BoundInstallation>,
    /// Its object as a person knows it, with where it came from.
    pub(crate) object: Option<Chosen<String>>,
    pub(crate) yes: bool,
}

/// "Release 5 (1.0.1)".
pub(crate) fn release_label(label: &ReleaseLabel) -> String {
    crate::render::operations::release_name(label.sequence, &label.version)
}

/// "Revision #3 · Release 5 (1.0.1)".
pub(crate) fn revision_label(label: &RevisionLabel) -> String {
    format!(
        "Revision {} · {}",
        label.number,
        release_label(&label.release_label)
    )
}

/// A command at work on a Target: the link to its server, with where the
/// command acts and what it took from where.
pub(crate) struct Stage<'a> {
    pub(crate) ui: &'a Ui,
    pub(crate) site: Site,
    pub(crate) place: Place,
    pub(crate) link: Link,
}

impl<'a> Stage<'a> {
    /// Find where the command acts and reach that Target's server.
    pub(crate) async fn open(ui: &'a Ui, scope: Scope<'_>) -> Result<Stage<'a>> {
        let site = Site::find()?;
        let place = site.place(&scope)?;
        Self::at(ui, site, place).await
    }

    /// Reach the server of a place that is already known.
    pub(crate) async fn at(ui: &'a Ui, site: Site, place: Place) -> Result<Stage<'a>> {
        let endpoint = Endpoint::of(&site.home.remotes(), place.target.value.clone())?;
        let place = place.on_store(endpoint.store(), site.entries())?;
        let link = Link::open(endpoint, site.copy.project(), site.home.tickets())
            .await?
            .observed(ui.progress.clone());
        Ok(Self {
            ui,
            site,
            place,
            link,
        })
    }

    pub(crate) fn format(&self) -> Format {
        self.ui.format
    }

    /// The Installation the command acts on, as it was chosen.
    pub(crate) fn selector(&self) -> Result<InstallationSelector> {
        self.place
            .installation
            .as_ref()
            .map(|chosen| chosen.value.clone())
            .ok_or_else(|| CliError::Usage("the command names no Installation".into()))
    }

    /// The values the command did not say itself, for an error about them.
    fn taken(&self) -> Vec<String> {
        let mut taken = Vec::new();
        let mut note = |what: &str, origin: Origin| match origin {
            Origin::Written | Origin::Default => {}
            Origin::Variable(variable) => taken.push(format!("the {what} from {variable}")),
            Origin::Entry(serial) => taken.push(format!("the {what} from the context (@{serial})")),
        };
        note("Target", self.place.target.origin);
        if let Some(installation) = &self.place.installation {
            note("Installation", installation.origin);
        }
        taken
    }

    /// A reference the server did not find may be a stale value of the
    /// context: say which values came from where (D31).
    pub(crate) fn unresolved(
        &self,
        error: vsdeploy_workspace::WorkspaceError,
        object: Origin,
    ) -> CliError {
        let mut taken = self.taken();
        if let Origin::Entry(serial) = object {
            taken.push(format!("the object from the context (@{serial})"));
        }
        if taken.is_empty() || !matches!(error.code(), "not_found" | "ambiguous_prefix") {
            return error.into();
        }
        CliError::Unresolved {
            source: error,
            taken,
        }
    }

    /// Find everything the command names in one read snapshot (D35).
    pub(crate) async fn resolve<const N: usize>(
        &mut self,
        lookups: [Lookup; N],
        object: Origin,
    ) -> Result<[Found; N]> {
        match self.link.resolve(lookups).await {
            Ok(found) => Ok(found),
            Err(error) => Err(self.unresolved(error, object)),
        }
    }

    /// The command's Installation alone.
    pub(crate) async fn installation(&mut self) -> Result<BoundInstallation> {
        let lookup = Lookup::Installation(self.selector()?);
        let [found] = self.resolve([lookup], Origin::Written).await?;
        Ok(references::installation(found)?)
    }

    /// The command's Installation and a Revision of it, found together.
    pub(crate) async fn revision(
        &mut self,
        chosen: Chosen<RevisionLookup>,
    ) -> Result<(BoundInstallation, BoundRevision)> {
        let selector = self.selector()?;
        let lookups = [
            Lookup::Installation(selector.clone()),
            Lookup::Revision {
                installation: selector,
                revision: chosen.value,
            },
        ];
        let [installation, revision] = self.resolve(lookups, chosen.origin).await?;
        Ok((
            references::installation(installation)?,
            references::revision(revision)?,
        ))
    }

    /// The command's Installation and, if the command names one, a Release,
    /// found together.
    pub(crate) async fn release(
        &mut self,
        chosen: Option<Chosen<ReleaseLookup>>,
    ) -> Result<(BoundInstallation, Option<Chosen<BoundRelease>>)> {
        let Some(chosen) = chosen else {
            return Ok((self.installation().await?, None));
        };
        let lookups = [
            Lookup::Installation(self.selector()?),
            Lookup::Release(chosen.value),
        ];
        let [installation, release] = self.resolve(lookups, chosen.origin).await?;
        let release = Chosen {
            value: references::release(release)?,
            origin: chosen.origin,
        };
        Ok((references::installation(installation)?, Some(release)))
    }

    /// The configuration copy of an Installation in this working copy.
    pub(crate) fn copy(&self, installation: &BoundInstallation) -> Result<LocalCopy> {
        let target = self.link.target();
        Ok(self
            .site
            .copy
            .copy(target, installation.id, &installation.name)?)
    }

    /// The journal entry the command continues, if it is one of the Store
    /// the command acts on and, for a command of one Installation, of that
    /// Installation: the entry the command took its values from, else the
    /// newest that fits (switching takes what the journal last held there).
    fn continued(&self, installation: Option<&BoundInstallation>) -> Option<&Entry> {
        let store = self.link.endpoint().store();
        let fits = |entry: &Entry| {
            entry.store == store
                && installation.is_none_or(|bound| {
                    entry
                        .installation
                        .as_ref()
                        .is_some_and(|at| at.id == bound.id)
                })
        };
        let lineage = self.place.lineage().filter(|entry| fits(entry));
        lineage.or_else(|| self.site.entries().and_then(|entries| entries.newest(fits)))
    }

    /// The context the command's operations are recorded with: where it
    /// acts, and under that what the journal held there. The caller puts
    /// the object the command names.
    pub(crate) fn context(&self, installation: Option<&BoundInstallation>) -> Context {
        let target = self.link.target().clone();
        let store = self.link.endpoint().store();
        let mut context = self
            .continued(installation)
            .map_or_else(|| Context::of(target.clone(), store), Entry::context);
        context.target = target;
        if let Some(bound) = installation {
            context.installation = Some(InstallationAt {
                id: bound.id,
                name: bound.name.clone(),
            });
        }
        context
    }

    /// The line a mutating command prints before it changes anything: what
    /// it acts on, and where each value came from that it did not say.
    pub(crate) fn acting(&self, action: &Action<'_>) -> String {
        let site = &self.site;
        let mut parts = vec![action.command.to_owned()];
        if let (Some(bound), Some(chosen)) = (action.installation, &self.place.installation) {
            parts.push(format!("of {}{}", bound.name, site.origin(chosen.origin)));
        }
        let target = &self.place.target;
        parts.push(format!("on {}{}", target.value, site.origin(target.origin)));
        if let Some(object) = &action.object {
            parts.push(format!("· {}{}", object.value, site.origin(object.origin)));
        }
        parts.join(" ")
    }

    /// The question the command asks, by the person's setting, the Target
    /// and where the command's values came from.
    pub(crate) fn asking(&self, action: &Action<'_>) -> Asking {
        let origins = [
            Some(self.place.target.origin),
            self.place.installation.as_ref().map(|chosen| chosen.origin),
            action.object.as_ref().map(|chosen| chosen.origin),
        ];
        let policy = Policy {
            weight: action.weight,
            setting: self.site.user.confirm,
            protected: self.link.endpoint().protected(),
            explicit: origins.into_iter().flatten().all(Origin::explicit),
            yes: action.yes,
        };
        Asking {
            question: policy.question(action.installation.is_some()),
            name: action.installation.map(|bound| bound.name.clone()),
            target: self.place.target.value.to_string(),
            what: self.acting(action),
        }
    }

    /// Record the operations the command sends from here on with
    /// `context` (D31).
    pub(crate) fn record(&self, context: Context) {
        self.ui.progress.record(self.site.journal.clone(), context);
    }

    /// Make `context` the current one without an operation: what `config
    /// init` and `config pull` do, which choose what the local copy holds.
    /// A journal that cannot be written warns and fails nothing.
    pub(crate) fn chose(&self, context: Context) {
        let change = Change::Use {
            context,
            operation: None,
        };
        if let Err(error) = self.site.journal.apply(&[change], false) {
            eprintln!("vsd: cannot record the context: {error}");
        }
    }

    /// Before a mutating command changes anything: say what it acts on,
    /// ask if its policy says so, and record its operations with `context`.
    pub(crate) fn begin(&self, action: &Action<'_>, context: Context) -> Result<()> {
        eprintln!("{}", self.acting(action));
        self.asking(action).ask()?;
        self.record(context);
        Ok(())
    }

    /// End the command with its answer.
    pub(crate) async fn finish<T: Render>(self, value: T) -> Result<()> {
        let format = self.format();
        output::result(&closed(self.link, value).await, format)
    }

    /// End a command that sent one operation: one that was waited for and
    /// did not succeed is also an error; one that was not waited for prints
    /// its ID and how to follow it.
    pub(crate) async fn sent(self, answer: OperationAnswer, waited: bool) -> Result<()> {
        let operation = answer.operation.clone();
        self.sent_as(answer, operation, waited).await
    }

    /// [`Stage::sent`] for a command whose answer says more than its
    /// operation.
    pub(crate) async fn sent_as<T: Render>(
        self,
        value: T,
        operation: OperationView,
        waited: bool,
    ) -> Result<()> {
        let format = self.format();
        let answer = closed(self.link, value).await;
        if waited {
            operations::into_outcome(&answer.target, OperationAnswer { operation })?;
            return output::result(&answer, format);
        }
        if let Format::Text | Format::Wide = format {
            let id = operation.operation;
            let style = output::presentation().style(format == Format::Wide);
            println!("{}", style.id(id));
            eprintln!("Follow with `vsd operation show {id} --wait`");
            return Ok(());
        }
        output::result(&answer, format)
    }

    /// A Release as the journal keeps it; `known` saves asking the server
    /// when it already names this Release.
    pub(crate) async fn release_at(
        &mut self,
        id: ReleaseId,
        known: Option<ReleaseAt>,
    ) -> Result<ReleaseAt> {
        if let Some(known) = known.filter(|known| known.id == id) {
            return Ok(known);
        }
        let detail = releases::show(&mut self.link, id).await?;
        Ok(ReleaseAt {
            id,
            number: detail.summary.sequence,
            version: detail.summary.version,
        })
    }
}

/// End a command's session and keep its answer. The server answered what
/// the command asked; a session that did not end cleanly afterwards is a
/// warning next to the answer, never an error instead of it.
pub(crate) async fn closed<T>(link: Link, value: T) -> Answer<T> {
    let closed = link.close(value).await;
    if let Some(error) = closed.unclean {
        eprintln!(
            "vsd: the session did not end cleanly, after the answer below was received: {error}"
        );
    }
    closed.answer
}

/// A resolved Release as the journal keeps it.
pub(crate) fn release_at(release: &BoundRelease) -> ReleaseAt {
    ReleaseAt {
        id: release.id,
        number: release.label.sequence,
        version: release.label.version.clone(),
    }
}

/// `context` with a resolved Revision and its Release as its objects.
pub(crate) fn with_revision(
    mut context: Context,
    id: RevisionId,
    label: &RevisionLabel,
) -> Context {
    context.revision = Some(RevisionAt {
        id,
        number: label.number,
    });
    context.release = Some(ReleaseAt {
        id: label.release,
        number: label.release_label.sequence,
        version: label.release_label.version.clone(),
    });
    context
}
