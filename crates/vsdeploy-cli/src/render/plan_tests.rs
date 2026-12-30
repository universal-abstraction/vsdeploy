//! The table before a Promote in the cases a person meets, as they see it.
use super::*;
use crate::render::fixed_id;
use vsdeploy_domain::{
    PlanId, ReleaseId, ReleaseSequence, RevisionId, RevisionNumber, Timestamp, Version,
    attachment::{Attachment, NetworkChange, changes as network_changes},
    plan::PublishedPort,
};
use vsdeploy_protocol::{ManifestChange, Reasons};

const WIDE: Canvas = Canvas {
    columns: Some(100),
    color: false,
};

fn names<T: std::str::FromStr<Err: std::fmt::Debug> + Ord>(all: &[&str]) -> BTreeSet<T> {
    all.iter().map(|name| name.parse().unwrap()).collect()
}

fn port(service: &str, binding: &str) -> PublishedPort {
    PublishedPort {
        service: service.parse().unwrap(),
        port: "http".parse().unwrap(),
        container_port: 8080,
        binding: binding.parse().unwrap(),
    }
}

fn attachment(service: &str, network: &str, aliases: &[&str]) -> Attachment {
    Attachment {
        service: service.parse().unwrap(),
        network: fixed_id(80),
        name: network.parse().unwrap(),
        aliases: names(aliases),
    }
}

const KEPT: (Action, Cause) = (Action::Keep, Cause::Difference(Difference::Unchanged));
const NEW: (Action, Cause) = (Action::Start, Cause::Difference(Difference::New));
const DROPPED: (Action, Cause) = (Action::Stop, Cause::Difference(Difference::Dropped));
const WAITS: (Action, Cause) = (Action::Restart, Cause::Dependency);

/// A replaced service with the parts of its digest that changed.
fn replaced(image: bool, configuration: bool, definition: bool) -> (Action, Cause) {
    let difference = Difference::Changed {
        image,
        configuration,
        definition,
    };
    (Action::Replace, Cause::Difference(difference))
}

fn effects(plan: &mut PlanView, services: &[(&str, (Action, Cause))]) {
    for (name, (action, cause)) in services {
        let effect = ServiceEffect {
            action: *action,
            cause: *cause,
        };
        plan.effects.insert(name.parse().unwrap(), effect);
    }
}

fn reason(plan: &mut PlanView, service: &str, reasons: Reasons) {
    plan.reasons.insert(service.parse().unwrap(), reasons);
}

fn waits_for(services: &[&str]) -> Reasons {
    Reasons {
        waits_for: names(services),
        ..Reasons::default()
    }
}

/// Revision #6 with Release 2, over nothing.
fn first_plan() -> PlanView {
    PlanView {
        plan: fixed_id::<PlanId>(6),
        revision: fixed_id::<RevisionId>(7),
        revision_number: RevisionNumber::new(6),
        copied_from: None,
        release: fixed_id::<ReleaseId>(2),
        release_sequence: ReleaseSequence::new(2),
        release_version: Version::new("1.3.0").unwrap(),
        source: vsdeploy_domain::release::SourceProvenance::Directory,
        baseline: None,
        other_code: None,
        configs: names(&["app.env", "db-password"]),
        volumes: names(&["data"]),
        prepared_against: None,
        replaces: None,
        effects: BTreeMap::new(),
        reasons: BTreeMap::new(),
        published: vec![port("app", "127.0.0.1:3457")],
        closed: BTreeMap::new(),
        networks: Vec::new(),
        manifest_changes: Vec::new(),
        network_changes: Vec::new(),
        neighbours: BTreeMap::new(),
        restart: BTreeSet::new(),
        created: Vec::new(),
        displaced: None,
        rolled_back: false,
        created_at: Timestamp::from_unix_millis(0),
    }
}

/// The same as Revision #7, over a running #6 that is equal to it.
fn next_plan() -> PlanView {
    let first = first_plan();
    PlanView {
        revision_number: RevisionNumber::new(7),
        prepared_against: Some(fixed_id::<PlanId>(5)),
        replaces: Some(ReplacedPlan {
            revision_number: first.revision_number,
            release: first.release,
            release_sequence: first.release_sequence,
            release_version: first.release_version.clone(),
            source: vsdeploy_domain::release::SourceProvenance::Directory,
            run_intent: RunIntent::Started,
            came_up: true,
            published: first.published.clone(),
            networks: Vec::new(),
            configs: first.configs.clone(),
            changed_configs: BTreeSet::new(),
        }),
        ..first
    }
}

fn old(plan: &mut PlanView) -> &mut ReplacedPlan {
    plan.replaces.as_mut().unwrap()
}

/// The networks of the running version and of the new one.
fn joins(plan: &mut PlanView, before: Vec<Attachment>, after: Vec<Attachment>) {
    plan.network_changes = network_changes(&before, &after);
    old(plan).networks = before;
    plan.networks = after;
}

fn drawn_on(command: &str, plan: &PlanView, canvas: Canvas) -> String {
    let on = InstallationOn {
        target: "box/main".parse().unwrap(),
        project: None,
        name: "web".parse().unwrap(),
    };
    table((command, &on), plan, Known::default(), canvas)
}

fn deploy(plan: &PlanView) -> String {
    drawn_on("Deploy", plan, WIDE)
}

#[test]
fn a_moved_port_replaces_its_service_and_keeps_the_database() {
    let mut plan = next_plan();
    plan.published = vec![port("app", "127.0.0.1:3458")];
    effects(
        &mut plan,
        &[("app", replaced(false, false, true)), ("db", KEPT)],
    );
    assert_eq!(
        deploy(&plan),
        "\
Deploy of web on box/main: Revision #6 → #7
  CHANGES        NOW             AFTER
  Release        2 (1.3.0)       2 (1.3.0), same code
  Port app.http  127.0.0.1:3457  127.0.0.1:3458

  SERVICE        ACTION          WHY
  app            replaces        port http

  Down during the switch: app
  Keeps running: db"
    );
}

/// Everything at once: what is dangerous is marked, and a service with
/// `on_change = "confirm"` says that its restart was allowed.
#[test]
fn a_new_release_says_what_stops_why_and_what_is_easy_to_regret() {
    let mut plan = next_plan();
    plan.release = fixed_id(3);
    plan.release_sequence = ReleaseSequence::new(3);
    plan.release_version = Version::new("1.4.0").unwrap();
    plan.published = vec![port("app", "0.0.0.0:3457")];
    plan.restart = names(&["db"]);
    old(&mut plan).changed_configs = names(&["app.env"]);
    let services = [
        ("app", replaced(true, true, true)),
        ("db", replaced(true, false, false)),
        ("worker", WAITS),
        ("legacy", DROPPED),
        ("mail", NEW),
    ];
    effects(&mut plan, &services);
    let configs = Reasons {
        configs: names(&["app.env"]),
        ..Reasons::default()
    };
    reason(&mut plan, "app", configs);
    reason(&mut plan, "worker", waits_for(&["app"]));
    assert_eq!(
        deploy(&plan),
        "\
Deploy of web on box/main: Revision #6 → #7
  CHANGES        NOW             AFTER
  Release        2 (1.3.0)       3 (1.4.0)
  Port app.http  127.0.0.1:3457  0.0.0.0:3457
  app.env        as in #6        changed

  SERVICE        ACTION          WHY
  app            replaces        image, app.env, port http
  db             replaces        image (allowed by --restart)
  worker         restarts        needs app
  mail           starts          new
  legacy         stops           not in Release 3

  ! Port app.http will be open to other hosts: 0.0.0.0:3457
  ! Stops for good: legacy
  Down during the switch: app, db, worker"
    );
}

/// The copy of an earlier Revision has its files, and the table says when
/// its code is the one that runs already.
#[test]
fn a_rollback_says_what_comes_back_and_that_the_code_does_not_change() {
    let mut plan = next_plan();
    plan.copied_from = Some(RevisionNumber::new(5));
    plan.published = vec![port("app", "127.0.0.1:3456")];
    plan.configs = names(&["app.env", "legacy.env"]);
    old(&mut plan).changed_configs = names(&["app.env"]);
    effects(&mut plan, &[("app", replaced(false, true, true))]);
    let configs = Reasons {
        configs: names(&["app.env", "legacy.env"]),
        ..Reasons::default()
    };
    reason(&mut plan, "app", configs);
    assert_eq!(
        drawn_on("Rollback", &plan, WIDE),
        "\
Rollback of web on box/main: Revision #6 → #7 (copy of #5)
  CHANGES        NOW             AFTER
  Release        2 (1.3.0)       2 (1.3.0), same code
  Port app.http  127.0.0.1:3457  127.0.0.1:3456
  app.env        as in #6        as in #5
  db-password    as in #6        none
  legacy.env     none            as in #5

  SERVICE        ACTION          WHY
  app            replaces        app.env, legacy.env, port http

  ! Files go back (app.env): a password or key changed in them since is the old one again; volumes
    do not, so one changed in a database since stays changed
  Down during the switch: app"
    );
}

#[test]
fn an_older_release_leaves_the_data_where_it_is() {
    let warning = "! An older Release, but volumes keep the data they have now: data";
    let mut plan = next_plan();
    plan.release = fixed_id(1);
    plan.release_sequence = ReleaseSequence::new(1);
    assert!(deploy(&plan).contains(warning), "{}", deploy(&plan));
    plan.volumes.clear();
    assert!(!deploy(&plan).contains("older"));
}

/// A rollback that brings no other code says which one would.
#[test]
fn a_rollback_to_the_same_code_names_the_code_before_it() {
    let mut plan = next_plan();
    plan.copied_from = Some(RevisionNumber::new(5));
    assert!(!drawn_on("Rollback", &plan, WIDE).contains("Same code"));
    plan.other_code = Some(RevisionNumber::new(3));
    let shown = drawn_on("Rollback", &plan, WIDE);
    let line = "Same code as now. For the code before it: vsd rollback 3 -t box/main -i web";
    assert!(shown.contains(line), "{shown}");
}

/// The code of the directory is named beside what runs, and a table without
/// another Release has no such row.
#[test]
fn the_code_of_the_directory_is_named() {
    let on = InstallationOn {
        target: "box/main".parse().unwrap(),
        project: None,
        name: "web".parse().unwrap(),
    };
    let known = Known {
        down: None,
        earlier: false,
        code: Some("main 3f2a1bc4, 2 files not committed"),
        unedited: None,
    };
    let mut plan = next_plan();
    let shown = |plan: &PlanView| table(("Deploy", &on), plan, known, WIDE);
    assert!(!shown(&plan).contains("3f2a1bc4"));
    plan.release = fixed_id::<ReleaseId>(99);
    let row = shown(&plan);
    let row = row.lines().find(|line| line.contains("Code")).unwrap();
    assert!(
        row.contains("main 3f2a1bc4, 2 files not committed"),
        "{row}"
    );
    plan.rolled_back = true;
    let line = "! A rollback went back from this code";
    assert!(shown(&plan).contains(line));
}

/// Every way to see that a Release is older, and none for a rollback, which
/// says so in its title.
#[test]
fn older_code_over_newer_is_said() {
    let shown = |plan: &PlanView, earlier| {
        let on = InstallationOn {
            target: "box/main".parse().unwrap(),
            project: None,
            name: "web".parse().unwrap(),
        };
        let known = Known {
            earlier,
            ..Known::default()
        };
        table(("Deploy", &on), plan, known, WIDE)
    };
    let mut plan = next_plan();
    assert!(!shown(&plan, false).contains("Older code"));
    let line = "! Older code replaces newer: 2 (1.3.0) → 2 (1.3.0), its commit came before";
    assert!(shown(&plan, true).contains(line));
    plan.release_sequence = ReleaseSequence::new(3);
    plan.release_version = Version::new("1.2.9").unwrap();
    let line = "! Older code replaces newer: 2 (1.3.0) → 3 (1.2.9), by its version";
    assert!(shown(&plan, false).contains(line));
    plan.release_sequence = ReleaseSequence::new(1);
    let line = "! Older code replaces newer: 2 (1.3.0) → 1 (1.2.9), published before it";
    assert!(shown(&plan, true).contains(line));
    plan.copied_from = Some(RevisionNumber::new(5));
    assert!(!shown(&plan, true).contains("Older code"));
}

#[test]
fn a_first_start_has_nothing_to_compare_with() {
    let mut plan = first_plan();
    plan.closed = [("app".parse().unwrap(), names(&["metrics"]))].into();
    plan.networks = vec![attachment("app", "edge", &["shop"])];
    plan.network_changes = network_changes(&[], &plan.networks);
    effects(&mut plan, &[("app", NEW), ("db", NEW)]);
    assert_eq!(
        deploy(&plan),
        "\
Deploy of web on box/main: first start, Revision #6
  STARTS WITH
  Release             2 (1.3.0)
  Port app.http       127.0.0.1:3457
  Port app.metrics    closed
  Network edge (app)  joined as shop
  Files               app.env, db-password

  SERVICE             ACTION  WHY
  app                 starts  first start
  db                  starts  first start"
    );
}

/// A Plan keeps what did not change; that it runs is another question, and
/// people read this table when the site is down.
#[test]
fn a_service_that_is_down_is_not_said_to_keep_running() {
    let mut plan = next_plan();
    effects(&mut plan, &[("app", KEPT), ("db", KEPT)]);
    let on = InstallationOn {
        target: "box/main".parse().unwrap(),
        project: None,
        name: "web".parse().unwrap(),
    };
    let down = names(&["app"]);
    let known = Known {
        down: Some(&down),
        ..Known::default()
    };
    let shown = table(("Deploy", &on), &plan, known, WIDE);
    assert!(
        shown.ends_with("\n\n  Not running now, and this starts it: app\n  Keeps running: db"),
        "{shown}"
    );
}

#[test]
fn nothing_to_change_is_said_in_words() {
    let mut plan = next_plan();
    effects(&mut plan, &[("app", KEPT), ("db", KEPT)]);
    assert_eq!(
        deploy(&plan),
        "\
Deploy of web on box/main: Revision #6 → #7
  The Release, ports, networks and configuration files are the same

  Nothing goes down
  Keeps running: app, db"
    );
    // The Revision that runs, deployed once more.
    old(&mut plan).revision_number = RevisionNumber::new(7);
    assert!(deploy(&plan).contains(": Revision #7 again\n"));
}

/// After `vsd stop` a Promote starts every service, also one that did not
/// change: nothing "keeps running", and nothing goes down.
#[test]
fn a_stopped_installation_starts() {
    let mut plan = next_plan();
    old(&mut plan).run_intent = RunIntent::Stopped;
    plan.published = Vec::new();
    effects(&mut plan, &[("worker", WAITS)]);
    effects(
        &mut plan,
        &[("app", replaced(false, false, true)), ("db", KEPT)],
    );
    assert_eq!(
        deploy(&plan),
        "\
Deploy of web on box/main: Revision #6 → #7
  CHANGES        NOW (STOPPED)   AFTER
  Release        2 (1.3.0)       2 (1.3.0), same code
  Port app.http  127.0.0.1:3457  closed

  SERVICE        ACTION          WHY
  app            starts          port http
  db             starts          stopped now
  worker         starts          stopped now

  web is stopped now, and this starts it"
    );
}

#[test]
fn services_join_leave_and_change_their_names_on_networks() {
    let mut plan = next_plan();
    let before = vec![
        attachment("api", "edge", &["api"]),
        attachment("cart", "edge", &["cart"]),
    ];
    let after = vec![
        attachment("cart", "edge", &[]),
        attachment("app", "edge", &["shop"]),
    ];
    joins(&mut plan, before, after);
    let member = NetworkMember {
        project: "tunnel".parse().unwrap(),
        installation: fixed_id(31),
        installation_name: "main".parse().unwrap(),
        service: "cloudflared".parse().unwrap(),
        aliases: BTreeSet::new(),
        prepared: false,
    };
    plan.neighbours = [("edge".parse().unwrap(), vec![member; 8])].into();
    effects(&mut plan, &[("app", replaced(false, false, true))]);
    let shown = deploy(&plan);
    for line in [
        "  Network edge (api)   joined as api   not joined\n",
        "  Network edge (cart)  joined as cart  joined\n",
        "  Network edge (app)   not joined      joined as shop\n",
        "  app                  replaces        network edge\n",
    ] {
        assert!(shown.contains(line), "{line}{shown}");
    }
    assert!(shown.contains("  On edge already: cloudflared of tunnel/main, "));
    assert!(shown.contains(" and 2 more\n"), "{shown}");
}

/// Why a service changes, when no port, network or file of it did.
#[test]
fn a_changed_definition_names_the_manifest_or_vsd() {
    let mut plan = next_plan();
    effects(&mut plan, &[("app", replaced(false, false, true))]);
    assert!(deploy(&plan).contains("  app      replaces  how vsd runs it\n"));
    let manifest = Reasons {
        manifest: true,
        ..Reasons::default()
    };
    reason(&mut plan, "app", manifest);
    assert!(deploy(&plan).contains("  app      replaces  project.toml\n"));
}

/// What decides which program runs is never only "project.toml".
#[test]
fn another_command_or_container_setting_is_shown_before_and_after() {
    let mut plan = next_plan();
    let change = |field: &str, before: Option<&str>, after: Option<&str>| ManifestChange {
        service: "app".parse().unwrap(),
        field: field.to_owned(),
        before: before.map(str::to_owned),
        after: after.map(str::to_owned),
    };
    plan.manifest_changes = vec![
        change("command", Some(r#"["serve"]"#), Some(r#"["work"]"#)),
        change("container.Entrypoint", None, Some("/bin/sh")),
        change("container.ShmSize", Some("64m"), None),
    ];
    let shown = deploy(&plan);
    for line in [
        "  Command (app)               [\"serve\"]  [\"work\"]\n",
        "  container.Entrypoint (app)  not set    /bin/sh\n",
        "  container.ShmSize (app)     64m        not set",
    ] {
        assert!(shown.contains(line), "{line}{shown}");
    }
}

/// Every affected service has its line; the many others are a number.
#[test]
fn a_large_project_counts_what_keeps_running() {
    let mut plan = next_plan();
    effects(
        &mut plan,
        &[("api", replaced(true, false, false)), ("worker", WAITS)],
    );
    reason(&mut plan, "worker", waits_for(&["api"]));
    for number in 0..14 {
        effects(&mut plan, &[(&format!("quiet-{number}"), KEPT)]);
    }
    let shown = deploy(&plan);
    assert!(
        shown.contains("  worker   restarts  needs api\n"),
        "{shown}"
    );
    assert!(shown.ends_with("  Down during the switch: api, worker\n  Keeps running: 14 services"));
    assert!(!shown.contains("quiet"));
}

fn busy() -> PlanView {
    let mut plan = next_plan();
    plan.published = vec![port("app", "0.0.0.0:3458")];
    old(&mut plan).changed_configs = names(&["app.env", "db-password"]);
    effects(
        &mut plan,
        &[("app", replaced(true, true, true)), ("worker", WAITS)],
    );
    let configs = Reasons {
        configs: names(&["app.env", "db-password"]),
        ..Reasons::default()
    };
    reason(&mut plan, "app", configs);
    reason(&mut plan, "worker", waits_for(&["app"]));
    plan
}

/// The last column breaks into lines first; a terminal too narrow for the
/// columns gets every row as a few short lines.
#[test]
fn a_narrow_terminal_breaks_no_column() {
    let on = |columns| {
        let canvas = Canvas {
            columns: Some(columns),
            color: false,
        };
        drawn_on("Deploy", &busy(), canvas)
    };
    let narrow = on(58);
    assert!(
        narrow.contains(
            "  app            replaces        image, app.env,\n                                 \
             db-password, port http\n"
        ),
        "{narrow}"
    );
    let stacked = on(40);
    assert!(
        stacked.contains("  Port app.http\n    now: 127.0.0.1:3457\n    after: 0.0.0.0:3458\n"),
        "{stacked}"
    );
    assert!(
        stacked.contains(
            "  app\n    action: replaces\n    why: image, app.env, db-password,\n      port http\n"
        ),
        "{stacked}"
    );
    for (columns, shown) in [(58, narrow), (40, stacked)] {
        assert!(
            shown.lines().all(|line| line.chars().count() < columns),
            "{shown}"
        );
    }
}

/// Color only marks lines; without a terminal the text is the same.
#[test]
fn color_adds_nothing_to_the_text() {
    let canvas = |color| Canvas {
        columns: None,
        color,
    };
    let bare = drawn_on("Deploy", &busy(), canvas(false));
    let colored = drawn_on("Deploy", &busy(), canvas(true));
    assert!(!bare.contains('\x1b'));
    assert!(colored.contains("\x1b[1;33m  ! Port app.http will be open"));
    let stripped = ["\x1b[1;33m", "\x1b[1m", "\x1b[0m"]
        .iter()
        .fold(colored, |text, code| text.replace(code, ""));
    assert_eq!(stripped, bare);
}

#[test]
fn a_network_change_is_a_change() {
    let mut plan = next_plan();
    let left = NetworkChange {
        service: "app".parse().unwrap(),
        network: "edge".parse().unwrap(),
        kind: NetworkChangeKind::Leaves {
            aliases: BTreeSet::new(),
        },
    };
    plan.network_changes = vec![left];
    assert!(deploy(&plan).contains("  Network edge (app)  joined     not joined\n"));
}

/// What is made over a version that did not start says so: it is no version a
/// person has seen working.
#[test]
fn a_base_that_did_not_start_is_named() {
    let mut plan = next_plan();
    old(&mut plan).came_up = false;
    let text = drawn_on("Deploy", &plan, WIDE);
    let said = "! Revision #6, which is installed, did not start: this is made over it";
    assert!(text.contains(said), "{text}");
}
