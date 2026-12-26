//! The networks of a Target's Store. They belong to no Project, so a command
//! about them needs a Target and no working copy.
use crate::{error::Result, link::Link, operations::OperationAnswer};
use std::collections::BTreeSet;
use vsdeploy_domain::{
    LogicalName, NetworkId, NetworkName,
    network::NetworkMember,
    operation::command::{NetworkCreate, NetworkRemove},
};
use vsdeploy_protocol::{NetworkDetail, NetworkList, NetworkPage, NetworkShow, PageLimit};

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

pub async fn show(link: &mut Link, name: NetworkName) -> Result<NetworkDetail> {
    Ok(link.ask(NetworkShow { name }).await?.0)
}

/// Which of `names` another service has on the network already, and which one
/// has it. Two services by one name would share the traffic, so the server
/// refuses that ([`vsdeploy_domain::attachment::check_names`]); whoever asks
/// for names asks for another one here.
pub fn taken<'a>(
    network: &'a NetworkDetail,
    names: &'a BTreeSet<LogicalName>,
) -> Option<(&'a LogicalName, &'a NetworkMember)> {
    names.iter().find_map(|name| {
        let mut members = network.members.iter();
        let member = members.find(|member| member.aliases.contains(name))?;
        Some((name, member))
    })
}

/// Remove a network; repeating it finishes a removal that was interrupted.
pub async fn remove(link: &mut Link, network: NetworkId, wait: bool) -> Result<OperationAnswer> {
    link.run(NetworkRemove { network }, wait).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsdeploy_domain::{InstallationId, installation::Lifecycle};
    use vsdeploy_protocol::NetworkSummary;

    #[test]
    fn a_name_another_service_has_is_found_with_its_owner() {
        let names = |names: &[&str]| -> BTreeSet<LogicalName> {
            names.iter().map(|name| name.parse().unwrap()).collect()
        };
        let member = |service: &str, aliases: &[&str]| NetworkMember {
            project: "shop".parse().unwrap(),
            installation: InstallationId::generate(),
            installation_name: "main".parse().unwrap(),
            service: service.parse().unwrap(),
            aliases: names(aliases),
            prepared: false,
        };
        let network = NetworkDetail {
            summary: NetworkSummary {
                id: NetworkId::generate(),
                name: "edge".parse().unwrap(),
                lifecycle: Lifecycle::Active,
                created_at: None,
            },
            members: vec![member("proxy", &[]), member("app", &["web", "api"])],
        };
        // A service that only calls others takes no name, not even its own.
        assert_eq!(taken(&network, &names(&["proxy", "blog"])), None);
        let wanted = names(&["blog", "web"]);
        let (name, owner) = taken(&network, &wanted).unwrap();
        assert_eq!((name.as_str(), owner.service.as_str()), ("web", "app"));
    }
}
