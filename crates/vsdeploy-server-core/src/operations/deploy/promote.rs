//! Promote with the replace strategy (D23): stop what the Plan's effects say
//! (D37), start the new Plan, wait until it is ready.
use crate::{
    pipeline::{Deploy, Ports, StepError, Steps},
    store::{StoreError, checks, installations, operations, releases, revisions},
};
use std::collections::BTreeSet;
use vsdeploy_backend::{Lifecycle, Work};
use vsdeploy_domain::{
    Digest, LogicalName, RuleError,
    check::Check,
    installation::{Installation, Promotion, Selection},
    operation::{PromotePhase, Promoted, command::Promote},
    plan::Plan,
    release::Release,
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

/// Whether the host still has what a Plan takes from it: its ports, its
/// networks, and the services it keeps as vsd installed them. A Check asks so
/// that a person hears it before the question, a Promote again before anything
/// stops. A port the version that runs has is not asked about: it is its own.
pub(super) fn host_has_room(
    lifecycle: &dyn Lifecycle,
    (plan, old): (&Plan, Option<&Plan>),
    work: &mut dyn Work,
) -> Result<(), StepError> {
    let old = old.map_or(&[][..], Plan::published);
    let published = plan.published().iter().map(|port| port.binding);
    let new: Vec<HostBinding> = published
        .filter(|new| !old.iter().any(|old| old.binding.conflicts_with(new)))
        .collect();
    lifecycle.publishable(&new, work)?;
    lifecycle.networks_usable(plan, work)?;
    // A service this deploy stops is installed anew; one it keeps is not
    // touched, and a start would refuse it once others are stopped.
    let stopped = plan.stopped();
    let altered = lifecycle.altered(plan, work)?;
    as_installed(altered.difference(&stopped).cloned().collect())
}

/// Refuse services that run with a definition vsd did not install.
pub(super) fn as_installed(altered: Vec<LogicalName>) -> Result<(), StepError> {
    if altered.is_empty() {
        Ok(())
    } else {
        Err(RuleError::DefinitionChanged(altered).into())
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
    let plans = (&promoting.plan, promoting.old.as_ref());
    host_has_room(deploy.lifecycle, plans, ports.work)?;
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

/// The code a Promote of `next` goes back from, by the digest of its package:
/// of every later Release that ran, however the older one came back. Nothing
/// when `next` is no older than what runs.
fn left_behind(
    db: &rusqlite::Connection,
    current: &Installation,
    next: &Release,
) -> Result<BTreeSet<Digest>, StoreError> {
    let Some(active) = current.active().map(|selection| selection.revision()) else {
        return Ok(BTreeSet::new());
    };
    let release_of = |id| -> Result<Option<Release>, StoreError> {
        match revisions::get(db, id)? {
            Some(revision) => releases::get(db, revision.release_id()),
            None => Ok(None),
        }
    };
    let later = |release: &Release| release.sequence() > next.sequence();
    let Some(from) = release_of(active)?.filter(later) else {
        return Ok(BTreeSet::new());
    };
    let mut left = BTreeSet::from([from.package()]);
    for id in operations::runs(db, current.id())? {
        left.extend(
            release_of(id)?
                .filter(later)
                .map(|release| release.package()),
        );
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
    let names: Vec<&str> = stopped.iter().map(LogicalName::as_str).collect();
    ports.work.note(&format!(
        "stopping {}",
        if names.is_empty() {
            "no service".to_owned()
        } else {
            names.join(", ")
        }
    ));
    if let Some(old) = &promoting.old {
        let mut killed = Vec::new();
        let done = lifecycle.stop(old, &stopped, &mut killed, ports.work);
        steps.notice(killed)?;
        done?;
    }
    let by = steps.operation();
    let release = &promoting.context.release;
    steps.enter_with(PromotePhase::StartingApplication, |tx| {
        let mut current = installations::get(tx, id)?.ok_or_else(|| gone(id))?;
        let left = left_behind(tx, &current, release)?;
        current.switch_promotion(release, left, by)?;
        installations::update(tx, &current)?;
        Ok(())
    })?;
    // What a deploy keeps running is no news: its Plan says so.
    let mut kept = Vec::new();
    lifecycle.start(
        &promoting.plan,
        &promoting.files.refs(),
        &mut kept,
        ports.work,
    )?;
    steps.enter(PromotePhase::WaitingForReadiness)?;
    lifecycle.ready(&promoting.plan, ports.work)?;
    steps.enter(PromotePhase::EnablingAutostart)?;
    lifecycle.autostart(id, instance, true, ports.work)?;
    Ok(())
}
