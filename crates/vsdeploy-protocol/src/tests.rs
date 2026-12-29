use super::*;
use serde_reflection::{Samples, Tracer, TracerConfig};
use vsdeploy_domain::{
    ConfigName, Digest, ImageReference, InstallationId, InstallationName, LogicalName, NetworkId,
    NetworkName, OperationId, PlanId, ProjectId, ProjectName, Reason, ReleaseId, RevisionId,
    StoreId, Version,
    change::ChangedObject,
    operation::{OperationRequest, command::*},
    payload::Payload,
    plan::Strategy,
    release::{GitCommit, SourceProvenance},
    settings::{
        Commit, Connection, Delivery, LastDelivered, Setting, SettingsChange, SettingsInput,
    },
};

/// Digest of the layout of every message after the handshake. When it changes,
/// raise `PROTOCOL` and update this value.
const MESSAGES_SCHEMA: &str = "a6a56c9dc45dc7828caa7176ada7ad16c08871d49722f35f6e4936ab8ae43bed";
/// Digest of the handshake layout. It must never change: it is how peers of
/// different versions recognize each other.
const HANDSHAKE_SCHEMA: &str = "b04e29f3d1119e0ad809d150407b5e0834c48fcec89655fa9ec79cb8c957d5e2";

/// A tracer that knows a valid sample of every type with a validated text form.
fn tracer() -> (Tracer, Samples) {
    let config = TracerConfig::default()
        .record_samples_for_newtype_structs(true)
        .default_u16_value(1)
        .default_u32_value(1);
    let mut tracer = Tracer::new(config);
    let mut samples = Samples::new();
    macro_rules! sample {
        ($($value:expr),+ $(,)?) => {$(
            tracer.trace_value(&mut samples, &$value).unwrap();
        )+};
    }
    sample!(
        StoreId::generate(),
        ProjectId::generate(),
        ReleaseId::generate(),
        InstallationId::generate(),
        RevisionId::generate(),
        PlanId::generate(),
        OperationId::generate(),
        vsdeploy_domain::ExecId::generate(),
        NetworkId::generate(),
        NetworkName::new("edge").unwrap(),
        Digest::of(b""),
        Version::new("1.0.0").unwrap(),
        ProjectName::new("app").unwrap(),
        InstallationName::new("main").unwrap(),
        Reason::new("reason").unwrap(),
        ConfigName::new("settings.json").unwrap(),
        LogicalName::new("app").unwrap(),
        command_line(),
        vsdeploy_domain::check::CheckName::new("files").unwrap(),
        vsdeploy_domain::logs::LogPattern::new("error").unwrap(),
        vsdeploy_domain::logs::LogCursor::new("s=1;i=2").unwrap(),
        GitCommit::new(&"a".repeat(40)).unwrap(),
        ImageReference::new(format!("docker.io/library/app@sha256:{}", "a".repeat(64))).unwrap(),
        vsdeploy_domain::ResourceId::generate(),
        "9f3e".parse::<vsdeploy_domain::IdPrefix>().unwrap(),
        vsdeploy_domain::resource::NativeIdentity::new("volume").unwrap(),
        "127.0.0.1:8080"
            .parse::<vsdeploy_domain::settings::HostBinding>()
            .unwrap(),
    );
    (tracer, samples)
}

fn schema_digest(trace: impl FnOnce(&mut Tracer, &Samples)) -> String {
    let (mut tracer, samples) = tracer();
    trace(&mut tracer, &samples);
    let registry = tracer.registry().unwrap();
    Digest::of(serde_json::to_string(&registry).unwrap().as_bytes()).to_string()
}

/// `trace_type` explores the variants of the traced enum only, so every enum in
/// the messages is traced on its own; `registry()` fails if one is missing.
macro_rules! trace {
    ($tracer:expr, $samples:expr, $($type:ty),+ $(,)?) => {$(
        $tracer.trace_type::<$type>($samples).unwrap();
    )+};
}

/// Every enum of the queries and their answers.
fn trace_queries(tracer: &mut Tracer, samples: &Samples) {
    trace!(
        tracer,
        samples,
        QueryRequest,
        QueryResult,
        ReleaseUseKind,
        SourceProvenance,
        vsdeploy_domain::manifest::OnChange,
        vsdeploy_domain::manifest::Storage,
        vsdeploy_domain::manifest::BackendKind
    );
    trace!(
        tracer,
        samples,
        InstallationSelector,
        vsdeploy_domain::installation::Lifecycle,
        vsdeploy_domain::installation::RunIntent,
        vsdeploy_domain::resource::ResourceState,
        crate::RuntimeView,
        vsdeploy_domain::status::RunState,
        vsdeploy_domain::status::Health,
        vsdeploy_domain::status::LastExit,
        vsdeploy_domain::symptom::Trouble,
        vsdeploy_domain::Notice,
        crate::OperationDetail,
        vsdeploy_domain::effect::Action,
        vsdeploy_domain::effect::Cause,
        vsdeploy_domain::effect::Difference,
        vsdeploy_domain::check::CheckRunOutcome,
        vsdeploy_domain::attachment::NetworkChangeKind
    );
    trace!(
        tracer,
        samples,
        Connection,
        LastDelivered,
        vsdeploy_domain::operation::Chain,
        Setting,
        vsdeploy_domain::settings::SettingKey
    );
    trace!(
        tracer,
        samples,
        crate::selector::Lookup,
        crate::selector::ReleaseLookup,
        crate::selector::RevisionLookup,
        crate::selector::PlanLookup,
        crate::selector::Label,
        vsdeploy_domain::ReleaseRef,
        vsdeploy_domain::RevisionRef,
        vsdeploy_domain::Reference,
        vsdeploy_domain::payload::Content,
        vsdeploy_domain::logs::LogSources,
        vsdeploy_domain::logs::LogStream,
        vsdeploy_domain::logs::LogTime,
        crate::ExecControl,
        crate::ExecEvent,
        vsdeploy_domain::exec::ExecEnd,
        vsdeploy_domain::once::OnceEnd
    );
}

#[test]
fn message_layout_matches_the_protocol_number() {
    use vsdeploy_domain::operation::{
        AccessClass, CheckPhase, ControlPhase, OperationKind, OperationResult, OperationState,
        Phase, PreparePhase, PromotePhase, PublishPhase, RemovalPhase, RunPhase,
    };
    let digest = schema_digest(|tracer, samples| {
        trace!(
            tracer,
            samples, ClientMessage, ServerMessage, ClientRequest, Reply, OperationRequest
        );
        trace!(
            tracer,
            samples,
            ErrorCode,
            ChangedObject,
            Strategy,
            AccessClass,
            OperationKind,
            SessionEnd,
            vsdeploy_domain::Remedy
        );
        trace!(
            tracer,
            samples, OperationState, OperationResult, Phase, PublishPhase
        );
        trace!(
            tracer,
            samples, PreparePhase, CheckPhase, PromotePhase, ControlPhase, RemovalPhase, RunPhase
        );
        trace_queries(tracer, samples);
    });
    assert_eq!(
        digest, MESSAGES_SCHEMA,
        "the message layout changed: raise PROTOCOL (now {PROTOCOL}) and pin the new digest; \
         the Store and the CLI JSON hold some of these types too, so run the \
         compatibility_tests of vsdeploy-server-core and check docs/contracts/cli-output.md"
    );
}

/// The handshake's own types: the digest covers exactly these entries of the
/// registry, so samples or messages added for later protocols cannot move it.
const HANDSHAKE_TYPES: [&str; 4] = ["Hello", "HelloReply", "StoreId", "Version"];

#[test]
fn handshake_layout_never_changes() {
    let (mut tracer, samples) = tracer();
    trace!(tracer, &samples, Hello, HelloReply);
    let registry = tracer.registry().unwrap();
    let handshake: std::collections::BTreeMap<_, _> = registry
        .iter()
        .filter(|(name, _)| HANDSHAKE_TYPES.contains(&name.as_str()))
        .collect();
    assert_eq!(
        handshake.len(),
        HANDSHAKE_TYPES.len(),
        "{:?}",
        registry.keys()
    );
    let digest = Digest::of(serde_json::to_string(&handshake).unwrap().as_bytes()).to_string();
    assert_eq!(
        digest, HANDSHAKE_SCHEMA,
        "the handshake must stay readable by every version"
    );
}

fn installation() -> InstallationId {
    InstallationId::generate()
}

/// One command of every kind.
fn requests() -> Vec<OperationRequest> {
    let mut requests = project_requests();
    requests.push(revision_create(installation()));
    requests.extend(deploy_requests(installation()));
    requests
}

fn project_requests() -> Vec<OperationRequest> {
    let package = Payload::of(b"payload").unwrap();
    let project_name = ProjectName::new("app").unwrap();
    let name = InstallationName::new("main").unwrap();
    let release = ReleaseId::generate();
    vec![
        ReleasePublish {
            project_name,
            package,
            no_cache: false,
        }
        .into(),
        ReleaseRemove { release }.into(),
        InstallationCreate {
            name,
            settings: settings_change().into(),
        }
        .into(),
        Cancel {
            operation: OperationId::generate(),
        }
        .into(),
        NetworkCreate {
            name: NetworkName::new("edge").unwrap(),
        }
        .into(),
        NetworkRemove {
            network: NetworkId::generate(),
        }
        .into(),
    ]
}

fn revision_create(installation: InstallationId) -> OperationRequest {
    RevisionCreate {
        installation,
        release: ReleaseId::generate(),
        configs: Payload::of(b"payload").unwrap(),
        input: settings_change().into(),
        base: Some(vsdeploy_domain::RevisionNumber::FIRST),
        allow_stale: false,
        allow_rolled_back: false,
    }
    .into()
}

fn settings_file() -> SettingsInput {
    let commit = |letter: &str| GitCommit::new(&letter.repeat(40)).unwrap();
    SettingsInput {
        change: SettingsChange::default(),
        file: Some(Delivery {
            values: settings_change(),
            commit: Some(Commit {
                id: commit("d"),
                last: LastDelivered::Included(commit("c")),
            }),
            overwrite: false,
        }),
        seen: Some(settings_change()),
    }
}

/// One value of each kind.
fn settings_change() -> SettingsChange {
    let name = |text: &str| vsdeploy_domain::LogicalName::new(text).unwrap();
    [
        Setting::Port {
            service: name("web"),
            port: name("http"),
            host: Some("0.0.0.0:8080".parse().unwrap()),
        },
        Setting::Network {
            network: name("edge"),
            connection: Connection::Network(NetworkName::new("edge").unwrap()),
        },
        Setting::Aliases {
            service: name("web"),
            network: name("edge"),
            names: Some([name("shop")].into()),
        },
    ]
    .into_iter()
    .collect()
}

fn deploy_requests(installation: InstallationId) -> Vec<OperationRequest> {
    let (revision, plan) = (RevisionId::generate(), PlanId::generate());
    vec![
        InstallationConfigure {
            installation,
            release: Some(ReleaseId::generate()),
            settings: settings_file(),
            allow_rolled_back: false,
        }
        .into(),
        InstallationRemove { installation }.into(),
        RevisionCopy {
            installation,
            from: revision,
            newest: vsdeploy_domain::RevisionNumber::new(2),
        }
        .into(),
        RevisionRemove {
            installation,
            revision,
            prepared: false,
        }
        .into(),
        Prepare {
            installation,
            revision,
            strategy: Strategy::replace([LogicalName::new("db").unwrap()].into()),
            allow_rolled_back: false,
        }
        .into(),
        Check { installation, plan }.into(),
        Promote {
            installation,
            plan,
            allow_downgrade: true,
            restart: [LogicalName::new("db").unwrap()].into(),
        }
        .into(),
        Start { installation }.into(),
        Stop { installation }.into(),
        Restart { installation }.into(),
        Run {
            installation,
            revision: None,
            service: LogicalName::new("app").unwrap(),
            command: command_line(),
            limit: "10m".parse().unwrap(),
        }
        .into(),
    ]
}

fn command_line() -> vsdeploy_domain::exec::CommandLine {
    vsdeploy_domain::exec::CommandLine::new(vec!["migrate".to_owned(), String::new()]).unwrap()
}

fn round_trip<M>(message: &M) -> M
where
    M: serde::Serialize + serde::de::DeserializeOwned,
{
    let mut bytes = Vec::new();
    encode(message, &mut bytes).unwrap();
    let mut decoder = FrameDecoder::default();
    decoder.push(&bytes);
    let Some(Frame::Message(body)) = decoder.next_frame().unwrap() else {
        panic!("expected one message frame");
    };
    assert_eq!(decoder.next_frame().unwrap(), None);
    decode(&body).unwrap()
}

#[test]
fn every_request_survives_encoding_and_names_its_kind() {
    let mut kinds = Vec::new();
    for (index, request) in requests().into_iter().enumerate() {
        kinds.push(request.info().kind());
        let message = ClientMessage::Request {
            id: RequestId::new(u32::try_from(index).unwrap()),
            body: ClientRequest::Submit(Box::new(Submission {
                operation: OperationId::generate(),
                step_of: None,
                expected_project: Some(ProjectId::generate()),
                request,
            })),
        };
        assert_eq!(round_trip(&message), message);
    }
    kinds.dedup();
    assert_eq!(kinds.len(), 18, "one sample per operation kind");
}

#[test]
fn content_is_declared_only_by_requests_that_consume_bytes() {
    let uploads: Vec<_> = requests()
        .iter()
        .filter_map(|r| r.info().content().map(|content| content.payload()))
        .collect();
    assert_eq!(uploads, vec![Payload::of(b"payload").unwrap(); 2]);
}

#[test]
fn the_request_digest_covers_the_request_and_the_expected_project() {
    let submission = Submission {
        operation: OperationId::generate(),
        step_of: None,
        expected_project: Some(ProjectId::generate()),
        request: Start {
            installation: installation(),
        }
        .into(),
    };
    let digest = submission.digest().unwrap();
    let other_id = Submission {
        operation: OperationId::generate(),
        ..submission.clone()
    };
    assert_eq!(
        other_id.digest().unwrap(),
        digest,
        "the operation ID is not part of the request"
    );
    let other_project = Submission {
        expected_project: Some(ProjectId::generate()),
        ..submission.clone()
    };
    assert_ne!(other_project.digest().unwrap(), digest);
    let other_request = Submission {
        request: Stop {
            installation: installation(),
        }
        .into(),
        ..submission
    };
    assert_ne!(other_request.digest().unwrap(), digest);
}

#[test]
fn server_messages_and_the_handshake_survive_encoding() {
    let hello = Hello {
        protocol: PROTOCOL,
        client_version: Version::new("0.8.0-dev").unwrap(),
        expected_store: Some(StoreId::generate()),
    };
    assert_eq!(round_trip(&hello), hello);
    let refused = HelloReply {
        protocol: PROTOCOL + 1,
        server_version: Version::new("0.9.0").unwrap(),
        store: Some(StoreId::generate()),
        refused: Some("protocol 2 on the server, 1 on the client".into()),
    };
    assert_eq!(round_trip(&refused), refused);
    let page = ServerMessage::Reply {
        id: RequestId::new(9),
        body: Reply::Changes(ChangePage {
            records: vec![ChangeRecord {
                cursor: ChangeCursor::new(4),
                object: ChangedObject::Plan {
                    installation: installation(),
                    plan: PlanId::generate(),
                },
                operation: OperationId::generate(),
            }],
            next: ChangeCursor::new(5),
        }),
    };
    assert_eq!(round_trip(&page), page);
    assert_eq!(round_trip(&ServerMessage::Pong(7)), ServerMessage::Pong(7));
}

#[test]
fn decoding_refuses_trailing_bytes_and_invalid_values() {
    let mut body = postcard::to_allocvec(&ClientMessage::Ping(1)).unwrap();
    body.push(0);
    assert!(decode::<ClientMessage>(&body).is_err());
    let limit = postcard::to_allocvec(&0_u16).unwrap();
    assert!(decode::<PageLimit>(&limit).is_err());
    let bad_id = postcard::to_allocvec(&"not-a-uuid").unwrap();
    assert!(decode::<OperationId>(&bad_id).is_err());
}

#[test]
fn frames_are_described_by_their_sender_without_chunk_contents() {
    let mut bytes = Vec::new();
    encode(&ClientMessage::Ping(3), &mut bytes).unwrap();
    append_chunk(RequestId::new(2), b"private", &mut bytes).unwrap();
    let mut decoder = FrameDecoder::default();
    decoder.push(&bytes);
    let ping = decoder.next_frame().unwrap().unwrap();
    assert_eq!(describe(&ping, Sender::Client { first: false }), "Ping(3)");
    assert!(describe(&ping, Sender::Client { first: true }).starts_with("undecodable"));
    let chunk = decoder.next_frame().unwrap().unwrap();
    let text = describe(&chunk, Sender::Client { first: false });
    assert_eq!(text, "chunk stream=2 bytes=7");
}

fn release_detail() -> ReleaseDetail {
    let app = LogicalName::new("app").unwrap();
    ReleaseDetail {
        summary: ReleaseSummary {
            id: ReleaseId::generate(),
            sequence: vsdeploy_domain::ReleaseSequence::new(3),
            version: Version::new("1.2.0").unwrap(),
            source: SourceProvenance::Git {
                commit: GitCommit::new(&"b".repeat(40)).unwrap(),
            },
            created_at: vsdeploy_domain::Timestamp::from_unix_millis(7),
            package: Digest::of(b"package"),
            created_by: OperationId::generate(),
            artifacts: vec![app.clone()],
            used_by: vec![ReleaseUse {
                installation: installation(),
                name: InstallationName::new("main").unwrap(),
                how: ReleaseUseKind::Active,
                revisions: vec![vsdeploy_domain::RevisionNumber::new(3)],
            }],
            last_started_at: Some(vsdeploy_domain::Timestamp::from_unix_millis(9)),
        },
        artifacts: [(
            app.clone(),
            ArtifactView {
                image: Digest::of(b"image"),
                content: Digest::of(b"content"),
                pulled: Some(
                    ImageReference::new(format!("docker.io/library/app@sha256:{}", "c".repeat(64)))
                        .unwrap(),
                ),
                made_by: OperationId::generate(),
            },
        )]
        .into(),
        services: [(app, vsdeploy_domain::manifest::OnChange::Restart)].into(),
        configs: [(
            ConfigName::new("settings.json").unwrap(),
            ConfigView { required: true },
        )]
        .into(),
        declared: vsdeploy_domain::settings::DeclaredSettings::default(),
        resources: [(
            LogicalName::new("data").unwrap(),
            vsdeploy_domain::manifest::Storage::Volume,
        )]
        .into(),
    }
}

#[test]
fn queries_declare_their_subject_and_answer_with_their_own_type() {
    let release = ReleaseId::generate();
    let list: QueryRequest = ReleaseList {
        limit: PageLimit::new(50).unwrap(),
        before: None,
    }
    .into();
    let show: QueryRequest = ReleaseShow { release }.into();
    assert_eq!(
        list.info().subject(),
        vsdeploy_domain::operation::Subject::Project
    );
    assert_eq!(
        show.info().subject(),
        vsdeploy_domain::operation::Subject::Release(release)
    );
    assert_eq!(
        show.info().access(),
        vsdeploy_domain::operation::AccessClass::Read
    );
    let message = ClientMessage::Request {
        id: RequestId::new(1),
        body: ClientRequest::Query {
            project: Some(ProjectId::generate()),
            query: show,
        },
    };
    assert_eq!(round_trip(&message), message);
    let detail = release_detail();
    let answer: QueryResult = Box::new(detail.clone()).into();
    let reply = ServerMessage::Reply {
        id: RequestId::new(1),
        body: Reply::Query(answer.clone()),
    };
    assert_eq!(round_trip(&reply), reply);
    assert_eq!(
        *Box::<ReleaseDetail>::try_from(answer.clone()).unwrap(),
        detail
    );
    assert!(
        ReleasePage::try_from(answer).is_err(),
        "another query's answer type"
    );
}

#[test]
fn an_installation_is_selected_by_id_prefix_or_name() {
    let id = InstallationId::generate();
    assert_eq!(
        id.to_string().parse::<InstallationSelector>().unwrap(),
        InstallationSelector::Id(id)
    );
    assert_eq!(
        "9F3E-1a".parse::<InstallationSelector>().unwrap(),
        InstallationSelector::Prefix("9f3e1a".parse().unwrap())
    );
    assert_eq!(
        "staging".parse::<InstallationSelector>().unwrap(),
        InstallationSelector::Name(InstallationName::new("staging").unwrap())
    );
    assert_eq!(
        "abc".parse::<InstallationSelector>().unwrap(),
        InstallationSelector::Name(InstallationName::new("abc").unwrap()),
        "three digits are a name"
    );
    assert!("".parse::<InstallationSelector>().is_err());
}

#[test]
fn an_ambiguous_prefix_carries_its_candidates_over_the_wire() {
    let reference = vsdeploy_domain::Reference::Release(ReleaseId::generate());
    let mut error = ErrorReply::new(ErrorCode::AmbiguousPrefix, "2 Releases match");
    error.candidates.push(crate::selector::Candidate {
        reference,
        created_at: Some(vsdeploy_domain::Timestamp::from_unix_millis(1)),
        name: None,
    });
    error.remedy = Some(Box::new(vsdeploy_domain::Remedy::PushConfig));
    let reply = ServerMessage::Reply {
        id: RequestId::new(1),
        body: Reply::Error(error),
    };
    assert_eq!(round_trip(&reply), reply);
}

#[test]
fn only_download_answers_announce_bytes() {
    let payload = Payload::of(b"set").unwrap();
    let download = QueryResult::from(ExamplesDownload {
        release: ReleaseId::generate(),
        payload,
    });
    assert_eq!(download.download(), Some(payload));
    let page = QueryResult::from(ReleasePage {
        releases: Vec::new(),
        next: None,
    });
    assert_eq!(page.download(), None);
}

#[test]
fn a_service_of_unknown_state_makes_nothing_running_unknown_not_stopped() {
    use crate::{Condition, RuntimeView, ServiceView};
    use vsdeploy_domain::{manifest::OnChange, status::RunState};
    let service = |state| ServiceView {
        on_change: OnChange::Restart,
        state,
        current: None,
        facts: vsdeploy_domain::status::ServiceFacts::default(),
        ports: Vec::new(),
        networks: Vec::new(),
    };
    let view = |states: &[RunState]| RuntimeView::Observed {
        autostart: false,
        isolated: Some(true),
        unread: None,
        services: states
            .iter()
            .enumerate()
            .map(|(index, state)| {
                (
                    LogicalName::new(format!("s{index}")).unwrap(),
                    service(*state),
                )
            })
            .collect(),
    };
    assert_eq!(
        view(&[RunState::Stopped, RunState::Unknown]).condition(),
        Condition::Unknown
    );
    assert_eq!(
        view(&[RunState::Stopped, RunState::Absent]).condition(),
        Condition::Stopped
    );
    assert_eq!(
        view(&[RunState::Failed, RunState::Unknown]).condition(),
        Condition::Failed
    );
}
