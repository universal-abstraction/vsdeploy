//! Finding a Project that is not the directory's, or an Installation of it
//! (D61): the servers are asked for the Project by the name a person knows it
//! by. What the command goes on with is always one Project or Installation;
//! where several fit, it stops and prints the command for each of them.
use crate::{
    address::{Elsewhere, Part},
    again::Again,
    error::Result,
    scope::{Chosen, Origin, Place},
};
use std::fmt;
use vsdeploy_domain::{InstallationId, ProjectId, ProjectName};
use vsdeploy_protocol::{
    FOUND_MAX, Find, FoundInstallation, FoundProject, FoundProjects, InstallationSelector,
    ProjectLabel,
};
use vsdeploy_workspace::{
    fleet::{self, Fleet, Patience},
    home::Home,
    link::{Endpoint, Link},
    names::KnownProject,
    target::{Target, project_part},
};

/// What a command does to what it looks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    Reads,
    /// A Store is never chosen for it.
    Changes,
    /// Nor is the only Installation of a Project.
    Removes,
}

/// The command that looks for a Project or an Installation.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Seeking<'a> {
    pub(crate) effect: Effect,
    pub(crate) typed: &'a Again,
}

/// The whole address of what fits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Address {
    target: Target,
    /// As an address names it ([`project_part`]).
    project: String,
    /// Its name, or the ID it was asked for by; `None` for a Project.
    installation: Option<InstallationSelector>,
}
impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.target, self.project)?;
        match &self.installation {
            Some(name) => write!(f, "/{name}"),
            None => Ok(()),
        }
    }
}

/// Why a command outside the Project's directory did not find the one
/// Project or Installation it acts on.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum SeekError {
    #[error("no Remote profile lists a Store, so there is no server to ask")]
    NoStore,
    #[error("{named} not found on {}{}", listed(.asked), unanswered(.silent))]
    NotFound {
        named: String,
        asked: Vec<Target>,
        silent: Vec<Silent>,
        /// The name could be an Installation's: one word is a Project here.
        word: bool,
    },
    #[error("the Project {named} has no Installation {}{}", of(.wanted.as_ref(), .on), unanswered(.silent))]
    NoInstallation {
        named: String,
        wanted: Option<String>,
        on: Vec<Target>,
        silent: Vec<Silent>,
    },
    /// Several fit.
    #[error("{named} fits {}{} {}, name one{}", .fits.len(), or_more(*.more), kind(.fits), unanswered(.silent))]
    Several {
        named: String,
        fits: Vec<Address>,
        more: bool,
        silent: Vec<Silent>,
        again: Vec<String>,
    },
    /// A removal of the only Installation of a Project, which was not named.
    #[error("{named} is a Project: a command that removes needs the name of its Installation")]
    Unnamed {
        named: String,
        fits: Vec<Address>,
        again: Vec<String>,
    },
    /// More Projects than a server answers with, so nothing shows that an
    /// Installation is the only one that fits.
    #[error("{project} names more than {FOUND_MAX} Projects on {}, name one by its ID", listed(.on))]
    Crowded { project: String, on: Vec<Target> },
    /// A change with several Stores configured and none named.
    #[error(
        "this command changes a server, and this machine knows several Stores: name one. {named} is on {}{}",
        stores_of(.fits), unanswered(.silent)
    )]
    NoStoreNamed {
        named: String,
        fits: Vec<Address>,
        silent: Vec<Silent>,
        again: Vec<String>,
    },
}

/// A server that could not say whether it has the Project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Silent {
    /// The Target, or the name of a profile that cannot be read.
    pub(crate) place: String,
    pub(crate) why: String,
}

fn listed(targets: &[Target]) -> String {
    let mut names: Vec<String> = Vec::new();
    for target in targets {
        let name = target.to_string();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(", ")
}
fn kind(fits: &[Address]) -> &'static str {
    if fits.iter().any(|fit| fit.installation.is_some()) {
        "Installations"
    } else {
        "Projects"
    }
}
fn stores_of(fits: &[Address]) -> String {
    let targets: Vec<Target> = fits.iter().map(|on| on.target.clone()).collect();
    listed(&targets)
}
fn of(wanted: Option<&String>, on: &[Target]) -> String {
    match wanted {
        Some(wanted) => format!("{wanted} on {}", listed(on)),
        None => format!("on {}", listed(on)),
    }
}
fn or_more(more: bool) -> &'static str {
    if more { " or more" } else { "" }
}
pub(crate) fn unanswered(silent: &[Silent]) -> String {
    let mut text = String::new();
    for Silent { place, why } in silent {
        text.push_str("; ");
        text.push_str(place);
        text.push_str(" did not say (");
        text.push_str(why);
        text.push(')');
    }
    text
}

impl SeekError {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::NoStore | Self::NoStoreNamed { .. } => "target_not_selected",
            Self::NotFound { .. } | Self::NoInstallation { .. } => "not_found",
            Self::Unnamed { .. } => "installation_not_selected",
            Self::Several { .. } | Self::Crowded { .. } => "ambiguous_address",
        }
    }

    /// The addresses that fit, for a machine that chooses one.
    pub(crate) fn addresses(&self) -> Vec<String> {
        match self {
            Self::Several { fits, .. }
            | Self::Unnamed { fits, .. }
            | Self::NoStoreNamed { fits, .. } => fits.iter().map(ToString::to_string).collect(),
            Self::NoStore
            | Self::NotFound { .. }
            | Self::NoInstallation { .. }
            | Self::Crowded { .. } => Vec::new(),
        }
    }

    /// The `try` and `or` lines: the command again for each that fits.
    pub(crate) fn advice(&self) -> Vec<(&'static str, String)> {
        let one = |text: &str| vec![("try", text.to_owned())];
        match self {
            Self::NoStore => one("vsd remote example, for a profile to start from"),
            Self::NotFound { word: true, .. } => one(
                "vsd status, which lists everything; outside a Project directory one word names a Project, \
                 and PROJECT/INSTALLATION one of its Installations",
            ),
            Self::NotFound { .. } | Self::NoInstallation { .. } => {
                one("vsd status, which lists everything")
            }
            Self::Crowded { .. } => {
                one("vsd status, which shows the IDs of Projects with the same name")
            }
            Self::Several { again, .. }
            | Self::Unnamed { again, .. }
            | Self::NoStoreNamed { again, .. } => {
                let labels = std::iter::once("try").chain(std::iter::repeat("or"));
                labels.zip(again.iter().cloned()).collect()
            }
        }
    }
}

/// What the search of one command goes on with.
pub(crate) struct Sought {
    pub(crate) link: Link,
    pub(crate) place: Place,
    pub(crate) project: ProjectId,
}

/// What fits, by the server that has it.
struct Fit {
    /// Which of the asked servers has it.
    server: usize,
    project: ProjectId,
    /// `None` for a Project.
    installation: Option<InstallationId>,
    on: Address,
}

/// Find what the command names: on the Store the command names, on the only one
/// there is, or on every one.
pub(crate) async fn seek(home: &Home, wanted: Elsewhere, seeking: Seeking<'_>) -> Result<Sought> {
    let query = Find {
        project: wanted.project.clone(),
        installation: match &wanted.part {
            Part::Installation(installation) => Some(installation.clone()),
            Part::Project | Part::Only => None,
        },
    };
    let (endpoint, origin) = if let Some(chosen) = &wanted.target {
        let endpoint = Endpoint::of(&home.remotes(), chosen.value.clone())?;
        (endpoint, chosen.origin)
    } else {
        let fleet = Fleet::of(&home.remotes())?;
        match fleet.only() {
            Some(only) => (only.clone(), Origin::Only),
            None => return search(home, fleet, &wanted, seeking, query).await,
        }
    };
    let target = endpoint.target().clone();
    let mut link = Link::open(endpoint, None, home.tickets()).await?;
    let found = fleet::find(&mut link, query).await?;
    learn(home, link.endpoint(), &wanted.part, &found);
    let answers = vec![(target, found)];
    let fit = one(&answers, Vec::new(), &wanted, seeking)?;
    Ok(sought(link, &fit, &wanted, origin))
}

/// Ask every Store at once.
async fn search(
    home: &Home,
    fleet: Fleet,
    wanted: &Elsewhere,
    seeking: Seeking<'_>,
    query: Find,
) -> Result<Sought> {
    if fleet.stores().next().is_none() && fleet.broken.is_empty() {
        return Err(SeekError::NoStore.into());
    }
    let mut silent: Vec<Silent> = fleet
        .broken
        .iter()
        .map(|(name, error)| Silent {
            place: format!("the Remote {name}"),
            why: error.reason(),
        })
        .collect();
    let asked = fleet::search(fleet.servers, &home.tickets(), Patience::default(), query).await;
    let mut answers = Vec::new();
    let mut links = Vec::new();
    for server in asked {
        let targets = server.server.stores.iter().map(Endpoint::target);
        let mut targets = targets.cloned();
        for (answer, target) in server.answers.into_iter().zip(&mut targets) {
            match answer {
                Ok((link, found)) => {
                    learn(home, link.endpoint(), &wanted.part, &found);
                    answers.push((target, found));
                    links.push(link);
                }
                Err(error) => silent.push(Silent {
                    place: target.to_string(),
                    why: error.to_string(),
                }),
            }
        }
        if let Some(error) = server.failed {
            silent.push(Silent {
                place: listed(&targets.collect::<Vec<_>>()),
                why: error.to_string(),
            });
        }
    }
    let fit = one(&answers, silent.clone(), wanted, seeking)?;
    for silent in &silent {
        eprintln!(
            "vsd: {} did not say whether it has it: {}",
            silent.place, silent.why
        );
    }
    // A list does not say itself which server it is of.
    if wanted.part == Part::Project {
        eprintln!("vsd: found {}", fit.on);
    }
    let link = links.swap_remove(fit.server);
    Ok(sought(link, &fit, wanted, Origin::Found))
}

/// Keep what a server answered for completion: the Projects with all their
/// Installations, or that they do not have the one that was named.
fn learn(home: &Home, endpoint: &Endpoint, part: &Part, found: &FoundProjects) {
    let names = home.names();
    for FoundProject {
        project,
        installations,
    } in &found.projects
    {
        match part {
            Part::Project | Part::Only if installations.len() < FOUND_MAX => {
                let known = KnownProject {
                    id: project.id,
                    name: project.name.clone(),
                    installations: installations.iter().map(|it| it.name.clone()).collect(),
                };
                names.project(endpoint, &known);
            }
            Part::Installation(InstallationSelector::Name(name)) if installations.is_empty() => {
                names.forget(endpoint, project.id, name);
            }
            // The Installation the command goes on with is learned there.
            Part::Project | Part::Only | Part::Installation(_) => {}
        }
    }
}

fn sought(link: Link, fit: &Fit, wanted: &Elsewhere, target: Origin) -> Sought {
    // An Installation nobody named was found; one that was named keeps
    // where its name came from.
    let origin = match wanted.part {
        Part::Only if wanted.origin == Origin::Written => Origin::Found,
        Part::Only | Part::Project | Part::Installation(_) => wanted.origin,
    };
    let place = Place::elsewhere(
        Chosen {
            value: fit.on.target.clone(),
            origin: target,
        },
        &fit.on.project,
        fit.installation.map(|id| Chosen {
            value: InstallationSelector::Id(id),
            origin,
        }),
    );
    Sought {
        link: link.within(fit.project),
        place,
        project: fit.project,
    }
}

/// The one thing that fits among the answers, or why there is not one.
fn one(
    answers: &[(Target, FoundProjects)],
    silent: Vec<Silent>,
    wanted: &Elsewhere,
    seeking: Seeking<'_>,
) -> std::result::Result<Fit, SeekError> {
    let named = wanted.named();
    crowded(answers, wanted)?;
    let mut fits = fits(answers, wanted);
    let without_store = seeking.effect != Effect::Reads
        && wanted.target.is_none()
        && answers.len() + silent.len() > 1;
    let unnamed = seeking.effect == Effect::Removes && wanted.part == Part::Only;
    if fits.len() == 1 && !without_store && !unnamed {
        return Ok(fits.remove(0));
    }
    if fits.is_empty() {
        return Err(nothing(answers, silent, wanted));
    }
    let full = |found: &FoundProjects| {
        let mut projects = found.projects.iter();
        projects.any(|it| it.installations.len() == FOUND_MAX)
    };
    let more = wanted.part != Part::Project && answers.iter().any(|(_, found)| full(found));
    let only = fits.len() == 1;
    let fits: Vec<Address> = fits.into_iter().map(|fit| fit.on).collect();
    let again = |on: &Address| seeking.typed.on(on, on.installation.is_some());
    let again: Vec<String> = fits.iter().map(again).collect();
    Err(if without_store {
        SeekError::NoStoreNamed {
            named,
            fits,
            silent,
            again,
        }
    } else if only {
        SeekError::Unnamed { named, fits, again }
    } else {
        SeekError::Several {
            named,
            fits,
            more,
            silent,
            again,
        }
    })
}

/// Why nothing fits: a wrong Installation is told from a wrong Project.
fn nothing(
    answers: &[(Target, FoundProjects)],
    silent: Vec<Silent>,
    wanted: &Elsewhere,
) -> SeekError {
    let targets = |has: bool| {
        let asked = answers.iter();
        let has = asked.filter(move |(_, found)| !has || !found.projects.is_empty());
        has.map(|(target, _)| target.clone()).collect()
    };
    let on: Vec<Target> = targets(true);
    if on.is_empty() {
        return SeekError::NotFound {
            named: wanted.named(),
            asked: targets(false),
            silent,
            word: wanted.part == Part::Only,
        };
    }
    SeekError::NoInstallation {
        named: wanted.project.to_string(),
        wanted: match &wanted.part {
            Part::Installation(installation) => Some(installation.to_string()),
            Part::Project | Part::Only => None,
        },
        on,
        silent,
    }
}

/// Refuse to choose when a server knows more such Projects than it said.
fn crowded(
    answers: &[(Target, FoundProjects)],
    wanted: &Elsewhere,
) -> std::result::Result<(), SeekError> {
    let on: Vec<Target> = answers
        .iter()
        .filter(|(_, found)| found.more)
        .map(|(target, _)| target.clone())
        .collect();
    if on.is_empty() {
        return Ok(());
    }
    Err(SeekError::Crowded {
        project: wanted.project.to_string(),
        on,
    })
}

/// Every Project or Installation the servers found, each by an address that
/// finds it alone. A Project that was asked for by its ID keeps it: nothing was
/// said about others with its name. So does an Installation, whose name another
/// one may have by now.
fn fits(answers: &[(Target, FoundProjects)], wanted: &Elsewhere) -> Vec<Fit> {
    let asked: &ProjectName = &wanted.project;
    let by = |found: &FoundInstallation| match &wanted.part {
        Part::Installation(InstallationSelector::Id(_) | InstallationSelector::Prefix(_)) => {
            InstallationSelector::Id(found.id)
        }
        Part::Installation(InstallationSelector::Name(_)) | Part::Project | Part::Only => {
            InstallationSelector::Name(found.name.clone())
        }
    };
    let mut fits = Vec::new();
    for (server, (target, found)) in answers.iter().enumerate() {
        let twins = |label: &ProjectLabel| {
            let named = found
                .projects
                .iter()
                .filter(|it| it.project.name == label.name);
            named.count() > 1
        };
        for it in &found.projects {
            let ProjectLabel { name, id } = &it.project;
            let project = if name != asked || twins(&it.project) {
                id.to_string()
            } else {
                project_part(name, *id)
            };
            let fit = |installation: Option<&FoundInstallation>| Fit {
                server,
                project: *id,
                installation: installation.map(|it| it.id),
                on: Address {
                    target: target.clone(),
                    project: project.clone(),
                    installation: installation.map(by),
                },
            };
            if wanted.part == Part::Project {
                fits.push(fit(None));
            } else {
                fits.extend(it.installations.iter().map(|it| fit(Some(it))));
            }
        }
    }
    fits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to(effect: Effect, typed: &Again) -> Seeking<'_> {
        Seeking { effect, typed }
    }

    fn asked(project: &str) -> Elsewhere {
        Elsewhere {
            target: Some(Chosen::written("box/main".parse().unwrap())),
            project: project.parse().unwrap(),
            part: Part::Only,
            origin: Origin::Written,
        }
    }

    /// The Project `books` with these Installations.
    fn books(names: &[&str], more: bool) -> Vec<(Target, FoundProjects)> {
        let installations = names.iter().map(|name| FoundInstallation {
            id: InstallationId::generate(),
            name: name.parse().unwrap(),
        });
        let project = ProjectLabel {
            name: "books".parse().unwrap(),
            id: "11110000-0000-4000-8000-000000000001".parse().unwrap(),
        };
        let projects = vec![FoundProject {
            project,
            installations: installations.collect(),
        }];
        vec![(
            "box/main".parse().unwrap(),
            FoundProjects { projects, more },
        )]
    }

    #[test]
    fn one_fit_among_projects_that_were_not_all_named_is_not_the_only_one() {
        let stop = Again::typed(&["vsd", "stop", "books"]);
        let stop = to(Effect::Changes, &stop);
        let one = |more| super::one(&books(&["web"], more), Vec::new(), &asked("books"), stop);
        assert!(one(false).is_ok());
        let Err(error) = one(true) else {
            panic!("an incomplete answer never chooses");
        };
        assert_eq!(error.code(), "ambiguous_address");
        assert_eq!(
            error.to_string(),
            "books names more than 20 Projects on box/main, name one by its ID"
        );
    }

    #[test]
    fn a_project_named_by_its_id_keeps_it_in_the_commands_to_choose_from() {
        let addresses = |project: &str| {
            let answers = books(&["prod", "web"], false);
            let stop = Again::typed(&["vsd", "stop", project]);
            let stop = to(Effect::Changes, &stop);
            let error = one(&answers, Vec::new(), &asked(project), stop).err();
            error.map_or_else(Vec::new, |error| error.addresses())
        };
        assert_eq!(
            addresses("books"),
            ["box/main/books/prod", "box/main/books/web"]
        );
        let id = "box/main/11110000-0000-4000-8000-000000000001";
        assert_eq!(
            addresses("1111"),
            [format!("{id}/prod"), format!("{id}/web")]
        );
    }

    /// Another Installation may have the name of one that is asked for by its
    /// ID.
    #[test]
    fn an_installation_named_by_its_id_keeps_it_in_the_command() {
        let mut answers = books(&["web"], false);
        answers.extend(books(&["web"], false));
        let id = answers[0].1.projects[0].installations[0].id;
        answers[1].1.projects.clear();
        let wanted = |installation: &str| Elsewhere {
            target: None,
            part: Part::Installation(installation.parse().unwrap()),
            ..asked("books")
        };
        let remove = Again::typed(&["vsd", "installation", "rm", "books/web"]);
        let addresses = |installation: &str| {
            let remove = to(Effect::Removes, &remove);
            let error = one(&answers, Vec::new(), &wanted(installation), remove).err();
            error.map_or_else(Vec::new, |error| error.addresses())
        };
        let by_id = [format!("box/main/books/{id}")];
        assert_eq!(addresses(&id.to_string()), by_id);
        assert_eq!(addresses(&id.to_string()[..8]), by_id);
        assert_eq!(addresses("web"), ["box/main/books/web"]);
    }

    #[test]
    fn a_removal_never_takes_an_installation_nobody_named() {
        let answers = books(&["web"], false);
        let remove = Again::typed(&["vsd", "revision", "rm", "3", "-i", "books"]);
        let remove = to(Effect::Removes, &remove);
        let Err(error) = one(&answers, Vec::new(), &asked("books"), remove) else {
            panic!("the only Installation is not a name");
        };
        assert_eq!(error.code(), "installation_not_selected");
        let command = "vsd revision remove 3 -i box/main/books/web";
        assert_eq!(error.advice(), [("try", command.to_owned())]);
    }

    #[test]
    fn a_command_of_a_project_needs_no_installation_in_it() {
        let wanted = Elsewhere {
            part: Part::Project,
            ..asked("books")
        };
        let answers = books(&[], false);
        let remove = Again::typed(&["vsd", "release", "rm", "1", "-p", "books"]);
        let fit = one(&answers, Vec::new(), &wanted, to(Effect::Removes, &remove)).ok();
        let fit = fit.expect("the Project is there");
        assert_eq!(fit.on.to_string(), "box/main/books");
        assert_eq!(fit.installation, None);
    }
}
