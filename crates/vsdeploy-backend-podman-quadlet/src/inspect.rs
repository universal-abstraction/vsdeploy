//! What a Plan needs to know about a built image (D15, B8): its content
//! identity without the labels vsd adds, its user and its declared volumes.
use crate::{
    native::Native,
    runtime::{MESSAGE_BYTES, run, succeed, unsuccessful},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use vsdeploy_backend::{BackendError, NativeCommand, Work};
use vsdeploy_domain::{Digest, LogicalName, manifest::Service, release::ArtifactIdentity};

/// The oldest Podman whose Quadlet knows every key vsd writes: `Notify=healthy`
/// came with 5.0, `NetworkAlias=` with 5.2.
const PODMAN_OLDEST: (u32, u32) = (5, 2);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ImageInfo {
    /// The image ID, as `Image=` names it.
    pub(crate) id: Digest,
    /// Layers and configuration without vsd's labels: equal for two builds
    /// of the same content.
    pub(crate) content: Digest,
    user: Option<String>,
    volumes: Vec<String>,
}

#[derive(Deserialize)]
struct Inspected {
    #[serde(rename = "RootFS")]
    root_fs: RootFs,
    #[serde(rename = "Config", default)]
    config: Config,
}

#[derive(Deserialize, Serialize)]
struct RootFs {
    #[serde(rename = "Layers", default)]
    layers: Vec<String>,
}

/// The parts of an image configuration that affect a running container.
#[derive(Default, Deserialize, Serialize)]
struct Config {
    #[serde(rename = "User", default)]
    user: Option<String>,
    #[serde(rename = "Env", default)]
    env: Option<Vec<String>>,
    #[serde(rename = "Cmd", default)]
    cmd: Option<Vec<String>>,
    #[serde(rename = "Entrypoint", default)]
    entrypoint: Option<Vec<String>>,
    #[serde(rename = "WorkingDir", default)]
    working_dir: Option<String>,
    #[serde(rename = "StopSignal", default)]
    stop_signal: Option<String>,
    #[allow(
        clippy::zero_sized_map_values,
        reason = "Podman writes VOLUME paths as a map to empty objects; the keys matter"
    )]
    #[serde(rename = "Volumes", default)]
    volumes: Option<BTreeMap<String, Empty>>,
    #[serde(rename = "Labels", default)]
    labels: Option<BTreeMap<String, String>>,
}

#[derive(Default, Deserialize, Serialize)]
struct Empty {}

/// Read the image of `identity`.
pub(crate) fn inspect(
    native: &Native,
    identity: &ArtifactIdentity,
    work: &mut dyn Work,
) -> Result<ImageInfo, BackendError> {
    let id = identity.image_digest();
    read(native.podman(), id, work)?.ok_or_else(|| {
        BackendError::refused(format!(
            "image {id} of the Release is not on this host: something other than vsd removed it, and \
             publishing again does not bring it back. Publish its files as a new Release and \
             deploy that"
        ))
    })
}

/// Read image `id` with `podman`, a `podman` command with the runtime
/// account's environment; `None` when the image does not exist.
pub(crate) fn read(
    podman: NativeCommand,
    id: Digest,
    work: &mut dyn Work,
) -> Result<Option<ImageInfo>, BackendError> {
    let command = podman
        .clone()
        .args(["image", "inspect", "--format", "json"])
        .arg(id.to_string())
        .capture_output();
    let command = command.keep_log_tail(MESSAGE_BYTES);
    let completed = run(work, &command, "podman image inspect")?;
    if !completed.success() {
        // Podman fails alike for a missing image and for a fault of its own;
        // only a list that succeeded says that the image is missing.
        let list = podman
            .args(["image", "ls", "--all", "--no-trunc", "--quiet"])
            .capture_output();
        let listed = succeed(work, &list, "podman image ls")?.output;
        let present = String::from_utf8_lossy(&listed)
            .lines()
            .any(|line| crate::images::image_id(line) == Some(id));
        return if present {
            Err(unsuccessful("podman image inspect", &completed))
        } else {
            Ok(None)
        };
    }
    let mut images: Vec<Inspected> = serde_json::from_slice(&completed.output)
        .map_err(|error| BackendError::failed(format!("podman image inspect: {error}")))?;
    let image = images
        .pop()
        .filter(|_| images.is_empty())
        .ok_or_else(|| BackendError::failed("podman image inspect: expected one image"))?;
    Ok(Some(ImageInfo::of(id, image)))
}

impl ImageInfo {
    fn of(id: Digest, mut image: Inspected) -> Self {
        if let Some(labels) = &mut image.config.labels {
            labels.retain(|key, _| !key.starts_with("io.vsdeploy."));
        }
        // An image with only vsd's labels has the content of one without any.
        image.config.labels = image.config.labels.filter(|labels| !labels.is_empty());
        let canonical = serde_json::to_vec(&(&image.root_fs, &image.config)).unwrap_or_default();
        Self {
            id,
            content: Digest::of(&canonical),
            user: image.config.user.filter(|user| !user.is_empty()),
            volumes: image
                .config
                .volumes
                .map_or_default(|volumes| volumes.into_keys().collect()),
        }
    }

    /// A `VOLUME` of the image that no mount of the service covers would be an
    /// anonymous volume, removed with the container at every stop. `mounts`
    /// are the paths the unit mounts: its volumes, the configs the Revision
    /// has and its tmpfs, the same set the unit is rendered with.
    pub(crate) fn covered_by<'p>(
        &self,
        name: &LogicalName,
        mounts: impl IntoIterator<Item = &'p str>,
    ) -> Result<(), BackendError> {
        let mounts: Vec<&str> = mounts.into_iter().collect();
        let covered = |path: &str| {
            let path = path.trim_end_matches('/');
            mounts.iter().any(|mount| {
                path == *mount
                    || path
                        .strip_prefix(*mount)
                        .is_some_and(|r| r.starts_with('/'))
            })
        };
        match self.volumes.iter().find(|path| !covered(path)) {
            None => Ok(()),
            Some(path) => Err(BackendError::refused(format!(
                "services.{name}: the image declares VOLUME {path}; mount a resource there \
                 (or a tmpfs if its data may be lost at every stop)"
            ))),
        }
    }

    /// The `UID[:GID]` the container runs as, numeric, so files vsd mounts can
    /// be mapped to the runtime account; `None` runs the image's own user.
    pub(crate) fn user_for(
        &self,
        name: &LogicalName,
        service: &Service,
    ) -> Result<Option<String>, BackendError> {
        if let Some(user) = service.user() {
            let (uid, gid) = user.ids();
            return Ok(Some(format!("{uid}:{}", gid.unwrap_or(uid))));
        }
        let numeric = self.user.as_deref().and_then(|user| {
            let (uid, gid) = user.split_once(':').unwrap_or((user, user));
            let uid: u32 = uid.parse().ok()?;
            let gid: u32 = gid.parse().ok()?;
            Some(format!("{uid}:{gid}"))
        });
        let mounts = !service.configs().is_empty()
            || !service.volumes().is_empty()
            || !service.env_file().is_empty();
        match (numeric, &self.user, mounts) {
            (Some(user), _, _) => Ok(Some(user)),
            (None, None, _) | (None, Some(_), false) => Ok(None),
            (None, Some(user), true) => Err(BackendError::refused(format!(
                "services.{name}: the image runs as {user:?}; set `user` to its numeric UID:GID \
                 so mounted files can be read"
            ))),
        }
    }
}

/// Refuse a Podman older than [`PODMAN_OLDEST`].
pub(crate) fn require_podman(native: &Native, work: &mut dyn Work) -> Result<(), BackendError> {
    podman_version(native.podman(), work).map(drop)
}

/// The version `podman` (the command given, with its environment) reports,
/// refused below [`PODMAN_OLDEST`]. A Podman that cannot answer, for example
/// without the account's runtime directory, is a failure that says why, not an
/// old version.
pub(crate) fn podman_version(
    podman: NativeCommand,
    work: &mut dyn Work,
) -> Result<String, BackendError> {
    let command = podman
        .args(["version", "--format", "{{.Client.Version}}"])
        .capture_output();
    let completed = succeed(work, &command, "podman version")?;
    let text = String::from_utf8_lossy(&completed.output);
    let version = text.trim();
    let mut numbers = version.split('.').map(str::parse::<u32>);
    let found = match (numbers.next(), numbers.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => Some((major, minor)),
        _ => None,
    };
    if found.is_some_and(|found| found >= PODMAN_OLDEST) {
        return Ok(version.to_owned());
    }
    let (major, minor) = PODMAN_OLDEST;
    Err(BackendError::refused(format!(
        "Podman {version} found; Podman {major}.{minor} or later is needed"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(json: &str) -> ImageInfo {
        let image: Inspected = serde_json::from_str(json).unwrap();
        ImageInfo::of(Digest::of(b"id"), image)
    }

    #[test]
    fn content_ignores_vsd_labels_but_not_the_rest() {
        let a = info(
            r#"{"RootFS":{"Layers":["sha256:1"]},"Config":{"User":"999","Labels":{"io.vsdeploy.operation":"a","x":"1"}}}"#,
        );
        let b = info(
            r#"{"RootFS":{"Layers":["sha256:1"]},"Config":{"User":"999","Labels":{"io.vsdeploy.operation":"b","x":"1"}}}"#,
        );
        let c = info(
            r#"{"RootFS":{"Layers":["sha256:2"]},"Config":{"User":"999","Labels":{"x":"1"}}}"#,
        );
        assert_eq!(a.content, b.content);
        assert_ne!(a.content, c.content);
        assert_eq!(a.user.as_deref(), Some("999"));
    }
}
