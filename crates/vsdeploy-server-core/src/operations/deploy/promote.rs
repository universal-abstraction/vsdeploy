//! Promote with the replace strategy (D23): stop what the Plan's effects say
//! (D37), start the new Plan, wait until it is ready.
use crate::{
    pipeline::{Deploy, Ports, StepError, Steps},
    store::{StoreError, checks, installations, operations, releases, revisions},
};
use std::collections::BTreeSet;
use vsdeploy_domain::{
    Digest, RuleError,
    check::Check,
    installation::{Installation, Promotion, Selection},
    operation::{PromotePhase, Promoted, command::Promote},
    plan::Plan,
    revision::Revision,
    settings::HostBinding,
};

use super::{Context, active_plan, context, deploy, gone, plan_of, volumes};
use crate::operations::configs::Files;

/// Everything a Promote reads before it begins, with what its command
/// allows.
struct Promoting {
    context: Context,
    plan: Plan,
    checks: Vec<Check>,
    old: Option<Plan>,
    files: Files,
    allow_downgrade: bool,
}

impl Promoting {
    /// The host bindings this Promote adds: what the old version publishes may
    /// be its own, so whether another program holds it cannot be told.
    fn new_bindings(&self) -> Vec<HostBinding> {
        let old = self.old.as_ref().map_or(&[][..], Plan::published);
        let published = self.plan.published().iter().map(|port| port.binding);
        published
            .filter(|new| !old.iter().any(|old| old.binding.conflicts_with(new)))
            .collect()
    }
}

fn promoting(steps: &Steps<'_, '_, Promote>, command: &Promote) -> Result<Promoting, StepError> {
    let id = command.installation;
    let (context, plan, old, checks) = steps.read(|db| {
        let plan = match plan_of(db, id, command.plan)? {
            Ok(plan) => plan,
            Err(error) => return Ok(Err(error)),
        };
        let context = match context(db, id, plan.revision_id())? {
            Ok(context) => context,
            Err(error) => return Ok(Err(error)),
        };
        let old = active_plan(db, &context.installation)?;
        let checks = checks::of_plan(db, plan.id())?;
        Ok(Ok((context, plan, old, checks)))
    })??;
    Ok(Promoting {
        files: Files::load(steps.root(), steps.key(), &context.revision)?,
        context,
        plan,
        checks,
        old,
        allow_downgrade: command.allow_downgrade,
    })
}

pub(in crate::operations) fn promote(
    command: &Promote,
    mut steps: Steps<'_, '_, Promote>,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let deploy = deploy(ports)?;
    let promoting = promoting(&steps, command)?;
    if promoting.plan.strategy().restart() != &command.restart {
        return Err(RuleError::StrategyMismatch(promoting.plan.id()).into());
    }
    let id = command.installation;
    let volumes = volumes(&promoting.context.installation, &promoting.context.revision);
    deploy.resources.verify(id, &volumes, ports.work)?;
    deploy
        .lifecycle
        .publishable(&promoting.new_bindings(), ports.work)?;
    deploy
        .lifecycle
        .networks_usable(&promoting.plan, ports.work)?;
    let by = steps.operation();
    steps.enter_with(PromotePhase::StoppingApplication, |tx| {
        let mut current = installations::get(tx, id)?.ok_or_else(|| gone(id))?;
        let promotion = Promotion {
            checks: &promoting.checks,
            plan: &promoting.plan,
            revision: &promoting.context.revision,
            release: &promoting.context.release,
            allow_downgrade: promoting.allow_downgrade,
        };
        current.begin_promotion(promotion, by)?;
        installations::update(tx, &current)?;
        Ok(())
    })?;
    replace(&mut steps, deploy, &promoting, ports)?;
    let promoted = Promoted {
        selection: Selection::new(promoting.context.revision.id(), promoting.plan.id()),
        effects: promoting.plan.effects().clone(),
    };
    let now = steps.now();
    steps.record(|tx| {
        let mut current = installations::get(tx, id)?.ok_or_else(|| gone(id))?;
        current.complete_promotion(&promoting.context.release, promoting.allow_downgrade, by)?;
        installations::update(tx, &current)?;
        releases::record_start(tx, &promoting.context.release, now, by)?;
        Ok(promoted)
    })
}

/// The code a rollback goes back from, by the digest of its package: of what
/// runs now, and of every Revision after its source that ran, also one a
/// `rollback N` passes over. Nothing when `revision` is no copy.
fn left_behind(
    db: &rusqlite::Connection,
    current: &Installation,
    revision: &Revision,
) -> Result<BTreeSet<Digest>, StoreError> {
    let Some(source) = revision.copied_from() else {
        return Ok(BTreeSet::new());
    };
    let mut ran = operations::revisions_that_ran(db, current.id())?;
    ran.extend(current.active().map(|selection| selection.revision()));
    let mut left = BTreeSet::new();
    for id in ran {
        let Some(found) = revisions::get(db, id)? else {
            continue;
        };
        if found.number() > source.number
            && let Some(release) = releases::get(db, found.release_id())?
        {
            left.insert(release.package());
        }
    }
    Ok(left)
}

/// The replace strategy after its first phase: autostart off, the services
/// the Plan's effects stop are stopped ([`Plan::stopped`], D23), the new
/// selection becomes active, every service of it starts (the kept ones keep
/// running) and must become ready, autostart on.
fn replace(
    steps: &mut Steps<'_, '_, Promote>,
    deploy: Deploy<'_>,
    promoting: &Promoting,
    ports: &mut Ports<'_>,
) -> Result<(), StepError> {
    let id = promoting.plan.installation_id();
    let instance = promoting.plan.instance();
    let lifecycle = deploy.lifecycle;
    lifecycle.autostart(id, instance, false, ports.work)?;
    let stopped = promoting.plan.stopped();
    let names: Vec<&str> = stopped
        .iter()
        .map(vsdeploy_domain::LogicalName::as_str)
        .collect();
    ports.work.note(&format!(
        "stopping {}",
        if names.is_empty() {
            "no service".to_owned()
        } else {
            names.join(", ")
        }
    ));
    if let Some(old) = &promoting.old {
        lifecycle.stop(old, &stopped, ports.work)?;
    }
    let by = steps.operation();
    let Context {
        release, revision, ..
    } = &promoting.context;
    steps.enter_with(PromotePhase::StartingApplication, |tx| {
        let mut current = installations::get(tx, id)?.ok_or_else(|| gone(id))?;
        let left = left_behind(tx, &current, revision)?;
        current.switch_promotion(release, left, by)?;
        installations::update(tx, &current)?;
        Ok(())
    })?;
    lifecycle.start(&promoting.plan, &promoting.files.refs(), ports.work)?;
    steps.enter(PromotePhase::WaitingForReadiness)?;
    lifecycle.ready(&promoting.plan, ports.work)?;
    lifecycle.autostart(id, instance, true, ports.work)?;
    Ok(())
}
