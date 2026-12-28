//! What a development build says about itself (D64). Every text of `vsd`,
//! also one that comes from the server, names the command `vsd`; installed
//! as `vsd-dev`, a hint a person copies must name `vsd-dev`, or it would
//! act through the released version, with its Remotes. So a text is changed
//! once, where it is printed, and `vsd` itself changes nothing.
use std::borrow::Cow;
use vsdeploy_workspace::edition::Edition;

/// `eprintln!` and `eprint!` of this crate: what `vsd` says to a person on
/// standard error goes through [`own`]. A note that cannot be written is
/// dropped; those of the standard library panic when the reader of standard
/// error is gone, in the middle of whatever the command does. They are
/// declared before the modules (`main.rs`), so none prints around them.
macro_rules! eprintln {
    ($($text:tt)*) => {{
        use std::io::Write as _;
        let text = std::format!($($text)*);
        let _ = writeln!(std::io::stderr(), "{}", $crate::say::own(&text));
    }};
}
macro_rules! eprint {
    ($($text:tt)*) => {{
        use std::io::Write as _;
        let text = std::format!($($text)*);
        let _ = write!(std::io::stderr(), "{}", $crate::say::own(&text));
    }};
}

/// `text` as this `vsd` says it.
pub(crate) fn own(text: &str) -> Cow<'_, str> {
    match Edition::current() {
        Edition::Released => Cow::Borrowed(text),
        Edition::Development => Cow::Owned(places(&commands(text), PLACES)),
    }
}

/// A text that describes a server to set up, with values to start from:
/// those of a development build stand beside what the released one uses.
pub(crate) fn example(text: &str) -> Cow<'_, str> {
    match Edition::current() {
        Edition::Released => Cow::Borrowed(text),
        Edition::Development => Cow::Owned(places(&own(text), SERVER)),
    }
}

/// The files as texts name them. A path that was asked for is right as it
/// is, and holds none of these.
const PLACES: &[(&str, &str)] = &[
    ("~/.config/vsdeploy/", "~/.config/vsdeploy-dev/"),
    (
        "$XDG_CONFIG_HOME/vsdeploy/",
        "$XDG_CONFIG_HOME/vsdeploy-dev/",
    ),
    (".vsd/context.toml", ".vsd/dev/context.toml"),
    (".vsd/config/", ".vsd/dev/config/"),
    (".vsd/installations/", ".vsd/dev/installations/"),
];
const SERVER: &[(&str, &str)] = &[
    (
        "\"/usr/local/bin/vsd-server\"",
        "\"/usr/local/bin/vsd-server-dev\"",
    ),
    ("runtime_user = \"vsd\"", "runtime_user = \"vsd-dev\""),
    ("sudo -n -u vsd`", "sudo -n -u vsd-dev`"),
];

fn places(text: &str, places: &[(&str, &str)]) -> String {
    places
        .iter()
        .fold(text.to_owned(), |text, (from, to)| text.replace(from, to))
}

/// `vsd` where it is the command: before a word of its command line, and as
/// the speaker of a line. An account or a Project may be called vsd as well.
fn commands(text: &str) -> String {
    let (released, development) = (Edition::Released.command(), Edition::Development.command());
    let mut said = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(released) {
        let (before, found) = rest.split_at(at);
        let after = &found[released.len()..];
        said.push_str(before);
        let begins = !said.ends_with(|it: char| it.is_alphanumeric() || "_-./@".contains(it));
        let speaks = (said.is_empty() || said.ends_with('\n')) && after.starts_with(": ");
        let command = begins && (speaks || after.strip_prefix(' ').is_some_and(is_argument));
        said.push_str(if command { development } else { released });
        rest = after;
    }
    said.push_str(rest);
    said
}

/// Whether `text` goes on as a command line of `vsd` does.
fn is_argument(text: &str) -> bool {
    let word = text
        .split(|it: char| !it.is_ascii_lowercase())
        .next()
        .unwrap_or_default();
    let option = text.strip_prefix('[').unwrap_or(text);
    option.starts_with("-C ")
        || ["COMMAND", "has no command", "takes no "]
            .iter()
            .any(|then| text.starts_with(then))
        || word == "help"
        || crate::help::SECTIONS
            .iter()
            .any(|(_, commands)| commands.contains(&word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_gets_the_name_and_nothing_else_does() {
        for (text, said) in [
            (
                "Next: vsd deploy --release 4, or `vsd rollback`",
                "Next: vsd-dev deploy --release 4, or `vsd-dev rollback`",
            ),
            ("vsd: found box\nvsd: x", "vsd-dev: found box\nvsd-dev: x"),
            ("vsd -C ./app logs", "vsd-dev -C ./app logs"),
            ("Usage: vsd [-C DIR]", "Usage: vsd-dev [-C DIR]"),
        ] {
            assert_eq!(commands(text), said);
        }
        for text in [
            "sudo useradd 'vsd'",
            "sudo -n -u vsd /usr/local/bin/vsd-server session",
            "enabled for vsd",
            "runs for vsd: yes",
            "vsd-server install",
            "/usr/bin/vsd deploy",
            "vsd-dev deploy",
            "ssh vsd@box",
            "vsd statuses",
            "vsd",
        ] {
            assert_eq!(commands(text), text);
        }
    }
}
