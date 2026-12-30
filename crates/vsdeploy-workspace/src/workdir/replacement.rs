//! The replacement of a configuration copy by the files of a Revision, as
//! one step also for a command that is killed or loses its power: what the
//! copy becomes is first written to one durable file `NAME.pull` beside the
//! copy, then done, then the file is removed. The next command that takes
//! the copy's lock finishes what it finds there, so the copy never stays
//! half old and half new, which looked like changes nobody made.
use super::copy::{CopyError, digests, read_if_there};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
use vsdeploy_domain::{
    ConfigName, Digest,
    config_set::{CONFIG_SET_MAX_BYTES, ConfigSet},
};

/// Schema of the file.
const SCHEMA: u32 = 1;
/// Upper bound of the file: its files, and its first line.
const MAX_BYTES: u64 = CONFIG_SET_MAX_BYTES + 2 * 1024 * 1024;

/// The first line of the file, in JSON; the encoded files follow it.
#[derive(Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
struct Head {
    schema: u32,
    /// The digest of the copy's state file before, if it had one.
    state_before: Option<Digest>,
    /// The new state file.
    state: String,
    /// The digests of the copy's files before.
    before: BTreeMap<ConfigName, Digest>,
}

/// What a copy becomes, and what it was.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Replacement {
    head: Head,
    files: ConfigSet,
}
impl Replacement {
    pub(super) fn new(
        before: &BTreeMap<ConfigName, Vec<u8>>,
        state_before: Option<&[u8]>,
        files: &BTreeMap<ConfigName, Vec<u8>>,
        state: String,
    ) -> Result<Self, String> {
        Ok(Self {
            head: Head {
                schema: SCHEMA,
                state_before: state_before.map(Digest::of),
                state,
                before: digests(before),
            },
            files: ConfigSet::new(files.clone()).map_err(|error| error.to_string())?,
        })
    }

    pub(super) fn encode(&self) -> Result<Vec<u8>, String> {
        let mut bytes = serde_json::to_vec(&self.head).map_err(|error| error.to_string())?;
        bytes.push(b'\n');
        bytes.extend(self.files.encode().map_err(|error| error.to_string())?);
        // Whoever finishes the pull must be able to read it.
        if bytes.len() as u64 > MAX_BYTES {
            return Err("too many files for one pull; delete those that are no configs".into());
        }
        Ok(bytes)
    }

    fn decode(bytes: &[u8]) -> Result<Self, String> {
        let end = bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .ok_or("it has no first line")?;
        let (head, files) = bytes.split_at(end);
        let head: Head = serde_json::from_slice(head).map_err(|error| error.to_string())?;
        if head.schema != SCHEMA {
            return Err(format!("schema {} is not supported", head.schema));
        }
        let files = files.get(1..).unwrap_or_default();
        Ok(Self {
            head,
            files: ConfigSet::decode(files).map_err(|error| error.to_string())?,
        })
    }

    /// The replacement a command left unfinished, if there is one.
    pub(super) fn left(path: &Path) -> Result<Option<Self>, CopyError> {
        let Some(bytes) = read_if_there(path, MAX_BYTES)? else {
            return Ok(None);
        };
        Self::decode(&bytes)
            .map(Some)
            .map_err(|reason| CopyError::Invalid {
                path: path.to_path_buf(),
                reason: format!(
                    "an interrupted pull cannot be finished ({reason}); delete this file and \
                     run `vsd config pull --discard-local`"
                ),
            })
    }

    /// Whether a copy with this state file is the one to replace, or is
    /// replaced already. One a person moved away or put back from
    /// elsewhere since is not.
    pub(super) fn is_of(&self, state: Option<&[u8]>) -> bool {
        let now = state.map(Digest::of);
        now == self.head.state_before || now == Some(Digest::of(self.head.state.as_bytes()))
    }

    /// Whether the state file is the new one: all files were replaced
    /// before it. A state that stays the same says nothing about the files.
    pub(super) fn is_done(&self, state: Option<&[u8]>) -> bool {
        let new = Digest::of(self.state());
        self.head.state_before != Some(new) && state == Some(self.state())
    }

    /// The files of `present` with an edit that the replacement changes: the
    /// edit was not made on the new file.
    pub(super) fn conflicts(
        &self,
        present: &BTreeMap<ConfigName, Vec<u8>>,
    ) -> BTreeSet<ConfigName> {
        let present = digests(present);
        let new = digests(self.files.files());
        let before = &self.head.before;
        let names = before.keys().chain(new.keys());
        let edited = names.filter(|&name| {
            let (was, now, becomes) = (before.get(name), present.get(name), new.get(name));
            was != becomes && now != was && now != becomes
        });
        edited.cloned().collect()
    }

    pub(super) fn state(&self) -> &[u8] {
        self.head.state.as_bytes()
    }

    /// What is left to do for a copy with the files `present`: each file
    /// with its new bytes, or `None` to remove it. A file that is neither
    /// what it was nor what it becomes was edited since the command
    /// stopped: it stays.
    pub(super) fn steps(
        &self,
        present: &BTreeMap<ConfigName, Vec<u8>>,
    ) -> Vec<(&ConfigName, Option<&[u8]>)> {
        let present = digests(present);
        let new = self.files.files();
        let before = &self.head.before;
        let removed = before.keys().filter(|name| !new.contains_key(*name));
        new.keys()
            .chain(removed)
            .filter(|name| present.get(*name) == before.get(*name))
            .map(|name| (name, new.get(name).map(Vec::as_slice)))
            .filter(|(name, bytes)| present.get(*name).copied() != bytes.map(Digest::of))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, &str)]) -> BTreeMap<ConfigName, Vec<u8>> {
        list.iter()
            .map(|(name, text)| (ConfigName::new(*name).unwrap(), text.as_bytes().to_vec()))
            .collect()
    }

    #[test]
    fn a_written_replacement_reads_back_and_a_damaged_one_is_refused() {
        let new = files(&[("app.env", "A=\n2\n"), ("empty", "")]);
        let state = "schema = 7\n".to_owned();
        let made = Replacement::new(&files(&[("old", "x")]), Some(b"s"), &new, state).unwrap();
        let bytes = made.encode().unwrap();
        assert_eq!(Replacement::decode(&bytes).unwrap(), made);
        assert!(Replacement::decode(&bytes[..bytes.len() - 1]).is_err());
        assert!(Replacement::decode(b"").is_err());
        assert!(made.is_of(Some(b"s")));
        assert!(made.is_of(Some(b"schema = 7\n")));
        assert!(!made.is_of(None));
    }

    /// A record nobody could read would stop every later command.
    #[test]
    fn a_replacement_that_would_not_read_back_is_not_written() {
        let before: BTreeMap<_, _> = (0..9000)
            .map(|n| {
                let name = format!("{n:0>250}");
                (ConfigName::new(name).unwrap(), Vec::new())
            })
            .collect();
        let made = Replacement::new(&before, None, &files(&[]), String::new()).unwrap();
        let room = usize::try_from(CONFIG_SET_MAX_BYTES).unwrap();
        assert!(made.encode().unwrap().len() > 2 * 1024 * 1024);
        let large = [(ConfigName::new("large").unwrap(), vec![b'x'; room - 4096])].into();
        let made = Replacement::new(&before, None, &large, String::new()).unwrap();
        assert!(made.encode().unwrap_err().contains("too many files"));
    }

    /// Whatever part of it is done, the rest is; a file edited since stays.
    #[test]
    fn only_what_is_left_is_done() {
        let before = files(&[("gone", "1"), ("kept", "1"), ("same", "1")]);
        let new = files(&[("added", "2"), ("kept", "2"), ("same", "1")]);
        let made = Replacement::new(&before, None, &new, String::new()).unwrap();
        let steps = |present: &[(&str, &str)]| -> Vec<(String, Option<String>)> {
            made.steps(&files(present))
                .into_iter()
                .map(|(name, bytes)| {
                    let text = bytes.map(|bytes| String::from_utf8(bytes.to_vec()).unwrap());
                    (name.to_string(), text)
                })
                .collect()
        };
        let (added, kept) = (
            ("added".to_owned(), Some("2".to_owned())),
            ("kept".to_owned(), Some("2".to_owned())),
        );
        let gone = ("gone".to_owned(), None);
        assert_eq!(
            steps(&[("gone", "1"), ("kept", "1"), ("same", "1")]),
            [added.clone(), kept, gone]
        );
        assert_eq!(steps(&[("kept", "2"), ("same", "1")]), vec![added.clone()]);
        assert_eq!(
            steps(&[("gone", "edited"), ("kept", "edited"), ("same", "1")]),
            [added]
        );
        assert_eq!(steps(&[("added", "2"), ("kept", "2"), ("same", "1")]), []);
    }
}
