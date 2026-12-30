//! The mutation path end to end without SSH (D33): a `Link` over a session
//! with the server core in the same process, whose workers run as threads
//! with a fake backend. Covers what the path records before it sends, what
//! it marks from the answer, and how config files go along.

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
        operation::{OperationKind, OperationResult, OperationState, command::Stop},
        payload::Payload,
        settings::{Setting, SettingsChange, SettingsInput},
    };
    use vsdeploy_protocol::{
        ClientRequest, ErrorCode, InstallationSelector, InstallationSummary, OperationList,
        PageLimit, selector::Lookup,
    };
    use vsdeploy_workspace::{
        WorkspaceError,
        config::{self, Declared, Source},
        deploy::{self, NextRevision, PromoteOptions, Then},
        history, installations,
        interrupt::Interrupt,
        link::{Endpoint, Link},
        operations::{self, OperationObserver},
        pruning, references, releases,
        remote::Remotes,
        status,
        target::InstallationOn,
        ticket::{TicketState, Tickets},
        workdir::{
            WorkingCopy,
            context::Context,
            copy::{CopyError, LocalCopy},
        },
    };

    /// The newest commands of the Project.
    fn first_page() -> OperationList {
        OperationList {
            installation: None,
            limit: PageLimit::new(10).unwrap(),
            before: None,
            steps: false,
        }
    }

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

        /// Publish the Project's sources and learn the outcome.
        async fn published(&self, link: &mut Link) -> ReleaseId {
            let archive = source_archive(self.project);
            let path = self.directory.path().join("archive.tar");
            std::fs::write(&path, &archive).unwrap();
            let publication = releases::Publication {
                project_name: "fixture".parse().unwrap(),
                package: Payload::of(&archive).unwrap(),
                archive: &path,
            };
            let publish = releases::Publish::default();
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

        /// A published Release and an Installation `main` whose files here
        /// are the Release's examples.
        async fn installed(&self, link: &mut Link) -> (ReleaseId, LocalCopy) {
            let release = self.published(link).await;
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
            let examples = Source::Release(release);
            let view = config::pull(link, &copy, &examples, None, false).await;
            assert_eq!(view.unwrap().files, [app_env()]);
            (release, copy)
        }
    }

    fn app_env() -> ConfigName {
        "app.env".parse().unwrap()
    }

    /// The files edited here, as the server's files are now.
    async fn edits(link: &mut Link, copy: &LocalCopy) -> Vec<ConfigName> {
        let files = config::refresh(link, copy).await.unwrap();
        files.standing.edits()
    }

    /// The files edited here on their way into a new version of the installed
    /// Release, or of the first one.
    async fn carried(
        link: &mut Link,
        copy: &LocalCopy,
        then: Then,
    ) -> vsdeploy_workspace::Result<NextRevision> {
        let files = config::refresh(link, copy).await?;
        let release = match files.over.release {
            Some(release) => release,
            None => config::newest_release(link).await?,
        };
        let declared = Declared::by(link, release).await?;
        let carried = config::carry(copy, &files, &declared)?;
        Ok(NextRevision {
            published: None,
            release: Some(release),
            files: Some(carried),
            settings: settings(None),
            then,
            options: PromoteOptions::default(),
        })
    }

    /// Send the files edited here and go on with them.
    async fn send(
        link: &mut Link,
        copy: &LocalCopy,
        then: Then,
    ) -> vsdeploy_workspace::Result<deploy::DeployView> {
        let next = carried(link, copy, then).await?;
        offered(link, Some(copy), next, Answered::Yes).await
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

    /// D67: files are edits until they are installed; the ticket of each step
    /// says that the server has it.
    #[tokio::test(flavor = "multi_thread")]
    async fn files_are_edits_until_they_are_installed() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (_, copy) = machine.installed(&mut link).await;
        assert_eq!(edits(&mut link, &copy).await, [app_env()]);
        deploy_with(&machine.home(), CheckMode::Pass);
        let done = send(&mut link, &copy, Then::Deploy).await.unwrap();
        assert_eq!(edits(&mut link, &copy).await, []);
        for step in &done.steps {
            let ticket = machine.tickets().load(step.operation.operation).unwrap();
            assert_eq!(ticket.attempts, 1);
            assert_eq!(ticket.state, TicketState::Accepted);
        }
        // Prepared only, it is not installed.
        write_config(&copy, "app.env", b"A=prepared\n");
        let done = send(&mut link, &copy, Then::PrepareChange).await.unwrap();
        assert!(done.prepared());
        assert_eq!(edits(&mut link, &copy).await, [app_env()]);
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// What an editor saved is refused once another version of the file was
    /// installed under it, for its text may be the one from before.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_edit_over_a_version_made_meanwhile_is_refused() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (release, copy) = machine.installed(&mut link).await;
        write_config(&copy, "app.env", b"A=runs\n");
        send(&mut link, &copy, Then::Keep).await.unwrap();
        let none = std::collections::BTreeMap::new();
        let editing = config::edit(&mut link, &copy, None, &none).await.unwrap();
        assert_eq!(editing.started, None, "the file is here");
        std::fs::write(&editing.path, "A=edited\n").unwrap();
        assert!(config::edited(&copy, &editing).unwrap());

        let examples = Source::Release(release);
        let refused = config::pull(&mut link, &copy, &examples, None, false).await;
        assert_eq!(refused.unwrap_err().code(), "unpushed_changes");
        config::pull(&mut link, &copy, &examples, None, true)
            .await
            .unwrap();
        write_config(&copy, "app.env", b"A=theirs\n");
        send(&mut link, &copy, Then::Keep).await.unwrap();
        std::fs::write(&editing.path, "A=old text\n").unwrap();
        let refused = config::edited(&copy, &editing).unwrap_err();
        assert!(
            matches!(
                refused,
                WorkspaceError::Copy(CopyError::ReplacedWhileEdited { .. })
            ),
            "{refused}"
        );

        // On a new machine a file starts from the server's, not from the
        // example.
        let elsewhere = tempfile::tempdir().unwrap();
        let new = WorkingCopy::new(elsewhere.path().to_path_buf(), machine.project).unwrap();
        let installation = bound(&mut link).await;
        let new = new
            .copy(link.target(), installation.id, &installation.name)
            .unwrap();
        let examples = [(app_env(), b"A=CHANGEME\n".to_vec())].into();
        let editing = config::edit(&mut link, &new, None, &examples)
            .await
            .unwrap();
        assert_eq!(editing.started, Some(config::StartedFrom::Installed));
        assert_eq!(std::fs::read(&editing.path).unwrap(), b"A=theirs\n");
        assert!(!config::edited(&new, &editing).unwrap());
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// Another machine's change: a file without an edit follows it, an
    /// edited one stops until a person looked, also when the change came
    /// between the comparison and the submission.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_changed_at_both_ends_is_not_sent() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (_, copy) = machine.installed(&mut link).await;
        deploy_with(&machine.home(), CheckMode::Pass);
        send(&mut link, &copy, Then::Deploy).await.unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let installation = bound(&mut link).await;
        let theirs = WorkingCopy::new(elsewhere.path().to_path_buf(), machine.project)
            .unwrap()
            .copy(link.target(), installation.id, &installation.name)
            .unwrap();
        config::pull(&mut link, &theirs, &Source::Installed, None, false)
            .await
            .unwrap();
        write_config(&theirs, "app.env", b"A=theirs\n");
        send(&mut link, &theirs, Then::DeployChange).await.unwrap();

        let side = compared(&mut link, &copy).await;
        assert_eq!(side.behind, [app_env()]);
        assert_eq!(edits(&mut link, &copy).await, []);
        let file = copy.path(&app_env());
        assert_eq!(std::fs::read(&file).unwrap(), b"A=theirs\n");

        write_config(&copy, "app.env", b"A=mine\n");
        let next = carried(&mut link, &copy, Then::DeployChange).await.unwrap();
        write_config(&theirs, "app.env", b"A=theirs again\n");
        send(&mut link, &theirs, Then::DeployChange).await.unwrap();
        let before = newest_revision(&mut link).await;
        let refused = offered(&mut link, Some(&copy), next, Answered::Yes).await;
        assert_eq!(refused.unwrap_err().code(), "operation_failed");
        assert_eq!(newest_revision(&mut link).await, before);
        assert_eq!(std::fs::read(&file).unwrap(), b"A=mine\n");
        let side = compared(&mut link, &copy).await;
        assert_eq!((side.conflicts, side.edited), (vec![app_env()], vec![]));
        let refused = send(&mut link, &copy, Then::DeployChange).await;
        assert_eq!(refused.unwrap_err().code(), "changed_on_server");
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// What `status` says of the files here.
    async fn compared(link: &mut Link, copy: &LocalCopy) -> status::Compared {
        let side = status::copy(link, copy).await;
        let Ok(status::CopySide::Present(side)) = side else {
            panic!("the files are there: {side:?}");
        };
        side.compared.unwrap()
    }

    /// What a person is told before it hurts: a value an example left open,
    /// a file the Release does not have, and a name that is taken.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_open_value_an_unknown_file_and_a_taken_name_are_told() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (_, copy) = machine.installed(&mut link).await;
        for (text, line) in [
            (&b"# CHANGEME below\nA=1\nB=CHANGEME\n"[..], Some(3)),
            (b"# CHANGEME below\nA=1\nB=2\n", None),
        ] {
            write_config(&copy, "app.env", text);
            let next = carried(&mut link, &copy, Then::Keep).await.unwrap();
            let expected: Vec<_> = line.map(|line| (app_env(), line)).into_iter().collect();
            assert_eq!(next.files.unwrap().placeholders(), expected);
        }
        write_config(&copy, ".app.env.swp", b"x");
        let next = carried(&mut link, &copy, Then::Keep).await.unwrap();
        let files = next.files.unwrap();
        assert_eq!(files.edited, [app_env()]);
        assert_eq!(files.left, [".app.env.swp".parse().unwrap()]);
        let taken = installations::name_free(&mut link, &"main".parse().unwrap()).await;
        let error = taken.unwrap_err().to_string();
        assert!(error.ends_with("an Installation named main exists already"));
        installations::name_free(&mut link, &"other".parse().unwrap())
            .await
            .unwrap();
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
        for (age, absent) in [(0, false), (2 * 60 * 60 * 1000, true), (0, true)] {
            machine
                .tickets()
                .transact(id, |ticket| {
                    let created = ticket.created_at.unix_millis() - age;
                    ticket.created_at = vsdeploy_domain::Timestamp::from_unix_millis(created);
                    true
                })
                .unwrap();
            let listed = history::operation_history(&mut link, first_page(), false)
                .await
                .unwrap();
            let told: Vec<_> = listed.unconfirmed.iter().map(|t| t.operation).collect();
            assert_eq!(told, [id]);
            assert_eq!(machine.tickets().load(id).unwrap().absent, absent);
        }
        // The server has it after all.
        assert!(!machine.tickets().confirm(id).unwrap().absent);
        let listed = history::operation_history(&mut link, first_page(), false)
            .await
            .unwrap();
        assert_eq!(listed.unconfirmed.len(), 0);
        machine.workers_done();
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
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
        let _held = hold_workers(&machine.home());
        for at in [At::Upload, At::Submission, At::Wait] {
            let before = machine.tickets().list(true).unwrap().tickets.len();
            let (link, _thread) = machine.link().await;
            let mut link = interrupted_at(link, at);
            let error = send(&mut link, &copy, Then::Keep).await.unwrap_err();
            let (error, _) = error.parts();
            let sent = machine.tickets().list(true).unwrap().tickets.len() - before;
            match (at, error) {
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

    /// A change without files, of `release` or the installed one.
    fn next(release: Option<ReleaseId>, port: &str, then: Then) -> NextRevision {
        NextRevision {
            published: None,
            release,
            files: None,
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

    /// `running` as it is, stopped, and before its first deploy.
    fn a_change_is_deployed_where_something_runs(link: &Link, running: &InstallationSummary) {
        let on = InstallationOn {
            target: link.target().clone(),
            project: None,
            name: running.name.clone(),
        };
        let then = |of: &InstallationSummary, how| Then::after_change(&on, of, how);
        let mut stopped = running.clone();
        stopped.run_intent = RunIntent::Stopped;
        let mut new = running.clone();
        new.active = None;
        for (of, (hold, asked), wanted) in [
            (running, (false, false), Then::DeployChange),
            (running, (true, false), Then::PrepareChange),
            (&stopped, (false, true), Then::DeployChange),
            (&stopped, (true, false), Then::PrepareChange),
            (&new, (false, false), Then::Keep),
        ] {
            assert_eq!(then(of, (hold, asked)).unwrap(), wanted);
        }
        let refused = then(&stopped, (false, false)).unwrap_err();
        assert_eq!(refused.code(), "stopped");
    }

    /// Make the Revision and answer the question before its Promote.
    async fn offered(
        link: &mut Link,
        copy: Option<&LocalCopy>,
        next: NextRevision,
        answered: Answered<'_>,
    ) -> vsdeploy_workspace::Result<deploy::DeployView> {
        let installation = bound(link).await;
        let answer = async |_: &vsdeploy_protocol::PlanView, _: &deploy::Standing| match &answered {
            Answered::Yes => Ok(()),
            Answered::No => Err(WorkspaceError::NotConfirmed("no".into())),
            Answered::CtrlC(interrupt) => {
                interrupt.raise();
                std::future::pending().await
            }
        };
        deploy::configure(link, (&installation, copy), next, answer).await
    }

    /// Files, a Release and a port in one change: "no" or Ctrl-C leaves
    /// nothing of them at the server and the edit here; "yes" installs them.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_declined_change_leaves_only_the_edit() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (first, copy) = machine.installed(&mut link).await;
        deploy_with(&machine.home(), CheckMode::Pass);
        send(&mut link, &copy, Then::Deploy).await.unwrap();
        let second = machine.published(&mut link).await;
        write_config(&copy, "app.env", b"A=2\n");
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
            let files = config::refresh(&mut link, &copy).await.unwrap();
            let declared = Declared::by(&mut link, second).await.unwrap();
            let files = config::carry(&copy, &files, &declared);
            let next = NextRevision {
                files: Some(files.unwrap()),
                ..next(Some(second), "8080", Then::Deploy)
            };
            let done = offered(&mut link, Some(&copy), next, answered).await;
            link = link.interruptible(Interrupt::default());
            let id = bound(&mut link).await.id;
            let detail = vsdeploy_workspace::settings::of(&mut link, id)
                .await
                .unwrap();
            let newest = detail.latest_revision.unwrap();
            if code.is_none() {
                assert_eq!(done.unwrap().steps.len(), 4);
                assert_eq!(newest.release, second);
                assert_eq!(edits(&mut link, &copy).await, []);
                a_change_is_deployed_where_something_runs(&link, &detail.summary);
            } else {
                assert_eq!(Some(done.unwrap_err().code()), code);
                assert_eq!(newest.release, first);
                assert_eq!(edits(&mut link, &copy).await, [app_env()]);
                assert!(detail.settings.values.is_empty());
                assert!(detail.summary.prepared.is_none());
            }
        }
        // Another port, and nobody has to pull before the next change.
        let next = next(None, "8081", Then::DeployChange);
        offered(&mut link, None, next, Answered::Yes).await.unwrap();
        write_config(&copy, "app.env", b"A=3\n");
        send(&mut link, &copy, Then::DeployChange).await.unwrap();
        assert_eq!(edits(&mut link, &copy).await, []);
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    /// The Release a deploy names is what runs after it, whoever switched to
    /// another one since the command looked, and what is there already is
    /// not made again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_named_release_is_the_one_deployed() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (first, copy) = machine.installed(&mut link).await;
        deploy_with(&machine.home(), CheckMode::Pass);
        send(&mut link, &copy, Then::Deploy).await.unwrap();
        let named = || NextRevision {
            settings: settings(None),
            options: PromoteOptions {
                allow_downgrade: true,
                allow_rolled_back: true,
                ..PromoteOptions::default()
            },
            ..next(Some(first), "8080", Then::Deploy)
        };
        let done = offered(&mut link, None, named(), Answered::Yes).await;
        let kinds: Vec<_> = done.unwrap().steps.iter().map(kind).collect();
        let again = [
            OperationKind::Prepare,
            OperationKind::Check,
            OperationKind::Promote,
        ];
        assert_eq!(kinds, again);
        let second = machine.published(&mut link).await;
        let other = next(Some(second), "8081", Then::Deploy);
        offered(&mut link, None, other, Answered::Yes)
            .await
            .unwrap();
        offered(&mut link, None, named(), Answered::Yes)
            .await
            .unwrap();
        let id = bound(&mut link).await.id;
        let detail = vsdeploy_workspace::settings::of(&mut link, id).await;
        assert_eq!(detail.unwrap().summary.active.unwrap().release, first);
        assert!(link.close().await.is_ok());
        thread.join().unwrap();
    }

    fn kind(step: &vsdeploy_workspace::operations::OperationAnswer) -> OperationKind {
        step.operation.kind
    }

    /// A chain interrupted at its question ends there with the steps that
    /// ran, and a prune with what it removed; neither submits more.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_interrupted_chain_has_the_steps_that_ran() {
        let machine = Machine::new();
        let (mut link, thread) = machine.link().await;
        let (_, copy) = machine.installed(&mut link).await;
        for _ in 0..2 {
            machine.published(&mut link).await;
        }
        send(&mut link, &copy, Then::Keep).await.unwrap();
        deploy_with(&machine.home(), CheckMode::Pass);
        let interrupt = Interrupt::default();
        let mut link = link.interruptible(interrupt.clone());
        let unchanged = NextRevision {
            settings: settings(None),
            ..next(None, "8080", Then::Deploy)
        };
        let error = offered(&mut link, None, unchanged, Answered::CtrlC(&interrupt))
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
        send(&mut link, &copy, Then::Keep).await.unwrap();
        let installation = bound(&mut link).await;
        let source = deploy::CopyOf {
            revision: newest_revision(&mut link).await,
            newest: installation.newest_number.unwrap(),
        };
        let journal = machine.working_copy().journal().unwrap();
        journal.create().unwrap();
        let context = Context::of(link.target().clone(), link.endpoint().store());
        let mut link = link.recorded_in(journal.clone());
        link.record(context);
        deploy::revision_copy(&mut link, installation.id, source, false)
            .await
            .unwrap();
        machine.workers_done();
        let top = || journal.read().unwrap().unwrap().top().unwrap().clone();
        assert_eq!((top().revision, top().learned), (None, false));
        history::operation_history(&mut link, first_page(), false)
            .await
            .unwrap();
        assert_eq!(top().revision.unwrap().number, RevisionNumber::new(2));
        assert!(top().learned);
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
        let history = history::operation_history(&mut other, first_page(), true)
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

    /// An outcome the command already holds is its answer whatever the
    /// closing of the session says.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_survives_a_session_that_does_not_end_cleanly() {
        let machine = Machine::new();
        // The Project exists on the server once it has a Release.
        let (mut link, thread) = machine.link().await;
        machine.published(&mut link).await;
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
        machine.published(&mut link).await;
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
        machine.published(&mut link).await;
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
