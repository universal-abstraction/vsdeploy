//! What a command that reaches a server does around its own work, once
//! for all of them (D31, D33): find the working copy and where the command
//! acts ([`Site`]), open the one link to that Target ([`Stage`]), resolve
//! what the person named, say what the command acts on, ask if its policy
//! says so, and have its operations recorded in the context journal.
use crate::{
    address::{Own, Settled, settle},
    confirm::{Asking, Policy, Weight},
    elsewhere::{self, Effect, Seeking, Sought},
    error::{CliError, Result},
    options::{OnInstallation, OnTarget},
    output::{self, Format},
    progress::Ui,
    render::Render,
    scope::{Chosen, Origin, Place, Scope, ScopeError, Sources, Variables, Wanted},
};
use std::path::Path;
use vsdeploy_domain::{ReleaseId, RevisionId, operation::OperationKind};
use vsdeploy_project::{self as project, DiscoveryError, ProjectError};
use vsdeploy_protocol::{
    InstallationSelector, OperationView,
    selector::{Found, Lookup, ReleaseLabel, ReleaseLookup, RevisionLabel, RevisionLookup},
};
use vsdeploy_workspace::{
    fleet::Fleet,
    home::Home,
    link::{Endpoint, Link},
    operations::{self, OperationAnswer},
    references::{self, BoundInstallation, BoundRelease, BoundRevision},
    releases,
    remote::Remotes,
    target::{InstallationOn, project_part},
    user::UserConfig,
    workdir::{
        WorkingCopy,
        context::{
            Change, Context, Entries, InstallationAt, Journal, ReleaseAt, RevisionAt, continued,
        },
        copy::LocalCopy,
    },
};

/// The working copy of the Project the command runs in: the current
/// directory or the nearest parent with one, after `-C` changed into its
/// directory. Its identity is enough: a manifest that is being edited does
/// not stand in the way of a command that reads none of it. With it comes the
/// name the manifest gives the Project, if it can be read.
pub(crate) fn here() -> Result<(WorkingCopy, Option<String>)> {
    let found = project::locate(Path::new("."))?;
    let copy = WorkingCopy::new(found.root, found.project_id)?;
    Ok((copy, found.name))
}

/// What a command knows before it is settled whose context it may read: the
/// person's directories and settings, and the Project of its directory.
/// Another Project's address must not depend on what is under `.vsd/` here.
pub(crate) struct Ground {
    pub(crate) home: Home,
    user: UserConfig,
    here: Option<(WorkingCopy, Option<String>)>,
}
impl Ground {
    fn new(here: Option<(WorkingCopy, Option<String>)>) -> Result<Self> {
        let home = Home::from_environment()?;
        let user = UserConfig::load(&home.user_config())?;
        Ok(Self { home, user, here })
    }

    /// The Project of the current directory, or none outside of one.
    pub(crate) fn anywhere() -> Result<Self> {
        match here() {
            Ok(here) => Self::new(Some(here)),
            Err(error) if outside(&error) => Self::new(None),
            Err(error) => Err(error),
        }
    }

    /// Whether a command acts in the directory's Project or in another one.
    pub(crate) fn settle(&self, scope: &Scope<'_>) -> Result<Settled> {
        let own = self.here.as_ref().map(|(copy, name)| Own {
            id: copy.project(),
            name: name.as_deref(),
        });
        Ok(settle(scope, &Variables::read(), own)?)
    }

    /// The site, with the journal of the directory's Project. One that
    /// cannot be read is not used, and the command says so: every command
    /// works without it when its values are given (D31).
    pub(crate) fn site(self) -> Result<Site> {
        let Self { home, user, here } = self;
        let work = match here {
            Some((copy, name)) => {
                let journal = copy.journal()?;
                Some(Work {
                    copy,
                    journal,
                    name,
                })
            }
            None => None,
        };
        let entries = work.as_ref().and_then(|work| {
            work.journal.read().unwrap_or_else(|error| {
                eprintln!("vsd: the context is not used: {error}");
                None
            })
        });
        Ok(Site {
            home,
            user,
            work,
            entries,
        })
    }
}

/// What a command finds on this machine before it reaches a server: the
/// person's directories and settings, the working copy with its journal as
/// it is now, and the scope variables of the environment.
pub(crate) struct Site {
    pub(crate) home: Home,
    pub(crate) user: UserConfig,
    /// The Project the command runs in, if it runs in one.
    pub(crate) work: Option<Work>,
    entries: Option<Entries>,
}

/// The working copy of a Project and its context journal.
pub(crate) struct Work {
    pub(crate) copy: WorkingCopy,
    pub(crate) journal: Journal,
    /// The Project's name, if its manifest can be read.
    name: Option<String>,
}
impl Work {
    pub(crate) fn own(&self) -> Own<'_> {
        Own {
            id: self.copy.project(),
            name: self.name.as_deref(),
        }
    }
}

/// Where a command acts that stays in the Project of its directory or on a
/// Target alone. Outside a Project the only Store there is needs no name
/// (D61).
pub(crate) fn place(
    scope: &Scope<'_>,
    (journal, own): (Option<&Entries>, Option<Own<'_>>),
    remotes: &Remotes,
) -> Result<Place> {
    let outside = own.is_none();
    let settled = settle(scope, &Variables::read(), own)?;
    let (on, variables) = match settled {
        Settled::Here { on, variables } => (on, variables),
        Settled::Elsewhere(elsewhere) => {
            return Err(ScopeError::AnotherProject(elsewhere.named()).into());
        }
    };
    let sources = Sources {
        journal,
        variables,
        unattended: scope.unattended,
    };
    match sources.place(&on, scope.wanted, scope.object) {
        Err(ScopeError::NoTarget(_))
            if outside && scope.wanted == Wanted::Target && !scope.unattended =>
        {
            let fleet = Fleet::of(remotes)?;
            let only = fleet.only().ok_or(ScopeError::NoTarget(OUTSIDE_HINT))?;
            let target = Chosen {
                value: only.target().clone(),
                origin: Origin::Only,
            };
            Ok(Place::store(target))
        }
        placed => Ok(placed?),
    }
}

const OUTSIDE_HINT: &str = "pass -t REMOTE/STORE or set VSD_TARGET; `vsd remote list` shows them";

/// Whether the command runs outside a Project: no candidate is found from
/// the current directory up.
pub(crate) fn outside(error: &CliError) -> bool {
    matches!(
        error,
        CliError::Project(ProjectError::Discovery(DiscoveryError::NotFound(_)))
    )
}

impl Site {
    /// The site of the Project the command runs in.
    pub(crate) fn find() -> Result<Self> {
        Ground::new(Some(here()?))?.site()
    }

    /// [`Site::find`] for a command that needs no Project: outside of one
    /// there is no context.
    pub(crate) fn anywhere() -> Result<Self> {
        Ground::anywhere()?.site()
    }

    /// The working copy of a command that runs only in a Project.
    pub(crate) fn copy(&self) -> Result<&WorkingCopy> {
        match &self.work {
            Some(work) => Ok(&work.copy),
            None => Err(CliError::Usage("the command runs in a Project".into())),
        }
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
        let own = self.work.as_ref().map(Work::own);
        place(scope, (self.entries(), own), &self.home.remotes())
    }

    /// Where a value came from that the command did not say itself: the
    /// current context, another entry of the journal, a variable.
    fn source(&self, origin: Origin) -> Option<String> {
        match origin {
            Origin::Written | Origin::Default => None,
            Origin::Variable(variable) => Some(variable.to_owned()),
            Origin::Entry(serial) if Some(serial) == self.top() => Some("context".to_owned()),
            Origin::Entry(serial) => Some(format!("@{serial}")),
            Origin::Only => Some("the only one".to_owned()),
            Origin::Found => Some("found".to_owned()),
        }
    }

    /// [`Site::source`] after a value: " (context)".
    fn origin(&self, origin: Origin) -> String {
        let source = self.source(origin);
        source.map_or_else(String::new, |source| format!(" ({source})"))
    }

    /// Where the parts of an address came from: " (context)", or each part
    /// on its own when they differ: " (Store: context)".
    fn origins(&self, target: Origin, installation: Origin) -> String {
        let (target, installation) = (self.source(target), self.source(installation));
        if target == installation {
            return target.map_or_else(String::new, |source| format!(" ({source})"));
        }
        let store = target.map(|source| format!("Store: {source}"));
        let installation = installation.map(|source| format!("Installation: {source}"));
        let parts: Vec<String> = store.into_iter().chain(installation).collect();
        format!(" ({})", parts.join(", "))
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

/// The server of a place, as its Remote profile describes it, and the place
/// checked against the Store named there. Reads local files only.
pub(crate) fn located(site: &Site, place: Place) -> Result<(Endpoint, Place)> {
    let endpoint = Endpoint::of(&site.home.remotes(), place.target.value.clone())?;
    let place = place.on_store(endpoint.store(), site.entries())?;
    Ok((endpoint, place))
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

    /// [`Stage::open`] for a command about an object of the Store, which
    /// runs in any directory.
    pub(crate) async fn on_store(ui: &'a Ui, scope: Scope<'_>) -> Result<Stage<'a>> {
        let site = Site::anywhere()?;
        let place = site.place(&scope)?;
        Self::at(ui, site, place).await
    }

    /// Reach the server of a place that is already known.
    pub(crate) async fn at(ui: &'a Ui, site: Site, place: Place) -> Result<Stage<'a>> {
        let (endpoint, place) = located(&site, place)?;
        Self::connect(ui, site, place, endpoint).await
    }

    /// [`Stage::open`] for a command that needs no Project directory: it
    /// acts in the directory's Project, or looks for the one it names on the
    /// servers (D61). There the context neither gives nor takes anything.
    pub(crate) async fn reach(ui: &'a Ui, scope: Scope<'_>, effect: Effect) -> Result<Stage<'a>> {
        let ground = Ground::anywhere()?;
        match ground.settle(&scope)? {
            Settled::Here { .. } => {
                let site = ground.site()?;
                let place = site.place(&scope)?;
                Self::at(ui, site, place).await
            }
            Settled::Elsewhere(wanted) => {
                let typed = &ui.typed;
                let seeking = Seeking { effect, typed };
                let sought = elsewhere::seek(&ground.home, wanted, seeking).await?;
                Self::found(ui, ground, sought)
            }
        }
    }

    /// Go on with what a search found.
    pub(crate) fn found(
        ui: &'a Ui,
        mut ground: Ground,
        sought: elsewhere::Sought,
    ) -> Result<Stage<'a>> {
        let Sought {
            link,
            place,
            project,
        } = sought;
        // A manifest that names the Project otherwise than the server does:
        // it is this directory's after all.
        ground.here = ground.here.filter(|(copy, _)| copy.project() == project);
        Ok(Self::over(ui, ground.site()?, place, link))
    }

    /// Open the session with the server of a place that was [`located`].
    pub(crate) async fn connect(
        ui: &'a Ui,
        site: Site,
        place: Place,
        endpoint: Endpoint,
    ) -> Result<Stage<'a>> {
        let project = site.work.as_ref().map(|work| work.copy.project());
        let link = Link::open(endpoint, project, site.home.tickets()).await?;
        Ok(Self::over(ui, site, place, link))
    }

    fn over(ui: &'a Ui, site: Site, place: Place, link: Link) -> Stage<'a> {
        let link = link
            .observed(ui.progress.clone())
            .interruptible(ui.interrupt.clone());
        let link = match &site.work {
            Some(work) => link.recorded_in(work.journal.clone()),
            None => link,
        };
        Self {
            ui,
            site,
            place,
            link,
        }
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
            Origin::Written | Origin::Default | Origin::Only | Origin::Found => {}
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
            source: Box::new(error),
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

    /// Remember the name for completion.
    fn seen(&self, installation: &BoundInstallation) {
        if let Some(project) = self.link.project() {
            let project = (project, &installation.project);
            let names = self.site.home.names();
            names.installation(self.link.endpoint(), project, &installation.name);
        }
    }

    /// The command's Installation alone.
    pub(crate) async fn installation(&mut self) -> Result<BoundInstallation> {
        let lookup = Lookup::Installation(self.selector()?);
        let [found] = self.resolve([lookup], Origin::Written).await?;
        let installation = references::installation(found)?;
        self.seen(&installation);
        Ok(installation)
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
        let installation = references::installation(installation)?;
        self.seen(&installation);
        Ok((installation, references::revision(revision)?))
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
        let installation = references::installation(installation)?;
        self.seen(&installation);
        Ok((installation, Some(release)))
    }

    /// [`Stage::copy`] of a command that needs none: outside the directory of
    /// the Project there is no copy.
    pub(crate) fn copy_here(&self, installation: &BoundInstallation) -> Result<Option<LocalCopy>> {
        match self.site.work {
            Some(_) => self.copy(installation).map(Some),
            None => Ok(None),
        }
    }

    /// The configuration copy of an Installation in this working copy.
    pub(crate) fn copy(&self, installation: &BoundInstallation) -> Result<LocalCopy> {
        let target = self.link.target();
        Ok(self
            .site
            .copy()?
            .copy(target, installation.id, &installation.name)?)
    }

    /// The Installation as an error or a hint about it names it.
    pub(crate) fn on(&self, installation: &BoundInstallation) -> InstallationOn {
        let project = self.link.project();
        InstallationOn {
            target: self.link.target().clone(),
            project: project.map(|id| project_part(&installation.project, id)),
            name: installation.name.clone(),
        }
    }

    /// The context the command's operations are recorded with; the caller
    /// puts the object the command names.
    pub(crate) fn context(&self, installation: Option<&BoundInstallation>) -> Context {
        let endpoint = self.link.endpoint();
        continued(
            self.site.entries(),
            self.place.lineage(),
            endpoint.target().clone(),
            endpoint.store(),
            installation.map(|bound| InstallationAt {
                id: bound.id,
                name: bound.name.clone(),
            }),
        )
    }

    /// The line a mutating command prints before it changes anything: what
    /// it acts on, and where each value came from that it did not say.
    pub(crate) fn acting(&self, action: &Action<'_>) -> String {
        let site = &self.site;
        let mut parts = vec![action.command.to_owned()];
        let target = &self.place.target;
        if let (Some(bound), Some(chosen)) = (action.installation, &self.place.installation) {
            let origins = site.origins(target.origin, chosen.origin);
            parts.push(format!("of {}{origins}", self.on(bound)));
        } else {
            let origin = site.origin(target.origin);
            parts.push(format!("on {}{origin}", self.place.whole()));
        }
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
            root: self
                .site
                .work
                .as_ref()
                .map(|work| work.copy.root().to_path_buf()),
        }
    }

    /// Make `context` the current one without an operation: what `config
    /// init` and `config pull` do, which choose what the local copy holds.
    /// A journal that cannot be written warns and fails nothing.
    pub(crate) fn chose(&self, context: Context) {
        let change = Change::Use {
            context,
            operation: None,
        };
        if let Some(work) = &self.site.work
            && let Err(error) = work.journal.apply(&[change], false)
        {
            eprintln!("vsd: cannot record the context: {error}");
        }
    }

    /// Before a mutating command changes anything: say what it acts on,
    /// ask if its policy says so, and record its operations with `context`.
    pub(crate) async fn begin(&mut self, action: &Action<'_>, context: Context) -> Result<()> {
        eprintln!("{}", self.acting(action));
        self.asking(action).ask().await?;
        self.link.record(context);
        Ok(())
    }

    /// End the command with its answer.
    pub(crate) async fn finish<T: Render>(self, value: T) -> Result<()> {
        let format = self.format();
        output::result(&self.link.answer(value), format)?;
        close(self.link).await;
        Ok(())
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
        let answer = self.link.answer(value);
        if waited {
            let done = operations::into_outcome(&answer.target, OperationAnswer { operation })?;
            learn(&self.site.home, self.link.endpoint(), &done.operation);
            output::result(&answer, format)?;
        } else if let Format::Text | Format::Wide = format {
            let id = operation.operation;
            let style = output::presentation().style(format == Format::Wide);
            println!("{}", style.id(id));
            eprintln!("Follow with `vsd operation show {id} --wait`");
        } else {
            output::result(&answer, format)?;
        }
        close(self.link).await;
        Ok(())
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

/// Remember for completion that an Installation is there or is gone.
fn learn(home: &Home, endpoint: &Endpoint, done: &OperationView) {
    let (Some(id), Some(project), Some(installation)) = (
        done.scope.project_id(),
        &done.project_name,
        &done.installation_name,
    ) else {
        return;
    };
    let names = home.names();
    if done.kind == OperationKind::InstallationCreate {
        names.installation(endpoint, (id, project), installation);
    } else if done.kind == OperationKind::InstallationRemove {
        names.forget(endpoint, id, installation);
    }
}

/// End the session of a command whose answer is printed: nothing the person
/// waits for depends on how it ends, so a session that did not end cleanly is
/// a warning, never an error.
pub(crate) async fn close(link: Link) {
    if let Err(error) = link.close().await {
        eprintln!("vsd: the session did not end cleanly after its last answer: {error}");
    }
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
