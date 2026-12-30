//! A Project directory (D33): finding its root and identity, checking its
//! manifest, capturing its sources into a bundle, and the templates that
//! start a new one. Nothing here talks to a server or reads the state of a
//! working copy.
mod bundle;
mod capture;
pub(crate) mod description;
mod discovery;
mod error;
mod files;
mod filesystem;
mod history;
mod inspection;
pub mod installations;
mod policy;
mod prepare;
mod templates;

pub use bundle::{Bundle, bundle};
pub use capture::SourceOptions;
pub use description::*;
pub use discovery::{
    DiscoveredProject, DiscoveryError, LocatedProject, discover, examples, locate, selected_root,
};
pub use error::{Problems, ProjectError, Result};
pub use files::save_private;
pub use history::{Checkout, NoAnswer, came_before, checkout};
pub use inspection::{Inspection, inspect};
pub use templates::{Initialization, InitializationStatus, TEMPLATES, Template, init, scaffold};

pub use vsdeploy_domain::ProjectId;

/// Accept only canonical Project-relative paths.
pub(crate) fn relative(value: &str) -> crate::Result<()> {
    vsdeploy_domain::RelativePath::new(value)?;
    Ok(())
}

#[cfg(test)]
mod tests;
