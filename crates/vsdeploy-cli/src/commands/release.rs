//! `vsd release`: the Releases of the Project on a Target.
use super::{PruneArgs, PruneQuestion, at};
use crate::{
    confirm::Weight,
    elsewhere::Effect,
    error::Result,
    options::{Agreed, OnProject, OnTarget, Rows, Waiting, Written},
    output::Format,
    progress::Ui,
    render::advice,
    run::{Action, Site, Stage, on_target, release_label},
    scope::{Chosen, Field, Scope, Unwritten},
};
use clap::Subcommand;
use vsdeploy_backends::manifest_definitions;
use vsdeploy_domain::{InstallationName, ReleaseId, ReleaseRef, ReleaseSequence, payload::Payload};
use vsdeploy_project as project;
use vsdeploy_protocol::{OperationDetail, selector::Lookup};
use vsdeploy_workspace::{
    pruning,
    references::{self, BoundRelease},
    releases::{self, Publication, Publish},
    target::Target,
    workdir::following::Following,
};

#[derive(Subcommand)]
pub(crate) enum ReleaseCommand {
    /// Bundle the Project's sources and publish them as a Release
    ///
    /// An artifact whose build inputs did not change since an earlier
    /// publish reuses that image without a build; --no-cache builds every
    /// artifact again. The configuration copy of the context's Installation
    /// then follows the new Release: `vsd config push` sends it for that
    /// Release, and `vsd deploy` deploys it.
    Publish {
        #[command(flatten)]
        on: OnTarget,
        /// Capture this Git commit, tag or branch instead of the directory's
        /// bytes
        #[arg(long, value_name = "REF")]
        git_ref: Option<String>,
        /// Build every artifact again, without recorded builds and without
        /// the builder's layer cache
        #[arg(long)]
        no_cache: bool,
        #[command(flatten)]
        waiting: Waiting,
        #[command(flatten)]
        agreed: Agreed,
    },
    /// List the Project's Releases, newest first
    #[command(visible_alias = "ls")]
    List {
        #[command(flatten)]
        on: OnProject,
        #[command(flatten)]
        page: Rows,
        /// Only Releases after this row: the number of the last Release
        /// shown
        #[arg(long, value_name = "NUMBER", value_parser = clap::value_parser!(u64).range(1..))]
        after: Option<u64>,
    },
    /// Show one Release with what it declares
    Show {
        /// The Release, by number, ID or ID prefix [context]
        #[arg(value_name = "RELEASE")]
        release: Option<Written<ReleaseRef>>,
        #[command(flatten)]
        on: OnProject,
    },
    /// Remove a Release that nothing uses, and the images only it used
    #[command(visible_alias = "rm")]
    Remove {
        /// The Release, by number, ID or ID prefix
        #[arg(value_name = "RELEASE")]
        release: Written<ReleaseRef>,
        #[command(flatten)]
        on: OnProject,
        #[command(flatten)]
        waiting: Waiting,
        #[command(flatten)]
        agreed: Agreed,
    },
    /// Remove unused Releases, keeping the newest N of them
    ///
    /// Keeps every Release a Revision uses, then the newest N of the others.
    /// Removes the rest, oldest first, each with an ordinary `release
    /// remove`, and stops at the first that fails. `vsd revision prune`
    /// frees the Releases old Revisions hold.
    #[command(after_help = "Examples:\n  vsd release prune --keep 3 --dry-run\n  \
                            vsd release prune --keep 3 --yes")]
    Prune {
        /// How many to keep besides those a Revision uses
        #[arg(long, value_name = "COUNT")]
        keep: usize,
        #[command(flatten)]
        decision: PruneArgs,
        #[command(flatten)]
        on: OnProject,
    },
}

pub(crate) async fn run(command: ReleaseCommand, ui: &Ui) -> Result<()> {
    match command {
        ReleaseCommand::Publish {
            on,
            git_ref,
            no_cache,
            waiting,
            agreed,
        } => {
            let publishing = Publishing {
                git_ref,
                no_cache,
                wait: !waiting.no_wait,
                yes: agreed.yes,
            };
            Box::pin(publish(&on, publishing, ui)).await
        }
        ReleaseCommand::List { on, page, after } => {
            let target = on_target(&on.on);
            let scope = Scope::project(&target, on.project.as_ref());
            let mut stage = Stage::reach(ui, scope, Effect::Reads).await?;
            let before = after.map(ReleaseSequence::new);
            let page = releases::list(&mut stage.link, page.limit, before).await?;
            stage.finish(page).await
        }
        ReleaseCommand::Show { release, on } => show(release.as_ref(), &on, ui).await,
        ReleaseCommand::Remove {
            release,
            on,
            waiting,
            agreed,
        } => remove(&release, &on, (!waiting.no_wait, agreed.yes), ui).await,
        ReleaseCommand::Prune { keep, decision, on } => prune(keep, decision, &on, ui).await,
    }
}

/// How `release publish` was asked for.
struct Publishing {
    git_ref: Option<String>,
    no_cache: bool,
    wait: bool,
    yes: bool,
}

/// What a publish that no copy follows leaves: the copies stay on their
/// Release, and a deploy of theirs runs the old code.
fn left_behind(target: &Target, following: &Following, published: Option<u64>) -> Option<String> {
    let others = match following {
        Following::Copy(_) => return None,
        Following::Unreadable(error) => {
            return Some(format!(
                "vsd: no configuration copy follows the new Release: {error}"
            ));
        }
        Following::Nothing { others } => others,
    };
    let names: Vec<&str> = others.iter().map(InstallationName::as_str).collect();
    let (name, which) = match names[..] {
        [] => return None,
        [only] => (only, String::new()),
        [..] => ("INSTALLATION", format!(" ({})", names.join(", "))),
    };
    let release = published.map_or_else(|| "N".to_owned(), |number| number.to_string());
    Some(format!(
        "No configuration copy follows the new Release: the context names no Installation with one. \
         Send one for it with `vsd config push -t {target} -i {name} --release {release}`{which}"
    ))
}

/// The command that deploys a new Release where the context points. It names
/// the Installation only when it would not find it by itself: a command that
/// names all it acts on asks no question.
fn next(site: &Site, following: &Following, release: u64) -> Option<String> {
    let on = following.copy()?.of_installation();
    let mut next = format!("Next: vsd deploy --release {release}");
    if !site.now_at(&on) {
        next = format!("{next} {}", advice::scope(&on));
    }
    Some(next)
}

async fn publish(on: &OnTarget, publishing: Publishing, ui: &Ui) -> Result<()> {
    let on = on_target(on);
    let site = Site::find()?;
    let place = site.place(&Scope::target(&on))?;
    // What the directory cannot publish is said before a server is asked.
    let options = project::SourceOptions {
        revision: publishing.git_ref,
    };
    let work = project::bundle(
        site.copy()?.root().to_path_buf(),
        options,
        manifest_definitions(),
    );
    let bundle = ui.progress.interrupts.stoppable(work).await?;
    let mut stage = Stage::at(ui, site, place).await?;
    let action = Action {
        command: "release publish",
        weight: Weight::Changes,
        installation: None,
        object: None,
        yes: publishing.yes,
    };
    let context = stage.context(None);
    stage.begin(&action, context).await?;
    let publication = Publication {
        project_name: bundle.project.definition().sections().name().clone(),
        package: Payload::new(bundle.size, bundle.digest)?,
        archive: &bundle.path,
    };
    let at = stage
        .place
        .lineage()
        .and_then(|entry| entry.installation.as_ref());
    let following = stage.site.copy()?.following(stage.link.target(), at);
    let publish = Publish {
        no_cache: publishing.no_cache,
        follows: following.copy(),
        wait: publishing.wait,
    };
    // That the copy follows the new Release is said when the outcome is
    // learned, by this command or a later one (`crate::progress`).
    let answer = releases::publish(&mut stage.link, publication, publish).await?;
    let published = match answer.operation.detail.as_deref() {
        Some(OperationDetail::Published(release)) => Some(release.summary.sequence.get()),
        Some(_) | None => None,
    };
    if (published.is_some() || !publishing.wait)
        && let Some(line) = left_behind(stage.link.target(), &following, published)
    {
        eprintln!("{line}");
    }
    let next = published
        .filter(|_| matches!(stage.format(), Format::Text | Format::Wide))
        .and_then(|release| next(&stage.site, &following, release));
    stage.sent(answer, publishing.wait).await?;
    if let Some(next) = next {
        eprintln!("{next}");
    }
    Ok(())
}

/// The Release a command names, found on the server.
async fn found(
    stage: &mut Stage<'_>,
    chosen: Chosen<vsdeploy_protocol::selector::ReleaseLookup>,
) -> Result<BoundRelease> {
    let [release] = stage
        .resolve([Lookup::Release(chosen.value)], chosen.origin)
        .await?;
    Ok(references::release(release)?)
}

async fn show(release: Option<&Written<ReleaseRef>>, on: &OnProject, ui: &Ui) -> Result<()> {
    let target = on_target(&on.on);
    let scope = Scope::project(&target, on.project.as_ref()).object(at(release), Field::Release);
    let mut stage = Stage::reach(ui, scope, Effect::Reads).await?;
    let chosen = stage.place.release(release, Unwritten::Context);
    let chosen = stage.place.required(chosen, "Release")?;
    let release = found(&mut stage, chosen).await?;
    let detail = releases::show(&mut stage.link, release.id).await?;
    stage.finish(detail).await
}

async fn remove(
    release: &Written<ReleaseRef>,
    on: &OnProject,
    (wait, yes): (bool, bool),
    ui: &Ui,
) -> Result<()> {
    let target = on_target(&on.on);
    let scope = Scope::project(&target, on.project.as_ref())
        .object(at(Some(release)), Field::Release)
        .unattended(yes);
    let mut stage = Stage::reach(ui, scope, Effect::Removes).await?;
    let chosen = stage.place.release(Some(release), Unwritten::Default);
    let chosen = stage.place.required(chosen, "Release")?;
    let origin = chosen.origin;
    let release = found(&mut stage, chosen).await?;
    let action = Action {
        command: "release remove",
        weight: Weight::Removes,
        installation: None,
        object: Some(Chosen {
            value: release_label(&release.label),
            origin,
        }),
        yes,
    };
    // A removal never makes its object current: the context stays as it is.
    let context = stage.context(None);
    stage.begin(&action, context).await?;
    let answer = pruning::release_remove(&mut stage.link, release.id, wait).await?;
    stage.sent(answer, wait).await
}

async fn prune(keep: usize, decision: PruneArgs, on: &OnProject, ui: &Ui) -> Result<()> {
    let target = on_target(&on.on);
    let scope = Scope::project(&target, on.project.as_ref()).unattended(decision.agreed.yes);
    let mut stage = Stage::reach(ui, scope, Effect::Removes).await?;
    let action = Action {
        command: "release prune",
        weight: Weight::Removes,
        installation: None,
        object: None,
        yes: decision.agreed.yes,
    };
    eprintln!("{}", stage.acting(&action));
    let asking = stage.asking(&action);
    let context = stage.context(None);
    stage.link.record(context);
    let question = PruneQuestion {
        args: decision,
        what: "Release",
        asking: &asking,
    };
    let confirm = async |decided: &pruning::Decision<ReleaseId>| question.confirm(decided).await;
    let mut pruned = pruning::release_prune(&mut stage.link, keep, confirm).await?;
    pruned.project = on
        .project
        .as_ref()
        .map(|address| address.project().to_string());
    stage.finish(pruned).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_publish_names_the_copies_it_leaves_behind() {
        let target = "box/main".parse().unwrap();
        let line = |names: &[&str], published| {
            let others = names.iter().map(|name| name.parse().unwrap()).collect();
            left_behind(&target, &Following::Nothing { others }, published)
        };
        assert_eq!(line(&[], Some(6)), None);
        let one = line(&["web"], Some(6)).unwrap();
        assert!(
            one.ends_with("`vsd config push -t box/main -i web --release 6`"),
            "{one}"
        );
        let two = line(&["api", "web"], None).unwrap();
        assert!(
            two.ends_with("-i INSTALLATION --release N` (api, web)"),
            "{two}"
        );
    }
}
