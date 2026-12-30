//! The config files of one Installation between a working copy and the server
//! (D67). The files here ([`LocalCopy`]) are compared with the installed ones
//! one by one: what differs is an edit, which `config apply` and `deploy` take
//! along, and what has no edit follows the server. This side decides that;
//! against somebody who changes the Installation meanwhile guards the number
//! of the Revision a new one is made over.
use crate::{
    error::{Result, WorkspaceError},
    link::Link,
    settings,
    workdir::copy::{Installed, LocalCopy, Opened, Standing, Taking},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};
use vsdeploy_domain::{
    ConfigName, InstallationId, ReleaseId, RevisionId, RevisionNumber, config_set::ConfigSet,
};
use vsdeploy_protocol::{ConfigDownload, ReleaseExamples, ReleaseShow, RevisionConfigGet};

fn input(error: impl std::fmt::Display) -> WorkspaceError {
    WorkspaceError::Input(error.to_string())
}

/// The newest Release of the Project, which must have one.
pub async fn newest_release(link: &mut Link) -> Result<ReleaseId> {
    settings::newest_release(link)
        .await?
        .ok_or_else(|| input("the Project has no Release yet; publish one"))
}

async fn examples(link: &mut Link, release: ReleaseId) -> Result<BTreeMap<ConfigName, Vec<u8>>> {
    let (_, bytes) = link.ask(ReleaseExamples { release }).await?;
    decoded(&bytes)
}

fn decoded(bytes: &[u8]) -> Result<BTreeMap<ConfigName, Vec<u8>>> {
    let set = ConfigSet::decode(bytes);
    let set = set.map_err(|error| WorkspaceError::Transport(error.to_string()))?;
    Ok(set.files().clone())
}

/// The files of a Revision; by default those a new one is made over.
async fn of_revision(
    link: &mut Link,
    installation: InstallationId,
    revision: Option<RevisionId>,
) -> Result<(ConfigDownload, BTreeMap<ConfigName, Vec<u8>>)> {
    let query = RevisionConfigGet {
        installation,
        revision,
    };
    let (download, bytes): (ConfigDownload, _) = link.ask(query).await?;
    Ok((download, decoded(&bytes)?))
}

/// What a new version is made over: the installed Revision, or the newest
/// while nothing is installed.
#[derive(Clone, Debug, Default)]
pub struct Over {
    pub revision: Option<RevisionId>,
    /// Its Release.
    pub release: Option<ReleaseId>,
    /// Whether that one is installed.
    pub active: bool,
    pub installed: Installed,
}

/// The files the server has now.
pub async fn over(link: &mut Link, installation: InstallationId) -> Result<Over> {
    let detail = settings::of(link, installation).await?;
    if detail.latest_revision.is_none() {
        return Ok(Over::default());
    }
    let (download, files) = of_revision(link, installation, None).await?;
    Ok(Over {
        revision: Some(download.revision),
        release: Some(download.release),
        active: detail.summary.active.is_some(),
        installed: Installed {
            number: Some(download.base),
            files,
        },
    })
}

/// The local files beside the server's.
#[derive(Clone, Debug)]
pub struct Files {
    pub over: Over,
    pub standing: Standing,
}

/// Bring the files here without an edit to what is installed, and find the
/// edits. Without any files here there are none.
pub async fn refresh(link: &mut Link, copy: &LocalCopy) -> Result<Files> {
    let over = over(link, copy.installation()).await?;
    let standing = copy.refresh(&over.installed)?.unwrap_or_default();
    Ok(Files { over, standing })
}

/// The configs the code of a new version declares.
#[derive(Clone, Debug, Default)]
pub struct Declared {
    pub configs: BTreeSet<ConfigName>,
    /// Those it does not start without.
    pub required: BTreeSet<ConfigName>,
    pub examples: BTreeMap<ConfigName, Vec<u8>>,
}
impl Declared {
    /// Those of a Release.
    pub async fn by(link: &mut Link, release: ReleaseId) -> Result<Self> {
        let (detail, _) = link.ask(ReleaseShow { release }).await?;
        let required = detail.configs.iter().filter(|(_, config)| config.required);
        Ok(Self {
            required: required.map(|(name, _)| name.clone()).collect(),
            configs: detail.configs.keys().cloned().collect(),
            examples: examples(link, release).await?,
        })
    }
}

/// Start the files the code needs and neither the server nor this copy has,
/// from their examples; the answer names them. They are edits then like any
/// other.
pub fn start_missing(
    copy: &LocalCopy,
    files: &mut Files,
    declared: &Declared,
) -> Result<Vec<ConfigName>> {
    let here = copy.read()?;
    let installed = &files.over.installed;
    let mut started = Vec::new();
    for name in &declared.required {
        if here.contains_key(name) || installed.files.contains_key(name) {
            continue;
        }
        // One that `[prepare]` makes has no example yet: the server names it.
        let Some(example) = declared.examples.get(name) else {
            continue;
        };
        if copy.start(name, example, installed)? {
            let edit = (name.clone(), Some(example.clone()));
            files.standing.edited.extend([edit]);
            started.push(name.clone());
        }
    }
    Ok(started)
}

/// Edits on their way into a new version, with the files nobody edited.
#[derive(Clone, Debug)]
pub struct Carried {
    /// The Release of the Revision it is made over.
    pub(crate) release: Option<ReleaseId>,
    /// What the new version is made over; one installed since refuses it.
    pub(crate) base: Option<RevisionNumber>,
    pub(crate) set: ConfigSet,
    pub edited: Vec<ConfigName>,
    /// Those of them that are new and still what their example says.
    pub unedited: BTreeSet<ConfigName>,
    /// Files here that its code does not declare: they stay here.
    pub left: Vec<ConfigName>,
}

impl Carried {
    /// The lines of the edited files where a person still has to write a
    /// value.
    pub fn placeholders(&self) -> Vec<(ConfigName, usize)> {
        let files = self.set.files().iter();
        placeholders(files.filter(|(name, _)| self.edited.contains(name)))
    }
}

impl Files {
    /// [`Carried::placeholders`] of the installed files that `declared` has
    /// and nobody edited here: it runs with them, so they are no error.
    pub fn installed_placeholders(&self, declared: &Declared) -> Vec<(ConfigName, usize)> {
        let edits = self.standing.edits();
        let files = self.over.installed.files.iter();
        placeholders(
            files.filter(|(name, _)| declared.configs.contains(*name) && !edits.contains(name)),
        )
    }
}

/// The first line of each file that has what an example says in the place of a
/// value. A comment may speak of it.
fn placeholders<'f>(
    files: impl Iterator<Item = (&'f ConfigName, &'f Vec<u8>)>,
) -> Vec<(ConfigName, usize)> {
    files
        .filter_map(|(name, bytes)| {
            let line = bytes
                .split(|byte| *byte == b'\n')
                .position(has_placeholder)?;
            Some((name.clone(), line + 1))
        })
        .collect()
}

fn has_placeholder(line: &[u8]) -> bool {
    let line = line.trim_ascii_start();
    !line.starts_with(b"#")
        && !line.starts_with(b"//")
        && line.windows(8).any(|window| window == b"CHANGEME")
}

/// The edits among `files` as a new version has them whose code has the
/// `configs`. A file that was changed at both ends is an error: neither text
/// has the other's change.
pub fn carry(copy: &LocalCopy, files: &Files, configs: &Declared) -> Result<Carried> {
    copy.no_conflicts(&files.standing)?;
    let declared = |name: &ConfigName| configs.configs.contains(name);
    let mut set = files.over.installed.files.clone();
    let (mut edited, mut left) = (Vec::new(), Vec::new());
    for (name, bytes) in &files.standing.edited {
        match bytes {
            Some(bytes) if declared(name) => {
                set.insert(name.clone(), bytes.clone());
                edited.push(name.clone());
            }
            Some(_) => left.push(name.clone()),
            None if declared(name) => {
                set.remove(name);
                edited.push(name.clone());
            }
            None => {}
        }
    }
    set.retain(|name, _| declared(name));
    let installed = &files.over.installed.files;
    let unedited = edited.iter().filter(|name| {
        let example = configs.examples.get(*name);
        !installed.contains_key(*name) && example.is_some() && example == set.get(*name)
    });
    Ok(Carried {
        unedited: unedited.cloned().collect(),
        release: files.over.release,
        base: files.over.installed.number,
        set: ConfigSet::new(set).map_err(input)?,
        edited,
        left,
    })
}

/// Where a pull takes files from.
#[derive(Clone, Debug)]
pub enum Source {
    /// The Revision that is installed.
    Installed,
    Revision(RevisionId),
    /// The examples of a Release.
    Release(ReleaseId),
    /// The examples of the code in the directory, which the front end read.
    Directory(BTreeMap<ConfigName, Vec<u8>>),
}

/// What `config pull` did.
#[derive(Debug, Serialize)]
pub struct ConfigPullView {
    pub installation: InstallationId,
    /// The Revision the files are of; `None` for examples.
    pub revision: Option<RevisionId>,
    /// The Release of that Revision or of the examples; `None` for those of
    /// the directory.
    pub release: Option<ReleaseId>,
    pub directory: PathBuf,
    pub files: Vec<ConfigName>,
    /// Where the edits are now that were replaced.
    pub kept: Vec<PathBuf>,
}

/// Take files into the working copy: all of them, or only `file`. Edits it
/// would replace are an error unless `over_edits`; then what they were is
/// kept beside the files. What is taken and is not installed is an edit like
/// any other.
pub async fn pull(
    link: &mut Link,
    copy: &LocalCopy,
    source: &Source,
    file: Option<&ConfigName>,
    over_edits: bool,
) -> Result<ConfigPullView> {
    let over = over(link, copy.installation()).await?;
    let (revision, release, mut files) = match source {
        Source::Installed if over.revision.is_none() => {
            return Err(input(format!(
                "nothing was deployed to {} yet, so there are no files to take; --example takes \
                 the examples",
                copy.name()
            )));
        }
        Source::Installed => (over.revision, over.release, over.installed.files.clone()),
        Source::Revision(id) => {
            let (download, files) = of_revision(link, copy.installation(), Some(*id)).await?;
            (Some(download.revision), Some(download.release), files)
        }
        Source::Release(id) => (None, Some(*id), examples(link, *id).await?),
        Source::Directory(files) => (None, None, files.clone()),
    };
    if let Some(file) = file {
        let bytes = files
            .remove(file)
            .ok_or_else(|| unknown(file, files.keys()))?;
        files = BTreeMap::from([(file.clone(), bytes)]);
    }
    let taking = Taking {
        files,
        whole: file.is_none(),
        over_edits,
    };
    let kept = copy.take(&taking, &over.installed)?;
    Ok(ConfigPullView {
        installation: copy.installation(),
        revision,
        release,
        directory: copy.directory().to_path_buf(),
        files: taking.files.into_keys().collect(),
        kept: kept.iter().map(|name| copy.before(name)).collect(),
    })
}

fn unknown<'n>(name: &ConfigName, there: impl Iterator<Item = &'n ConfigName>) -> WorkspaceError {
    let there: Vec<&str> = there.map(ConfigName::as_str).collect();
    if there.is_empty() {
        return input(format!("there is no config {name}"));
    }
    input(format!(
        "there is no config {name}; there are: {}",
        there.join(", ")
    ))
}

/// What a file started from that was not here before.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum StartedFrom {
    Installed,
    Example,
}

/// A config file here, ready for an editor.
#[derive(Clone, Debug)]
pub struct Editing {
    pub file: ConfigName,
    pub path: PathBuf,
    /// `None` when it was here.
    pub started: Option<StartedFrom>,
    /// How the files here stood before.
    pub standing: Standing,
    /// Whether anything is installed yet.
    pub active: bool,
    over: Over,
    opened: Opened,
}

/// Make one config ready to edit: a file that is not here starts from the
/// installed one, or from `examples`, those of the code in the directory. The
/// name may be left out when there is one config. The editor itself is the
/// front end's.
pub async fn edit(
    link: &mut Link,
    copy: &LocalCopy,
    name: Option<ConfigName>,
    examples: &BTreeMap<ConfigName, Vec<u8>>,
) -> Result<Editing> {
    let Files { over, standing } = refresh(link, copy).await?;
    // A pull may have brought a file of a Release that is not here.
    let here = copy.read()?;
    let installed = over.installed.files.keys();
    let known = installed.chain(examples.keys()).chain(here.keys());
    let mut known: Vec<ConfigName> = known.cloned().collect();
    known.sort();
    known.dedup();
    let file = choose(name, &known)?;
    let installed = over.installed.files.get(&file);
    let (from, bytes) = match (installed, examples.get(&file).or(here.get(&file))) {
        (Some(bytes), _) => (StartedFrom::Installed, bytes),
        (None, Some(bytes)) => (StartedFrom::Example, bytes),
        (None, None) => return Err(unknown(&file, known.iter())),
    };
    let started = copy.start(&file, bytes, &over.installed)?.then_some(from);
    Ok(Editing {
        path: copy.path(&file),
        opened: copy.opened(&file)?,
        file,
        started,
        standing,
        active: over.active,
        over,
    })
}

/// After the editor: whether the file is an edit now. One that another
/// command replaced while it was open is an error, for its text may be the
/// one from before.
pub fn edited(copy: &LocalCopy, editing: &Editing) -> Result<bool> {
    let server = &editing.over.installed;
    copy.closed(&editing.opened)?;
    let standing = copy.look(server)?.unwrap_or_default();
    Ok(standing.edits().contains(&editing.file))
}

/// The config to edit: the one named, or the only one.
fn choose(name: Option<ConfigName>, known: &[ConfigName]) -> Result<ConfigName> {
    match (name, known) {
        (Some(name), _) if known.contains(&name) => Ok(name),
        (Some(name), _) => Err(unknown(&name, known.iter())),
        (None, [only]) => Ok(only.clone()),
        (None, []) => Err(input("the Project declares no configs")),
        (None, _) => {
            let names: Vec<&str> = known.iter().map(ConfigName::as_str).collect();
            Err(input(format!(
                "name the config to edit: {}",
                names.join(", ")
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_config_to_edit_is_known_or_the_only_one() {
        let name = |value: &str| ConfigName::new(value).unwrap();
        let both = [name("app.env"), name("db-password")];
        assert_eq!(
            choose(Some(name("app.env")), &both).unwrap(),
            name("app.env")
        );
        assert!(
            choose(Some(name("other")), &both)
                .unwrap_err()
                .to_string()
                .contains("there are: app.env, db-password")
        );
        assert!(choose(None, &both).is_err());
        assert_eq!(choose(None, &both[..1]).unwrap(), name("app.env"));
        assert!(choose(None, &[]).is_err());
    }

    #[test]
    fn a_placeholder_in_a_comment_is_none() {
        assert!(has_placeholder(b"PASSWORD=CHANGEME"));
        assert!(!has_placeholder(b"  # write over CHANGEME"));
        assert!(!has_placeholder(b"// CHANGEME"));
        assert!(!has_placeholder(b"PASSWORD=x"));
    }
}
