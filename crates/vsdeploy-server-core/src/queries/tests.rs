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

/// A Store with two Projects of one name, one of them without an
/// Installation, and a third with two.
fn three_projects() -> (Fixture, [ProjectId; 3]) {
    use crate::store::testing::installed_in;
    use vsdeploy_domain::release::ProjectRegistration;
    let mut fixture = Fixture::new();
    let first: ProjectId = "11110000-0000-4000-8000-000000000001".parse().unwrap();
    let twin: ProjectId = "22220000-0000-4000-8000-000000000002".parse().unwrap();
    let named: ProjectId = "33330000-0000-4000-8000-000000000003".parse().unwrap();
    for (id, name) in [(first, "books"), (twin, "books"), (named, "1111")] {
        let mut tx = fixture.store.write().unwrap();
        let at = crate::store::testing::at(5);
        projects::insert(
            &mut tx,
            &ProjectRegistration::new(id, name.parse().unwrap(), at),
        )
        .unwrap();
        tx.commit().unwrap();
    }
    installed_in(&mut fixture, first, "web");
    installed_in(&mut fixture, named, "staging");
    installed_in(&mut fixture, named, "production");
    (fixture, [first, twin, named])
}

/// D61: the overview names every Project of the Store, also one without an
/// Installation, and a page continues where the one before stopped.
#[test]
fn an_overview_lists_every_project_of_the_store_in_pages() {
    use vsdeploy_protocol::Overview;
    let (mut fixture, [first, twin, named]) = three_projects();
    // Without an Installation before the others: it must not take the state
    // that was observed for the next one.
    let empty = ProjectId::generate();
    let registration = vsdeploy_domain::release::ProjectRegistration::new(
        empty,
        "0".parse().unwrap(),
        crate::store::testing::at(5),
    );
    let mut tx = fixture.store.write().unwrap();
    projects::insert(&mut tx, &registration).unwrap();
    tx.commit().unwrap();
    for limit in [1, 2, 3, 4, 5, 6] {
        let limit = PageLimit::new(limit).unwrap();
        let mut rows = Vec::new();
        let mut after = None;
        loop {
            let query = Overview { limit, after };
            let QueryResult::Overviews(page) = answer(&fixture.store, None, &query.into(), None)
                .unwrap()
                .result
            else {
                panic!("an overview answers with a page");
            };
            assert!(page.rows.len() <= usize::from(limit.get()));
            rows.extend(page.rows.into_iter().map(|row| {
                let installation = row.installation.map(|entry| entry.summary.name.to_string());
                (row.project.id, installation)
            }));
            after = page.next;
            if after.is_none() {
                break;
            }
        }
        let some = |name: &str| Some(name.to_owned());
        assert_eq!(
            rows,
            [
                (empty, None),
                (named, some("production")),
                (named, some("staging")),
                (first, some("web")),
                (twin, None),
            ],
            "{limit:?}"
        );
    }
}

/// D61: a name finds every Project called so, and hex digits also the one
/// whose ID starts with them; a Project without the Installation is told.
#[test]
fn a_project_is_found_by_its_name_or_the_start_of_its_id() {
    use vsdeploy_protocol::Find;
    let (fixture, [first, twin, named]) = three_projects();
    let find = |project: &str, installation: Option<&str>| {
        let query = Find {
            project: project.parse().unwrap(),
            installation: installation.map(|text| text.parse().unwrap()),
        };
        let QueryResult::FoundProjects(found) = answer(&fixture.store, None, &query.into(), None)
            .unwrap()
            .result
        else {
            panic!("a search answers with what it found");
        };
        let found = found.projects.into_iter().map(|found| {
            let installations = found.installations.iter().map(|it| it.name.to_string());
            (
                found.project.id,
                installations.collect::<Vec<_>>().join(","),
            )
        });
        found.collect::<Vec<_>>()
    };
    let row = |id, names: &str| (id, names.to_owned());
    assert_eq!(find("books", None), [row(first, "web"), row(twin, "")]);
    assert_eq!(find("books", Some("prod")), [row(first, ""), row(twin, "")]);
    // The name of one Project is the start of another's ID: both are meant.
    let both = [row(named, "production,staging"), row(first, "web")];
    assert_eq!(find("1111", None), both);
    assert_eq!(find("2222", None), [row(twin, "")]);
    assert_eq!(
        find("33330000-0000-4000-8000-000000000003", Some("staging")),
        [row(named, "staging")]
    );
    assert_eq!(find("nothing", None), []);
}

/// D61: a client that sees one fit must know whether it saw every Project.
#[test]
fn a_search_says_when_it_did_not_name_every_project() {
    use vsdeploy_domain::release::ProjectRegistration;
    use vsdeploy_protocol::{FOUND_MAX, Find};
    let mut fixture = Fixture::new();
    for count in 1..=FOUND_MAX + 1 {
        let registration = ProjectRegistration::new(
            ProjectId::generate(),
            "books".parse().unwrap(),
            crate::store::testing::at(5),
        );
        let mut tx = fixture.store.write().unwrap();
        projects::insert(&mut tx, &registration).unwrap();
        tx.commit().unwrap();
        let query = Find {
            project: "books".parse().unwrap(),
            installation: None,
        };
        let QueryResult::FoundProjects(found) = answer(&fixture.store, None, &query.into(), None)
            .unwrap()
            .result
        else {
            panic!("a search answers with what it found");
        };
        assert_eq!(found.projects.len(), count.min(FOUND_MAX));
        assert_eq!(found.more, count > FOUND_MAX);
    }
}
