//! The configuration files of a Revision as the backend mounts them: content
//! read from the Store and named by the Store key, so equal content in
//! different Revisions has one name (docs/server.md, B8).
use crate::store::{StoreError, StoreRoot, payloads};
use std::collections::{BTreeMap, BTreeSet};
use vsdeploy_backend::ConfigFile;
use vsdeploy_domain::{ConfigName, Digest, StoreKey, revision::Revision};

/// The configuration files of a Revision with their keyed native names.
pub(super) struct Files {
    set: BTreeMap<ConfigName, (Digest, Vec<u8>)>,
}

impl Files {
    pub(super) fn load(
        root: &StoreRoot,
        key: StoreKey,
        revision: &Revision,
    ) -> Result<Self, StoreError> {
        let set = payloads::load_configs(root, revision.installation_id(), revision.config())?;
        let set = set
            .into_files()
            .into_iter()
            .map(|(name, bytes)| (name, (key.name_of(&bytes), bytes)))
            .collect();
        Ok(Self { set })
    }
    pub(super) fn keyed(&self) -> BTreeMap<ConfigName, Digest> {
        self.set
            .iter()
            .map(|(name, (keyed, _))| (name.clone(), *keyed))
            .collect()
    }
    pub(super) fn refs(&self) -> Vec<ConfigFile<'_>> {
        self.set
            .iter()
            .map(|(name, (keyed, bytes))| ConfigFile {
                name,
                keyed: *keyed,
                bytes,
            })
            .collect()
    }
}

/// The keyed native names of every configuration file of `revisions`: what
/// the backend keeps when a Revision is removed.
pub(super) fn keyed_names(
    root: &StoreRoot,
    key: StoreKey,
    revisions: &[Revision],
) -> Result<BTreeSet<Digest>, StoreError> {
    let mut names = BTreeSet::new();
    for revision in revisions {
        names.extend(Files::load(root, key, revision)?.keyed().into_values());
    }
    Ok(names)
}
