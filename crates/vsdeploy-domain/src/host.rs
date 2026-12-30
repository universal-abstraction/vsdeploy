//! What `vsd doctor` reads about a server host: the facts vsd
//! needs from it, each found in order or not, with what to do about it.
use crate::{
    StoreName,
    value::{Reason, ValueError},
};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// One fact of a host that vsd depends on: the core's own, or one a backend
/// names. Written as one word, such as `free_space`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum HostFact {
    /// `vsd-server` of the client's version (D17).
    Server,
    /// The Target's Store exists and opens.
    Store,
    /// Free space where the Store and the images live.
    FreeSpace,
    /// What the Store's backend needs.
    Backend(FactName),
}
impl HostFact {
    fn key(&self) -> &str {
        match self {
            Self::Server => SERVER,
            Self::Store => STORE,
            Self::FreeSpace => FREE_SPACE,
            Self::Backend(name) => &name.0,
        }
    }
    /// The fact's name as `doctor` prints it.
    pub fn name(&self) -> String {
        self.key().replace('_', " ")
    }
}
impl From<HostFact> for String {
    fn from(fact: HostFact) -> Self {
        fact.key().to_owned()
    }
}
impl TryFrom<String> for HostFact {
    type Error = ValueError;
    fn try_from(key: String) -> Result<Self, Self::Error> {
        Ok(match key.as_str() {
            SERVER => Self::Server,
            STORE => Self::Store,
            FREE_SPACE => Self::FreeSpace,
            _ => Self::Backend(FactName::new(key)?),
        })
    }
}

const SERVER: &str = "server";
const STORE: &str = "store";
const FREE_SPACE: &str = "free_space";
const FACT_NAME_MAX_BYTES: usize = 32;

/// The name of a backend's own host fact: a lowercase letter, then lowercase
/// letters, digits and `_`, and none of the core's names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactName(Cow<'static, str>);
impl FactName {
    pub fn new(name: String) -> Result<Self, ValueError> {
        if !is_fact_name(&name) {
            return Err(ValueError::new(
                "host fact",
                "expected 1 to 32 lowercase letters, digits and '_', starting with a letter, \
                 and not a name of the core",
            ));
        }
        Ok(Self(Cow::Owned(name)))
    }
    /// The name a backend declares in a `const`, checked when it is compiled.
    ///
    /// # Panics
    ///
    /// When `name` breaks the rule of [`FactName::new`].
    pub const fn declared(name: &'static str) -> Self {
        assert!(is_fact_name(name), "invalid name of a host fact");
        Self(Cow::Borrowed(name))
    }
}

const fn is_fact_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > FACT_NAME_MAX_BYTES || !bytes[0].is_ascii_lowercase() {
        return false;
    }
    let mut at = 1;
    while at < bytes.len() {
        if !(bytes[at].is_ascii_lowercase() || bytes[at].is_ascii_digit() || bytes[at] == b'_') {
            return false;
        }
        at += 1;
    }
    !(same(bytes, SERVER) || same(bytes, STORE) || same(bytes, FREE_SPACE))
}

/// `==` of strings, which a `const fn` cannot call.
const fn same(left: &[u8], right: &str) -> bool {
    let right = right.as_bytes();
    if left.len() != right.len() {
        return false;
    }
    let mut at = 0;
    while at < left.len() {
        if left[at] != right[at] {
            return false;
        }
        at += 1;
    }
    true
}

/// What a host check found about one fact: whether it is in order, and a
/// line that says what was found and, when it is not, what to do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub fact: HostFact,
    pub ok: bool,
    pub detail: Reason,
}
impl Finding {
    pub fn ok(fact: HostFact, detail: impl AsRef<str>) -> Self {
        Self {
            fact,
            ok: true,
            detail: Reason::lossy(detail.as_ref()),
        }
    }
    pub fn problem(fact: HostFact, detail: impl AsRef<str>) -> Self {
        Self {
            fact,
            ok: false,
            detail: Reason::lossy(detail.as_ref()),
        }
    }
    /// The host has no Store of this name. Only this finding is one that a
    /// new Store answers.
    pub fn no_store(name: &StoreName) -> Self {
        Self::problem(HostFact::Store, format!("Store {name} does not exist"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The published JSON and the printed names of the core's facts, and of
    /// one a backend names; each backend pins its own.
    #[test]
    fn a_finding_is_written_with_the_name_of_its_fact() {
        for (fact, shown) in [
            ("server", "server"),
            ("store", "store"),
            ("free_space", "free space"),
            ("example_fact", "example fact"),
        ] {
            let json = format!(r#"{{"fact":"{fact}","ok":true,"detail":"runs for vsd"}}"#);
            let finding: Finding = serde_json::from_str(&json).unwrap();
            assert_eq!(finding.fact.name(), shown);
            assert_eq!(serde_json::to_string(&finding).unwrap(), json);
        }
    }

    /// A client reads and shows a fact of a backend it does not know.
    #[test]
    fn a_backend_names_its_own_facts() {
        let json = r#"{"fact":"docker_socket","ok":false,"detail":"no socket"}"#;
        let finding: Finding = serde_json::from_str(json).unwrap();
        let declared = FactName::declared("docker_socket");
        assert_eq!(finding.fact, HostFact::Backend(declared));
        assert_eq!(finding.fact.name(), "docker socket");
        assert_eq!(serde_json::to_string(&finding).unwrap(), json);
        for name in ["", "Server", "server", "store", "free_space", "a b", "1a"] {
            assert!(FactName::new(name.to_owned()).is_err(), "{name:?}");
        }
        assert!(FactName::new("a".repeat(32)).is_ok());
        assert!(FactName::new("a".repeat(33)).is_err());
        let invalid = json.replace("docker_socket", "Docker socket");
        assert!(serde_json::from_str::<Finding>(&invalid).is_err());
    }
}
