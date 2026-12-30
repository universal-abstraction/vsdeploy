//! Each form consumes the same typed answer; `text` abbreviates and names
//! Revisions by number, `wide` adds whole IDs.
use super::{Render, Style, details, fixed_id, operations};
use std::collections::BTreeMap;
use vsdeploy_domain::{
    ConfigName, InstallationId, InstallationName, LogicalName, OperationId, PlanId, ProjectId,
    ReleaseId, ReleaseSequence, RevisionId, RevisionNumber, StoreId, Timestamp, Version,
    effect::{Action, Cause, Difference, Effects, ServiceEffect},
    network::NetworkMember,
    operation::{
        AccessClass, OperationKind, OperationResult, OperationState, PromotePhase,
        RemovedInstallation, Scope,
    },
    plan::PublishedPort,
    settings::{Connection, InstallationSettings, Setting, SettingDifference},
    symptom::{Symptom, Trouble},
};
use vsdeploy_protocol::{
    CancelledOperation, InstallationDetail, NetworkDetail, OperationDetail, OperationView,
    PlanView, RevisionEntry, RevisionSummary, RuntimeView,
};
use vsdeploy_workspace::{link::Answer, operations::OperationAnswer};

fn succeeded(kind: OperationKind, result: OperationResult) -> OperationView {
    OperationView {
        operation: fixed_id::<OperationId>(1),
        kind,
        access: AccessClass::Mutation,
        scope: Scope::project(fixed_id::<StoreId>(2), fixed_id::<ProjectId>(3)),
        state: OperationState::Succeeded { result },
        cancel: None,
        notices: Vec::new(),
        server_version: Version::new("0.8.0").unwrap(),
        accepted_at: Timestamp::from_unix_millis(0),
        finished_at: Some(Timestamp::from_unix_millis(1)),
        installation_name: Some(InstallationName::new("staging").unwrap()),
        project_name: None,
        detail: None,
    }
}

fn plan_view(effects: Effects) -> PlanView {
    PlanView {
        plan: fixed_id::<PlanId>(6),
        revision: fixed_id::<RevisionId>(7),
        revision_number: RevisionNumber::new(4),
        release: fixed_id::<ReleaseId>(8),
        release_sequence: ReleaseSequence::new(5),
        release_version: Version::new("1.0.1").unwrap(),
        source: vsdeploy_domain::release::SourceProvenance::Directory,
        baseline: None,
        other_code: None,
        configs: std::collections::BTreeSet::new(),
        volumes: std::collections::BTreeSet::new(),
        prepared_against: None,
        replaces: None,
        reasons: std::collections::BTreeMap::new(),
        copied_from: None,
        effects,
        published: Vec::new(),
        closed: std::collections::BTreeMap::new(),
        networks: Vec::new(),
        manifest_changes: Vec::new(),
        network_changes: Vec::new(),
        neighbours: std::collections::BTreeMap::new(),
        restart: std::collections::BTreeSet::new(),
        created: Vec::new(),
        displaced: None,
        created_at: Timestamp::from_unix_millis(0),
    }
}

fn answer(view: OperationView) -> Answer<OperationAnswer> {
    Answer {
        target: "box/main".parse().unwrap(),
        value: OperationAnswer { operation: view },
    }
}

fn both(value: &impl Render) -> (String, String) {
    let text = value.text(&Style::new(false)).unwrap();
    let wide = value.text(&Style::new(true)).unwrap();
    (text, wide)
}

/// The entry of Revision #3 as its creating operation shows it.
pub(super) fn created_revision(operation: OperationId, revision: RevisionId) -> RevisionEntry {
    RevisionEntry {
        revision: RevisionSummary {
            id: revision,
            number: RevisionNumber::new(3),
            release: fixed_id::<ReleaseId>(5),
            configs: vec![
                ConfigName::new("app.env").unwrap(),
                ConfigName::new("db-password").unwrap(),
            ],
            bindings: BTreeMap::new(),
            settings: InstallationSettings::default(),
            derived_from: None,
            copied_from: None,
            created_at: Timestamp::from_unix_millis(0),
            created_by: operation,
        },
        release_sequence: ReleaseSequence::new(5),
        release_version: Version::new("1.0.1").unwrap(),
        active: false,
        prepared: false,
        latest: true,
        has_run: false,
        trouble: None,
        changes: None,
    }
}

#[test]
fn a_push_names_its_revision_by_number_and_wide_adds_the_id() {
    let revision = fixed_id::<RevisionId>(4);
    let mut view = succeeded(
        OperationKind::RevisionCreate,
        OperationResult::Revision(revision),
    );
    let entry = created_revision(view.operation, revision);
    view.detail = Some(Box::new(OperationDetail::RevisionCreated(entry)));
    let (text, wide) = both(&answer(view));
    assert_eq!(
        text,
        "Revision #3 pushed to staging · Release 5 (1.0.1) · app.env, db-password"
    );
    assert_eq!(
        wide,
        format!(
            "Revision #3 ({revision}) pushed to staging · Release 5 (1.0.1) · app.env, db-password"
        )
    );
}

/// D36: a copy names the Revision it repeats, in its own line and in the
/// list of Revisions.
#[test]
fn a_copy_names_the_revision_it_repeats() {
    use vsdeploy_domain::revision::CopiedFrom;
    let revision = fixed_id::<RevisionId>(4);
    let mut view = succeeded(
        OperationKind::RevisionCopy,
        OperationResult::Revision(revision),
    );
    let mut entry = created_revision(view.operation, revision);
    entry.revision.copied_from = Some(CopiedFrom {
        revision: fixed_id::<RevisionId>(9),
        number: RevisionNumber::new(1),
    });
    let page = vsdeploy_protocol::RevisionPage {
        revisions: vec![entry.clone()],
        next: None,
    };
    view.detail = Some(Box::new(OperationDetail::RevisionCreated(entry)));
    assert_eq!(
        answer(view).text(&Style::new(false)).unwrap(),
        "Revision #3 created on staging as a copy of Revision #1 · Release 5 (1.0.1)"
    );
    let list = page.text(&Style::new(false)).unwrap();
    let row = list.lines().nth(1).unwrap();
    assert!(row.contains("copy of #1"), "{list}");
}

#[test]
fn a_prepare_shows_its_plan_by_the_shortest_prefix_and_what_it_will_do() {
    let plan = fixed_id::<PlanId>(6);
    let mut view = succeeded(OperationKind::Prepare, OperationResult::Done);
    let changed = Cause::Difference(Difference::Changed {
        image: true,
        configuration: true,
        definition: false,
    });
    let effects = [
        ("api", (Action::Replace, changed)),
        ("worker", (Action::Restart, Cause::Dependency)),
        (
            "db",
            (Action::Keep, Cause::Difference(Difference::Unchanged)),
        ),
    ]
    .into_iter()
    .map(|(name, (action, cause))| {
        let name = LogicalName::new(name).unwrap();
        (name, ServiceEffect { action, cause })
    })
    .collect();
    view.detail = Some(Box::new(OperationDetail::Prepared(Box::new(PlanView {
        created: vec![LogicalName::new("data").unwrap()],
        published: ["127.0.0.1:8080", "0.0.0.0:9090"]
            .map(|binding| PublishedPort {
                service: LogicalName::new("api").unwrap(),
                port: LogicalName::new("http").unwrap(),
                container_port: 80,
                binding: binding.parse().unwrap(),
            })
            .into(),
        ..plan_view(effects)
    }))));
    let answer = answer(view);
    let text = answer.text(&Style::new(false)).unwrap();
    let short = &Style::new(false).id(plan);
    assert_eq!(
        text,
        format!(
            "Plan {short} prepared for staging · Revision #4 · Release 5 (1.0.1) · replaces api, restarts worker, keeps db · publishes 127.0.0.1:8080, 0.0.0.0:9090 (open to other hosts) · created volumes data"
        )
    );
    // D37: the wide form says why, where the reason adds to the action.
    let wide = answer.text(&Style::new(true)).unwrap();
    assert!(
        wide.contains(
            "replaces api (image and configuration), restarts worker (a service it depends \
             on changes), keeps db · publishes 127.0.0.1:8080"
        ),
        "{wide}"
    );
}

/// D37: every action has its word as planned and as done, and a control
/// command says what it asked of every service.
#[test]
fn every_action_has_its_word_before_and_after() {
    let effect = |action, cause| ServiceEffect { action, cause };
    let all: vsdeploy_domain::effect::Effects = [
        (
            "a",
            effect(Action::Start, Cause::Difference(Difference::New)),
        ),
        (
            "b",
            effect(Action::Stop, Cause::Difference(Difference::Dropped)),
        ),
        ("c", effect(Action::Restart, Cause::Requested)),
    ]
    .into_iter()
    .map(|(name, effect)| (LogicalName::new(name).unwrap(), effect))
    .collect();
    assert_eq!(
        operations::effects(&all, false, false),
        "restarts c, starts a, stops b"
    );
    assert_eq!(
        operations::effects(&all, true, true),
        "restarted c, started a (new), stopped b (dropped by the Release)"
    );
    assert_eq!(
        operations::effects(&BTreeMap::new(), true, false),
        "no services"
    );
}

#[test]
fn a_removal_names_what_it_removed_and_an_unfinished_operation_its_state() {
    let removed = OperationResult::InstallationRemoved(RemovedInstallation {
        installation: fixed_id::<InstallationId>(9),
        name: InstallationName::new("staging").unwrap(),
        revisions: 3,
        resources: 1,
    });
    let view = succeeded(OperationKind::InstallationRemove, removed);
    let (text, _) = both(&answer(view.clone()));
    assert_eq!(text, "Installation staging removed · 3 Revisions, 1 volume");
    let mut running = view;
    running.state = OperationState::Accepted;
    let id = running.operation;
    let line = operations::line(&running, &Style::new(true));
    assert_eq!(line, format!("installation remove {id} is accepted"));
}

fn release_page(id: ReleaseId) -> vsdeploy_protocol::ReleasePage {
    use vsdeploy_domain::{Digest, release::SourceProvenance};
    use vsdeploy_protocol::{ReleasePage, ReleaseSummary, ReleaseUse, ReleaseUseKind};
    ReleasePage {
        releases: vec![ReleaseSummary {
            id,
            sequence: ReleaseSequence::new(5),
            version: Version::new("1.0.1").unwrap(),
            source: SourceProvenance::Directory,
            created_at: Timestamp::from_unix_millis(0),
            package: Digest::of(b"package"),
            created_by: fixed_id::<OperationId>(10),
            artifacts: vec![LogicalName::new("api").unwrap()],
            used_by: vec![ReleaseUse {
                installation: fixed_id::<InstallationId>(11),
                name: InstallationName::new("staging").unwrap(),
                how: ReleaseUseKind::Active,
                revisions: vec![RevisionNumber::new(3)],
            }],
            last_started_at: None,
        }],
        next: Some(ReleaseSequence::new(4)),
    }
}

#[test]
fn a_release_list_is_a_table_whose_wide_form_adds_columns_and_whole_ids() {
    let id = fixed_id::<ReleaseId>(12);
    let page = release_page(id);
    let text = page
        .text(&Style::new(false).at(Timestamp::from_unix_millis(7_200_000)))
        .unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "RELEASE    SOURCE     PUBLISHED    IN USE");
    assert_eq!(
        lines[1],
        "5 (1.0.1)  directory  2 hours ago  staging (active)"
    );
    assert_eq!(page.hint().unwrap(), "More: --after 4");
    let wide = page.text(&Style::new(true)).unwrap();
    let header: Vec<&str> = wide
        .lines()
        .next()
        .unwrap()
        .split("  ")
        .map(str::trim)
        .filter(|cell| !cell.is_empty())
        .collect();
    assert_eq!(
        header,
        [
            "RELEASE",
            "SOURCE",
            "PUBLISHED",
            "IN USE",
            "ID",
            "PACKAGE",
            "CREATED BY",
            "ARTIFACTS"
        ]
    );
    assert!(wide.contains(&id.to_string()) && wide.contains("1970-01-01T00:00:00Z"));
}

/// The head of an Installation's detail; `wanted` is shown without a time,
/// as in the list.
const INSTALLATION_HEAD: [&str; 3] = [
    "  active     Revision #3 · Release 5 (1.0.1)",
    "  state      running",
    "  wanted     started",
];

/// A running service whose health check passes, restarted never.
pub(super) fn healthy_service() -> vsdeploy_protocol::ServiceView {
    vsdeploy_protocol::ServiceView {
        on_change: vsdeploy_domain::manifest::OnChange::Restart,
        state: vsdeploy_domain::status::RunState::Running,
        current: Some(true),
        facts: vsdeploy_domain::status::ServiceFacts {
            health: Some(vsdeploy_domain::status::Health::Healthy),
            restarts: Some(0),
            ..Default::default()
        },
        ports: Vec::new(),
        networks: Vec::new(),
    }
}

/// A Release with two ports and two networks, and the values of some.
fn settings_view() -> vsdeploy_protocol::SettingsView {
    let mut declared = vsdeploy_domain::settings::DeclaredSettings::default();
    let name = |text: &str| LogicalName::new(text).unwrap();
    let ports = [(name("http"), 80), (name("admin"), 9000)];
    declared.ports.insert(name("api"), ports.into());
    let networks = [
        (name("edge"), aliases(&["shop"])),
        (name("mon"), aliases(&[])),
    ];
    declared.networks.insert(name("api"), networks.into());
    vsdeploy_protocol::SettingsView {
        values: [
            setting(name("http"), Some("3456")),
            Setting::Network {
                network: name("edge"),
                connection: Connection::Network("proxy".parse().unwrap()),
            },
        ]
        .into_iter()
        .collect(),
        waiting: vsdeploy_domain::settings::SettingsChange::default(),
        declared,
        release: Some(ReleaseSequence::new(5)),
        delivered: None,
    }
}

fn setting(port: LogicalName, host: Option<&str>) -> Setting {
    Setting::Port {
        service: LogicalName::new("api").unwrap(),
        port,
        host: host.map(|host| host.parse().unwrap()),
    }
}

/// The values a Release leaves open are said too: somebody has to answer.
#[test]
fn the_config_of_an_installation_names_every_port_and_network() {
    assert_eq!(
        details::settings(&settings_view()),
        [
            "port api.admin: closed",
            "port api.http: 127.0.0.1:3456",
            "network edge: proxy",
            "network mon: not answered",
        ]
    );
}

/// A change of the installation config names what it changed, not the
/// configs that go along.
#[test]
fn a_change_of_the_installation_config_shows_the_values_before_and_after() {
    let revision = fixed_id::<RevisionId>(4);
    let mut view = succeeded(
        OperationKind::InstallationConfigure,
        OperationResult::Configured(vsdeploy_domain::operation::Configured {
            revision: Some(revision),
            kept: Vec::new(),
        }),
    );
    let mut entry = created_revision(view.operation, revision);
    let http = LogicalName::new("http").unwrap();
    let after = setting(http, Some("0.0.0.0:80"));
    entry.changes = Some(vsdeploy_protocol::ConfigChanges {
        settings: vec![SettingDifference {
            key: after.key(),
            before: None,
            after: Some(after),
        }],
        base: fixed_id::<RevisionId>(9),
        release_changed: false,
        release_before: ReleaseSequence::new(5),
        added: Vec::new(),
        changed: Vec::new(),
        removed: Vec::new(),
    });
    view.detail = Some(Box::new(OperationDetail::RevisionCreated(entry)));
    let (text, _) = both(&answer(view));
    assert_eq!(
        text,
        "Revision #3 made for staging · Release 5 (1.0.1) · port api.http: - → 0.0.0.0:80"
    );
}

/// Revision #3 of staging runs, in a network of before 0.9.0.
pub(super) fn staging() -> InstallationDetail {
    use vsdeploy_domain::installation::{Lifecycle, RunIntent, Selection};
    use vsdeploy_protocol::{ActiveView, InstallationSummary};
    let selection = Selection::new(fixed_id::<RevisionId>(13), fixed_id::<PlanId>(14));
    let api = healthy_service();
    InstallationDetail {
        summary: InstallationSummary {
            id: fixed_id::<InstallationId>(15),
            name: InstallationName::new("staging").unwrap(),
            lifecycle: Lifecycle::Active,
            latest_revision: Some(selection.revision()),
            run_intent: RunIntent::Started,
            active: Some(ActiveView {
                selection,
                revision_number: RevisionNumber::new(3),
                release: fixed_id::<ReleaseId>(16),
                release_sequence: ReleaseSequence::new(5),
                release_version: Version::new("1.0.1").unwrap(),
            }),
            prepared: None,
            attention: None,
            since: None,
            created_at: None,
            baseline: Some(ReleaseSequence::new(5)),
        },
        resources: BTreeMap::new(),
        settings: settings_view(),
        latest_revision: None,
        runtime: Some(RuntimeView::Observed {
            autostart: true,
            isolated: Some(false),
            unread: None,
            services: [(LogicalName::new("api").unwrap(), api)].into(),
        }),
        failed_check: None,
        fallback: None,
        created_by: fixed_id::<OperationId>(17),
        updated_by: fixed_id::<OperationId>(18),
    }
}

#[test]
fn an_installation_shows_what_runs_and_its_services() {
    let (text, _) = both(&staging());
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    assert!(lines[0].starts_with("Installation staging  "), "{text}");
    assert_eq!(lines[1..4], INSTALLATION_HEAD);
    assert!(lines.contains(&"  autostart  yes"), "{text}");
    assert!(
        text.contains("\n  network    open to other Installations by address"),
        "{text}"
    );
    assert!(
        lines.contains(&"SERVICE  STATE    HEALTH   RESTARTS  STARTED  PORTS"),
        "{text}"
    );
    assert!(
        lines.contains(&"api      running  healthy  0         -        -"),
        "{text}"
    );
}

/// The attention of a Promote whose api did not start, as the server keeps it.
fn api_did_not_start() -> vsdeploy_domain::installation::Attention {
    let api = LogicalName::new("api").unwrap();
    let printed = [
        "listening on 8080",
        "Traceback (most recent call last):",
        "  File \"/app/app.py\", line 5, in <module>",
        "ModuleNotFoundError: No module named 'nosuch'",
    ];
    let symptom = Symptom::new(api, Trouble::DidNotStart).output(&printed.map(str::to_owned));
    vsdeploy_domain::installation::Attention::new(
        fixed_id::<OperationId>(19),
        PromotePhase::StartingApplication.into(),
        vsdeploy_domain::Reason::new("api did not start").unwrap(),
    )
    .with_symptoms(vec![symptom])
}

/// A Promote whose new version runs but never became ready, seen by a
/// backend that could not read everything.
#[test]
fn an_installation_that_did_not_become_ready_says_so_first() {
    let mut detail = staging();
    detail.summary.attention = Some(api_did_not_start());
    if let Some(RuntimeView::Observed { unread, .. }) = &mut detail.runtime {
        *unread = Some(vsdeploy_domain::Reason::new("ps: timed out").unwrap());
    }
    let (text, _) = both(&detail);
    for line in [
        "Release 5 (1.0.1), which did not become ready\n",
        "  state      running: its last deploy failed\n",
        "  attention  api did not start (while starting the application, a0000013)\n",
        "  unknown    some of this could not be read: ps: timed out\n",
        "\napi says:\n  listening on 8080\n",
        "\n    File \"/app/app.py\", line 5, in <module>\n",
    ] {
        assert!(text.contains(line), "{line}{text}");
    }
}

/// An Installation without networks has no column for them.
#[test]
fn a_service_shows_the_networks_it_joins() {
    let mut api = healthy_service();
    let runtime = |api: &vsdeploy_protocol::ServiceView| vsdeploy_protocol::RuntimeView::Observed {
        autostart: true,
        isolated: Some(true),
        unread: None,
        services: [(LogicalName::new("api").unwrap(), api.clone())].into(),
    };
    let shown = |api: &_| details::runtime_text(&runtime(api), &Style::new(false)).unwrap();
    assert!(!shown(&api).contains("NETWORKS"));
    api.networks = vec![attachment("edge", &["shop"]), attachment("mon", &[])];
    let text = shown(&api);
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    assert_eq!(
        lines[..2],
        [
            "SERVICE  STATE    HEALTH   RESTARTS  STARTED  PORTS  NETWORKS",
            "api      running  healthy  0         -        -      edge as shop, mon",
        ]
    );
}

fn aliases(names: &[&str]) -> std::collections::BTreeSet<LogicalName> {
    let names = names.iter().map(|name| LogicalName::new(*name).unwrap());
    names.collect()
}

fn attachment(network: &str, names: &[&str]) -> vsdeploy_domain::attachment::Attachment {
    vsdeploy_domain::attachment::Attachment {
        service: LogicalName::new("api").unwrap(),
        network: fixed_id::<vsdeploy_domain::NetworkId>(30),
        name: network.parse().unwrap(),
        aliases: aliases(names),
    }
}

fn network_member(project: &str, service: &str, names: &[&str], prepared: bool) -> NetworkMember {
    NetworkMember {
        project: project.parse().unwrap(),
        installation: fixed_id::<InstallationId>(31),
        installation_name: "main".parse().unwrap(),
        service: LogicalName::new(service).unwrap(),
        aliases: aliases(names),
        prepared,
    }
}

#[test]
fn a_network_shows_its_members() {
    let network = NetworkDetail {
        summary: vsdeploy_protocol::NetworkSummary {
            id: fixed_id::<vsdeploy_domain::NetworkId>(30),
            name: "edge".parse().unwrap(),
            lifecycle: vsdeploy_domain::installation::Lifecycle::Active,
            created_at: None,
        },
        members: vec![
            network_member("shop", "web", &["cart", "shop"], true),
            network_member("tunnel", "cloudflared", &[], false),
        ],
    };
    let (text, _) = both(&network);
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    assert_eq!(
        lines[4..],
        [
            "SERVICE      PROJECT  INSTALLATION     NAMES",
            "web          shop     main (prepared)  cart, shop",
            "cloudflared  tunnel   main             -",
        ]
    );
}

/// A person chooses here where to go back: which Release came and went, and
/// which Revision did not start.
#[test]
fn a_revision_list_says_which_revision_did_not_start() {
    let entry = |number, sequence, before: Option<u64>| {
        let mut entry = created_revision(fixed_id(1), fixed_id::<RevisionId>(4));
        entry.revision.number = RevisionNumber::new(number);
        entry.release_sequence = ReleaseSequence::new(sequence);
        entry.changes = before.map(|before| vsdeploy_protocol::ConfigChanges {
            base: fixed_id::<RevisionId>(9),
            release_changed: true,
            release_before: ReleaseSequence::new(before),
            added: Vec::new(),
            changed: Vec::new(),
            removed: Vec::new(),
            settings: Vec::new(),
        });
        entry
    };
    let mut newest = entry(4, 4, Some(3));
    newest.trouble = Some(Trouble::DidNotStart);
    let mut running = entry(3, 3, Some(1));
    (running.active, running.has_run) = (true, true);
    let mut earlier = entry(2, 1, Some(1));
    earlier.has_run = true;
    let page = vsdeploy_protocol::RevisionPage {
        revisions: vec![newest, running, earlier, entry(1, 1, None)],
        next: None,
    };
    let style = Style::new(false).at(Timestamp::from_unix_millis(7_200_000));
    let text = page.text(&style).unwrap();
    let statuses: Vec<&str> = text
        .lines()
        .map(|line| line.rsplit("  ").next().unwrap())
        .collect();
    assert_eq!(
        statuses,
        [
            "STATUS",
            "did not start",
            "active",
            "ran before",
            "never ran"
        ]
    );
    let first = text.lines().nth(1).unwrap();
    assert_eq!(
        first,
        "#4  4 (1.0.1)  Release 3 → 4  2 hours ago  did not start"
    );
}

/// A Release as a prune describes it, and which Revisions of `production` use
/// it how.
fn pruned_release(
    sequence: u64,
    how: vsdeploy_protocol::ReleaseUseKind,
    revisions: &[u64],
) -> vsdeploy_workspace::pruning::Described {
    let used_by = vsdeploy_protocol::ReleaseUse {
        installation: fixed_id::<InstallationId>(11),
        name: InstallationName::new("production").unwrap(),
        how,
        revisions: revisions.iter().copied().map(RevisionNumber::new).collect(),
    };
    vsdeploy_workspace::pruning::Described::Release {
        sequence: ReleaseSequence::new(sequence),
        version: Version::new("1.0.0").unwrap(),
        created_at: Timestamp::from_unix_millis(0),
        used_by: if revisions.is_empty() {
            Vec::new()
        } else {
            vec![used_by]
        },
    }
}

/// The Releases 4, 5 and 6 of a prune that removes the first.
fn pruned() -> vsdeploy_workspace::pruning::Pruned<ReleaseId> {
    use vsdeploy_protocol::ReleaseUseKind::Revision;
    let [removed, used, newest] = [19, 20, 21].map(fixed_id::<ReleaseId>);
    vsdeploy_workspace::pruning::Pruned {
        retention: vsdeploy_domain::retention::Retention {
            kept: vec![newest, used],
            removed: vec![removed],
        },
        applied: false,
        operations: Vec::new(),
        described: vec![
            (removed, pruned_release(4, Revision, &[])),
            (used, pruned_release(5, Revision, &[5, 7])),
            (newest, pruned_release(6, Revision, &[])),
        ],
        target: "box/main".parse().unwrap(),
        project: Some("shop".to_owned()),
    }
}

#[test]
fn a_prune_says_what_it_removed_or_would_remove() {
    let mut pruned = pruned();
    let kept = "  6 (1.0.0)  within --keep\n  5 (1.0.0)  production #5, #7";
    assert_eq!(
        pruned.text(&Style::new(false)).unwrap(),
        format!("Would remove 1 Release, oldest first:\n  4 (1.0.0)\nKeeps 2 Releases:\n{kept}")
    );
    pruned.applied = true;
    assert_eq!(
        pruned.text(&Style::new(false)).unwrap(),
        format!("Removed 1 Release, oldest first:\n  4 (1.0.0)\nKept 2 Releases:\n{kept}")
    );
    let removed = pruned.retention.removed[0];
    let wide = pruned.text(&Style::new(true)).unwrap();
    assert!(wide.contains(&format!("  4 (1.0.0)  {removed}\n")));
    pruned.retention.removed.clear();
    assert_eq!(
        pruned.text(&Style::new(false)).unwrap(),
        format!("Nothing to remove; keeps 2 Releases:\n{kept}")
    );
}

/// Nothing `--keep` could change: what holds the Releases, and the command
/// that frees one for sure.
#[test]
fn a_prune_says_how_to_free_a_release_when_a_command_does() {
    use vsdeploy_protocol::ReleaseUseKind::{Active, Revision};
    let mut pruned = pruned();
    let oldest = pruned.retention.removed.remove(0);
    pruned.described[2].1 = pruned_release(6, Active, &[8]);
    // Only Release 5 is not in use, and `--keep 1` could keep it.
    assert_eq!(
        pruned.text(&Style::new(false)).unwrap(),
        "Nothing to remove: Revisions still use all 2 Releases\n\
         \x20 6 (1.0.0)  production #8\n\
         \x20 5 (1.0.0)  production #5, #7"
    );
    pruned.described[0].1 = pruned_release(4, Revision, &[2]);
    pruned.retention.kept.push(oldest);
    // Another Installation could keep the one this command lets go.
    if let vsdeploy_workspace::pruning::Described::Release { used_by, .. } =
        &mut pruned.described[0].1
    {
        let mut other = used_by[0].clone();
        other.name = InstallationName::new("staging").unwrap();
        used_by.push(other);
    }
    let shared = pruned.text(&Style::new(false)).unwrap();
    assert!(!shared.contains("vsd revision prune"), "{shared}");
    pruned.described[0].1 = pruned_release(4, Revision, &[2]);
    assert_eq!(
        pruned.text(&Style::new(false)).unwrap(),
        "Nothing to remove: Revisions still use all 3 Releases\n\
         \x20 6 (1.0.0)  production #8\n\
         \x20 5 (1.0.0)  production #5, #7\n\
         \x20 4 (1.0.0)  production #2\n\
         To free some, remove old Revisions first:\n\
         \x20 vsd revision prune --keep 1 -i box/main/shop/production"
    );
}

#[test]
fn an_error_says_what_failed_where_and_then_every_detail() {
    let mut view = succeeded(OperationKind::Prepare, OperationResult::Done);
    view.state = OperationState::Failed {
        phase: Some(vsdeploy_domain::operation::Phase::Prepare(
            vsdeploy_domain::operation::PreparePhase::Rendering,
        )),
        error: vsdeploy_domain::Reason::new("service db would be replaced").unwrap(),
        remedy: None,
        symptoms: Vec::new(),
    };
    let id = view.operation;
    let error = crate::error::CliError::from(vsdeploy_workspace::WorkspaceError::OperationFailed {
        target: "box/main".parse().unwrap(),
        operation: Box::new(view),
    });
    let text = super::errors::human(&error);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0],
        "Error [operation_failed]: prepare of staging on box/main failed while rendering the plan: \
         service db would be replaced"
    );
    assert_eq!(lines[1..], [format!("  log        vsd operation log {id}")]);
    assert_eq!(
        error.to_string(),
        "prepare of staging on box/main failed while rendering the plan: service db would be replaced"
    );
}

/// A restart that killed a service and then failed says both; in a chain the
/// step said it.
#[test]
fn an_error_of_one_command_names_the_service_it_killed() {
    use vsdeploy_domain::Notice;
    let mut view = succeeded(OperationKind::Restart, OperationResult::Done);
    view.state = OperationState::Failed {
        phase: None,
        error: vsdeploy_domain::Reason::new("no bus").unwrap(),
        remedy: None,
        symptoms: Vec::new(),
    };
    view.notices = vec![Notice::Killed {
        service: "app".parse().unwrap(),
        grace_seconds: 10,
    }];
    let steps = vec![prepared_step(None)];
    let killed = "  ! app did not stop by itself and was killed after 10s; \
                  handle SIGTERM or set RunInit";
    let of = |lines: Vec<String>| lines.iter().filter(|line| *line == killed).count();
    assert_eq!(of(way_on(view.clone(), Vec::new())), 1);
    assert_eq!(of(way_on(view, steps)), 0);
}

#[test]
fn the_history_marks_what_this_machine_sent_and_lists_unconfirmed_tickets_apart() {
    use vsdeploy_workspace::history::OperationHistory;
    let here = succeeded(OperationKind::Prepare, OperationResult::Done);
    let elsewhere = succeeded(OperationKind::Stop, OperationResult::Done);
    let submission = vsdeploy_protocol::Submission {
        operation: fixed_id::<OperationId>(22),
        step_of: None,
        expected_project: Some(fixed_id::<ProjectId>(23)),
        request: vsdeploy_domain::operation::command::Start {
            installation: fixed_id::<InstallationId>(24),
        }
        .into(),
    };
    let ticket = vsdeploy_workspace::ticket::Ticket::new(
        &submission,
        "box/main".parse().unwrap(),
        fixed_id::<StoreId>(25),
        Timestamp::from_unix_millis(0),
    )
    .unwrap();
    let history = OperationHistory {
        operations: vec![single(here, true), single(elsewhere, false)],
        unconfirmed: vec![ticket],
        unreadable: Vec::new(),
        next: None,
    };
    let (text, wide) = both(&history);
    assert!(!text.contains("SENT FROM"), "{text}");
    let lines: Vec<&str> = wide.lines().collect();
    assert!(lines[0].contains("SENT FROM"), "{wide}");
    assert!(
        lines[1].contains("  here  ") && lines[2].contains("  elsewhere  "),
        "{wide}"
    );
    assert!(text.contains("Only on this machine"), "{text}");
    assert!(text.contains("not received"), "{text}");
    assert_eq!(history.ids().unwrap().len(), 3);
}

/// A row that is one operation.
fn single(operation: OperationView, sent_here: bool) -> vsdeploy_workspace::history::HistoryEntry {
    vsdeploy_workspace::history::HistoryEntry {
        operation,
        command: None,
        about: None,
        sent_here,
    }
}

/// Revision #7 of Release 3 by a command of `steps` that took 12 seconds.
fn chain_row(
    chain: vsdeploy_domain::operation::Chain,
    steps: Vec<OperationView>,
    replaces: Option<u64>,
) -> vsdeploy_workspace::history::HistoryEntry {
    use vsdeploy_protocol::{CommandView, OperationAbout, selector::ReleaseLabel};
    vsdeploy_workspace::history::HistoryEntry {
        operation: steps.last().unwrap().clone(),
        about: Some(OperationAbout {
            revision: Some(RevisionNumber::new(7)),
            replaces: replaces.map(RevisionNumber::new),
            release: ReleaseLabel {
                sequence: ReleaseSequence::new(3),
                version: Version::new("1.2.0").unwrap(),
            },
        }),
        command: Some(CommandView {
            chain,
            started_at: Timestamp::from_unix_millis(0),
            finished_at: Some(Timestamp::from_unix_millis(12_000)),
            count: u32::try_from(steps.len()).unwrap(),
            steps,
        }),
        sent_here: true,
    }
}

/// A command of several operations is one row: what it was about and how it
/// ended, over all its steps.
#[test]
fn the_history_has_one_row_per_command() {
    use vsdeploy_domain::{
        operation::Chain,
        symptom::{Symptom, Trouble},
    };
    use vsdeploy_workspace::history::OperationHistory;
    let done = |kind| succeeded(kind, OperationResult::Done);
    let failed = |symptoms| OperationView {
        state: OperationState::Failed {
            phase: None,
            error: vsdeploy_domain::Reason::new("the application did not become ready").unwrap(),
            remedy: None,
            symptoms,
        },
        ..done(OperationKind::Promote)
    };
    let symptom = Symptom {
        subject: "api".parse().unwrap(),
        trouble: Trouble::DidNotStart,
        check: None,
        output: Vec::new(),
    };
    let prepared = || vec![done(OperationKind::Prepare), done(OperationKind::Check)];
    let whole = [prepared(), vec![done(OperationKind::Promote)]].concat();
    let broken = [prepared(), vec![failed(vec![symptom])]].concat();
    let removals = vec![done(OperationKind::RevisionRemove); 2];
    let rows = [
        (
            chain_row(Chain::Deploy, whole, Some(6)),
            "deploy",
            "#6 → #7, Release 3 (1.2.0)  done",
        ),
        (
            chain_row(Chain::Rollback, broken, None),
            "rollback",
            "#7, Release 3 (1.2.0)  failed: api did not start",
        ),
        (
            chain_row(Chain::Deploy, prepared(), None),
            "deploy",
            "#7, Release 3 (1.2.0)  not promoted",
        ),
        (
            chain_row(Chain::Prune, removals, None),
            "revision prune",
            "2 Revisions  done",
        ),
    ];
    for (entry, command, rest) in rows {
        let history = OperationHistory {
            operations: vec![entry],
            unconfirmed: Vec::new(),
            unreadable: Vec::new(),
            next: None,
        };
        let (text, _) = both(&history);
        let line = text.lines().nth(1).unwrap();
        assert!(line.contains(&format!("  {command}  ")), "{text}");
        assert!(line.contains(rest) && line.contains("  12s"), "{text}");
        assert_eq!(history.ids().unwrap().len(), 1);
    }
}

#[test]
fn an_operation_shows_its_state_result_and_where_it_was_sent_from() {
    let mut view = succeeded(OperationKind::Prepare, OperationResult::Done);
    view.state = OperationState::Failed {
        phase: None,
        error: vsdeploy_domain::Reason::new("the port is taken").unwrap(),
        remedy: None,
        symptoms: Vec::new(),
    };
    let answer = answer(view);
    let shown = super::Operation::new(&answer, false);
    let (text, _) = both(&shown);
    assert!(text.starts_with("Operation "), "{text}");
    assert!(
        text.lines()
            .next()
            .unwrap()
            .ends_with("prepare of staging on box/main"),
        "{text}"
    );
    assert!(text.contains("  state      failed\n"), "{text}");
    assert!(text.contains("  reason     the port is taken\n"), "{text}");
    assert!(
        text.contains("  sent from  elsewhere: no ticket on this machine\n"),
        "{text}"
    );
}

/// `operation cancel` prints its one result line, `operation show` the card.
#[test]
fn a_cancel_prints_one_line() {
    let cancelled = succeeded(OperationKind::ReleasePublish, OperationResult::Done);
    let mut view = succeeded(OperationKind::Cancel, OperationResult::Done);
    view.detail = Some(Box::new(OperationDetail::Cancelled(CancelledOperation {
        operation: cancelled.operation,
        kind: cancelled.kind,
        state: cancelled.state,
        installation_name: None,
    })));
    let answer = answer(view);
    let (text, _) = both(&super::Operation::result(&answer, true));
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(
        text.starts_with("Cancel recorded for release publish "),
        "{text}"
    );
    let (card, _) = both(&super::Operation::new(&answer, true));
    assert!(card.starts_with("Operation "), "{card}");
}

/// The first line of a status, whether its deploy did not get ready, and how
/// much to mind.
fn said(
    summary: &vsdeploy_protocol::InstallationSummary,
    runtime: &vsdeploy_protocol::RuntimeView,
) -> (String, bool, super::state::Mood) {
    let state = super::state::State::of(summary, runtime);
    (state.line(false), state.not_ready, state.mood)
}

/// A deploy that did not end well is told whatever runs, and one that left an
/// unhealthy version there is not ready.
#[test]
fn a_deploy_that_did_not_end_well_shows_in_the_state() {
    use vsdeploy_domain::status::{Health, RunState};
    use vsdeploy_protocol::RuntimeView;
    let mut summary = staging().summary;
    let observed = |state, health| {
        let Some(RuntimeView::Observed { mut services, .. }) = staging().runtime else {
            panic!("not observed");
        };
        for service in services.values_mut() {
            service.state = state;
            service.facts.health = health;
        }
        RuntimeView::Observed {
            autostart: true,
            isolated: Some(true),
            unread: None,
            services,
        }
    };
    let attention = |phase: PromotePhase, reason: &str| {
        let reason = vsdeploy_domain::Reason::new(reason).unwrap();
        vsdeploy_domain::installation::Attention::new(fixed_id(19), phase.into(), reason)
    };
    summary.attention = Some(attention(
        PromotePhase::WaitingForReadiness,
        "api did not become healthy",
    ));
    let (line, not_ready, mood) = said(
        &summary,
        &observed(RunState::Running, Some(Health::Unhealthy)),
    );
    assert!(line.starts_with("not ready: "), "{line}");
    assert!(line.contains("health check"), "{line}");
    assert!(not_ready && mood == super::state::Mood::Failure);
    let (line, not_ready, _) = said(&summary, &observed(RunState::Running, None));
    assert_eq!(line, "running: its last deploy failed");
    assert!(not_ready, "the time of the last start is another version's");
    summary.attention = Some(attention(
        PromotePhase::StoppingApplication,
        "the backend did not answer",
    ));
    let warning = super::state::Mood::Warning;
    assert_eq!(
        said(&summary, &RuntimeView::NothingActive),
        (
            "not deployed: the backend did not answer".to_owned(),
            false,
            warning
        )
    );
    summary.run_intent = vsdeploy_domain::installation::RunIntent::Stopped;
    assert_eq!(
        said(&summary, &observed(RunState::Stopped, None)),
        (
            "stopped: the backend did not answer".to_owned(),
            false,
            warning
        )
    );
}

fn observed(
    state: vsdeploy_domain::status::RunState,
    health: Option<vsdeploy_domain::status::Health>,
    restarts: Option<u32>,
) -> vsdeploy_protocol::ServiceView {
    vsdeploy_protocol::ServiceView {
        on_change: vsdeploy_domain::manifest::OnChange::Restart,
        state,
        current: None,
        facts: vsdeploy_domain::status::ServiceFacts {
            health,
            restarts,
            ..Default::default()
        },
        ports: Vec::new(),
        networks: Vec::new(),
    }
}

#[test]
fn the_observed_state_is_told_from_what_was_wanted() {
    use vsdeploy_domain::status::{Health, RunState};
    use vsdeploy_protocol::RuntimeView;
    use {Health::Healthy, Health::Unhealthy, RunState::*};
    let (web, db) = ("web", "db");
    for (services, said) in [
        (vec![(web, Running, Some(Healthy), None)], "running"),
        (
            vec![(web, Running, None, None), (db, Failed, None, None)],
            "degraded 1/2: db failed",
        ),
        (vec![(db, Failed, None, None)], "failed: db failed"),
        (vec![(db, Stopped, None, None)], "stopped: should run"),
        (
            vec![(web, Running, None, None), (db, Stopped, None, None)],
            "degraded 1/2: db is stopped but should run",
        ),
        (vec![(web, Starting, None, None)], "starting"),
        (
            vec![(web, Starting, None, Some(2))],
            "not ready: web keeps failing",
        ),
        (
            vec![(web, Running, Some(Unhealthy), None)],
            "running, 1 unhealthy: web fails its health check",
        ),
        (
            vec![(web, Running, None, None), (db, Unknown, None, None)],
            "degraded 1/2: the state of db is unknown",
        ),
    ] {
        let services = services
            .into_iter()
            .map(|(name, state, health, restarts)| {
                let name = LogicalName::new(name).unwrap();
                (name, observed(state, health, restarts))
            })
            .collect();
        let runtime = RuntimeView::Observed {
            autostart: true,
            isolated: Some(true),
            unread: None,
            services,
        };
        let state = super::state::State::of(&staging().summary, &runtime);
        assert_eq!(state.line(false), said);
    }
}

/// After `deploy --revision` of an earlier Revision the newest is another
/// one; after `vsd rollback` what runs is the newest and nothing is said.
#[test]
fn deploying_an_earlier_revision_says_how_to_continue_from_what_runs() {
    use vsdeploy_domain::installation::{Lifecycle, RunIntent, Selection};
    use vsdeploy_protocol::{ActiveView, InstallationSummary};
    let running = fixed_id::<RevisionId>(26);
    let newest = fixed_id::<RevisionId>(27);
    let summary = |latest| InstallationSummary {
        id: fixed_id::<InstallationId>(28),
        name: InstallationName::new("staging").unwrap(),
        lifecycle: Lifecycle::Active,
        latest_revision: Some(latest),
        run_intent: RunIntent::Started,
        active: Some(ActiveView {
            selection: Selection::new(running, fixed_id::<PlanId>(29)),
            revision_number: RevisionNumber::new(6),
            release: fixed_id::<ReleaseId>(30),
            release_sequence: ReleaseSequence::new(2),
            release_version: Version::new("1.1.0").unwrap(),
        }),
        prepared: None,
        attention: None,
        since: None,
        created_at: None,
        baseline: Some(ReleaseSequence::new(3)),
    };
    let mut view = succeeded(OperationKind::Promote, OperationResult::Done);
    view.detail = Some(Box::new(OperationDetail::Started {
        installation: summary(newest),
        effects: BTreeMap::new(),
    }));
    let text = Style::new(false);
    let target: vsdeploy_workspace::target::Target = "stage/main".parse().unwrap();
    let hint = operations::continuation(&view, &target, &text).unwrap();
    let short = |id: RevisionId| Style::new(false).id(id);
    assert!(
        hint.starts_with(&format!(
            "The newest Revision of staging is still {}, which a plain `vsd deploy` deploys",
            short(newest)
        )),
        "{hint}"
    );
    assert!(
        hint.ends_with(
            "To continue from Revision #6, make a copy of it the newest:\n  \
             vsd revision copy 6 -t stage/main -i staging"
        ),
        "{hint}"
    );
    view.kind = OperationKind::Start;
    assert_eq!(
        operations::continuation(&view, &target, &text),
        None,
        "no rollback"
    );
    view.kind = OperationKind::Promote;
    view.detail = Some(Box::new(OperationDetail::Started {
        installation: summary(running),
        effects: BTreeMap::new(),
    }));
    assert_eq!(operations::continuation(&view, &target, &text), None);
}

/// A start says what ran before instead of "started", and a service that had
/// to be killed is named with what to do about it.
#[test]
fn what_an_operation_came_across_is_told() {
    use vsdeploy_domain::{
        Notice,
        effect::{Action, Cause, ServiceEffect},
    };
    let service = |name: &str| LogicalName::new(name).unwrap();
    let effect = ServiceEffect {
        action: Action::Start,
        cause: Cause::Requested,
    };
    let done: Effects = [(service("api"), effect), (service("db"), effect)].into();
    let mut view = succeeded(OperationKind::Start, OperationResult::Done);
    assert_eq!(operations::went(&view, &done, false), "started api, db");
    assert_eq!(operations::notice_lines(&view), Vec::<String>::new());
    view.notices = vec![Notice::AlreadyRan {
        services: [service("db")].into(),
    }];
    assert_eq!(
        operations::went(&view, &done, false),
        "started api · already running: db"
    );
    view.notices = vec![Notice::AlreadyRan {
        services: done.keys().cloned().collect(),
    }];
    assert_eq!(
        operations::went(&view, &done, false),
        "already running: api, db"
    );
    view.notices = vec![Notice::Killed {
        service: service("worker"),
        grace_seconds: 10,
    }];
    assert_eq!(
        operations::notice_lines(&view),
        ["! worker did not stop by itself and was killed after 10s; handle SIGTERM or set RunInit"]
    );
}

/// The lines under the head of an error about `view` that tell what is
/// installed and how to go on; `steps` ran before it in a chain.
fn way_on(view: OperationView, steps: Vec<OperationAnswer>) -> Vec<String> {
    use vsdeploy_workspace::WorkspaceError;
    let failed = WorkspaceError::OperationFailed {
        target: "box/main".parse().unwrap(),
        operation: Box::new(view),
    };
    let error = if steps.is_empty() {
        failed
    } else {
        WorkspaceError::ChainStopped {
            chain: vsdeploy_workspace::deploy::Chain::Deploy,
            target: "box/main".parse().unwrap(),
            steps,
            withdrawn: false,
            standing: None,
            source: Box::new(failed),
        }
    };
    let text = super::errors::human(&crate::error::CliError::from(error));
    let facts = text.lines().skip(1);
    let ways = facts.filter(|line| !line.starts_with("  why") && !line.starts_with("  log"));
    ways.map(str::to_owned).collect()
}

fn ended(kind: OperationKind, state: OperationState) -> OperationView {
    OperationView {
        state,
        ..succeeded(kind, OperationResult::Done)
    }
}

pub(super) fn promote_accepted() -> OperationView {
    ended(OperationKind::Promote, OperationState::Accepted)
}

/// The Prepared step of a chain, on an Installation that ran `against`.
fn prepared_step(against: Option<vsdeploy_domain::PlanId>) -> OperationAnswer {
    let mut operation = succeeded(OperationKind::Prepare, OperationResult::Done);
    operation.detail = Some(Box::new(OperationDetail::Prepared(Box::new(PlanView {
        prepared_against: against,
        ..plan_view(
            [(
                LogicalName::new("db").unwrap(),
                ServiceEffect {
                    action: Action::Keep,
                    cause: Cause::Difference(Difference::Unchanged),
                },
            )]
            .into(),
        )
    }))));
    OperationAnswer { operation }
}

#[test]
fn a_failed_promote_says_what_is_installed_and_how_to_go_on() {
    use vsdeploy_domain::operation::{Phase, PromotePhase};
    let promote = || {
        let phase = Some(Phase::Promote(PromotePhase::WaitingForReadiness));
        let error = vsdeploy_domain::Reason::new("service api is not ready").unwrap();
        ended(
            OperationKind::Promote,
            OperationState::Failed {
                phase,
                error,
                remedy: None,
                symptoms: Vec::new(),
            },
        )
    };
    let reboot = "nothing starts after a reboot until `vsd start -t box/main -i staging`";
    let fix = "fix the code, publish it and deploy again";
    let back = "vsd rollback -t box/main -i staging";
    assert_eq!(
        way_on(promote(), Vec::new()),
        [
            format!("  go back    {back}, if a version ran before"),
            format!("  or         {fix}"),
            format!("  now        {reboot}"),
        ]
    );
    assert_eq!(
        way_on(promote(), vec![prepared_step(Some(fixed_id(6)))]),
        [
            format!("  go back    {back}"),
            format!("  or         {fix}"),
            format!("  now        db runs; {reboot}"),
        ]
    );
    // The first version of an Installation: nothing to go back to.
    assert_eq!(
        way_on(promote(), vec![prepared_step(None)])[0],
        format!("  try        {fix}")
    );
}

/// A version was installed but never came up, or a kept service is down too:
/// what the server says of now counts, not what the Plan expected.
#[test]
fn a_failed_promote_offers_no_way_back_where_there_is_none() {
    use vsdeploy_domain::operation::{Phase, PromotePhase};
    use vsdeploy_workspace::{WorkspaceError, deploy::Standing};
    let told = |standing: Standing| {
        let promote = ended(
            OperationKind::Promote,
            OperationState::Failed {
                phase: Some(Phase::Promote(PromotePhase::StartingApplication)),
                error: vsdeploy_domain::Reason::new("api did not start").unwrap(),
                remedy: None,
                symptoms: vec![api_did_not_start().symptoms()[0].clone()],
            },
        );
        let error = WorkspaceError::ChainStopped {
            chain: vsdeploy_workspace::deploy::Chain::Deploy,
            target: "box/main".parse().unwrap(),
            steps: vec![prepared_step(Some(fixed_id(6)))],
            withdrawn: false,
            standing: Some(Box::new(standing)),
            source: Box::new(WorkspaceError::OperationFailed {
                target: "box/main".parse().unwrap(),
                operation: Box::new(promote),
            }),
        };
        super::errors::human(&crate::error::CliError::from(error))
    };
    let nowhere = told(Standing {
        down: [LogicalName::new("db").unwrap()].into(),
        back: None,
    });
    assert!(!nowhere.contains("rollback"), "{nowhere}");
    assert!(nowhere.contains("  try        fix the code"), "{nowhere}");
    assert!(nowhere.contains("  now        api is down; "), "{nowhere}");
    let earlier = told(Standing {
        down: std::collections::BTreeSet::new(),
        back: Some(RevisionNumber::new(4)),
    });
    assert!(earlier.contains("  go back    vsd rollback "), "{earlier}");
    assert!(earlier.contains("api is down, db runs; "), "{earlier}");
}

/// The error of a deploy whose service did not start: what is not ready, what
/// it printed, how to go back, and the operation's ID once.
#[test]
fn a_service_that_did_not_start_is_told_with_what_it_printed() {
    use vsdeploy_domain::operation::Phase;
    use vsdeploy_domain::status::HealthCheck;
    use vsdeploy_workspace::WorkspaceError;
    let promote = |symptom: Symptom| {
        ended(
            OperationKind::Promote,
            OperationState::Failed {
                phase: Some(Phase::Promote(PromotePhase::StartingApplication)),
                error: vsdeploy_domain::Reason::new("api did not start").unwrap(),
                remedy: None,
                symptoms: vec![symptom],
            },
        )
    };
    let told = |symptom: Symptom| {
        let error = WorkspaceError::ChainStopped {
            chain: vsdeploy_workspace::deploy::Chain::Deploy,
            target: "box/main".parse().unwrap(),
            steps: vec![prepared_step(Some(fixed_id(6)))],
            withdrawn: false,
            standing: None,
            source: Box::new(WorkspaceError::OperationFailed {
                target: "box/main".parse().unwrap(),
                operation: Box::new(promote(symptom)),
            }),
        };
        super::errors::human(&crate::error::CliError::from(error))
    };
    let start = api_did_not_start().symptoms()[0].clone();
    let id = fixed_id::<OperationId>(1);
    assert_eq!(
        told(start),
        format!(
            "\
Error [operation_failed]: staging is not ready: api of Release 5 (1.0.1) did not start

  api says:
    listening on 8080
    Traceback (most recent call last):
      File \"/app/app.py\", line 5, in <module>
    ModuleNotFoundError: No module named 'nosuch'

  go back    vsd rollback -t box/main -i staging
  or         fix the code, publish it and deploy again
  now        api is down, db runs; nothing starts after a reboot until `vsd start -t box/main -i staging`
  log        vsd operation log {id}
"
        )
    );
    // One that came up and ended may run again by now.
    let api = LogicalName::new("api").unwrap();
    let text = told(Symptom::new(api.clone(), Trouble::DidNotKeepRunning));
    let now = "  now        api did not keep running, db runs; ";
    assert!(text.contains(now), "{text}");
    let printed = "Traceback (most recent call last):\n  File \"x\"\nconnection refused\n";
    let check = HealthCheck::new(Timestamp::from_unix_millis(5), 7, printed);
    let unhealthy = told(Symptom::new(api, Trouble::DidNotBecomeHealthy).check(Some(check)));
    assert!(
        unhealthy.contains("api of Release 5 (1.0.1) did not become healthy\n\n")
            && unhealthy
                .contains("\n  the health check of api exited with 7:\n    connection refused\n\n"),
        "{unhealthy}"
    );
}

/// A failed build says what it printed; its first line names the artifact.
#[test]
fn a_failed_build_is_told_with_the_end_of_its_output() {
    let app = LogicalName::new("app").unwrap();
    let symptom = Symptom::new(app, Trouble::WasNotBuilt).output(&[
        "error: expected `;`".to_owned(),
        "Error: building at STEP \"RUN cargo build\"".to_owned(),
    ]);
    let mut view = ended(
        OperationKind::ReleasePublish,
        OperationState::Failed {
            phase: None,
            error: vsdeploy_domain::Reason::new("app was not built: exit status 1").unwrap(),
            remedy: None,
            symptoms: vec![symptom],
        },
    );
    view.installation_name = None;
    let error = vsdeploy_workspace::WorkspaceError::OperationFailed {
        target: "box/main".parse().unwrap(),
        operation: Box::new(view),
    };
    let text = super::errors::human(&crate::error::CliError::from(error));
    assert!(
        text.starts_with(
            "Error [operation_failed]: release publish on box/main failed: app was not built\n\n  \
             the build of app says:\n    error: expected `;`\n"
        ),
        "{text}"
    );
}

/// What stopped the application without starting it, cancelled or cut off,
/// says how to run it again.
#[test]
fn an_operation_that_ended_while_stopping_says_how_to_start_again() {
    use vsdeploy_domain::operation::{ControlPhase, Phase, PromotePhase};
    let start = "vsd start -t box/main -i staging";
    for (kind, phase) in [
        (
            OperationKind::Promote,
            Phase::Promote(PromotePhase::StoppingApplication),
        ),
        (
            OperationKind::Restart,
            Phase::Control(ControlPhase::Stopping),
        ),
        (OperationKind::Stop, Phase::Control(ControlPhase::Stopping)),
    ] {
        let phase = Some(phase);
        let error = vsdeploy_domain::Reason::new("cancelled by operation 1").unwrap();
        for state in [
            OperationState::Failed {
                phase,
                error,
                remedy: None,
                symptoms: Vec::new(),
            },
            OperationState::Interrupted { phase },
        ] {
            let lines = way_on(ended(kind, state), Vec::new());
            assert!(lines.iter().any(|line| line.ends_with(start)), "{lines:?}");
            assert!(!lines.concat().contains("rollback"), "{lines:?}");
        }
    }
    let first = ended(
        OperationKind::Promote,
        OperationState::Interrupted {
            phase: Some(Phase::Promote(PromotePhase::StoppingApplication)),
        },
    );
    assert_eq!(
        way_on(first, vec![prepared_step(None)]),
        ["  now        nothing is installed yet, no service was started"]
    );
}

/// `vsd doctor`: both versions in the header, one aligned line per fact,
/// `ok` or `problem` first.
#[test]
fn doctor_prints_one_line_per_fact() {
    use vsdeploy_domain::host::{FactName, Finding, HostFact};
    let report = vsdeploy_setup::Doctor {
        target: "box/main".parse().unwrap(),
        client_version: "0.8.0-dev",
        client_protocol: 31,
        server_version: Some("0.8.0-dev".to_owned()),
        server_protocol: Some(31),
        findings: vec![
            Finding::ok(HostFact::Server, "vsd-server 0.8.0-dev"),
            Finding::problem(
                HostFact::Backend(FactName::declared("example")),
                "example is not ready for vsd; an administrator runs `prepare-example vsd`",
            ),
            Finding::ok(HostFact::FreeSpace, "9000 MiB free"),
        ],
    };
    assert_eq!(report.problems(), 1);
    let (text, _) = both(&report);
    assert_eq!(
        text,
        "Doctor of box/main · vsd 0.8.0-dev (protocol 31) · vsd-server 0.8.0-dev (protocol 31)\n\
         \x20 ok       server      vsd-server 0.8.0-dev\n\
         \x20 problem  example     example is not ready for vsd; an administrator runs `prepare-example vsd`\n\
         \x20 ok       free space  9000 MiB free"
    );
}

/// D26: what went wrong with a service is told under the table (a health
/// check that fails, with what it printed; a last run that ended badly),
/// and `wide` adds memory, tasks and the last exit.
#[test]
fn a_failing_service_is_explained_under_the_table() {
    use vsdeploy_domain::status::{Health, HealthCheck, LastExit, ServiceFacts};
    use vsdeploy_protocol::RuntimeView;
    let mut api = healthy_service();
    api.facts = ServiceFacts {
        health: Some(Health::Unhealthy),
        failing_streak: Some(3),
        last_check: Some(HealthCheck::new(
            Timestamp::from_unix_millis(5),
            7,
            "trying\nconnection refused",
        )),
        restarts: Some(2),
        last_exit: Some(LastExit::OutOfMemory),
        memory_bytes: Some(3 * 1024 * 1024 + 1),
        tasks: Some(4),
        ..ServiceFacts::default()
    };
    let runtime = RuntimeView::Observed {
        autostart: true,
        isolated: Some(true),
        unread: None,
        services: [(LogicalName::new("api").unwrap(), api)].into(),
    };
    let text = super::details::runtime_text(&runtime, &Style::new(false)).unwrap();
    assert!(
        text.contains("api: the health check failed (exit 7, 3 in a row): connection refused"),
        "{text}"
    );
    assert!(
        text.contains("api: its last run was killed for its memory limit"),
        "{text}"
    );
    assert!(!text.contains("MEMORY"), "{text}");
    let wide = super::details::runtime_text(&runtime, &Style::new(true)).unwrap();
    for column in ["MEMORY", "4 MiB", "TASKS", "LAST EXIT", "out of memory"] {
        assert!(wide.contains(column), "{column} in\n{wide}");
    }
}

/// Only a completed Check has a verdict, and it is the recorded one: the
/// operation's result, not a count of runs.
#[test]
fn a_check_receipt_follows_its_recorded_outcome() {
    use vsdeploy_domain::{
        CheckId,
        check::{CheckRun, CheckRunOutcome},
        operation::CheckOutcome,
    };
    let check = CheckId::from_operation(fixed_id::<OperationId>(1));
    let run = |outcome| CheckRun {
        name: vsdeploy_domain::check::CheckName::new("api").unwrap(),
        service: LogicalName::new("api").unwrap(),
        command: vec!["check".to_owned()],
        outcome,
        duration_ms: 5,
        output: String::new(),
        output_cut: false,
    };
    let view = |passed: bool, runs: Vec<CheckRun>| {
        let declared = runs.iter().map(|run| run.name).collect();
        let mut view = succeeded(
            OperationKind::Check,
            OperationResult::Check(CheckOutcome { check, passed }),
        );
        view.detail = Some(Box::new(OperationDetail::Checked(
            vsdeploy_protocol::CheckView {
                check,
                plan: fixed_id::<PlanId>(8),
                passed,
                declared,
                runs,
                checked_at: Timestamp::from_unix_millis(1),
            },
        )));
        view
    };
    let style = Style::new(false);

    let passed = view(true, vec![run(CheckRunOutcome::Passed)]);
    assert!(operations::line(&passed, &style).ends_with(" passed · 1 check"));
    let none = view(true, Vec::new());
    assert!(operations::line(&none, &style).ends_with(" passed · no checks declared"));
    assert_eq!(operations::failed_check(&none), None);

    let failed = view(
        false,
        vec![run(CheckRunOutcome::Passed), run(CheckRunOutcome::TimedOut)],
    );
    let line = operations::line(&failed, &style);
    assert!(
        line.ends_with(" failed · api timed out after 1s · 2 of 2 checks ran"),
        "{line}"
    );
    let shown = answer(failed.clone());
    let (text, wide) = both(&super::Operation::new(&shown, true));
    for card in [&text, &wide] {
        assert!(card.contains("  state      check failed\n"), "{card}");
        assert!(!card.contains("passed"), "{card}");
    }

    // The detail is gone (or was not sent): the recorded outcome still says
    // it failed.
    let mut bare = failed;
    bare.detail = None;
    let line = operations::line(&bare, &style);
    assert!(line.starts_with("Check "), "{line}");
    assert!(line.ends_with(" failed · a check did not pass"), "{line}");
}

/// No completed Check: the recorded state and its reason, no verdict.
#[test]
fn a_check_that_did_not_complete_has_no_verdict() {
    let states = [
        OperationState::Failed {
            phase: None,
            error: vsdeploy_domain::Reason::new("cancelled").unwrap(),
            remedy: None,
            symptoms: Vec::new(),
        },
        OperationState::Interrupted { phase: None },
        OperationState::Unknown { phase: None },
    ];
    for state in states {
        let mut view = succeeded(OperationKind::Check, OperationResult::Done);
        view.state = state;
        assert_eq!(operations::check_findings(&view), None);
        let shown = answer(view);
        let (text, _) = both(&super::Operation::new(&shown, true));
        assert!(text.contains("  reason     "), "{text}");
        assert!(
            !text.contains("passed") && !text.contains("checks ran"),
            "{text}"
        );
    }
}

/// `vsd server upgrade` names the protocol of both builds and prints only
/// the commands still needed, then what is already in place.
#[test]
fn an_upgrade_prints_only_the_steps_still_needed() {
    let mut installed = vsdeploy_setup::Installation {
        version: "0.8.0".to_owned(),
        protocol: 31,
        uploaded: "/home/admin/.cache/vsdeploy/vsd-server-0.8.0".to_owned(),
        sha256: vsdeploy_domain::Digest::of(b"server"),
        installed_version: Some("0.8.0".to_owned()),
        installed_protocol: None,
        commands: vec!["sudo install -o root -g root -m 0755 'A' 'B'".to_owned()],
        in_place: vec![
            "the sudo rule lets admin run it as runtime".to_owned(),
            "example is ready for runtime".to_owned(),
        ],
    };
    let sha = installed.sha256;
    let (text, _) = both(&installed);
    assert_eq!(
        text,
        format!(
            "vsd-server 0.8.0 (protocol 31) uploaded to /home/admin/.cache/vsdeploy/vsd-server-0.8.0\n\
             \x20 sha256  {sha}\n\
             \x20 before  0.8.0 (protocol 30 or older)\n\
             \n\
             An administrator runs, in this order:\n\
             \n\
             \x20 sudo install -o root -g root -m 0755 'A' 'B'\n\
             \n\
             Already in place:\n\
             \n\
             \x20 the sudo rule lets admin run it as runtime\n\
             \x20 example is ready for runtime"
        )
    );
    installed.commands.clear();
    installed.in_place.insert(0, "B is this build".to_owned());
    let (text, _) = both(&installed);
    assert!(
        text.contains("\n\nNothing for an administrator to do: this build is installed.\n\nAlready in place:\n\n  B is this build\n"),
        "{text}"
    );
}
