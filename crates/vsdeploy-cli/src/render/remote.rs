//! The Remote profiles in `text` and `wide` (docs/contracts/cli-output.md,
//! "Remotes").
use super::{
    Render, Style,
    details::{fields, sections},
    table::{Column, NONE, table, text, wide},
};
use crate::{
    commands::remote::{AccessView, Profile, RemoteList, RemoteRow, RemoteView, StoreView},
    error::Result,
};
use vsdeploy_workspace::StoreName;

/// What `ssh` takes from its own configuration when the profile leaves a
/// field out.
const FROM_SSH: &str = "from the OpenSSH configuration";

pub(super) fn access(access: &AccessView) -> String {
    match access {
        AccessView::Sudo { runtime_user } => format!("sudo as {runtime_user}"),
        AccessView::Direct => "direct".to_owned(),
    }
}

/// A cell of a profile that can be used.
fn cell(row: &RemoteRow, show: impl FnOnce(&Profile) -> Option<String>) -> String {
    let shown = row.profile.as_ref().and_then(show);
    shown.unwrap_or_else(|| NONE.to_owned())
}

pub(super) const REMOTES: &[Column<RemoteRow>] = &[
    text("REMOTE", |row, _| row.name.clone()),
    text("HOST", |row, _| cell(row, |it| Some(it.host.clone()))),
    text("USER", |row, _| cell(row, |it| it.user.clone())),
    text("ACCESS", |row, _| cell(row, |it| Some(access(&it.access)))),
    text("STORES", |row, _| {
        cell(row, |it| {
            let names: Vec<&str> = it.stores.keys().map(StoreName::as_str).collect();
            (!names.is_empty()).then(|| names.join(", "))
        })
    }),
    wide("PORT", |row, _| {
        cell(row, |it| it.port.map(|port| port.to_string()))
    }),
    wide("SERVER BINARY", |row, _| {
        cell(row, |it| Some(it.server_binary.clone()))
    }),
    wide("FILE", |row, _| row.path.display().to_string()),
    // Last: a reason is a sentence.
    text("PROBLEM", |row, _| {
        row.reason.as_ref().map_or_else(
            || NONE.to_owned(),
            |reason| {
                let words: Vec<&str> = reason.split_whitespace().collect();
                words.join(" ")
            },
        )
    }),
];

impl Render for RemoteList {
    fn text(&self, style: &Style<'_>) -> Result<String> {
        if self.remotes.is_empty() {
            return Ok(format!(
                "No Remote profile in {}: `vsd remote example` prints one to start from",
                self.directory.display()
            ));
        }
        table(&self.remotes, REMOTES, style)
    }
}

type StoreRow<'a> = (&'a StoreName, &'a StoreView);

impl Render for RemoteView {
    fn text(&self, style: &Style<'_>) -> Result<String> {
        let profile = &self.profile;
        let or_ssh = |value: Option<String>| value.unwrap_or_else(|| FROM_SSH.to_owned());
        let head = fields(
            format!("Remote {}", self.name),
            &[
                ("file", self.path.display().to_string()),
                ("host", profile.host.clone()),
                ("user", or_ssh(profile.user.clone())),
                ("port", or_ssh(profile.port.map(|port| port.to_string()))),
                ("identity file", or_ssh(profile.identity_file.clone())),
                (
                    "ssh config",
                    profile
                        .ssh_config
                        .clone()
                        .unwrap_or_else(|| "the default".to_owned()),
                ),
                ("access", access(&profile.access)),
                ("server binary", profile.server_binary.clone()),
            ],
        );
        let rows: Vec<StoreRow<'_>> = profile.stores.iter().collect();
        let stores = if rows.is_empty() {
            format!(
                "No Store listed: `vsd store init {}/STORE` makes one and prints its entry",
                self.name
            )
        } else {
            let columns: &[Column<StoreRow<'_>>] = &[
                text("STORE", |row, _| row.0.to_string()),
                text("ID", |row, _| row.1.id.to_string()),
                text("PROTECTED", |row, _| {
                    if row.1.protected { "yes" } else { "no" }.to_owned()
                }),
            ];
            table(&rows, columns, style)?
        };
        Ok(sections(vec![head, stores]))
    }
}
