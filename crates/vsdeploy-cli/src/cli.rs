//! The command tree (D34, docs/contracts/cli-arguments.md). Clap owns the
//! syntax; each family's arguments and handlers are in `crate::commands`.
//! A command has at most one positional argument, the object it or its
//! group is named after; where it acts is `-t` and `-i`, declared once in
//! `crate::options`.
#![allow(
    clippy::doc_markdown,
    reason = "the doc comments of clap types are help text, printed as written"
)]
use crate::{
    again::Again,
    commands::{
        config::ConfigCommand,
        context::ContextCommand,
        deploy::{
            ControlArgs, DeployArgs, LogsArgs, PlanArgs, PrepareArgs, PromoteArgs, RollbackArgs,
        },
        exec::ExecArgs,
        installation::InstallationCommand,
        network::NetworkCommand,
        once::RunArgs,
        operation::OperationCommand,
        project::ProjectCommand,
        release::ReleaseCommand,
        remote::RemoteCommand,
        revision::RevisionCommand,
        setup::{ServerCommand, StoreCommand, VersionArgs},
        status::StatusArgs,
    },
    options::Shared,
    output::Format,
    render::unknown_column,
};
use clap::{ArgMatches, FromArgMatches, Parser, Subcommand};
use vsdeploy_workspace::deploy::Chain;

/// Deploys you can see, check and undo, on your own server over SSH
#[derive(Parser)]
#[command(name = "vsd", version)]
pub(crate) struct Cli {
    /// The shared options of the command, read by [`Cli::from_matches`].
    #[arg(skip)]
    pub(crate) shared: Shared,
    /// The line it was read from.
    #[arg(skip)]
    pub(crate) typed: Again,
    #[command(subcommand)]
    pub(crate) command: Command,
}

impl Cli {
    /// The command and its shared options (`crate::options`), as `command`
    /// parsed them.
    pub(crate) fn from_matches(
        command: &clap::Command,
        matches: &ArgMatches,
    ) -> Result<Self, clap::Error> {
        let mut cli = Self::from_arg_matches(matches)?;
        cli.shared = Shared::of(matches);
        cli.typed = Again::of(command, matches);
        Ok(cli)
    }

    pub(crate) fn format(&self) -> Format {
        self.shared.format()
    }

    /// What clap cannot tell: `-o id` only for a command that creates,
    /// chooses or lists objects, and only the columns a list has
    /// (docs/contracts/cli-output.md). Refused before anything runs.
    pub(crate) fn check(&self) -> Result<(), String> {
        self.check_format()?;
        let (Some(asked), Some(list)) = (&self.shared.columns, self.shared.list) else {
            return Ok(());
        };
        let known = list.columns();
        match unknown_column(asked, &known) {
            Some(name) => Err(format!(
                "no column {name}; this list has {}",
                known.join(", ")
            )),
            None => Ok(()),
        }
    }

    fn check_format(&self) -> Result<(), String> {
        let followed = if let Command::Logs(logs) = &self.command {
            logs.follows().then_some("logs")
        } else if let Command::Operation { command } = &self.command {
            command.follows().then_some("operation log")
        } else {
            None
        };
        if let Some(command) = followed
            && self.format() != Format::Text
        {
            return Err(format!(
                "{command} --follow prints the lines as they come; it takes no -o"
            ));
        }
        if let Command::Exec(args) = &self.command
            && !args.history
            && self.format() != Format::Text
        {
            return Err(
                "vsd exec prints what the command prints; -o goes with --history".to_owned(),
            );
        }
        if self.format() != Format::Id || self.command.prints_id() {
            return Ok(());
        }
        Err("this command prints no ID; use -o text or -o json".to_owned())
    }
}

/// The commands of `vsd`, in the order and sections of its help
/// (`crate::help::SECTIONS`).
#[derive(Subcommand)]
pub(crate) enum Command {
    /// List and show the Remote profiles of this machine
    ///
    /// A Remote is a profile file, ~/.config/vsdeploy/remotes/NAME.toml
    /// ($XDG_CONFIG_HOME/vsdeploy/remotes/NAME.toml), that says how to reach
    /// one server account over SSH and which Stores it holds. These commands
    /// read the files only: they contact no server and change nothing.
    #[command(after_help = "\
Examples:
  vsd remote list
  vsd remote show box
  vsd remote example      # a commented profile, to save as NAME.toml")]
    Remote {
        #[command(subcommand)]
        command: RemoteCommand,
    },

    /// Install or upgrade vsd-server on a Remote
    ///
    /// A Remote is a profile file, ~/.config/vsdeploy/remotes/NAME.toml
    /// ($XDG_CONFIG_HOME/vsdeploy/remotes/NAME.toml), that says how to reach
    /// one server account over SSH. Write it first; a field left out comes
    /// from the OpenSSH configuration, so `host` may be a Host of
    /// ~/.ssh/config. `vsd remote example` prints a commented profile.
    #[command(after_help = "\
A minimal profile, with sudo (SSH as an administrator, then `sudo -n -u vsd`):
  schema = 2
  [connection]
  host = \"my-server\"
  [access]
  mode = \"sudo\"
  runtime_user = \"vsd\"
  [server]
  binary = \"/usr/local/bin/vsd-server\"

With direct, SSH with a key as the runtime account itself, the [access] table is
  [access]
  mode = \"direct\"

Then, once per server and Store:
  vsd server install box        # prints the commands an administrator runs there
  vsd store init box/main       # a new Store: prints the [stores.main] entry to add
  vsd store show -t box/main    # a Store that exists: prints the same entry
  vsd doctor -t box/main        # checks the host for that Store")]
    Server {
        #[command(subcommand)]
        command: ServerCommand,
    },

    /// Create and show Stores of a Remote
    Store {
        #[command(subcommand)]
        command: StoreCommand,
    },

    /// Initialize Projects and inspect local sources
    ///
    /// `init` creates identity and a minimal manifest in an existing
    /// directory; `scaffold` creates a complete example in a new directory.
    /// Git is optional. `check` and `files` run locally without SSH or
    /// builds; `bundle` captures a source archive.
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },

    /// Show and choose where this working copy's commands act
    ///
    /// The context is a journal of where the commands of this working copy
    /// acted, newest first: a Target and under it an Installation, a
    /// Release, a Revision and the last operation. A command takes from its
    /// top what the command line and the environment (VSD_TARGET,
    /// VSD_INSTALLATION) do not say. Every mutation the server accepts
    /// moves it; a read never does. `@` in place of a value takes it from
    /// the newest entry that fits what the command names, `@0` from the
    /// top, `@N` from the entry `vsd context list` shows as N. It is kept in
    /// .vsd/context.toml, private to this working copy.
    #[command(after_help = "Examples:\n  vsd context use box/main\n  \
                            vsd context use -i staging\n  vsd context list\n  \
                            vsd context use @3      (an earlier entry)\n  \
                            vsd context use -       (the entry before this one)")]
    Context {
        #[command(subcommand)]
        command: Option<ContextCommand>,
    },

    /// Publish, list, show, remove and prune Releases
    Release {
        #[command(subcommand)]
        command: ReleaseCommand,
    },

    /// Create, change, list, show and remove Installations on a Target
    ///
    /// The installation config is the Installation's own: on which port of
    /// the server each port of the Release is published, and which network
    /// of the server each network of the Release is. The server keeps it in
    /// every Revision; `edit` and `set` change it.
    ///
    /// An Installation is named by its name, its ID or a prefix of its ID
    /// (4 or more hex digits); names are unique among the
    /// Project's Installations that are not removed. Removal deletes its
    /// resources, its Revisions and their configuration on the server; an
    /// interrupted removal is repeated.
    Installation {
        #[command(subcommand)]
        command: InstallationCommand,
    },

    /// Create, list, show and remove networks between Installations
    ///
    /// The services of an Installation reach each other by name in a network
    /// of their own, which no other Installation can reach. A network of the
    /// Store connects chosen services of several Installations: such as a
    /// tunnel or a proxy that forwards to applications installed apart. It
    /// belongs to no Project, so these commands run in any directory.
    #[command(after_help = "Examples:\n  vsd network create edge -t box/main\n  \
                            vsd network list")]
    Network {
        #[command(subcommand)]
        command: NetworkCommand,
    },

    /// Edit the config files of an Installation here and apply them
    ///
    /// The files are in .vsd/config/REMOTE/STORE/INSTALLATION/ of the working
    /// copy (private, never in Git). `edit` opens one in $VISUAL, else
    /// $EDITOR, else vi; `apply` makes a new version with every file edited
    /// here and switches to it; `pull` takes the installed files, those of a
    /// Revision or the examples. An edit is a file that differs from the
    /// installed one: `vsd deploy` takes edits along, `vsd status` names them.
    #[command(after_help = "Examples:\n  vsd config edit settings.json --apply\n  \
                            vsd config apply\n  vsd config pull -i staging")]
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },

    /// Make a new version and switch to it
    ///
    /// The new Revision is made over the installed one: with the code in the
    /// directory, or the Release named with --release, the config files
    /// edited here and what --port, --network, --alias and --settings change.
    /// Code that no Release has yet is published first. The command renders
    /// the Plan, runs the Release's checks against it and, once they
    /// pass, stops the running version and starts the new one. Nothing runs
    /// differently before the Promote, and that is where a confirmation is
    /// asked.
    #[command(
        after_help = "Examples:\n  vsd deploy                                  (the code here)\n  \
                            vsd deploy -i staging --restart db\n  \
                            vsd deploy --release 5 -t prod/main -i web --yes\n  \
                            vsd deploy --publish --yes                  (the code here, in a script)\n\n\
                            To go back to an earlier Revision use `vsd rollback`."
    )]
    Deploy(DeployArgs),

    /// Go back to an earlier Revision: deploy a copy of it as the newest
    ///
    /// Without REVISION it takes the Revision that ran before the one that
    /// runs now. The Revision is copied (its Release, configuration and
    /// settings; no file is uploaded), and the copy is prepared, checked and
    /// promoted. What runs afterwards is the Installation's newest Revision,
    /// so the next version is made over it, and its Release is the
    /// baseline the following deploys are compared with.
    #[command(after_help = "Examples:\n  vsd rollback\n  \
                            vsd rollback 4      (its number from `vsd revision list`)\n\n\
                            A Revision goes back whole: its code, files, ports and networks. For\n\
                            older code with the files and ports of now:\n  \
                            vsd deploy --release 3 --allow-downgrade")]
    Rollback(RollbackArgs),

    /// Show what runs, what is prepared and what is not deployed
    ///
    /// Puts side by side what the server has of the Installation (the active
    /// Revision and its state, the prepared one, the newest Revision and the
    /// newest Release) and which config files here have edits. When the server
    /// does not answer, it shows the local files and exits 1. `vsd installation show` lists the services.
    ///
    /// Outside a Project directory, and with --all, it is a tree of every
    /// Project on every server the Remote profiles list; -t narrows it to
    /// one Store. A server that does not answer keeps its line, with the
    /// reason, and the command exits 1. PROJECT/INSTALLATION shows one of
    /// them from any directory.
    #[command(
        after_help = "Examples:\n  vsd status\n  vsd status --all --depth server\n  vsd status -d5\n  \
                            vsd status app/staging\n  vsd status -t box/main -i staging"
    )]
    Status(StatusArgs),

    /// Start the active Plan again and wait until it is ready
    Start(ControlArgs),

    /// Stop every service; the Installation stays down after a reboot
    Stop(ControlArgs),

    /// Stop and start every service and wait until it is ready
    Restart(ControlArgs),

    /// Print the newest log lines of an Installation's services
    ///
    /// Shows the application's output and what went wrong with its services
    /// (a failed exit, a kill, out of memory, a timeout, a failing health
    /// check). -v adds every start, stop, restart and health change; -vv
    /// shows every journal line as it is; --failures shows only what went
    /// wrong.
    #[command(after_help = "Examples:\n  vsd logs --lines 50\n  \
                            vsd logs -i staging --service api --service worker --since 10m\n  \
                            vsd logs --stderr --grep 'Traceback|ERROR'\n  \
                            vsd logs --failures --since 1h\n  \
                            vsd logs -v --since 2026-11-24T18:45:00Z")]
    Logs(LogsArgs),

    /// Run a command inside a running service
    ///
    /// The command joins the container that serves right now: it sees its
    /// files, volumes, environment and network, shares its limits, and ends
    /// with it when the service stops or a deploy replaces it. What it
    /// changes outside volumes is gone with the container.
    ///
    /// On a terminal the command gets one, and without COMMAND it is `sh`.
    /// Elsewhere input, output and errors pass through unchanged. The exit
    /// status is the command's own; 125 says that vsd failed, and why is on
    /// standard error. When vsd is interrupted or the connection is lost, the
    /// server ends the command.
    ///
    /// The server records who ran a command, in which service and when, but
    /// not the command itself: --history shows it.
    #[command(after_help = "Examples:\n  vsd exec app\n  \
                            vsd exec db psql -U app\n  \
                            vsd exec -i shop/staging app python manage.py shell\n  \
                            vsd exec db pg_dump -U app app > dump.sql\n  \
                            vsd exec db psql -U app < fix.sql\n  \
                            vsd exec app sh -c 'ls /data | wc -l'\n  \
                            vsd exec --history")]
    Exec(ExecArgs),

    /// Run a command once in a new container of a service
    ///
    /// For a migration or another task that needs the application's image and
    /// data, also while the application is stopped. The container has what the
    /// service of the active version has (image, user, environment, configs,
    /// volumes, networks, limits), but publishes no port, and is removed when
    /// the command ends. The service itself is not touched: if it runs, both
    /// use the volumes at once.
    ///
    /// It is an operation: other changes of the Installation wait until it
    /// ends, its log keeps the output (up to 16 MiB of text), and it goes on
    /// when the connection is lost. Ctrl-C ends the wait, not the command:
    /// `vsd operation cancel` does that. The command has no input; `vsd exec`
    /// gives one.
    ///
    /// The exit status is the command's own; 124 says that it was ended at
    /// --timeout, 125 that vsd failed, 130 that the wait was interrupted.
    #[command(after_help = "Examples:\n  vsd run app ./manage.py migrate\n  \
                            vsd run -i shop/staging app rake db:seed\n  \
                            vsd run --timeout 6h --no-wait app ./reindex\n  \
                            vsd run db sh -c 'du -sh /var/lib/postgresql/data'")]
    Run(RunArgs),

    /// List, show, remove and prune Revisions
    #[command(
        after_help = "Examples:\n  vsd revision list\n  vsd revision show 4\n  \
                            vsd revision rm 4\n  \
                            vsd revision prune --keep 5 --dry-run"
    )]
    Revision {
        #[command(subcommand)]
        command: RevisionCommand,
    },

    /// List operations, read their logs, show and cancel them
    #[command(after_help = "Examples:\n  vsd operation list\n  \
                            vsd operation list -i staging --limit 50\n  \
                            vsd operation show --wait\n  vsd operation log 3f9c2a1b --follow")]
    Operation {
        #[command(subcommand)]
        command: OperationCommand,
    },

    /// Make a new version as `deploy` does, and only prepare it
    ///
    /// Takes the options of `vsd deploy`. The Plan is rendered and nothing
    /// runs differently; `vsd check` and `vsd promote` go on with it. One
    /// version waits for each Installation: it takes the place of the one
    /// before, and `--drop` leaves none.
    #[command(
        after_help = "Examples:\n  vsd prepare\n  vsd prepare --revision 4\n  \
                            vsd prepare --drop"
    )]
    Prepare(PrepareArgs),

    /// Run the Release's checks against the prepared Plan
    Check(PlanArgs),

    /// Stop the running version and start the checked Plan
    Promote(PromoteArgs),

    /// Check what vsd needs of the Target's host, changing nothing
    ///
    /// Asks vsd-server for its version, then for what the Store's backend
    /// and the Store need of the host. Each line says what was found and,
    /// when it is not in order, what to do.
    /// Exits 1 when a check found a problem.
    #[command(after_help = "Examples:\n  vsd doctor\n  vsd doctor -t box/main")]
    Doctor(VersionArgs),

    /// Show the client's version and the version of the Target's server
    Version(VersionArgs),
}

impl Command {
    /// `--verbose` of a command that runs checks: the output of the checks
    /// that passed, too (D40).
    pub(crate) fn verbose_checks(&self) -> bool {
        match self {
            Self::Deploy(args) => args.verbose,
            Self::Rollback(args) => args.verbose,
            Self::Check(args) => args.verbose,
            Self::Prepare(_)
            | Self::Promote(_)
            | Self::Start(_)
            | Self::Stop(_)
            | Self::Restart(_)
            | Self::Logs(_)
            | Self::Exec(_)
            | Self::Run(_)
            | Self::Status(_)
            | Self::Release { .. }
            | Self::Installation { .. }
            | Self::Network { .. }
            | Self::Config { .. }
            | Self::Revision { .. }
            | Self::Operation { .. }
            | Self::Project { .. }
            | Self::Context { .. }
            | Self::Remote { .. }
            | Self::Server { .. }
            | Self::Store { .. }
            | Self::Version(_)
            | Self::Doctor(_) => false,
        }
    }

    /// The chain of operations this command runs, if it is one (D11).
    pub(crate) fn chain(&self) -> Option<Chain> {
        match self {
            Self::Deploy(_) => Some(Chain::Deploy),
            Self::Rollback(_) => Some(Chain::Rollback),
            Self::Installation {
                command: InstallationCommand::Edit { .. } | InstallationCommand::Set { .. },
            } => Some(Chain::Configure),
            Self::Config {
                command: ConfigCommand::Apply { .. } | ConfigCommand::Edit { apply: true, .. },
            } => Some(Chain::Apply),
            Self::Release {
                command: ReleaseCommand::Prune { .. },
            }
            | Self::Revision {
                command: RevisionCommand::Prune { .. },
            } => Some(Chain::Prune),
            Self::Prepare(args) => args.makes_a_version().then_some(Chain::Prepare),
            Self::Check(_)
            | Self::Promote(_)
            | Self::Start(_)
            | Self::Stop(_)
            | Self::Restart(_)
            | Self::Logs(_)
            | Self::Exec(_)
            | Self::Run(_)
            | Self::Status(_)
            | Self::Release { .. }
            | Self::Installation { .. }
            | Self::Network { .. }
            | Self::Config { .. }
            | Self::Revision { .. }
            | Self::Operation { .. }
            | Self::Project { .. }
            | Self::Context { .. }
            | Self::Remote { .. }
            | Self::Server { .. }
            | Self::Store { .. }
            | Self::Version(_)
            | Self::Doctor(_) => None,
        }
    }

    /// Whether `-o id` has something to print for this command.
    fn prints_id(&self) -> bool {
        match self {
            Self::Deploy(_)
            | Self::Prepare(_)
            | Self::Check(_)
            | Self::Promote(_)
            | Self::Rollback(_)
            | Self::Start(_)
            | Self::Stop(_)
            | Self::Restart(_)
            | Self::Run(_)
            | Self::Release { .. }
            | Self::Installation { .. }
            | Self::Revision { .. }
            | Self::Store { .. } => true,
            Self::Project { command } => command.prints_id(),
            Self::Config { command } => command.prints_id(),
            Self::Operation { command } => command.prints_id(),
            Self::Logs(_)
            | Self::Exec(_)
            | Self::Status(_)
            | Self::Network { .. }
            | Self::Context { .. }
            | Self::Remote { .. }
            | Self::Server { .. }
            | Self::Version(_)
            | Self::Doctor(_) => false,
        }
    }
}
