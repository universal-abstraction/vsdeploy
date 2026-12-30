//! What a person can do about a refusal, in the terms of the rule that
//! refuses. How it is done (a command, an option, a button) belongs to the
//! front end, so the core never says it.
use crate::{
    OperationId, ProjectId, ProjectName, ReleaseSequence,
    settings::HostBinding,
    value::{ConfigName, InstallationName, LogicalName, NetworkName, RevisionNumber},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Remedy {
    /// Make the network in the Store.
    CreateNetwork(NetworkName),
    /// Take the services that use it off the network, or remove their
    /// Installations.
    DisconnectMembers,
    /// Say for each network of the Release which one of the Store it is, or
    /// that the Installation stays out of it.
    AnswerNetworks(Vec<LogicalName>),
    /// Let a service of the Project declare the network, and publish that.
    DeclareNetwork(LogicalName),
    /// Publish another port of the Release where this one was, or close it.
    MovePort {
        service: LogicalName,
        port: LogicalName,
        host: HostBinding,
    },
    /// Take another port, or drop the prepared version of this other
    /// Installation, which keeps it.
    DropPrepared {
        project: ProjectName,
        id: ProjectId,
        installation: InstallationName,
    },
    /// Give a service another name on the network.
    ChooseAlias,
    /// Keep the values of the server, or send those of the file over them.
    ChooseSettings,
    /// Send the file of the newest commit, or this one over it.
    SendNewestFile,
    /// Get the history that tells which commit is newer, or send the file
    /// whatever its age.
    FetchHistory,
    /// Deploy the Revision that waits, or remove it. No rule asks for it since
    /// 0.10.0 (D66); operations of older servers have it.
    SettleRevision(RevisionNumber),
    /// Deploy a Release with a fix, or allow the code that was left.
    AllowRolledBack,
    /// Allow an older Release.
    AllowDowngrade,
    /// Allow the deploy to stop and start this service.
    AllowRestart(LogicalName),
    /// Fill in the config the Release requires and send it.
    AddConfig(ConfigName),
    /// Compare the files with what is installed now.
    PullFirst,
    /// Wait for the operation that keeps the Installation busy, or cancel it.
    WaitFor(OperationId),
    /// Look at what runs now.
    LookAtWhatRuns,
    CreateInstallation(InstallationName),
    PublishRelease,
    PushConfig,
    Prepare,
    /// Take this Release, which is deployed, or allow
    /// the code that was left.
    PushForRelease(ReleaseSequence),
    /// Stop the application and start it again as it was deployed.
    Restart,
    /// Start the application, or run the command in a container of its own.
    StartOrRunOnce(LogicalName),
}
