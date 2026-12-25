#!/usr/bin/env bash
# Install vsd into PREFIX/bin and vsd-server, out of PATH, into
# PREFIX/libexec/vsdeploy with its SHA-256 in vsd-server.sha256. This machine
# never runs vsd-server: `vsd server install` checks it against that file and
# uploads it to the server. From a release archive (D39) the binaries in its
# bin/ are installed as they are, after checking them against the archive's
# bin/vsd-server.sha256; in a checkout of the repository they are built from
# source first.
set -euo pipefail

usage() {
    printf 'Usage: %s [PREFIX]\nInstall vsd into PREFIX/bin and vsd-server into PREFIX/libexec/vsdeploy (default PREFIX: ~/.local).\n' "$0"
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
bin_dir="$prefix/bin"
server_dir="$prefix/libexec/vsdeploy"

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

mkdir -p -- "$bin_dir" "$server_dir"
# Each file is copied beside its place and moved in, so an interrupted
# install leaves the earlier file or the new one, never half of one.
put() {
    install -m "$1" -- "$2" "$3.partial"
    mv -f -- "$3.partial" "$3"
}
put 755 "$built/vsd" "$bin_dir/vsd"
put 755 "$built/vsd-server" "$server_dir/vsd-server"
installed="$(digest "$server_dir/vsd-server")"
if [[ "$installed" != "$expected" ]]; then
    rm -f -- "$server_dir/vsd-server"
    fail "the copy in $server_dir differs from $built/vsd-server (SHA-256 $installed, expected $expected); it was removed, run install.sh again"
fi
printf '%s  vsd-server\n' "$expected" > "$server_dir/vsd-server.sha256.partial"
chmod 644 -- "$server_dir/vsd-server.sha256.partial"
mv -f -- "$server_dir/vsd-server.sha256.partial" "$server_dir/vsd-server.sha256"

"$bin_dir/vsd" --version
printf 'Installed vsd in %s, and vsd-server for the server (not on PATH) in %s\n' \
    "$bin_dir" "$server_dir"
if [[ -e "$bin_dir/vsd-server" ]]; then
    printf 'note: %s is left from an earlier install.sh and vsd no longer uses it; remove it unless this host runs it as its own server\n' \
        "$bin_dir/vsd-server"
fi
