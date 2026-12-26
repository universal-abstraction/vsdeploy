//! The services of a Plan on the networks of the Store: which network each
//! joins, under which names, and the one rule for those names.
use crate::{
    id::{InstallationId, NetworkId},
    rule::RuleError,
    settings::Networks,
    value::{InstallationName, LogicalName, NetworkName, ProjectName},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

/// One service of a Plan on one network of the Store.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct Attachment {
    pub service: LogicalName,
    pub network: NetworkId,
    /// The network's name, which never changes.
    pub name: NetworkName,
    /// What the other members call the service; none for one that only calls
    /// others.
    pub aliases: BTreeSet<LogicalName>,
}

/// The attachments of a Revision's services on the networks of the Store,
/// which `networks` has by name.
pub fn attachments(
    joined: &Networks,
    networks: &BTreeMap<NetworkName, NetworkId>,
) -> Result<Vec<Attachment>, RuleError> {
    let mut attachments = Vec::new();
    for (service, joined) in joined {
        for (name, aliases) in joined {
            let network = networks
                .get(name)
                .ok_or_else(|| RuleError::NetworkMissing(name.clone()))?;
            attachments.push(Attachment {
                service: service.clone(),
                network: *network,
                name: name.clone(),
                aliases: aliases.clone(),
            });
        }
    }
    Ok(attachments)
}

/// The names one Plan brings: its services, which see each other by name on
/// their private network, and their aliases on the networks of the Store.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Membership {
    pub services: BTreeSet<LogicalName>,
    /// Service → network → aliases.
    pub networks: Networks,
}
impl Membership {
    /// The aliases on `network`, each with the service it names.
    fn aliases<'a>(
        &'a self,
        network: &'a NetworkName,
    ) -> impl Iterator<Item = (&'a LogicalName, &'a LogicalName)> {
        self.networks.iter().flat_map(move |(service, joined)| {
            let aliases = joined.get(network).into_iter().flatten();
            aliases.map(move |alias| (alias, service))
        })
    }
}

/// The active or prepared Plan of another Installation of the Store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Neighbour {
    pub installation: InstallationId,
    pub name: InstallationName,
    pub project: ProjectName,
    pub membership: Membership,
}

/// A service as a refusal names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    pub service: LogicalName,
    /// Its Installation and Project; `None` for the one that is prepared.
    pub of: Option<(InstallationName, ProjectName)>,
    /// The network it has the name on; `None` for the name every service has
    /// within its Installation.
    pub network: Option<NetworkName>,
}
impl fmt::Display for Named {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "service {} of ", self.service)?;
        match &self.of {
            Some((installation, project)) => {
                write!(f, "Installation {installation} of Project {project}")?;
            }
            None => f.write_str("this Installation")?,
        }
        match &self.network {
            Some(network) => write!(f, " on network {network}"),
            None => Ok(()),
        }
    }
}

/// One Plan in the comparison: the candidate, or a neighbour by its place.
#[derive(Clone, Copy)]
struct Side<'a> {
    neighbour: Option<(usize, &'a Neighbour)>,
    membership: &'a Membership,
}

/// What a name means to one viewer.
#[derive(Clone, Copy)]
struct Meaning<'a> {
    side: Side<'a>,
    service: &'a LogicalName,
    network: Option<&'a NetworkName>,
}
impl Meaning<'_> {
    /// Whether both cannot be meant at once. Two Plans of one Installation
    /// never run together, so a service may take over the alias of another
    /// from one Plan to the next.
    fn conflicts_with(&self, other: &Self) -> bool {
        match (self.side.neighbour, other.side.neighbour) {
            (None, None) => self.service != other.service,
            (Some((own, _)), Some((others, _))) if own == others => self.service != other.service,
            (Some((_, own)), Some((_, others))) => own.installation != others.installation,
            (None, Some(_)) | (Some(_), None) => true,
        }
    }
    fn named(&self) -> Named {
        Named {
            service: self.service.clone(),
            of: self
                .side
                .neighbour
                .map(|(_, neighbour)| (neighbour.name.clone(), neighbour.project.clone())),
            network: self.network.cloned(),
        }
    }
}

/// Every name an attached service sees means exactly one service: it sees the
/// services of its own Installation and the aliases on every network it
/// joins. A backend would answer a second meaning with both addresses, so a
/// service would reach a stranger by the name of its own database. Only
/// conflicts `candidate` is a part of refuse it; `others` are the active and
/// prepared Plans of the other Installations.
pub fn check_names(candidate: &Membership, others: &[Neighbour]) -> Result<(), RuleError> {
    let sides: Vec<Side<'_>> = std::iter::once(Side {
        neighbour: None,
        membership: candidate,
    })
    .chain(others.iter().enumerate().map(|neighbour| Side {
        neighbour: Some(neighbour),
        membership: &neighbour.1.membership,
    }))
    .collect();
    for viewer in &sides {
        for (service, joined) in &viewer.membership.networks {
            let mut seen: BTreeMap<&LogicalName, Vec<Meaning<'_>>> = BTreeMap::new();
            for own in &viewer.membership.services {
                seen.entry(own).or_default().push(Meaning {
                    side: *viewer,
                    service: own,
                    network: None,
                });
            }
            for network in joined.keys() {
                for side in &sides {
                    for (alias, named) in side.membership.aliases(network) {
                        seen.entry(alias).or_default().push(Meaning {
                            side: *side,
                            service: named,
                            network: Some(network),
                        });
                    }
                }
            }
            for (name, meanings) in seen {
                if let Some((one, other)) = ambiguous(viewer, &meanings) {
                    let viewer = Meaning {
                        side: *viewer,
                        service,
                        network: None,
                    };
                    return Err(RuleError::NameAmbiguous(Box::new(Ambiguity {
                        name: name.clone(),
                        viewer: viewer.named(),
                        one: one.named(),
                        other: other.named(),
                    })));
                }
            }
        }
    }
    Ok(())
}

/// Two conflicting meanings that involve the candidate, as the viewer or as
/// one of them.
fn ambiguous<'a>(
    viewer: &Side<'_>,
    meanings: &[Meaning<'a>],
) -> Option<(Meaning<'a>, Meaning<'a>)> {
    let candidate = |side: &Side<'_>| side.neighbour.is_none();
    meanings.iter().enumerate().find_map(|(place, one)| {
        meanings
            .iter()
            .skip(place + 1)
            .find(|other| {
                one.conflicts_with(other)
                    && (candidate(viewer) || candidate(&one.side) || candidate(&other.side))
            })
            .map(|other| (*one, *other))
    })
}

/// A name that would mean two services.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ambiguity {
    pub name: LogicalName,
    /// The service that sees both.
    pub viewer: Named,
    /// The one of the Plan that is prepared, if one of them is.
    pub one: Named,
    pub other: Named,
}
impl std::error::Error for Ambiguity {}
impl fmt::Display for Ambiguity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            name,
            viewer,
            one,
            other,
        } = self;
        if one.network.is_some() && one.network == other.network {
            write!(f, "the name {name} is taken: it means {other}")?;
        } else {
            write!(f, "to {viewer}, {name} would mean both {one} and {other}")?;
        }
        f.write_str(
            "; choose another name with --alias SERVICE.NETWORK=NAME (in a settings \
             file: `NETWORK = [\"NAME\"]` under [aliases.SERVICE])",
        )
    }
}

/// What a Plan changes about one service on one network, against the Plan it
/// was prepared against.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NetworkChange {
    pub service: LogicalName,
    pub network: NetworkName,
    pub kind: NetworkChangeKind,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum NetworkChangeKind {
    Joins {
        aliases: BTreeSet<LogicalName>,
    },
    Leaves {
        aliases: BTreeSet<LogicalName>,
    },
    Renamed {
        from: BTreeSet<LogicalName>,
        to: BTreeSet<LogicalName>,
    },
}

/// What changes from the attachments of `before` to those of `after`.
pub fn changes(before: &[Attachment], after: &[Attachment]) -> Vec<NetworkChange> {
    let find = |all: &[Attachment], one: &Attachment| {
        all.iter()
            .find(|other| other.service == one.service && other.network == one.network)
            .map(|found| found.aliases.clone())
    };
    let change = |one: &Attachment, kind| NetworkChange {
        service: one.service.clone(),
        network: one.name.clone(),
        kind,
    };
    let left = before
        .iter()
        .filter(|old| find(after, old).is_none())
        .map(|old| {
            let aliases = old.aliases.clone();
            change(old, NetworkChangeKind::Leaves { aliases })
        });
    let joined = after.iter().filter_map(|new| {
        let to = new.aliases.clone();
        match find(before, new) {
            None => Some(change(new, NetworkChangeKind::Joins { aliases: to })),
            Some(from) if from != to => Some(change(new, NetworkChangeKind::Renamed { from, to })),
            Some(_) => None,
        }
    });
    left.chain(joined).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> LogicalName {
        LogicalName::new(text).unwrap()
    }

    /// `services` and `(service, network, aliases)`.
    fn plan(services: &[&str], joined: &[(&str, &str, &[&str])]) -> Membership {
        let mut membership = Membership {
            services: services.iter().map(|service| name(service)).collect(),
            ..Membership::default()
        };
        for (service, network, aliases) in joined {
            membership
                .networks
                .entry(name(service))
                .or_default()
                .insert(
                    NetworkName::new(*network).unwrap(),
                    aliases.iter().map(|alias| name(alias)).collect(),
                );
        }
        membership
    }

    fn neighbour(project: &str, membership: Membership) -> Neighbour {
        Neighbour {
            installation: InstallationId::generate(),
            name: InstallationName::new("main").unwrap(),
            project: ProjectName::new(project).unwrap(),
            membership,
        }
    }

    fn refused(candidate: &Membership, others: &[Neighbour]) -> String {
        check_names(candidate, others).unwrap_err().to_string()
    }

    #[test]
    fn a_name_is_taken_once_on_a_network() {
        let shop = plan(&["web", "db"], &[("web", "edge", &["shop"])]);
        let tunnel = neighbour(
            "tunnel",
            plan(&["cloudflared"], &[("cloudflared", "edge", &[])]),
        );
        let blog = neighbour("blog", plan(&["site"], &[("site", "edge", &["blog"])]));
        check_names(&shop, &[tunnel.clone(), blog.clone()]).unwrap();

        let second = neighbour("other", shop.clone());
        assert_eq!(
            refused(&shop, &[tunnel, blog, second]),
            "the name shop is taken: it means service web of Installation main of Project other \
             on network edge; choose another name with --alias SERVICE.NETWORK=NAME (in a settings \
             file: `NETWORK = [\"NAME\"]` under [aliases.SERVICE])"
        );
        // The same name on another network, and none that joins both.
        let staging = plan(&["web"], &[("web", "test", &["shop"])]);
        check_names(&staging, &[neighbour("shop", shop)]).unwrap();
    }

    #[test]
    fn an_alias_is_no_service_name_of_another_member() {
        let shop = neighbour("shop", plan(&["web", "db"], &[("web", "edge", &["shop"])]));
        let stats = plan(&["db"], &[("db", "edge", &["db"])]);
        let refusal = refused(&stats, std::slice::from_ref(&shop));
        assert!(
            refusal.starts_with(
                "to service web of Installation main of Project shop, db would mean both"
            ),
            "{refusal}"
        );
        // And the other way round: a new Release brings the service name.
        let grown = plan(&["web", "stats"], &[("web", "edge", &["shop"])]);
        let taken = neighbour("stats", plan(&["app"], &[("app", "edge", &["stats"])]));
        assert!(check_names(&grown, &[taken]).is_err());
        // Its own service may carry its own name.
        check_names(
            &plan(&["shop"], &[("shop", "edge", &["shop"])]),
            &[neighbour("tunnel", plan(&["t"], &[("t", "edge", &[])]))],
        )
        .unwrap();
        // Not the name of the service next to it.
        assert!(check_names(&plan(&["web", "db"], &[("web", "edge", &["db"])]), &[]).is_err());
    }

    #[test]
    fn a_member_of_two_networks_sees_a_name_once() {
        let first = neighbour("one", plan(&["web"], &[("web", "edge", &["shop"])]));
        let second = neighbour("two", plan(&["web"], &[("web", "mon", &["shop"])]));
        let both = plan(&["t"], &[("t", "edge", &[]), ("t", "mon", &[])]);
        let one = plan(&["t"], &[("t", "edge", &[])]);
        assert!(check_names(&both, &[first.clone(), second.clone()]).is_err());
        check_names(&one, &[first.clone(), second.clone()]).unwrap();
        // The bridge is there first.
        let bridge = neighbour("tunnel", both);
        assert!(check_names(&second.membership, &[first.clone(), bridge.clone()]).is_err());
        // A conflict among others refuses nobody else.
        check_names(
            &plan(&["x"], &[("x", "far", &["x"])]),
            &[first, second, bridge],
        )
        .unwrap();
        // One service under one name on both networks is one service; two
        // services of one Installation are two.
        let bridge = neighbour(
            "tunnel",
            plan(&["t"], &[("t", "edge", &[]), ("t", "mon", &[])]),
        );
        check_names(
            &plan(
                &["web"],
                &[("web", "edge", &["shop"]), ("web", "mon", &["shop"])],
            ),
            std::slice::from_ref(&bridge),
        )
        .unwrap();
        assert!(
            check_names(
                &plan(
                    &["web", "api"],
                    &[("web", "edge", &["shop"]), ("api", "mon", &["shop"])]
                ),
                &[bridge]
            )
            .is_err()
        );
    }

    #[test]
    fn the_active_and_the_prepared_plan_of_a_neighbour_may_share_a_name() {
        let active = neighbour("shop", plan(&["web"], &[("web", "edge", &["shop"])]));
        let prepared = Neighbour {
            membership: plan(&["api"], &[("api", "edge", &["shop"])]),
            ..active.clone()
        };
        let tunnel = plan(&["t"], &[("t", "edge", &[])]);
        check_names(&tunnel, &[active, prepared]).unwrap();
    }

    #[test]
    fn a_plan_tells_who_joins_leaves_and_is_renamed() {
        let id = NetworkId::generate();
        let attached = |service: &str, aliases: &[&str]| Attachment {
            service: name(service),
            network: id,
            name: NetworkName::new("edge").unwrap(),
            aliases: aliases.iter().map(|alias| name(alias)).collect(),
        };
        let before = [attached("web", &["shop"]), attached("api", &["api"])];
        let after = [attached("web", &["store"]), attached("db", &[])];
        let kinds: Vec<_> = changes(&before, &after)
            .into_iter()
            .map(|change| (change.service.to_string(), change.kind))
            .collect();
        let set = |names: &[&str]| names.iter().map(|n| name(n)).collect::<BTreeSet<_>>();
        assert_eq!(
            kinds,
            [
                (
                    "api".to_owned(),
                    NetworkChangeKind::Leaves {
                        aliases: set(&["api"])
                    }
                ),
                (
                    "web".to_owned(),
                    NetworkChangeKind::Renamed {
                        from: set(&["shop"]),
                        to: set(&["store"])
                    }
                ),
                (
                    "db".to_owned(),
                    NetworkChangeKind::Joins { aliases: set(&[]) }
                ),
            ]
        );
        assert_eq!(changes(&after, &after), []);
    }
}
