//! Which configuration copy follows a publish to its Release (D31): the one
//! a person works on. What the context cannot tell is an answer too, so a
//! front end never passes over it: a copy that stays on the old Release
//! deploys the old code.
use super::{WorkingCopy, context::InstallationAt, copy::LocalCopy};
use crate::target::Target;
use vsdeploy_domain::InstallationName;

/// The copy that follows a publish on a Target.
#[derive(Debug)]
pub enum Following {
    /// The copy of the context's Installation.
    Copy(LocalCopy),
    /// The context names no Installation with a copy here; `others` have
    /// one, and it stays where it is.
    Nothing { others: Vec<InstallationName> },
    /// Whether there is a copy cannot be told.
    Unreadable(crate::WorkspaceError),
}
impl Following {
    pub fn copy(&self) -> Option<&LocalCopy> {
        match self {
            Self::Copy(copy) => Some(copy),
            Self::Nothing { .. } | Self::Unreadable(_) => None,
        }
    }
}

impl WorkingCopy {
    /// The copy that follows a publish on `target`; `at` is the
    /// Installation of the command's context.
    pub fn following(&self, target: &Target, at: Option<&InstallationAt>) -> Following {
        self.find_following(target, at)
            .unwrap_or_else(Following::Unreadable)
    }

    fn find_following(
        &self,
        target: &Target,
        at: Option<&InstallationAt>,
    ) -> crate::Result<Following> {
        if let Some(at) = at {
            let copy = self.copy(target, at.id, &at.name)?;
            if copy.load()?.is_some() {
                return Ok(Following::Copy(copy));
            }
        }
        let others = LocalCopy::names(self.root(), target)?;
        Ok(Following::Nothing { others })
    }
}
