//! A command a person runs inside a running service (`vsd exec`), and what
//! the Store keeps of it: who ran one where and when, never the command
//! itself, whose arguments may hold secrets.
use crate::{
    id::{ExecId, InstallationId},
    value::{LogicalName, Timestamp},
};
use serde::{Deserialize, Serialize};

/// The words of a command, the program first. A word is any text without a
/// NUL byte, which no program can be given.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Words", into = "Words")]
pub struct CommandLine(Vec<String>);

/// The form a [`CommandLine`] is written in, not checked yet.
#[derive(Serialize, Deserialize)]
#[serde(rename = "CommandLine")]
struct Words(Vec<String>);
impl CommandLine {
    /// Bytes of all words together: well below what a kernel accepts for
    /// one of them, and below a message of the protocol.
    pub const MAX_BYTES: usize = 100 * 1024;
    /// Words of one command.
    pub const MAX_WORDS: usize = 1000;

    pub fn new(words: Vec<String>) -> Result<Self, CommandLineError> {
        if words.is_empty() {
            return Err(CommandLineError::Empty);
        }
        if words.iter().any(|word| word.contains('\0')) {
            return Err(CommandLineError::Nul);
        }
        let bytes: usize = words.iter().map(String::len).sum();
        if words.len() > Self::MAX_WORDS || bytes > Self::MAX_BYTES {
            return Err(CommandLineError::Long);
        }
        Ok(Self(words))
    }
    pub fn words(&self) -> &[String] {
        &self.0
    }
    pub fn into_words(self) -> Vec<String> {
        self.0
    }
    pub fn program(&self) -> &str {
        self.0.first().map_or("", String::as_str)
    }
}
impl TryFrom<Words> for CommandLine {
    type Error = CommandLineError;
    fn try_from(words: Words) -> Result<Self, CommandLineError> {
        Self::new(words.0)
    }
}
impl From<CommandLine> for Words {
    fn from(command: CommandLine) -> Self {
        Self(command.0)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CommandLineError {
    #[error("the command is empty")]
    Empty,
    #[error("a word of the command has a NUL byte")]
    Nul,
    #[error(
        "the command is too long: at most {} words of {} KiB together; send data on standard input",
        CommandLine::MAX_WORDS,
        CommandLine::MAX_BYTES / 1024
    )]
    Long,
}

/// The size of a terminal in characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSize {
    pub rows: u16,
    pub columns: u16,
}

/// Who ran a command: the login the server saw, and what the client calls
/// itself (`user@machine`), which nothing verifies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Names")]
pub struct Caller {
    login: String,
    client: Option<String>,
}

/// The form a [`Caller`] is read in, not checked yet.
#[derive(Deserialize)]
#[serde(rename = "Caller")]
struct Names {
    login: String,
    client: Option<String>,
}
impl From<Names> for Caller {
    fn from(names: Names) -> Self {
        Self::new(&names.login, names.client.as_deref())
    }
}
impl Caller {
    /// Characters kept of each name.
    const MAX: usize = 100;

    /// Control characters are left out and long names cut: the names are
    /// shown on terminals of other people.
    pub fn new(login: &str, client: Option<&str>) -> Self {
        let shown = |name: &str| -> String {
            let kept = name.chars().filter(|c| !c.is_control());
            kept.take(Self::MAX).collect()
        };
        Self {
            login: shown(login),
            client: client.map(shown).filter(|name| !name.is_empty()),
        }
    }
    pub fn login(&self) -> &str {
        &self.login
    }
    pub fn client(&self) -> Option<&str> {
        self.client.as_deref()
    }
}

/// How a command inside a service ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExecEnd {
    /// By itself, with this exit code.
    Exited(u8),
    /// The service stopped, or a deploy or a restart replaced it, and the
    /// command ended with it.
    ServiceStopped,
    /// The connection of whoever ran it was gone first; the command was
    /// ended.
    ClientGone,
    /// The server that watched over it ended; the command was ended
    /// afterwards.
    ServerGone,
    /// The server could not run it to its end.
    Failed,
}

/// What the Store keeps of one command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exec {
    pub id: ExecId,
    pub installation: InstallationId,
    pub service: LogicalName,
    pub caller: Caller,
    /// It had a terminal.
    pub terminal: bool,
    pub started_at: Timestamp,
    /// `None` while it runs.
    pub ended: Option<Ended>,
}

/// When and how a command ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ended {
    pub at: Timestamp,
    pub how: ExecEnd,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(words: &[&str]) -> Result<CommandLine, CommandLineError> {
        CommandLine::new(words.iter().map(|word| (*word).to_owned()).collect())
    }

    #[test]
    fn a_command_names_a_program_and_fits_in_a_message() {
        assert_eq!(line(&["sh", "", "a b\n"]).unwrap().program(), "sh");
        assert_eq!(line(&[]), Err(CommandLineError::Empty));
        assert_eq!(line(&["echo", "a\0b"]), Err(CommandLineError::Nul));
        let long = "x".repeat(CommandLine::MAX_BYTES);
        assert_eq!(line(&["echo", &long]), Err(CommandLineError::Long));
        assert_eq!(line(&["x"; 1001]), Err(CommandLineError::Long));
    }

    #[test]
    fn the_names_of_a_caller_are_safe_to_show() {
        let caller = Caller::new("deploy", Some("anna@\u{1b}[31mbox"));
        assert_eq!(caller.client(), Some("anna@[31mbox"));
        assert_eq!(Caller::new("deploy", Some("\n")).client(), None);
        assert_eq!(Caller::new(&"x".repeat(500), None).login().len(), 100);
        let read = r#"{"login":"a\u001bb","client":"\n"}"#;
        let read: Caller = serde_json::from_str(read).unwrap();
        assert_eq!((read.login(), read.client()), ("ab", None));
    }
}
