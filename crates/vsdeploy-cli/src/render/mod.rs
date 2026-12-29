//! What each answer prints in each format (docs/contracts/cli-output.md).
//! Every format consumes the same typed answer; this module only selects
//! and spells.
pub(crate) mod advice;
mod context;
mod details;
pub(crate) use context::version;
pub(crate) use details::{described, kept_because};
pub(crate) use lists::List;
pub(crate) use table::{span, unknown_column};
pub(crate) mod checks;
pub(crate) mod errors;
mod lists;
pub(crate) mod operations;
pub(crate) mod paint;
pub(crate) mod plan;
mod remedy;
mod remote;
mod state;
mod status;
mod symptoms;
mod table;
mod tree;
pub(crate) mod unfinished;

use crate::commands::{
    config::ConfigEditView,
    context::{ContextList, ContextView},
    installation::{ExportView, Unchanged},
};
use crate::error::Result;
use serde::Serialize;
use vsdeploy_domain::Timestamp;
use vsdeploy_project::{Initialization, Inspection};
use vsdeploy_protocol::{
    ExecPage, InstallationDetail, InstallationPage, NetworkDetail, NetworkPage, OperationDetail,
    OperationView, ReleaseDetail, ReleasePage, RevisionEntry, RevisionPage,
};
use vsdeploy_setup::{Installation, StoreAnswer};
use vsdeploy_workspace::{
    config::{ConfigInitView, ConfigPullView, ConfigPushView},
    deploy::{DeployView, LogsView},
    link::Answer,
    operations::OperationAnswer,
    pruning::Pruned,
    target::Target,
};

/// An ID for a test of what is printed: always the same, and shown with
/// eight digits (a random ID is shown longer when its start has no letter,
/// which would move every column after it).
#[cfg(test)]
pub(crate) fn fixed_id<T>(number: u32) -> T
where
    T: std::str::FromStr,
    T::Err: std::fmt::Debug,
{
    format!("a{number:07x}-4c71-4d2e-8a10-55c3e0f1b2a7")
        .parse()
        .unwrap()
}

/// How `text` and `wide` spell what they show.
#[derive(Clone, Copy)]
pub(crate) struct Style<'a> {
    pub(crate) wide: bool,
    /// `--no-trunc`: whole IDs also in `text`.
    pub(crate) whole: bool,
    /// Standard output is a terminal that takes color.
    pub(crate) color: bool,
    /// `--columns`: a list's columns by name, in this order.
    pub(crate) columns: Option<&'a [String]>,
    /// What relative times count from.
    pub(crate) now: Timestamp,
    target: Option<&'a Target>,
}

impl<'a> Style<'a> {
    pub(crate) fn new(wide: bool) -> Self {
        Self {
            wide,
            whole: false,
            color: false,
            columns: None,
            now: now(),
            target: None,
        }
    }

    #[must_use]
    pub(crate) fn with_columns(self, columns: &'a [String]) -> Self {
        Self {
            columns: Some(columns),
            ..self
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn at(self, now: Timestamp) -> Self {
        Self { now, ..self }
    }

    /// The style of the tables inside a detail: `--columns` is for lists.
    #[must_use]
    pub(crate) fn without_columns(self) -> Self {
        Self {
            columns: None,
            ..self
        }
    }

    /// An ID: its first 8 hex digits in `text` (D27a), whole in `wide` and
    /// with `--no-trunc`. A prefix that matches several objects is refused
    /// with the candidates, so a shown one is safe to type back.
    pub(crate) fn id(&self, id: impl std::fmt::Display) -> String {
        let whole = id.to_string();
        if self.wide || self.whole {
            return whole;
        }
        vsdeploy_domain::reference::shortened(&whole, vsdeploy_domain::reference::SHOWN_DIGITS)
    }

    /// "  on REMOTE/STORE" for the header of a detail, two spaces apart
    /// like its other parts.
    pub(crate) fn header_target(&self) -> String {
        self.target
            .map_or_else(String::new, |target| format!("  on {target}"))
    }

    /// " on REMOTE/STORE" when the answer names its Target.
    pub(crate) fn on_target(&self) -> String {
        self.target
            .map_or_else(String::new, |target| format!(" on {target}"))
    }
}

fn now() -> Timestamp {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        });
    Timestamp::from_unix_millis(millis)
}

/// An answer the CLI prints.
pub(crate) trait Render: Serialize {
    /// The `text` or `wide` form.
    fn text(&self, style: &Style<'_>) -> Result<String>;

    /// A hint for standard error after the `text` form, such as how to see
    /// the next page.
    fn hint(&self) -> Option<String> {
        None
    }

    /// The text is what an application printed, never what `vsd` says.
    fn verbatim(&self) -> bool {
        false
    }

    /// What `-o id` prints, one per line: the object the command created or
    /// chose, the rows of a list, the objects a prune removes, or the
    /// operation of a command that creates nothing. `None` for a command
    /// without one, which the CLI refuses before it runs
    /// ([`crate::cli::Cli::check`]).
    fn ids(&self) -> Option<Vec<String>> {
        None
    }
}

/// One match of an ambiguous prefix: the whole ID to copy, then what tells
/// it apart.
pub(crate) fn candidate_line(candidate: &vsdeploy_protocol::selector::Candidate) -> String {
    let mut parts = vec![
        candidate.reference.to_string(),
        candidate.reference.kind().to_owned(),
    ];
    parts.extend(candidate.name.as_ref().map(ToString::to_string));
    parts.extend(
        candidate
            .created_at
            .map(|at| format!("created {}", at.rfc3339())),
    );
    parts.join("  ")
}

fn one(id: &impl ToString) -> Vec<String> {
    vec![id.to_string()]
}

/// How a list continues: every list takes `--after ROW`, the first column
/// of the last row shown (D34).
fn more(row: &impl std::fmt::Display) -> String {
    format!("More: --after {row}")
}

fn each<T, I: ToString>(items: &[T], id: impl Fn(&T) -> I) -> Vec<String> {
    items.iter().map(|item| id(item).to_string()).collect()
}

impl<T: Render> Render for Answer<T> {
    fn ids(&self) -> Option<Vec<String>> {
        self.value.ids()
    }
    fn text(&self, style: &Style<'_>) -> Result<String> {
        self.value.text(&Style {
            target: Some(&self.target),
            ..*style
        })
    }
    fn hint(&self) -> Option<String> {
        self.value.hint()
    }
}

/// An operation answers with the object its result names; one that names
/// none, or has not finished, with its own ID.
impl Render for OperationAnswer {
    fn ids(&self) -> Option<Vec<String>> {
        Some(one(&subject(&self.operation)))
    }
    /// A Check adds a line per declared check (D40).
    fn text(&self, style: &Style<'_>) -> Result<String> {
        let mut lines = vec![operations::line(&self.operation, style)];
        lines.extend(operations::check_lines(&self.operation));
        lines.extend(operations::notice_lines(&self.operation));
        Ok(lines.join("\n"))
    }
}

fn subject(view: &OperationView) -> String {
    match view.detail.as_deref() {
        Some(OperationDetail::Published(release)) => release.summary.id.to_string(),
        Some(OperationDetail::InstallationCreated(installation)) => installation.id.to_string(),
        Some(OperationDetail::RevisionCreated(entry)) => entry.revision.id.to_string(),
        Some(OperationDetail::Prepared(plan)) => plan.plan.to_string(),
        Some(
            OperationDetail::Checked(_)
            | OperationDetail::Checking(_)
            | OperationDetail::Settled(_)
            | OperationDetail::Started { .. }
            | OperationDetail::Stopped(_)
            | OperationDetail::Cancelled(_)
            | OperationDetail::NetworkCreated(_)
            | OperationDetail::Ran(_)
            | OperationDetail::Gone,
        )
        | None => view.operation.to_string(),
    }
}

/// `operation show` and `operation cancel`: the operation itself, and
/// whether this machine sent it.
#[derive(Serialize)]
pub(crate) struct Operation<'a> {
    #[serde(flatten)]
    answer: &'a Answer<OperationAnswer>,
    sent_here: bool,
    /// `text` is the one result line of a command, not the operation's card.
    #[serde(skip)]
    result: bool,
}
impl<'a> Operation<'a> {
    /// `operation show`: the card.
    pub(crate) fn new(answer: &'a Answer<OperationAnswer>, sent_here: bool) -> Self {
        Self {
            answer,
            sent_here,
            result: false,
        }
    }
    /// `operation cancel`: the result line of the Cancel.
    pub(crate) fn result(answer: &'a Answer<OperationAnswer>, sent_here: bool) -> Self {
        Self {
            answer,
            sent_here,
            result: true,
        }
    }
}
impl Render for Operation<'_> {
    fn ids(&self) -> Option<Vec<String>> {
        Some(one(&self.answer.value.operation.operation))
    }
    fn text(&self, style: &Style<'_>) -> Result<String> {
        let answer = self.answer;
        if self.result {
            return answer.text(style);
        }
        let style = Style {
            target: Some(&answer.target),
            ..*style
        };
        Ok(details::operation(
            &answer.value.operation,
            &answer.target,
            self.sent_here,
            &style,
        ))
    }
}

/// A chain's operations (`deploy`, `rollback`), in the order they ran.
impl Render for DeployView {
    fn ids(&self) -> Option<Vec<String>> {
        Some(each(&self.steps, |step| step.operation.operation))
    }
    /// Its steps were reported on stderr; the result is what runs now.
    fn text(&self, style: &Style<'_>) -> Result<String> {
        let last = self.steps.last().map(|step| &step.operation);
        Ok(match last.and_then(|view| view.detail.as_deref()) {
            Some(vsdeploy_protocol::OperationDetail::Started { installation, .. }) => {
                operations::started(installation, None, style)
            }
            Some(
                vsdeploy_protocol::OperationDetail::RevisionCreated(_)
                | vsdeploy_protocol::OperationDetail::Settled(_),
            ) => last.map_or_else(String::new, |view| operations::line(view, style)),
            Some(_) | None => format!("Deployment succeeded{}", style.on_target()),
        })
    }
}

impl Render for ReleasePage {
    fn ids(&self) -> Option<Vec<String>> {
        Some(each(&self.releases, |release| release.id))
    }
    fn text(&self, style: &Style<'_>) -> Result<String> {
        lists::releases(self, style)
    }
    fn hint(&self) -> Option<String> {
        self.next.map(|row| more(&row))
    }
}
impl Render for ReleaseDetail {
    fn ids(&self) -> Option<Vec<String>> {
        Some(one(&self.summary.id))
    }
    fn text(&self, style: &Style<'_>) -> Result<String> {
        details::release(self, style)
    }
}
impl Render for InstallationPage {
    fn ids(&self) -> Option<Vec<String>> {
        Some(each(&self.installations, |entry| entry.summary.id))
    }
    fn text(&self, style: &Style<'_>) -> Result<String> {
        lists::installations(self, style)
    }
    fn hint(&self) -> Option<String> {
        self.next.as_ref().map(more)
    }
}
impl Render for InstallationDetail {
    fn ids(&self) -> Option<Vec<String>> {
        Some(one(&self.summary.id))
    }
    fn text(&self, style: &Style<'_>) -> Result<String> {
        details::installation(self, style)
    }
}
impl Render for ExecPage {
    fn text(&self, style: &Style<'_>) -> Result<String> {
        lists::execs(self, style)
    }
}
/// A network is named, never picked by its ID, so its answers have no
/// `-o id`.
impl Render for NetworkPage {
    fn text(&self, style: &Style<'_>) -> Result<String> {
        lists::networks(self, style)
    }
    fn hint(&self) -> Option<String> {
        self.next.as_ref().map(more)
    }
}
impl Render for NetworkDetail {
    fn text(&self, style: &Style<'_>) -> Result<String> {
        details::network(self, style)
    }
}
impl Render for RevisionPage {
    fn ids(&self) -> Option<Vec<String>> {
        Some(each(&self.revisions, |entry| entry.revision.id))
    }
    fn text(&self, style: &Style<'_>) -> Result<String> {
        lists::revisions(self, style)
    }
    /// Without the `#` of the first column, which a shell would read as a
    /// comment.
    fn hint(&self) -> Option<String> {
        self.next.map(|row| more(&row.get()))
    }
}
impl Render for RevisionEntry {
    fn ids(&self) -> Option<Vec<String>> {
        Some(one(&self.revision.id))
    }
    fn text(&self, style: &Style<'_>) -> Result<String> {
        Ok(details::revision(self, style))
    }
}
impl Render for vsdeploy_workspace::history::OperationHistory {
    fn ids(&self) -> Option<Vec<String>> {
        let mut ids = each(&self.operations, |entry| entry.operation.operation);
        ids.extend(each(&self.unconfirmed, |ticket| ticket.operation));
        Some(ids)
    }
    fn text(&self, style: &Style<'_>) -> Result<String> {
        lists::history(self, style)
    }
    fn hint(&self) -> Option<String> {
        let lines: Vec<String> = self
            .next
            .map(|row| more(&row))
            .into_iter()
            .chain(unreadable(&self.unreadable))
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}
impl Render for vsdeploy_workspace::ticket::Listed {
    fn ids(&self) -> Option<Vec<String>> {
        Some(each(&self.tickets, |ticket| ticket.operation))
    }
    fn text(&self, style: &Style<'_>) -> Result<String> {
        lists::tickets(&self.tickets, style)
    }
    fn hint(&self) -> Option<String> {
        unreadable(&self.unreadable)
    }
}

/// Ticket files that could not be read are named, never silently lost.
fn unreadable(paths: &[std::path::PathBuf]) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    let names: Vec<String> = paths
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    Some(format!(
        "vsd: skipped ticket files that cannot be read (another version or damaged; remove them if they are old): {}",
        names.join(", ")
    ))
}
impl<Id: Serialize + ToString + Copy + std::fmt::Display + Pruneable + PartialEq> Render
    for Pruned<Id>
{
    fn ids(&self) -> Option<Vec<String>> {
        Some(each(&self.retention.removed, ToString::to_string))
    }
    fn text(&self, style: &Style<'_>) -> Result<String> {
        Ok(details::pruned(self, Id::WHAT, style))
    }
}

/// What a prune removes, for its result line.
pub(crate) trait Pruneable {
    const WHAT: &'static str;
}
impl Pruneable for vsdeploy_domain::ReleaseId {
    const WHAT: &'static str = "Release";
}
impl Pruneable for vsdeploy_domain::RevisionId {
    const WHAT: &'static str = "Revision";
}
impl Render for ConfigPushView {
    fn ids(&self) -> Option<Vec<String>> {
        self.operation.ids()
    }
    fn text(&self, style: &Style<'_>) -> Result<String> {
        self.operation.text(style)
    }
}
impl Render for ConfigEditView {
    fn ids(&self) -> Option<Vec<String>> {
        self.push.as_ref().and_then(Render::ids)
    }
    fn text(&self, style: &Style<'_>) -> Result<String> {
        let push = self
            .push
            .as_ref()
            .map(|push| operations::line(&push.operation.operation, style));
        Ok(details::config_edit(self, push))
    }
}
impl Render for ExportView {
    fn text(&self, _: &Style<'_>) -> Result<String> {
        Ok(if self.changed {
            format!("Wrote {}", self.path.display())
        } else {
            format!("{} is up to date", self.path.display())
        })
    }
}
impl Render for Unchanged {
    fn text(&self, _: &Style<'_>) -> Result<String> {
        Ok("Nothing changed".to_owned())
    }
}
impl Render for StoreAnswer {
    fn ids(&self) -> Option<Vec<String>> {
        Some(one(&self.store.id))
    }
    fn text(&self, style: &Style<'_>) -> Result<String> {
        let _ = style;
        Ok(details::store(self))
    }
}
impl Render for Initialization {
    fn ids(&self) -> Option<Vec<String>> {
        Some(one(&self.project_id))
    }
    fn text(&self, style: &Style<'_>) -> Result<String> {
        let _ = style;
        Ok(details::initialization(self))
    }
}

impl Render for ConfigInitView {
    fn text(&self, style: &Style<'_>) -> Result<String> {
        Ok(details::config_init(self, style))
    }
}
impl Render for ConfigPullView {
    fn text(&self, style: &Style<'_>) -> Result<String> {
        Ok(details::config_pull(self, style))
    }
}
/// Logs are the text as it is; that older lines were dropped goes to stderr.
impl Render for vsdeploy_setup::Doctor {
    fn text(&self, _: &Style<'_>) -> Result<String> {
        Ok(context::doctor(self))
    }
}
impl Render for LogsView {
    fn text(&self, _: &Style<'_>) -> Result<String> {
        Ok(self.text.trim_end_matches('\n').to_owned())
    }
    fn verbatim(&self) -> bool {
        true
    }
    fn hint(&self) -> Option<String> {
        self.truncated
            .then(|| "vsd: older lines were dropped to keep the newest 1 MiB".to_owned())
    }
}
impl Render for Installation {
    fn text(&self, _: &Style<'_>) -> Result<String> {
        Ok(details::server(self))
    }
}
impl Render for ContextView {
    fn text(&self, style: &Style<'_>) -> Result<String> {
        Ok(context::current(self, style))
    }
}
impl Render for ContextList {
    fn text(&self, style: &Style<'_>) -> Result<String> {
        context::entries(self, style)
    }
}
impl Render for Inspection {
    fn text(&self, _: &Style<'_>) -> Result<String> {
        Ok(details::inspection(self))
    }
}

/// `project files`: the paths of the selected files, one per line.
#[derive(Serialize)]
#[serde(transparent)]
pub(crate) struct Files<'a>(pub(crate) &'a Inspection);
impl Render for Files<'_> {
    fn text(&self, _: &Style<'_>) -> Result<String> {
        Ok(details::files(self.0))
    }
}

#[cfg(test)]
mod tests;
