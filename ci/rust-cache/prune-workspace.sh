#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# SMA-1016: remove the build artifacts of the crates of ONE cargo workspace from its target
# directory, and keep the artifacts of the third-party crates. ci.yml runs it before it saves
# the Rust cache.
#
# Usage: prune-workspace.sh <workspace-dir>
#
# The crate names come from `cargo metadata`, not from a `paigasus-*` pattern: the third-party
# `paigasus-helikon-*` crates come from crates.io and must stay in the cache.
#
# Exit 2 when the target directory exists but holds no `<profile>/build/<crate>/<hash>/fingerprint`
# of ANY crate: a new cargo then uses a layout that this script does not know, and the cache would
# grow again with no message. No workspace crate at all is normal: the run restored a pruned entry
# and compiled nothing.
set -euo pipefail

ws=${1:?usage: prune-workspace.sh <workspace-dir>}
target="$ws/target"
if [ ! -d "$target" ]; then
  echo "prune-workspace: $target does not exist, nothing to do"
  exit 0
fi

names=$(cd "$ws" && cargo metadata --locked --no-deps --format-version 1 \
  | python3 -c 'import json,sys; print("\n".join(p["name"] for p in json.load(sys.stdin)["packages"]))')
[ -n "$names" ] || { echo "prune-workspace: cargo metadata gave no crate" >&2; exit 2; }

known_layout=0
for dir in "$target"/*/build/*/*/fingerprint "$target"/*/*/build/*/*/fingerprint; do
  if [ -e "$dir" ]; then known_layout=1; break; fi
done
if [ "$known_layout" -eq 0 ]; then
  echo "prune-workspace: no build/<crate>/<hash>/fingerprint in $target: unknown cargo layout" >&2
  exit 2
fi

pruned=0
while IFS= read -r name; do
  lib="lib${name//-/_}"
  for dir in "${target:?}"/*/build/"${name:?}" "${target:?}"/*/*/build/"${name:?}"; do
    [ -d "$dir" ] || continue
    rm -rf "$dir"
    pruned=$((pruned + 1))
  done
  # The final artifacts are hard links into build/<crate>/, so they keep the data on the disk.
  rm -f "${target:?}"/*/"${name:?}" "${target:?}"/*/"${name:?}".d "${target:?}"/*/"$lib".* \
    "${target:?}"/*/*/"${name:?}" "${target:?}"/*/*/"${name:?}".d "${target:?}"/*/*/"$lib".* 2> /dev/null || true
done < <(printf '%s\n' "$names")

echo "prune-workspace: removed $pruned crate directories from $target"
