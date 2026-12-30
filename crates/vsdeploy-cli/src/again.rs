//! The command line as a person wrote it, to be printed again with another
//! address (D61). It is taken from the parsed line itself, so an option is
//! never forgotten: a command that is copied means what the first one meant.
use crate::address::shell;
use clap::{Arg, ArgAction, ArgMatches, Command, parser::ValueSource};
use std::fmt;
use vsdeploy_workspace::target::InstallationOn;

/// The arguments that say where a command acts; the address replaces them.
const WHERE: [&str; 4] = ["target", "project", "installation", "address"];
/// What a person agreed to before it was known where the command acts, so the
/// command asks again.
const AGREED: &str = "yes";
/// `-C DIR`, which is written before the command.
const DIRECTORY: &str = "directory";

/// A command line without where it acts.
#[derive(Clone, Debug, Default)]
pub(crate) struct Again {
    /// "vsd rollback", with `-C DIR` if it was given.
    command: String,
    /// "4", "--restart db"
    rest: Vec<String>,
    /// " db psql -U app": the words of a command to run, which take
    /// everything behind them, with the arguments before them.
    tail: String,
    /// The command takes the address of an Installation as its argument.
    argument: bool,
    /// `--yes `, if it was given.
    agreed: &'static str,
    /// The long options the command takes.
    options: Vec<String>,
}
impl Again {
    /// What `matches` were parsed from by `command`.
    pub(crate) fn of(mut command: &Command, mut matches: &ArgMatches) -> Self {
        let mut path = command.get_name().to_owned();
        if let Some(directory) = matches.get_raw(DIRECTORY) {
            for directory in directory {
                path = format!("{path} -C {}", shell(directory.to_string_lossy()));
            }
        }
        while let Some((name, inner)) = matches.subcommand() {
            let Some(child) = command.find_subcommand(name) else {
                break;
            };
            path = format!("{path} {name}");
            (command, matches) = (child, inner);
        }
        let written = |arg: &&Arg| {
            let id = arg.get_id().as_str();
            matches.value_source(id) == Some(ValueSource::CommandLine)
                && !WHERE.contains(&id)
                && ![AGREED, DIRECTORY].contains(&id)
        };
        let positionals = command.get_positionals().filter(written);
        let options = command.get_opts().filter(written);
        let flags = command
            .get_arguments()
            .filter(|arg| !arg.is_positional() && !arg.get_action().takes_values());
        let words = |args: Vec<&Arg>| -> Vec<String> {
            let words = args.into_iter().flat_map(|arg| words(arg, matches));
            words.collect()
        };
        let options = options.chain(flags.filter(written));
        let (rest, tail) = if command.get_positionals().any(Arg::is_trailing_var_arg_set) {
            (options.collect(), positionals.collect())
        } else {
            (positionals.chain(options).collect(), Vec::new())
        };
        Self {
            command: path,
            rest: words(rest),
            tail: line(&words(tail)),
            argument: command
                .get_positionals()
                .any(|arg| WHERE.contains(&arg.get_id().as_str())),
            options: command
                .get_arguments()
                .filter_map(|arg| arg.get_long().map(str::to_owned))
                .collect(),
            agreed: if matches.try_get_one::<bool>(AGREED).ok().flatten() == Some(&true) {
                "--yes "
            } else {
                ""
            },
        }
    }

    /// The command for this Installation with one more option, which a refusal
    /// asked for; a person who agreed to it once is not asked again. `None`
    /// when the command does not take it, such as one that only shows a
    /// refused operation.
    pub(crate) fn allowing(&self, option: &str, on: &InstallationOn) -> Option<String> {
        let name = option.split_whitespace().next()?.strip_prefix("--")?;
        if !self.options.iter().any(|own| own == name) {
            return None;
        }
        let agreed = if option.ends_with(" --yes") {
            ""
        } else {
            self.agreed
        };
        // One way to name the code takes the place of the other.
        let mut more = self.clone();
        if name == "release" {
            more.rest.retain(|word| word != "--publish");
        }
        more.rest.push(format!("{agreed}{option}"));
        let rest = line(&more.rest);
        Some(match on.project {
            Some(_) => more.on(on, true),
            // Only the Project's own directory knows its name.
            None if more.argument => {
                format!("{} {}{rest} -t {}", more.command, on.name, on.target)
            }
            None => format!("{}{rest} -t {} -i {}", more.command, on.target, on.name),
        })
    }

    /// The command for this address, of an Installation or of a Project.
    pub(crate) fn on(&self, address: impl fmt::Display, installation: bool) -> String {
        let Self {
            command,
            rest,
            tail,
            argument,
            ..
        } = self;
        let (address, rest) = (shell(address), line(rest));
        match (installation, argument) {
            (true, true) => format!("{command} {address}{rest}"),
            (true, false) => format!("{command}{rest} -i {address}{tail}"),
            (false, _) => format!("{command}{rest} -p {address}{tail}"),
        }
    }
}

/// Each word behind a space.
fn line(words: &[String]) -> String {
    let start = String::new();
    words.iter().fold(start, |line, word| line + " " + word)
}

/// An argument as often as it was written, each time with its value.
fn words(arg: &Arg, matches: &ArgMatches) -> Vec<String> {
    let id = arg.get_id().as_str();
    let name = match (arg.get_long(), arg.get_short()) {
        (Some(long), _) => format!("--{long}"),
        (None, Some(short)) => format!("-{short}"),
        (None, None) => String::new(),
    };
    if !arg.get_action().takes_values() {
        let times = if matches!(arg.get_action(), ArgAction::Count) {
            usize::from(matches.get_count(id))
        } else {
            1
        };
        return vec![name; times];
    }
    if arg.is_trailing_var_arg_set() {
        let values = matches.get_raw(id).into_iter().flatten();
        return values.map(|word| shell(word.to_string_lossy())).collect();
    }
    let between = arg.get_value_delimiter().unwrap_or(' ').to_string();
    let occurrences = matches.get_raw_occurrences(id).into_iter().flatten();
    occurrences
        .map(|values| {
            let values: Vec<_> = values.map(|value| value.to_string_lossy()).collect();
            let value = shell(values.join(&between));
            if name.is_empty() {
                value
            } else if value.starts_with('-') {
                format!("{name}={value}")
            } else {
                format!("{name} {value}")
            }
        })
        .collect()
}

#[cfg(test)]
impl Again {
    /// The line a person typed.
    pub(crate) fn typed(line: &[&str]) -> Self {
        let mut command = crate::help::command();
        let matches = command.try_get_matches_from_mut(line).unwrap();
        Self::of(&command, &matches)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A refusal is answered with the same command and one more option, if
    /// the command takes it; `--yes` stays with a person who gave it.
    #[test]
    fn a_command_is_printed_with_the_option_that_allows_it() {
        let mut on = InstallationOn {
            target: "box/main".parse().unwrap(),
            project: Some("shop".to_owned()),
            name: "web".parse().unwrap(),
        };
        let deploy = Again::typed(&["vsd", "deploy", "--release", "3", "--yes", "-i", "web"]);
        assert_eq!(
            deploy.allowing("--restart db", &on).unwrap(),
            "vsd deploy --release 3 --yes --restart db -i box/main/shop/web"
        );
        // It takes the place of the other way to name the code.
        let publish = Again::typed(&["vsd", "deploy", "--publish", "--yes", "-i", "web"]);
        assert_eq!(
            publish.allowing("--release N", &on).unwrap(),
            "vsd deploy --yes --release N -i box/main/shop/web"
        );
        // A file's name is no option.
        let file = "a --publish.toml";
        let line = [
            "vsd",
            "deploy",
            "--settings",
            file,
            "--publish",
            "-i",
            "web",
        ];
        assert_eq!(
            Again::typed(&line).allowing("--release N", &on).unwrap(),
            "vsd deploy --settings 'a --publish.toml' --release N -i box/main/shop/web"
        );
        let shown = Again::typed(&["vsd", "operation", "show", "5970"]);
        assert_eq!(shown.allowing("--restart db", &on), None);
        // The error does not know the Project's name.
        on.project = None;
        assert_eq!(
            deploy.allowing("--allow-unpushed", &on).unwrap(),
            "vsd deploy --release 3 --yes --allow-unpushed -t box/main -i web"
        );
        let set = Again::typed(&["vsd", "installation", "set", "web", "--port", "app.http=1"]);
        assert_eq!(
            set.allowing("--restart db", &on).unwrap(),
            "vsd installation set web --port app.http=1 --restart db -t box/main"
        );
    }

    #[test]
    fn a_command_keeps_every_option_but_where_it_acts_and_the_consent() {
        let web = "box/main/app/web";
        for (line, again) in [
            ("vsd stop app", "vsd stop box/main/app/web"),
            (
                "vsd restart -i app/web --no-wait",
                "vsd restart box/main/app/web --no-wait",
            ),
            (
                "vsd deploy --revision 4 --restart db --restart app -i app/web -y",
                "vsd deploy --revision 4 --restart db --restart app -i box/main/app/web",
            ),
            (
                "vsd deploy -i app/web --release 2 --settings web.toml --overwrite --allow-downgrade",
                "vsd deploy --release 2 --settings web.toml --overwrite --allow-downgrade \
                 -i box/main/app/web",
            ),
            (
                "vsd rollback 4 --restart db -v",
                "vsd rollback 4 --restart db --verbose -i box/main/app/web",
            ),
            (
                "vsd installation set app/web --port app.http=[::]:80 --alias app.edge=false, --no-deploy",
                "vsd installation set box/main/app/web --port 'app.http=[::]:80' \
                 --alias app.edge=false, --no-deploy",
            ),
            (
                "vsd revision prune --keep 0 --dry-run",
                "vsd revision prune --keep 0 --dry-run -i box/main/app/web",
            ),
            (
                "vsd revision list --after 3 --limit 1 -o json",
                "vsd revision list --limit 1 --after 3 --output json -i box/main/app/web",
            ),
            (
                "vsd -C shop logs app -vv --service db",
                "vsd -C shop logs box/main/app/web --service db --verbose --verbose",
            ),
        ] {
            let line: Vec<&str> = line.split(' ').collect();
            assert_eq!(Again::typed(&line).on(web, true), again);
        }
    }

    #[test]
    fn a_command_to_run_keeps_its_words_behind_the_address() {
        let line = [
            "vsd", "exec", "-i", "app/web", "-T", "db", "psql", "-U", "a b", "", "-i",
        ];
        assert_eq!(
            Again::typed(&line).on("box/main/app/web", true),
            "vsd exec --no-tty -i box/main/app/web db psql -U 'a b' '' -i"
        );
    }

    #[test]
    fn a_command_of_a_whole_project_takes_it_with_its_option() {
        let line = "vsd operation list -p app --all --after abcd --limit 1 --columns id,state";
        let line: Vec<&str> = line.split(' ').collect();
        let again = Again::typed(&line);
        let rest = "vsd operation list --limit 1 --after abcd --columns id,state --all";
        assert_eq!(
            again.on("box/main/app", false),
            format!("{rest} -p box/main/app")
        );
        // The same command also filters by one Installation.
        assert_eq!(
            again.on("box/main/app/web", true),
            format!("{rest} -i box/main/app/web")
        );
    }
}
