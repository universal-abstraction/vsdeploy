//! The code of a new version: a Release the command names, or what is in the
//! directory of the Project. The directory's code gets a Release only when
//! none has it yet.
use super::deploy::Going;
use crate::{error::Result, render::operations::release_name, run::Stage};
use vsdeploy_backends::manifest_definitions;
use vsdeploy_domain::{ReleaseId, payload::Payload};
use vsdeploy_project::{self as project, Bundle, Checkout, NoAnswer};
use vsdeploy_protocol::{InstallationDetail, ReleaseSummary};
use vsdeploy_workspace::{
    WorkspaceError,
    config::Declared,
    deploy,
    operations::OperationAnswer,
    references::{BoundInstallation, BoundRelease},
    releases::{self, CodeHere, Publication},
};

/// `None` for a directory that is not in Git.
type GitSays = std::result::Result<Option<Checkout>, NoAnswer>;

/// The code of a directory, captured once: what is checked, compared and
/// published are the same bytes.
pub(super) struct Here {
    bundle: Bundle,
    checkout: GitSays,
    /// The Release that had this code already.
    published: Option<ReleaseSummary>,
    /// The one this command published.
    made: Option<ReleaseId>,
}

/// Where the code of a new version comes from.
pub(super) enum Code {
    Named(ReleaseId),
    Here(Box<Here>),
}

/// "main 4a91092b, 2 files not committed".
fn described(checkout: &GitSays) -> String {
    let checkout = match checkout {
        Ok(Some(checkout)) => checkout,
        Ok(None) => return "not in Git".to_owned(),
        Err(NoAnswer) => return "Git did not say of which commit".to_owned(),
    };
    let commit = checkout.commit.as_str();
    let commit = commit.get(..8).unwrap_or(commit);
    let branch = checkout.branch.as_deref().unwrap_or("no branch");
    match checkout.uncommitted {
        0 => format!("{branch} {commit}"),
        1 => format!("{branch} {commit}, 1 file not committed"),
        files => format!("{branch} {commit}, {files} files not committed"),
    }
}

impl Here {
    /// `detail` is of the Installation it goes to, if there is one yet.
    async fn capture(stage: &mut Stage<'_>, detail: Option<&InstallationDetail>) -> Result<Self> {
        let root = stage.site.copy()?.root().to_path_buf();
        let interrupts = &stage.ui.progress.interrupts;
        let sources = project::SourceOptions::default();
        let work = project::bundle(root.clone(), sources, manifest_definitions());
        let bundle = interrupts.stoppable(work).await?;
        let checkout = project::checkout(root, &bundle, manifest_definitions()).await;
        let as_commit = |commit: &_| bundle.digest_as_commit(commit).ok();
        let here = CodeHere {
            package: bundle.digest,
            as_commit: &as_commit,
        };
        let active = detail.and_then(|detail| detail.summary.active.as_ref());
        let installed = active.map(|active| active.release);
        let published = releases::with_code(&mut stage.link, here, installed).await?;
        Ok(Self {
            bundle,
            checkout,
            published,
            made: None,
        })
    }

    /// What a person is told before anything is done with it.
    fn say(&self, detail: Option<&InstallationDetail>) {
        let described = described(&self.checkout);
        let release = match &self.published {
            Some(release) => release_name(release.sequence, &release.version),
            None => "a new Release".to_owned(),
        };
        eprintln!("Takes the code here: {release}, {described}");
        let sections = self.bundle.project.definition().sections();
        let went_back = detail.is_some_and(|detail| detail.went_back);
        if self.published.is_none() && went_back && sections.prepare().is_some() {
            eprintln!(
                "vsd: a [prepare] step makes a part of this code, so nobody can tell whether it is \
                 the code a rollback left"
            );
        }
    }
}

impl Code {
    /// The code `going` is about: `named`, else the directory's, which only
    /// goes along when a person is asked about it or the command says it
    /// (`publish`).
    pub(super) async fn of(
        stage: &mut Stage<'_>,
        (going, publish): (&Going, bool),
        installation: &BoundInstallation,
        named: Option<&BoundRelease>,
        detail: &InstallationDetail,
    ) -> Result<Self> {
        if let Some(release) = named {
            return Ok(Self::Named(release.id));
        }
        let on = Box::new(stage.on(installation));
        if stage.site.work.is_none() {
            return Err(WorkspaceError::NoCodeHere(on).into());
        }
        let action = going.action(Some(installation), None);
        if !publish && !stage.asking_about(&action, true).asks() {
            return Err(WorkspaceError::CodeNotNamed(on).into());
        }
        Self::here(stage, Some(detail)).await
    }

    /// The directory's code.
    pub(super) async fn here(
        stage: &mut Stage<'_>,
        detail: Option<&InstallationDetail>,
    ) -> Result<Self> {
        let here = Here::capture(stage, detail).await?;
        here.say(detail);
        Ok(Self::Here(Box::new(here)))
    }

    /// The Release that has it, if one does.
    pub(super) fn release(&self) -> Option<ReleaseId> {
        match self {
            Self::Named(release) => Some(*release),
            Self::Here(here) => {
                let published = here.published.as_ref().map(|release| release.id);
                published.or(here.made)
            }
        }
    }

    /// Whether it is the code of `installed`. Code without a Release is new,
    /// also where nothing is installed.
    pub(super) fn is_of(&self, installed: Option<ReleaseId>) -> bool {
        let release = self.release();
        release.is_some() && release == installed
    }

    /// The configs it declares.
    pub(super) async fn declared(&self, stage: &mut Stage<'_>) -> Result<Declared> {
        match self {
            Self::Named(release) => Ok(Declared::by(&mut stage.link, *release).await?),
            Self::Here(here) => {
                let sections = here.bundle.project.definition().sections();
                let configs = sections.configs();
                let required = configs.iter().filter(|(_, config)| config.required());
                let root = stage.site.copy()?.root();
                Ok(Declared {
                    required: required.map(|(name, _)| name.clone()).collect(),
                    configs: configs.keys().cloned().collect(),
                    examples: project::examples(root, manifest_definitions())?,
                })
            }
        }
    }

    /// For the table: which code of the directory it is.
    pub(super) fn described(&self) -> Option<String> {
        match self {
            Self::Named(_) => None,
            Self::Here(here) => Some(described(&here.checkout)),
        }
    }

    /// Its Release, published as the first step of `then` when there is none.
    pub(super) async fn published(
        &mut self,
        stage: &mut Stage<'_>,
        then: deploy::Then,
    ) -> Result<(ReleaseId, Option<OperationAnswer>)> {
        if let Some(release) = self.release() {
            return Ok((release, None));
        }
        let here = match self {
            Self::Named(release) => return Ok((*release, None)),
            Self::Here(here) => here,
        };
        let publication = Publication {
            project_name: here.bundle.project.definition().sections().name().clone(),
            package: Payload::new(here.bundle.size, here.bundle.digest)?,
            archive: &here.bundle.path,
        };
        let (release, answer) = deploy::publish(&mut stage.link, then, publication).await?;
        here.made = Some(release);
        Ok((release, Some(answer)))
    }
}
