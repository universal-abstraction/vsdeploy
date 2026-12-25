//! The TOML shape of `deploy/project.toml` (schema 4). Only the parser in the
//! parent module reads these types; they never leave the manifest boundary.
//! A field that must be there is still an `Option` here: the parser names
//! every missing one, where the deserializer would stop at the first.
use super::{ManifestError, SCHEMA, problems::Problems};
use serde::Deserialize;
use serde::de::IgnoredAny;
use std::collections::BTreeMap;
use toml::de::{DeTable, DeValue, ValueDeserializer};

/// The document by its parts, each read on its own, so a mistake in one does
/// not hide those in the others. A `None` entry is one that could not be read
/// and is already among the problems: its name counts as declared.
#[derive(Default)]
pub(super) struct Document {
    pub(super) project: Option<Project>,
    pub(super) sources: Option<Sources>,
    pub(super) artifacts: BTreeMap<String, Option<Artifact>>,
    pub(super) services: BTreeMap<String, Option<Service>>,
    pub(super) configs: BTreeMap<String, Option<Config>>,
    pub(super) resources: BTreeMap<String, Option<Resource>>,
    pub(super) prepare: Option<Prepare>,
    pub(super) checks: Vec<Option<Check>>,
    pub(super) deployments: BTreeMap<String, Option<toml::Table>>,
}
impl Document {
    /// Read every part of `text`. `None` when nothing more can be said about
    /// it: it is no TOML, or of another schema.
    pub(super) fn read(text: &str, problems: &mut Problems<'_>) -> Option<Self> {
        let table = match DeTable::parse(text) {
            Ok(table) => table.into_inner(),
            Err(error) => {
                problems.syntax(&error);
                return None;
            }
        };
        let schema = table
            .iter()
            .find(|(key, _)| key.get_ref() == "schema")
            .map(|(_, value)| value.clone());
        let schema = problems.required("", "schema", schema, "schema = 4")?;
        if part::<u32>(schema, problems)? != SCHEMA {
            problems.push(ManifestError::Schema);
            return None;
        }
        let (mut project, mut sources) = (false, false);
        let mut document = Self::default();
        for (key, value) in table {
            match key.get_ref().as_ref() {
                "schema" => {}
                "project" => {
                    project = true;
                    document.project = part(value, problems);
                }
                "sources" => {
                    sources = true;
                    document.sources = part(value, problems);
                }
                "artifacts" => document.artifacts = entries(value, problems),
                "services" => document.services = entries(value, problems),
                "configs" => document.configs = entries(value, problems),
                "resources" => document.resources = entries(value, problems),
                "prepare" => document.prepare = part(value, problems),
                "checks" => document.checks = items(value, problems),
                "deployments" => document.deployments = entries(value, problems),
                // Known only to refuse it: managed resources are deferred.
                "management" => problems.push(ManifestError::ManagedResources {
                    field: "management".to_owned(),
                }),
                _ => problems.unknown_section(key.span().start),
            }
        }
        if !project {
            problems.missing("", "project", "a [project] table with name = \"my-app\"");
        }
        if !sources {
            let example = "a [sources] table with include = [\"deploy/**\"]";
            problems.missing("", "sources", example);
        }
        Some(document)
    }
}

type Value<'a> = toml::Spanned<DeValue<'a>>;

fn part<'a, T: Deserialize<'a>>(value: Value<'a>, problems: &mut Problems<'_>) -> Option<T> {
    T::deserialize(ValueDeserializer::from(value))
        .map_err(|error| problems.syntax(&error))
        .ok()
}

/// The named entries of a section.
fn entries<'a, T: Deserialize<'a>>(
    value: Value<'a>,
    problems: &mut Problems<'_>,
) -> BTreeMap<String, Option<T>> {
    let raw: BTreeMap<String, Value<'a>> = match value.get_ref() {
        DeValue::Table(table) => table
            .iter()
            .map(|(key, value)| (key.get_ref().to_string(), value.clone()))
            .collect(),
        DeValue::Array(_)
        | DeValue::String(_)
        | DeValue::Integer(_)
        | DeValue::Float(_)
        | DeValue::Boolean(_)
        | DeValue::Datetime(_) => {
            part::<BTreeMap<String, IgnoredAny>>(value, problems);
            return BTreeMap::new();
        }
    };
    raw.into_iter()
        .map(|(key, value)| (key, part(value, problems)))
        .collect()
}

/// The entries of an array of tables.
fn items<'a, T: Deserialize<'a>>(value: Value<'a>, problems: &mut Problems<'_>) -> Vec<Option<T>> {
    let raw: Vec<Value<'a>> = match value.get_ref() {
        DeValue::Array(items) => items.iter().cloned().collect(),
        DeValue::Table(_)
        | DeValue::String(_)
        | DeValue::Integer(_)
        | DeValue::Float(_)
        | DeValue::Boolean(_)
        | DeValue::Datetime(_) => {
            part::<Vec<IgnoredAny>>(value, problems);
            return Vec::new();
        }
    };
    raw.into_iter().map(|value| part(value, problems)).collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Project {
    pub(super) name: Option<String>,
    pub(super) version: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Sources {
    pub(super) include: Option<Vec<String>>,
    #[serde(default)]
    pub(super) exclude: Vec<String>,
    #[serde(default)]
    pub(super) allow: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Artifact {
    pub(super) kind: Option<String>,
    pub(super) build: Option<Build>,
    pub(super) image: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Build {
    pub(super) context: Option<String>,
    pub(super) file: Option<String>,
    pub(super) pull: Option<String>,
    pub(super) memory: Option<String>,
    pub(super) cpus: Option<f64>,
    pub(super) timeout: Option<DurationText>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Service {
    pub(super) on_change: Option<String>,
    pub(super) artifact: Option<String>,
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
    pub(super) networks: Option<Networks>,
    /// What Releases published before `networks` have instead.
    pub(super) expects_network: Option<bool>,
    pub(super) internet: Option<bool>,
    #[serde(default)]
    pub(super) depends_on: Vec<String>,
    pub(super) healthcheck: Option<HealthCheck>,
    pub(super) stop_grace_period: Option<DurationText>,
    pub(super) limits: Option<Limits>,
}

/// The networks a service needs, with or without its names there.
#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "expected networks = [\"NETWORK\"] or networks = { NETWORK = [\"NAME\"] }"
)]
pub(super) enum Networks {
    Joined(Vec<String>),
    Named(BTreeMap<String, Vec<String>>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HealthCheck {
    pub(super) test: Option<Vec<String>>,
    pub(super) interval: Option<DurationText>,
    pub(super) timeout: Option<DurationText>,
    pub(super) retries: Option<u32>,
    pub(super) start_period: Option<DurationText>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Limits {
    pub(super) memory: Option<String>,
    pub(super) cpus: Option<f64>,
    pub(super) pids: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Check {
    pub(super) name: Option<String>,
    pub(super) service: Option<String>,
    pub(super) command: Option<Vec<String>>,
    pub(super) timeout: Option<DurationText>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    pub(super) example: Option<String>,
    pub(super) required: Option<bool>,
    pub(super) secret: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Resource {
    pub(super) storage: Option<Storage>,
    /// Present only to refuse it: managed resources are deferred.
    pub(super) management: Option<IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Storage {
    #[serde(rename = "type")]
    pub(super) kind: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Prepare {
    pub(super) command: Option<Vec<String>>,
    pub(super) outputs: Option<Vec<String>>,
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
