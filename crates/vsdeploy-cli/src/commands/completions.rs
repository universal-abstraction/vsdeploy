//! The completion script of a shell, generated from the command tree this
//! binary parses its own command line with (`crate::help::command`), so the
//! script never names a command, an option or a value that this `vsd` does
//! not take. For a value that names a server or something on it the script
//! asks `vsd` when TAB is pressed (`crate::candidates`), which answers from
//! this machine alone. `install.sh` puts the scripts where the shells look
//! for them; no command a person types prints one.
use std::io::Write;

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
        Shell::Bash => asking_first(&script, BASH),
        Shell::Zsh => asking_first(&script, ZSH),
        Shell::Fish => format!("{}{FISH}", fish_values(&script)),
    }
    .into_bytes()
}

/// How the generated scripts of bash and zsh begin their function.
const BEGIN: &str = "\n_vsd() {\n";

/// Ask `vsd` before the generated function looks at the word.
fn asking_first(script: &str, names: &str) -> String {
    let begin = format!("\n{names}{BEGIN}    _vsd_names && return 0\n");
    // bash's script begins with the function itself.
    format!("\n{script}")
        .replacen(BEGIN, &begin, 1)
        .trim_start()
        .to_owned()
}

/// `COMP_WORDS` has the words as they were typed, so the quotes are taken off
/// for `vsd` and put on again for the line.
const BASH: &str = r#"_vsd_names() {
    local name names word words=()
    for word in "${COMP_WORDS[@]:1:COMP_CWORD}"; do
        word=${word#[\"\']}
        words+=("${word//\\/}")
    done
    names=$(command vsd __complete "${words[@]}" 2>/dev/null) || return 1
    COMPREPLY=()
    while IFS= read -r name; do
        case ${COMP_WORDS[COMP_CWORD]} in
            [\"\']*) COMPREPLY+=("$name") ;;
            *) COMPREPLY+=("$(printf '%q' "$name")") ;;
        esac
    done <<< "$names"
}
"#;

const ZSH: &str = r#"_vsd_names() {
    local answer
    answer=$(command vsd __complete "${(@Q)words[2,CURRENT-1]}" "${(Q)PREFIX}" 2>/dev/null) || return 1
    compadd -- "${(@f)answer}"
}
"#;

/// The value of an option has a line of its own in fish, the word that is a
/// command's argument has none.
const FISH: &str = r#"
function __fish_vsd_names
    set -l words (commandline -opc) (commandline -ct)
    command vsd __complete $words[2..] 2>/dev/null
end

complete -c vsd -n "__fish_vsd_names >/dev/null" -f -a "(__fish_vsd_names)"
"#;

/// Every option whose value is neither listed nor a file asks `vsd`, which
/// answers for those that name something.
fn fish_values(script: &str) -> String {
    let value = |line: &str| {
        let asks = if line.ends_with(" -r -f") {
            " -a \"(__fish_vsd_names)\""
        } else {
            ""
        };
        format!("{line}{asks}\n")
    };
    script.lines().map(value).collect()
}

/// Print the script of the shell the one word names. `false`: it names
/// none, or the script was not written whole.
pub(crate) fn print(words: &[String]) -> bool {
    let [shell] = words else {
        return false;
    };
    let Some(shell) = Shell::named(shell) else {
        return false;
    };
    let mut stdout = std::io::stdout().lock();
    let written = stdout.write_all(&script(shell));
    written.and_then(|()| stdout.flush()).is_ok()
}

#[cfg(test)]
#[path = "completions_tests.rs"]
mod tests;
