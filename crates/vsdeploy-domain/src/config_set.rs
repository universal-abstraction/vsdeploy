//! The configuration set: the whole configuration of one Revision as it
//! crosses the client–server boundary (`config apply` uploads one, `config
//! pull` and the Release's examples download one). It is a typed value
//! encoded with postcard, the codec of the session protocol (D17); there is no
//! container format with paths or modes, because every file is a declared
//! config name and every config is private (mode 0600 wherever it is written).
use crate::value::{ConfigName, Digest};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Upper bound of an encoded set and of all its file bytes.
pub const CONFIG_SET_MAX_BYTES: u64 = 16 * 1024 * 1024;
/// Upper bound of the number of files in a set.
pub const CONFIG_SET_MAX_FILES: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ConfigSetError {
    #[error("a configuration set holds at most {CONFIG_SET_MAX_FILES} files and 16 MiB")]
    Limits,
    #[error("the configuration set is not in its canonical form: names must increase")]
    Order,
    #[error("invalid configuration set: {0}")]
    Format(String),
}

/// Configuration files by name. Their bytes are private: `Debug` shows names
/// and sizes only.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ConfigSet(BTreeMap<ConfigName, Vec<u8>>);

/// The encoded form: names strictly increasing, so one set has exactly one
/// encoding and a repeated name cannot overwrite another silently.
#[derive(Serialize, Deserialize)]
struct Document {
    files: Vec<(ConfigName, Vec<u8>)>,
}

impl ConfigSet {
    pub fn new(files: BTreeMap<ConfigName, Vec<u8>>) -> Result<Self, ConfigSetError> {
        let total = files
            .values()
            .try_fold(0_u64, |sum, bytes| sum.checked_add(bytes.len() as u64));
        if files.len() > CONFIG_SET_MAX_FILES
            || total.is_none_or(|total| total > CONFIG_SET_MAX_BYTES)
        {
            return Err(ConfigSetError::Limits);
        }
        Ok(Self(files))
    }
    pub fn files(&self) -> &BTreeMap<ConfigName, Vec<u8>> {
        &self.0
    }
    pub fn into_files(self) -> BTreeMap<ConfigName, Vec<u8>> {
        self.0
    }
    /// The SHA-256 of every file: what a Revision records.
    pub fn digests(&self) -> BTreeMap<ConfigName, Digest> {
        self.0
            .iter()
            .map(|(name, bytes)| (name.clone(), Digest::of(bytes)))
            .collect()
    }

    pub fn encode(&self) -> Result<Vec<u8>, ConfigSetError> {
        let document = Document {
            files: self
                .0
                .iter()
                .map(|(name, bytes)| (name.clone(), bytes.clone()))
                .collect(),
        };
        let bytes = postcard::to_allocvec(&document)
            .map_err(|error| ConfigSetError::Format(error.to_string()))?;
        if bytes.len() as u64 > CONFIG_SET_MAX_BYTES {
            return Err(ConfigSetError::Limits);
        }
        Ok(bytes)
    }

    /// Decode and check an encoded set; the size is checked before anything
    /// is decoded.
    pub fn decode(bytes: &[u8]) -> Result<Self, ConfigSetError> {
        if bytes.len() as u64 > CONFIG_SET_MAX_BYTES {
            return Err(ConfigSetError::Limits);
        }
        let (document, rest): (Document, _) = postcard::take_from_bytes(bytes)
            .map_err(|error| ConfigSetError::Format(error.to_string()))?;
        if !rest.is_empty() {
            return Err(ConfigSetError::Format(format!(
                "{} trailing bytes",
                rest.len()
            )));
        }
        if document.files.windows(2).any(|pair| pair[0].0 >= pair[1].0) {
            return Err(ConfigSetError::Order);
        }
        Self::new(document.files.into_iter().collect())
    }
}

impl std::fmt::Debug for ConfigSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map()
            .entries(self.0.iter().map(|(name, bytes)| (name, bytes.len())))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(value: &str) -> ConfigName {
        ConfigName::new(value).unwrap()
    }

    fn set() -> ConfigSet {
        ConfigSet::new(
            [
                (name("app.env"), b"TOKEN=secret\n".to_vec()),
                (name("settings.json"), b"{}".to_vec()),
            ]
            .into(),
        )
        .unwrap()
    }

    #[test]
    fn a_set_round_trips_and_never_shows_its_bytes() {
        let set = set();
        assert_eq!(ConfigSet::decode(&set.encode().unwrap()).unwrap(), set);
        assert_eq!(
            set.digests()[&name("settings.json")],
            Digest::of(b"{}"),
            "a Revision records the digest of each file"
        );
        assert!(!format!("{set:?}").contains("secret"));
        assert_eq!(
            ConfigSet::decode(&ConfigSet::default().encode().unwrap()).unwrap(),
            ConfigSet::default()
        );
    }

    #[test]
    fn only_the_canonical_bounded_form_is_accepted() {
        let encode = |files: Vec<(&str, &[u8])>| {
            let files = files
                .into_iter()
                .map(|(n, b)| (n.to_owned(), b.to_vec()))
                .collect::<Vec<_>>();
            postcard::to_allocvec(&(files,)).unwrap()
        };
        let repeated = encode(vec![("a.env", b"1"), ("a.env", b"2")]);
        assert_eq!(
            ConfigSet::decode(&repeated).unwrap_err(),
            ConfigSetError::Order
        );
        let unordered = encode(vec![("b.env", b""), ("a.env", b"")]);
        assert_eq!(
            ConfigSet::decode(&unordered).unwrap_err(),
            ConfigSetError::Order
        );
        let unsafe_name = encode(vec![("../x", b"")]);
        assert!(matches!(
            ConfigSet::decode(&unsafe_name).unwrap_err(),
            ConfigSetError::Format(_)
        ));
        let mut trailing = set().encode().unwrap();
        trailing.push(0);
        assert!(ConfigSet::decode(&trailing).is_err());
        let large = vec![0; usize::try_from(CONFIG_SET_MAX_BYTES).unwrap() + 1];
        assert_eq!(
            ConfigSet::decode(&large).unwrap_err(),
            ConfigSetError::Limits
        );
        let many = (0..=CONFIG_SET_MAX_FILES)
            .map(|i| (name(&format!("{i}.env")), Vec::new()))
            .collect();
        assert_eq!(ConfigSet::new(many).unwrap_err(), ConfigSetError::Limits);
    }
}
