#!/usr/bin/env bash
# The release binaries `vsd` and `vsd-server` (one version: `vsd server install`
# uploads the `vsd-server` next to `vsd`). Stable compiler paths make release
# bytes independent of the target directory.
set -euo pipefail

project_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
client_target="${CARGO_TARGET_DIR:-$project_dir/target}"
mkdir -p -- "$client_target"
client_target="$(cd -- "$client_target" && pwd -P)"
export CARGO_TARGET_DIR="$client_target"
export CARGO_HOME="${VSDEPLOY_CARGO_HOME:-$project_dir/.cargo-home}"

# Cargo gives encoded flags precedence. Preserve caller flags and represent paths
# containing spaces without shell evaluation or word splitting of those paths.
client_flags="${CARGO_ENCODED_RUSTFLAGS-}"
if [[ ! ${CARGO_ENCODED_RUSTFLAGS+x} ]]; then
    read -r -a client_plain_flags <<< "${RUSTFLAGS-}"
    for flag in "${client_plain_flags[@]}"; do
        client_flags+="${client_flags:+$'\x1f'}$flag"
    done
fi
client_flags+="${client_flags:+$'\x1f'}--remap-path-prefix=$project_dir=/vsdeploy"
client_flags+=$'\x1f'"--remap-path-prefix=$client_target=/vsdeploy-target"
export CARGO_ENCODED_RUSTFLAGS="$client_flags"

exec cargo build --manifest-path "$project_dir/Cargo.toml" --locked --release \
    -p vsdeploy-cli -p vsdeploy-server "$@"
