//! The Installation aggregate: lifecycle, permanent resources and selections.
//!
//! Runtime status is observed from the backend and never stored here.
use crate::{
    check::Check,
    id::{InstallationId, OperationId, PlanId, ProjectId, ResourceId, RevisionId},
    manifest::ResourceSpec,
    operation::{Phase, PromotePhase},
    plan::Plan,
    release::Release,
    resource::{NativeIdentity, Resource, ResourceRecord},
    revision::{Base, Revision},
    rule::RuleError,
    settings::{DeclaredSettings, FileChange, InstallationSettings, NextSettings, SettingsOrigin},
    symptom::Symptom,
    value::{
        Digest, InstallationName, LogicalName, Reason, ReleaseSequence, RevisionNumber, Timestamp,
    },
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Lifecycle {
    Active,
    /// Blocks every operation except the removal itself.
    Deleting {
        operation: OperationId,
    },
    /// A small record kept so history and operations stay readable.
    Removed {
        at: Timestamp,
    },
}

/// A Revision together with the Plan prepared for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Selection {
    revision: RevisionId,
    plan: PlanId,
}
impl Selection {
    /// A pair as stored; [`Installation::restore`] checks it with the rest.
    pub fn new(revision: RevisionId, plan: PlanId) -> Self {
        Self { revision, plan }
    }
    pub fn revision(&self) -> RevisionId {
        self.revision
    }
    pub fn plan(&self) -> PlanId {
        self.plan
    }
}

/// What the last operation requested; tells "stopped by the operator" from
/// "crashed".
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RunIntent {
    Started,
    Stopped,
}

/// Set by a Promote before anything stops, and kept with the phase it ended in
/// and why when it did not succeed.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Attention {
    operation: OperationId,
    phase: Phase,
    reason: Reason,
    /// The services the reason is about. An attention of schema 14 and older
    /// has none.
    #[serde(default)]
    symptoms: Vec<Symptom>,
}
impl Attention {
    pub fn new(operation: OperationId, phase: Phase, reason: Reason) -> Self {
        Self {
            operation,
            phase,
            reason,
            symptoms: Vec::new(),
        }
    }
    #[must_use]
    pub fn with_symptoms(mut self, symptoms: Vec<Symptom>) -> Self {
        self.symptoms = symptoms;
        self
    }
    pub fn operation(&self) -> OperationId {
        self.operation
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn reason(&self) -> &Reason {
        &self.reason
    }
    pub fn symptoms(&self) -> &[Symptom] {
        &self.symptoms
    }
    /// Whether the Promote installed the new version, and it did not become
    /// ready: a service may fail while it is started or later.
    pub fn not_ready(&self) -> bool {
        matches!(
            self.phase,
            Phase::Promote(PromotePhase::StartingApplication | PromotePhase::WaitingForReadiness)
        )
    }
}

/// Facts a Promote is checked against.
#[derive(Clone, Copy, Debug)]
pub struct Promotion<'a> {
    /// The Checks of the prepared Plan in the order they were recorded; the
    /// last one decides.
    pub checks: &'a [Check],
    /// The Plan the Promote names.
    pub plan: &'a Plan,
    pub revision: &'a Revision,
    pub release: &'a Release,
    /// Allows a Release older than the Installation's baseline (D36).
    pub allow_downgrade: bool,
}

/// Facts a Prepare is checked against.
#[derive(Clone, Copy, Debug)]
pub struct Preparation<'a> {
    pub plan: &'a Plan,
    pub revision: &'a Revision,
}

/// The persisted form of an [`Installation`]; only the Store builds one, and
/// [`Installation::restore`] checks it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallationRecord {
    pub id: InstallationId,
    pub project_id: ProjectId,
    pub name: InstallationName,
    pub lifecycle: Lifecycle,
    pub resources: Vec<ResourceRecord>,
    pub prepared: Option<Selection>,
    pub active: Option<Selection>,
    pub run_intent: RunIntent,
    /// The Release a Promote is compared with: an older one is a downgrade
    /// (D36). The newest that was started, or the one a downgrade that became
    /// ready was allowed to.
    pub baseline: Option<ReleaseSequence>,
    /// The newest Revision of this Installation that is not removed.
    pub latest_revision: Option<RevisionId>,
    /// The number given to the newest Revision ever created; removals do not
    /// lower it, so a push is guarded by it (D29).
    pub newest_number: Option<RevisionNumber>,
    pub attention: Option<Attention>,
    pub settings: SettingsOrigin,
    /// The code rollbacks left, by the digest of its package.
    pub rolled_back: BTreeSet<Digest>,
    pub created_by: OperationId,
    pub updated_by: OperationId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installation {
    id: InstallationId,
    project_id: ProjectId,
    name: InstallationName,
    lifecycle: Lifecycle,
    resources: BTreeMap<LogicalName, Resource>,
    prepared: Option<Selection>,
    active: Option<Selection>,
    run_intent: RunIntent,
    baseline: Option<ReleaseSequence>,
    latest_revision: Option<RevisionId>,
    newest_number: Option<RevisionNumber>,
    attention: Option<Attention>,
    settings: SettingsOrigin,
    rolled_back: BTreeSet<Digest>,
    created_by: OperationId,
    updated_by: OperationId,
}
impl Installation {
    /// A new, empty Installation: no resources, nothing prepared or active.
    pub fn create(
        id: InstallationId,
        project_id: ProjectId,
        name: InstallationName,
        operation: OperationId,
    ) -> Self {
        Self {
            id,
            project_id,
            name,
            lifecycle: Lifecycle::Active,
            resources: BTreeMap::new(),
            prepared: None,
            active: None,
            run_intent: RunIntent::Stopped,
            baseline: None,
            latest_revision: None,
            newest_number: None,
            attention: None,
            settings: SettingsOrigin::default(),
            rolled_back: BTreeSet::new(),
            created_by: operation,
            updated_by: operation,
        }
    }
    /// Load a stored Installation. Refuses records that no sequence of
    /// transitions can produce.
    pub fn restore(record: InstallationRecord) -> Result<Self, RuleError> {
        let invalid = || RuleError::InvalidRecord("Installation");
        let mut resources = BTreeMap::new();
        for resource in record.resources {
            let resource = Resource::restore(resource);
            let unique_id = resources
                .values()
                .all(|r: &Resource| r.id() != resource.id());
            if !unique_id
                || resources
                    .insert(resource.name().clone(), resource)
                    .is_some()
            {
                return Err(invalid());
            }
        }
        let removed = matches!(record.lifecycle, Lifecycle::Removed { .. });
        let running = record.run_intent == RunIntent::Started;
        let leftovers = !resources.is_empty()
            || record.prepared.is_some()
            || record.active.is_some()
            || record.attention.is_some()
            || running;
        let leftovers = leftovers || record.latest_revision.is_some();
        let unnumbered = record.latest_revision.is_some() && record.newest_number.is_none();
        if (removed && leftovers) || (running && record.active.is_none()) || unnumbered {
            return Err(invalid());
        }
        Ok(Self {
            id: record.id,
            project_id: record.project_id,
            name: record.name,
            lifecycle: record.lifecycle,
            resources,
            prepared: record.prepared,
            active: record.active,
            run_intent: record.run_intent,
            baseline: record.baseline,
            latest_revision: record.latest_revision,
            newest_number: record.newest_number,
            attention: record.attention,
            settings: record.settings,
            rolled_back: record.rolled_back,
            created_by: record.created_by,
            updated_by: record.updated_by,
        })
    }
    pub fn to_record(&self) -> InstallationRecord {
        InstallationRecord {
            id: self.id,
            project_id: self.project_id,
            name: self.name.clone(),
            lifecycle: self.lifecycle.clone(),
            resources: self.resources.values().map(Resource::to_record).collect(),
            prepared: self.prepared,
            active: self.active,
            run_intent: self.run_intent,
            baseline: self.baseline,
            latest_revision: self.latest_revision,
            newest_number: self.newest_number,
            attention: self.attention.clone(),
            settings: self.settings.clone(),
            rolled_back: self.rolled_back.clone(),
            created_by: self.created_by,
            updated_by: self.updated_by,
        }
    }
    pub fn id(&self) -> InstallationId {
        self.id
    }
    pub fn project_id(&self) -> ProjectId {
        self.project_id
    }
    pub fn name(&self) -> &InstallationName {
        &self.name
    }
    pub fn lifecycle(&self) -> &Lifecycle {
        &self.lifecycle
    }
    pub fn resources(&self) -> &BTreeMap<LogicalName, Resource> {
        &self.resources
    }
    pub fn prepared(&self) -> Option<Selection> {
        self.prepared
    }
    pub fn active(&self) -> Option<Selection> {
        self.active
    }
    pub fn run_intent(&self) -> RunIntent {
        self.run_intent
    }
    pub fn baseline(&self) -> Option<ReleaseSequence> {
        self.baseline
    }
    pub fn latest_revision(&self) -> Option<RevisionId> {
        self.latest_revision
    }
    /// The number of the newest Revision ever created (D29).
    pub fn newest_number(&self) -> Option<RevisionNumber> {
        self.newest_number
    }
    pub fn attention(&self) -> Option<&Attention> {
        self.attention.as_ref()
    }
    /// The Revision a new one is made over: the installed one, or the newest
    /// while nothing is installed (D66).
    pub fn base_revision(&self) -> Option<RevisionId> {
        self.active
            .map(|selection| selection.revision)
            .or(self.latest_revision)
    }
    /// Where the settings of its next Revision come from.
    pub fn settings(&self) -> SettingsOrigin {
        self.settings.of(self.base_revision())
    }
    /// The Revision that waits and goes when `next` is prepared: nobody
    /// switched to it, so nothing but its Plan was ever made of it (D66).
    pub fn displaced_by(&self, next: RevisionId) -> Option<RevisionId> {
        let waits = self.prepared.map(|selection| selection.revision);
        waits.filter(|waits| *waits != next && self.unswitched(*waits))
    }
    /// Whether nobody switched to this Revision of the Installation.
    /// Whether this Revision is prepared and nobody ever switched to it.
    pub fn waits(&self, revision: RevisionId) -> bool {
        let prepared = self.prepared.map(|prepared| prepared.revision());
        prepared == Some(revision) && self.unswitched(revision)
    }

    pub fn unswitched(&self, revision: RevisionId) -> bool {
        self.settings.unswitched(revision)
    }
    pub fn created_by(&self) -> OperationId {
        self.created_by
    }
    pub fn updated_by(&self) -> OperationId {
        self.updated_by
    }

    /// Every operation except removal requires an active Installation.
    pub fn ensure_active(&self) -> Result<(), RuleError> {
        match self.lifecycle {
            Lifecycle::Active => Ok(()),
            Lifecycle::Deleting { .. } | Lifecycle::Removed { .. } => {
                Err(RuleError::InstallationNotActive(self.id))
            }
        }
    }

    fn touch(&mut self, operation: OperationId) -> Result<(), RuleError> {
        self.ensure_active()?;
        self.updated_by = operation;
        Ok(())
    }

    /// Bind the resources a Release declares, reusing existing names with the
    /// same ID. Bindings are a union over all Revisions.
    pub(crate) fn reserve_resources(
        &mut self,
        declared: &BTreeMap<LogicalName, ResourceSpec>,
        mut new_id: impl FnMut() -> ResourceId,
        operation: OperationId,
    ) -> Result<BTreeMap<LogicalName, ResourceId>, RuleError> {
        self.ensure_active()?;
        if let Some((name, _)) = declared
            .iter()
            .find(|(name, spec)| self.resources.get(*name).is_some_and(|r| r.spec() != *spec))
        {
            return Err(RuleError::ResourceChanged(name.clone()));
        }
        let mut bindings = BTreeMap::new();
        for (name, spec) in declared {
            let resource = self
                .resources
                .entry(name.clone())
                .or_insert_with(|| Resource::reserve(new_id(), name.clone(), spec.clone()));
            bindings.insert(name.clone(), resource.id());
        }
        self.updated_by = operation;
        Ok(bindings)
    }

    /// Record a new Revision as the newest and answer its number. Files that
    /// started from an older Revision than the one this is made over, or from one beside it, are
    /// refused, so they do not take back silently what somebody did since; and a
    /// copy of an earlier Revision never hides one its author did not see
    /// (D29).
    pub(crate) fn record_revision(
        &mut self,
        revision: RevisionId,
        base: Base,
        operation: OperationId,
    ) -> Result<RevisionNumber, RuleError> {
        self.touch(operation)?;
        match (base, self.newest_number) {
            (Base::Checked { base, now }, _) if now > base => {
                return Err(RuleError::StaleBase { now, base });
            }
            (Base::Beside { base, now }, _) => {
                let (now, base) = (Some(now), Some(base));
                return Err(RuleError::StaleBase { now, base });
            }
            (Base::Newest(seen), Some(newest)) if seen != newest => {
                return Err(RuleError::NewerRevision { newest, seen });
            }
            // A copy has a source, so the Installation has given a number.
            (Base::Newest(_), None) => return Err(RuleError::InvalidRecord("Installation")),
            (Base::Checked { .. } | Base::Newest(_) | Base::Unchecked, _) => {}
        }
        let number = match self.newest_number {
            Some(newest) => newest
                .next()
                .ok_or(RuleError::InvalidRecord("Installation"))?,
            None => RevisionNumber::FIRST,
        };
        self.latest_revision = Some(revision);
        self.newest_number = Some(number);
        Ok(number)
    }

    /// The settings of the Revision just recorded.
    pub(crate) fn record_settings(
        &mut self,
        (revision, base): (RevisionId, Option<RevisionId>),
        before: Option<&InstallationSettings>,
        next: &NextSettings,
        declared: &DeclaredSettings,
    ) {
        self.settings
            .revised((revision, base), before, next, declared);
    }

    /// Settle the settings its first Revision will have.
    pub fn begin_settings(
        &mut self,
        next: &NextSettings,
        operation: OperationId,
    ) -> Result<(), RuleError> {
        self.touch(operation)?;
        self.settings.begin(next);
        Ok(())
    }

    /// Remember a settings file that changed nothing: its next version is
    /// compared with this one.
    pub fn record_delivery(
        &mut self,
        file: &FileChange,
        operation: OperationId,
    ) -> Result<(), RuleError> {
        self.touch(operation)?;
        self.settings.delivered(self.base_revision(), file);
        Ok(())
    }

    /// Whether a rollback left this code, and it did not run since.
    pub fn went_back_from(&self, release: &Release) -> bool {
        self.rolled_back.contains(&release.package())
    }

    /// Whether a rollback left any code that did not run since.
    pub fn went_back(&self) -> bool {
        !self.rolled_back.is_empty()
    }

    /// Code a rollback left runs again only when somebody says so, which
    /// `allow` does. It is code like any other once it is switched to
    /// ([`Installation::switch_promotion`]); after a "no" it is not.
    pub fn admit(&self, release: &Release, allow: bool) -> Result<(), RuleError> {
        if self.went_back_from(release) && !allow {
            return Err(RuleError::RolledBack(release.sequence()));
        }
        Ok(())
    }

    fn resource_mut(&mut self, name: &LogicalName) -> Result<&mut Resource, RuleError> {
        self.resources
            .get_mut(name)
            .ok_or_else(|| RuleError::UnknownResource(name.clone()))
    }

    /// Prepare stores its intent before the backend creates the volume.
    pub fn begin_resource_creation(
        &mut self,
        name: &LogicalName,
        operation: OperationId,
    ) -> Result<(), RuleError> {
        self.touch(operation)?;
        self.resource_mut(name)?.begin_creation(operation)
    }

    pub fn record_resource_created(
        &mut self,
        name: &LogicalName,
        native: NativeIdentity,
        operation: OperationId,
    ) -> Result<(), RuleError> {
        self.touch(operation)?;
        self.resource_mut(name)?.record_created(native)
    }

    /// Make `plan` the prepared selection, replacing the previous one. Every
    /// resource the Revision binds must have been created, and the Plan must
    /// have been made against the Plan that is active now: its effects, and
    /// the consent they needed, are about that Plan (D23, D37).
    pub fn prepare(
        &mut self,
        preparation: Preparation<'_>,
        operation: OperationId,
    ) -> Result<(), RuleError> {
        let Preparation { plan, revision } = preparation;
        self.ensure_active()?;
        if plan.installation_id() != self.id || revision.installation_id() != self.id {
            return Err(RuleError::WrongInstallation(self.id));
        }
        if plan.revision_id() != revision.id() {
            return Err(RuleError::NotPrepared(plan.id()));
        }
        if plan.prepared_against() != self.active.map(|s| s.plan) {
            return Err(RuleError::ActiveChanged);
        }
        for (name, id) in revision.bindings() {
            match self.resources.get(name) {
                Some(resource) if resource.id() == *id && resource.is_created() => {}
                Some(_) | None => return Err(RuleError::ResourceState(name.clone())),
            }
        }
        self.prepared = Some(Selection {
            revision: revision.id(),
            plan: plan.id(),
        });
        self.touch(operation)
    }

    /// The first step of a Promote, in the transaction that enters its first
    /// phase and before anything stops: check every rule and record attention,
    /// which only a successful readiness clears (docs/domain.md, Check).
    pub fn begin_promotion(
        &mut self,
        promotion: Promotion<'_>,
        operation: OperationId,
    ) -> Result<(), RuleError> {
        self.ensure_active()?;
        let Promotion {
            checks,
            plan,
            revision,
            release,
            allow_downgrade,
        } = promotion;
        let prepared = self.prepared.ok_or(RuleError::NothingPrepared)?;
        if prepared.plan != plan.id() {
            return Err(RuleError::NotPrepared(plan.id()));
        }
        let check = Check::deciding(prepared.plan, checks)?;
        if check.installation_id() != self.id {
            return Err(RuleError::WrongInstallation(self.id));
        }
        // The Plan's effects say what stops: they must be about what runs.
        if check.active_at_check() != self.active
            || plan.prepared_against() != self.active.map(|s| s.plan)
        {
            return Err(RuleError::ActiveChanged);
        }
        if revision.id() != prepared.revision || revision.release_id() != release.id() {
            return Err(RuleError::WrongRelease(release.id()));
        }
        let above = self
            .baseline
            .filter(|baseline| *baseline > release.sequence());
        if let (Some(baseline), false) = (above, allow_downgrade) {
            return Err(RuleError::Downgrade {
                baseline,
                requested: release.sequence(),
            });
        }
        self.attention = Some(Attention {
            operation,
            phase: Phase::Promote(PromotePhase::StoppingApplication),
            reason: Reason::lossy("promotion in progress"),
            symptoms: Vec::new(),
        });
        self.touch(operation)
    }

    /// Before new code starts: the prepared selection becomes active (nothing
    /// is prepared until the next Prepare), the baseline rises to a newer
    /// Release, whatever the Promote allows, because its code may now change
    /// the data, and the run intent is Started; the attention of the Promote
    /// stays. A downgrade lowers the baseline only once it is ready
    /// ([`Installation::complete_promotion`], D36). `left` is the code a
    /// rollback goes back from ([`Installation::admit`]).
    pub fn switch_promotion(
        &mut self,
        release: &Release,
        left: BTreeSet<Digest>,
        operation: OperationId,
    ) -> Result<(), RuleError> {
        self.ensure_active()?;
        if self.attention.as_ref().map(Attention::operation) != Some(operation) {
            return Err(RuleError::Transition(operation));
        }
        let prepared = self.prepared.ok_or(RuleError::NothingPrepared)?;
        self.settings.switched(prepared.revision);
        self.active = Some(prepared);
        self.prepared = None;
        self.baseline = self.baseline.max(Some(release.sequence()));
        self.run_intent = RunIntent::Started;
        self.rolled_back.extend(left);
        self.rolled_back.remove(&release.package());
        self.touch(operation)
    }

    /// The new version is ready: the Promote's attention goes. A Promote
    /// that allows a downgrade sets the baseline to its Release now: a
    /// deliberate downgrade that runs is the new line to compare with, so
    /// the deploys that follow it need no override; one that never became
    /// ready changed nothing to compare with (D36).
    pub fn complete_promotion(
        &mut self,
        release: &Release,
        allow_downgrade: bool,
        operation: OperationId,
    ) -> Result<(), RuleError> {
        self.ensure_active()?;
        if self.attention.as_ref().map(Attention::operation) != Some(operation) {
            return Err(RuleError::Transition(operation));
        }
        self.attention = None;
        if allow_downgrade {
            self.baseline = Some(release.sequence());
        }
        self.touch(operation)
    }

    /// `operation` ended without success in `phase`: when the attention is
    /// its own, that says so; any other attention stays as it is.
    /// Answers whether it changed.
    pub fn explain_attention(&mut self, attention: Attention) -> bool {
        let own = self.attention.as_ref().map(Attention::operation) == Some(attention.operation);
        if own {
            self.attention = Some(attention);
        }
        own
    }

    /// Start or restart the active selection.
    pub fn record_started(&mut self, operation: OperationId) -> Result<(), RuleError> {
        self.ensure_active()?;
        if self.active.is_none() {
            return Err(RuleError::NothingActive);
        }
        self.run_intent = RunIntent::Started;
        self.attention = None;
        self.touch(operation)
    }

    pub fn record_stopped(&mut self, operation: OperationId) -> Result<(), RuleError> {
        self.ensure_active()?;
        self.run_intent = RunIntent::Stopped;
        self.attention = None;
        self.touch(operation)
    }

    /// Forget a Revision that is not active; when it was the newest,
    /// `newest_remaining` (the newest of the others) takes its place. A
    /// prepared one goes only with `prepared`: somebody may be about to
    /// promote it.
    pub fn remove_revision(
        &mut self,
        revision: &Revision,
        newest_remaining: Option<RevisionId>,
        prepared: bool,
        operation: OperationId,
    ) -> Result<(), RuleError> {
        let id = revision.id();
        let selected = |selection: Option<Selection>| {
            selection.is_some_and(|selection| selection.revision() == id)
        };
        if selected(self.active) {
            return Err(RuleError::RevisionInUse {
                revision: id,
                how: "active",
            });
        }
        if selected(self.prepared) {
            if !prepared {
                return Err(RuleError::RevisionInUse {
                    revision: id,
                    how: "prepared",
                });
            }
            self.prepared = None;
        }
        self.touch(operation)?;
        let newest = self.latest_revision == Some(id);
        if newest {
            self.latest_revision = newest_remaining;
        }
        let last = newest && newest_remaining.is_none();
        self.settings.removed(id, revision.settings(), last);
        Ok(())
    }

    /// Start removal, or continue it with a repeated removal operation.
    pub fn begin_removal(&mut self, operation: OperationId) -> Result<(), RuleError> {
        match self.lifecycle {
            Lifecycle::Active | Lifecycle::Deleting { .. } => {
                self.lifecycle = Lifecycle::Deleting { operation };
                self.updated_by = operation;
                Ok(())
            }
            Lifecycle::Removed { .. } => Err(RuleError::InstallationNotActive(self.id)),
        }
    }

    /// Finish removal: resources, selections, attention and the Revisions
    /// (so no newest Revision) go away with the Installation.
    pub fn complete_removal(
        &mut self,
        at: Timestamp,
        operation: OperationId,
    ) -> Result<(), RuleError> {
        if !matches!(self.lifecycle, Lifecycle::Deleting { .. }) {
            return Err(RuleError::InstallationNotDeleting(self.id));
        }
        self.lifecycle = Lifecycle::Removed { at };
        self.resources.clear();
        self.prepared = None;
        self.active = None;
        self.attention = None;
        self.latest_revision = None;
        self.settings = SettingsOrigin::default();
        self.rolled_back.clear();
        self.run_intent = RunIntent::Stopped;
        self.updated_by = operation;
        Ok(())
    }
}

#[cfg(test)]
#[path = "installation_tests.rs"]
mod tests;
