//! What a Plan's view says about the version it replaces and about why each
//! service is touched.
use super::*;
use crate::{pipeline::PipelineError, queries::answer};
use vsdeploy_domain::RuleError;
use vsdeploy_domain::{RevisionNumber, operation::command::RevisionCopy};
use vsdeploy_protocol::{
    ManifestChange, OperationDetail, PlanShow, PlanView, QueryResult, Reasons,
};

fn name(text: &str) -> LogicalName {
    LogicalName::new(text).unwrap()
}

impl Deploying {
    /// Push the config with `content`, publishing `port` of the app.
    fn push_config(
        &mut self,
        installation: InstallationId,
        release: ReleaseId,
        port: &str,
        content: &[u8],
    ) -> RevisionId {
        let files = [("settings.json".parse().unwrap(), content.to_vec())].into();
        let bytes = ConfigSet::new(files).unwrap().encode().unwrap();
        let request = RevisionCreate {
            installation,
            release,
            configs: Payload::of(&bytes).unwrap(),
            input: SettingsChange::from_iter([super::port(port)]).into(),
            base: self.get(installation).newest_number(),
            allow_stale: true,
            allow_rolled_back: false,
        };
        output(&self.run(request, Some(&bytes)))
    }
    fn planned(
        &mut self,
        installation: InstallationId,
        revision: RevisionId,
        restart: BTreeSet<LogicalName>,
    ) -> PlanView {
        prepared(&self.prepare(installation, revision, restart));
        let OperationDetail::Prepared(plan) = self.detail() else {
            panic!("expected a Plan");
        };
        *plan
    }
}

#[test]
fn a_plan_is_compared_with_the_version_that_runs() {
    let mut deploying = Deploying::new();
    let first_release = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push_config(id, first_release, "8080", b"{}");
    let view = deploying.planned(id, first, none());
    assert_eq!((view.prepared_against, view.replaces), (None, None));
    assert_eq!(view.reasons[&name("app")].configs, BTreeSet::new());
    assert_eq!(view.reasons[&name("app")].waits_for, db());
    assert_eq!(view.volumes, [name("data")].into());
    deploying.deploy(id, first);

    // Another port, file and manifest; `db` is replaced because its image is
    // another one, and the app waits for it.
    let more = MANIFEST.replace("\"64m\" }\n\n[services.db]", "\"96m\" }\n\n[services.db]");
    assert_ne!(more, MANIFEST);
    let second_release = deploying.publish_of(&more);
    let second = deploying.push_config(id, second_release, "9090", b"{\"a\": 1}");
    *deploying.backend.dependency_image.borrow_mut() = b"db 2".to_vec();
    let view = deploying.planned(id, second, db());
    let configs: BTreeSet<_> = ["settings.json".parse().unwrap()].into();
    assert_eq!(
        view.reasons,
        [
            (
                name("app"),
                Reasons {
                    configs: configs.clone(),
                    manifest: true,
                    waits_for: db(),
                }
            ),
            (name("db"), Reasons::default()),
        ]
        .into()
    );
    let old = view.replaces.unwrap();
    assert_eq!(old.release, first_release);
    assert_eq!(old.revision_number, RevisionNumber::FIRST);
    assert_eq!(old.run_intent, RunIntent::Started);
    assert_eq!(old.published[0].binding.to_string(), "127.0.0.1:8080");
    assert_eq!(view.published[0].binding.to_string(), "127.0.0.1:9090");
    assert!(view.closed.is_empty());
    assert_eq!((&old.configs, &old.changed_configs), (&configs, &configs));

    // A copy names its source; after a stop the old version does not run.
    let _ = deploying.run(Stop { installation: id }, None);
    let copy = RevisionCopy {
        installation: id,
        from: first,
        newest: deploying.get(id).newest_number().unwrap(),
    };
    let copied: RevisionId = output(&deploying.run(copy, None));
    let view = deploying.planned(id, copied, db());
    assert_eq!(view.copied_from, Some(RevisionNumber::FIRST));
    let old = view.replaces.unwrap();
    assert_eq!(old.run_intent, RunIntent::Stopped);
    assert_eq!(old.release, view.release);
    assert!(old.changed_configs.is_empty());
}

/// What decides which program a service runs is told by name and value, the
/// backend's own settings as well, which the core does not read.
#[test]
fn a_plan_names_another_command_and_backend_setting() {
    let mut deploying = Deploying::new();
    let first = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, first, None);
    deploying.deploy(id, first);
    let more = MANIFEST.replace(
        "\n\n[services.db]",
        "\ncommand = [\"serve\", \"all of it\"]\n\n[services.db]",
    ) + "\n[deployments.podman-quadlet]\nschema = 2\n\
         [deployments.podman-quadlet.services.db.container]\nEntrypoint = \"/bin/db\"\n";
    let second = deploying.publish_of(&more);
    let second = deploying.push(id, second, None);
    let view = deploying.planned(id, second, db());
    let set = |service: &str, field: &str, after: &str| ManifestChange {
        service: name(service),
        field: field.to_owned(),
        before: None,
        after: Some(after.to_owned()),
    };
    assert_eq!(
        view.manifest_changes,
        [
            set("app", "command", r#"["serve", "all of it"]"#),
            set("db", "container.Entrypoint", "/bin/db"),
        ]
    );
    assert!(view.reasons.values().all(|reasons| reasons.manifest));
}

/// A value too long for a message is cut and says so.
#[test]
fn a_long_command_is_cut_in_the_view_of_a_plan() {
    let mut deploying = Deploying::new();
    let first = deploying.publish();
    let id = deploying.installation("main");
    let first = deploying.push(id, first, None);
    deploying.deploy(id, first);
    let long = "é".repeat(5000);
    let more = MANIFEST.replace(
        "\n\n[services.db]",
        &format!("\ncommand = [\"{long}\"]\n\n[services.db]"),
    );
    let second = deploying.publish_of(&more);
    let second = deploying.push(id, second, None);
    let view = deploying.planned(id, second, db());
    let after = view.manifest_changes[0].after.as_ref().unwrap();
    assert!(after.len() < 1100, "{} bytes", after.len());
    assert!(after.ends_with("é… (10004 bytes)"), "{after}");
}

/// A Promote on its own shows what the Prepare answered, and only for the
/// Plan it can run: another one was compared with what ran before.
#[test]
fn only_the_prepared_plan_is_shown() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let revision = deploying.push_config(id, release, "8080", b"{}");
    let view = deploying.planned(id, revision, none());
    assert_eq!(view.created, [name("data")]);
    let shown = |deploying: &Deploying, plan| {
        let show = PlanShow {
            installation: id,
            plan,
        };
        answer(&deploying.fixture.store, Some(PROJECT), &show.into(), None)
    };
    let answered = shown(&deploying, view.plan).unwrap();
    assert_eq!(answered.result, QueryResult::Plan(Box::new(view.clone())));
    let refused = |deploying: &Deploying| {
        let error = shown(deploying, view.plan).unwrap_err();
        assert!(
            matches!(error, PipelineError::Rule(RuleError::NotPrepared(plan)) if plan == view.plan),
            "{error}"
        );
    };
    let second = deploying.planned(id, revision, none());
    refused(&deploying);
    shown(&deploying, second.plan).unwrap();
}

/// A port the Release declares and the Installation does not publish is
/// named, so that a first deploy does not hide it.
#[test]
fn a_plan_names_the_ports_that_stay_closed() {
    let mut deploying = Deploying::new();
    let release = deploying.publish();
    let id = deploying.installation("main");
    let revision = deploying.push(id, release, None);
    let view = deploying.planned(id, revision, none());
    assert_eq!(view.published, []);
    assert_eq!(view.closed, [(name("app"), [name("http")].into())].into());
}
