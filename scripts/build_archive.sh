#!/usr/bin/env bash
# The release archive (D39): `vsd` and `vsd-server` of one version, both
# statically linked for Linux (musl), the SHA-256 of vsd-server in
# bin/vsd-server.sha256, with install.sh, LICENSE, README.md and
# the documents it links to (docs/, examples/, profiles/, CONTRIBUTING.md, ROADMAP.md), all of
# them as the commit has them:
#   .out/release/vsdeploy-VERSION-TARGET.tar.gz and its .sha256
# The tarball is reproducible: sorted names, fixed owners and times, gzip
# without a name or time. Building it publishes nothing.
#
# Needs the Rust target (`rustup target add TARGET`) and musl-gcc (Debian:
# musl-tools) for the bundled SQLite. TARGET defaults to
# x86_64-unknown-linux-musl; arguments go to cargo (for example --offline).
set -euo pipefail

project_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
target="${VSDEPLOY_ARCHIVE_TARGET:-x86_64-unknown-linux-musl}"
client_target="${CARGO_TARGET_DIR:-$project_dir/target}"
# The binaries are read from CARGO_TARGET_DIR; a --target-dir for cargo would
# build them elsewhere and package stale ones.
for arg in "$@"; do
    if [[ "$arg" == --target-dir || "$arg" == --target-dir=* ]]; then
        printf 'set CARGO_TARGET_DIR instead of passing %s\n' "$arg" >&2
        exit 2
    fi
done

"$project_dir/scripts/build_release.sh" --target "$target" "$@"

built="$client_target/$target/release"
version="$("$built/vsd" --version | awk '{print $2}')"
server_version="$("$built/vsd-server" --version | awk '{print $1}')"
if [[ "$version" != "$server_version" ]]; then
    printf 'vsd %s and vsd-server %s differ\n' "$version" "$server_version" >&2
    exit 1
fi
for binary in vsd vsd-server; do
    if ! file -b "$built/$binary" | grep -q 'static'; then
        printf '%s is not statically linked: %s\n' "$binary" "$(file -b "$built/$binary")" >&2
        exit 1
    fi
done

name="vsdeploy-$version-${target/-unknown-/-}"
out="$project_dir/.out/release"
stage="$out/$name"
rm -rf -- "$stage"
mkdir -p -- "$stage/bin"
install -m 755 "$built/vsd" "$built/vsd-server" "$stage/bin/"
# install.sh checks vsd-server against it before it installs either binary.
(cd -- "$stage/bin" && sha256sum vsd-server > vsd-server.sha256)
# The text files as the commit has them (no caches, no local files): the
# installer and what README.md and the guide link to.
git -C "$project_dir" archive --format=tar HEAD \
    install.sh LICENSE README.md CONTRIBUTING.md ROADMAP.md docs examples profiles | tar -xf - -C "$stage"
if [[ -n "$(git -C "$project_dir" status --porcelain)" ]]; then
    printf 'warning: the working tree has changes; the binaries include them, the documents do not\n' >&2
fi

# The commit time, so the same commit gives the same bytes.
epoch="${SOURCE_DATE_EPOCH:-$(git -C "$project_dir" log -1 --format=%ct)}"
archive="$out/$name.tar.gz"
# Modes too, so the caller's umask does not change the bytes: everything
# readable, nothing writable but by the owner, executables kept executable.
tar --sort=name --mtime="@$epoch" --owner=0 --group=0 --numeric-owner \
    --mode='u+rwX,go+rX,go-w' \
    --format=gnu -C "$out" -cf - "$name" | gzip -n -9 > "$archive"
(cd -- "$out" && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
printf '%s\n' "$archive"
