#!/usr/bin/env bash
# Install vsd and vsd-server into PREFIX/bin, next to each other: `vsd server
# install` uploads the vsd-server it finds there. From a release archive
# (D39) the binaries in its bin/ are installed as they are; in a checkout of
# the repository they are built from source first.
set -euo pipefail

usage='Usage: %s [PREFIX]\nInstall vsd and vsd-server into PREFIX/bin (default: ~/.local).\n'
if [[ $# -gt 1 ]]; then
    printf "$usage" "$0"
    exit 2
fi
if [[ $# -eq 1 && ( "$1" == --help || "$1" == -h ) ]]; then
    printf "$usage" "$0"
    exit 0
fi

project_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
client_prefix="${1:-$HOME/.local}"

if [[ -x "$project_dir/bin/vsd" && -x "$project_dir/bin/vsd-server" ]]; then
    built="$project_dir/bin"
else
    if ! command -v cargo >/dev/null 2>&1; then
        printf 'Install the pinned Rust toolchain first.\n' >&2
        exit 1
    fi
    export CARGO_HOME="${VSDEPLOY_CARGO_HOME:-$project_dir/.cargo-home}"
    "$project_dir/scripts/build_release.sh"
    built="${CARGO_TARGET_DIR:-$project_dir/target}/release"
fi

mkdir -p -- "$client_prefix/bin"
for binary in vsd vsd-server; do
    install -m 755 "$built/$binary" "$client_prefix/bin/$binary"
done
"$client_prefix/bin/vsd" --version
"$client_prefix/bin/vsd-server" --version
printf 'Installed vsd and vsd-server in %s/bin\n' "$client_prefix"
