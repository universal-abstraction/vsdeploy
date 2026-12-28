//! Which `vsd` runs: the released one, or a development build that
//! `install.sh` put beside it as `vsd-dev` (D64). The two never share what
//! they keep on this machine: another protocol, profile format or journal of
//! the newer one must not get in the way of the other.
//!
//! The name of the program file decides, not its version: a build that is
//! run from its build tree is `vsd` and works as the released one would.
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edition {
    Released,
    Development,
}

impl Edition {
    /// The edition of the running program. Its file is asked, not the word
    /// it was called with, so a symbolic link of any name keeps the edition.
    pub fn current() -> Self {
        static CURRENT: OnceLock<Edition> = OnceLock::new();
        *CURRENT.get_or_init(|| std::env::current_exe().map_or(Self::Released, |it| Self::of(&it)))
    }

    fn of(program: &Path) -> Self {
        // Linux says so of a program whose file was replaced while it runs.
        let name = program.file_name().and_then(|name| name.to_str());
        let name = name.map(|name| name.strip_suffix(" (deleted)").unwrap_or(name));
        if name == Some(Self::Development.command()) {
            Self::Development
        } else {
            Self::Released
        }
    }

    /// The command a person types.
    pub fn command(self) -> &'static str {
        match self {
            Self::Released => "vsd",
            Self::Development => "vsd-dev",
        }
    }

    /// The directory of its own under the XDG directories and under
    /// `PREFIX/libexec`.
    pub fn directory(self) -> &'static str {
        match self {
            Self::Released => "vsdeploy",
            Self::Development => "vsdeploy-dev",
        }
    }

    /// Where it keeps the private files of the working copy at `root`. Those
    /// of a development build are inside `.vsd/`, which every version keeps
    /// out of Git and out of a Release.
    pub(crate) fn private(self, root: &Path) -> PathBuf {
        match self {
            Self::Released => root.join(".vsd"),
            Self::Development => root.join(".vsd/dev"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_of_the_program_file_decides() {
        for (program, edition) in [
            ("/home/me/.local/bin/vsd", Edition::Released),
            ("/home/me/.local/bin/vsd-dev", Edition::Development),
            ("/home/me/bin/vsd-dev (deleted)", Edition::Development),
            ("/src/vsd-dev/target/debug/vsd", Edition::Released),
            ("/usr/bin/vsd-devel", Edition::Released),
        ] {
            assert_eq!(Edition::of(Path::new(program)), edition, "{program}");
        }
    }
}
