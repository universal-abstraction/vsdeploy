//! Services on the networks of the Store: from the settings to the Plan, the
//! rule for names there, and what holds a network.
use super::*;
use crate::{queries::answer, store::networks};
use vsdeploy_domain::{
    NetworkId, NetworkName,
    attachment::NetworkChangeKind,
    operation::{
        RemovedNetwork,
        command::{NetworkCreate, NetworkRemove, RevisionCopy},
    },
    settings::Ports,
};
use vsdeploy_protocol::{NetworkDetail, NetworkShow, OperationDetail, PlanView, QueryResult};

fn name(text: &str) -> LogicalName {
    LogicalName::new(text).unwrap()
}

fn aliases(names: &[&str]) -> BTreeSet<LogicalName> {
    names.iter().map(|text| name(text)).collect()
}

/// `(service, network, aliases)` of the settings.
fn joined(attachments: &[(&str, &str, &[&str])]) -> InstallationSettings {
    let mut networks = Networks::new();
    for (service, network, names) in attachments {
        let network = NetworkName::new(*network).unwrap();
        networks
            .entry(name(service))
            .or_default()
            .insert(network, aliases(names));
    }
    InstallationSettings::new(Ports::new(), networks)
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
    let release = deploying.publish();
    let edge = deploying.network("edge");
    let shop = deploying.installation("shop");
    let tunnel = deploying.installation("tunnel");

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

    let detached = deploying.push(shop, release, None);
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
    let release = deploying.publish();
    let id = deploying.installation("main");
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
    let release = deploying.publish();
    deploying.network("edge");
    deploying.network("mon");
    let shop = deploying.installation("shop");
    let other = deploying.installation("other");
    let tunnel = deploying.installation("tunnel");
    let first = deploying.attach(shop, release, &[("app", "edge", &["shop"])]);
    deploying.deploy(shop, first);

    let same = deploying.attach(other, release, &[("app", "edge", &["shop"])]);
    let refused = refusal(&deploying.prepare(other, same, none()));
    assert!(
        refused.contains(
            "service app of Installation shop of Project fixture on network edge; choose another"
        ),
        "{refused}"
    );
    // db is what the shop's own service calls its own database.
    let private = deploying.attach(other, release, &[("db", "edge", &["db"])]);
    let refused = refusal(&deploying.prepare(other, private, none()));
    assert!(refused.contains("db would mean both"), "{refused}");
    // The same name on another network, until somebody is on both.
    let elsewhere = deploying.attach(other, release, &[("app", "mon", &["shop"])]);
    deploying.deploy(other, elsewhere);
    let both = deploying.attach(
        tunnel,
        release,
        &[("app", "edge", &[]), ("app", "mon", &[])],
    );
    let refused = refusal(&deploying.prepare(tunnel, both, none()));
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
    let release = deploying.publish();
    deploying.network("edge");
    let one = deploying.installation("one");
    let two = deploying.installation("two");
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
    let release = deploying.publish();
    let edge = deploying.network("edge");
    let id = deploying.installation("main");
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

/// `expects_network` reminds and refuses nothing.
#[test]
fn a_service_that_expects_a_network_is_named_until_it_joins_one() {
    let mut deploying = Deploying::new();
    let manifest = MANIFEST.replace(
        "ports = { http = 8080 }\n",
        "ports = { http = 8080 }\nexpects_network = true\n",
    );
    let release = deploying.publish_of(&manifest);
    let id = deploying.installation("main");
    deploying.network("edge");
    let revision = deploying.push(id, release, None);
    let OperationDetail::RevisionCreated(pushed) = deploying.detail() else {
        panic!("expected a Revision");
    };
    assert_eq!(pushed.unattached, [name("app")]);
    let plan = prepared(&deploying.prepare(id, revision, none()));
    assert_eq!(deploying.plan_view().unattached, [name("app")]);
    let _: CheckOutcome = output(&deploying.check(id, plan));
    let _: Promoted = output(&deploying.promote(id, plan, none()));
    let attached = deploying.attach(id, release, &[("app", "edge", &["shop"])]);
    prepared(&deploying.prepare(id, attached, none()));
    assert_eq!(deploying.plan_view().unattached.len(), 0);
}
