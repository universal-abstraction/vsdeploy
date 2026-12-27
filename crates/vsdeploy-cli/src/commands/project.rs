//! `vsd project`: the Project directory itself, without a server. A new
//! Project gets the context journal of its working copy (D31).
use crate::{
    error::{CliError, Result},
    output,
    progress::Ui,
    render::{self, Render},
};
use clap::{
    Args, Subcommand,
    builder::{PossibleValuesParser, TypedValueParser},
};
use serde::Serialize;
use std::path::{Path, PathBuf};
use vsdeploy_backends::manifest_definitions;
use vsdeploy_domain::manifest::BackendKind;
use vsdeploy_project::{self as project, ProjectError};
use vsdeploy_workspace::{ProjectId, workdir::WorkingCopy};

/// Which bytes of the Project a command captures.
#[derive(Args, Clone)]
pub(crate) struct Source {
    /// Capture this Git commit, tag or branch instead of the directory's
    /// bytes
    #[arg(long, value_name = "REF")]
    git_ref: Option<String>,
}
impl From<Source> for project::SourceOptions {
    fn from(value: Source) -> Self {
        Self {
            revision: value.git_ref,
        }
    }
}

#[derive(Subcommand)]
pub(crate) enum ProjectCommand {
    /// Initialize Project identity in an existing directory
    ///
    /// Preserves existing application and Git files. The generated manifest
    /// is incomplete: finish the deployment definition before bundle. An
    /// interrupted identity-only initialization resumes with the same
    /// Project ID.
    #[command(after_help = "Examples:\n  vsd project init --name my-app\n  \
                            vsd -C ./my-app project init")]
    Init {
        /// Project name [default: the directory's name]
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
    },
    /// Create a complete example Project in a new directory
    ///
    /// The destination must not exist. Every template is a commented example
    /// with a README.md; together they cover the manifest's features. The
    /// vsd repository keeps them in examples/, and docs/guide/ explains
    /// each part.
    Scaffold {
        /// New Project directory; must not already exist
        #[arg(value_name = "DIRECTORY", value_hint = clap::ValueHint::DirPath)]
        destination: PathBuf,
        /// Example application to create
        #[arg(long, value_name = "TEMPLATE", value_parser = PossibleValuesParser::new(
            vsdeploy_project::TEMPLATES.iter().map(|template| template.name())
        ))]
        template: String,
        /// Deployment backend
        #[arg(long, value_name = "BACKEND", value_parser = backend_kinds())]
        backend: BackendKind,
    },
    /// Validate the Project definition locally
    #[command(after_help = "Examples:\n  vsd project check\n  \
                            vsd -C ./my-app project check --git-ref HEAD")]
    Check {
        #[command(flatten)]
        source: Source,
    },
    /// List the source files that a publication would capture
    Files {
        #[command(flatten)]
        source: Source,
    },
    /// Save a captured source archive to a local file
    #[command(after_help = "Examples:\n  vsd project bundle --file release.tar")]
    Bundle {
        #[command(flatten)]
        source: Source,
        /// Save the archive to a new file; existing files are refused
        #[arg(long, value_name = "FILE", value_hint = clap::ValueHint::FilePath)]
        file: PathBuf,
    },
}

/// Reads a backend by its key; help and errors list the known ones.
fn backend_kinds() -> impl TypedValueParser<Value = BackendKind> {
    PossibleValuesParser::new(BackendKind::ALL.iter().map(|kind| kind.key()))
        .try_map(|key| key.parse::<BackendKind>())
}

impl ProjectCommand {
    /// A new Project has an ID to print; the others print what they read.
    pub(crate) fn prints_id(&self) -> bool {
        match self {
            Self::Init { .. } | Self::Scaffold { .. } => true,
            Self::Check { .. } | Self::Files { .. } | Self::Bundle { .. } => false,
        }
    }
}

#[derive(Serialize)]
struct BundleView<'a> {
    project_id: ProjectId,
    application_version: &'a vsdeploy_domain::Version,
    size: u64,
    sha256: vsdeploy_domain::Digest,
    #[serde(skip)]
    file: &'a Path,
}
impl Render for BundleView<'_> {
    fn text(&self, _: &render::Style<'_>) -> Result<String> {
        Ok(format!(
            "Archive of version {} written to {} · {} bytes · sha256 {}",
            self.application_version,
            self.file.display(),
            self.size,
            self.sha256
        ))
    }
}

/// The directory a local command works in: the Project the current
/// directory is in, else the current directory itself.
fn root() -> Result<PathBuf> {
    Ok(project::selected_root(Path::new("."), false)?)
}

/// Start the context journal of a new Project's working copy. Only this
/// and `vsd context use` create it (D31); failing to does not fail the
/// command.
fn start_journal(root: &Path, done: &project::Initialization) {
    let started = || -> Result<()> {
        let copy = WorkingCopy::new(root.canonicalize()?, done.project_id)?;
        Ok(copy.journal()?.create()?)
    };
    if let Err(error) = started() {
        eprintln!("vsd: cannot start the context: {error}");
    }
}

/// The sources as `project check` takes them, with the files of the
/// Installations: those are no sources, so only the ones of the directory
/// belong to its manifest.
async fn checked(source: Source) -> Result<project::Inspection> {
    let root = root()?;
    let as_it_is = source.git_ref.is_none();
    let inspection = project::inspect(root.clone(), source.into(), manifest_definitions()).await?;
    if inspection.configuration.status != project::ConfigurationStatus::Configured {
        return Err(ProjectError::Configuration(Box::new(inspection.configuration)).into());
    }
    if as_it_is {
        let problems = project::installations::problems(&root, &inspection.declared)?;
        if !problems.is_empty() {
            return Err(CliError::Usage(problems.join("\n")));
        }
    }
    Ok(inspection)
}

pub(crate) async fn run(command: ProjectCommand, ui: &Ui) -> Result<()> {
    let format = ui.format;
    match command {
        ProjectCommand::Scaffold {
            destination,
            template,
            backend,
        } => {
            let done = project::scaffold(
                destination.clone(),
                template.parse()?,
                backend,
                manifest_definitions(),
            )
            .await?;
            start_journal(&destination, &done);
            output::result(&done, format)
        }
        ProjectCommand::Init { name } => {
            // Where the person stands: a directory inside another Project
            // can be a Project of its own.
            let root = Path::new(".").canonicalize()?;
            if let Ok(outer) = project::selected_root(&root, false)
                && outer != root
            {
                eprintln!(
                    "vsd: this directory is inside the Project at {}; it becomes a separate one",
                    outer.display()
                );
            }
            let done = project::init(root.clone(), name, manifest_definitions()).await?;
            start_journal(&root, &done);
            output::result(&done, format)
        }
        ProjectCommand::Bundle { source, file } => {
            let work = project::bundle(root()?, source.into(), manifest_definitions());
            let bundle = ui.progress.interrupts.stoppable(work).await?;
            project::save_private(&bundle.path, &file).await?;
            let view = BundleView {
                project_id: bundle.project.project_id(),
                application_version: bundle.project.definition().version(),
                size: bundle.size,
                sha256: bundle.digest,
                file: &file,
            };
            output::result(&view, format)
        }
        ProjectCommand::Check { source } => output::result(&checked(source).await?, format),
        ProjectCommand::Files { source } => {
            let inspection =
                project::inspect(root()?, source.into(), manifest_definitions()).await?;
            output::result(&render::Files(&inspection), format)
        }
    }
}
