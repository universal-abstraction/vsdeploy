//! Immutable Plans produced by Prepare, with what their Promote does to each
//! service (D37).
use crate::{
    attachment::{Attachment, attachments},
    effect::{Action, Cause, Difference, Effects, ServiceEffect},
    id::{InstallationId, NetworkId, OperationId, PlanId, RevisionId},
    manifest::OnChange,
    release::Release,
    revision::Revision,
    rule::RuleError,
    settings::{DeclaredSettings, HostBinding},
    value::{Digest, Hasher, InstanceIndex, LogicalName, NetworkName, Timestamp, ValueError},
};
use std::collections::{BTreeMap, BTreeSet};

/// The services of a Plan by name.
pub type Services = BTreeMap<LogicalName, ServicePlan>;

/// Deploy strategy; later strategies are other kinds of the same three phases
/// (extensions). A strategy decides what a Promote does to each service
/// ([`Strategy::effects`]): the one place of its rule.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Strategy {
    /// Stop the services that change, then start them (D23). `restart` names
    /// the services with `on_change = "confirm"` that the deploy may stop.
    Replace { restart: BTreeSet<LogicalName> },
}
impl Strategy {
    /// The replace strategy with consent for `restart`.
    pub fn replace(restart: BTreeSet<LogicalName>) -> Self {
        Self::Replace { restart }
    }
    /// The services named with `--restart`.
    pub fn restart(&self) -> &BTreeSet<LogicalName> {
        match self {
            Self::Replace { restart } => restart,
        }
    }
    /// What a Promote of `next` does to each service while `running` runs,
    /// and why (D37).
    fn effects(&self, next: &Services, running: Option<&Services>) -> Effects {
        match self {
            Self::Replace { .. } => replace(next, running),
        }
    }
    /// Every service named with `--restart` is one of the Installation's,
    /// and every running service with `on_change = "confirm"` that the
    /// effects stop is named (D23).
    fn consent(
        &self,
        effects: &Effects,
        next: &Services,
        running: Option<&Services>,
    ) -> Result<(), RuleError> {
        let restart = self.restart();
        let known = |name: &LogicalName| {
            next.contains_key(name) || running.is_some_and(|running| running.contains_key(name))
        };
        if let Some(unknown) = restart.iter().find(|name| !known(name)) {
            return Err(RuleError::UnknownService(unknown.clone()));
        }
        let Some(running) = running else {
            return Ok(());
        };
        for (name, effect) in effects {
            let Some(old) = running.get(name) else {
                continue;
            };
            let policy = next
                .get(name)
                .map_or(old.on_change, |service| service.on_change);
            if effect.action.stops() && policy == OnChange::Confirm && !restart.contains(name) {
                return Err(RuleError::ConfirmationNeeded {
                    service: name.clone(),
                    effect: *effect,
                });
            }
        }
        Ok(())
    }
}

/// How each service differs from what runs (D15), the same for every
/// strategy: a service only `running` has is dropped, and with nothing
/// running every service is new. An unchanged digest means the same image,
/// configuration and definition (D22), so nothing would run differently.
fn differences(next: &Services, running: Option<&Services>) -> BTreeMap<LogicalName, Difference> {
    let Some(running) = running else {
        return next
            .keys()
            .map(|name| (name.clone(), Difference::New))
            .collect();
    };
    let mut differences: BTreeMap<LogicalName, Difference> = next
        .iter()
        .map(|(name, service)| {
            let difference = match running.get(name) {
                None => Difference::New,
                Some(old) if old.parts != service.parts => Difference::Changed {
                    image: old.parts.image != service.parts.image,
                    configuration: old.parts.configuration != service.parts.configuration,
                    definition: old.parts.definition != service.parts.definition,
                },
                Some(_) => Difference::Unchanged,
            };
            (name.clone(), difference)
        })
        .collect();
    for name in running.keys().filter(|name| !next.contains_key(*name)) {
        differences.insert(name.clone(), Difference::Dropped);
    }
    differences
}

/// The replace strategy (D23): a new service starts, a dropped one stops, a
/// changed one is replaced, and an unchanged service that waits for any of
/// them (`depends_on`, in either Plan) restarts; the others keep running.
fn replace(next: &Services, running: Option<&Services>) -> Effects {
    let mut effects: Effects = differences(next, running)
        .into_iter()
        .map(|(name, difference)| {
            let action = match difference {
                Difference::New => Action::Start,
                Difference::Dropped => Action::Stop,
                Difference::Changed { .. } => Action::Replace,
                Difference::Unchanged => Action::Keep,
            };
            let cause = Cause::Difference(difference);
            (name, ServiceEffect { action, cause })
        })
        .collect();
    loop {
        let waits = |services: &Services, name: &LogicalName| {
            services.get(name).is_some_and(|service| {
                service.depends_on.iter().any(|dependency| {
                    effects
                        .get(dependency)
                        .is_some_and(|effect| effect.action != Action::Keep)
                })
            })
        };
        let waiting: Vec<LogicalName> = effects
            .iter()
            .filter(|(_, effect)| effect.action == Action::Keep)
            .map(|(name, _)| name)
            .filter(|name| waits(next, name) || running.is_some_and(|running| waits(running, name)))
            .cloned()
            .collect();
        if waiting.is_empty() {
            return effects;
        }
        for name in waiting {
            let effect = ServiceEffect {
                action: Action::Restart,
                cause: Cause::Dependency,
            };
            effects.insert(name, effect);
        }
    }
}

/// The parts of a service definition digest (D15), so a refusal can name
/// what changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DigestParts {
    /// The image's content without the labels vsd adds.
    pub image: Digest,
    /// The configuration files the service sees.
    pub configuration: Digest,
    /// Everything else that affects the running service.
    pub definition: Digest,
}
impl DigestParts {
    /// The names of the parts that differ from `other`.
    pub fn differences(&self, other: &Self) -> Vec<&'static str> {
        [
            ("image", self.image != other.image),
            ("configuration", self.configuration != other.configuration),
            ("definition", self.definition != other.definition),
        ]
        .into_iter()
        .filter_map(|(name, differs)| differs.then_some(name))
        .collect()
    }
}

/// One service of a Plan with its update policy, the services it waits for
/// and its service definition digest (D15).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ServicePlan {
    on_change: OnChange,
    depends_on: BTreeSet<LogicalName>,
    parts: DigestParts,
}
impl ServicePlan {
    /// `parts` are computed by the backend from everything that affects the
    /// running service and never from Plan or Revision IDs.
    pub fn new(service: &crate::manifest::Service, parts: DigestParts) -> Self {
        Self {
            on_change: service.on_change(),
            depends_on: service.depends_on().clone(),
            parts,
        }
    }
    pub fn on_change(&self) -> OnChange {
        self.on_change
    }
    pub fn depends_on(&self) -> &BTreeSet<LogicalName> {
        &self.depends_on
    }
    pub fn parts(&self) -> &DigestParts {
        &self.parts
    }
    /// The service definition digest: the digest of its parts.
    pub fn digest(&self) -> Digest {
        let mut hasher = Hasher::default();
        for part in [
            &self.parts.image,
            &self.parts.configuration,
            &self.parts.definition,
        ] {
            hasher.update(part.as_bytes());
        }
        hasher.finish()
    }
}

/// The rendered native plan: the backend's own JSON text, opaque to the core
/// and readable with `sqlite3` (docs/contracts/store.md).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendPlan(String);
impl BackendPlan {
    pub const MAX_BYTES: usize = 1024 * 1024;
    pub fn new(text: String) -> Result<Self, ValueError> {
        if text.is_empty() || text.len() > Self::MAX_BYTES {
            return Err(ValueError::new(
                "backend plan",
                "expected 1 byte to 1 MiB of text",
            ));
        }
        Ok(Self(text))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A port of a service published on the host.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct PublishedPort {
    pub service: LogicalName,
    pub port: LogicalName,
    /// The port inside the container.
    pub container_port: u16,
    pub binding: HostBinding,
}

/// The ports a Revision publishes: each declared port its settings bind.
pub fn published_ports(revision: &Revision, release: &Release) -> Vec<PublishedPort> {
    release
        .definition()
        .sections()
        .services()
        .iter()
        .flat_map(|(service, spec)| {
            spec.ports().iter().filter_map(move |(port, number)| {
                revision
                    .settings()
                    .binding(service, port)
                    .map(|binding| PublishedPort {
                        service: service.clone(),
                        port: port.clone(),
                        container_port: *number,
                        binding,
                    })
            })
        })
        .collect()
}

/// Input of [`Plan::new`].
#[derive(Clone, Debug)]
pub struct NewPlan {
    pub id: PlanId,
    pub strategy: Strategy,
    pub services: Services,
    /// The networks the Revision's settings name.
    pub networks: BTreeMap<NetworkName, NetworkId>,
    pub backend: BackendPlan,
    pub created_at: Timestamp,
    pub created_by: OperationId,
}

/// The persisted form of a [`Plan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanRecord {
    pub id: PlanId,
    pub installation_id: InstallationId,
    pub revision_id: RevisionId,
    /// The Plan that was active when this one was prepared: what its effects
    /// are against.
    pub prepared_against: Option<PlanId>,
    pub strategy: Strategy,
    pub instance: InstanceIndex,
    pub services: Services,
    /// What a Promote does to each service and why (D37): every service of
    /// this Plan, and the ones only the Plan it is prepared against has.
    pub effects: Effects,
    pub published: Vec<PublishedPort>,
    /// The networks of the Store its services join, besides the private
    /// network of the Installation.
    pub networks: Vec<Attachment>,
    pub backend: BackendPlan,
    pub created_at: Timestamp,
    pub created_by: OperationId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan(PlanRecord);
impl Plan {
    /// A Plan for `revision` lists exactly the services of its Release, with
    /// their policies and dependencies, publishes the ports the Revision's
    /// settings bind and joins the networks they name. `active` is the Plan that runs: the new
    /// Plan records what its Promote does to each service after it (D37),
    /// and is refused when that needs a consent its strategy does not have
    /// (D23).
    pub fn new(
        new: NewPlan,
        revision: &Revision,
        release: &Release,
        active: Option<&Self>,
    ) -> Result<Self, RuleError> {
        if revision.release_id() != release.id() {
            return Err(RuleError::WrongRelease(release.id()));
        }
        if active.is_some_and(|active| active.installation_id() != revision.installation_id()) {
            return Err(RuleError::WrongInstallation(revision.installation_id()));
        }
        let declared = release.definition().sections().services();
        let same =
            new.services.len() == declared.len()
                && new.services.iter().zip(declared).all(
                    |((name, plan), (declared_name, service))| {
                        name == declared_name
                            && plan.on_change == service.on_change()
                            && &plan.depends_on == service.depends_on()
                    },
                );
        if !same {
            return Err(RuleError::PlanServices);
        }
        let running = active.map(|active| &active.0.services);
        let effects = new.strategy.effects(&new.services, running);
        new.strategy.consent(&effects, &new.services, running)?;
        Ok(Self(PlanRecord {
            id: new.id,
            installation_id: revision.installation_id(),
            revision_id: revision.id(),
            prepared_against: active.map(Self::id),
            strategy: new.strategy,
            instance: InstanceIndex::FIRST,
            services: new.services,
            effects,
            published: published_ports(revision, release),
            networks: attachments(
                &revision
                    .settings()
                    .networks(&DeclaredSettings::of(release.definition())),
                &new.networks,
            )?,
            backend: new.backend,
            created_at: new.created_at,
            created_by: new.created_by,
        }))
    }
    /// The first release only knows [`InstanceIndex::FIRST`] (D14), a Plan
    /// always has services, and its effects name each of them and otherwise
    /// only services that stop.
    pub fn restore(record: PlanRecord) -> Result<Self, RuleError> {
        let named = record
            .services
            .keys()
            .all(|name| record.effects.contains_key(name));
        let others_stop = record
            .effects
            .iter()
            .all(|(name, effect)| record.services.contains_key(name) || effect.action.stops());
        if record.instance != InstanceIndex::FIRST
            || record.services.is_empty()
            || !named
            || !others_stop
        {
            return Err(RuleError::InvalidRecord("Plan"));
        }
        Ok(Self(record))
    }
    pub fn to_record(&self) -> PlanRecord {
        self.0.clone()
    }
    pub fn id(&self) -> PlanId {
        self.0.id
    }
    pub fn installation_id(&self) -> InstallationId {
        self.0.installation_id
    }
    pub fn revision_id(&self) -> RevisionId {
        self.0.revision_id
    }
    pub fn prepared_against(&self) -> Option<PlanId> {
        self.0.prepared_against
    }
    pub fn strategy(&self) -> &Strategy {
        &self.0.strategy
    }
    /// Always [`InstanceIndex::FIRST`] in the first release (D14).
    pub fn instance(&self) -> InstanceIndex {
        self.0.instance
    }
    pub fn services(&self) -> &Services {
        &self.0.services
    }
    /// What a Promote of this Plan does to each service after the Plan it
    /// was prepared against, and why (D37).
    pub fn effects(&self) -> &Effects {
        &self.0.effects
    }
    /// The services `name` waits for (`depends_on`, in this Plan or in
    /// `running`, the one it was prepared against) that a Promote does not
    /// simply keep: why an unchanged service restarts (D23).
    pub fn waits_for(&self, name: &LogicalName, running: Option<&Self>) -> BTreeSet<LogicalName> {
        [Some(self), running]
            .into_iter()
            .flatten()
            .filter_map(|plan| plan.services().get(name))
            .flat_map(|service| &service.depends_on)
            .filter(|dependency| {
                self.0
                    .effects
                    .get(*dependency)
                    .is_some_and(|effect| effect.action != Action::Keep)
            })
            .cloned()
            .collect()
    }
    /// The running services a Promote of this Plan stops before it starts
    /// the Plan.
    pub fn stopped(&self) -> BTreeSet<LogicalName> {
        self.0
            .effects
            .iter()
            .filter(|(_, effect)| effect.action.stops())
            .map(|(name, _)| name.clone())
            .collect()
    }
    /// What a command does to every service of this Plan because it was
    /// asked to: a start, a restart, a stop.
    pub fn requested(&self, action: Action) -> Effects {
        self.0
            .services
            .keys()
            .map(|name| (name.clone(), ServiceEffect::requested(action)))
            .collect()
    }
    pub fn published(&self) -> &[PublishedPort] {
        &self.0.published
    }
    /// The networks of the Store its services join.
    pub fn networks(&self) -> &[Attachment] {
        &self.0.networks
    }
    pub fn backend(&self) -> &BackendPlan {
        &self.0.backend
    }
    pub fn created_at(&self) -> Timestamp {
        self.0.created_at
    }
    pub fn created_by(&self) -> OperationId {
        self.0.created_by
    }
}
