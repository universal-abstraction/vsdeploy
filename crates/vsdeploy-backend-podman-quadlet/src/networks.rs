//! The networks a Plan's containers join. Each has one description, from
//! which come the `.network` file that lets systemd make it after a reboot
//! and the `podman network create` before a start: its unit stays active when
//! the network itself is gone, and would not make it again.
use crate::{
    native::{INSTALLATION_LABEL, Native, STORE_LABEL},
    render::UnitText,
    runtime::{owned, running_services, stop_units, succeed},
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use vsdeploy_backend::{BackendError, NativeCommand, Work};
use vsdeploy_domain::{InstallationId, plan::Plan};

/// The extension of a network's unit file.
pub(crate) const EXTENSION: &str = ".network";

/// Podman drops what comes from any other of its networks, also from one
/// that has no such option itself.
const ISOLATE: (&str, &str) = ("isolate", "strict");

/// How long the stop of a network's unit may take: it runs nothing.
const UNIT_STOP: Duration = Duration::from_secs(30);

/// One network as vsd makes it.
pub(crate) struct Network {
    /// Its unit file's name without the extension.
    stem: String,
    name: String,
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
}
impl Listed {
    fn isolated(&self) -> bool {
        let (option, value) = ISOLATE;
        self.options
            .as_ref()
            .and_then(|options| options.get(option))
            .is_some_and(|found| found == value)
    }
}

impl Network {
    /// The private network of an Installation.
    fn of_installation(native: &Native, installation: InstallationId) -> Self {
        let name = native.installation(installation);
        Self {
            stem: name.clone(),
            name,
            labels: [
                (STORE_LABEL, native.store.to_string()),
                (INSTALLATION_LABEL, installation.to_string()),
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
        for (label, value) in &self.labels {
            unit.push("Network", "Label", format!("{label}={value}"));
        }
        unit.render("the network")
    }

    /// What the unit of [`Network::file`] runs.
    fn create(&self, native: &Native) -> NativeCommand {
        let (option, value) = ISOLATE;
        self.labels
            .iter()
            .fold(
                native
                    .podman()
                    .args(["network", "create", "--ignore"])
                    .arg(format!("--opt={option}={value}")),
                |command, (label, value)| command.arg(format!("--label={label}={value}")),
            )
            .arg(&self.name)
    }

    /// Compare it with what the host has; one of its name that vsd did not
    /// make is refused.
    fn found(&self, listed: &BTreeMap<String, Listed>) -> Result<Found, BackendError> {
        let Some(found) = listed.get(&self.name) else {
            return Ok(Found::Missing);
        };
        let ours = found
            .labels
            .as_ref()
            .is_some_and(|labels| owned(labels, &self.labels));
        if !ours {
            return Err(BackendError::refused(format!(
                "network {} exists without vsd's labels; it is neither used nor removed",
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
pub(crate) fn of_plan(native: &Native, plan: &Plan) -> Vec<Network> {
    vec![Network::of_installation(native, plan.installation_id())]
}

/// Those of a Plan that is being rendered.
pub(crate) fn of_input(native: &Native, installation: InstallationId) -> Vec<Network> {
    vec![Network::of_installation(native, installation)]
}

/// Refuse a Plan one of whose networks is not vsd's; a missing one is made
/// by the start.
pub(crate) fn usable(
    native: &Native,
    plan: &Plan,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let listed = of_store(native, work)?;
    for network in of_plan(native, plan) {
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
                remove_native(native, network, work)?;
            }
        }
        succeed(work, &network.create(native), "podman network create")?;
        work.note(&format!("created network {}", network.name));
    }
    Ok(())
}

/// Remove an Installation's private network; already absent counts as done.
pub(crate) fn remove(
    native: &Native,
    installation: InstallationId,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let network = Network::of_installation(native, installation);
    match network.found(&of_store(native, work)?)? {
        Found::Missing => Ok(()),
        Found::Current | Found::Open => remove_native(native, &network, work),
    }
}

fn remove_native(
    native: &Native,
    network: &Network,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let command = native.podman().args(["network", "rm", &network.name]);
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

/// The Installations whose private network keeps others out (`true`) or is
/// still open (`false`), as `podman`, a command of the runtime account,
/// tells; in all its Stores.
pub(crate) fn isolation(
    podman: NativeCommand,
    work: &mut dyn Work,
) -> Result<BTreeMap<InstallationId, bool>, BackendError> {
    let listed = list(podman, &format!("label={INSTALLATION_LABEL}"), work)?;
    Ok(listed
        .iter()
        .filter_map(|network| {
            let labels = network.labels.as_ref()?;
            let installation = labels.get(INSTALLATION_LABEL)?.parse().ok()?;
            Some((installation, network.isolated()))
        })
        .collect())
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
