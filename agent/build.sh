#!/bin/sh
# Build agent.jar, which the panel carries inside. It needs a JDK 21, and gives
# the same bytes every time.
set -eu
cd "$(dirname "$0")"
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
javac --release 8 -Xlint:-options -d "$out" Agent.java
printf 'Premain-Class: cubel.Agent\nCan-Redefine-Classes: false\nCreated-By: Cubel\n' > "$out/manifest"
jar --create --no-compress --date=2026-01-01T00:00:00Z --file agent.jar --manifest "$out/manifest" -C "$out" cubel
