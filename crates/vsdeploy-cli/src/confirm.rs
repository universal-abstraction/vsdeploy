//! When a command asks a person first (D31), and the asking itself. The
//! policy guards a person against their own mistake; it authorizes nothing
//! (D13). A command never asks without a terminal: where it would, it needs
//! `--yes`.
use std::io::{IsTerminal, Write};
use vsdeploy_workspace::{Result, WorkspaceError, user::Confirm};

/// How much a command changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Weight {
    /// It adds or changes an object and nothing runs differently: publish,
    /// create, copy, prepare, check.
    Changes,
    /// It changes what runs: deploy, promote, rollback, start, stop,
    /// restart.
    Runs,
    /// It removes something.
    Removes,
}

/// What decides whether a command asks.
#[derive(Clone, Copy, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "facts that do not depend on each other, each read by its name"
)]
pub(crate) struct Policy {
    pub(crate) weight: Weight,
    /// The person's setting `confirm`.
    pub(crate) setting: Confirm,
    /// The Target's Store is marked protected in its Remote profile.
    pub(crate) protected: bool,
    /// The command itself says where it acts and on what: no value came
    /// from the journal or the environment.
    pub(crate) explicit: bool,
    /// It takes what is in the directory, which no address names: a person
    /// sees that before it goes on.
    pub(crate) content: bool,
    /// `--yes`: the answer was given in advance.
    pub(crate) yes: bool,
}

/// What a person is asked before a command goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Question {
    None,
    /// "Continue? [y/N]".
    Agree,
    /// Type the address of the Installation, its Target with it: staging and
    /// production often use the same names.
    Address,
}

impl Policy {
    /// The question of a command; `named` when it acts on one Installation.
    pub(crate) fn question(self, named: bool) -> Question {
        if self.yes {
            return Question::None;
        }
        if self.protected {
            return if named {
                Question::Address
            } else {
                Question::Agree
            };
        }
        let asks = match (self.weight, self.setting) {
            (Weight::Changes | Weight::Runs, Confirm::ContextUsed | Confirm::All)
                if self.content =>
            {
                true
            }
            (Weight::Changes, Confirm::ContextUsed | Confirm::All | Confirm::Never)
            | (Weight::Runs, Confirm::Never) => false,
            (Weight::Runs | Weight::Removes, Confirm::All) => true,
            // A removal whose scope was not written asks whatever the
            // setting.
            (Weight::Runs, Confirm::ContextUsed)
            | (Weight::Removes, Confirm::ContextUsed | Confirm::Never) => !self.explicit,
        };
        if asks {
            Question::Agree
        } else {
            Question::None
        }
    }
}

fn refused(what: &str) -> WorkspaceError {
    WorkspaceError::NotConfirmed(format!("not confirmed; {what}"))
}

/// A question without an answer yet: one that is given up ends its line, so
/// what the command says next starts on its own.
struct Unanswered;

impl Drop for Unanswered {
    fn drop(&mut self) {
        let _ = writeln!(std::io::stderr());
    }
}

/// Read a person's answer on a thread of its own: the command goes on
/// pinging the server and can be interrupted meanwhile, and a read that is
/// given up does not hold the process.
async fn read_answer() -> std::io::Result<String> {
    use std::io::BufRead as _;
    let (answered, answer) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let read = std::io::stdin().lock().read_line(&mut line);
        let _ = answered.send(read.map(|_| line));
    });
    let unanswered = Unanswered;
    let line = answer.await;
    std::mem::forget(unanswered);
    let line = line.map_err(|_| std::io::Error::other("the answer could not be read"))??;
    Ok(line.trim().to_owned())
}

/// Ask for a line of text.
pub(crate) async fn line(prompt: &str) -> std::io::Result<String> {
    let mut stderr = std::io::stderr();
    write!(stderr, "{prompt} ")?;
    stderr.flush()?;
    read_answer().await
}

/// Whether a person can be asked.
pub(crate) fn terminal() -> bool {
    std::io::stdin().is_terminal()
}

/// Ask `prompt` and take `y` or `yes` for agreement.
pub(crate) async fn agree(prompt: &str, unchanged: &str) -> Result<()> {
    let mut stderr = std::io::stderr();
    write!(stderr, "{prompt} [y/N] ")?;
    stderr.flush()?;
    if matches!(read_answer().await?.as_str(), "y" | "Y" | "yes") {
        Ok(())
    } else {
        Err(refused(unchanged))
    }
}

/// Ask for `answer` itself, typed out: a question that must not be answered
/// by habit.
pub(crate) async fn type_out(prompt: &str, answer: &str, unchanged: &str) -> Result<()> {
    let mut stderr = std::io::stderr();
    write!(
        stderr,
        "{prompt} Type {answer} to continue, anything else stops: "
    )?;
    stderr.flush()?;
    if read_answer().await? == answer {
        Ok(())
    } else {
        Err(refused(unchanged))
    }
}

/// A command's question with what it is asked about.
#[derive(Clone, Debug)]
pub(crate) struct Asking {
    pub(crate) question: Question,
    /// The Installation a protected Target asks for, as the line above the
    /// question names it: "prod/main/app/web".
    pub(crate) address: Option<String>,
    /// "prod/main", for the sentence that says why it is asked.
    pub(crate) target: String,
    /// "deploy of web on prod/main": what needs the confirmation.
    pub(crate) what: String,
    /// The Project's directory: its Git may know which of two commits came
    /// first.
    pub(crate) root: Option<std::path::PathBuf>,
    /// The code of the directory when the command takes it: "main 4a91092b".
    pub(crate) code: Option<String>,
    /// The new config files that are still what their example says.
    pub(crate) unedited: std::collections::BTreeSet<vsdeploy_domain::ConfigName>,
}

/// What a refusal leaves when the question comes before anything is done.
pub(crate) const UNCHANGED: &str = "nothing was changed";

impl Asking {
    /// Whether a person is going to be asked.
    pub(crate) fn asks(&self) -> bool {
        self.question != Question::None && terminal()
    }

    /// Whether the question can be asked at all: a command that would ask
    /// and has no terminal fails here, before it does anything. A chain
    /// calls this first, because its question comes after its first steps.
    pub(crate) fn possible(&self) -> Result<()> {
        if self.question == Question::None || terminal() {
            return Ok(());
        }
        Err(WorkspaceError::NotConfirmed(format!(
            "`{}` asks before it goes on, and no terminal can answer; pass --yes",
            self.what
        )))
    }

    /// Ask before anything is done.
    pub(crate) async fn ask(&self) -> Result<()> {
        self.ask_after(UNCHANGED).await
    }

    /// Ask after a command's first steps. `declined` says what a refusal
    /// leaves behind: it must not claim that nothing was changed.
    pub(crate) async fn ask_after(&self, declined: &str) -> Result<()> {
        if self.question == Question::None {
            return Ok(());
        }
        self.possible()?;
        self.put("Continue?", declined).await
    }

    /// Put the question: the address on a protected Target, else `prompt`.
    pub(crate) async fn put(&self, prompt: &str, declined: &str) -> Result<()> {
        match (self.question, &self.address) {
            (Question::Address, Some(address)) => {
                type_out(&format!("{} is protected.", self.target), address, declined).await
            }
            (Question::Address | Question::Agree | Question::None, _) => {
                agree(prompt, declined).await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(weight: Weight, setting: Confirm, explicit: bool) -> Policy {
        Policy {
            weight,
            setting,
            protected: false,
            explicit,
            content: false,
            yes: false,
        }
    }

    /// What is in the directory is shown also when the address is written
    /// out: only `--yes` and the setting `never` go on without a question.
    #[test]
    fn content_of_the_directory_is_asked_about_with_a_whole_address_too() {
        for weight in [Weight::Changes, Weight::Runs] {
            for setting in [Confirm::ContextUsed, Confirm::All, Confirm::Never] {
                let content = Policy {
                    content: true,
                    ..policy(weight, setting, true)
                };
                let asks = content.question(true) == Question::Agree;
                assert_eq!(asks, setting != Confirm::Never, "{weight:?} {setting:?}");
                let agreed = Policy {
                    yes: true,
                    ..content
                };
                assert_eq!(agreed.question(true), Question::None);
            }
        }
    }

    #[test]
    fn a_command_asks_by_its_weight_the_setting_and_where_its_values_came_from() {
        use Confirm::{All, ContextUsed, Never};
        use Weight::{Changes, Removes, Runs};
        // (weight, setting, every value written) -> asks
        for (weight, setting, explicit, asks) in [
            (Changes, All, false, false),
            (Runs, ContextUsed, true, false),
            (Runs, ContextUsed, false, true),
            (Runs, All, true, true),
            (Runs, Never, false, false),
            (Removes, ContextUsed, true, false),
            (Removes, ContextUsed, false, true),
            (Removes, All, true, true),
            (Removes, Never, true, false),
            // A removal whose scope was not written asks whatever the
            // setting.
            (Removes, Never, false, true),
        ] {
            let question = policy(weight, setting, explicit).question(true);
            let expected = if asks {
                Question::Agree
            } else {
                Question::None
            };
            assert_eq!(question, expected, "{weight:?} {setting:?} {explicit}");
        }
    }

    #[test]
    fn a_protected_target_asks_for_every_mutation_and_yes_answers_in_advance() {
        let protected = Policy {
            protected: true,
            ..policy(Weight::Changes, Confirm::Never, true)
        };
        assert_eq!(protected.question(true), Question::Address);
        assert_eq!(protected.question(false), Question::Agree);
        let agreed = Policy {
            yes: true,
            ..protected
        };
        assert_eq!(agreed.question(true), Question::None);
        let removal = Policy {
            yes: true,
            ..policy(Weight::Removes, Confirm::All, false)
        };
        assert_eq!(removal.question(true), Question::None);
    }
}
