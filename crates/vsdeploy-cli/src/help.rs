//! The help of `vsd`. Its texts are the doc comments of the command tree
//! (`crate::cli` and `crate::commands`); this module adds what the derive
//! cannot say: the sections of the root help (D34), the shared options of
//! each command (`crate::options`) and one look for all of them.
use crate::{cli::Cli, options, say};
use clap::{Arg, ArgAction, Command, CommandFactory, ValueHint, builder::ValueParser};
use std::fmt::Write as _;
use vsdeploy_workspace::edition::Edition;

/// The commands of `vsd` in the sections its help shows them in; the
/// interface tests check that every command is in exactly one.
pub(crate) const SECTIONS: &[(&str, &[&str])] = &[
    (
        "Set up",
        &["remote", "server", "store", "project", "context"],
    ),
    (
        "Ship",
        &[
            "release",
            "installation",
            "network",
            "config",
            "deploy",
            "rollback",
        ],
    ),
    (
        "Run",
        &["status", "start", "stop", "restart", "logs", "exec", "run"],
    ),
    ("History", &["revision", "operation"]),
    ("Deploy step by step", &["prepare", "check", "promote"]),
    ("Diagnose", &["doctor", "version"]),
];

const HELP_ROW: (&str, &str) = ("help", "Print the help of a command: vsd help COMMAND...");

const AFTER_ROOT: &str = "\
A command acts on a Target (-t REMOTE/STORE), and most on one Installation of it
(-i INSTALLATION). What the command line does not say comes from VSD_TARGET and
VSD_INSTALLATION, then from the context of this working copy: `vsd help context`.

Getting started:
  vsd help server                     how to describe a server (a Remote) and set it up
  vsd remote list                     the servers described on this machine
  vsd project scaffold ./my-app --template single --backend podman-quadlet
  vsd -C ./my-app project check
  vsd -C ./my-app context use box/main, then see the README of ./my-app";

pub(crate) fn command() -> Command {
    let command = describe(Cli::command(), "");
    let template = format!(
        "{{about-with-newline}}\nUsage: vsd [-C DIR] COMMAND [ARGUMENTS] [OPTIONS]\n\n{}\n\
         Global options:\n{{options}}{{after-help}}",
        sections(&command)
    );
    let command = command
        .help_template(say::example(&template).into_owned())
        .after_help(AFTER_ROOT);
    match Edition::current() {
        Edition::Released => command,
        Edition::Development => own(command).name(Edition::Development.command()),
    }
}

/// `command` and those under it with the texts of a development build
/// (`crate::say`).
fn own(mut command: Command) -> Command {
    let said = |text: &dyn std::fmt::Display| say::example(&text.to_string()).into_owned();
    if let Some(about) = command.get_about().map(|text| said(text)) {
        command = command.about(about);
    }
    if let Some(after) = command.get_after_help().map(|text| said(text)) {
        command = command.after_help(after);
    }
    command
        .mut_args(|arg| match arg.get_help().map(|text| said(text)) {
            Some(help) => arg.help(help),
            None => arg,
        })
        .mut_subcommands(own)
}

/// The commands under their section headings, with their summaries.
fn sections(command: &Command) -> String {
    let about = |name: &str| {
        command
            .find_subcommand(name)
            .and_then(Command::get_about)
            .map_or_default(ToString::to_string)
    };
    let width = SECTIONS
        .iter()
        .flat_map(|(_, names)| names.iter())
        .map(|name| name.len())
        .max()
        .unwrap_or_default();
    let mut text = String::new();
    // Writing to a String cannot fail.
    for (heading, names) in SECTIONS {
        let _ = writeln!(text, "{heading}:");
        for name in *names {
            let _ = writeln!(text, "  {name:width$}  {}", about(name));
        }
        text.push('\n');
    }
    let _ = writeln!(text, "  {:width$}  {}", HELP_ROW.0, HELP_ROW.1);
    text
}

/// `command` at `path` with its shared options and the common look. Only
/// `vsd` itself has the `help` command, so no group lists it as a row.
fn describe(mut command: Command, path: &str) -> Command {
    command = options::add(command, path)
        .max_term_width(100)
        .disable_help_flag(true)
        .disable_version_flag(true);
    if path.is_empty() {
        command = command
            .arg(options::directory())
            .arg(
                Arg::new("help")
                    .short('h')
                    .long("help")
                    .action(ArgAction::Help)
                    .global(true)
                    .help("Print help")
                    .help_heading("Global options")
                    .display_order(2010),
            )
            .arg(
                Arg::new("version")
                    .short('V')
                    .long("version")
                    .action(ArgAction::Version)
                    .help("Print the client's version")
                    .help_heading("Global options")
                    .display_order(2020),
            );
    } else if command.has_subcommands() {
        command = command.disable_help_subcommand(true);
    }
    if path == "project scaffold" {
        command = command.after_help(templates());
    }
    command = notes_after_options(command).mut_args(hinted);
    command.mut_subcommands(|child| {
        let child_path = if path.is_empty() {
            child.get_name().to_owned()
        } else {
            format!("{path} {}", child.get_name())
        };
        describe(child, &child_path)
    })
}

/// What a shell may complete a value with (`crate::commands::completions`): a value
/// whose type is a path is a file name, as its declaration says or as clap
/// concludes from the type; any other value is not, so a shell does not
/// offer the files of the current directory for a Target or a number. The
/// values an argument lists are completed whatever its hint.
fn hinted(arg: Arg) -> Arg {
    let path = arg.get_value_parser().type_id() == ValueParser::path_buf().type_id();
    let undeclared = arg.get_value_hint() == ValueHint::Unknown;
    if arg.get_action().takes_values() && !path && undeclared {
        arg.value_hint(ValueHint::Other)
    } else {
        arg
    }
}

/// A command's doc comment is its summary and, in further paragraphs, its
/// notes. Clap would print those above the usage and switch `--help` to a
/// layout with one option per paragraph; they go below the options instead,
/// before the examples, and `-h` and `--help` print the same.
fn notes_after_options(command: Command) -> Command {
    let Some(long) = command.get_long_about().map(ToString::to_string) else {
        return command;
    };
    let notes = long.split_once("\n\n").map(|(_, notes)| notes.to_owned());
    let examples = command.get_after_help().map(ToString::to_string);
    let below: Vec<String> = [notes, examples].into_iter().flatten().collect();
    let command = command.long_about(None::<&'static str>);
    if below.is_empty() {
        command
    } else {
        command.after_help(below.join("\n\n"))
    }
}

/// The templates of `project scaffold`, from the client's own list.
fn templates() -> String {
    let width = vsdeploy_project::TEMPLATES
        .iter()
        .map(|template| template.name().len())
        .max()
        .unwrap_or_default();
    let lines: Vec<String> = vsdeploy_project::TEMPLATES
        .iter()
        .map(|template| format!("  {:width$}  {}", template.name(), template.summary()))
        .collect();
    format!(
        "Templates:\n{}\n\nExamples:\n  \
         vsd project scaffold ./my-app --template single --backend podman-quadlet\n  \
         vsd project scaffold ./shop --template web-postgres --backend podman-quadlet",
        lines.join("\n")
    )
}

/// Words people type for a command `vsd` does not have, with what to use
/// instead. Without them, clap suggests the nearest command by spelling,
/// which for these can be one that changes something (`state` → `start`).
const UNKNOWN_COMMANDS: &[(&[&str], &str)] = &[
    (
        &["state", "ps", "show", "info"],
        "what runs and what is pending: vsd status; its services: vsd installation show",
    ),
    (
        &["remotes", "connect", "login", "ssh"],
        "a Remote is a profile file: vsd remote list, vsd remote example",
    ),
    (
        &["shell", "sh", "bash", "attach", "enter"],
        "a shell or a command inside a running service: vsd exec SERVICE",
    ),
    (
        &["setup", "install", "init"],
        "vsd server install REMOTE, vsd store init REMOTE/STORE, vsd project init",
    ),
    (
        &["list", "ls"],
        "vsd installation list, vsd release list, vsd revision list, vsd operation list",
    ),
];

/// What to use instead of an unknown command `word`, if it is one people
/// type for something `vsd` does differently.
pub(crate) fn instead_of(word: &str) -> Option<&'static str> {
    UNKNOWN_COMMANDS
        .iter()
        .find(|(words, _)| words.contains(&word))
        .map(|(_, hint)| *hint)
}
