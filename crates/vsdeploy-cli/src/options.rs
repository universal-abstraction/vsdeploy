//! The options a command takes besides its own, each declared once (D34):
//! where it acts (`-t`, `-i`), that a person agrees in advance (`--yes`),
//! and how it prints (docs/contracts/cli-output.md). They belong to the
//! commands they change and are written after the command; only `-C DIR` is
//! global, because it changes the directory every path is read from.
#![allow(
    clippy::doc_markdown,
    reason = "the doc comments of clap types are help text, printed as written"
)]
use crate::address::{Address, ProjectAddress};
use crate::error::CliError;
use crate::output::Format;
use clap::{
    Arg, ArgAction, ArgMatches, Command, ValueHint,
    builder::{PossibleValuesParser, TypedValueParser},
};
use std::{path::PathBuf, str::FromStr};
use vsdeploy_domain::{
    LogicalName, NetworkName,
    settings::{Connection, HostBinding, Setting, SettingsChange},
};
use vsdeploy_workspace::target::Target;

/// An `@` form: a value taken from the context journal (D31).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum At {
    /// `@`: the newest entry that fits what the command names.
    Smart,
    /// `@0`: the top entry.
    Top,
    /// `@N`: the entry with serial N.
    Serial(u32),
}

/// What a person wrote for a value the context can also give.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Written<T> {
    Value(T),
    At(At),
}
impl<T> Written<T> {
    pub(crate) fn at(&self) -> Option<At> {
        match self {
            Self::At(at) => Some(*at),
            Self::Value(_) => None,
        }
    }
}
impl<T: FromStr> FromStr for Written<T>
where
    T::Err: std::fmt::Display,
{
    type Err = String;
    fn from_str(text: &str) -> Result<Self, String> {
        let Some(serial) = text.strip_prefix('@') else {
            return text.parse().map(Self::Value).map_err(|e| e.to_string());
        };
        match serial {
            "" => Ok(Self::At(At::Smart)),
            "0" => Ok(Self::At(At::Top)),
            digits => digits
                .parse()
                .map(|serial| Self::At(At::Serial(serial)))
                .map_err(|_| format!("{text}: write @, @0 or @N with the number of an entry")),
        }
    }
}

/// The Target a command acts on.
#[derive(clap::Args, Clone, Debug, Default)]
pub(crate) struct OnTarget {
    /// The Target: one Store of a Remote profile [context; VSD_TARGET]
    #[arg(
        short = 't',
        long,
        value_name = "REMOTE/STORE",
        help_heading = "Scope",
        display_order = 900
    )]
    pub(crate) target: Option<Written<Target>>,
}

/// The Project a command acts on as a whole, with its Target (D61).
#[derive(clap::Args, Clone, Debug, Default)]
pub(crate) struct OnProject {
    #[command(flatten)]
    pub(crate) on: OnTarget,
    /// The Project, by name, ID or ID prefix, or its address
    /// REMOTE/STORE/PROJECT [default: the one of the directory]
    #[arg(
        short = 'p',
        long,
        value_name = "PROJECT",
        help_heading = "Scope",
        display_order = 905
    )]
    pub(crate) project: Option<ProjectAddress>,
}

/// The Installation a command acts on, with its Target.
#[derive(clap::Args, Clone, Debug, Default)]
pub(crate) struct OnInstallation {
    #[command(flatten)]
    pub(crate) on: OnTarget,
    /// The Installation, by name, ID or ID prefix, or its whole address
    /// REMOTE/STORE/PROJECT/INSTALLATION [context; VSD_INSTALLATION]
    #[arg(
        short = 'i',
        long,
        value_name = "INSTALLATION",
        help_heading = "Scope",
        display_order = 910
    )]
    pub(crate) installation: Option<Written<Address>>,
}

/// The Installation a command acts on, which it also takes as its argument:
/// a command that needs no Project directory (D61).
#[derive(clap::Args, Clone, Debug, Default)]
pub(crate) struct OnAddress {
    /// The Installation: PROJECT/INSTALLATION or
    /// REMOTE/STORE/PROJECT/INSTALLATION; one word is an Installation in a
    /// Project directory, elsewhere a Project that has only one [context;
    /// VSD_INSTALLATION]
    #[arg(value_name = "INSTALLATION", conflicts_with = "installation")]
    address: Option<Written<Address>>,
    #[command(flatten)]
    on: OnInstallation,
}
impl OnAddress {
    /// The two ways to write the Installation as one.
    pub(crate) fn scope(&self) -> OnInstallation {
        let OnInstallation { on, installation } = self.on.clone();
        OnInstallation {
            on,
            installation: self.address.clone().or(installation),
        }
    }
}

/// A person's agreement given in advance.
#[derive(clap::Args, Clone, Copy, Debug, Default)]
pub(crate) struct Agreed {
    /// Do not ask; needed where no terminal can ask
    #[arg(short = 'y', long, display_order = 950)]
    pub(crate) yes: bool,
}

/// Values of the installation config, for every command that can change
/// them. A value that is not named stays.
#[derive(clap::Args, Clone, Debug, Default)]
pub(crate) struct Values {
    /// Publish a port on the server: --port app.http=3456 for the server
    /// itself, =0.0.0.0:3456 for everyone, =false for nobody (repeatable)
    #[arg(long = "port", value_name = "SERVICE.PORT=HOST", value_parser = port)]
    ports: Vec<Setting>,
    /// The network of the server behind a network the Project declares:
    /// --network edge=proxy, or =false to stay out of it (repeatable)
    #[arg(long = "network", value_name = "NAME=NETWORK", value_parser = network)]
    networks: Vec<Setting>,
    /// Other names for a service on a network: --alias app.edge=shop,cart,
    /// or =false for the ones of project.toml (repeatable)
    #[arg(long = "alias", value_name = "SERVICE.NAME=ALIAS,…", value_parser = alias)]
    aliases: Vec<Setting>,
}
impl Values {
    /// The change the options say; naming a value twice is an error.
    pub(crate) fn change(&self) -> crate::error::Result<SettingsChange> {
        let mut change = SettingsChange::default();
        let all = [&self.ports, &self.networks, &self.aliases];
        for setting in all.into_iter().flatten() {
            change
                .add(setting.clone())
                .map_err(|error| CliError::Usage(error.to_string()))?;
        }
        Ok(change)
    }
}

impl std::fmt::Display for Values {
    /// The options again, as a person would type them.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let all = [&self.ports, &self.networks, &self.aliases];
        for (at, setting) in all.into_iter().flatten().enumerate() {
            let space = if at == 0 { "" } else { " " };
            write!(f, "{space}{}", option(setting))?;
        }
        Ok(())
    }
}

fn option(setting: &Setting) -> String {
    let closed = || "false".to_owned();
    match setting {
        Setting::Port {
            service,
            port,
            host,
        } => {
            let host = host.map_or_else(closed, |host| host.to_string());
            format!("--port {service}.{port}={host}")
        }
        Setting::Network {
            network,
            connection,
        } => match connection {
            Connection::Out => format!("--network {network}=false"),
            Connection::Network(name) => format!("--network {network}={name}"),
        },
        Setting::Aliases {
            service,
            network,
            names,
        } => {
            let joined = |names: &std::collections::BTreeSet<LogicalName>| {
                let names: Vec<&str> = names.iter().map(LogicalName::as_str).collect();
                names.join(",")
            };
            let names = names.as_ref().map_or_else(closed, joined);
            format!("--alias {service}.{network}={names}")
        }
    }
}

/// `KEY=VALUE`; `None` is `KEY=false`.
fn assignment<'a>(text: &'a str, example: &str) -> Result<(&'a str, Option<&'a str>), String> {
    let split = text.split_once('=');
    let (key, value) = split.ok_or_else(|| format!("expected NAME=VALUE, as {example}"))?;
    Ok((key, Some(value).filter(|value| *value != "false")))
}

/// `SERVICE.NAME`.
fn pair(text: &str) -> Result<(LogicalName, LogicalName), String> {
    let (service, name) = text
        .split_once('.')
        .ok_or("expected SERVICE.NAME before the =")?;
    Ok((logical(service)?, logical(name)?))
}

fn logical(text: &str) -> Result<LogicalName, String> {
    LogicalName::new(text).map_err(|error| error.to_string())
}

fn port(text: &str) -> Result<Setting, String> {
    let (key, host) = assignment(text, "app.http=8080")?;
    let (service, port) = pair(key)?;
    let host = host.map(host_binding).transpose()?;
    Ok(Setting::Port {
        service,
        port,
        host,
    })
}

pub(crate) fn host_binding(text: &str) -> Result<HostBinding, String> {
    text.parse()
        .map_err(|error: vsdeploy_domain::ValueError| error.to_string())
}

fn network(text: &str) -> Result<Setting, String> {
    let (key, network) = assignment(text, "edge=proxy")?;
    let connection = match network {
        None => Connection::Out,
        Some(name) => {
            Connection::Network(NetworkName::new(name).map_err(|error| error.to_string())?)
        }
    };
    Ok(Setting::Network {
        network: logical(key)?,
        connection,
    })
}

fn alias(text: &str) -> Result<Setting, String> {
    let (key, names) = assignment(text, "app.edge=shop")?;
    let (service, network) = pair(key)?;
    let names = names
        .map(|names| {
            let names = names.split(',').filter(|name| !name.is_empty());
            names.map(logical).collect()
        })
        .transpose()?;
    Ok(Setting::Aliases {
        service,
        network,
        names,
    })
}

/// Whether a command that started an operation waits for its outcome.
#[derive(clap::Args, Clone, Copy, Debug, Default)]
pub(crate) struct Waiting {
    /// Return once the server accepted the operation, and print its ID
    #[arg(long, display_order = 940)]
    pub(crate) no_wait: bool,
}

/// What the shared output options of the command that runs say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Shared {
    /// `-C DIR`: the directory the command runs in.
    pub(crate) directory: Option<PathBuf>,
    pub(crate) format: Option<Format>,
    pub(crate) json: bool,
    pub(crate) quiet: bool,
    pub(crate) columns: Option<Vec<String>>,
    pub(crate) whole: bool,
}

impl Shared {
    /// The shared options of the innermost command of `matches`; an option
    /// that command does not take reads as not given.
    pub(crate) fn of(matches: &ArgMatches) -> Self {
        let directory = matches.get_one::<PathBuf>("directory").cloned();
        let mut leaf = matches;
        while let Some((_, inner)) = leaf.subcommand() {
            leaf = inner;
        }
        let flag = |id: &str| {
            leaf.try_get_one::<bool>(id)
                .ok()
                .flatten()
                .copied()
                .unwrap_or(false)
        };
        Self {
            directory,
            format: leaf.try_get_one::<Format>("output").ok().flatten().copied(),
            json: flag("json"),
            quiet: flag("quiet"),
            columns: leaf
                .try_get_many::<String>("columns")
                .ok()
                .flatten()
                .map(|values| values.cloned().collect()),
            whole: flag("no_trunc"),
        }
    }

    /// The output format: `-o`, or its aliases `--json` and `-q`.
    pub(crate) fn format(&self) -> Format {
        if self.json {
            Format::Json
        } else if self.quiet {
            Format::Id
        } else {
            self.format.unwrap_or(Format::Text)
        }
    }
}

/// `-C DIR`, the one global option: change into `DIR` before anything is
/// read, as `git -C`.
pub(crate) fn directory() -> Arg {
    Arg::new("directory")
        .short('C')
        .value_name("DIR")
        .value_parser(clap::value_parser!(PathBuf))
        .value_hint(ValueHint::DirPath)
        .global(true)
        .help("Run as if vsd was started in DIR")
        .help_heading("Global options")
        .display_order(2000)
}

/// `command` at `path` (`"release list"`) with the output options it takes;
/// a group and `vsd` itself take none.
pub(crate) fn add(command: Command, path: &str) -> Command {
    if command.has_subcommands() || path.is_empty() || !answers(path) {
        return command;
    }
    let ids = prints_ids(path);
    let mut args = formats(ids);
    if is_list(path) {
        args.push(
            Arg::new("columns")
                .long("columns")
                .value_name("NAME,…")
                .value_delimiter(',')
                .help("These columns, by the names -o wide shows, in this order")
                .display_order(1130),
        );
    }
    if shows_ids(path) {
        args.push(
            Arg::new("no_trunc")
                .long("no-trunc")
                .action(ArgAction::SetTrue)
                .help("Show whole IDs also in text")
                .display_order(1140),
        );
    }
    command.args(
        args.into_iter()
            .map(|arg| arg.help_heading("Output options")),
    )
}

/// `-o` and its aliases; `ids` adds the format a command without an ID to
/// print does not take.
fn formats(ids: bool) -> Vec<Arg> {
    let formats: &[&str] = if ids {
        &["text", "wide", "json", "id"]
    } else {
        &["text", "wide", "json"]
    };
    let mut args = vec![
        Arg::new("output")
            .short('o')
            .long("output")
            .value_name("FORMAT")
            .value_parser(
                PossibleValuesParser::new(formats)
                    .try_map(|value| <Format as clap::ValueEnum>::from_str(&value, false)),
            )
            .help("The answer's format: text by default; json is CLI JSON schema 16")
            .display_order(1100),
        Arg::new("json")
            .long("json")
            .action(ArgAction::SetTrue)
            .conflicts_with("output")
            .help("Same as -o json")
            .display_order(1110),
    ];
    if ids {
        args.push(
            Arg::new("quiet")
                .short('q')
                .long("quiet")
                .action(ArgAction::SetTrue)
                .conflicts_with_all(["output", "json"])
                .help("Same as -o id: only the IDs, one per line")
                .display_order(1120),
        );
    }
    args
}

/// Whether a command prints an answer that has formats. `completions`
/// prints a script in the one form its shell reads, `remote example` a file.
pub(crate) fn answers(path: &str) -> bool {
    !matches!(path, "completions" | "remote example")
}

/// Commands whose answer is a table (`--columns`).
fn is_list(path: &str) -> bool {
    matches!(
        path,
        "release list"
            | "installation list"
            | "network list"
            | "revision list"
            | "operation list"
            | "context list"
            | "remote list"
    )
}

/// Commands that may print the IDs they created, chose or listed (`-q`,
/// `-o id`); the interface tests check this against `Command::prints_id`.
pub(crate) fn prints_ids(path: &str) -> bool {
    let group = path.split(' ').next().unwrap_or_default();
    match group {
        "release" | "installation" | "revision" | "prepare" | "check" | "promote" | "deploy"
        | "rollback" | "start" | "stop" | "restart" | "store" => true,
        "project" => matches!(path, "project init" | "project scaffold"),
        "config" => matches!(path, "config push" | "config edit"),
        "operation" => path != "operation log",
        _ => false,
    }
}

/// Commands whose text names objects by an abbreviated ID (`--no-trunc`).
fn shows_ids(path: &str) -> bool {
    prints_ids(path)
        || matches!(
            path,
            "network create"
                | "network list"
                | "network show"
                | "network remove"
                | "config init"
                | "config pull"
                | "status"
                | "context show"
                | "context list"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_of_the_installation_config_is_written_as_name_and_value() {
        for (parse, text, value) in [
            (
                port as fn(&str) -> Result<Setting, String>,
                "app.http=3456",
                "127.0.0.1:3456",
            ),
            (port, "app.http=0.0.0.0:80", "0.0.0.0:80"),
            (port, "app.http=false", "closed"),
            (network, "edge=proxy", "proxy"),
            (network, "edge=false", "not joined"),
            (alias, "app.edge=shop,cart", "cart, shop"),
            (alias, "app.edge=", ""),
            (alias, "app.edge=false", "the names of project.toml"),
        ] {
            assert_eq!(parse(text).unwrap().value(), value, "{text}");
        }
        for (parse, text) in [
            (port as fn(&str) -> Result<Setting, String>, "app.http"),
            (port, "http=1"),
            (port, "app.http=localhost:1"),
            (network, "edge="),
            (network, "edge=Proxy"),
            (alias, "edge=shop"),
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn an_at_form_is_never_a_value_and_a_value_never_an_at_form() {
        let parse = |text: &str| text.parse::<Written<Target>>();
        assert_eq!(parse("@").unwrap(), Written::At(At::Smart));
        assert_eq!(parse("@0").unwrap(), Written::At(At::Top));
        assert_eq!(parse("@17").unwrap(), Written::At(At::Serial(17)));
        assert_eq!(
            parse("box/main").unwrap(),
            Written::Value("box/main".parse().unwrap())
        );
        for bad in ["@x", "@-1", "@1.5", "box", "@box/main"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        // A name has the grammar of D35, so it never starts with `@`.
        let name = "@web".parse::<Written<Address>>();
        assert!(name.is_err());
    }
}
