//! Commands inside running containers (`podman exec`). The end of the
//! `podman exec` process does not end what it started, with a terminal or
//! without, so every command carries a mark in its environment by which its
//! processes are found.
use crate::{
    native::Native,
    runtime::{MESSAGE_BYTES, run, succeed, unsuccessful},
};
use std::time::Duration;
use vsdeploy_backend::{BackendError, EnterRequest, Inside, NativeCommand, Work};
use vsdeploy_domain::{ExecId, LogicalName, plan::Plan};

/// `KEY=VALUE` of the variable every process of a command inherits.
fn mark(exec: ExecId) -> String {
    format!("VSD_EXEC={exec}")
}

/// End the processes marked with `$1` and what they started: hang up and
/// terminate, as a closed terminal does, then kill after 2 seconds. Run in the
/// account's user namespace, where the processes of every user of a container
/// can be read and signalled. A process that emptied its environment is found
/// through its parent.
const END: &str = r#"
running() {
    found=$(grep -lszxF "$1" /proc/[0-9]*/environ 2>/dev/null | cut -d/ -f3)
    new=$found
    while [ -n "$new" ]; do
        next=
        for pid in $new; do
            next="$next $(cat /proc/"$pid"/task/*/children 2>/dev/null)"
        done
        new=$(echo $next)
        found="$found $new"
    done
    echo $found
}
left=$(running "$1")
[ -n "$left" ] || exit 0
kill -HUP $left 2>/dev/null
kill -TERM $left 2>/dev/null
for wait in 1 2 3 4 5 6 7 8 9 10; do
    sleep 0.2
    left="$(running "$1")"
    [ -n "$left" ] || exit 0
done
for again in 1 2 3 4 5; do
    kill -KILL $left 2>/dev/null
    sleep 0.1
    left="$(running "$1")"
    [ -n "$left" ] || exit 0
done
echo "still running: $left" >&2
exit 1
"#;

/// The full ID of the one running container the filter selects.
fn running_container(
    native: &Native,
    filter: String,
    work: &mut dyn Work,
) -> Result<Option<Inside>, BackendError> {
    let list = native
        .podman()
        .args(["ps", "--no-trunc", "--quiet", "--filter=status=running"])
        .arg(filter)
        .capture_output();
    let listed = succeed(work, &list, "podman ps")?;
    let ids = String::from_utf8_lossy(&listed.output);
    Ok(ids.split_whitespace().next().map(|id| Inside(id.into())))
}

pub(crate) fn inside(
    native: &Native,
    plan: &Plan,
    service: &LogicalName,
    work: &mut dyn Work,
) -> Result<Option<Inside>, BackendError> {
    let name = native.container(plan.installation_id(), plan.instance(), service);
    running_container(native, format!("--filter=name=^{name}$"), work)
}

pub(crate) fn still_runs(
    native: &Native,
    inside: &Inside,
    work: &mut dyn Work,
) -> Result<bool, BackendError> {
    let found = running_container(native, format!("--filter=id={}", inside.0), work)?;
    Ok(found.as_ref() == Some(inside))
}

pub(crate) fn enter(native: &Native, request: &EnterRequest<'_>) -> NativeCommand {
    let mut command = native
        .podman()
        .arg("exec")
        // Podman would take Ctrl-P Ctrl-Q out of the input and leave the
        // command behind.
        .arg("--detach-keys=")
        .arg(format!("--env={}", mark(request.exec)));
    if request.input {
        command = command.arg("--interactive");
    }
    if request.terminal {
        command = command.arg("--tty");
    }
    command
        .arg(&request.inside.0)
        .args(request.command.words().iter().cloned())
}

pub(crate) fn end(native: &Native, exec: ExecId, work: &mut dyn Work) -> Result<(), BackendError> {
    let command = native
        .despite_cancel()
        .podman()
        .args(["unshare", "sh", "-c", END, "sh"])
        .arg(mark(exec))
        .timeout(Duration::from_secs(20))
        .keep_log_tail(MESSAGE_BYTES);
    let action = "ending the command";
    let ended = run(work, &command, action)?;
    if ended.success() {
        Ok(())
    } else {
        Err(unsuccessful(action, &ended))
    }
}
