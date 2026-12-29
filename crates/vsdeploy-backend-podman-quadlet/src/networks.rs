//! The networks a Plan's containers join. Each has one description, from
//! which come the `.network` file that lets systemd make it after a reboot
//! and the `podman network create` before a start: its unit stays active when
//! the network itself is gone, and would not make it again.
use crate::{
    native::{INSTALLATION_LABEL, NETWORK_LABEL, Native, STORE_LABEL},
    render::{NativePlan, UnitText},
    runtime::{owned, running_services, stop_units, succeed},
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use vsdeploy_backend::{BackendError, NativeCommand, Work};
use vsdeploy_domain::{InstallationId, LogicalName, NetworkId, attachment::Attachment, plan::Plan};

/// The extension of a network's unit file.
pub(crate) const EXTENSION: &str = ".network";

/// Podman drops what comes from any other of its networks, also from one
/// that has no such option itself.
const ISOLATE: (&str, &str) = ("isolate", "strict");

/// How long the stop of a network's unit may take: it runs nothing.
const UNIT_STOP: Duration = Duration::from_secs(30);

/// One network as vsd makes it.
pub(crate) struct Network {
    /// Its unit file's name without the extension. Every Installation has its
    /// own file for a network of the Store: systemd stops what requires a
    /// unit with it, and that is never another Installation.
    stem: String,
    name: String,
    /// It has no way out, and its resolver answers no outside name. A
    /// service has that on its Installation's open network; with two, Podman
    /// would pick either as its default route.
    internal: bool,
    labels: [(&'static str, String); 2],
}

/// How a network on the host compares with its description.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Found {
    Missing,
    Current,
    /// Made by vsd before 0.9.0: other Installations reach its containers by
    /// address.
    Open,
}

/// One entry of `podman network ls`.
#[derive(Deserialize)]
struct Listed {
    name: String,
    #[serde(default)]
    labels: Option<BTreeMap<String, String>>,
    #[serde(default)]
    options: Option<BTreeMap<String, String>>,
    #[serde(default)]
    internal: bool,
}
impl Listed {
    fn isolated(&self) -> bool {
        let (option, value) = ISOLATE;
        self.options
            .as_ref()
            .and_then(|options| options.get(option))
            .is_some_and(|found| found == value)
    }

    /// Refuse one of a name of vsd's that vsd did not make.
    fn ours(&self, labels: &[(&str, String)]) -> Result<(), BackendError> {
        if self
            .labels
            .as_ref()
            .is_some_and(|found| owned(found, labels))
        {
            return Ok(());
        }
        Err(BackendError::refused(format!(
            "network {} exists without vsd's labels; it is neither used nor removed",
            self.name
        )))
    }
}

impl Network {
    /// The private network of an Installation.
    fn of_installation(native: &Native, installation: InstallationId) -> Self {
        let name = native.installation(installation);
        Self {
            stem: name.clone(),
            name,
            internal: false,
            labels: [
                (STORE_LABEL, native.store.to_string()),
                (INSTALLATION_LABEL, installation.to_string()),
            ],
        }
    }

    /// The network on which the services of an Installation meet when some
    /// of them must not reach the internet (D57). Those are on no other of
    /// the Installation; the rest also stays on the open one, its way out.
    fn closed(native: &Native, installation: InstallationId) -> Self {
        let name = format!("{}-closed", native.installation(installation));
        Self {
            stem: name.clone(),
            name,
            internal: true,
            ..Self::of_installation(native, installation)
        }
    }

    /// A network of the Store, as a member Installation has it.
    fn of_store(native: &Native, installation: InstallationId, network: NetworkId) -> Self {
        Self {
            stem: format!("{}-net-{network}", native.installation(installation)),
            name: native.network(network),
            internal: true,
            labels: [
                (STORE_LABEL, native.store.to_string()),
                (NETWORK_LABEL, network.to_string()),
            ],
        }
    }

    pub(crate) fn file(&self) -> String {
        format!("{}{EXTENSION}", self.stem)
    }

    fn unit(&self) -> String {
        unit(&self.stem)
    }

    /// The text of [`Network::file`].
    pub(crate) fn text(&self) -> Result<String, BackendError> {
        let mut unit = UnitText::default();
        let (option, value) = ISOLATE;
        unit.push("Network", "NetworkName", &self.name);
        unit.push("Network", "Options", format!("{option}={value}"));
        if self.internal {
            unit.push("Network", "Internal", "true");
        }
        for (label, value) in &self.labels {
            unit.push("Network", "Label", format!("{label}={value}"));
        }
        unit.render("the network")
    }

    /// What the unit of [`Network::file`] runs.
    fn create(&self, native: &Native) -> NativeCommand {
        let (option, value) = ISOLATE;
        let command = native
            .podman()
            .args(["network", "create", "--ignore"])
            .arg(format!("--opt={option}={value}"))
            .args(self.internal.then_some("--internal"));
        self.labels
            .iter()
            .fold(command, |command, (label, value)| {
                command.arg(format!("--label={label}={value}"))
            })
            .arg(&self.name)
    }

    /// Compare it with what the host has; one of its name that vsd did not
    /// make is refused.
    fn found(&self, listed: &BTreeMap<String, Listed>) -> Result<Found, BackendError> {
        let Some(found) = listed.get(&self.name) else {
            return Ok(Found::Missing);
        };
        found.ours(&self.labels)?;
        if self.internal && !(found.internal && found.isolated()) {
            return Err(BackendError::refused(format!(
                "network {} was not made by vsd: it is not internal with isolate=strict. Stop \
                 the Installations that join it and remove it with `podman network rm`; their \
                 next start makes it again",
                self.name
            )));
        }
        Ok(if found.isolated() {
            Found::Current
        } else {
            Found::Open
        })
    }
}

/// The unit Quadlet generates for the file of a network.
pub(crate) fn unit_of(file: &str) -> Option<String> {
    file.strip_suffix(EXTENSION).map(unit)
}

fn unit(stem: &str) -> String {
    format!("{stem}-network.service")
}

/// The networks of a Plan's containers.
pub(crate) fn of_plan(native: &Native, plan: &Plan, units: &NativePlan) -> Vec<Network> {
    joined(
        native,
        plan.installation_id(),
        units.closed,
        plan.networks(),
    )
}

/// The networks of an Installation, the closed one if it needs it, and those
/// of the Store its services join, each once.
pub(crate) fn joined(
    native: &Native,
    installation: InstallationId,
    closed: bool,
    attachments: &[Attachment],
) -> Vec<Network> {
    let shared: BTreeSet<NetworkId> = attachments.iter().map(|joined| joined.network).collect();
    std::iter::once(Network::of_installation(native, installation))
        .chain(closed.then(|| Network::closed(native, installation)))
        .chain(
            shared
                .into_iter()
                .map(|network| Network::of_store(native, installation, network)),
        )
        .collect()
}

/// How a service is in the networks of its Installation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Within {
    /// No service is kept from the internet: all meet on the open network.
    Open,
    /// The services meet on the closed network, and this one is also on the
    /// open one. It has its name only on the closed one, so that the name has
    /// one address.
    Both,
    /// Only on the closed network: it must not reach the internet.
    Closed,
}

/// The `Network=` values of a service: the networks of its Installation, one
/// of them under its own name, then each network of the Store under its
/// aliases there. `NetworkAlias=` would give every name to every network.
pub(crate) fn values(
    native: &Native,
    installation: InstallationId,
    service: &LogicalName,
    within: Within,
    attachments: &[&Attachment],
) -> Vec<String> {
    let open = Network::of_installation(native, installation);
    let closed = Network::closed(native, installation);
    let own = BTreeSet::from([service.clone()]);
    let value = |network: &Network, aliases: &BTreeSet<LogicalName>| {
        let aliases: Vec<String> = aliases.iter().map(|name| format!("alias={name}")).collect();
        let file = network.file();
        if aliases.is_empty() {
            file
        } else {
            format!("{file}:{}", aliases.join(","))
        }
    };
    let mut values = match within {
        Within::Open => vec![value(&open, &own)],
        Within::Both => vec![value(&open, &BTreeSet::new()), value(&closed, &own)],
        Within::Closed => vec![value(&closed, &own)],
    };
    values.extend(attachments.iter().map(|joined| {
        let shared = Network::of_store(native, installation, joined.network);
        value(&shared, &joined.aliases)
    }));
    values
}

/// The names of the networks a container of a service joins to run a command
/// once. It gets no alias there: the service has those.
pub(crate) fn names(
    native: &Native,
    installation: InstallationId,
    within: Within,
    attachments: &[&Attachment],
) -> Vec<String> {
    let open = Network::of_installation(native, installation).name;
    let closed = Network::closed(native, installation).name;
    let mut names = match within {
        Within::Open => vec![open],
        Within::Both => vec![open, closed],
        Within::Closed => vec![closed],
    };
    names.extend(
        attachments
            .iter()
            .map(|joined| native.network(joined.network)),
    );
    names
}

/// Refuse a Plan one of whose networks is not vsd's; a missing one is made
/// by the start.
pub(crate) fn usable(
    native: &Native,
    plan: &Plan,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let units = NativePlan::of(plan)?;
    let listed = of_store(native, work)?;
    for network in of_plan(native, plan, &units) {
        network.found(&listed)?;
    }
    Ok(())
}

/// Make the networks of a Plan exist before its services start. An open one
/// is made again once nothing of the Installation runs in it.
pub(crate) fn ensure(
    native: &Native,
    plan: &Plan,
    networks: &[Network],
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let listed = of_store(native, work)?;
    for network in networks {
        match network.found(&listed)? {
            Found::Current => continue,
            Found::Missing => {}
            Found::Open if running_services(native, plan.installation_id(), work)? => {
                work.note(&format!(
                    "network {} lets other Installations in by address, and services run in it; \
                     a restart of the Installation makes it again without",
                    network.name
                ));
                continue;
            }
            Found::Open => {
                stop_units(native, &[network.unit()], UNIT_STOP, work)?;
                remove_native(native, &network.name, work)?;
            }
        }
        succeed(work, &network.create(native), "podman network create")?;
        work.note(&format!("created network {}", network.name));
    }
    Ok(())
}

/// Remove an Installation's own networks; already absent counts as done.
pub(crate) fn remove(
    native: &Native,
    installation: InstallationId,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let listed = of_store(native, work)?;
    for network in [
        Network::of_installation(native, installation),
        Network::closed(native, installation),
    ] {
        match network.found(&listed)? {
            Found::Missing => {}
            Found::Current | Found::Open => remove_native(native, &network.name, work)?,
        }
    }
    Ok(())
}

/// Remove a network of the Store; already absent counts as done.
pub(crate) fn remove_shared(
    native: &Native,
    network: NetworkId,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let name = native.network(network);
    let labels = [
        (STORE_LABEL, native.store.to_string()),
        (NETWORK_LABEL, network.to_string()),
    ];
    let listed = of_store(native, work)?;
    let Some(found) = listed.get(&name) else {
        return Ok(());
    };
    found.ours(&labels)?;
    remove_native(native, &name, work)
}

/// Stop the units of networks whose files go, so that systemd forgets them.
pub(crate) fn stop_dropped<'a>(
    native: &Native,
    files: impl Iterator<Item = &'a String>,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let units: Vec<String> = files.filter_map(|file| unit_of(file)).collect();
    if units.is_empty() {
        return Ok(());
    }
    stop_units(native, &units, UNIT_STOP, work)
}

fn remove_native(native: &Native, name: &str, work: &mut dyn Work) -> Result<(), BackendError> {
    let command = native.podman().args(["network", "rm", name]);
    succeed(work, &command, "podman network rm").map(drop)
}

/// The networks of the Store that exist, by name.
fn of_store(
    native: &Native,
    work: &mut dyn Work,
) -> Result<BTreeMap<String, Listed>, BackendError> {
    let named = format!("name=vsdeploy-{}", native.store);
    Ok(list(native.podman(), &named, work)?
        .into_iter()
        .map(|network| (network.name.clone(), network))
        .collect())
}

/// The networks `podman` lists under `filter`. Asked as a list, because only
/// a list that succeeded says that something is missing: `podman network
/// exists` also exits 1 when Podman itself is broken.
fn list(
    podman: NativeCommand,
    filter: &str,
    work: &mut dyn Work,
) -> Result<Vec<Listed>, BackendError> {
    let action = "podman network ls";
    let command = podman
        .args(["network", "ls", "--format", "json"])
        .arg(format!("--filter={filter}"))
        .capture_output();
    let completed = succeed(work, &command, action)?;
    let listed: Option<Vec<Listed>> = serde_json::from_slice(&completed.output)
        .map_err(|error| BackendError::failed_with(action, error))?;
    Ok(listed.unwrap_or_default())
}

/// The Installations whose own networks all keep others out (`true`) or one
/// is still open (`false`), as `podman`, a command of the runtime account,
/// tells; in all its Stores.
pub(crate) fn isolation(
    podman: NativeCommand,
    work: &mut dyn Work,
) -> Result<BTreeMap<InstallationId, bool>, BackendError> {
    let listed = list(podman, &format!("label={INSTALLATION_LABEL}"), work)?;
    let mut isolation = BTreeMap::new();
    for network in &listed {
        let labels = network.labels.as_ref();
        let installation = labels
            .and_then(|labels| labels.get(INSTALLATION_LABEL))
            .and_then(|installation| installation.parse().ok());
        if let Some(installation) = installation {
            *isolation.entry(installation).or_insert(true) &= network.isolated();
        }
    }
    Ok(isolation)
}

/// The Installations of the runtime account that others still reach.
pub(crate) fn open(
    podman: NativeCommand,
    work: &mut dyn Work,
) -> Result<BTreeSet<InstallationId>, BackendError> {
    let found = isolation(podman, work)?;
    Ok(found
        .into_iter()
        .filter_map(|(installation, isolated)| (!isolated).then_some(installation))
        .collect())
}
