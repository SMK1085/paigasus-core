#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# SMA-1018: check the split of the CI tasks over parallel jobs. See README.md.
#
# usage: run.sh [--check | --self-test | --negative-control]
# Exit codes: 0 pass | 1 the repo is wrong | 2 infrastructure or input error.
#
# The checker exits 3 for an assertion failure, because the package manager itself exits 1 on
# its own failures. Only this file maps 3 to 1.
set -euo pipefail
export PROTO_REPORTER=text

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

die_infra() {
  printf 'ci-shards: %s\n' "$*" >&2
  exit 2
}

MODE=--check
if [ "$#" -gt 1 ]; then
  die_infra "too many arguments"
elif [ "$#" -eq 1 ]; then
  case "$1" in
    --check | --self-test | --negative-control) MODE=$1 ;;
    *) die_infra "unknown flag: $1" ;;
  esac
fi

bash "$ROOT/ci/python-env/run.sh" probe \
  || die_infra "the package manager is not on PATH (run 'proto install', or add ~/.proto/shims to PATH)"

# The project of repo:workflow-credentials has PyYAML and nothing else. The py workspace has a
# package that compiles Rust on a sync, and this check runs before the Moon step.
rc=0
bash "$ROOT/ci/python-env/run.sh" run ci/workflow-credentials python3 "$ROOT/ci/ci-shards/shards.py" "$MODE" || rc=$?
case "$rc" in
  0) exit 0 ;;
  3) exit 1 ;;
  *) die_infra "the checker exited $rc (not an assertion failure)" ;;
esac
