//! The page of one Installation: how it is, and only what there is to know or
//! to do.
use super::*;
use crate::render::{fixed_id, tests::staging};
use vsdeploy_domain::{
    OperationId, ReleaseId, ReleaseSequence, RevisionNumber, Timestamp, Version,
    operation::PromotePhase,
    status::LastExit,
    symptom::{Symptom, Trouble},
};
use vsdeploy_protocol::selector::ReleaseLabel;
use vsdeploy_workspace::status::{Compared, ReleaseAnswer};

const MINUTE: u64 = 60_000;

fn on() -> InstallationOn {
    InstallationOn {
        target: "box/main".parse().unwrap(),
        project: Some("shop".to_owned()),
        name: "staging".parse().unwrap(),
    }
}

/// Release 5 runs, and nothing waits.
fn running() -> Status {
    let mut installation = staging();
    installation.summary.since = Some(Timestamp::from_unix_millis(0));
    let release = installation.summary.active.as_ref().unwrap().release;
    Status {
        target: on().target,
        installation: None,
        server: Some(ServerSide {
            version: Version::new(env!("CARGO_PKG_VERSION")).unwrap(),
            installation,
            prepared: None,
            newest_revision: None,
            newest_release: Some(ReleaseAnswer {
                id: release,
                label: ReleaseLabel {
                    sequence: ReleaseSequence::new(5),
                    version: Version::new("1.0.1").unwrap(),
                },
            }),
        }),
        server_error: None,
        copy: Some(CopySide::Present(CopyAnswer {
            files: vec!["app.env".parse().unwrap()],
            compared: Some(Compared::default()),
        })),
        place: on().to_string(),
        on: Some(on()),
        own: true,
        detailed: false,
    }
}

fn shown(status: &Status) -> String {
    let style = Style::new(false).at(Timestamp::from_unix_millis(5 * MINUTE));
    status.text(&style).unwrap()
}

#[test]
fn a_running_installation_takes_a_few_lines() {
    let mut status = running();
    assert_eq!(
        shown(&status),
        "\
box/main/shop/staging  running
  version      Release 5 (1.0.1) · Revision #3, started 5 minutes ago
  local files  no edits"
    );
    let server = status.server.as_mut().unwrap();
    server.version = Version::new("0.9.0").unwrap();
    server.newest_release = Some(ReleaseAnswer {
        id: fixed_id::<ReleaseId>(40),
        label: ReleaseLabel {
            sequence: ReleaseSequence::new(6),
            version: Version::new("1.1.0").unwrap(),
        },
    });
    let text = shown(&status);
    assert!(
        text.contains("\n  not deployed  Release 6 (1.1.0)\n"),
        "{text}"
    );
    assert!(
        text.contains("\n  server        vsd-server 0.9.0, and this vsd is "),
        "{text}"
    );
    assert!(text.contains(": vsd server upgrade box\n"), "{text}");
}

/// The version that waits says since when, what its Check found, and both ways
/// on.
#[test]
fn a_prepared_version_says_its_age_and_its_check() {
    let mut status = running();
    let detail = &mut status.server.as_mut().unwrap().installation;
    detail.waiting = Some(WaitingView {
        revision: fixed_id(41),
        revision_number: RevisionNumber::new(4),
        plan: fixed_id(42),
        release: fixed_id(43),
        release_sequence: ReleaseSequence::new(6),
        release_version: Version::new("1.1.0").unwrap(),
        prepared_at: Timestamp::from_unix_millis(2 * MINUTE),
        checked: Some(true),
        unswitched: true,
        restart: std::collections::BTreeSet::new(),
        baseline: None,
    });
    let wanted = "
  prepared      Release 6 (1.1.0) · Revision #4, prepared 3 minutes ago, its check passed
  switch to it  vsd promote -i box/main/shop/staging
  drop it       vsd prepare --drop -i box/main/shop/staging\n";
    let text = shown(&status);
    assert!(text.contains(wanted), "{text}");
    let detail = &mut status.server.as_mut().unwrap().installation;
    detail.waiting.as_mut().unwrap().checked = Some(false);
    let text = shown(&status);
    assert!(text.contains("3 minutes ago, its check failed\n"), "{text}");
    let check = "vsd check -i box/main/shop/staging, then vsd promote -i box/main/shop/staging";
    assert!(text.contains(check), "{text}");
    // A Promote names what the Prepare was allowed, and older code.
    let detail = &mut status.server.as_mut().unwrap().installation;
    let waits = detail.waiting.as_mut().unwrap();
    waits.restart = ["db".parse().unwrap()].into();
    waits.baseline = Some(ReleaseSequence::new(7));
    let text = shown(&status);
    let promote = "vsd promote -i box/main/shop/staging --allow-downgrade --restart db\n";
    assert!(text.contains(promote), "{text}");
}

#[test]
fn an_application_that_keeps_failing_says_why_and_the_way_back() {
    let mut status = running();
    let installation = &mut status.server.as_mut().unwrap().installation;
    let api = "api".parse().unwrap();
    let printed = [
        "listening on 8080",
        "ModuleNotFoundError: No module named 'nosuch'",
    ];
    installation.summary.attention = Some(
        Attention::new(
            fixed_id::<OperationId>(19),
            PromotePhase::StartingApplication.into(),
            "api did not start".parse().unwrap(),
        )
        .with_symptoms(vec![
            Symptom::new(api, Trouble::DidNotStart).output(&printed.map(str::to_owned)),
        ]),
    );
    installation.fallback = Some(RevisionNumber::new(2));
    let Some(RuntimeView::Observed {
        services,
        autostart,
        ..
    }) = &mut installation.runtime
    else {
        panic!("not observed");
    };
    *autostart = false;
    let api = services.values_mut().next().unwrap();
    api.state = RunState::Starting;
    api.facts.restarts = Some(2);
    api.facts.last_exit = Some(LastExit::Exited { code: 1 });
    assert_eq!(
        shown(&status),
        "\
box/main/shop/staging  not ready: api keeps failing
  version      Release 5 (1.0.1) · Revision #3
  api          exited with 1, restarted 2 times
               listening on 8080
               ModuleNotFoundError: No module named 'nosuch'
  go back      vsd rollback -i box/main/shop/staging
  reboot       nothing starts after a reboot until `vsd start -i box/main/shop/staging`
  local files  no edits"
    );
}

/// Files that wait here are named with the command for each kind.
#[test]
fn edited_files_are_named_with_the_way_on() {
    let mut status = running();
    let Some(CopySide::Present(copy)) = &mut status.copy else {
        panic!("no files here");
    };
    copy.compared = Some(Compared {
        edited: vec!["app.env".parse().unwrap()],
        conflicts: vec!["proxy.conf".parse().unwrap(), "tls.pem".parse().unwrap()],
        behind: vec!["behind.env".parse().unwrap()],
    });
    let text = shown(&status);
    let wanted = "
  local files        app.env, edited and not installed
  send them          vsd config apply -i box/main/shop/staging
  local files        proxy.conf, tls.pem, edited here and changed on the server since
  take the server's  vsd config pull proxy.conf -i box/main/shop/staging
                     vsd config pull tls.pem -i box/main/shop/staging";
    assert!(text.ends_with(wanted), "{text}");

    // `config apply` needs an installed version.
    let installation = &mut status.server.as_mut().unwrap().installation;
    installation.summary.active = None;
    let text = shown(&status);
    let deploy = "vsd deploy -i box/main/shop/staging";
    assert!(
        text.contains(&format!("send them          {deploy}")),
        "{text}"
    );
}

/// The deploy recorded why the health check failed; it is told while the backend
/// does not tell it.
#[test]
fn the_recorded_health_check_stands_in_for_an_unread_one() {
    use vsdeploy_domain::status::HealthCheck;
    let mut status = running();
    let installation = &mut status.server.as_mut().unwrap().installation;
    let check = HealthCheck {
        at: Timestamp::from_unix_millis(0),
        exit_code: 1,
        output: "connection refused".to_owned(),
    };
    let api = Symptom::new("api".parse().unwrap(), Trouble::DidNotBecomeHealthy);
    installation.summary.attention = Some(
        Attention::new(
            fixed_id::<OperationId>(19),
            PromotePhase::StartingApplication.into(),
            "api did not become healthy".parse().unwrap(),
        )
        .with_symptoms(vec![api.check(Some(check))]),
    );
    if let Some(RuntimeView::Observed { services, .. }) = &mut installation.runtime {
        services.values_mut().next().unwrap().state = RunState::Failed;
    }
    let text = shown(&status);
    assert!(
        text.contains("health check exited with 1: connection refused\n"),
        "{text}"
    );
}

#[test]
fn a_stopped_application_that_should_run_names_the_command() {
    let mut status = running();
    let installation = &mut status.server.as_mut().unwrap().installation;
    if let Some(RuntimeView::Observed { services, .. }) = &mut installation.runtime {
        services.values_mut().next().unwrap().state = RunState::Stopped;
    }
    let text = shown(&status);
    assert!(
        text.starts_with("box/main/shop/staging  stopped: should run\n")
            && text.contains("\n  start it     vsd start -i box/main/shop/staging\n"),
        "{text}"
    );
    // After `vsd stop` nothing is wrong.
    status
        .server
        .as_mut()
        .unwrap()
        .installation
        .summary
        .run_intent = RunIntent::Stopped;
    let text = shown(&status);
    assert!(
        text.starts_with(
            "box/main/shop/staging  stopped\n  version      Release 5 (1.0.1) · Revision #3, stopped "
        ) && !text.contains("vsd start"),
        "{text}"
    );
}
