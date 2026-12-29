//! The mutation path end to end without SSH (D33): a `Link` over a session
//! with the server core in the same process, whose workers run as threads
//! with a fake backend. Covers what the path records before it sends, what
//! it marks from the answer, and when a push moves its copy.

#[cfg(test)]
mod support;

#[cfg(test)]
mod tests {
    use super::support::{
        CheckMode, Started, create_store, deploy_with, hold_workers, serve, source_archive,
    };
    use std::{
        path::PathBuf,
        sync::{Arc, Mutex},
    };
    use vsdeploy_client::transport::Connection;
    use vsdeploy_domain::{
        ConfigName, OperationId, ProjectId, ReleaseId, RevisionNumber,
        installation::RunIntent,
        operation::{
            OperationKind, OperationResult, OperationState,
            command::{RevisionRemove, Stop},
        },
        payload::Payload,
        settings::{Setting, SettingsChange, SettingsInput},
    };
    use vsdeploy_protocol::{
        ClientRequest, ErrorCode, InstallationSelector, InstallationSummary, selector::Lookup,
    };
    use vsdeploy_workspace::{
        WorkspaceError,
        config::{self, AfterRollback, Push},
        deploy::{self, Basis, Deployable, NextRevision, PromoteOptions, Then},
        history, installations,
        interrupt::Interrupt,
        link::{Endpoint, Link},
        operations::{self, LocalNote, OperationObserver},
        pruning, references, releases,
        remote::Remotes,
        status,
        ticket::{TicketState, Tickets},
        workdir::{
            WorkingCopy,
            context::Context,
            copy::{CopyError, LocalCopy},
        },
    };

    /// A machine with a server and a working copy on it: a Store in `home`,
    /// its profile, tickets and one Project directory.
    struct Machine {
        directory: tempfile::TempDir,
        project: ProjectId,
        workers: Started,
    }
    impl Machine {
        fn new() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let id = create_store(&directory.path().join("server"));
            let profile = include_str!("../../../profiles/remote.example.toml")
                .replace("# [stores.main]", "[stores.main]")
                .replace("# id = \"RETURNED_STORE_UUID\"", &format!("id = \"{id}\""));
            let remotes = Remotes::new(&directory.path().join("config"));
            // `alias` names the same server and Store as `box`.
            for remote in ["box", "alias"] {
                let path = remotes.path(&remote.parse().unwrap());
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, &profile).unwrap();
            }
            std::fs::create_dir_all(directory.path().join("project")).unwrap();
            Self {
                directory,
                project: ProjectId::generate(),
                workers: Arc::default(),
            }
        }
        fn home(&self) -> PathBuf {
            self.directory.path().join("server")
        }
        fn tickets(&self) -> Tickets {
            Tickets::new(&self.directory.path().join("state"))
        }
        fn working_copy(&self) -> WorkingCopy {
            WorkingCopy::new(self.directory.path().join("project"), self.project).unwrap()
        }

        /// One command's link, with the thread that serves its session.
        async fn link(&self) -> (Link, std::thread::JoinHandle<()>) {
            self.link_ending("box/main", b"").await
        }

        /// A link whose server writes `trailing` after it served the
        /// session: with bytes that are no frame, the session does not end
        /// cleanly.
        async fn link_ending(
            &self,
            target: &str,
            trailing: &'static [u8],
        ) -> (Link, std::thread::JoinHandle<()>) {
            use std::io::Write as _;
            let (client, server) = std::os::unix::net::UnixStream::pair().unwrap();
            let home = self.home();
            let started = self.workers.clone();
            let thread = std::thread::spawn(move || {
                let output = server.try_clone().unwrap();
                let mut after = server.try_clone().unwrap();
                serve(&home, &started, server, output);
                after.write_all(trailing).unwrap();
            });
            client.set_nonblocking(true).unwrap();
            let client = tokio::net::UnixStream::from_std(client).unwrap();
            let (read, write) = client.into_split();
            let connection = Connection::from_streams(Box::pin(write), Box::pin(read));
            let remotes = Remotes::new(&self.directory.path().join("config"));
            let endpoint = Endpoint::of(&remotes, target.parse().unwrap()).unwrap();
            let link = Link::start(connection, endpoint, Some(self.project), self.tickets())
                .await
                .unwrap();
            (link, thread)
        }

        /// A link whose session is cut, both ways, at the first request
        /// `at` names: what came before is answered, that request does not
        /// reach the server.
        async fn link_cut_at(
            &self,
            at: fn(&ClientRequest) -> bool,
        ) -> (Link, std::thread::JoinHandle<()>) {
            use std::io::{Read as _, Write as _};
            use vsdeploy_protocol::{ClientMessage, Frame, FrameDecoder, decode};
            let (client, near) = std::os::unix::net::UnixStream::pair().unwrap();
            let (far, server) = std::os::unix::net::UnixStream::pair().unwrap();
            let home = self.home();
            let started = self.workers.clone();
            let thread = std::thread::spawn(move || {
                let output = server.try_clone().unwrap();
                serve(&home, &started, server, output);
            });
            let (mut from_server, mut to_client) =
                (far.try_clone().unwrap(), near.try_clone().unwrap());
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut from_server, &mut to_client);
            });
            std::thread::spawn(move || {
                let (mut from_client, mut to_server) = (near, far);
                let mut decoder = FrameDecoder::default();
                let mut buffer = vec![0; 64 * 1024];
                while let Ok(read @ 1..) = from_client.read(&mut buffer) {
                    decoder.push(&buffer[..read]);
                    let mut cut = false;
                    while let Ok(Some(frame)) = decoder.next_frame() {
                        if let Frame::Message(body) = frame
                            && let Ok(ClientMessage::Request { body, .. }) = decode(&body)
                        {
                            cut |= at(&body);
                        }
                    }
                    if cut {
                        let _ = from_client.shutdown(std::net::Shutdown::Both);
                        let _ = to_server.shutdown(std::net::Shutdown::Both);
                        break;
                    }
                    to_server.write_all(&buffer[..read]).unwrap();
                }
            });
            client.set_nonblocking(true).unwrap();
            let client = tokio::net::UnixStream::from_std(client).unwrap();
            let (read, write) = client.into_split();
            let connection = Connection::from_streams(Box::pin(write), Box::pin(read));
            let remotes = Remotes::new(&self.directory.path().join("config"));
            let endpoint = Endpoint::of(&remotes, "box/main".parse().unwrap()).unwrap();
            let link = Link::start(connection, endpoint, Some(self.project), self.tickets())
                .await
                .unwrap();
            (link, thread)
        }

        /// Wait until every worker started so far has finished.
        fn workers_done(&self) {
            let started: Vec<_> = self.workers.lock().unwrap().drain(..).collect();
            for (_, worker) in started {
                worker.join().unwrap();
            }
        }

        /// Publish the Project's sources and learn the outcome; `follows`
        /// is the copy a person works on.
        async fn published(&self, link: &mut Link, follows: Option<&LocalCopy>) -> ReleaseId {
            let archive = source_archive(self.project);
            let path = self.directory.path().join("archive.tar");
            std::fs::write(&path, &archive).unwrap();
            let publication = releases::Publication {
                project_name: "fixture".parse().unwrap(),
                package: Payload::of(&archive).unwrap(),
                archive: &path,
            };
            let publish = releases::Publish {
                follows,
                ..releases::Publish::default()
            };
            let published = releases::publish(link, publication, publish).await.unwrap();
            self.workers_done();
            let published = operations::show(link, published.operation.operation, true)
                .await
                .unwrap();
            let OperationState::Succeeded {
                result: OperationResult::Release(release),
            } = published.operation.state
            else {
                panic!("a publish answers with its Release");
            };
            release
        }

        /// A published Release and an Installation `main` with its copy
        /// started from the Release's examples.
        async fn installed(&self, link: &mut Link) -> (ReleaseId, LocalCopy) {
            let release = self.published(link, None).await;
            let name: vsdeploy_domain::InstallationName = "main".parse().unwrap();
            let created = installations::create(link, name.clone(), settings(None), false)
                .await
                .unwrap();
            self.workers_done();
            let [found] = link
                .resolve([Lookup::Installation(InstallationSelector::Name(name))])
                .await
                .unwrap();
            let bound = references::installation(found).unwrap();
            let _ = created;
            let target = link.target().clone();
            let copy = self
                .working_copy()
                .copy(&target, bound.id, &bound.name)
                .unwrap();
            let view = config::init(link, &copy, None).await.unwrap();
            assert_eq!(view.release, release);
            assert_eq!(view.written, [ConfigName::new("app.env").unwrap()]);
            (release, copy)
        }
    }

    /// What a command was told about this machine's own state.
    #[derive(Debug, Default)]
    struct Notes(Mutex<Vec<LocalNote>>);
    impl OperationObserver for Notes {
        fn updated(&self, _: &vsdeploy_protocol::OperationView) {}
        fn noted(&self, _: vsdeploy_domain::OperationId, note: &LocalNote) {
            self.0.lock().unwrap().push(note.clone());
        }
    }
    impl Notes {
        fn taken(&self) -> Vec<LocalNote> {
            std::mem::take(&mut self.0.lock().unwrap())
        }
    }

    /// The Revision number a copy stands on.
    fn pushed_number(copy: &LocalCopy) -> RevisionNumber {
        copy.state().unwrap().base.unwrap().number
    }

    async fn newest_revision(link: &mut Link) -> vsdeploy_domain::RevisionId {
        let installation = bound(link).await.id;
        let detail = vsdeploy_workspace::installations::show(link, installation)
            .await
            .unwrap();
        detail.latest_revision.unwrap().id
    }

    async fn bound(link: &mut Link) -> references::BoundInstallation {
        let name = "main".parse().unwrap();
        let [found] = link
            .resolve([Lookup::Installation(InstallationSelector::Name(name))])
            .await
            .unwrap();
        references::installation(found).unwrap()
    }

    /// `config init` puts a copy on the context's Release only when there
    /// is no copy yet: one that exists by the time it is settled, also one
    /// a pull made while the command ran, keeps its Release; a Release a
    /// person names moves it.
    #[tokio::test(flavor = "multi_thread")]
    async fn init_moves_an_existing_copy_only_to_a_chosen_release() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (first, copy) = machine.installed(&mut link).await;
        let second = machine.published(&mut link, None).await;
        assert_ne!(first, second);
        let context = Some(config::InitRelease::ForNew(second));
        let view = config::init(&mut link, &copy, context).await.unwrap();
        assert_eq!(view.release, first, "the copy keeps its own Release");
        assert_eq!(copy.state().unwrap().release, first);
        let chosen = Some(config::InitRelease::Chosen(second));
        let view = config::init(&mut link, &copy, chosen).await.unwrap();
        assert_eq!(view.release, second);
        assert_eq!(copy.state().unwrap().release, second);
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// A waited push stands its copy on the new Revision through the effect
    /// its ticket recorded; the ticket keeps no effect afterwards.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_waited_push_moves_its_copy_and_settles_its_ticket() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (release, copy) = machine.installed(&mut link).await;
        let installation = bound(&mut link).await;
        assert_eq!(installation.newest_number, None);
        let push = Push {
            wait: true,
            ..Push::default()
        };
        let pushed = config::push(&mut link, &copy, &installation, push.clone())
            .await
            .unwrap();
        let state = copy.state().unwrap();
        let base = state.base.unwrap();
        assert_eq!(
            (base.number, base.release),
            (RevisionNumber::FIRST, release)
        );
        assert!(copy.unpushed().unwrap().is_empty());
        let ticket = machine
            .tickets()
            .load(pushed.operation.operation.operation)
            .unwrap();
        assert_eq!((ticket.attempts, &ticket.effect), (1, &None));
        assert_eq!(ticket.state, TicketState::Accepted);
        assert_eq!(bound(&mut link).await.newest_number, Some(base.number));
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// D29: what an editor saved is not sent once a pull has replaced the
    /// copy under it, for its text may be the one from before the pull.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_edit_is_not_pushed_over_a_pull_made_meanwhile() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (_, copy) = machine.installed(&mut link).await;
        let installation = bound(&mut link).await;
        let edited = config::edit(&mut link, &copy, &installation, None)
            .await
            .unwrap();
        std::fs::write(&edited.path, "A=edited\n").unwrap();
        let push = Push {
            edited: Some(edited.opened),
            wait: true,
            ..Push::default()
        };
        config::push(&mut link, &copy, &installation, push.clone())
            .await
            .unwrap();
        let opened = config::edit(&mut link, &copy, &installation, None)
            .await
            .unwrap()
            .opened;
        config::pull(&mut link, &copy, None, false).await.unwrap();
        std::fs::write(&edited.path, "A=old text\n").unwrap();
        for opened in [edited.opened, opened] {
            let push = Push {
                edited: Some(opened),
                wait: true,
                ..Push::default()
            };
            let refused = config::push(&mut link, &copy, &installation, push.clone())
                .await
                .unwrap_err();
            assert!(
                refused.to_string().contains("nothing was pushed"),
                "{refused}"
            );
        }
        let newest = bound(&mut link).await.newest_number;
        assert_eq!(newest, Some(RevisionNumber::FIRST));

        // On a new machine the examples are not opened in place of the files
        // the server has.
        let elsewhere = tempfile::tempdir().unwrap();
        let new = WorkingCopy::new(elsewhere.path().to_path_buf(), machine.project).unwrap();
        let new = new
            .copy(link.target(), installation.id, &installation.name)
            .unwrap();
        let installation = bound(&mut link).await;
        let refused = config::edit(&mut link, &new, &installation, None)
            .await
            .unwrap_err();
        assert!(
            matches!(refused, WorkspaceError::Copy(CopyError::Missing(_))),
            "{refused}"
        );
        assert!(new.load().unwrap().is_none());
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// D29, D36: a rollback of one's own does not make the copy stale,
    /// since nobody pushed; another machine's does.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_push_goes_on_over_a_copy_this_machine_made() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let notes = std::sync::Arc::new(Notes::default());
        link = link.observed(notes.clone());
        let (_, copy) = machine.installed(&mut link).await;
        let push = Push {
            wait: true,
            ..Push::default()
        };
        let installation = bound(&mut link).await;
        config::push(&mut link, &copy, &installation, push.clone())
            .await
            .unwrap();
        let earlier = newest_revision(&mut link).await;
        std::fs::write(copy.path(&"app.env".parse().unwrap()), "A=2\n").unwrap();
        let installation = bound(&mut link).await;
        config::push(&mut link, &copy, &installation, push.clone())
            .await
            .unwrap();
        let first = pushed_number(&copy);
        for theirs in [false, true] {
            let mut made = Vec::new();
            for _ in 0..2 {
                let source = deploy::CopyOf {
                    revision: earlier,
                    newest: bound(&mut link).await.newest_number.unwrap(),
                };
                let copied = deploy::revision_copy(&mut link, installation.id, source, true)
                    .await
                    .unwrap();
                made.push(copied.operation.operation);
            }
            if theirs {
                let ticket = machine
                    .tickets()
                    .directory()
                    .join(format!("{}.json", made[0]));
                std::fs::remove_file(ticket).unwrap();
            }
            notes.taken();
            let installation = bound(&mut link).await;
            let answer = config::push(&mut link, &copy, &installation, push.clone())
                .await
                .unwrap();
            assert_eq!(operations::succeeded(&answer.operation.operation), !theirs);
            let told = notes.taken();
            assert_eq!(
                told.iter()
                    .any(|note| matches!(note, LocalNote::OverOwnCopy { .. })),
                !theirs,
                "{told:?}"
            );
        }
        assert_eq!(pushed_number(&copy).get(), first.get() + 3);
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// The Installation went to another Release and came back, the files the
    /// same all the way: nothing is newer than what the copy knows.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_copy_is_not_outdated_when_its_release_and_files_are_back() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (first, copy) = machine.installed(&mut link).await;
        push_waited(&mut link, &copy).await;
        let second = machine.published(&mut link, None).await;
        for (release, outdated) in [(second, true), (first, false)] {
            let installation = bound(&mut link).await;
            // Without the copy, as another machine does it.
            let basis = Basis::of_deploy(&mut link, &installation, None, Some(release))
                .await
                .unwrap();
            let next = next(basis, "127.0.0.1:8000", Then::Keep);
            deploy::configure(&mut link, (&installation, None), next, async |_| Ok(()))
                .await
                .unwrap();
            let installation = bound(&mut link).await;
            let side = status::copy(&mut link, &copy, &installation).await.unwrap();
            let status::CopySide::Present(side) = side else {
                panic!("the copy is there: {side:?}");
            };
            assert_eq!(side.outdated, Some(outdated));
        }
        write_config(&copy, "app.env", b"A=2\n");
        push_waited(&mut link, &copy).await;
        assert_eq!(
            pushed_number(&copy),
            bound(&mut link).await.newest_number.unwrap()
        );
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// What a person is told before it hurts: a value an example left open,
    /// and a name that is taken.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_open_value_and_a_taken_name_are_told() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let notes = std::sync::Arc::new(Notes::default());
        link = link.observed(notes.clone());
        let (_, copy) = machine.installed(&mut link).await;
        for (text, line) in [
            (&b"# CHANGEME below\nA=1\nB=CHANGEME\n"[..], Some(3)),
            (b"# CHANGEME below\nA=1\nB=2\n", None),
        ] {
            write_config(&copy, "app.env", text);
            notes.taken();
            push_waited(&mut link, &copy).await;
            let told = notes.taken().into_iter().find_map(|note| {
                let LocalNote::Placeholders { left, .. } = note else {
                    return None;
                };
                Some(left)
            });
            let expected = line.map(|line| vec![("app.env".parse().unwrap(), line)]);
            assert_eq!(told, expected);
        }
        let taken = installations::name_free(&mut link, &"main".parse().unwrap()).await;
        let error = taken.unwrap_err().to_string();
        assert!(error.ends_with("an Installation named main exists already"));
        installations::name_free(&mut link, &"other".parse().unwrap())
            .await
            .unwrap();
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// A Revision that was removed again, as after a declined rollback, has
    /// no files a push could pass over.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_push_does_not_speak_of_a_copy_that_is_gone() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let notes = std::sync::Arc::new(Notes::default());
        link = link.observed(notes.clone());
        let (_, copy) = machine.installed(&mut link).await;
        let push = Push {
            wait: true,
            ..Push::default()
        };
        let mut installation = bound(&mut link).await;
        let mut pushed = Vec::new();
        for text in ["A=2\n", "A=3\n"] {
            std::fs::write(copy.path(&"app.env".parse().unwrap()), text).unwrap();
            config::push(&mut link, &copy, &installation, push.clone())
                .await
                .unwrap();
            pushed.push(newest_revision(&mut link).await);
            installation = bound(&mut link).await;
        }
        let source = deploy::CopyOf {
            revision: pushed[0],
            newest: installation.newest_number.unwrap(),
        };
        deploy::revision_copy(&mut link, installation.id, source, true)
            .await
            .unwrap();
        let revision = newest_revision(&mut link).await;
        let removal = RevisionRemove {
            installation: installation.id,
            revision,
            prepared: false,
        };
        let removed = link.run(removal, true).await.unwrap();
        assert!(operations::succeeded(&removed.operation));
        notes.taken();
        let installation = bound(&mut link).await;
        let answer = config::push(&mut link, &copy, &installation, push)
            .await
            .unwrap();
        assert!(operations::succeeded(&answer.operation.operation));
        let told = notes.taken();
        assert!(
            !told
                .iter()
                .any(|note| matches!(note, LocalNote::OverOwnCopy { .. })),
            "{told:?}"
        );
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// D33: a push that was accepted but not waited for leaves its effect in
    /// the ticket; the command that learns the outcome later applies it, so
    /// the copy does not refuse its own next push.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_push_not_waited_for_moves_its_copy_when_its_outcome_is_learned() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (_, copy) = machine.installed(&mut link).await;
        let installation = bound(&mut link).await;
        let sent = config::push(&mut link, &copy, &installation, Push::default())
            .await
            .unwrap();
        let id = sent.operation.operation.operation;
        machine.workers_done();
        assert_eq!(copy.state().unwrap().base, None, "nobody learned it yet");
        assert!(machine.tickets().load(id).unwrap().effect.is_some());
        assert!(link.close().await.is_ok());
        thread.join().unwrap();

        // Another command, another session: the history learns the outcome.
        let (mut link, thread) = machine.link().await;
        let limit = vsdeploy_protocol::PageLimit::new(10).unwrap();
        let listed = history::operation_history(&mut link, None, limit, None, false)
            .await
            .unwrap();
        assert!(listed.operations.iter().any(|entry| entry.sent_here));
        let base = copy.state().unwrap().base.unwrap();
        assert_eq!(base.number, RevisionNumber::FIRST);
        assert_eq!(machine.tickets().load(id).unwrap().effect, None);
        // The next push names the new base and is accepted.
        write_config(&copy, "app.env", b"TOKEN=2\n");
        let installation = bound(&mut link).await;
        let again = config::push(&mut link, &copy, &installation, Push::default())
            .await
            .unwrap();
        machine.workers_done();
        let id = again.operation.operation.operation;
        let learned = operations::show(&mut link, id, true).await.unwrap();
        assert!(operations::succeeded(&learned.operation));
        assert_eq!(
            copy.state().unwrap().base.unwrap().number,
            RevisionNumber::new(2)
        );
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// A submission the server never got is asked about while it may still
    /// arrive, then only listed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_ticket_that_never_arrived_is_not_asked_about_for_ever() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        machine.installed(&mut link).await;
        let installation = bound(&mut link).await;
        let stop = Stop {
            installation: installation.id,
        };
        // Sent, as the ticket says, and lost with its session.
        let sending = link.begin(stop.into()).await.unwrap();
        let id = sending.operation();
        let mut lost = sending.ticket().clone();
        lost.attempts = 1;
        machine.tickets().save(&lost).unwrap();
        let limit = vsdeploy_protocol::PageLimit::new(10).unwrap();
        for (age, absent) in [(0, false), (2 * 60 * 60 * 1000, true), (0, true)] {
            machine
                .tickets()
                .transact(id, |ticket| {
                    let created = ticket.created_at.unix_millis() - age;
                    ticket.created_at = vsdeploy_domain::Timestamp::from_unix_millis(created);
                    true
                })
                .unwrap();
            let listed = history::operation_history(&mut link, None, limit, None, false)
                .await
                .unwrap();
            let told: Vec<_> = listed.unconfirmed.iter().map(|t| t.operation).collect();
            assert_eq!(told, [id]);
            assert_eq!(machine.tickets().load(id).unwrap().absent, absent);
        }
        // The server has it after all.
        assert!(!machine.tickets().confirm(id).unwrap().absent);
        let listed = history::operation_history(&mut link, None, limit, None, false)
            .await
            .unwrap();
        assert_eq!(listed.unconfirmed.len(), 0);
        machine.workers_done();
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// D60: the copy follows the Revision the rollback made, which runs, and not
    /// one that somebody pushed meanwhile: that one is still unseen, so the
    /// next push is refused as stale.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_copy_follows_the_rollback_and_not_a_push_made_meanwhile() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (_, copy) = machine.installed(&mut link).await;
        write_config(&copy, "app.env", b"A=runs\n");
        push_waited(&mut link, &copy).await;
        let made = (newest_revision(&mut link).await, pushed_number(&copy));
        write_config(&copy, "app.env", b"A=theirs\n");
        push_waited(&mut link, &copy).await;

        let after = config::follow_rollback(&mut link, &copy, made)
            .await
            .unwrap();
        assert!(matches!(after, AfterRollback::Follows(now) if now.base == made.1));
        assert_eq!(pushed_number(&copy), made.1);
        let file = copy.path(&ConfigName::new("app.env").unwrap());
        assert_eq!(std::fs::read(&file).unwrap(), b"A=runs\n");

        write_config(&copy, "app.env", b"A=mine\n");
        let installation = bound(&mut link).await;
        let push = Push {
            wait: true,
            ..Push::default()
        };
        let answer = config::push(&mut link, &copy, &installation, push)
            .await
            .unwrap();
        let state = format!("{:?}", answer.operation.operation.state);
        assert!(state.contains("was pushed since"), "{state}");
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// Write a config of the copy as an editor does.
    fn write_config(copy: &LocalCopy, name: &str, bytes: &[u8]) {
        std::fs::write(copy.path(&ConfigName::new(name).unwrap()), bytes).unwrap();
    }

    /// Raises a command's interrupt where a person might press Ctrl-C.
    #[derive(Debug, Default)]
    struct CtrlC {
        interrupt: Interrupt,
        at: Mutex<Option<At>>,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum At {
        Upload,
        Submission,
        /// While an accepted operation has not ended.
        Wait,
        /// Once an operation ended, before the next one.
        End,
    }
    impl CtrlC {
        fn press(&self, at: At) {
            if *self.at.lock().unwrap() == Some(at) {
                self.interrupt.raise();
            }
        }
    }
    impl OperationObserver for CtrlC {
        fn uploading(&self, _: OperationId) {
            self.press(At::Upload);
        }
        fn submitting(&self, _: OperationId) {
            self.press(At::Submission);
        }
        fn updated(&self, view: &vsdeploy_protocol::OperationView) {
            self.press(if view.finished_at.is_some() {
                At::End
            } else {
                At::Wait
            });
        }
    }
    fn interrupted_at(link: Link, at: At) -> Link {
        let person = CtrlC {
            at: Mutex::new(Some(at)),
            ..CtrlC::default()
        };
        let interrupt = person.interrupt.clone();
        link.observed(Arc::new(person)).interruptible(interrupt)
    }

    /// An interrupted command says how far its operation got, from what
    /// the command itself knows and not from what was drawn.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_interrupted_command_says_how_far_it_got() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (_, copy) = machine.installed(&mut link).await;
        let installation = bound(&mut link).await;
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
        let _held = hold_workers(&machine.home());
        for at in [At::Upload, At::Submission, At::Wait] {
            let before = machine.tickets().list(true).unwrap().tickets.len();
            let (link, _thread) = machine.link().await;
            let mut link = interrupted_at(link, at);
            let push = Push {
                wait: true,
                ..Push::default()
            };
            let error = config::push(&mut link, &copy, &installation, push.clone())
                .await
                .unwrap_err();
            let sent = machine.tickets().list(true).unwrap().tickets.len() - before;
            match (at, &error) {
                (At::Upload, WorkspaceError::UploadInterrupted) => assert_eq!(sent, 0),
                (At::Submission, WorkspaceError::SubmissionInterrupted(sent)) => {
                    assert!(machine.tickets().holds(sent.id));
                }
                (
                    At::Wait,
                    WorkspaceError::Detached {
                        id,
                        last: Some(last),
                        ..
                    },
                ) => {
                    assert_eq!(*id, last.operation);
                }
                _ => panic!("{at:?}: {error}"),
            }
        }
    }

    /// The change of port `app.http`, or none.
    fn settings(host: Option<&str>) -> SettingsInput {
        let port = host.map(|host| Setting::Port {
            service: "app".parse().unwrap(),
            port: "http".parse().unwrap(),
            host: Some(host.parse().unwrap()),
        });
        port.into_iter().collect::<SettingsChange>().into()
    }

    fn next(basis: Basis, port: &str, then: Then) -> NextRevision {
        NextRevision {
            basis,
            settings: settings(Some(port)),
            then,
            options: PromoteOptions::default(),
        }
    }

    /// What a person does at the question before a Promote.
    enum Answered<'a> {
        Yes,
        No,
        /// Raises the interrupt of the link.
        CtrlC(&'a Interrupt),
    }

    async fn push_waited(link: &mut Link, copy: &LocalCopy) {
        let installation = bound(link).await;
        let push = Push {
            wait: true,
            ..Push::default()
        };
        config::push(link, copy, &installation, push).await.unwrap();
    }

    /// `running` as it is, stopped, and before its first deploy.
    fn a_change_is_deployed_where_something_runs(running: &InstallationSummary) {
        assert_eq!(Then::after_change(running, false), Then::DeployChange);
        assert_eq!(Then::after_change(running, true), Then::Keep);
        let mut stopped = running.clone();
        stopped.run_intent = RunIntent::Stopped;
        let mut new = running.clone();
        new.active = None;
        for idle in [stopped, new] {
            assert_eq!(Then::after_change(&idle, false), Then::Keep);
        }
    }

    /// Make the Revision and answer the question before its Promote.
    async fn offered(
        link: &mut Link,
        copy: Option<&LocalCopy>,
        next: NextRevision,
        answered: Answered<'_>,
    ) -> vsdeploy_workspace::Result<deploy::DeployView> {
        let installation = bound(link).await;
        let answer = async |_: &vsdeploy_protocol::PlanView| match &answered {
            Answered::Yes => Ok(()),
            Answered::No => Err(WorkspaceError::NotConfirmed("no".into())),
            Answered::CtrlC(interrupt) => {
                interrupt.raise();
                std::future::pending().await
            }
        };
        deploy::configure(link, (&installation, copy), next, answer).await
    }

    /// A Release and a port deployed without the copy: "no" or Ctrl-C leaves nothing
    /// of them, neither at the server nor in the copy; "yes" takes the copy
    /// along, so the next push goes on from it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_declined_change_leaves_nothing_and_an_accepted_one_takes_the_copy_along() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (first, copy) = machine.installed(&mut link).await;
        push_waited(&mut link, &copy).await;
        let installation = bound(&mut link).await;
        let second = machine.published(&mut link, None).await;
        deploy_with(&machine.home(), CheckMode::Pass);
        let before = copy.state().unwrap();
        let interrupt = Interrupt::default();
        for (answered, code) in [
            (Answered::No, Some("not_confirmed")),
            (Answered::CtrlC(&interrupt), Some("wait_interrupted")),
            (Answered::Yes, None),
        ] {
            // An interrupt that was raised stays so: each command has its own.
            link = link.interruptible(match code {
                Some(_) => interrupt.clone(),
                None => Interrupt::default(),
            });
            let basis = Basis::of_deploy(&mut link, &installation, Some(&copy), Some(second));
            let next = next(basis.await.unwrap(), "8080", Then::Deploy);
            let done = offered(&mut link, Some(&copy), next, answered).await;
            let id = bound(&mut link).await.id;
            let detail = vsdeploy_workspace::settings::of(&mut link, id)
                .await
                .unwrap();
            let newest = detail.latest_revision.unwrap();
            let state = copy.state().unwrap();
            assert!(copy.unpushed().unwrap().is_empty());
            if code.is_none() {
                assert_eq!(done.unwrap().steps.len(), 4);
                assert_eq!((newest.release, state.release), (second, second));
                assert_eq!(state.base.unwrap().number, newest.number);
                assert!(detail.summary.active.is_some());
                a_change_is_deployed_where_something_runs(&detail.summary);
            } else {
                assert_eq!(Then::after_change(&detail.summary, false), Then::Keep);
                assert_eq!(Some(done.unwrap_err().code()), code);
                link = link.interruptible(Interrupt::default());
                assert_eq!(newest.release, first);
                assert_eq!((state.base, state.release), (before.base, before.release));
                assert!(detail.settings.values.is_empty());
                assert!(detail.summary.prepared.is_none());
            }
        }
        // Another port, and nobody has to pull before the next push.
        let next = next(Basis::NEWEST, "8081", Then::DeployChange);
        offered(&mut link, None, next, Answered::Yes).await.unwrap();
        push_waited(&mut link, &copy).await;
        assert!(copy.unpushed().unwrap().is_empty());
        assert_eq!(
            Some(pushed_number(&copy)),
            bound(&mut link).await.newest_number
        );
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// A chain interrupted at its question ends there with the steps that
    /// ran, and a prune with what it removed; neither submits more.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_interrupted_chain_has_the_steps_that_ran() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (_, copy) = machine.installed(&mut link).await;
        for _ in 0..2 {
            machine.published(&mut link, None).await;
        }
        let installation = bound(&mut link).await;
        let push = Push {
            wait: true,
            ..Push::default()
        };
        config::push(&mut link, &copy, &installation, push.clone())
            .await
            .unwrap();
        deploy_with(&machine.home(), CheckMode::Pass);
        let interrupt = Interrupt::default();
        let mut link = link.interruptible(interrupt.clone());
        let deployable = newest(&mut link, &copy).await.unwrap();
        let unanswered = async |_: &vsdeploy_protocol::PlanView| {
            interrupt.raise();
            std::future::pending().await
        };
        let options = PromoteOptions::default();
        let error = deploy::deploy(&mut link, &deployable, options, unanswered)
            .await
            .unwrap_err();
        let (cause, steps) = error.parts();
        assert!(
            matches!(cause, WorkspaceError::Interrupted { .. }),
            "{error}"
        );
        let kinds: Vec<_> = steps.iter().map(|step| step.operation.kind).collect();
        assert_eq!(kinds, [OperationKind::Prepare, OperationKind::Check]);
        assert!(link.close().await.is_ok());
        thread.join().unwrap();

        let (link, _thread) = machine.link().await;
        let mut link = interrupted_at(link, At::End);
        let error = pruning::release_prune(&mut link, 0, async |_| Ok(true))
            .await
            .unwrap_err();
        let (cause, steps) = error.parts();
        assert!(
            matches!(cause, WorkspaceError::Interrupted { .. }),
            "{error}"
        );
        assert_eq!(steps.len(), 1, "one of two unused Releases is removed");
        assert!(error.to_string().starts_with("prune stopped: "), "{error}");
    }

    /// D33: an outcome a list learns moves the context like one that was
    /// waited for, and is not asked about again.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_outcome_learned_by_a_list_moves_the_context() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (_, copy) = machine.installed(&mut link).await;
        let installation = bound(&mut link).await;
        let journal = machine.working_copy().journal().unwrap();
        journal.create().unwrap();
        let context = Context::of(link.target().clone(), link.endpoint().store());
        let mut link = link.recorded_in(journal.clone());
        link.record(context);
        config::push(&mut link, &copy, &installation, Push::default())
            .await
            .unwrap();
        machine.workers_done();
        let top = || journal.read().unwrap().unwrap().top().unwrap().clone();
        assert_eq!((top().revision, top().learned), (None, false));
        let limit = vsdeploy_protocol::PageLimit::new(10).unwrap();
        history::operation_history(&mut link, None, limit, None, false)
            .await
            .unwrap();
        assert_eq!(top().revision.unwrap().number, RevisionNumber::FIRST);
        assert!(top().learned);
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    async fn newest(link: &mut Link, copy: &LocalCopy) -> Result<Deployable, WorkspaceError> {
        let installation = bound(link).await;
        Deployable::newest(link, &installation, Some(copy)).await
    }

    /// D30, D33: what a push or a publish that was not waited for changes
    /// in the copy is learned before a command decides by the copy. While
    /// it runs, the command stops and names it; once it has ended, the next
    /// push stands on its Revision and a deploy sees the Release to push.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_command_learns_its_own_operations_before_it_decides_by_the_copy() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (_, copy) = machine.installed(&mut link).await;
        let installation = bound(&mut link).await;
        let held = hold_workers(&machine.home());
        let first = config::push(&mut link, &copy, &installation, Push::default())
            .await
            .unwrap();
        let first = first.operation.operation.operation;
        let again = config::push(&mut link, &copy, &installation, Push::default()).await;
        let pulled = config::pull(&mut link, &copy, None, false).await;
        for refused in [
            again.unwrap_err(),
            pulled.unwrap_err(),
            newest(&mut link, &copy).await.unwrap_err(),
        ] {
            assert_eq!(refused.code(), "busy");
            assert!(refused.to_string().contains(&first.to_string()));
        }
        drop(held);
        machine.workers_done();
        write_config(&copy, "app.env", b"TOKEN=2\n");
        let waited = Push {
            wait: true,
            ..Push::default()
        };
        let second = config::push(&mut link, &copy, &installation, waited)
            .await
            .unwrap();
        assert!(operations::succeeded(&second.operation.operation));
        assert_eq!(
            copy.state().unwrap().base.unwrap().number,
            RevisionNumber::new(2)
        );
        let deployable = newest(&mut link, &copy).await.unwrap();
        assert_eq!(deployable.revision().label.number, RevisionNumber::new(2));

        // A publish nobody waited for: its Release is not in Revision 2.
        publish_unwaited(&machine, &mut link, &copy).await;
        let refused = newest(&mut link, &copy).await.unwrap_err();
        assert!(
            matches!(&refused, WorkspaceError::UnpushedChanges { changed, .. } if changed.release),
            "{refused}"
        );
        // Told to take it as it is, the newest Revision is taken.
        Deployable::newest(&mut link, &installation, None)
            .await
            .unwrap();
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// A Revision where there is none has the Project's newest Release, the next
    /// ones the Release of the newest Revision, and a Release that is named counts for
    /// all. Nothing of the copy may be missing on the server, but for the
    /// Release where one is named.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_deploy_knows_what_it_makes_its_revision_from() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (first, copy) = machine.installed(&mut link).await;
        let new = bound(&mut link).await;
        let refused = Basis::of_deploy(&mut link, &new, Some(&copy), None).await;
        assert_eq!(refused.unwrap_err().code(), "unpushed_changes");
        let basis = Basis::of_deploy(&mut link, &new, None, None).await;
        assert_eq!(basis.unwrap().release(), Some(first));
        push_waited(&mut link, &copy).await;
        let second = machine.published(&mut link, Some(&copy)).await;
        let installation = bound(&mut link).await;
        // `new` was read before the Revision: what the server has now counts.
        let basis = Basis::of_deploy(&mut link, &new, None, None).await;
        assert_eq!(basis.unwrap().release(), None);
        let copy = Some(&copy);
        let refused = Basis::of_deploy(&mut link, &installation, copy, None).await;
        assert_eq!(refused.unwrap_err().code(), "unpushed_changes");
        for (copy, named) in [(None, None), (copy, Some(first)), (copy, Some(second))] {
            let basis = Basis::of_deploy(&mut link, &installation, copy, named).await;
            assert_eq!(basis.unwrap().release(), named);
        }
        // Its number stays when the only Revision is removed (D29).
        let removal = RevisionRemove {
            installation: installation.id,
            revision: newest_revision(&mut link).await,
            prepared: false,
        };
        let removed = link.run(removal, true).await.unwrap();
        assert!(operations::succeeded(&removed.operation));
        let basis = Basis::of_deploy(&mut link, &installation, None, None).await;
        assert_eq!(basis.unwrap().release(), Some(second));
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// An outcome that cannot be recorded in the copy is no "nothing
    /// changed": the command stops instead of deciding by the old copy.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_copy_behind_an_outcome_is_not_decided_by() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (_, copy) = machine.installed(&mut link).await;
        let installation = bound(&mut link).await;
        config::push(&mut link, &copy, &installation, Push::default())
            .await
            .unwrap();
        machine.workers_done();
        let state = copy.directory().with_extension("toml");
        std::fs::write(&state, "schema = ").unwrap();
        let refused = newest(&mut link, &copy).await.unwrap_err();
        assert!(
            matches!(refused, WorkspaceError::CopyBehind { .. }),
            "{refused}"
        );
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// A file the Release does not declare is named before anything is
    /// uploaded or submitted.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_push_refuses_files_the_release_does_not_declare() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (_, copy) = machine.installed(&mut link).await;
        let installation = bound(&mut link).await;
        write_config(&copy, ".app.env.swp", b"x");
        let sent = machine.tickets().list(true).unwrap().tickets.len();
        let refused = config::push(&mut link, &copy, &installation, Push::default())
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "configuration_copy");
        assert!(refused.to_string().contains(".app.env.swp"), "{refused}");
        assert_eq!(machine.tickets().list(true).unwrap().tickets.len(), sent);
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// The outcome of a push learned through another Remote that names the
    /// same Store changes the copy the push was sent from, under the Target
    /// of its ticket, not a copy of the Target the outcome was learned on.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_outcome_learned_through_another_target_changes_the_copy_it_was_sent_from() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (_, copy) = machine.installed(&mut link).await;
        let installation = bound(&mut link).await;
        let sent = config::push(&mut link, &copy, &installation, Push::default())
            .await
            .unwrap();
        let id = sent.operation.operation.operation;
        machine.workers_done();
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
        let (mut alias, thread) = machine.link_ending("alias/main", b"").await;
        let learned = operations::show(&mut alias, id, true).await.unwrap();
        assert!(operations::succeeded(&learned.operation));
        let base = copy.state().unwrap().base.unwrap();
        assert_eq!(base.number, RevisionNumber::FIRST);
        assert_eq!(machine.tickets().load(id).unwrap().effect, None);
        let elsewhere = machine
            .working_copy()
            .copy(
                &"alias/main".parse().unwrap(),
                installation.id,
                &installation.name,
            )
            .unwrap();
        assert_eq!(elsewhere.load().unwrap(), None, "no copy of the alias");
        assert!(alias.close().await.is_ok());
        thread.join().unwrap();
    }

    /// D31, the update path: a publish makes the copy a person works on
    /// follow the new Release once its outcome is learned, so the copy has
    /// an unpushed change until it is pushed for that Release.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_publish_makes_the_copy_a_person_works_on_follow_the_new_release() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (first, copy) = machine.installed(&mut link).await;
        let installation = bound(&mut link).await;
        let push = Push {
            wait: true,
            ..Push::default()
        };
        config::push(&mut link, &copy, &installation, push.clone())
            .await
            .unwrap();
        assert!(copy.unpushed().unwrap().is_empty());
        // A publish that names no copy leaves every copy alone.
        let second = machine.published(&mut link, None).await;
        assert_eq!(copy.state().unwrap().release, first);
        let third = machine.published(&mut link, Some(&copy)).await;
        assert_ne!(second, third);
        let state = copy.state().unwrap();
        assert_eq!(state.release, third);
        assert_eq!(state.base.unwrap().release, first, "the base stays");
        let changes = copy.unpushed().unwrap();
        assert!(changes.release && changes.files.is_empty());
        let open = machine.tickets().list(false).unwrap().tickets;
        assert!(open.iter().all(|ticket| ticket.effect.is_none()));
        // The push for the new Release clears the change.
        let installation = bound(&mut link).await;
        config::push(&mut link, &copy, &installation, push.clone())
            .await
            .unwrap();
        assert!(copy.unpushed().unwrap().is_empty());
        assert_eq!(copy.state().unwrap().base.unwrap().release, third);
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// D27c: a refusal marks the ticket with the server's code and message
    /// and is never deleted; another attempt of a submission is counted
    /// before it is sent and answers the same operation.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_ticket_records_a_refusal_and_every_attempt() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        machine.installed(&mut link).await;
        let refused = pruning::release_remove(&mut link, ReleaseId::generate(), false)
            .await
            .unwrap_err();
        assert_eq!(refused.target(), Some(link.target()));
        let WorkspaceError::NotAccepted { code, message, .. } = &refused else {
            panic!("expected a refusal, got {refused}");
        };
        assert_eq!(*code, ErrorCode::NotFound);
        let listed = machine.tickets().list(true).unwrap().tickets;
        let marked = listed.iter().find(|ticket| ticket.is_refused()).unwrap();
        let TicketState::Refused {
            message: recorded, ..
        } = &marked.state
        else {
            panic!("the ticket is refused");
        };
        assert_eq!(recorded, message);

        let installation = bound(&mut link).await;
        let stop = Stop {
            installation: installation.id,
        };
        let mut sending = link.begin(stop.into()).await.unwrap();
        assert!(
            !machine.tickets().holds(sending.operation()),
            "not sent yet"
        );
        let first = link.attempt(&mut sending).await.unwrap();
        let second = link.attempt(&mut sending).await.unwrap();
        assert_eq!(first.operation, second.operation);
        let ticket = machine.tickets().load(sending.operation()).unwrap();
        assert_eq!(ticket.attempts, 2);
        assert_eq!(ticket.state, TicketState::Accepted);
        machine.workers_done();
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// A submission is sent only through a link to the Store, Project and
    /// Target it was prepared for: its ticket names them, and its content
    /// was put there. Another Store that holds the same Project and is
    /// reached under the same Target name must not receive it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_submission_goes_only_where_it_was_prepared_for() {
        let staging = Machine::new();
        let mut production = Machine::new();
        production.project = staging.project;
        let (mut prepared_on, first) = staging.link().await;
        let (mut other, second) = production.link().await;
        assert_eq!(prepared_on.target(), other.target());
        let stop = Stop {
            installation: vsdeploy_domain::InstallationId::generate(),
        };
        let mut sending = prepared_on.begin(stop.into()).await.unwrap();
        let refused = other.attempt(&mut sending).await.unwrap_err();
        assert!(
            matches!(refused, WorkspaceError::ForeignSubmission { .. }),
            "{refused}"
        );
        assert_eq!(refused.code(), "foreign_submission");
        // Nothing was sent and nothing recorded, on either side.
        assert_eq!(sending.ticket().attempts, 0);
        assert!(!production.tickets().holds(sending.operation()));
        let limit = vsdeploy_protocol::PageLimit::new(10).unwrap();
        let history = history::operation_history(&mut other, None, limit, None, true)
            .await
            .unwrap();
        assert!(history.operations.is_empty() && history.unconfirmed.is_empty());
        // The same submission still goes where it belongs.
        let answered = prepared_on.attempt(&mut sending).await.unwrap_err();
        assert!(
            matches!(answered, WorkspaceError::NotAccepted { .. }),
            "the right server answers it: {answered}"
        );
        assert!(prepared_on.close().await.is_ok());
        assert!(other.close().await.is_ok());
        first.join().unwrap();
        second.join().unwrap();
    }

    /// Send a publish that names `copy` and is not waited for.
    async fn publish_unwaited(
        machine: &Machine,
        link: &mut Link,
        copy: &LocalCopy,
    ) -> vsdeploy_domain::OperationId {
        let archive = source_archive(machine.project);
        let path = machine.directory.path().join("archive.tar");
        std::fs::write(&path, &archive).unwrap();
        let publication = releases::Publication {
            project_name: "fixture".parse().unwrap(),
            package: Payload::of(&archive).unwrap(),
            archive: &path,
        };
        let publish = releases::Publish {
            follows: Some(copy),
            ..releases::Publish::default()
        };
        let sent = releases::publish(link, publication, publish).await.unwrap();
        machine.workers_done();
        sent.operation.operation
    }

    /// D31, D33: an outcome learned late does not undo what the copy was
    /// put on since. A publish that finished long ago must not move the
    /// copy back from a newer Release, and a push must not either.
    #[tokio::test(flavor = "multi_thread")]
    async fn outcomes_learned_late_never_move_a_copy_back() {
        let machine = Machine::new();
        let (link, thread) = machine.link().await;
        let notes = Arc::new(Notes::default());
        let mut link = link.observed(notes.clone());
        let (first, copy) = machine.installed(&mut link).await;
        let installation = bound(&mut link).await;
        let waited = Push {
            wait: true,
            ..Push::default()
        };
        config::push(&mut link, &copy, &installation, waited)
            .await
            .unwrap();
        // Release 2 is published and nobody learns it; Release 3 is.
        let early = publish_unwaited(&machine, &mut link, &copy).await;
        let third = machine.published(&mut link, Some(&copy)).await;
        assert_eq!(copy.state().unwrap().release, third);
        notes.taken();
        let learned = operations::show(&mut link, early, true).await.unwrap();
        assert!(operations::succeeded(&learned.operation));
        assert_eq!(
            copy.state().unwrap().release,
            third,
            "not back to Release 2"
        );
        let told = notes.taken();
        assert!(
            matches!(told.as_slice(), [LocalNote::MovedOn { .. }]),
            "{told:?}"
        );
        assert_eq!(machine.tickets().load(early).unwrap().effect, None);

        // A push for Release 3 is sent and nobody learns it; then Release 4
        // is published and the copy follows it.
        let installation = bound(&mut link).await;
        let sent = config::push(&mut link, &copy, &installation, Push::default())
            .await
            .unwrap();
        machine.workers_done();
        let fourth = machine.published(&mut link, Some(&copy)).await;
        assert_eq!(copy.state().unwrap().release, fourth);
        let push = sent.operation.operation.operation;
        operations::show(&mut link, push, true).await.unwrap();
        let state = copy.state().unwrap();
        let base = state.base.unwrap();
        assert_eq!((base.number, base.release), (RevisionNumber::new(2), third));
        assert_eq!(state.release, fourth, "not back to Release 3");
        assert!(
            copy.unpushed().unwrap().release,
            "Release 4 is still to push"
        );
        assert_ne!(first, fourth);
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// D33: when what an outcome changes here cannot be written, the
    /// operation's answer stands, the person is told, and the effect stays
    /// in the ticket until a command that learns the outcome applies it.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_effect_that_cannot_be_applied_is_told_and_tried_again() {
        let machine = Machine::new();
        let (link, thread) = machine.link().await;
        let notes = Arc::new(Notes::default());
        let mut link = link.observed(notes.clone());
        let (_, copy) = machine.installed(&mut link).await;
        let installation = bound(&mut link).await;
        let sent = config::push(&mut link, &copy, &installation, Push::default())
            .await
            .unwrap();
        let push = sent.operation.operation.operation;
        machine.workers_done();
        // The copy's state cannot be read when the outcome is learned.
        let state = copy.directory().with_extension("toml");
        let intact = std::fs::read(&state).unwrap();
        std::fs::write(&state, "schema = ").unwrap();
        let learned = operations::show(&mut link, push, true).await.unwrap();
        assert!(
            operations::succeeded(&learned.operation),
            "the answer stands"
        );
        let told = notes.taken();
        assert!(
            matches!(told.as_slice(), [LocalNote::Unapplied { .. }]),
            "{told:?}"
        );
        assert!(machine.tickets().load(push).unwrap().effect.is_some());
        // Once it can be written, the next command that learns it applies it.
        std::fs::write(&state, intact).unwrap();
        assert_eq!(copy.state().unwrap().base, None);
        let limit = vsdeploy_protocol::PageLimit::new(10).unwrap();
        history::operation_history(&mut link, None, limit, None, false)
            .await
            .unwrap();
        let base = copy.state().unwrap().base.unwrap();
        assert_eq!(base.number, RevisionNumber::FIRST);
        assert_eq!(machine.tickets().load(push).unwrap().effect, None);
        assert!(matches!(
            notes.taken().as_slice(),
            [LocalNote::Pushed { .. }]
        ));
        // Learning it once more changes and tells nothing.
        operations::show(&mut link, push, true).await.unwrap();
        let left = notes.taken();
        assert!(left.is_empty(), "{left:?}");
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// An outcome the command already holds is its answer whatever the
    /// closing of the session says.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_survives_a_session_that_does_not_end_cleanly() {
        let machine = Machine::new();
        // The Project exists on the server once it has a Release.
        let (mut link, thread) = machine.link().await;
        machine.published(&mut link, None).await;
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
        let (mut link, thread) = machine.link_ending("box/main", &[0xff; 64]).await;
        let name: vsdeploy_domain::InstallationName = "main".parse().unwrap();
        let created = installations::create(&mut link, name, settings(None), true)
            .await
            .unwrap();
        assert!(operations::succeeded(&created.operation));
        let operation = created.operation.operation;
        let answer = link.answer(created);
        assert!(
            link.close().await.is_err(),
            "the server wrote after the session"
        );
        assert_eq!(answer.target.to_string(), "box/main");
        thread.join().unwrap();
        // The ticket says the same to a later command.
        let ticket = machine.tickets().load(operation).unwrap();
        assert_eq!(ticket.state, TicketState::Accepted);
    }

    /// A session cut while a command submits leaves the outcome unknown, one
    /// cut before it sends nothing: each error names the operation, and its
    /// ticket stays pending, so a later command can find out.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_session_cut_at_a_submission_says_what_is_known_of_it() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        machine.published(&mut link, None).await;
        assert!(link.close().await.is_ok());
        thread.join().unwrap();

        let submitting = |request: &ClientRequest| matches!(request, ClientRequest::Submit(_));
        let (mut link, thread) = machine.link_cut_at(submitting).await;
        let mut create = async |name: &str| {
            let created =
                installations::create(&mut link, name.parse().unwrap(), settings(None), true).await;
            created.unwrap_err()
        };
        let error = create("one").await;
        let WorkspaceError::SubmissionUnknown { sent, source } = &error else {
            panic!("{error:?}");
        };
        assert!(matches!(**source, WorkspaceError::Lost(_)), "{source:?}");
        assert_eq!(sent.kind, OperationKind::InstallationCreate);
        assert_eq!(error.target().unwrap().to_string(), "box/main");
        let again = create("two").await;
        let WorkspaceError::SubmissionNotSent { sent: unsent, .. } = &again else {
            panic!("{again:?}");
        };
        for id in [sent.id, unsent.id] {
            let ticket = machine.tickets().load(id).unwrap();
            assert!(matches!(ticket.state, TicketState::Pending), "{ticket:?}");
        }
        drop(link);
        thread.join().unwrap();
    }

    /// The whole log of a finished operation was read when the session is
    /// lost asking for its status: the answer is the log and the state it
    /// came with, not an error.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_complete_log_survives_a_session_lost_before_the_status() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        machine.published(&mut link, None).await;
        let listed = machine.tickets().list(false).unwrap();
        let publish = listed.tickets.last().unwrap().operation;
        assert!(link.close().await.is_ok());
        thread.join().unwrap();

        let (mut link, thread) = machine
            .link_cut_at(|request| matches!(request, ClientRequest::Status { .. }))
            .await;
        let mut log = Vec::new();
        let mut sink = |bytes: &[u8]| {
            log.extend_from_slice(bytes);
            Ok(())
        };
        let answer = history::operation_log(&mut link, publish, false, &mut sink)
            .await
            .unwrap();
        assert_eq!(answer.operation.operation, publish);
        assert!(operations::succeeded(&answer.operation));
        assert!(answer.operation.finished_at.is_some());
        drop(link);
        thread.join().unwrap();
    }
}
