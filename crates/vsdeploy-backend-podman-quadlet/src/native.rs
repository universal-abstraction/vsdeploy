//! Names and places of an Installation's native objects (D14, D19, B8): every
//! name is built from the Store's and the Installation's IDs, so labels and
//! names keep Stores and Installations of one account apart.
use std::path::PathBuf;
use vsdeploy_backend::{NativeCommand, RuntimeAccount};
use vsdeploy_domain::{InstallationId, InstanceIndex, LogicalName, ResourceId, StoreId};

pub(crate) const STORE_LABEL: &str = "io.vsdeploy.store";
pub(crate) const INSTALLATION_LABEL: &str = "io.vsdeploy.installation";
pub(crate) const RESOURCE_LABEL: &str = "io.vsdeploy.resource";
pub(crate) const SERVICE_LABEL: &str = "io.vsdeploy.service";
pub(crate) const DIGEST_LABEL: &str = "io.vsdeploy.digest";

/// The Quadlet generator, run in dry-run mode to check rendered units.
pub(crate) const QUADLET: &str = "/usr/libexec/podman/quadlet";

#[derive(Clone, Debug)]
pub(crate) struct Native {
    pub(crate) store: StoreId,
    home: PathBuf,
    env: [(String, String); 2],
    despite_cancel: bool,
}
impl Native {
    pub(crate) fn new(account: &RuntimeAccount, store: StoreId) -> Self {
        Self {
            store,
            home: account.home.clone(),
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

/// One word of a systemd command line or a quoted value: `%` and `$` are
/// doubled so systemd expands neither, and the word is double-quoted.
pub(crate) fn systemd_word(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for c in text.chars() {
        match c {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '%' => quoted.push_str("%%"),
            '$' => quoted.push_str("$$"),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

/// A value written as is, with systemd's specifiers disabled.
pub(crate) fn systemd_value(text: &str) -> String {
    text.replace('%', "%%")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_quoted_and_expand_nothing() {
        assert_eq!(systemd_word("a b"), "\"a b\"");
        assert_eq!(systemd_word("50%$HOME\"\\"), "\"50%%$$HOME\\\"\\\\\"");
        assert_eq!(systemd_value("100%"), "100%%");
    }
}
