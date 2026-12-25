//! What an operation leaves at work when a command of it is stopped (D47).
//! `podman run` and `podman build` have containers started outside their
//! process group and outside the worker's unit, so neither a signal nor the
//! end of the unit ends them. Each is marked with its operation when it
//! starts: a check's container by a label, the steps of a build by the slice
//! they run in, which the build's working containers name in their record.
use crate::{
    native::Native,
    runtime::{run, running, show, succeed},
};
use std::path::{Path, PathBuf};
use vsdeploy_backend::{BackendError, Work};
use vsdeploy_domain::OperationId;

/// How often the removal of containers is tried: Podman fails the first one
/// when a container's monitor was killed before it.
const REMOVALS: usize = 3;

/// `KEY=VALUE` of the label on the containers of an operation's checks. Not
/// the label of images: a container inherits that one from its image.
pub(crate) fn check_label(operation: OperationId) -> String {
    format!("io.vsdeploy.check={operation}")
}

/// The slice an operation's builds run in. A dash would nest it.
pub(crate) fn build_slice(operation: OperationId) -> String {
    format!("vsdeploybuild{}.slice", operation.as_uuid().simple())
}

/// End and remove the checks and builds of `operation`.
pub(crate) fn settle(
    native: &Native,
    operation: OperationId,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let native = &native.despite_cancel();
    end_builds(native, operation, work)?;
    remove_until_gone(native, work, |work| {
        working_containers(native, operation, work)
    })?;
    end_checks(native, operation, work)
}

/// Kill and remove the containers of the operation's checks.
pub(crate) fn end_checks(
    native: &Native,
    operation: OperationId,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let native = &native.despite_cancel();
    let list = native
        .podman()
        .args(["ps", "--all", "--quiet"])
        .arg(format!("--filter=label={}", check_label(operation)))
        .capture_output();
    remove_until_gone(native, work, |work| {
        let listed = succeed(work, &list, "podman ps")?;
        let ids = String::from_utf8_lossy(&listed.output);
        Ok(ids.split_whitespace().map(str::to_owned).collect())
    })
}

/// Kill what runs in the slice of the operation's builds and drop the slice.
/// A plain stop would give a step that ignores the signal 90 seconds.
pub(crate) fn end_builds(
    native: &Native,
    operation: OperationId,
    work: &mut dyn Work,
) -> Result<(), BackendError> {
    let native = &native.despite_cancel();
    let slice = build_slice(operation);
    let shown = show(native, std::slice::from_ref(&slice), &["ActiveState"], work)?;
    if !shown.iter().any(|unit| running(unit.get("ActiveState"))) {
        return Ok(());
    }
    let kill = native
        .systemctl()
        .args(["kill", "--signal=SIGKILL", &slice]);
    // It fails for a slice whose last process ended meanwhile.
    run(work, &kill, "systemctl kill")?;
    let stop = native.systemctl().args(["stop", &slice]);
    succeed(work, &stop, "systemctl stop")?;
    Ok(())
}

/// Remove the containers `list` finds, again while it finds some.
fn remove_until_gone(
    native: &Native,
    work: &mut dyn Work,
    mut list: impl FnMut(&mut dyn Work) -> Result<Vec<String>, BackendError>,
) -> Result<(), BackendError> {
    for _ in 0..REMOVALS {
        let left = list(work)?;
        if left.is_empty() {
            return Ok(());
        }
        let remove = native.podman().args(["rm", "--force", "--time=0"]);
        run(work, &remove.args(left), "podman rm")?;
    }
    if list(work)?.is_empty() {
        return Ok(());
    }
    Err(BackendError::failed("podman rm"))
}

/// The working containers a stopped build of the operation left. Podman lists
/// them but not what they belong to; that is in the record the builder keeps
/// with each, which has the options of its build.
fn working_containers(
    native: &Native,
    operation: OperationId,
    work: &mut dyn Work,
) -> Result<Vec<String>, BackendError> {
    let info = native
        .podman()
        .args([
            "info",
            "--format={{.Store.GraphDriverName}} {{.Store.GraphRoot}}",
        ])
        .capture_output();
    let answered = succeed(work, &info, "podman info")?;
    let answered = String::from_utf8_lossy(&answered.output);
    let (driver, root) = answered
        .trim()
        .split_once(' ')
        .ok_or_else(|| BackendError::failed("reading the answer of podman info"))?;
    let containers = Path::new(root).join(format!("{driver}-containers"));
    built_in(&containers, &build_slice(operation))
        .map_err(|error| BackendError::failed(format!("reading Podman's containers: {error}")))
}

/// The names of the directories in `containers` whose builder's record names
/// `slice`.
fn built_in(containers: &Path, slice: &str) -> std::io::Result<Vec<String>> {
    let entries = match std::fs::read_dir(containers) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut found = Vec::new();
    for entry in entries {
        let container: PathBuf = entry?.path();
        // Only a builder's container has the record; others come and go.
        let Ok(record) = std::fs::read_to_string(container.join("userdata/buildah.json")) else {
            continue;
        };
        if record.contains(slice) {
            found.extend(
                container
                    .file_name()
                    .map(|id| id.to_string_lossy().into_owned()),
            );
        }
    }
    Ok(found)
}
