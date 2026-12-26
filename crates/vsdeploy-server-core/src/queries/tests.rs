use super::*;
use crate::store::{
    operations as journal, projects,
    testing::{Fixture, PROJECT, publish, registration, release},
};
use vsdeploy_domain::{LogicalName, ReleaseSequence, manifest::OnChange};
use vsdeploy_protocol::{ErrorCode, PageLimit};

fn seeded(count: u64) -> (Fixture, Vec<ReleaseId>) {
    let mut fixture = Fixture::new();
    let info = fixture.info();
    let mut ids = Vec::new();
    for sequence in 1..=count {
        let operation = publish(&info);
        let release = release(sequence, &operation);
        let mut tx = fixture.store.write().unwrap();
        journal::insert(&mut tx, &operation).unwrap();
        if sequence == 1 {
            projects::insert(&mut tx, &registration()).unwrap();
        }
        crate::store::testing::insert_release(&mut tx, &release).unwrap();
        tx.commit().unwrap();
        ids.push(release.id());
    }
    (fixture, ids)
}

fn list(store: &Store, before: Option<u64>, limit: u16) -> ReleasePage {
    let query = ReleaseList {
        limit: PageLimit::new(limit).unwrap(),
        before: before.map(ReleaseSequence::new),
    };
    let QueryResult::Releases(page) = answer(store, Some(PROJECT), &query.into(), None)
        .unwrap()
        .result
    else {
        panic!("a Release list answers with a page");
    };
    page
}

#[test]
fn releases_are_listed_newest_first_in_pages() {
    let (fixture, ids) = seeded(3);
    let first = list(&fixture.store, None, 2);
    let listed: Vec<_> = first.releases.iter().map(|summary| summary.id).collect();
    assert_eq!(listed, [ids[2], ids[1]]);
    assert_eq!(first.next, Some(ReleaseSequence::new(2)));
    let rest = list(&fixture.store, Some(2), 2);
    assert_eq!(rest.releases.len(), 1);
    assert_eq!(rest.releases[0].id, ids[0]);
    assert_eq!(rest.next, None);
    assert_eq!(first.releases[0].version.as_str(), "1.0.0");
    let left = &first.releases[0].used_by;
    assert!(left.is_empty(), "{left:?}");
    assert_eq!(first.releases[0].last_started_at, None);
    let other = answer(
        &fixture.store,
        Some(ProjectId::generate()),
        &ReleaseList {
            limit: PageLimit::new(10).unwrap(),
            before: None,
        }
        .into(),
        None,
    )
    .unwrap()
    .result;
    assert!(matches!(other, QueryResult::Releases(page) if page.releases.is_empty()));
}

#[test]
fn a_release_is_shown_with_what_it_declares() {
    let (fixture, ids) = seeded(1);
    let query = ReleaseShow { release: ids[0] };
    let QueryResult::Release(detail) = answer(&fixture.store, Some(PROJECT), &query.into(), None)
        .unwrap()
        .result
    else {
        panic!("a Release show answers with a detail");
    };
    let app = LogicalName::new("app").unwrap();
    assert_eq!(detail.summary.id, ids[0]);
    assert!(detail.artifacts.contains_key(&app));
    assert_eq!(detail.services[&app], OnChange::Restart);
    let left = &detail.summary.used_by;
    assert!(left.is_empty(), "{left:?}");

    let error = answer(
        &fixture.store,
        Some(ProjectId::generate()),
        &query.into(),
        None,
    )
    .unwrap_err();
    assert_eq!(error.code(), ErrorCode::ProjectMismatch);
    let unknown = ReleaseShow {
        release: ReleaseId::generate(),
    };
    let error = answer(&fixture.store, Some(PROJECT), &unknown.into(), None).unwrap_err();
    assert_eq!(error.code(), ErrorCode::NotFound);
}

/// Releases with the given IDs, published in this order.
fn releases_as(ids: &[&str]) -> (Fixture, Vec<ReleaseId>) {
    use crate::store::testing::release_as;
    let mut fixture = Fixture::new();
    let info = fixture.info();
    let ids: Vec<ReleaseId> = ids.iter().map(|text| text.parse().unwrap()).collect();
    for (sequence, id) in (1..).zip(&ids) {
        let operation = publish(&info);
        let mut tx = fixture.store.write().unwrap();
        journal::insert(&mut tx, &operation).unwrap();
        if sequence == 1 {
            projects::insert(&mut tx, &registration()).unwrap();
        }
        crate::store::testing::insert_release(&mut tx, &release_as(*id, sequence, &operation))
            .unwrap();
        tx.commit().unwrap();
    }
    (fixture, ids)
}

/// D27a: a prefix that matches several objects lists them all, with their
/// creation time, so a longer prefix can be typed.
#[test]
fn an_ambiguous_prefix_lists_its_candidates() {
    use vsdeploy_domain::IdPrefix;
    use vsdeploy_protocol::selector::{Lookup, ReleaseLookup, Resolve};
    let (fixture, ids) = releases_as(&[
        "9f3e1a2b-0000-4000-8000-000000000001",
        "9f3e1a2b-7000-4000-8000-000000000002",
        "9f3e77aa-0000-4000-8000-000000000003",
    ]);
    let resolve = |text: &str| {
        let prefix: IdPrefix = text.parse().unwrap();
        answer(
            &fixture.store,
            Some(PROJECT),
            &Resolve {
                lookups: vec![Lookup::Release(ReleaseLookup::Named(prefix.into()))],
            }
            .into(),
            None,
        )
    };
    let error = resolve("9F3E-1A2B").unwrap_err();
    assert_eq!(error.code(), ErrorCode::AmbiguousPrefix);
    let reply = error.reply();
    assert_eq!(
        reply.message,
        "2 Releases match '9f3e1a2b'. Use a longer ID"
    );
    let candidates: Vec<String> = reply
        .candidates
        .iter()
        .map(|candidate| candidate.reference.to_string())
        .collect();
    assert_eq!(candidates, [ids[0].to_string(), ids[1].to_string()]);
    assert!(reply.candidates.iter().all(|c| c.created_at.is_some()));
    let QueryResult::Resolved(one) = resolve("9f3e1a2b7").unwrap().result else {
        panic!("one match resolves");
    };
    assert_eq!(
        one.found[0].reference,
        vsdeploy_domain::Reference::Release(ids[1])
    );
    assert_eq!(resolve("0000a").unwrap_err().code(), ErrorCode::NotFound);
    assert_eq!(resolve("9f3e").unwrap_err().reply().candidates.len(), 3);
}

/// A page holds no more rows than fit in half a frame, so a full page of
/// large rows still fits one message; `next` continues after the last row.
#[test]
fn a_page_stops_before_its_rows_outgrow_a_frame() {
    let rows: Vec<(u32, String)> = (0..5).map(|key| (key, "x".repeat(200 * 1024))).collect();
    let (views, next) = bounded_page(&rows, 10, |row| row.0, |row| Ok(row.1.clone())).unwrap();
    assert_eq!(views.len(), 2);
    assert_eq!(next, Some(1));
    let (all, next) = bounded_page(&rows[..2], 10, |row| row.0, |row| Ok(row.1.clone())).unwrap();
    assert_eq!((all.len(), next), (2, None));
    let (limited, next) =
        bounded_page(&rows[..2], 1, |row| row.0, |row| Ok(row.1.clone())).unwrap();
    assert_eq!((limited.len(), next), (1, Some(0)));
}

fn installation_entry(name: &str, ports: usize) -> InstallationEntry {
    use vsdeploy_domain::{
        InstallationId,
        installation::{Lifecycle, RunIntent},
        plan::PublishedPort,
        status::RunState,
    };
    use vsdeploy_protocol::InstallationSummary;

    let app = LogicalName::new("app").unwrap();
    let port = PublishedPort {
        service: app.clone(),
        port: LogicalName::new("http").unwrap(),
        container_port: 8080,
        binding: "8081".parse().unwrap(),
    };
    InstallationEntry {
        summary: InstallationSummary {
            id: InstallationId::generate(),
            name: name.parse().unwrap(),
            lifecycle: Lifecycle::Active,
            latest_revision: None,
            run_intent: RunIntent::Started,
            active: None,
            prepared: None,
            attention: None,
            since: None,
            created_at: None,
            baseline: None,
        },
        runtime: RuntimeView::Observed {
            autostart: false,
            isolated: Some(true),
            unread: None,
            services: [(
                app,
                ServiceView {
                    on_change: OnChange::Restart,
                    state: RunState::Running,
                    current: None,
                    facts: vsdeploy_domain::status::ServiceFacts::default(),
                    ports: vec![port; ports],
                    networks: Vec::new(),
                },
            )]
            .into(),
        },
    }
}

#[test]
fn installation_page_counts_runtime_bytes_and_resumes_after_the_last_retained_name() {
    let first = installation_entry("first", 16_000);
    let second = installation_entry("second", 16_000);
    let page = installation_page([Ok(first.clone()), Ok(second.clone())], false).unwrap();
    assert_eq!(page.installations.as_slice(), std::slice::from_ref(&first));
    assert_eq!(page.next.as_ref(), Some(&first.summary.name));
    let reply = vsdeploy_protocol::ServerMessage::Reply {
        id: vsdeploy_protocol::RequestId::new(u32::MAX),
        body: vsdeploy_protocol::Reply::Query(page.into()),
    };
    vsdeploy_protocol::encode(&reply, &mut Vec::new()).unwrap();

    let rest = installation_page([Ok(second.clone())], false).unwrap();
    assert_eq!(rest.installations, [second]);
    assert_eq!(rest.next, None);
}

#[test]
fn installation_page_returns_a_query_error_for_an_oversized_first_entry() {
    let entry = installation_entry("oversized", 100_000);
    assert!(vsdeploy_protocol::encoded_len(&entry).unwrap() > vsdeploy_protocol::MAX_FRAME);
    let error = installation_page([Ok(entry)], false).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidRequest);
    assert!(error.reply().message.contains("Installation oversized"));
}
