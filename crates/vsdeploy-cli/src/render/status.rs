//! `vsd status` in `text` and `wide` (docs/contracts/cli-output.md,
//! "Status").
use super::{
    Render, Style,
    details::{attention, fields, running, runtime_table, state_line},
    operations::{release_name, revision_name},
    table::NONE,
};
use crate::{commands::status::Status, error::Result};
use vsdeploy_workspace::status::{CopyAnswer, CopySide, RevisionAnswer, ServerSide, Unpushed};

type Rows = Vec<(&'static str, String)>;

fn revision(revision: &RevisionAnswer, style: &Style<'_>) -> String {
    let label = &revision.label;
    let release = &label.release_label;
    format!(
        "{} · {}",
        revision_name(label.number, revision.id, style),
        release_name(release.sequence, &release.version)
    )
}

/// `text`, marked when what it names is not what the Installation runs.
fn marked(text: String, waits: bool) -> String {
    if waits {
        format!("{text}, not deployed")
    } else {
        text
    }
}

fn server_rows(server: &ServerSide, style: &Style<'_>) -> Rows {
    let detail = &server.installation;
    let or_none = |value: Option<String>| value.unwrap_or_else(|| NONE.to_owned());
    let prepared = server.prepared.as_ref().map(|it| revision(it, style));
    let newest = server
        .newest_revision
        .as_ref()
        .map(|it| marked(revision(it, style), server.revision_waits()));
    let release = server.newest_release.as_ref().map(|release| {
        let label = &release.label;
        let name = release_name(label.sequence, &label.version);
        marked(name, server.release_waits())
    });
    let mut rows = vec![
        ("server", format!("vsd-server {}", server.version)),
        ("active", running(&detail.summary, style)),
        (
            "state",
            detail
                .runtime
                .as_ref()
                .map_or_else(|| "not observed".to_owned(), state_line),
        ),
    ];
    if let Some(reason) = &detail.summary.attention {
        rows.push(("attention", attention(reason, style)));
    }
    rows.extend([
        ("prepared", or_none(prepared)),
        ("newest revision", or_none(newest)),
        ("newest release", or_none(release)),
    ]);
    rows
}

fn unpushed(changes: &Unpushed) -> String {
    let files = changes.files.iter().map(ToString::to_string);
    let release = changes.release.then(|| "the Release".to_owned());
    let parts: Vec<String> = files.chain(release).collect();
    if parts.is_empty() {
        "nothing".to_owned()
    } else {
        parts.join(", ")
    }
}

fn present(copy: &CopyAnswer, style: &Style<'_>) -> Rows {
    let release = copy.release_label.as_ref().map_or_else(
        || format!("Release {}", style.id(copy.release)),
        |label| release_name(label.sequence, &label.version),
    );
    let base = copy.base.map_or_else(
        || "based on no Revision".to_owned(),
        |number| format!("based on Revision {number}"),
    );
    let mut rows = vec![
        ("local copy", format!("{base}, for {release}")),
        ("not pushed", unpushed(&copy.unpushed)),
    ];
    if copy.outdated == Some(true) {
        rows.push((
            "outdated",
            "the server has a newer Revision with other files or another Release, so `vsd config push` is refused; see `vsd revision list`"
                .to_owned(),
        ));
    }
    rows.extend(copy.awaits.iter().map(|operation| {
        let id = style.id(operation);
        (
            "still running",
            format!("operation {id}, sent from here, will change the local copy"),
        )
    }));
    rows
}

fn copy_rows(copy: Option<&CopySide>, style: &Style<'_>) -> Rows {
    let one = |text: String| vec![("local copy", text)];
    match copy {
        None => one("not looked for: only the server knows which Installation this is".to_owned()),
        Some(CopySide::Absent) => one("none in this directory".to_owned()),
        Some(CopySide::Unusable { reason }) => one(format!("cannot be used: {reason}")),
        Some(CopySide::Present(copy)) => present(copy, style),
    }
}

impl Render for Status {
    fn text(&self, style: &Style<'_>) -> Result<String> {
        // The reason is the command's error, on standard error.
        let mut rows = self.server.as_ref().map_or_else(
            || {
                let code = self.server_error.as_ref().map_or("unknown", |it| &it.code);
                vec![("server", format!("cannot be asked ({code})"))]
            },
            |server| server_rows(server, style),
        );
        if self.own {
            rows.extend(copy_rows(self.copy.as_ref(), style));
        }
        let text = fields(format!("Status of {}", self.place), &rows);
        let server = self.server.as_ref().filter(|_| self.detailed);
        let runtime = server.and_then(|server| server.installation.runtime.as_ref());
        Ok(match runtime {
            Some(runtime) => format!("{text}\n\n{}", runtime_table(runtime, style)?),
            None => text,
        })
    }
}
