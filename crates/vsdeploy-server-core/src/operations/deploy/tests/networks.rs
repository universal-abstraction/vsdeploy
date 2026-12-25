//! Services on the networks of the Store: from the settings to the Plan, the
//! rule for names there, and what holds a network.
use super::*;
use crate::{queries::answer, store::networks};
use vsdeploy_domain::{
    NetworkId, NetworkName,
    attachment::NetworkChangeKind,
    operation::{
        Configured, RemovedNetwork,
        command::{InstallationConfigure, NetworkCreate, NetworkRemove, RevisionCopy},
    },
    settings::{Connection, Setting, SettingsChange},
};
use vsdeploy_protocol::{NetworkDetail, NetworkShow, OperationDetail, PlanView, QueryResult};

fn name(text: &str) -> LogicalName {
    LogicalName::new(text).unwrap()
}

fn aliases(names: &[&str]) -> BTreeSet<LogicalName> {
    names.iter().map(|text| name(text)).collect()
}

/// `app` needs two networks and `db` one, each optional to an Installation.
fn manifest() -> String {
    let text = MANIFEST.replace(
        "ports = { http = 8080 }\n",
        "ports = { http = 8080 }\nnetworks = [\"edge\", \"mon\"]\n",
    );
    text.replace("[services.db]\n", "[services.db]\nnetworks = [\"data\"]\n")
}

/// `(service, network of the Store, aliases)` as answers for [`manifest`]:
/// every network that is not named stays out.
fn joined(attachments: &[(&str, &str, &[&str])]) -> SettingsChange {
    let mut change: SettingsChange = ["edge", "mon", "data"]
        .map(|network| Setting::Network {
            network: name(network),
            connection: Connection::Out,
        })
        .into_iter()
        .collect();
    for (service, target, names) in attachments {
        let network = match (*service, *target) {
            ("db", _) => name("data"),
            (_, "mon") => name("mon"),
            _ => name("edge"),
        };
        change.extend([
            Setting::Network {
                network: network.clone(),
                connection: Connection::Network(NetworkName::new(*target).unwrap()),
            },
            Setting::Aliases {
                service: name(service),
                network,
                names: Some(aliases(names)),
            },
        ]);
    }
    change
}

impl Deploying {
    fn network(&mut self, name: &str) -> NetworkId {
        output(&self.run(
            NetworkCreate {
                name: name.parse().unwrap(),
            },
            None,
        ))
    }
    /// An Installation of [`manifest`] that stays out of every network.
    fn member(&mut self, name: &str) -> InstallationId {
        output(&self.run(
            InstallationCreate {
                name: name.parse().unwrap(),
                settings: joined(&[]).into(),
            },
            None,
        ))
    }
    fn attach(
        &mut self,
        installation: InstallationId,
        release: ReleaseId,
        attachments: &[(&str, &str, &[&str])],
    ) -> RevisionId {
        output(&self.push_settings(installation, release, joined(attachments)))
    }
    fn shown(&self, name: &str) -> NetworkDetail {
        let show = NetworkShow {
            name: name.parse().unwrap(),
        };
        let answered = answer(&self.fixture.store, None, &show.into(), None).unwrap();
        let QueryResult::Network(network) = answered.result else {
            panic!("expected a network");
        };
        network
    }
    fn plan_view(&self) -> PlanView {
        let OperationDetail::Prepared(plan) = self.detail() else {
            panic!("expected a Plan");
        };
        plan
    }
    /// The networks the last prepared Plan changes: service, network, kind.
    fn changes(&self) -> Vec<(String, String, NetworkChangeKind)> {
        let changes = self.plan_view().network_changes.into_iter();
        changes
            .map(|c| (c.service.to_string(), c.network.to_string(), c.kind))
            .collect()
    }
}

#[test]
fn a_service_joins_leaves_and_comes_back_with_its_revision() {
    let mut deploying = Deploying::new();
    let release = deploying.publish_of(&manifest());
    let edge = deploying.network("edge");
    let shop = deploying.member("shop");
    let tunnel = deploying.member("tunnel");

    let member = deploying.attach(tunnel, release, &[("app", "edge", &[])]);
    deploying.deploy(tunnel, member);
    let attached = deploying.attach(shop, release, &[("app", "edge", &["shop"])]);
    let plan = prepared(&deploying.prepare(shop, attached, none()));
    let joins = |names| NetworkChangeKind::Joins {
        aliases: aliases(names),
    };
    let edge_of_app = |kind| [("app".to_owned(), "edge".to_owned(), kind)];
    assert_eq!(deploying.changes(), edge_of_app(joins(&["shop"])));
    let view = deploying.plan_view();
    assert_eq!(view.networks[0].network, edge);
    let next_to = &view.neighbours["edge"];
    assert_eq!(next_to.len(), 1);
    assert_eq!(next_to[0].installation_name.as_str(), "tunnel");
    let stored = plans::get(&deploying.fixture.store.read().unwrap(), plan)
        .unwrap()
        .unwrap();
    assert_eq!(stored.networks(), view.networks);

    // Prepared, not promoted: already a member that holds the network.
    let members = deploying.shown("edge").members;
    let state = |member: &vsdeploy_protocol::NetworkMember| {
        (member.installation_name.to_string(), member.prepared)
    };
    assert_eq!(
        members.iter().map(state).collect::<Vec<_>>(),
        [("shop".to_owned(), true), ("tunnel".to_owned(), false)]
    );
    let _: CheckOutcome = output(&deploying.check(shop, plan));
    let _: Promoted = output(&deploying.promote(shop, plan, none()));
    assert!(!deploying.shown("edge").members[0].prepared);

    let detached = deploying.attach(shop, release, &[]);
    deploying.deploy(shop, detached);
    assert_eq!(deploying.shown("edge").members.len(), 1);
    // Back by a rollback: the attachment is part of the Revision.
    let copy = RevisionCopy {
        installation: shop,
        from: attached,
        newest: deploying.get(shop).newest_number().unwrap(),
    };
    let copied: RevisionId = output(&deploying.run(copy, None));
    let back = prepared(&deploying.prepare(shop, copied, none()));
    assert_eq!(deploying.changes(), edge_of_app(joins(&["shop"])));
    let _: CheckOutcome = output(&deploying.check(shop, back));
    let _: Promoted = output(&deploying.promote(shop, back, none()));
    prepared(&deploying.prepare(shop, detached, none()));
    assert_eq!(
        deploying.changes(),
        edge_of_app(NetworkChangeKind::Leaves {
            aliases: aliases(&["shop"])
        })
    );
}

#[test]
fn settings_name_networks_that_exist() {
    let mut deploying = Deploying::new();
    let release = deploying.publish_of(&manifest());
    let id = deploying.member("main");
    let settings = joined(&[("app", "egde", &["shop"])]);
    let refused = refusal(&deploying.push_settings(id, release, settings));
    assert!(
        refused.contains("network egde does not exist; create it with `vsd network create egde`"),
        "{refused}"
    );
    assert!(deploying.get(id).latest_revision().is_none());

    // A copy of a Revision whose network was removed since, and a Prepare.
    let edge = deploying.network("edge");
    let first = deploying.attach(id, release, &[("app", "edge", &["shop"])]);
    let _: RemovedNetwork = output(&deploying.run(NetworkRemove { network: edge }, None));
    let copy = RevisionCopy {
        installation: id,
        from: first,
        newest: deploying.get(id).newest_number().unwrap(),
    };
    let refused = refusal(&deploying.run(copy, None));
    assert!(refused.contains("vsd network create edge"), "{refused}");
    let refused = refusal(&deploying.prepare(id, first, none()));
    assert!(refused.contains("vsd network create edge"), "{refused}");
    // Another network of that name serves as well.
    deploying.network("edge");
    prepared(&deploying.prepare(id, first, none()));
}

#[test]
fn a_name_means_one_service_to_every_member() {
    let mut deploying = Deploying::new();
    let release = deploying.publish_of(&manifest());
    deploying.network("edge");
    deploying.network("mon");
    let shop = deploying.member("shop");
    let other = deploying.member("other");
    let tunnel = deploying.member("tunnel");
    let first = deploying.attach(shop, release, &[("app", "edge", &["shop"])]);
    deploying.deploy(shop, first);

    let refused = refusal(&deploying.push_settings(
        other,
        release,
        joined(&[("app", "edge", &["shop"])]),
    ));
    assert!(
        refused.contains(
            "service app of Installation shop of Project fixture on network edge; choose another"
        ),
        "{refused}"
    );
    // db is what the shop's own service calls its own database.
    let refused = refusal(&deploying.push_settings(
        other,
        release,
        joined(&[("db", "edge", &["db"])]),
    ));
    assert!(refused.contains("db would mean both"), "{refused}");
    // The same name on another network, until somebody is on both.
    let elsewhere = deploying.attach(other, release, &[("app", "mon", &["shop"])]);
    deploying.deploy(other, elsewhere);
    let refused = refusal(&deploying.push_settings(
        tunnel,
        release,
        joined(&[("app", "edge", &[]), ("app", "mon", &[])]),
    ));
    assert!(deploying.get(tunnel).latest_revision().is_none());
    assert!(refused.contains("shop would mean both"), "{refused}");
    // Its own next version keeps the name.
    let again = deploying.attach(shop, release, &[("app", "edge", &["shop", "cart"])]);
    prepared(&deploying.prepare(shop, again, none()));
    assert!(matches!(
        deploying.changes()[..],
        [(_, _, NetworkChangeKind::Renamed { .. })]
    ));
}

/// Two Prepares that look at the same time: the second one to record its Plan
/// finds the name taken.
#[test]
fn a_name_prepared_meanwhile_is_refused_when_the_plan_is_recorded() {
    let mut deploying = Deploying::new();
    let release = deploying.publish_of(&manifest());
    deploying.network("edge");
    let one = deploying.member("one");
    let two = deploying.member("two");
    let first = deploying.attach(one, release, &[("app", "edge", &["shop"])]);
    let second = deploying.attach(two, release, &[("app", "edge", &["shop"])]);
    let before = deploying.get(one);
    prepared(&deploying.prepare(one, first, none()));
    let after = deploying.get(one);
    let stores = deploying.fixture.stores();
    let record = move |installation: &Installation| {
        use crate::store::{Store, testing::name};
        let mut store = Store::open(&stores, &name()).unwrap();
        let mut tx = store.write().unwrap();
        installations::update(&mut tx, installation).unwrap();
        tx.commit().unwrap();
    };
    record(&before);
    deploying.backend.during("render", move || {
        record(&after);
        Ok(())
    });
    let refused = refusal(&deploying.prepare(two, second, none()));
    assert!(refused.contains("the name shop is taken"), "{refused}");
    assert!(deploying.get(two).prepared().is_none());
}

/// Whichever comes first wins: a network a Plan has is not removed, and one
/// that is being removed is not taken by a Plan rendered meanwhile.
#[test]
fn a_network_is_removed_or_joined() {
    let mut deploying = Deploying::new();
    let release = deploying.publish_of(&manifest());
    let edge = deploying.network("edge");
    let id = deploying.member("main");
    let revision = deploying.attach(id, release, &[("app", "edge", &["shop"])]);

    let stores = deploying.fixture.stores();
    deploying.backend.during("render", move || {
        use crate::store::{Store, testing::name};
        let mut store = Store::open(&stores, &name()).unwrap();
        let mut tx = store.write().unwrap();
        let mut network = networks::get(&tx, edge).unwrap().unwrap();
        network
            .begin_removal(Vec::new(), network.created_by())
            .unwrap();
        networks::update(&mut tx, &network).unwrap();
        tx.commit().unwrap();
        Ok(())
    });
    let refused = refusal(&deploying.prepare(id, revision, none()));
    assert!(
        refused.contains("network edge is being removed"),
        "{refused}"
    );
    let _: RemovedNetwork = output(&deploying.run(NetworkRemove { network: edge }, None));
    assert!(
        deploying
            .calls()
            .contains(&format!("remove network {edge}"))
    );

    let edge = deploying.network("edge");
    prepared(&deploying.prepare(id, revision, none()));
    deploying.calls();
    let refused = refusal(&deploying.run(NetworkRemove { network: edge }, None));
    assert!(
        refused.contains(
            "network edge is used by service app of Installation main of Project fixture"
        ),
        "{refused}"
    );
    assert_eq!(deploying.calls().len(), 0, "nothing was touched");
    // Stopped counts; removed does not, and the network outlives it.
    deploying.deploy(id, revision);
    let _: () = output(&deploying.run(Stop { installation: id }, None));
    refusal(&deploying.run(NetworkRemove { network: edge }, None));
    let _: RemovedInstallation =
        output(&deploying.run(InstallationRemove { installation: id }, None));
    assert!(
        !deploying
            .calls()
            .iter()
            .any(|call| call.starts_with("remove network"))
    );
    assert_eq!(deploying.shown("edge").members.len(), 0);
    let _: RemovedNetwork = output(&deploying.run(NetworkRemove { network: edge }, None));
}

/// A network nobody decided about stops the push, on every way to a
/// Revision; the answer is asked once and stays.
#[test]
fn a_declared_network_without_an_answer_stops_the_deploy() {
    let mut deploying = Deploying::new();
    let first = deploying.publish();
    let id = deploying.installation("main");
    deploying.push(id, first, Some("8080"));
    let release = deploying.publish_of(&manifest());
    let none = SettingsChange::default();
    let refused = refusal(&deploying.push_settings(id, release, none.clone()));
    assert!(
        refused.contains("needs networks data, edge, mon") && refused.contains("--network data="),
        "{refused}"
    );
    let configure = |settings: SettingsChange| InstallationConfigure {
        installation: id,
        release: Some(release),
        settings: settings.into(),
        allow_rolled_back: false,
    };
    refusal(&deploying.run(configure(none.clone()), None));
    let made: Configured = output(&deploying.run(configure(joined(&[])), None));
    assert!(made.revision.is_some());
    deploying.push_settings(id, release, none);
    assert_eq!(deploying.settings(id).values(), {
        let mut all = joined(&[]);
        all.extend([port("8080")]);
        all
    });
}
