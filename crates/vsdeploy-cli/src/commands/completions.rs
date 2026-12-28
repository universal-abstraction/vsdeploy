//! The completion script of a shell, generated from the command tree this
//! binary parses its own command line with (`crate::help::command`), so the
//! script never names a command, an option or a value that this `vsd` does
//! not take. For a value that names a server or something on it the script
//! asks `vsd` when TAB is pressed (`crate::candidates`), which answers from
//! this machine alone. `install.sh` puts the scripts where the shells look
//! for them; no command a person types prints one.
use crate::error::Result;
use vsdeploy_workspace::edition::Edition;

/// The first argument of the call that prints a script, followed by the
/// name of the shell. No help lists it: `install.sh` and packages call it.
pub(crate) const PRINT: &str = "__completions";

/// A shell `vsd` has a completion script for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shell {
    Bash,
    Zsh,
    Fish,
}

impl Shell {
    fn named(name: &str) -> Option<Self> {
        match name {
            "bash" => Some(Self::Bash),
            "zsh" => Some(Self::Zsh),
            "fish" => Some(Self::Fish),
            _ => None,
        }
    }

    fn generator(self) -> clap_complete::Shell {
        match self {
            Self::Bash => clap_complete::Shell::Bash,
            Self::Zsh => clap_complete::Shell::Zsh,
            Self::Fish => clap_complete::Shell::Fish,
        }
    }
}

/// The completion script of `shell` for this `vsd`.
pub(crate) fn script(shell: Shell) -> Vec<u8> {
    let mut command = crate::help::command();
    let name = command.get_name().to_owned();
    let mut script = Vec::new();
    clap_complete::generate(shell.generator(), &mut command, name, &mut script);
    let script = String::from_utf8_lossy(&script);
    match shell {
        Shell::Bash => {
            // clap_complete writes the name so, since not every bash takes a dash.
            let function = format!("_{}", Edition::current().command().replace('-', "__"));
            asking_first(&script, &function, &named(BASH))
        }
        Shell::Zsh => asking_first(&script, &named("_COMMAND"), &named(ZSH)),
        Shell::Fish => format!("{}{}", fish_values(&script), named(FISH)),
    }
    .into_bytes()
}

/// A part of a script for the command this `vsd` is installed as. One shell
/// holds the scripts of `vsd` and `vsd-dev`, so the functions differ too.
fn named(part: &str) -> String {
    let command = Edition::current().command();
    part.replace("COMMAND", command)
        .replace("FUNCTION", &command.replace('-', "_"))
}

/// Ask `vsd` before the generated `function` looks at the word.
fn asking_first(script: &str, function: &str, names: &str) -> String {
    let function = format!("\n{function}() {{\n");
    let ask = named("    _FUNCTION_names \"$2\" && return 0\n");
    let begin = format!("\n{names}{function}{ask}");
    // bash's script begins with the function itself.
    format!("\n{script}")
        .replacen(&function, &begin, 1)
        .trim_start()
        .to_owned()
}

/// bash gets text for its line, quotes and all (`crate::bash_line`); `$2` is
/// what it replaces.
const BASH: &str = r#"_FUNCTION_names() {
    local names
    names=$(command COMMAND __complete --bash "${COMP_LINE:0:COMP_POINT}" "$1" 2>/dev/null) || return 1
    mapfile -t COMPREPLY <<< "$names"
}
"#;

/// zsh quotes what it inserts. `-U`: `vsd` has chosen what fits, also where
/// the address begins with a Store that was not typed.
const ZSH: &str = r#"_FUNCTION_names() {
    local answer
    answer=$(command COMMAND __complete "${(@Q)words[2,CURRENT-1]}" "${(Q)PREFIX}" 2>/dev/null) || return 1
    compadd -U -- "${(@f)answer}"
}
"#;

/// The value of an option has a line of its own in fish, the word that is a
/// command's argument has none.
const FISH: &str = r#"
function __fish_FUNCTION_names
    # fish takes the quotes off, but for one that is still open.
    set -l typed (commandline -ct | string replace -r '^["\']' '' | string unescape)
    set -l words (commandline -opc) "$typed"
    command COMMAND __complete $words[2..] 2>/dev/null
end

complete -c COMMAND -n "__fish_FUNCTION_names >/dev/null" -f -a "(__fish_FUNCTION_names)"
"#;

/// Every option whose value is neither listed nor a file asks `vsd`, which
/// answers for those that name something.
fn fish_values(script: &str) -> String {
    let names = named(" -a \"(__fish_FUNCTION_names)\"");
    let value = |line: &str| {
        let asks = if line.ends_with(" -r -f") {
            names.as_str()
        } else {
            ""
        };
        format!("{line}{asks}\n")
    };
    script.lines().map(value).collect()
}

/// Print the script of the shell the one word names. `false`: it names
/// none.
pub(crate) fn print(words: &[String]) -> Result<bool> {
    let [shell] = words else {
        return Ok(false);
    };
    let Some(shell) = Shell::named(shell) else {
        return Ok(false);
    };
    crate::output::write(&script(shell))?;
    Ok(true)
}

#[cfg(test)]
#[path = "completions_tests.rs"]
mod tests;
