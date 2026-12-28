//! Installations of a Project on a Target. Commands take Installation IDs;
//! a name is resolved first (`crate::references`), so the journal of the
//! server always names exactly one Installation.
use crate::{
    error::{Result, WorkspaceError},
    link::Link,
    operations::OperationAnswer,
};
use vsdeploy_domain::{
    InstallationId, InstallationName, LogicalName,
    operation::command::{InstallationCreate, InstallationRemove},
    resource::ResourceState,
    settings::SettingsInput,
};
use vsdeploy_protocol::{
    ErrorCode, InstallationDetail, InstallationEntry, InstallationList, InstallationPage,
    InstallationSelector, InstallationShow, PageLimit,
    selector::{Lookup, Resolve},
};

/// Refuse a name an Installation of the Project has already. The server
/// refuses it too, but only once the person has answered every question.
pub async fn name_free(link: &mut Link, name: &InstallationName) -> Result<()> {
    let named = Lookup::Installation(InstallationSelector::Name(name.clone()));
    let query = Resolve {
        lookups: vec![named],
    };
    match link.ask(query).await {
        Ok(_) => Err(WorkspaceError::Input(format!(
            "an Installation named {name} exists already"
        ))),
        Err(WorkspaceError::Server {
            code: ErrorCode::NotFound,
            ..
        }) => Ok(()),
        Err(error) => Err(error),
    }
}

/// Create an Installation; its first Revision starts with `settings`.
pub async fn create(
    link: &mut Link,
    name: InstallationName,
    settings: SettingsInput,
    wait: bool,
) -> Result<OperationAnswer> {
    link.run(InstallationCreate { name, settings }, wait).await
}

/// The volumes with data that the removal of an Installation deletes for
/// good; one that was only reserved was never created.
pub async fn lost_with(link: &mut Link, installation: InstallationId) -> Result<Vec<LogicalName>> {
    let detail = show(link, installation).await?;
    Ok(detail
        .resources
        .into_iter()
        .filter(|(_, resource)| !matches!(resource.state, ResourceState::Reserved))
        .map(|(name, _)| name)
        .collect())
}

/// The Installations of the Project that are not removed, newest first (by
/// creation time, then ID), collected from the server's pages; then the
/// rows after the named one and at most `limit`. `next` names the last row
/// shown when more remain: the `after` of the next call.
pub async fn list(
    link: &mut Link,
    limit: PageLimit,
    after: Option<InstallationName>,
) -> Result<InstallationPage> {
    let mut rows = Vec::new();
    let mut wire = None;
    loop {
        let query = InstallationList {
            limit: PageLimit::new(PageLimit::MAX)?,
            after: wire,
        };
        let (page, _) = link.ask(query).await?;
        rows.extend(page.installations);
        match page.next {
            Some(next) => wire = Some(next),
            None => break,
        }
    }
    ordered(rows, after.as_ref(), usize::from(limit.get()))
}

/// The list contract of `installation ls` (docs/contracts/cli-output.md).
fn ordered(
    mut rows: Vec<InstallationEntry>,
    after: Option<&InstallationName>,
    limit: usize,
) -> Result<InstallationPage> {
    rows.sort_by(|left, right| {
        let (left, right) = (&left.summary, &right.summary);
        let newest = right.created_at.cmp(&left.created_at);
        newest.then_with(|| left.id.cmp(&right.id))
    });
    let start = match after {
        Some(name) => {
            let found = rows.iter().position(|row| &row.summary.name == name);
            found.map(|index| index + 1).ok_or_else(|| {
                WorkspaceError::Input(format!("--after {name}: no such Installation in this list"))
            })?
        }
        None => 0,
    };
    let mut installations: Vec<InstallationEntry> = rows.into_iter().skip(start).collect();
    let more = installations.len() > limit;
    installations.truncate(limit);
    let next = more
        .then(|| installations.last().map(|row| row.summary.name.clone()))
        .flatten();
    Ok(InstallationPage {
        installations,
        next,
    })
}

/// An Installation with what the backend observes of it now.
pub async fn show(link: &mut Link, installation: InstallationId) -> Result<InstallationDetail> {
    let query = InstallationShow {
        installation: InstallationSelector::Id(installation),
        observe: true,
    };
    let (detail, _) = link.ask(query).await?;
    Ok(*detail)
}

/// Remove an Installation with its resources and configuration. A removal
/// that was interrupted is repeated by naming the Installation by ID.
pub async fn remove(
    link: &mut Link,
    installation: InstallationId,
    wait: bool,
) -> Result<OperationAnswer> {
    link.run(InstallationRemove { installation }, wait).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsdeploy_domain::{
        Timestamp,
        installation::{Lifecycle, RunIntent},
    };

    fn row(name: &str, id: &str, created: u64) -> InstallationEntry {
        let summary = vsdeploy_protocol::InstallationSummary {
            id: id.parse().unwrap(),
            name: InstallationName::new(name).unwrap(),
            lifecycle: Lifecycle::Active,
            latest_revision: None,
            run_intent: RunIntent::Stopped,
            active: None,
            prepared: None,
            attention: None,
            since: None,
            created_at: Some(Timestamp::from_unix_millis(created)),
            baseline: None,
        };
        InstallationEntry {
            summary,
            runtime: vsdeploy_protocol::RuntimeView::NothingActive,
        }
    }

    fn names(page: &InstallationPage) -> Vec<&str> {
        page.installations
            .iter()
            .map(|row| row.summary.name.as_str())
            .collect()
    }

    /// Rows from several server pages are ordered as one list before the
    /// anchor and the limit apply; equal creation times are ordered by ID.
    #[test]
    fn installations_are_ordered_across_pages_before_the_anchor_and_limit() {
        let rows = vec![
            row("alpha", "00000000-0000-4000-8000-000000000003", 10),
            row("beta", "00000000-0000-4000-8000-000000000002", 30),
            row("gamma", "00000000-0000-4000-8000-000000000001", 30),
            row("delta", "00000000-0000-4000-8000-000000000004", 20),
        ];
        let all = ordered(rows.clone(), None, 10).unwrap();
        assert_eq!(names(&all), ["gamma", "beta", "delta", "alpha"]);
        assert_eq!(all.next, None);
        let first = ordered(rows.clone(), None, 2).unwrap();
        assert_eq!(names(&first), ["gamma", "beta"]);
        let anchor = first.next.clone().unwrap();
        assert_eq!(anchor.as_str(), "beta");
        let second = ordered(rows.clone(), Some(&anchor), 2).unwrap();
        assert_eq!(names(&second), ["delta", "alpha"]);
        assert_eq!(second.next, None);
        let missing = InstallationName::new("omega").unwrap();
        assert!(ordered(rows, Some(&missing), 2).is_err());
    }
}
