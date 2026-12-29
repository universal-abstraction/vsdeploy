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
/// through its parent, and remembered: its parent may end first. It is
/// remembered with the time it started, so another one that gets its number is
/// never taken for it, and each signal is sent right after that is checked.
const END: &str = r#"
# `PID:START` of a process that lives.
alive() {
    stat=$(cat /proc/"$1"/stat 2>/dev/null) || return 0
    set -- "$1" ${stat##*) }
    case "$2" in Z|X|"") return 0 ;; esac
    echo "$1:${21}"
}
add() {
    one=$(alive "$1")
    [ -n "$one" ] || return 0
    case " $all " in
        *" $one "*) ;;
        *) all="$all $one"; new="$new $1" ;;
    esac
}
look() {
    known=$all all= new=
    for one in $known; do
        [ "$(alive "${one%:*}")" != "$one" ] || add "${one%:*}"
    done
    for pid in $(grep -lszxF "$1" /proc/[0-9]*/environ 2>/dev/null | cut -d/ -f3); do
        add "$pid"
    done
    while [ -n "$new" ]; do
        from=$new new=
        for pid in $from; do
            for child in $(cat /proc/"$pid"/task/*/children 2>/dev/null); do
                add "$child"
            done
        done
    done
    left=
    for one in $all; do left="$left ${one%:*}"; done
    [ -n "$left" ] || exit 0
}
send() {
    for one in $all; do
        [ "$(alive "${one%:*}")" != "$one" ] || kill -"$1" "${one%:*}" 2>/dev/null
    done
}
all=
look "$1"
send HUP
send TERM
for wait in 1 2 3 4 5 6 7 8 9 10; do
    sleep 0.2
    look "$1"
done
for again in 1 2 3 4 5; do
    send KILL
    sleep 0.1
    look "$1"
done
echo "still running:$left" >&2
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

#[cfg(test)]
#[allow(clippy::disallowed_types, reason = "the script itself is under test")]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// A process without the mark, whose marked parent ends at the first
    /// signal, is ended too.
    #[test]
    fn what_hides_behind_a_parent_that_ends_is_ended_too() {
        let mark = mark(ExecId::generate());
        let child = "trap '' HUP TERM; echo $$; while :; do sleep 0.05; done";
        let parent = format!("env -i PATH=\"$PATH\" sh -c \"{child}\" & wait");
        let parent = parent.replace("$$", "\\$\\$");
        let mut started = Command::new("sh")
            .args(["-c", &parent])
            .env("VSD_EXEC", mark.trim_start_matches("VSD_EXEC="))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut hidden = String::new();
        let output = started.stdout.take().unwrap();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(output), &mut hidden).unwrap();
        let running = || {
            let stat = std::fs::read_to_string(format!("/proc/{}/stat", hidden.trim()));
            stat.is_ok_and(|stat| !stat.contains(") Z"))
        };
        assert!(running());
        let ended = Command::new("sh").args(["-c", END, "sh", &mark]).status();
        assert!(ended.unwrap().success());
        assert!(!running());
        started.wait().unwrap();
        // Nothing left is no error.
        let ended = Command::new("sh").args(["-c", END, "sh", &mark]).status();
        assert!(ended.unwrap().success());
    }
}
