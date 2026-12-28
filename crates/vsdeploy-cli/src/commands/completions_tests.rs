//! The completion scripts follow the command tree: what they offer is
//! compared with `crate::help::command`, never with a list written here.
//! bash is driven for real, by calling the script's function as readline
//! would; the zsh and fish scripts are read as text, in the form
//! `clap_complete` writes them.
use super::{Shell, script};
use crate::help;
use clap::{Arg, Command, ValueHint, builder::ValueParser};
use std::{collections::BTreeSet, path::Path};

fn text(shell: Shell) -> String {
    String::from_utf8(script(shell)).unwrap()
}

/// Every command of the tree with the words that lead to it (none for `vsd`
/// itself), without the `help` command clap adds.
fn commands() -> Vec<(Vec<String>, Command)> {
    fn walk(command: &Command, path: &[String], out: &mut Vec<(Vec<String>, Command)>) {
        out.push((path.to_vec(), command.clone()));
        for child in command
            .get_subcommands()
            .filter(|child| child.get_name() != "help")
        {
            let mut words = path.to_vec();
            words.push(child.get_name().to_owned());
            walk(child, &words, out);
        }
    }
    let mut out = Vec::new();
    let mut root = help::command();
    root.build();
    walk(&root, &[], &mut out);
    out
}

/// The options of a command that take a value, by their long names.
fn valued(command: &Command) -> impl Iterator<Item = (&str, &Arg)> {
    command
        .get_arguments()
        .filter(|arg| arg.get_action().takes_values())
        .filter_map(|arg| arg.get_long().map(|long| (long, arg)))
}

/// The values an argument lists, if it lists any.
fn listed(arg: &Arg) -> Option<Vec<String>> {
    let values: Vec<String> = arg
        .get_possible_values()
        .iter()
        .map(|value| value.get_name().to_owned())
        .collect();
    (!values.is_empty()).then_some(values)
}

/// What a shell may complete a value with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Completes {
    Nothing,
    Files,
    Directories,
}

fn completes(arg: &Arg) -> Completes {
    let hint = arg.get_value_hint();
    if hint == ValueHint::Other {
        Completes::Nothing
    } else if hint == ValueHint::AnyPath || hint == ValueHint::FilePath {
        Completes::Files
    } else if hint == ValueHint::DirPath {
        Completes::Directories
    } else {
        panic!("{}: {hint:?} is not a hint vsd uses", arg.get_id())
    }
}

/// What is expected of bash for one command line.
enum Offer {
    Exactly(BTreeSet<String>),
    Includes(&'static str),
}

/// A file a path completes to and no other value does.
const FILE: &str = "cover.tar";

const DRIVER: &str = r#"
source "$1"
# The script alone: an installed vsd is not asked for names.
_vsd_names() { return 1; }
while IFS= read -r line; do
    IFS=$'\t' read -r -a COMP_WORDS <<< "$line"
    [[ $line == *$'\t' ]] && COMP_WORDS+=("")
    COMP_CWORD=$(( ${#COMP_WORDS[@]} - 1 ))
    COMPREPLY=()
    _vsd vsd "${COMP_WORDS[COMP_CWORD]}" "${COMP_WORDS[COMP_CWORD-1]}" 2>/dev/null
    printf '%s\n' "${COMPREPLY[*]}"
done < "$2"
"#;

/// What bash offers for each command line, whose last word is the one being
/// completed, in a directory that holds [`FILE`].
fn bash(lines: &[Vec<String>]) -> Vec<BTreeSet<String>> {
    let directory = tempfile::tempdir().unwrap();
    let at = |name: &str| directory.path().join(name);
    std::fs::write(at("vsd.bash"), script(Shell::Bash)).unwrap();
    std::fs::write(at(FILE), "").unwrap();
    let queries: String = lines.iter().map(|words| words.join("\t") + "\n").collect();
    std::fs::write(at("queries"), queries).unwrap();
    let output = std::process::Command::new("bash")
        .args(["--norc", "--noprofile", "-c", DRIVER, "bash"])
        .args([Path::new("vsd.bash"), Path::new("queries")])
        .current_dir(directory.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let offered: Vec<BTreeSet<String>> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| line.split_whitespace().map(str::to_owned).collect())
        .collect();
    assert_eq!(offered.len(), lines.len());
    offered
}

fn line(words: &[String], more: &[&str]) -> Vec<String> {
    let mut line = vec!["vsd".to_owned()];
    line.extend(words.iter().cloned());
    line.extend(more.iter().map(|word| (*word).to_owned()));
    line
}

fn set<'a>(words: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    words.into_iter().map(str::to_owned).collect()
}

/// Every word a command takes: its options, and the commands under it with
/// their aliases.
fn words_of(command: &Command) -> BTreeSet<String> {
    let mut words: BTreeSet<String> = command
        .get_subcommands()
        .flat_map(Command::get_name_and_visible_aliases)
        .map(str::to_owned)
        .collect();
    for arg in command.get_arguments() {
        words.extend(arg.get_long().map(|long| format!("--{long}")));
        words.extend(arg.get_short().map(|short| format!("-{short}")));
    }
    words
}

fn longs(command: &Command) -> BTreeSet<String> {
    words_of(command)
        .into_iter()
        .filter(|word| word.starts_with("--"))
        .collect()
}

/// The command lines that show what bash knows of one command, with what it
/// must offer for each.
fn expected_of(
    words: &[String],
    command: &Command,
    parent: Option<&Command>,
) -> Vec<(Vec<String>, Offer)> {
    let mut expected = vec![(line(words, &["--"]), Offer::Exactly(longs(command)))];
    if command.has_subcommands() {
        expected.push((line(words, &[""]), Offer::Exactly(words_of(command))));
    }
    // An alias leads to the same command.
    if let (Some(parent), Some((_, before))) = (parent, words.split_last()) {
        let named = parent.find_subcommand(command.get_name());
        for alias in named.into_iter().flat_map(Command::get_visible_aliases) {
            expected.push((line(before, &[alias, "--"]), Offer::Exactly(longs(command))));
        }
    }
    for (long, arg) in valued(command) {
        let option = format!("--{long}");
        let offer = match (listed(arg), completes(arg)) {
            (Some(values), _) => {
                let values = set(values.iter().map(String::as_str));
                expected.push((line(words, &[&option, ""]), Offer::Exactly(values)));
                continue;
            }
            // The word stays as it was typed; no file is offered.
            (None, Completes::Nothing) => Offer::Exactly(set(["co"])),
            (None, Completes::Files) => Offer::Includes(FILE),
            // readline adds the directories itself (`compopt -o plusdirs`).
            (None, Completes::Directories) => Offer::Exactly(BTreeSet::new()),
        };
        expected.push((line(words, &[&option, "co"]), offer));
    }
    expected
}

#[test]
fn bash_completes_every_command_alias_option_and_listed_value() {
    let commands = commands();
    let find = |words: &[String]| {
        commands
            .iter()
            .find(|(path, _)| path == words)
            .map(|(_, command)| command)
    };
    let mut expected = Vec::new();
    for (words, command) in &commands {
        let parent = words.split_last().and_then(|(_, before)| find(before));
        expected.extend(expected_of(words, command, parent));
    }
    let lines: Vec<Vec<String>> = expected.iter().map(|(line, _)| line.clone()).collect();
    assert!(lines.len() > commands.len());
    for ((line, offer), offered) in expected.iter().zip(bash(&lines)) {
        match offer {
            Offer::Exactly(words) => assert_eq!(&offered, words, "{line:?}"),
            Offer::Includes(word) => assert!(offered.contains(*word), "{line:?}: {offered:?}"),
        }
    }
}

#[test]
fn bash_completes_a_command_being_typed_and_the_shells_of_completions() {
    let line = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect();
    let offered = bash(&[
        line(&["vsd", "rel"]),
        line(&["vsd", "release", "l"]),
        line(&["vsd", "completions", ""]),
        line(&["vsd", "project", "scaffold", "--template", "web-"]),
    ]);
    assert_eq!(offered[0], set(["release"]));
    assert_eq!(offered[1], set(["list", "ls"]));
    assert!(offered[2].is_superset(&set(["bash", "zsh", "fish"])));
    assert_eq!(offered[3], set(["web-sqlite", "web-postgres"]));
}

#[test]
fn the_bash_script_is_valid_bash() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("vsd.bash");
    std::fs::write(&path, script(Shell::Bash)).unwrap();
    let output = std::process::Command::new("bash")
        .arg("-n")
        .arg(&path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// D34 names a path by its type; the hint follows the type, and every other
/// value is marked as no file name, so no shell offers the files of the
/// current directory for a Target, a number or a name.
#[test]
fn a_value_is_completed_as_a_file_only_where_its_type_is_a_path() {
    let path_type = ValueParser::path_buf().type_id();
    let mut paths = BTreeSet::new();
    for (words, command) in commands() {
        for arg in command
            .get_arguments()
            .filter(|arg| arg.get_action().takes_values())
        {
            let is_path = arg.get_value_parser().type_id() == path_type;
            let at = format!("{} {}", words.join(" "), arg.get_id());
            assert_eq!(completes(arg) != Completes::Nothing, is_path, "{at}");
            if is_path {
                paths.insert((arg.get_id().to_string(), completes(arg)));
            }
        }
    }
    let expected = [
        ("destination", Completes::Directories),
        ("directory", Completes::Directories),
        ("file", Completes::Files),
        ("server_binary", Completes::Files),
        ("settings", Completes::Files),
    ];
    let expected: BTreeSet<_> = expected
        .into_iter()
        .map(|(id, completes)| (id.to_owned(), completes))
        .collect();
    assert_eq!(paths, expected);
}

/// How the zsh and fish scripts end the line of an option's value.
fn value_endings(arg: &Arg) -> (String, String) {
    let name = arg
        .get_value_names()
        .and_then(|names| names.first())
        .map_or_default(ToString::to_string);
    if let Some(values) = listed(arg) {
        let fish = values
            .iter()
            .map(|value| format!("{value}\\t''"))
            .collect::<Vec<_>>()
            .join("\n");
        return (
            format!(":{name}:({})' \\", values.join(" ")),
            format!(" -r -f -a \"{fish}\""),
        );
    }
    let (zsh, fish) = match completes(arg) {
        Completes::Nothing => ("", " -r -f -a \"(__fish_vsd_names)\""),
        Completes::Files => ("_files", " -r -F"),
        Completes::Directories => ("_files -/", " -r -f -a \"(__fish_complete_directories)\""),
    };
    (format!(":{name}:{zsh}' \\"), fish.to_owned())
}

#[test]
fn zsh_and_fish_name_every_command_and_alias() {
    let (zsh, fish) = (text(Shell::Zsh), text(Shell::Fish));
    assert!(zsh.starts_with("#compdef vsd\n"), "zsh loads it for vsd");
    assert!(fish.contains("\ncomplete -c vsd "), "fish loads it for vsd");
    for (words, command) in commands() {
        let at = words.join(" ");
        if words.is_empty() {
            continue;
        }
        for name in command.get_name_and_visible_aliases() {
            // Offered under its parent, and routed to its own arguments.
            assert!(zsh.contains(&format!("\n'{name}:")), "zsh {at}: {name}");
            assert!(zsh.contains(&format!("({name})\n")), "zsh {at}: {name}");
            assert!(
                fish.contains(&format!(" -f -a \"{name}\" ")),
                "fish {at}: {name}"
            );
        }
    }
}

#[test]
fn zsh_and_fish_name_every_option_with_what_its_value_can_be() {
    let (zsh, fish) = (text(Shell::Zsh), text(Shell::Fish));
    let any = |script: &str, part: &str, end: &str| {
        script
            .lines()
            .any(|line| line.contains(part) && line.ends_with(end))
    };
    for (words, command) in commands() {
        let at = words.join(" ");
        for arg in command.get_arguments() {
            let Some(long) = arg.get_long() else {
                continue;
            };
            if !arg.get_action().takes_values() {
                assert!(zsh.contains(&format!("--{long}[")), "zsh {at} --{long}");
                assert!(fish.contains(&format!(" -l {long} ")), "fish {at} --{long}");
                continue;
            }
            let (zsh_end, fish_end) = value_endings(arg);
            let option = format!("--{long}=[");
            assert!(any(&zsh, &option, &zsh_end), "zsh {at} --{long}{zsh_end}");
            // fish lists values one per line: the option's line ends with
            // the first of them.
            let first = fish_end.lines().next().unwrap_or_default();
            let option = format!(" -l {long} ");
            assert!(any(&fish, &option, first), "fish {at} --{long}{first}");
            assert!(fish.contains(&fish_end), "fish {at} --{long}{fish_end}");
        }
    }
    // `-C DIR` has no long name, and a positional path is a path too.
    assert!(any(&zsh, "'-C+[", ":DIR:_files -/' \\"));
    assert!(any(&fish, " -s C ", "(__fish_complete_directories)\""));
    assert!(any(&zsh, "':destination -- ", ":_files -/' \\"));
}
