//! Names and places of an Installation's native objects (D14, D19, B8): every
//! name is built from the Store's and the Installation's IDs, so labels and
//! names keep Stores and Installations of one account apart.
use std::{fmt::Write as _, path::PathBuf};
use vsdeploy_backend::{NativeCommand, RuntimeAccount};
use vsdeploy_domain::{InstallationId, InstanceIndex, LogicalName, NetworkId, ResourceId, StoreId};

pub(crate) const STORE_LABEL: &str = "io.vsdeploy.store";
pub(crate) const INSTALLATION_LABEL: &str = "io.vsdeploy.installation";
pub(crate) const NETWORK_LABEL: &str = "io.vsdeploy.network";
pub(crate) const RESOURCE_LABEL: &str = "io.vsdeploy.resource";
pub(crate) const SERVICE_LABEL: &str = "io.vsdeploy.service";
pub(crate) const DIGEST_LABEL: &str = "io.vsdeploy.digest";

/// The Quadlet generator, run in dry-run mode to check rendered units.
pub(crate) const QUADLET: &str = "/usr/libexec/podman/quadlet";

/// The persistent journal's directory (journald.conf(5), `Storage=`).
pub(crate) const JOURNAL: &str = "/var/log/journal";

#[derive(Clone, Debug)]
pub(crate) struct Native {
    pub(crate) store: StoreId,
    home: PathBuf,
    /// Where journald keeps a persistent journal, the only one the runtime
    /// account can read.
    pub(crate) journal: PathBuf,
    env: [(String, String); 2],
    despite_cancel: bool,
}
impl Native {
    pub(crate) fn new(account: &RuntimeAccount, store: StoreId) -> Self {
        Self {
            store,
            home: account.home.clone(),
            journal: PathBuf::from(JOURNAL),
            env: crate::launcher::user_manager_env(account),
            despite_cancel: false,
        }
    }
    /// The same, with commands that a cancel request does not stop.
    pub(crate) fn despite_cancel(&self) -> Self {
        Self {
            despite_cancel: true,
            ..self.clone()
        }
    }
    /// `vsdeploy-STORE-INSTALLATION`: the network and the volumes, which carry
    /// no instance component (D14).
    pub(crate) fn installation(&self, installation: InstallationId) -> String {
        format!("vsdeploy-{}-{installation}", self.store)
    }
    /// `vsdeploy-STORE-net-NETWORK`: a network of the Store.
    pub(crate) fn network(&self, network: NetworkId) -> String {
        format!("vsdeploy-{}-net-{network}", self.store)
    }
    /// `vsdeploy-STORE-INSTALLATION-INSTANCE`: containers, units and the target.
    pub(crate) fn instance(&self, installation: InstallationId, instance: InstanceIndex) -> String {
        format!("{}-{instance}", self.installation(installation))
    }
    pub(crate) fn container(
        &self,
        installation: InstallationId,
        instance: InstanceIndex,
        service: &LogicalName,
    ) -> String {
        format!("{}-{service}", self.instance(installation, instance))
    }
    /// The systemd unit Quadlet generates for a service's container.
    pub(crate) fn service_unit(
        &self,
        installation: InstallationId,
        instance: InstanceIndex,
        service: &LogicalName,
    ) -> String {
        format!(
            "{}.service",
            self.container(installation, instance, service)
        )
    }
    pub(crate) fn target(&self, installation: InstallationId, instance: InstanceIndex) -> String {
        format!("{}.target", self.instance(installation, instance))
    }
    pub(crate) fn volume(&self, installation: InstallationId, resource: ResourceId) -> String {
        format!("{}-{resource}", self.installation(installation))
    }
    /// The Quadlet files of one Installation: only vsd writes here.
    pub(crate) fn unit_dir(&self, installation: InstallationId) -> PathBuf {
        self.home
            .join(".config/containers/systemd")
            .join(format!("vsdeploy-{}", self.store))
            .join(installation.to_string())
    }
    /// Where the autostart targets live.
    pub(crate) fn systemd_dir(&self) -> PathBuf {
        self.home.join(".config/systemd/user")
    }
    /// The mounted configuration files of one Installation (B8).
    pub(crate) fn config_dir(&self, installation: InstallationId) -> PathBuf {
        self.installation_data(installation).join("configs")
    }
    pub(crate) fn installation_data(&self, installation: InstallationId) -> PathBuf {
        self.home
            .join(".local/share/vsdeploy")
            .join(self.store.to_string())
            .join(installation.to_string())
    }
    fn command(&self, program: &str) -> NativeCommand {
        let command = self
            .env
            .iter()
            .fold(NativeCommand::new(program), |command, (key, value)| {
                command.env(key, value)
            });
        if self.despite_cancel {
            command.despite_cancel()
        } else {
            command
        }
    }
    pub(crate) fn podman(&self) -> NativeCommand {
        self.command("podman")
    }
    pub(crate) fn systemctl(&self) -> NativeCommand {
        self.command("systemctl").arg("--user")
    }
    pub(crate) fn journalctl(&self) -> NativeCommand {
        self.command("journalctl").args(["--user", "--no-pager"])
    }
    /// The Quadlet generator in dry-run mode over `directory`, with its
    /// messages (standard error) joined to its output, so a refusal can say
    /// why.
    pub(crate) fn quadlet_dryrun(&self, directory: &std::path::Path) -> NativeCommand {
        self.command("sh")
            .env("QUADLET_UNIT_DIRS", directory.display().to_string())
            .args(["-c", "exec \"$0\" --user --dryrun 2>&1", QUADLET])
    }
}

/// The value of one line of a unit file, written so that the container gets
/// exactly the text given: Quadlet copies most values into the command line of
/// the unit it generates, where systemd would otherwise expand `%` specifiers
/// and `${VARIABLE}` from its own environment. The only way to write one is
/// through these constructors, so no line can skip them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UnitValue(String);
impl UnitValue {
    /// Text Quadlet reads as it stands, to the end of the line.
    pub(crate) fn literal(text: impl std::fmt::Display) -> Self {
        Self(text.to_string().replace('%', "%%").replace('$', "$$"))
    }
    /// Words Quadlet splits, each in double quotes with systemd's escapes, so
    /// a word may hold spaces, quotes and line breaks.
    pub(crate) fn words<'a>(words: impl IntoIterator<Item = &'a str>) -> Self {
        let quoted: Vec<String> = words.into_iter().map(quoted).collect();
        Self(quoted.join(" "))
    }
    /// A percentage, for a key that knows no specifiers.
    pub(crate) fn percentage(percent: f64) -> Self {
        Self(format!("{percent}%"))
    }
    /// The value, unless it would not stay on its line: a control character
    /// ends or corrupts it, and a `\` at its end joins the next line to it.
    pub(crate) fn checked(&self) -> Result<&str, &'static str> {
        if self.0.chars().any(|c| c.is_ascii_control()) {
            return Err("a control character");
        }
        if self.0.ends_with('\\') {
            return Err("a backslash at the end");
        }
        Ok(&self.0)
    }
}

/// One double-quoted word of a systemd command line that expands nothing.
fn quoted(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for c in text.chars() {
        match c {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '%' => quoted.push_str("%%"),
            '$' => quoted.push_str("$$"),
            '\n' => quoted.push_str("\\n"),
            '\t' => quoted.push_str("\\t"),
            '\r' => quoted.push_str("\\r"),
            control if control.is_ascii_control() => {
                let _ = write!(quoted, "\\x{:02x}", u32::from(control));
            }
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_expands_nothing_and_stays_on_its_line() {
        let words = |text| UnitValue::words([text]).0;
        assert_eq!(words("a b"), "\"a b\"");
        assert_eq!(words("50%$HOME\"\\"), "\"50%%$$HOME\\\"\\\\\"");
        assert_eq!(
            words("one\ntwo\tthree\r\u{7}\u{7f}"),
            r#""one\ntwo\tthree\r\x07\x7f""#
        );
        let literal = UnitValue::literal("100%/${HOME}");
        assert_eq!(literal.checked(), Ok("100%%/$${HOME}"));
        assert!(
            UnitValue::words(["a\nVolume=/:/host", "\\"])
                .checked()
                .is_ok()
        );
        assert!(UnitValue::literal("a\nVolume=/:/host").checked().is_err());
        assert!(UnitValue::literal("/tmp\\").checked().is_err());
    }
}
