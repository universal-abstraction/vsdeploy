//! From the words of a command line to a command, and what a line that makes
//! none answers: exit status 2, before anything else is read or asked.
use crate::{address::shell, cli::Cli, help, output, say};
use clap::{
    Arg, Command,
    error::{ContextKind, ContextValue, ErrorKind},
};
use std::{ffi::OsString, process::ExitCode};

/// The exit status of an invalid command line, as clap's own.
const USAGE: u8 = 2;

/// Why a line makes no command, or the help or version it asks for.
#[derive(Debug)]
pub(crate) struct Refused {
    error: clap::Error,
    /// The line asks for a JSON answer.
    json: bool,
}

/// The command `words` make, the first of which is the program.
pub(crate) fn read(words: &[OsString]) -> Result<Cli, Refused> {
    let refused = |error| Refused {
        error,
        json: asks_for_json(words),
    };
    if let Some(message) = habit(words) {
        let error = help::command().error(ErrorKind::UnknownArgument, say::own(&message));
        return Err(refused(error));
    }
    let mut command = help::command();
    let matches = command
        .try_get_matches_from_mut(words)
        .map_err(|error| refused(told_better(error, words)))?;
    let cli = Cli::from_matches(&command, &matches).map_err(refused)?;
    cli.check()
        .map_err(|message| refused(help::command().error(ErrorKind::ArgumentConflict, message)))?;
    Ok(cli)
}

impl Refused {
    /// Print it, as JSON where the line asks for that, and end with its
    /// exit status.
    pub(crate) fn tell(&self) -> ExitCode {
        // Help and the version are answers of their own.
        if self.json && self.error.use_stderr() {
            output::refused(&self.message());
            return ExitCode::from(USAGE);
        }
        self.error.exit()
    }

    /// What is wrong, with clap's tips and without its usage lines.
    fn message(&self) -> String {
        let text = self.error.render().to_string();
        let text = text.strip_prefix("error: ").unwrap_or(&text);
        let end = ["\n\nUsage:", "\n\nFor more information"]
            .iter()
            .filter_map(|after| text.find(after))
            .min();
        text[..end.unwrap_or(text.len())].trim_end().to_owned()
    }
}

/// The words up to the command they name, which is the innermost one that
/// exists.
struct Named {
    command: Command,
    /// Where the words behind it begin.
    behind: usize,
    /// `vsd`, what stands in front of the command, and its whole name.
    line: String,
}

fn named(words: &[OsString]) -> Named {
    let mut root = help::command();
    // Gives every command the global options.
    root.build();
    let (mut command, mut behind, mut line) = (&root, 1, "vsd".to_owned());
    while command.has_subcommands() {
        let Some(word) = words.get(behind).map(|word| word.to_string_lossy()) else {
            break;
        };
        if word.starts_with('-') {
            let two = takes_next(command, &word) == Some(true);
            for word in words.iter().skip(behind).take(1 + usize::from(two)) {
                line = format!("{line} {}", shell(word.to_string_lossy()));
            }
            behind += 1 + usize::from(two);
            continue;
        }
        let Some(inner) = command.find_subcommand(word.as_ref()) else {
            break;
        };
        command = inner;
        line = format!("{line} {}", command.get_name());
        behind += 1;
    }
    Named {
        command: command.clone(),
        behind: behind.min(words.len()),
        line,
    }
}

/// Whether the command runs another one, which has words of its own.
fn carries(command: &Command) -> bool {
    ["exec", "run"].contains(&command.get_name())
}

/// Whether the words ask for JSON, which a line that could not be parsed
/// says nowhere else.
fn asks_for_json(words: &[OsString]) -> bool {
    let named = named(words);
    let words: Vec<_> = own(words, &named)
        .iter()
        .map(|word| word.to_string_lossy())
        .collect();
    let options = words.iter().take_while(|word| *word != "--");
    options.enumerate().any(|(place, word)| {
        let next = || words.get(place + 1).is_some_and(|value| value == "json");
        match word.as_ref() {
            "--json" | "--output=json" => true,
            "--output" => next(),
            long if long.starts_with("--") => false,
            // `-ojson`, and `-yo json` behind flags of one letter.
            word => match word
                .strip_prefix('-')
                .and_then(|it| valued(&named.command, it))
            {
                Some(('o', "")) => next(),
                Some(('o', value)) => value.strip_prefix('=').unwrap_or(value) == "json",
                Some(_) | None => false,
            },
        }
    })
}

/// The words that are for `vsd`: those behind the service of `exec` and
/// `run` are a command's, but for options of `vsd` in front of it.
fn own<'a>(words: &'a [OsString], named: &Named) -> &'a [OsString] {
    if !carries(&named.command) {
        return words;
    }
    let mut service = false;
    let mut end = named.behind;
    while let Some(word) = words.get(end) {
        let word = word.to_string_lossy();
        if !word.starts_with('-') {
            if service {
                break;
            }
            service = true;
            end += 1;
            continue;
        }
        match takes_next(&named.command, &word) {
            Some(two) => end += 1 + usize::from(two),
            // `--`, or an option of the command.
            None if service => break,
            None => end += 1,
        }
    }
    &words[..end.min(words.len())]
}

/// Whether `word`, options of `command`, has a value in the next word;
/// `None` when the command has no such option.
fn takes_next(command: &Command, word: &str) -> Option<bool> {
    if let Some(long) = word.strip_prefix("--") {
        let name = long.split_once('=').map_or(long, |(name, _)| name);
        let mut args = command.get_arguments();
        let arg = args.find(|arg| arg.get_long() == Some(name))?;
        return Some(name == long && arg.get_action().takes_values());
    }
    let letters = word.strip_prefix('-').filter(|it| !it.is_empty())?;
    if let Some((_, value)) = valued(command, letters) {
        return Some(value.is_empty());
    }
    letters
        .chars()
        .all(|letter| short(command, letter).is_some())
        .then_some(false)
}

/// The first of the `letters` behind a dash that takes a value, and the rest
/// of them, which is the value unless it is empty.
fn valued<'a>(command: &Command, letters: &'a str) -> Option<(char, &'a str)> {
    letters.char_indices().find_map(|(place, letter)| {
        // `-o` also of a line whose command does not exist.
        let takes = letter == 'o'
            || short(command, letter).is_some_and(|arg| arg.get_action().takes_values());
        takes.then(|| (letter, &letters[place + letter.len_utf8()..]))
    })
}

fn short(command: &Command, letter: char) -> Option<&Arg> {
    let mut args = command.get_arguments();
    args.find(|arg| arg.get_short() == Some(letter))
}

/// `-it` and its like in front of the service of a command to run: other
/// tools ask for a terminal with it, and here `-i` and `-t` say where.
fn habit(line: &[OsString]) -> Option<String> {
    const HABITS: [&str; 5] = ["-it", "-ti", "--interactive", "--tty", "-itd"];
    let Named {
        command, behind, ..
    } = named(line);
    if !carries(&command) {
        return None;
    }
    let options: Vec<_> = line
        .iter()
        .skip(behind)
        .map(|word| word.to_string_lossy())
        .collect();
    let habit = options
        .iter()
        .take_while(|word| word.starts_with('-') && *word != "--")
        .position(|word| HABITS.contains(&word.as_ref()))?;
    let (option, rest) = (options.get(habit)?, options.get(habit + 1..)?);
    let why = if command.get_name() == "run" {
        "vsd run gives a command no terminal and no input; vsd exec does, in the running service"
    } else {
        "a command gets a terminal and its input by itself, and -i and -t say where it runs"
    };
    Some(format!(
        "vsd takes no {option}: {why}\n\n  tip: vsd exec {}",
        rest.join(" ")
    ))
}

/// Clap's error, or a better one where its guess leads astray.
pub(crate) fn told_better(error: clap::Error, words: &[OsString]) -> clap::Error {
    let named = |kind| match error.get(kind) {
        Some(ContextValue::String(word)) => Some(word.as_str()),
        Some(_) | None => None,
    };
    let better = if error.kind() == ErrorKind::InvalidSubcommand {
        named(ContextKind::InvalidSubcommand).and_then(|word| {
            let hint = help::instead_of(word)?;
            Some(format!("vsd has no command '{word}'\n\n  tip: {hint}"))
        })
    } else {
        // Of an unknown option.
        named(ContextKind::InvalidArg)
            .filter(|word| {
                error.kind() == ErrorKind::UnknownArgument
                    && ["-i", "--installation"].contains(word)
            })
            .and_then(|_| installation_as_argument(words))
    };
    match better {
        Some(message) => help::command().error(error.kind(), say::own(&message)),
        None => error,
    }
}

/// `vsd installation set -i staging`: the commands about an Installation
/// take it as their argument, so the tip is the line that does.
fn installation_as_argument(words: &[OsString]) -> Option<String> {
    let Named {
        command,
        behind,
        line,
    } = named(words);
    let mut names = command.get_positionals().map(|arg| arg.get_id().as_str());
    if !line.ends_with(" installation create") {
        names.find(|id| ["installation", "address"].contains(id))?;
    }
    let mut words = words.iter().skip(behind).map(|word| word.to_string_lossy());
    let mut name = None;
    let mut rest = String::new();
    while let Some(word) = words.next() {
        if word == "-i" || word == "--installation" {
            name = words.next();
        } else if let Some(value) = word.strip_prefix("--installation=") {
            name = Some(value.to_owned().into());
        } else {
            rest = format!("{rest} {}", shell(word));
        }
    }
    let name = shell(name?);
    Some(format!(
        "this command takes the Installation as its argument, not with -i\n\n  \
         tip: {line} {name}{rest}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(line: &str) -> Refused {
        let words: Vec<OsString> = line.split(' ').map(OsString::from).collect();
        read(&words).map(|_| ()).unwrap_err()
    }

    #[test]
    fn an_installation_after_i_is_written_again_as_the_argument() {
        for (line, tip) in [
            (
                "vsd installation set -i staging --port app.http=1",
                "vsd installation set staging --port app.http=1",
            ),
            (
                "vsd -C app installation rm --yes --installation=staging",
                "vsd -C app installation remove staging --yes",
            ),
            (
                "vsd -Capp installation create -i staging",
                "vsd -Capp installation create staging",
            ),
        ] {
            let message = refused(line).message();
            assert!(message.ends_with(&format!("tip: {tip}")), "{message}");
        }
        // Nothing to write again: clap says what it knows.
        for line in [
            "vsd installation set -i",
            "vsd installation list -i web",
            "vsd release show -i 2",
            "vsd network show -i net",
        ] {
            let message = refused(line).message();
            assert!(message.starts_with("unexpected argument '-i'"), "{message}");
        }
    }

    #[test]
    fn a_line_is_refused_before_a_server_is_asked() {
        for (line, message) in [
            (
                "vsd release list --limit 0",
                "invalid value '0' for '--limit <COUNT>': expected 1 to 500",
            ),
            (
                "vsd network list --limit 501",
                "invalid value '501' for '--limit <COUNT>': expected 1 to 500",
            ),
            (
                "vsd remote list --columns host,colour --json",
                "no column colour; this list has REMOTE, HOST, USER, ACCESS, STORES, PORT, \
                 SERVER BINARY, FILE, PROBLEM",
            ),
            (
                "vsd operation list --local --columns result",
                "no column result; this list has OPERATION, KIND, TARGET, STATE, CREATED, \
                 ATTEMPTS, STORE",
            ),
            (
                "vsd operation log --follow -o json",
                "operation log --follow prints the lines as they come; it takes no -o",
            ),
            (
                "vsd exec --history --limit 501",
                "invalid value '501' for '--limit <COUNT>': expected 1 to 500",
            ),
            (
                "vsd exec -o json app true",
                "vsd exec prints what the command prints; -o goes with --history",
            ),
            (
                "vsd installation create web --port app.http=65536",
                "invalid value 'app.http=65536' for '--port <SERVICE.PORT=HOST>': invalid host \
                 binding: expected a port from 1 to 65535",
            ),
        ] {
            let refused = refused(line);
            assert_eq!(refused.message(), message);
            assert_eq!(refused.error.exit_code(), i32::from(USAGE));
        }
        let local = "vsd operation list --local --columns kind,target";
        let words: Vec<OsString> = local.split(' ').map(OsString::from).collect();
        assert!(read(&words).is_ok());
    }

    #[test]
    fn json_is_asked_for_in_every_way_to_write_it() {
        let asks = |line: &str| {
            let words: Vec<OsString> = line.split(' ').map(OsString::from).collect();
            asks_for_json(&words)
        };
        for line in [
            "x --json",
            "x -o json",
            "x -ojson",
            "x --output=json",
            "x --output json",
            "vsd exec --history --json --limit 0",
            "vsd exec -t box/main app -o json --user root sh",
            "vsd -C app run --timeout 1h -o json app",
            "vsd exec -C web app --json",
            "vsd deploy -yojson --bad",
            "vsd deploy -yo json --bad",
            "vsd run -yt box/main app -o json --timeout soon",
        ] {
            assert!(asks(line), "{line}");
        }
        for line in [
            "x -o wide",
            "x -o",
            "json",
            "x -- --json",
            "vsd exec app ls --json",
            "vsd run --yes app curl -o json",
            "vsd run -t box/main app --json-lines --json",
            "vsd exec app -- cat --json",
            "vsd exec -C web app cat --json",
            "vsd -C. run --timeout soon app echo --json",
            "vsd deploy -iojson",
        ] {
            assert!(!asks(line), "{line}");
        }
    }
}
