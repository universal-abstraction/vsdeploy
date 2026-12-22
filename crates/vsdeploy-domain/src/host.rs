//! What `vsd doctor` reads about a server host: the facts vsd
//! needs from it, each found in order or not, with what to do about it.
use crate::value::Reason;
use serde::{Deserialize, Serialize};

/// One fact of a host that vsd depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostFact {
    /// `vsd-server` of the client's version (D17).
    Server,
    /// Linger of the runtime account: its user manager runs without a login
    /// (D5).
    Linger,
    /// The runtime account's user manager runs.
    UserManager,
    /// Podman 5.0 or later.
    Podman,
    /// Persistent journal storage, which `vsd logs` reads.
    Journal,
    /// The Target's Store exists and opens.
    Store,
    /// Free space where the Store and the images live.
    FreeSpace,
}
impl HostFact {
    /// The fact's name as `doctor` prints it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Linger => "linger",
            Self::UserManager => "user manager",
            Self::Podman => "podman",
            Self::Journal => "journal",
            Self::Store => "store",
            Self::FreeSpace => "free space",
        }
    }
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
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The published JSON and the printed names of the facts of 0.8.
    #[test]
    fn a_finding_is_written_with_the_name_of_its_fact() {
        for (fact, shown) in [
            ("server", "server"),
            ("linger", "linger"),
            ("user_manager", "user manager"),
            ("podman", "podman"),
            ("journal", "journal"),
            ("store", "store"),
            ("free_space", "free space"),
        ] {
            let json = format!(r#"{{"fact":"{fact}","ok":true,"detail":"runs for vsd"}}"#);
            let finding: Finding = serde_json::from_str(&json).unwrap();
            assert_eq!(finding.fact.name(), shown);
            assert_eq!(serde_json::to_string(&finding).unwrap(), json);
        }
    }
}
