//! Finding an Installation of a Project that is not the directory's (D61):
//! the servers are asked for the Project by the name a person knows it by.
//! What the command goes on with is always one Installation; where several
//! fit, it stops and prints the command for each of them.
use crate::{
    address::{Elsewhere, shell},
    error::Result,
    scope::{Chosen, Origin, Place},
};
use vsdeploy_domain::{ProjectId, ProjectName};
use vsdeploy_protocol::{FOUND_MAX, Find, FoundProjects, InstallationSelector, ProjectLabel};
use vsdeploy_workspace::{
    fleet::{self, Fleet, Patience},
    home::Home,
    link::{Endpoint, Link},
    target::{InstallationOn, Target, project_part},
};

/// The command that looks for an Installation.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Seeking {
    /// As a person types it: "restart".
    pub(crate) command: &'static str,
    /// It changes something, so a Store is never chosen for it.
    pub(crate) changes: bool,
}

/// Why a command outside the Project's directory did not find the one
/// Installation it acts on.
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
    /// Several Installations fit.
    #[error("{named} fits {}{} Installations, name one{}", .fits.len(), or_more(*.more), unanswered(.silent))]
    Several {
        named: String,
        command: &'static str,
        fits: Vec<InstallationOn>,
        more: bool,
        silent: Vec<Silent>,
    },
    /// More Projects than a server answers with, so nothing shows that an
    /// Installation is the only one that fits.
    #[error("{project} names more than {FOUND_MAX} Projects on {}, name one by its ID", listed(.on))]
    Crowded { project: String, on: Vec<Target> },
    /// A change with several Stores configured and none named.
    #[error(
        "`vsd {command}` changes what runs, and this machine knows several Stores: name one. {named} is on {}{}",
        stores_of(.fits), unanswered(.silent)
    )]
    NoStoreNamed {
        named: String,
        command: &'static str,
        fits: Vec<InstallationOn>,
        silent: Vec<Silent>,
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
fn stores_of(fits: &[InstallationOn]) -> String {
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
            Self::Several { .. } | Self::Crowded { .. } => "ambiguous_address",
        }
    }

    /// The Installations that fit, for a machine that chooses one.
    pub(crate) fn addresses(&self) -> Vec<String> {
        match self {
            Self::Several { fits, .. } | Self::NoStoreNamed { fits, .. } => {
                fits.iter().map(ToString::to_string).collect()
            }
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
            Self::Several { command, fits, .. } | Self::NoStoreNamed { command, fits, .. } => {
                let labels = std::iter::once("try").chain(std::iter::repeat("or"));
                let commands = fits.iter().map(|on| format!("vsd {command} {}", shell(on)));
                labels.zip(commands).collect()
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

/// An Installation that fits, with the open link to its server.
struct Fit {
    /// Which of the asked servers has it.
    server: usize,
    project: ProjectId,
    installation: vsdeploy_domain::InstallationId,
    on: InstallationOn,
}

/// Find the Installation: on the Store the command names, on the only one
/// there is, or on every one.
pub(crate) async fn seek(home: &Home, wanted: Elsewhere, seeking: Seeking) -> Result<Sought> {
    let query = Find {
        project: wanted.project.clone(),
        installation: wanted.installation.clone(),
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
    let answers = vec![(target, found)];
    let fit = one(&answers, Vec::new(), &wanted, seeking)?;
    Ok(sought(link, &fit, &wanted, origin))
}

/// Ask every Store at once.
async fn search(
    home: &Home,
    fleet: Fleet,
    wanted: &Elsewhere,
    seeking: Seeking,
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
    let link = links.swap_remove(fit.server);
    Ok(sought(link, &fit, wanted, Origin::Found))
}

fn sought(link: Link, fit: &Fit, wanted: &Elsewhere, target: Origin) -> Sought {
    // An Installation nobody named was found; one that was named keeps
    // where its name came from.
    let origin = match wanted.installation {
        None if wanted.origin == Origin::Written => Origin::Found,
        Some(_) | None => wanted.origin,
    };
    let place = Place::elsewhere(
        Chosen {
            value: fit.on.target.clone(),
            origin: target,
        },
        Some(Chosen {
            value: InstallationSelector::Id(fit.installation),
            origin,
        }),
    );
    Sought {
        link: link.within(fit.project),
        place,
        project: fit.project,
    }
}

/// The one Installation among the answers, or why there is not one.
fn one(
    answers: &[(Target, FoundProjects)],
    silent: Vec<Silent>,
    wanted: &Elsewhere,
    seeking: Seeking,
) -> std::result::Result<Fit, SeekError> {
    let command = seeking.command;
    let named = wanted.named();
    crowded(answers, wanted)?;
    let mut fits = fits(answers, &wanted.project);
    let without_store =
        seeking.changes && wanted.target.is_none() && answers.len() + silent.len() > 1;
    if fits.len() == 1 && !without_store {
        return Ok(fits.remove(0));
    }
    if fits.is_empty() {
        let has: Vec<Target> = answers
            .iter()
            .filter(|(_, found)| !found.projects.is_empty())
            .map(|(target, _)| target.clone())
            .collect();
        return Err(if has.is_empty() {
            SeekError::NotFound {
                named,
                asked: answers.iter().map(|(target, _)| target.clone()).collect(),
                silent,
                word: wanted.installation.is_none(),
            }
        } else {
            SeekError::NoInstallation {
                named: wanted.project.to_string(),
                wanted: wanted.installation.as_ref().map(ToString::to_string),
                on: has,
                silent,
            }
        });
    }
    let full = |found: &FoundProjects| {
        let mut projects = found.projects.iter();
        projects.any(|it| it.installations.len() == FOUND_MAX)
    };
    let more = answers.iter().any(|(_, found)| full(found));
    let fits: Vec<InstallationOn> = fits.into_iter().map(|fit| fit.on).collect();
    Err(if without_store {
        SeekError::NoStoreNamed {
            named,
            command,
            fits,
            silent,
        }
    } else {
        SeekError::Several {
            named,
            command,
            fits,
            more,
            silent,
        }
    })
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

/// Every Installation the servers found, each by an address that finds it
/// alone. A Project that was asked for by its ID keeps it: nothing was
/// said about others with its name.
fn fits(answers: &[(Target, FoundProjects)], asked: &ProjectName) -> Vec<Fit> {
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
            fits.extend(it.installations.iter().map(|installation| Fit {
                server,
                project: *id,
                installation: installation.id,
                on: InstallationOn {
                    target: target.clone(),
                    project: Some(project.clone()),
                    name: installation.name.clone(),
                },
            }));
        }
    }
    fits
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsdeploy_domain::InstallationId;
    use vsdeploy_protocol::{FoundInstallation, FoundProject};

    const STOP: Seeking = Seeking {
        command: "stop",
        changes: true,
    };

    fn asked(project: &str) -> Elsewhere {
        Elsewhere {
            target: Some(Chosen::written("box/main".parse().unwrap())),
            project: project.parse().unwrap(),
            installation: None,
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
        let one = |more| super::one(&books(&["web"], more), Vec::new(), &asked("books"), STOP);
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
            let error = one(&answers, Vec::new(), &asked(project), STOP).err();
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
}
