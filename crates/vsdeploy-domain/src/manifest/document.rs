//! The TOML shape of `deploy/project.toml` (schema 4). Only the parser in the
//! parent module reads these types; they never leave the manifest boundary.
use serde::Deserialize;
use serde::de::IgnoredAny;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Document {
    pub(super) schema: u32,
    pub(super) project: Project,
    pub(super) sources: Sources,
    #[serde(default)]
    pub(super) artifacts: BTreeMap<String, Artifact>,
    #[serde(default)]
    pub(super) services: BTreeMap<String, Service>,
    #[serde(default)]
    pub(super) configs: BTreeMap<String, Config>,
    #[serde(default)]
    pub(super) resources: BTreeMap<String, Resource>,
    /// Present only to refuse it: managed resources are deferred.
    pub(super) management: Option<IgnoredAny>,
    pub(super) prepare: Option<Prepare>,
    #[serde(default)]
    pub(super) checks: Vec<Check>,
    #[serde(default)]
    pub(super) deployments: BTreeMap<String, toml::Table>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Project {
    pub(super) name: String,
    pub(super) version: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Sources {
    pub(super) include: Vec<String>,
    #[serde(default)]
    pub(super) exclude: Vec<String>,
    #[serde(default)]
    pub(super) allow: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Artifact {
    pub(super) kind: String,
    pub(super) build: Option<Build>,
    pub(super) image: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Build {
    pub(super) context: Option<String>,
    pub(super) file: Option<String>,
    pub(super) pull: String,
    pub(super) memory: String,
    pub(super) cpus: f64,
    pub(super) timeout: Option<DurationText>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Service {
    pub(super) on_change: Option<String>,
    pub(super) artifact: String,
    pub(super) command: Option<Vec<String>>,
    pub(super) user: Option<String>,
    #[serde(default)]
    pub(super) environment: BTreeMap<String, String>,
    #[serde(default)]
    pub(super) env_file: Vec<String>,
    #[serde(default)]
    pub(super) configs: BTreeMap<String, String>,
    #[serde(default)]
    pub(super) volumes: BTreeMap<String, String>,
    #[serde(default)]
    pub(super) tmpfs: BTreeMap<String, String>,
    pub(super) read_only: Option<bool>,
    #[serde(default)]
    pub(super) cap_add: Vec<String>,
    #[serde(default)]
    pub(super) ports: BTreeMap<String, u16>,
    #[serde(default)]
    pub(super) depends_on: Vec<String>,
    pub(super) healthcheck: Option<HealthCheck>,
    pub(super) stop_grace_period: Option<DurationText>,
    pub(super) limits: Limits,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HealthCheck {
    pub(super) test: Vec<String>,
    pub(super) interval: Option<DurationText>,
    pub(super) timeout: Option<DurationText>,
    pub(super) retries: Option<u32>,
    pub(super) start_period: Option<DurationText>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Limits {
    pub(super) memory: String,
    pub(super) cpus: Option<f64>,
    pub(super) pids: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Check {
    pub(super) name: Option<String>,
    pub(super) service: String,
    pub(super) command: Vec<String>,
    pub(super) timeout: Option<DurationText>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    pub(super) example: String,
    pub(super) required: Option<bool>,
    pub(super) secret: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Resource {
    pub(super) storage: Storage,
    /// Present only to refuse it: managed resources are deferred.
    pub(super) management: Option<IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Storage {
    #[serde(rename = "type")]
    pub(super) kind: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Prepare {
    pub(super) command: Vec<String>,
    pub(super) outputs: Vec<String>,
    pub(super) timeout: Option<DurationText>,
}

/// A duration as the manifest writes it (`30s`, `2m`, `1h`, `1m30s`); the
/// parser checks the form and the bounds. Anything but a string is refused
/// here, naming the form.
pub(super) struct DurationText(String);
impl std::ops::Deref for DurationText {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}
impl<'de> Deserialize<'de> for DurationText {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Text;
        impl serde::de::Visitor<'_> for Text {
            type Value = DurationText;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(r#"a duration such as "30s", "2m", "1h" or "1m30s""#)
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<DurationText, E> {
                Ok(DurationText(value.to_owned()))
            }
        }
        deserializer.deserialize_str(Text)
    }
}
