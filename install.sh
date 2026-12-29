#!/usr/bin/env bash
# Install vsd into PREFIX/bin and vsd-server, out of PATH, into
# PREFIX/libexec/vsdeploy with its SHA-256 in vsd-server.sha256. This machine
# never runs vsd-server: `vsd server install` checks it against that file and
# uploads it to the server. From a release archive (D39) the binaries in its
# bin/ are installed as they are, after checking them against the archive's
# bin/vsd-server.sha256; in a checkout of the repository they are built from
# source first.
#
# A development version (0.10.0-dev, as the main branch has between releases)
# is installed as vsd-dev, with PREFIX/libexec/vsdeploy-dev and completion of
# its own, so it stands beside a released vsd and replaces nothing of it.
# vsd-dev also keeps its own Remote profiles and context (D64).
#
# The completion scripts of bash, zsh and fish go where a package puts them,
# under PREFIX/share. With the default PREFIX fish finds its script there, and
# bash with the bash-completion package. Where the person's own shell does
# not, install.sh shows the one line that is missing and asks whether to add
# it.
set -euo pipefail

usage() {
    printf 'Usage: %s [PREFIX]\nInstall vsd into PREFIX/bin, vsd-server into PREFIX/libexec/vsdeploy and TAB completion\nfor bash, zsh and fish into PREFIX/share (default PREFIX: ~/.local). A development version\nis installed as vsd-dev, beside a released vsd.\n' "$0"
}
if [[ $# -eq 1 && ( "$1" == --help || "$1" == -h ) ]]; then
    usage
    exit 0
fi
if [[ $# -gt 1 || "${1-}" == -* ]]; then
    usage >&2
    exit 2
fi

fail() {
    printf 'install.sh: %s\n' "$1" >&2
    exit 1
}
digest() {
    sha256sum -- "$1" | cut -d ' ' -f 1
}
command -v sha256sum >/dev/null 2>&1 || fail 'sha256sum is needed to check vsd-server (GNU coreutils)'

project_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
prefix="${1:-$HOME/.local}"
# The line for a shell's configuration names a file of it.
[[ "$prefix" == /* ]] || prefix="$PWD/$prefix"
bin_dir="$prefix/bin"
# The shells look for a person's own scripts in XDG_DATA_HOME, which is
# ~/.local/share unless it is set.
share_dir="$prefix/share"
if [[ "$prefix" == "$HOME/.local" ]]; then
    share_dir="${XDG_DATA_HOME:-$share_dir}"
fi

if [[ -x "$project_dir/bin/vsd" && -x "$project_dir/bin/vsd-server" ]]; then
    built="$project_dir/bin"
    shipped="$built/vsd-server.sha256"
    [[ -f "$shipped" ]] || fail "$shipped is missing: the archive is incomplete; download it again and check it with sha256sum -c"
    expected="$(cut -d ' ' -f 1 < "$shipped")"
    actual="$(digest "$built/vsd-server")"
    [[ "$actual" == "$expected" ]] || fail "$built/vsd-server is damaged: its SHA-256 is $actual, the archive records $expected; nothing was installed; download the archive again and check it with sha256sum -c"
else
    if ! command -v cargo >/dev/null 2>&1; then
        fail 'install the pinned Rust toolchain first'
    fi
    export CARGO_HOME="${VSDEPLOY_CARGO_HOME:-$project_dir/.cargo-home}"
    # Cargo's configuration may name another target, and so another directory:
    # take the files this build names, never ones an earlier build left.
    artifacts="$("$project_dir/scripts/build_release.sh" --message-format=json-render-diagnostics)"
    built="$(sed -n 's|.*"executable":"\([^"]*\)/vsd".*|\1|p' <<< "$artifacts")"
    [[ -x "$built/vsd" && -x "$built/vsd-server" ]] || fail 'cargo did not name the vsd it built; nothing was installed'
    expected="$(digest "$built/vsd-server")"
fi

broken() {
    fail "$built/vsd does not run on this machine; nothing was installed"
}
version="$("$built/vsd" --version)" || broken
version="${version#vsd }"
name=vsd
suffix=
if [[ "$version" == *-dev ]]; then
    name=vsd-dev
    suffix=-dev
fi
server_dir="$prefix/libexec/vsdeploy$suffix"
bash_script="$share_dir/bash-completion/completions/$name"
zsh_script="$share_dir/zsh/site-functions/_$name"
fish_script="$share_dir/fish/vendor_completions.d/$name.fish"

# The new program prints the scripts under the name it will have, before
# anything is replaced. It is put on the file system it is installed on: a
# temporary directory may not let programs run.
mkdir -p -- "$bin_dir"
staged="$(mktemp -d "$bin_dir/.vsd-install.XXXXXX")"
trap 'rm -rf -- "$staged"' EXIT
install -m 755 -- "$built/vsd" "$staged/$name"
for shell in bash zsh fish; do
    "$staged/$name" __completions "$shell" > "$staged/completion.$shell" || broken
done

mkdir -p -- "$server_dir" "${bash_script%/*}" "${zsh_script%/*}" "${fish_script%/*}"
# Each file is copied beside its place and moved in, so an interrupted
# install leaves the earlier file or the new one, never half of one.
put() {
    install -m "$1" -- "$2" "$3.partial"
    mv -f -- "$3.partial" "$3"
}
mv -f -- "$staged/$name" "$bin_dir/$name"
put 755 "$built/vsd-server" "$server_dir/vsd-server"
installed="$(digest "$server_dir/vsd-server")"
if [[ "$installed" != "$expected" ]]; then
    rm -f -- "$server_dir/vsd-server"
    fail "the copy in $server_dir differs from $built/vsd-server (SHA-256 $installed, expected $expected); it was removed, run install.sh again"
fi
printf '%s  vsd-server\n' "$expected" > "$server_dir/vsd-server.sha256.partial"
chmod 644 -- "$server_dir/vsd-server.sha256.partial"
mv -f -- "$server_dir/vsd-server.sha256.partial" "$server_dir/vsd-server.sha256"

put 644 "$staged/completion.bash" "$bash_script"
put 644 "$staged/completion.zsh" "$zsh_script"
put 644 "$staged/completion.fish" "$fish_script"

"$bin_dir/$name" --version
printf 'Installed %s in %s, and vsd-server for the server (not on PATH) in %s\n' \
    "$name" "$bin_dir" "$server_dir"
if [[ "$name" == vsd-dev ]]; then
    printf 'This is a development version. It has its own Remote profiles, in %s/vsdeploy-dev/remotes, and needs a vsd-server of its own (docs/guide/install.md)\n' \
        "${XDG_CONFIG_HOME:-$HOME/.config}"
    # Before 0.10 a development version was installed as vsd.
    if [[ -x "$bin_dir/vsd" ]] && earlier="$("$bin_dir/vsd" --version 2>/dev/null)" && [[ "$earlier" == *-dev ]]; then
        printf 'note: %s is a development version too (%s), from an earlier install.sh; install a release to have the released vsd there\n' \
            "$bin_dir/vsd" "${earlier#vsd }"
    fi
fi
if [[ "$name" == vsd && -e "$bin_dir/vsd-server" ]]; then
    printf 'note: %s is left from an earlier install.sh and vsd no longer uses it; remove it unless this host runs it as its own server\n' \
        "$bin_dir/vsd-server"
fi

# Scripts that earlier guides had people write by hand win over the new ones.
for old in "${XDG_CONFIG_HOME:-$HOME/.config}/fish/completions/$name.fish" "$HOME/.zfunc/_$name"; do
    if [[ -e "$old" ]]; then
        printf 'note: %s is a completion script from an earlier version and may hide the new one; remove it\n' "$old"
    fi
done
for old in "$HOME/.bashrc" "${ZDOTDIR:-$HOME}/.zshrc" "${XDG_CONFIG_HOME:-$HOME/.config}/fish/config.fish"; do
    if grep -qsF -- 'vsd completions ' "$old"; then
        printf 'note: %s runs "vsd completions", which this version does not have; remove that line\n' "$old"
    fi
done

found="$(command -v "$name" || true)"
if [[ -z "$found" ]]; then
    printf 'note: %s is not on PATH; add it, or call %s/%s\n' "$bin_dir" "$bin_dir" "$name"
elif [[ ! "$found" -ef "$bin_dir/$name" ]]; then
    printf 'note: %s comes first on PATH and is not the %s just installed\n' "$found" "$name"
fi

# Whether a new terminal completes the command with this script: only the person's own
# configuration decides that, so it is read as a new terminal reads it, but
# away from this one (setsid) and not for longer than a few seconds: a
# configuration that does not end by itself is killed.
completes() {
    setsid -w timeout -k 1 5 "$1" -ic "$2" < /dev/null > /dev/null 2>&1
}
shell="$(basename -- "${SHELL:-}")"
case "$shell" in
bash)
    rc="$HOME/.bashrc"
    # bash-completion loads a script at the first TAB. Since 2.12 its functions
    # have other names, and argcomplete, which may take its hook, no longer
    # hands on to it. A script of an earlier version has no _vsd_names.
    # shellcheck disable=SC2016 # the shell that is started expands it
    check='complete -p NAME || {
        { declare -F _completion_loader || [[ $(complete -p -D) == *" _comp_complete_load "* ]]; } &&
            { _comp_load NAME || __load_completion NAME; }
    }
    complete -p NAME && declare -F _FUNCTION_names'
    line="source $(printf '%q' "$bash_script")"
    ;;
zsh)
    rc="${ZDOTDIR:-$HOME}/.zshrc"
    # shellcheck disable=SC2016
    check='(( $+_comps[NAME] )) && autoload -Uz +X _NAME && [[ $functions[_NAME] == *__complete* ]]'
    line="(( \$+functions[compdef] )) || { autoload -Uz compinit && compinit }; autoload -Uz $(printf '%q' "$zsh_script") && compdef _$name $name"
    ;;
fish)
    rc="${XDG_CONFIG_HOME:-$HOME/.config}/fish/config.fish"
    directory="$(printf '%q' "${fish_script%/*}")"
    check="contains -- $directory \$fish_complete_path"
    line="set -ga fish_complete_path $directory"
    ;;
*)
    exit 0
    ;;
esac
check="${check//NAME/$name}"
check="${check//FUNCTION/${name//-/_}}"
if [[ ! -t 0 || ! -t 1 ]]; then
    printf 'If TAB does not complete %s in a new terminal, add this line to %s:\n  %s\n' "$name" "$rc" "$line"
elif completes "$shell" "$check"; then
    printf 'TAB completes %s in a new terminal\n' "$name"
elif grep -qsF -- "$line" "$rc"; then
    printf 'TAB does not complete %s although %s has the line for it: something before that line ends the file early\n' "$name" "$rc"
else
    printf '\n%s needs one line to complete %s with TAB, at the end of %s:\n  %s\n' "$shell" "$name" "$rc" "$line"
    # An input that ends without an answer is not a yes.
    if ! read -r -p 'Add it now? [Y/n] ' answer; then
        answer=n
        printf '\n'
    fi
    case "$answer" in
    '' | [Yy] | [Yy][Ee][Ss])
        mkdir -p -- "${rc%/*}"
        printf '\n# TAB completion of %s\n%s\n' "$name" "$line" >> "$rc"
        printf 'Added. TAB completes %s in a new terminal\n' "$name"
        ;;
    *)
        printf 'Nothing was changed; add the line yourself when you want it\n'
        ;;
    esac
fi
