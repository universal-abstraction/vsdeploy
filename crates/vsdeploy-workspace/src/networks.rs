//! The networks of a Target's Store. They belong to no Project, so a command
//! about them needs a Target and no working copy.
use crate::{error::Result, link::Link, operations::OperationAnswer};
use vsdeploy_domain::{
    NetworkId, NetworkName,
    operation::command::{NetworkCreate, NetworkRemove},
};
use vsdeploy_protocol::{NetworkList, NetworkPage, NetworkShow, NetworkSummary, PageLimit};

pub async fn create(link: &mut Link, name: NetworkName, wait: bool) -> Result<OperationAnswer> {
    link.run(NetworkCreate { name }, wait).await
}

/// The networks that are not removed, by name, after `after`.
pub async fn list(
    link: &mut Link,
    limit: PageLimit,
    after: Option<NetworkName>,
) -> Result<NetworkPage> {
    Ok(link.ask(NetworkList { limit, after }).await?.0)
}

pub async fn show(link: &mut Link, name: NetworkName) -> Result<NetworkSummary> {
    Ok(link.ask(NetworkShow { name }).await?.0)
}

/// Remove a network; repeating it finishes a removal that was interrupted.
pub async fn remove(link: &mut Link, network: NetworkId, wait: bool) -> Result<OperationAnswer> {
    link.run(NetworkRemove { network }, wait).await
}
