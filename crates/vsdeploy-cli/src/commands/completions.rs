//! `vsd completions`: a completion script for a shell, generated from the
//! command tree this binary parses its own command line with
//! (`crate::help::command`), so the script never names a command, an option
//! or a value that this `vsd` does not take. Nothing else is read: no
//! Project, no Remote profile, no journal, no server. The names of objects
//! (a Target, an Installation, a Revision) are therefore not completed
//! (docs/extensions.md).
#![allow(
    clippy::doc_markdown,
    reason = "the doc comments of clap types are help text, printed as written"
)]
use crate::error::Result;
use clap::ValueEnum;
use std::io::Write;

/// A shell `vsd` prints a completion script for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum Shell {
    Bash,
    Zsh,
    Fish,
}

impl Shell {
    fn generator(self) -> clap_complete::Shell {
        match self {
            Self::Bash => clap_complete::Shell::Bash,
            Self::Zsh => clap_complete::Shell::Zsh,
            Self::Fish => clap_complete::Shell::Fish,
        }
    }
}

#[derive(clap::Args)]
pub(crate) struct CompletionsArgs {
    /// The shell that reads the script
    #[arg(value_name = "SHELL", value_enum)]
    shell: Shell,
}

/// The completion script of `shell` for this `vsd`.
pub(crate) fn script(shell: Shell) -> Vec<u8> {
    let mut command = crate::help::command();
    let name = command.get_name().to_owned();
    let mut script = Vec::new();
    clap_complete::generate(shell.generator(), &mut command, name, &mut script);
    script
}

/// Print the script; where it is installed is the person's choice.
pub(crate) fn run(args: &CompletionsArgs) -> Result<()> {
    let script = script(args.shell);
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(&script)?;
    stdout.flush()?;
    Ok(())
}

#[cfg(test)]
#[path = "completions_tests.rs"]
mod tests;
