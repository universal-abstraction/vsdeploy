#!/bin/sh
# The [prepare] step of deploy/project.toml. vsd runs it on the client while it
# bundles (project bundle, release publish), in a temporary copy of the
# selected sources, and adds what it writes under $VSDEPLOY_OUTPUT to the
# archive. Here it assembles public/ from site/ and stamps the build time; a
# real project would run its site generator or front-end build instead.
set -eu
mkdir -p "$VSDEPLOY_OUTPUT/public"
cp -R site/. "$VSDEPLOY_OUTPUT/public/"
date -u +'built %Y-%m-%dT%H:%M:%SZ' > "$VSDEPLOY_OUTPUT/public/build.txt"
