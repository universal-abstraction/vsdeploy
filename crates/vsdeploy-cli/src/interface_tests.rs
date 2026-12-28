//! The public command tree stays documented and parseable without host
//! access, and follows the argument model of D34
//! (docs/contracts/cli-arguments.md).
use clap::{Command, error::ErrorKind};

use crate::{cli::Cli, help};

/// Every leaf command as its words, with the clap command itself.
fn leaves() -> Vec<(Vec<String>, Command)> {
    fn walk(command: &Command, path: &[String], out: &mut Vec<(Vec<String>, Command)>) {
        for child in command
            .get_subcommands()
            .filter(|child| child.get_name() != "help")
        {
            let mut words = path.to_vec();
            words.push(child.get_name().to_owned());
            if child.has_subcommands() {
                walk(child, &words, out);
            } else {
                out.push((words, child.clone()));
            }
        }
    }
    let mut out = Vec::new();
    let mut root = help::command();
    root.build();
    walk(&root, &[], &mut out);
    out
}

fn has(command: &Command, id: &str) -> bool {
    command.get_arguments().any(|arg| arg.get_id() == id)
}

#[test]
fn every_command_and_argument_has_help_with_consistent_groups() {
    fn inspect(command: &mut Command) {
        assert!(command.get_about().is_some(), "{}", command.get_name());
        for arg in command.get_arguments().filter(|arg| !arg.is_hide_set()) {
            assert!(
                arg.get_help().is_some(),
                "{} --{}",
                command.get_name(),
                arg.get_id()
            );
        }
        let text = command.render_long_help().to_string();
        let groups: Vec<_> = [
            "Arguments:",
            "Options:",
            "Scope:",
            "Output options:",
            "Global options:",
        ]
        .into_iter()
        .filter_map(|heading| text.find(heading))
        .collect();
        assert!(groups.windows(2).all(|pair| pair[0] < pair[1]), "{text}");
        for child in command.get_subcommands_mut() {
            if child.get_name() != "help" {
                inspect(child);
            }
        }
    }
    let mut command = help::command();
    command.build();
    inspect(&mut command);
}

#[test]
fn the_root_help_lists_every_command_once_in_its_section() {
    let mut root = help::command();
    root.build();
    let declared: Vec<String> = root
        .get_subcommands()
        .map(|child| child.get_name().to_owned())
        .filter(|name| name != "help")
        .collect();
    let listed: Vec<&str> = help::SECTIONS
        .iter()
        .flat_map(|(_, names)| names.iter().copied())
        .collect();
    assert_eq!(declared, listed, "the sections follow the command tree");
    let text = root.render_help().to_string();
    let mut last = 0;
    for (heading, names) in help::SECTIONS {
        let at = text.find(&format!("\n{heading}:\n")).expect(heading);
        assert!(at >= last, "{heading} is out of order in:\n{text}");
        last = at;
        for name in *names {
            let row = format!("\n  {name} ");
            assert_eq!(text.matches(&row).count(), 1, "{name} in:\n{text}");
        }
    }
    assert!(text.contains("\n  help "), "{text}");
    assert!(
        text.contains("-C <DIR>") && text.contains("--version"),
        "{text}"
    );
    // Only `vsd` has the help command: a group does not list it as a row.
    for group in root
        .get_subcommands_mut()
        .filter(|child| child.has_subcommands() && child.get_name() != "help")
    {
        let text = group.render_help().to_string();
        assert!(!text.contains("\n  help "), "{text}");
    }
}

#[test]
fn help_routes_never_require_projects() {
    for args in [
        vec!["vsd", "-C", "missing", "project", "check", "--help"],
        vec!["vsd", "project", "scaffold", "-h"],
        vec!["vsd", "help", "context", "use"],
        vec!["vsd", "context", "--help"],
    ] {
        let error = help::command().try_get_matches_from(args).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::DisplayHelp);
    }
}

#[test]
fn only_the_directory_is_global_and_output_options_follow_their_command() {
    for args in [
        ["vsd", "-C", "app", "project", "files", "--json"],
        ["vsd", "project", "files", "-C", "app", "--json"],
        ["vsd", "project", "-C", "app", "files", "--json"],
    ] {
        let matches = help::command().try_get_matches_from(args).unwrap();
        let cli = Cli::from_matches(&crate::help::command(), &matches).unwrap();
        assert_eq!(cli.format(), crate::output::Format::Json);
        assert_eq!(
            cli.shared.directory.as_deref(),
            Some(std::path::Path::new("app"))
        );
    }
    for args in [
        vec!["vsd", "--json", "project", "files"],
        vec!["vsd", "-o", "json", "release", "ls"],
        vec!["vsd", "project", "--json", "files"],
        vec!["vsd", "-t", "box/main", "release", "ls"],
        vec!["vsd", "project", "files", "--project", "app"],
    ] {
        let error = help::command().try_get_matches_from(&args).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnknownArgument, "{args:?}");
    }
    let error = help::command()
        .try_get_matches_from(["vsd", "release", "list", "--version"])
        .unwrap_err();
    assert_eq!(
        error.kind(),
        ErrorKind::UnknownArgument,
        "--version is vsd's only"
    );
}

/// D34, D61: where a command acts is `-t` and `-i`, or `-p` for a whole
/// Project outside of its directory, the same on every command,
/// and a command has at most one positional argument.
#[test]
fn the_scope_is_named_by_the_same_options_everywhere() {
    let local = [
        "project",
        "context",
        "remote",
        "server",
        "store init",
        "operation list",
        "completions",
    ];
    let of_target = [
        "release",
        "installation",
        "network",
        "operation",
        "store show",
        "doctor",
        "version",
    ];
    for (words, command) in leaves() {
        let path = words.join(" ");
        // The words of a command to run are no argument of vsd.
        let own = |arg: &&clap::Arg| !arg.is_trailing_var_arg_set();
        let positionals = command.get_positionals().filter(own).count();
        assert!(positionals <= 1, "{path} takes {positionals} positionals");
        let within = |list: &[&str]| {
            list.iter()
                .any(|prefix| path == *prefix || path.starts_with(&format!("{prefix} ")))
        };
        let (target, installation) = (has(&command, "target"), has(&command, "installation"));
        if path == "operation list" {
            assert!(target && installation, "{path}: -i is its filter");
        } else if within(&local) {
            let place = path == "store init" || path == "context use";
            assert!(!target || place, "{path} takes no -t");
        } else if within(&of_target) {
            assert!(target, "{path} takes -t");
            let object = path.starts_with("installation ");
            assert!(!installation || object, "{path} acts on a Target");
        } else {
            assert!(target && installation, "{path} takes -t and -i");
        }
        let whole = [
            "release list",
            "release show",
            "release remove",
            "release prune",
            "installation list",
            "operation list",
        ];
        let project = has(&command, "project");
        assert_eq!(project, whole.contains(&path.as_str()), "{path} -p");
        for old in ["force", "ignore_local", "before", "git_revision"] {
            assert!(!has(&command, old), "{path} --{old}");
        }
    }
}

/// D31, D34: every command that changes something on a server takes
/// `--yes`, and every list continues with `--after`.
#[test]
fn mutations_take_yes_and_lists_take_after() {
    let mutating = [
        "deploy",
        "prepare",
        "check",
        "promote",
        "rollback",
        "start",
        "stop",
        "restart",
        "exec",
        "run",
        "release publish",
        "release remove",
        "release prune",
        "installation create",
        "installation edit",
        "installation set",
        "installation remove",
        "network create",
        "network remove",
        "config edit",
        "config push",
        "revision copy",
        "revision remove",
        "revision prune",
        "operation cancel",
    ];
    for (words, command) in leaves() {
        let path = words.join(" ");
        assert_eq!(
            has(&command, "yes"),
            mutating.contains(&path.as_str()),
            "{path}"
        );
        let list =
            path.ends_with(" list") && !matches!(path.as_str(), "context list" | "remote list");
        assert_eq!(has(&command, "after"), list, "{path}");
    }
}

#[test]
fn a_value_the_context_can_give_is_also_an_at_form() {
    let parse = |args: &[&str]| help::command().try_get_matches_from(args);
    for args in [
        ["vsd", "deploy", "-t", "@", "-i", "@3"].as_slice(),
        &["vsd", "deploy", "--revision", "@"],
        &["vsd", "rollback", "@0"],
        &["vsd", "revision", "show", "@2", "-i", "web"],
        &["vsd", "revision", "rm", "@", "--yes"],
        &["vsd", "release", "show", "@"],
        &["vsd", "config", "init", "--release", "@0"],
        &["vsd", "config", "pull", "--revision", "4"],
        &["vsd", "installation", "show", "@"],
        &["vsd", "operation", "show", "@", "--wait"],
        &["vsd", "operation", "log"],
        &["vsd", "context", "use", "@3"],
        &["vsd", "context", "use", "-"],
        &["vsd", "context", "use", "box/main", "-i", "web"],
        &["vsd", "context"],
        &["vsd", "server", "install", "box", "--allow-downgrade"],
        &["vsd", "server", "upgrade", "box", "--allow-downgrade"],
    ] {
        assert!(parse(args).is_ok(), "{args:?}: {:?}", parse(args).err());
    }
    for args in [
        // A Plan is not kept in the context.
        ["vsd", "check", "--plan", "@"].as_slice(),
        // A name is never an `@` form, and an `@` form never a name.
        &["vsd", "deploy", "-i", "@web"],
        &["vsd", "installation", "create", "@"],
        &["vsd", "release", "list", "--after", "0"],
        &["vsd", "store", "init", "@"],
        &["vsd", "deploy", "web"],
    ] {
        assert!(parse(args).is_err(), "{args:?}");
    }
}

#[test]
fn the_format_flag_and_its_aliases_choose_one_format() {
    use crate::output::Format;
    let parse = |args: &[&str]| {
        let matches = help::command().try_get_matches_from(args)?;
        Ok::<_, clap::Error>(Cli::from_matches(&crate::help::command(), &matches)?.format())
    };
    for (args, format) in [
        (vec!["vsd", "release", "ls"], Format::Text),
        (vec!["vsd", "release", "ls", "-o", "wide"], Format::Wide),
        (vec!["vsd", "release", "ls", "-o", "json"], Format::Json),
        (vec!["vsd", "release", "ls", "--json"], Format::Json),
        (vec!["vsd", "release", "ls", "--output", "id"], Format::Id),
        (vec!["vsd", "release", "ls", "-q"], Format::Id),
        (vec!["vsd", "context"], Format::Text),
    ] {
        assert_eq!(parse(&args).unwrap(), format, "{args:?}");
    }
    for args in [
        vec!["vsd", "release", "ls", "-o", "json", "--json"],
        vec!["vsd", "release", "ls", "-o", "wide", "-q"],
        vec!["vsd", "release", "ls", "-o", "yaml"],
    ] {
        assert!(parse(&args).is_err(), "{args:?}");
    }
}

#[test]
fn an_id_is_refused_by_a_command_without_one() {
    let parse = |args: &[&str]| help::command().try_get_matches_from(args);
    for args in [
        ["vsd", "logs", "-q"].as_slice(),
        &["vsd", "server", "install", "box", "-q"],
        &["vsd", "operation", "log", "3f9c2a1b", "-o", "id"],
        &["vsd", "project", "files", "-q"],
        &["vsd", "context", "list", "-q"],
        &["vsd", "version", "-q"],
    ] {
        assert!(parse(args).is_err(), "{args:?}");
    }
    let check = |args: &[&str]| {
        Cli::from_matches(&crate::help::command(), &parse(args).unwrap())
            .unwrap()
            .check_format()
    };
    assert!(
        check(&["vsd", "config", "edit", "-q"]).is_err(),
        "only with --push"
    );
    // `logs --follow` prints the text as it comes, in no other format.
    for format in ["json", "wide"] {
        let refused = check(&["vsd", "logs", "-f", "-o", format]).unwrap_err();
        assert!(refused.contains("--follow"), "{refused}");
    }
    assert!(check(&["vsd", "logs", "--follow"]).is_ok());
    for args in [
        ["vsd", "config", "edit", "--push", "-q"].as_slice(),
        &["vsd", "deploy", "-q"],
        &["vsd", "operation", "list", "--local", "-q"],
        &["vsd", "project", "init", "-q"],
        &["vsd", "logs"],
    ] {
        assert!(check(args).is_ok(), "{args:?}");
    }
}

#[test]
fn logs_take_a_filter_and_refuse_flags_that_contradict_each_other() {
    let parse = |args: &[&str]| {
        let mut argv = vec!["vsd", "logs", "-i", "staging"];
        argv.extend_from_slice(args);
        help::command().try_get_matches_from(argv)
    };
    for good in [
        &["--service", "api", "--service", "worker", "--lines", "50"][..],
        &[
            "-v",
            "--stderr",
            "--since",
            "10m",
            "--until",
            "2026-11-24T18:45:00Z",
        ],
        &["-vv", "--grep", "Traceback|ERROR"],
        &["--verbose", "--verbose"],
        &["--failures", "--since", "1h"],
    ] {
        assert!(parse(good).is_ok(), "{good:?}");
    }
    for (bad, kind) in [
        (&["--failures", "-v"][..], ErrorKind::ArgumentConflict),
        (&["--failures", "--stderr"], ErrorKind::ArgumentConflict),
        (&["--stdout", "--stderr"], ErrorKind::ArgumentConflict),
        (&["--since", "yesterday"], ErrorKind::ValueValidation),
        (&["--grep", ""], ErrorKind::ValueValidation),
    ] {
        assert_eq!(parse(bad).unwrap_err().kind(), kind, "{bad:?}");
    }
}

/// The output options a command's help lists, by their own option lines
/// ("  --json", "  -o, --output <FORMAT>"), not by mentions in examples.
fn shown_output(command: &mut Command) -> Vec<&'static str> {
    let shared = ["--output", "--json", "--quiet", "--columns", "--no-trunc"];
    let text = command.render_long_help().to_string();
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim_start)
        .filter(|line| line.starts_with('-'))
        .collect();
    shared
        .into_iter()
        .filter(|flag| {
            lines
                .iter()
                .any(|line| line.split([' ', ',']).any(|word| word == *flag))
        })
        .collect()
}

#[test]
fn output_options_show_only_where_they_change_what_a_command_does() {
    let shown = shown_output;
    let mut root = help::command();
    root.build();
    assert!(
        shown(&mut root).is_empty(),
        "vsd --help shows no output option"
    );
    for group in root
        .get_subcommands_mut()
        .filter(|child| child.has_subcommands() && child.get_name() != "help")
    {
        let name = group.get_name().to_owned();
        assert!(
            shown(group).is_empty(),
            "vsd {name} --help shows no output option"
        );
    }
    for (words, mut command) in leaves() {
        let path = words.join(" ");
        let flags = shown(&mut command);
        if !crate::options::answers(&path) {
            assert!(flags.is_empty(), "{path}: {flags:?}");
            continue;
        }
        assert!(
            flags.contains(&"--output") && flags.contains(&"--json"),
            "{path}: {flags:?}"
        );
        assert_eq!(
            flags.contains(&"--quiet"),
            crate::options::prints_ids(&path),
            "{path}: {flags:?}"
        );
        let list = path.ends_with(" list");
        assert_eq!(flags.contains(&"--columns"), list, "{path}: {flags:?}");
    }
}

#[test]
fn the_help_shows_quiet_exactly_where_the_command_accepts_it() {
    let value = |name: &str| match name {
        "REMOTE/STORE" => "box/main",
        "REMOTE" => "box",
        "DIRECTORY" => "./app",
        "NAME" | "INSTALLATION" => "staging",
        "FILE" => "archive.tar",
        "SHELL" => "bash",
        "REVISION" | "RELEASE" | "COUNT" => "1",
        _ => "9f3e",
    };
    for (words, command) in leaves() {
        let path = words.join(" ");
        let mut argv: Vec<String> = vec!["vsd".into()];
        argv.extend(words.iter().cloned());
        for arg in command.get_arguments().filter(|arg| arg.is_required_set()) {
            let name = arg
                .get_value_names()
                .and_then(|names| names.first())
                .map(ToString::to_string);
            let name = name.unwrap_or_default();
            if let Some(long) = arg.get_long() {
                argv.push(format!("--{long}"));
            }
            argv.push(match arg.get_id().as_str() {
                "template" => "single".to_owned(),
                "backend" => "podman-quadlet".to_owned(),
                _ => value(&name).to_owned(),
            });
        }
        if path == "config edit" {
            argv.push("--push".into());
        }
        argv.push("-q".into());
        // Where help offers -q, the command takes it at run time too.
        let accepted = help::command()
            .try_get_matches_from(&argv)
            .is_ok_and(|matches| {
                Cli::from_matches(&crate::help::command(), &matches)
                    .unwrap()
                    .check_format()
                    .is_ok()
            });
        assert_eq!(accepted, crate::options::prints_ids(&path), "{path}");
    }
}

/// A word people type for a command vsd does not have points at what does
/// it instead, never at the nearest spelling (`state` would be `start`), and
/// no such word is a command itself.
#[test]
fn common_unknown_commands_point_at_what_does_it() {
    let mut root = help::command();
    root.build();
    for word in ["state", "remotes", "setup", "ls"] {
        assert!(root.find_subcommand(word).is_none(), "{word} is a command");
        let error = help::command()
            .try_get_matches_from(["vsd", word])
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidSubcommand);
        let error = crate::unknown_command(error).to_string();
        let hint = help::instead_of(word).unwrap();
        assert!(error.contains(hint), "{word}: {error}");
        for mutation in ["'start'", "'promote'", "'stop'"] {
            assert!(!error.contains(mutation), "{word}: {error}");
        }
    }
    let typo = help::command()
        .try_get_matches_from(["vsd", "deplyo"])
        .unwrap_err();
    assert!(
        crate::unknown_command(typo)
            .to_string()
            .contains("'deploy'")
    );
}

/// `operation list --local` lists this machine's tickets, all of them: a
/// Target or a page it would not apply is refused, not ignored, and a page
/// size outside 1 to 500 is refused in every mode.
#[test]
fn local_operation_list_refuses_options_it_does_not_apply() {
    for extra in [&["-t", "box/main"][..], &["--limit", "1"], &["-i", "web"]] {
        let mut args = vec!["vsd", "operation", "list", "--local"];
        args.extend_from_slice(extra);
        let error = help::command().try_get_matches_from(args).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ArgumentConflict, "{extra:?}");
    }
    for limit in ["0", "501"] {
        let error = help::command()
            .try_get_matches_from(["vsd", "operation", "list", "--limit", limit])
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ValueValidation, "{limit}");
    }
    help::command()
        .try_get_matches_from(["vsd", "operation", "list", "--local", "--all"])
        .unwrap();
    help::command()
        .try_get_matches_from(["vsd", "operation", "list", "--limit", "500"])
        .unwrap();
}
