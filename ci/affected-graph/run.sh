#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# SMA-409 / SMA-429 — affected-graph regression guard (strict-equality, default-deny).
#
# `moon ci` USES the affected graph but never ASSERTS it is correct, so a deleted
# dependsOn edge — or a crate's `fileGroups.upstreams` drifting from Moon's own dependsOn
# closure, since `@group(upstreams)` is what confers affectedness in Moon 2.5.3, and
# `--include-relations` adds only a single task on top of it (SMA-595 re-measured the flag
# at the full 27-target ci.yml shape: it adds `paigasus-kernel-py:build` and nothing else,
# where SMA-528 measured it to change nothing at all on 2.3.2) — silently under-builds and
# stays green. This
# guard feeds a synthetic touched-file to `moon query projects
# --affected --downstream deep` and asserts the resulting project set EQUALS a known
# expected set per case (default-deny — any unlisted project present fails the case), so
# such a regression fails red. See
# docs/superpowers/specs/2026-06-14-sma-409-affected-graph-cascade-guard-design.md (guard
# architecture) and
# docs/superpowers/specs/2026-06-16-sma-429-affected-graph-completeness-guard-design.md
# (strict-equality model).
#
# usage: run.sh [--negative-control]
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$HERE/../.." && pwd)"
CI_YML="$REPO_ROOT/.github/workflows/ci.yml"
NEGATIVE=0
[ "${1-}" = "--negative-control" ] && NEGATIVE=1

# affected_ids FILE -> newline-sorted project ids, minus `repo` (its source is the repo
# root `.`, so it owns every file and appears for every touch — pure noise here).
affected_ids() { # file
  printf '%s\n' "$1" \
    | moon query projects --affected --downstream deep \
    | python3 -c 'import sys,json; print("\n".join(sorted(p["id"] for p in json.load(sys.stdin)["projects"] if p["id"] != "repo")))'
}

# assert_case LABEL FILE EXPECTED_CSV
#   EXPECTED_CSV : comma-separated project ids. The affected set (minus `repo`) must EQUAL this
#                  set exactly — default-deny: any project present that is not listed fails the
#                  case (no separate forbid list; cross-stack isolation is implicit).
# returns 0 pass / 1 assertion fail / 2 infrastructure error
assert_case() {
  local label="$1" file="$2" expected_csv="$3" got want missing unexpected
  [ -n "$expected_csv" ] || { echo "FATAL [$label]: EXPECTED_CSV is empty (harness bug)" >&2; return 2; }
  got="$(affected_ids "$file")" || { echo "FATAL [$label]: moon query failed" >&2; return 2; }
  # Split the CSV on commas into lines and sort, to match affected_ids' sorted output. Use `tr`,
  # NOT an unquoted `${expected_csv//,/ }` word-split: the latter depends on IFS word-splitting
  # (absent in zsh) and is exposed to globbing — fragile. The expected CSV is hand-written in
  # arbitrary order, so the sort makes the comparison order-insensitive.
  want="$(tr ',' '\n' <<<"$expected_csv" | sort)"
  if [ "$got" = "$want" ]; then
    printf 'PASS  %-18s -> %s\n' "$label" "$(tr '\n' ' ' <<<"$got")"
    return 0
  fi
  missing="$(comm -23 <(printf '%s\n' "$want") <(printf '%s\n' "$got"))"
  unexpected="$(comm -13 <(printf '%s\n' "$want") <(printf '%s\n' "$got"))"
  echo "FAIL  [$label] affected set != expected set" >&2
  if [ -n "$missing" ]; then
    echo "  missing  (expected but absent — likely a dropped dependsOn edge or a missing/wrong" >&2
    echo "  fileGroups.upstreams (@group(upstreams) is what confers affectedness, SMA-528 — not" >&2
    echo "  --include-relations, measured to change nothing):" >&2
    sed 's/^/    /' <<<"$missing" >&2
  fi
  if [ -n "$unexpected" ]; then
    echo "  unexpected (present but not expected — a cross-stack leak/regression, OR a legitimate new" >&2
    echo "  dependent: if the new edge is intended, add it to this case's expected set):" >&2
    sed 's/^/    /' <<<"$unexpected" >&2
  fi
  return 1
}

# _assert_task_case_impl LABEL FILE EXPECTED_CSV HINT [QUERY_FLAGS...]
#   Shared body of the two task-case helpers below, which differ ONLY in the flags handed to
#   `moon query tasks`. HINT is the traversal-specific sentence printed under a `missing` list.
#
#   Scoped to build/test/lint — the three tasks that carry `^:build` (lint joined them in
#   SMA-526) — plus two non-`^:build` task names: `test-e2e` (SMA-506) and `typecheck`
#   (SMA-536). `test-e2e` is `@paigasus/auth`'s own Docker-backed E2E task; it is included so an
#   `auth->auth-tasks`-style case can prove the task is reachable from a source edit at all —
#   nothing else in this file did before SMA-506, since the task name is new. `typecheck` is
#   included so that the hand-written upstream inputs of every ts `tsc` task have a behavioural
#   control here, beside the declaration check A12 in cargo_moon_parity.py. The filter also
#   admits `py:typecheck` (.moon/tasks/python.yml:31); no case touches `py/` today, so no case
#   lists it. fmt and build-release stay excluded because they carry no `^:build`: fmt is
#   crate-local by construction, and build-release does not run in CI at all.
#
#   NOTE: the filter matches task NAMES across every project, not just Rust ones, so a
#   same-named task in another stack could enter a case's observed set. `contracts:lint` exists
#   and does not appear here — contracts is UPSTREAM of paigasus-proto-rs and `--downstream deep`
#   walks dependents — but a future case with a different touched file must re-check that.
#   Measured (SMA-510, SMA-511, SMA-512, SMA-648, SMA-799): SEVEN projects now declare `test-e2e` —
#   `paigasus-auth-ts`, `paigasus-discovery-ts`, `paigasus-app-shell-ts`, `iam-console-ts`,
#   `gateway-console-ts`, `agents-console-ts` and `paigasus-console-core-ts`. console-core's `test-e2e` (SMA-648) keys
#   on its own `src/**/*` and `tests/**/*` and on `@paigasus/discovery`'s `src/**/*`, so the
#   discovery and console-core source cases below include it; it does NOT key on `testing/**/*`,
#   so the console-core-testing case does not. app-shell's `test-e2e`
#   keys on the ui, auth, discovery and next-config sources; iam-console's keys on every package the
#   app compiles, so the ui, auth, discovery, app-shell, proto and sdk cases below include it.
#   gateway-console's keys on that same package set AND, since SMA-512 PR 4, on the whole
#   `/ts/apps/iam-console/**/*` tree — the two-zone tier starts the iam-console standalone server,
#   so an iam-console change must re-run it. So a package case carries a second app's three tasks,
#   and an iam-console-anchored case carries `gateway-console-ts:test-e2e` alone, because that one
#   input sits on that one task.
#   `agents-console-ts` (SMA-799) is a single-zone tier on the same package set. Its build, test,
#   test-e2e and typecheck join each package case that selects the same tasks of iam-console. It reads
#   no other app and starts no Rust binary, so no app case and no Rust source case selects it.
#   This sentence is PROSE, asserted nowhere — re-count it by hand when an app lands.
#   A future case with a different touched file must still re-check this.
# returns 0 pass / 1 assertion fail / 2 infrastructure error
_assert_task_case_impl() {
  local label="$1" file="$2" expected_csv="$3" hint="$4"; shift 4
  local got want missing unexpected
  [ -n "$expected_csv" ] || { echo "FATAL [$label]: EXPECTED_CSV is empty (harness bug)" >&2; return 2; }
  got="$(printf '%s\n' "$file" \
    | moon query tasks --affected "$@" \
    | python3 -c '
import sys, json
d = json.load(sys.stdin)
out = []
for pid, tasks in (d.get("tasks") or {}).items():
    for name in tasks:
        if name in ("build", "test", "lint", "test-e2e", "typecheck"):
            out.append(f"{pid}:{name}")
print("\n".join(sorted(out)))')" \
    || { echo "FATAL [$label]: moon query tasks failed" >&2; return 2; }
  want="$(tr ',' '\n' <<<"$expected_csv" | sort)"
  if [ "$got" = "$want" ]; then
    printf 'PASS  %-22s -> %s\n' "$label" "$(tr '\n' ' ' <<<"$got")"
    return 0
  fi
  missing="$(comm -23 <(printf '%s\n' "$want") <(printf '%s\n' "$got"))"
  unexpected="$(comm -13 <(printf '%s\n' "$want") <(printf '%s\n' "$got"))"
  echo "FAIL  [$label] affected TASK set != expected set" >&2
  if [ -n "$missing" ]; then
    echo "  missing  (expected but absent):" >&2
    echo "    $hint" >&2
    sed 's/^/    /' <<<"$missing" >&2
  fi
  if [ -n "$unexpected" ]; then
    echo "  unexpected (present but not expected — if the new edge is intended, add it here):" >&2
    sed 's/^/    /' <<<"$unexpected" >&2
  fi
  return 1
}

# assert_task_case LABEL FILE EXPECTED_CSV — the `--downstream deep` traversal: what the TASK GRAPH
# would cascade. Retained after SMA-528 because it is the only BEHAVIOURAL detector of a deleted
# `^:build`: affectedness now comes from task inputs, so removing a `^:build` would not change any
# *_ci case's output, leaving only cargo_moon_parity.py's A3, which asserts the declaration and
# never its effect. SMA-524 exists because a declaration-only assertion was not enough.
assert_task_case() {
  _assert_task_case_impl "$1" "$2" "$3" \
    "likely a dropped task-level '^:build'; for \`lint\` that dep lives once in .moon/tasks/rust.yml, not per-crate." \
    --downstream deep
}

# assert_task_case_ci LABEL FILE EXPECTED_CSV — the traversal `moon ci` ACTUALLY USES: no graph
# flags at all.
#
# Why this exists (SMA-528, re-measured on the 2.5.3 bump by SMA-595). Moon confers affectedness
# essentially through a task's own `inputs`. `--downstream deep` walks dependents in the QUERY, but
# `moon ci` still does not — measured at the full 27-target ci.yml shape on 2.5.3, `moon ci
# "${T[@]}" --stdin --include-relations` selects exactly ONE task the same command without the flag
# does not (`paigasus-kernel-py:build`; 44 vs 43 RunTasks, stable across repeated runs). On 2.3.2
# the two sets were byte-identical. So `assert_task_case` asserts what the task graph WOULD cascade,
# and this asserts what CI actually selects. Before SMA-528 only the former existed, and it was
# green for years while no consumer test ran.
#
# SMA-1018: CI now uses `--downstream direct`, which is wider than this query. These cases stay on
# the stricter query, so they prove that a consumer's own `inputs` select it.
#
# This traversal is a CHARACTERIZED proxy, not `moon ci` itself. Measured relationship:
#     moon ci RunTask set = (query-affected ∩ ci.yml's T array ∩ runInCI) ∪ upstream-dep closure
# Both differences are benign here — the T filter only REMOVES tasks these cases do not assert
# (`build-release`), and the upstream-dep closure only ADDS builds. Moon has no dry-run (`--plan`,
# `--no-actions` and `--cache` all still execute), so grounding a per-run gate in a real `moon ci`
# would mean running tasks on a cold CI cache. RE-MEASURE THIS ON A MOON BUMP, alongside A4's
# `inputFiles` shape, A5's command/args/script shape and A6's `inputGlobs` shape.
assert_task_case_ci() {
  _assert_task_case_impl "$1" "$2" "$3" \
    "the consumer's build/test/lint does not key on this upstream's sources; check its fileGroups.upstreams and that .moon/tasks/rust.yml still references @group(upstreams)."
}

# SMA-1018: CI must also select the direct DEPENDENTS of an affected task. ci.yml had the flag
# `--include-relations` for this, and this gate pinned that flag. Now ci/ci-shards/shards.py asks
# Moon for the affected tasks, and `moon exec` runs exactly that list, so the property is in the
# arguments of the query. This function pins it in two ways:
#   1. the query line of shards.py, as a whole line that occurs once;
#   2. the result: the same query for an edit of the Rust kernel must select
#      `paigasus-kernel-py:build`. That task has no input in the crate, so only the dependents
#      option selects it. MEASURED on moon 2.6.6: with `--downstream none` it is absent. The same
#      option gives 52 of 58 tasks for an edit of agents.proto.
# History: on moon 2.3.2 `--include-relations` changed nothing (SMA-528). On 2.5.3 it added this one
# task for a kernel edit, 44 RunTasks against 43 (SMA-595).
# On Moon v3 the option `--downstream` is `--dependents`: change shards.py and both pins here.
# returns 0 pass / 1 assertion fail / 2 infrastructure error
assert_affected_query() { # [shards.py]
  local script="${1:-$REPO_ROOT/ci/ci-shards/shards.py}" got
  local line='AFFECTED_QUERY = ("moon", "query", "tasks", "--affected", "--downstream", "direct")'
  got="$(grep -cxF -- "$line" "$script" || true)"
  if [ "$got" != 1 ]; then
    echo "FAIL  [ci-affected-query] ci/ci-shards/shards.py must have this line once, found '$got':" >&2
    printf '  %s\n' "$line" >&2
    return 1
  fi
  got="$(printf '%s\n' rs/crates/libs/paigasus-kernel/src/lib.rs \
    | moon query tasks --affected --downstream direct \
    | python3 -c 'import sys,json; print("build" in json.load(sys.stdin)["tasks"].get("paigasus-kernel-py", {}))')" \
    || { echo "FATAL [ci-affected-query]: moon query failed" >&2; return 2; }
  if [ "$got" != True ]; then
    echo "FAIL  [ci-affected-query] a kernel edit does not select paigasus-kernel-py:build, so CI" >&2
    echo "  does not select the direct dependents of an affected task" >&2
    return 1
  fi
  printf 'PASS  %-18s -> the CI query selects the direct dependents\n' "ci-affected-query"
}

# Run one assert_case and fold its 3-way return code into SUITE_RC: 0 pass, 1 assertion
# failure (record a red suite), 2 infrastructure error (e.g. `moon query` died) -> abort the
# whole guard with exit 2 so a broken `moon` is never mistaken for a graph regression. Mirrors
# the infra-vs-assertion distinction in ci/release-parity/run.sh.
run_case() {
  local ec=0
  assert_case "$@" || ec=$?
  case "$ec" in
    0) ;;
    1) SUITE_RC=1 ;;
    *) echo "== affected-graph guard ABORTED: infrastructure error (rc=$ec) ==" >&2; exit 2 ;;
  esac
}

# Task-graph twin of run_case — same 3-way return-code folding.
run_task_case() {
  local ec=0
  assert_task_case "$@" || ec=$?
  case "$ec" in
    0) ;;
    1) SUITE_RC=1 ;;
    *) echo "== affected-graph guard ABORTED: infrastructure error (rc=$ec) ==" >&2; exit 2 ;;
  esac
}

# CI-traversal twin of run_task_case — same 3-way return-code folding.
run_task_case_ci() {
  local ec=0
  assert_task_case_ci "$@" || ec=$?
  case "$ec" in
    0) ;;
    1) SUITE_RC=1 ;;
    *) echo "== affected-graph guard ABORTED: infrastructure error (rc=$ec) ==" >&2; exit 2 ;;
  esac
}

# Generic Cargo<->Moon parity gate. rc 2 (infra) aborts, mirroring run_case.
assert_cargo_moon_parity() {
  local ec=0
  python3 "$HERE/cargo_moon_parity.py" || ec=$?
  case "$ec" in
    0) return 0 ;;
    1) return 1 ;;
    *) echo "== affected-graph guard ABORTED: parity gate infrastructure error (rc=$ec) ==" >&2; exit 2 ;;
  esac
}

# Affected-query twin of run_case — same 3-way return-code folding.
run_affected_query() {
  local ec=0
  assert_affected_query || ec=$?
  case "$ec" in
    0) ;;
    1) SUITE_RC=1 ;;
    *) echo "== affected-graph guard ABORTED: infrastructure error (rc=$ec) ==" >&2; exit 2 ;;
  esac
}

# SMA-541 — CI target-array coverage. rc 2 (infra) aborts, mirroring run_case.
assert_ci_targets() {
  local ec=0
  python3 "$HERE/ci_targets.py" || ec=$?
  case "$ec" in
    0) return 0 ;;
    1) return 1 ;;
    *) echo "== affected-graph guard ABORTED: ci-targets infrastructure error (rc=$ec) ==" >&2; exit 2 ;;
  esac
}

run_suite() {
  SUITE_RC=0
  # contracts proto edit -> proto packages in all three languages + the gateway rebuild + the
  # IAM service crate that consumes paigasus-proto-rs for its gRPC surface (SMA-442) + the
  # shared descriptor crate that consumes the generated ServiceInfo/Capability types (SMA-505)
  # + @paigasus/sdk, whose build/typecheck/test key on paigasus-proto's sources (SMA-508)
  # + @paigasus/discovery (SMA-509), whose build/typecheck/test key on paigasus-proto's sources
  # the same way, because it consumes the generated ServiceInfo/Capability types. That last edge
  # is what makes a generated-code change re-run each consumer's suite; `dependsOn` alone
  # schedules the upstream and never selects the downstream.
  # + @paigasus/app-shell (SMA-510), through dependsOn app-shell -> discovery -> proto-ts.
  # + iam-console-ts (SMA-511), which dependsOn paigasus-proto-ts and the three packages above.
  # + paigasus-console-core-ts (SMA-512): this is a PROJECT-level case (--downstream deep on
  # `moon query projects`), not one of the task-level cases the new package was expected to join.
  # It was found by --self-test failing after the task-level re-baseline below, not predicted in
  # advance: the new package's `dependsOn` list has four entries — paigasus-auth-ts,
  # paigasus-sdk-ts, paigasus-discovery-ts and paigasus-proto-ts — and the last one alone makes
  # it a downstream dependent in the project graph, the same way paigasus-sdk-ts and
  # paigasus-discovery-ts already were.
  # + gateway-console-ts (SMA-512 PR 3), the second console zone. Same PROJECT-level reason as
  # iam-console-ts above: its `dependsOn` names paigasus-proto-ts (alongside paigasus-sdk-ts,
  # paigasus-discovery-ts, paigasus-app-shell-ts and paigasus-console-core-ts), so the deep
  # downstream traversal reaches it from a contracts edit.
  # + agents-console-ts (SMA-799), the third console zone. Its `dependsOn` names the same packages.
  # + paigasus-iam-core-rs (SMA-753 P15): `tool_policy::proto` maps the history conditions to the
  # proto form, so iam-core now `dependsOn` paigasus-proto-rs.
  run_case "contracts->proto" "contracts/proto/paigasus/gateway/v1/health.proto" \
    "contracts,paigasus-proto-rs,paigasus-proto-py,paigasus-proto-ts,paigasus-gateway-core-rs,paigasus-iam-core-rs,paigasus-agent-host-rs,paigasus-egress-proxy-rs,paigasus-gateway-rs,paigasus-iam-rs,paigasus-service-info-rs,paigasus-sdk-ts,paigasus-discovery-ts,paigasus-app-shell-ts,iam-console-ts,paigasus-console-core-ts,gateway-console-ts,agents-console-ts"
  # derive-crate edit -> the derive crate + paigasus-proto and everything downstream of it
  # (SMA-438). One-directional w.r.t. contracts: the derive crate is strictly UPSTREAM of
  # paigasus-proto, so a proto edit must NOT reach it — enforced implicitly by the strict
  # equality of the contracts->proto case above, which lists no derive crate.
  # paigasus-service-info-rs is here via its paigasus-proto edge, wired in SMA-524.
  # SMA-635: gateway-console-ts is here too, at the PROJECT level. Its test-e2e inputs name every
  # path in the gateway's fileGroups.upstreams (including paigasus-proto-derive), because the
  # `playground` e2e project runs the real gateway binary, which those sources feed. MEASURED with
  # the no-flag `moon query tasks --affected` traversal (assert_task_case_ci's own): a throwaway
  # kernel edit selects exactly one gateway-console-ts task, test-e2e.
  # SMA-753: paigasus-iam-core-rs through its new paigasus-proto edge.
  run_case "proto-derive->proto" "rs/crates/libs/paigasus-proto-derive/src/lib.rs" \
    "paigasus-proto-derive-rs,paigasus-proto-rs,paigasus-gateway-core-rs,paigasus-iam-core-rs,paigasus-agent-host-rs,paigasus-egress-proxy-rs,paigasus-gateway-rs,paigasus-iam-rs,paigasus-service-info-rs,gateway-console-ts"
  # service-info edit -> the crate + the three services that serve the descriptor (the gateway, the IAM service and the agent host; SMA-524). Guards the
  # DOWNSTREAM direction, which no case covered before: paigasus-service-info was a graph LEAF, so an
  # edit to ServiceInfoDto — the wire body the three services return — retested nothing.
  # One-directional: paigasus-proto-rs is deliberately absent (a consumer edit must not rebuild the
  # contract crate), enforced implicitly by strict equality.
  # SMA-635: gateway-console-ts keys on the gateway's sources and upstreams (its playground project
  # runs the real binary), so it is a legitimate PROJECT-level dependent here too.
  run_case "service-info->services" "rs/crates/libs/paigasus-service-info/src/lib.rs" \
    "paigasus-service-info-rs,paigasus-agent-host-rs,paigasus-egress-proxy-rs,paigasus-iam-rs,paigasus-gateway-rs,gateway-console-ts"
  # paigasus-redis edit -> the lib + every service that opens Redis through it (SMA-726): IAM, and
  # the gateway's limit store (SMA-677), plus gateway-console-ts, whose playground project runs the
  # real gateway binary. One-directional: the lib has no in-tree dependency.
  # SMA-1175: + the agent host, whose tests link the gateway library (`gateway_route_feed_pg`), and
  # the egress proxy, whose tests link the agent host.
  run_case "redis->services" "rs/crates/libs/paigasus-redis/src/lib.rs" \
    "paigasus-redis-rs,paigasus-iam-rs,paigasus-gateway-rs,paigasus-agent-host-rs,paigasus-egress-proxy-rs,gateway-console-ts"
  # paigasus-gateway-core edit -> the lib + the gateway that drives it + the console e2e project
  # whose playground runs the real gateway binary (SMA-749). One-directional: the lib has no
  # in-tree dependency. Measured with /bin/bash on moon 2.5.3.
  # SMA-793 Task 13: + the agent host, whose decision recorder uses the agent record and the digest.
  # SMA-793 Task 18: + paigasus-iam-rs, whose NATS permission test uses `agent_subject`.
  run_case "gateway-core->services" "rs/crates/libs/paigasus-gateway-core/src/lib.rs" \
    "paigasus-gateway-core-rs,paigasus-agent-host-rs,paigasus-egress-proxy-rs,paigasus-gateway-rs,paigasus-iam-rs,gateway-console-ts"
  # paigasus-test-docker edit -> the dev-only Docker policy crate + the services whose suites use it
  # (SMA-726): IAM, the agent host's Postgres suites (SMA-786), and the gateway's Redis
  # suites (SMA-677 PR 2), plus gateway-console-ts, whose
  # playground project runs the real gateway binary (measured with /bin/bash, as for redis above).
  run_case "test-docker->services" "rs/crates/libs/paigasus-test-docker/src/lib.rs" \
    "paigasus-test-docker-rs,paigasus-agent-host-rs,paigasus-egress-proxy-rs,paigasus-iam-rs,paigasus-gateway-rs,gateway-console-ts"
  # kernel edit -> kernel + all three bindings (py/node/wasm) + gateway + both language wrappers (SMA-419/420/427)
  # + the IAM crates that consume the kernel's PRN/UUIDv7 (paigasus-iam-core-rs & the paigasus-iam-rs
  # service, SMA-441). paigasus-logging-rs is deliberately ABSENT — it has no kernel edge.
  # + paigasus-observability-rs, whose correlation layer mints UUIDv7 via the kernel (SMA-504).
  # Strict equality (default-deny): any OTHER project appearing (an unrelated *-py/*-ts package, a
  # contracts/py/ts root) fails the case automatically — no forbid enumeration needed.
  # SMA-635: gateway-console-ts keys on the gateway's sources and upstreams (its playground project
  # runs the real binary), so it is a legitimate PROJECT-level dependent here too. MEASURED with the
  # no-flag `moon query tasks --affected` traversal: a throwaway kernel edit selects exactly one
  # gateway-console-ts task, test-e2e (before SMA-536 added `typecheck` to the name filter).
  # SMA-752: paigasus-gateway-core depends on the kernel (feature tool-policy), so it is a dependent too.
  run_case "kernel->bindings" "rs/crates/libs/paigasus-kernel/src/lib.rs" \
    "paigasus-kernel-rs,paigasus-py-bindings-rs,paigasus-agent-host-rs,paigasus-egress-proxy-rs,paigasus-gateway-rs,paigasus-gateway-core-rs,paigasus-agent-host-core-rs,paigasus-kernel-py,paigasus-node-bindings-rs,paigasus-kernel-ts,paigasus-wasm-rs,paigasus-kernel-parity-rs,paigasus-iam-core-rs,paigasus-iam-rs,paigasus-observability-rs,gateway-console-ts"
  # py binding edit -> the binding + the py wrapper that depends on it (SMA-419). One-directional
  # w.r.t. the kernel: paigasus-kernel-rs is deliberately ABSENT (a binding edit must not rebuild
  # the kernel), now enforced implicitly by strict equality rather than a forbid-regex.
  run_case "binding-oneway"   "rs/crates/bindings/paigasus-py-bindings/src/lib.rs" \
    "paigasus-py-bindings-rs,paigasus-kernel-py"
  # node binding edit -> the node binding + the ts wrapper that depends on it (SMA-420). Likewise
  # one-directional: paigasus-kernel-rs deliberately absent.
  run_case "binding-oneway-node" "rs/crates/bindings/paigasus-node-bindings/src/lib.rs" \
    "paigasus-node-bindings-rs,paigasus-kernel-ts"
  # wasm binding edit -> the wasm binding + the ts wrapper that depends on it (SMA-427). Likewise
  # one-directional: paigasus-kernel-rs deliberately absent (a binding edit must not rebuild the kernel).
  run_case "binding-oneway-wasm" "rs/crates/bindings/paigasus-wasm/src/lib.rs" \
    "paigasus-wasm-rs,paigasus-kernel-ts"
  # The same edit while a napi lock file exists beside the crates. `napi build` (@napi-rs/cli 3.13)
  # writes `.napi-rs-filesystem-reconciliation.<hash>.swp` files directly into rs/crates/bindings/.
  # A Moon project glob that matches a FILE makes its parent directory a project, so without the
  # `!rs/crates/bindings/.*` glob in .moon/workspace.yml Moon reports a project `bindings` here.
  # *.swp is git-ignored, and the trap removes the file when the gate stops early.
  LOOSE_FILE="$REPO_ROOT/rs/crates/bindings/.napi-rs-filesystem-reconciliation.affected-smoke-$$.swp"
  trap 'rm -f "$LOOSE_FILE"' EXIT
  : >"$LOOSE_FILE"
  run_case "binding-napi-lock-file" "rs/crates/bindings/paigasus-wasm/src/lib.rs" \
    "paigasus-wasm-rs,paigasus-kernel-ts"
  rm -f "$LOOSE_FILE"
  # parity crate edit -> only the parity crate. One-directional w.r.t. the kernel: a parity edit
  # must NOT rebuild the kernel (paigasus-kernel-rs deliberately absent), now enforced implicitly by
  # strict equality. Confirms Moon treats the cross-project corpus `inputs` of the py/ts test tasks
  # as task-hash keys, NOT as project-affected edges (so py/ts do not appear here) — SMA-433.
  run_case "parity-oneway" "rs/crates/libs/paigasus-kernel-parity/src/lib.rs" \
    "paigasus-kernel-parity-rs"
  # A proto edit must SCHEDULE paigasus-service-info's build, test AND lint, not merely mark the
  # project affected. This is the behavioral half of SMA-524 (build/test) and SMA-526 (lint): the
  # parity gate asserts `^:build` is DECLARED, this asserts it takes EFFECT.
  # SMA-635: gateway-console-ts:test-e2e keys on the gateway's sources and upstreams (its playground project runs the real binary).
  # SMA-753: iam-core's build, test and lint key on paigasus-proto through its new edge.
  run_task_case "proto->svc-info-deep" "rs/crates/libs/paigasus-proto/src/lib.rs" \
    "paigasus-proto-rs:build,paigasus-proto-rs:test,paigasus-proto-rs:lint,paigasus-service-info-rs:build,paigasus-service-info-rs:test,paigasus-service-info-rs:lint,paigasus-iam-rs:build,paigasus-iam-rs:test,paigasus-iam-rs:lint,paigasus-agent-host-rs:build,paigasus-agent-host-rs:test,paigasus-agent-host-rs:lint,paigasus-egress-proxy-rs:build,paigasus-egress-proxy-rs:test,paigasus-egress-proxy-rs:lint,paigasus-gateway-core-rs:build,paigasus-gateway-core-rs:test,paigasus-gateway-core-rs:lint,paigasus-iam-core-rs:build,paigasus-iam-core-rs:test,paigasus-iam-core-rs:lint,paigasus-gateway-rs:build,paigasus-gateway-rs:test,paigasus-gateway-rs:lint,gateway-console-ts:test-e2e"
  # CI-traversal twin of proto->svc-info-deep: a proto edit must SELECT the consumers under the
  # traversal moon ci uses, not merely cascade in the task graph. Expected to equal the deep set:
  # every consumer reaches paigasus-proto through @group(upstreams) now.
  # SMA-635: gateway-console-ts:test-e2e keys on the gateway's sources and upstreams (its playground project runs the real binary).
  run_task_case_ci "proto->svc-info-ci" "rs/crates/libs/paigasus-proto/src/lib.rs" \
    "paigasus-proto-rs:build,paigasus-proto-rs:test,paigasus-proto-rs:lint,paigasus-service-info-rs:build,paigasus-service-info-rs:test,paigasus-service-info-rs:lint,paigasus-iam-rs:build,paigasus-iam-rs:test,paigasus-iam-rs:lint,paigasus-agent-host-rs:build,paigasus-agent-host-rs:test,paigasus-agent-host-rs:lint,paigasus-egress-proxy-rs:build,paigasus-egress-proxy-rs:test,paigasus-egress-proxy-rs:lint,paigasus-gateway-core-rs:build,paigasus-gateway-core-rs:test,paigasus-gateway-core-rs:lint,paigasus-iam-core-rs:build,paigasus-iam-core-rs:test,paigasus-iam-core-rs:lint,paigasus-gateway-rs:build,paigasus-gateway-rs:test,paigasus-gateway-rs:lint,gateway-console-ts:test-e2e"
  # A workspace-level change must schedule EVERY crate's lint and test, AND the three tasks that
  # compile the FFI cdylibs. `rs/` has no Moon project, so these files belong to `repo`; affectedness reaches
  # both sets through task INPUTS, not through `dependsOn` — which is why no project case above
  # changes. Before SMA-534 a Cargo.lock-only touch (i.e. every Dependabot Cargo PR) scheduled no
  # crate task at all, so a dependency bump that tripped `-D warnings` merged green and redded main
  # later.
  #
  # The three build/test rows are SMA-546. `cargo clippy` emits metadata and never LINKS, and runs
  # on the host target only — so the thirteen lints cannot cover the three `crate-type = ["cdylib"]`
  # bindings, for which linking IS the failure mode, nor wasm32-unknown-unknown, which they never
  # compile. paigasus-kernel-ts:{build,test} and paigasus-kernel-py:test are the tasks that do.
  #
  # The case name still says `all-lint`. It is now a slight misnomer, kept deliberately: it is
  # referenced by CLAUDE.md and ci/affected-graph/README.md, and renaming it would break those
  # greps for no functional gain.
  #
  # SAFETY OF THE NAME FILTER: `assert_task_case` matches the task NAMES build/test/lint across
  # every project, so a same-named task elsewhere would enter this set. One premise makes that safe
  # and it must be stated narrowly: `repo` declares no task named build/test/lint (verify:
  # `moon query tasks`). The py/ts side is no longer a premise but an ASSERTION — the three py/ts
  # tasks that key on `rs/Cargo.lock` are listed below, so a fourth one appearing shows up here as an
  # `unexpected` row rather than passing silently. Add it if intended; do not widen the filter.
  # The rs `:test` rows (2026-12-23) come from the inherited `test` inputs in .moon/tasks/rust.yml.
  # Before, a Dependabot Cargo PR ran only `paigasus-tls-rs:test` (SMA-912 G5) and
  # `paigasus-agent-host-rs:sandbox-e2e` of the Rust suites.
  # `paigasus-policy-compiler-rs` is absent: it is another cargo workspace with its own lock.
  #
  # The py CONFIGURATION ROOT's tasks (py:test/lint/fmt/typecheck) are deliberately absent. They do
  # not key on these files: `run py` alone serves a CACHED wheel and cannot observe a Rust change
  # (measured for SMA-546 — a kernel edit that made `--reinstall-package` fail 67 tests left plain
  # `run py pytest` reporting 124 passed), so giving them these inputs would buy cost with no
  # coverage.
  # SMA-635: gateway-console-ts:test-e2e keys on the gateway's sources and upstreams (its playground project runs the real binary).
  run_task_case "lockfile->all-lint" "rs/Cargo.lock" \
    "paigasus-agent-host-core-rs:lint,paigasus-agent-host-core-rs:test,paigasus-agent-host-rs:lint,paigasus-agent-host-rs:test,paigasus-cloudevents-rs:lint,paigasus-cloudevents-rs:test,paigasus-egress-core-rs:lint,paigasus-egress-core-rs:test,paigasus-egress-proxy-rs:lint,paigasus-egress-proxy-rs:test,paigasus-gateway-core-rs:lint,paigasus-gateway-core-rs:test,paigasus-gateway-rs:lint,paigasus-gateway-rs:test,paigasus-iam-core-rs:lint,paigasus-iam-core-rs:test,paigasus-iam-rs:lint,paigasus-iam-rs:test,paigasus-kernel-parity-rs:lint,paigasus-kernel-parity-rs:test,paigasus-kernel-py:test,paigasus-kernel-rs:lint,paigasus-kernel-rs:test,paigasus-kernel-ts:build,paigasus-kernel-ts:test,paigasus-logging-rs:lint,paigasus-logging-rs:test,paigasus-model-seal-rs:lint,paigasus-model-seal-rs:test,paigasus-nats-creds-rs:lint,paigasus-nats-creds-rs:test,paigasus-net-guard-rs:lint,paigasus-net-guard-rs:test,paigasus-node-bindings-rs:lint,paigasus-node-bindings-rs:test,paigasus-observability-rs:lint,paigasus-observability-rs:test,paigasus-proto-derive-rs:lint,paigasus-proto-derive-rs:test,paigasus-proto-rs:lint,paigasus-proto-rs:test,paigasus-py-bindings-rs:lint,paigasus-py-bindings-rs:test,paigasus-redis-rs:lint,paigasus-redis-rs:test,paigasus-service-info-rs:lint,paigasus-service-info-rs:test,paigasus-telemetry-rs:lint,paigasus-telemetry-rs:test,paigasus-test-docker-rs:lint,paigasus-test-docker-rs:test,paigasus-tls-rs:lint,paigasus-tls-rs:test,paigasus-wasm-rs:lint,paigasus-wasm-rs:test,gateway-console-ts:test-e2e"
  # CI-traversal twin of lockfile->all-lint. A Cargo.lock touch reaches every crate through the
  # workspace inputs of `lint` (SMA-534) and `test`, and the three FFI tasks through theirs (SMA-546) — through INPUTS,
  # not dependsOn — so this set is expected to equal the deep one.
  # SMA-635: gateway-console-ts:test-e2e keys on the gateway's sources and upstreams (its playground project runs the real binary).
  run_task_case_ci "lockfile->all-lint-ci" "rs/Cargo.lock" \
    "paigasus-agent-host-core-rs:lint,paigasus-agent-host-core-rs:test,paigasus-agent-host-rs:lint,paigasus-agent-host-rs:test,paigasus-cloudevents-rs:lint,paigasus-cloudevents-rs:test,paigasus-egress-core-rs:lint,paigasus-egress-core-rs:test,paigasus-egress-proxy-rs:lint,paigasus-egress-proxy-rs:test,paigasus-gateway-core-rs:lint,paigasus-gateway-core-rs:test,paigasus-gateway-rs:lint,paigasus-gateway-rs:test,paigasus-iam-core-rs:lint,paigasus-iam-core-rs:test,paigasus-iam-rs:lint,paigasus-iam-rs:test,paigasus-kernel-parity-rs:lint,paigasus-kernel-parity-rs:test,paigasus-kernel-py:test,paigasus-kernel-rs:lint,paigasus-kernel-rs:test,paigasus-kernel-ts:build,paigasus-kernel-ts:test,paigasus-logging-rs:lint,paigasus-logging-rs:test,paigasus-model-seal-rs:lint,paigasus-model-seal-rs:test,paigasus-nats-creds-rs:lint,paigasus-nats-creds-rs:test,paigasus-net-guard-rs:lint,paigasus-net-guard-rs:test,paigasus-node-bindings-rs:lint,paigasus-node-bindings-rs:test,paigasus-observability-rs:lint,paigasus-observability-rs:test,paigasus-proto-derive-rs:lint,paigasus-proto-derive-rs:test,paigasus-proto-rs:lint,paigasus-proto-rs:test,paigasus-py-bindings-rs:lint,paigasus-py-bindings-rs:test,paigasus-redis-rs:lint,paigasus-redis-rs:test,paigasus-service-info-rs:lint,paigasus-service-info-rs:test,paigasus-telemetry-rs:lint,paigasus-telemetry-rs:test,paigasus-test-docker-rs:lint,paigasus-test-docker-rs:test,paigasus-tls-rs:lint,paigasus-tls-rs:test,paigasus-wasm-rs:lint,paigasus-wasm-rs:test,gateway-console-ts:test-e2e"
  # SMA-528 — a kernel SOURCE edit must select every consumer's build/test/lint under the traversal
  # `moon ci` uses. This is the case the issue exists for: before SMA-528 a kernel behavioural
  # change ran the kernel's own tests and NOT ONE consumer's, including paigasus-kernel-parity-rs,
  # the ADR-0005 cross-binding harness that exists precisely to catch kernel drift.
  # kernel-ts:{build,test} and kernel-py:test are the FFI tasks; they key on the kernel's sources by
  # hand (SMA-420/546) rather than through @group(upstreams), which is Rust-only.
  # SMA-635: gateway-console-ts:test-e2e keys on the gateway's sources and upstreams (its playground project runs the real binary).
  run_task_case_ci "kernel->consumer-tasks" "rs/crates/libs/paigasus-kernel/src/lib.rs" \
    "paigasus-agent-host-core-rs:build,paigasus-agent-host-core-rs:test,paigasus-agent-host-core-rs:lint,paigasus-agent-host-rs:build,paigasus-agent-host-rs:test,paigasus-agent-host-rs:lint,paigasus-egress-proxy-rs:build,paigasus-egress-proxy-rs:test,paigasus-egress-proxy-rs:lint,paigasus-gateway-core-rs:build,paigasus-gateway-core-rs:test,paigasus-gateway-core-rs:lint,paigasus-gateway-rs:build,paigasus-gateway-rs:test,paigasus-gateway-rs:lint,paigasus-iam-core-rs:build,paigasus-iam-core-rs:test,paigasus-iam-core-rs:lint,paigasus-iam-rs:build,paigasus-iam-rs:test,paigasus-iam-rs:lint,paigasus-kernel-parity-rs:build,paigasus-kernel-parity-rs:test,paigasus-kernel-parity-rs:lint,paigasus-node-bindings-rs:build,paigasus-node-bindings-rs:test,paigasus-node-bindings-rs:lint,paigasus-observability-rs:build,paigasus-observability-rs:test,paigasus-observability-rs:lint,paigasus-py-bindings-rs:build,paigasus-py-bindings-rs:test,paigasus-py-bindings-rs:lint,paigasus-wasm-rs:build,paigasus-wasm-rs:test,paigasus-wasm-rs:lint,paigasus-kernel-rs:build,paigasus-kernel-rs:test,paigasus-kernel-rs:lint,paigasus-kernel-ts:build,paigasus-kernel-ts:test,paigasus-kernel-py:test,gateway-console-ts:test-e2e"
  # SMA-749 (spec § 7) — a paigasus-gateway-core SOURCE edit must select the lib's own and the
  # gateway's build/test/lint, and gateway-console-ts:test-e2e, whose playground runs the real
  # gateway binary and so mirrors the gateway's upstreams in its inputs (Task 15). Measured with
  # /bin/bash on moon 2.5.3: exactly these seven tasks. SMA-793 Task 13: + the agent host's
  # build/test/lint (its decision recorder uses gateway-core), so ten. SMA-793 Task 18: + paigasus-iam-rs
  # build/test/lint (its NATS permission test uses `agent_subject`), so thirteen.
  run_task_case_ci "gateway-core->consumer-tasks" "rs/crates/libs/paigasus-gateway-core/src/lib.rs" \
    "paigasus-agent-host-rs:build,paigasus-agent-host-rs:test,paigasus-agent-host-rs:lint,paigasus-egress-proxy-rs:build,paigasus-egress-proxy-rs:test,paigasus-egress-proxy-rs:lint,paigasus-gateway-core-rs:build,paigasus-gateway-core-rs:test,paigasus-gateway-core-rs:lint,paigasus-gateway-rs:build,paigasus-gateway-rs:test,paigasus-gateway-rs:lint,paigasus-iam-rs:build,paigasus-iam-rs:test,paigasus-iam-rs:lint,gateway-console-ts:test-e2e"
  # SMA-503 — a @paigasus/ui SOURCE edit must select the console's build and test.
  # `iam-console-ts:test` runs the Tailwind @source guard against the build's output, and
  # the ONLY thing making that proof real is `/ts/packages/paigasus-ui/src/**/*` sitting in
  # both tasks' `inputs`. Remove it and the guard reads a cached .next produced before the
  # change — a green that means nothing. Nothing else in the repo notices, so this case is the
  # control. Strict equality: re-baseline deliberately when the set legitimately changes.
  # SMA-536: `typecheck` is in the name filter now, so this case also asserts the `typecheck` of
  # every task that carries this input (the package's own, app-shell's and each console's).
  # SMA-510: paigasus-app-shell-ts:{build,test,test-e2e} join this set — app-shell's inputs name
  # this package's sources.
  # SMA-511: iam-console-ts:{build,test,test-e2e} join this set — the app's inputs name this
  # package's sources.
  # SMA-512 PR 3: gateway-console-ts:{build,test,test-e2e} join this set — the second zone's
  # build, test and test-e2e each list '/ts/packages/paigasus-ui/src/**/*' in their own `inputs`,
  # and its own Tailwind guard invocation needs that edge for the same reason iam-console's does.
  run_task_case_ci "ui->console" "ts/packages/paigasus-ui/src/styles/tokens.css" \
    "paigasus-app-shell-ts:build,paigasus-app-shell-ts:test,paigasus-app-shell-ts:test-e2e,iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,paigasus-ui-ts:build,paigasus-ui-ts:test,ts:lint,gateway-console-ts:typecheck,iam-console-ts:typecheck,paigasus-app-shell-ts:typecheck,paigasus-ui-ts:typecheck,agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,agents-console-ts:typecheck"
  # SMA-503 fix round 2, item 4 — the SECOND anchor, and it is not redundant. The case above
  # anchors only on src/styles/tokens.css, so narrowing any console task's
  # `/ts/packages/paigasus-ui/src/**/*` input to `/ts/packages/paigasus-ui/src/styles/**/*`
  # leaves it green while an edit to a COMPONENT stops selecting the console — and
  # src/components/table.tsx is where sentinel A lives, so that is precisely the file the
  # tailwind-source guard's assertion 1 depends on being able to invalidate the build.
  # Two anchors on opposite sides of the glob are what make the strict-equality set a real
  # proof of the glob's WIDTH rather than of one path inside it.
  # The expected set is DERIVED, with the same no-flag `moon query tasks --affected` traversal
  # `_assert_task_case_impl` uses, not copied from the case above.
  # SMA-1138: this set also has paigasus-next-config-ts:test, because that test reads table.tsx.
  # SMA-510: paigasus-app-shell-ts:{build,test,test-e2e} join this set — app-shell's inputs name
  # this package's sources.
  # SMA-511: iam-console-ts:{build,test,test-e2e} join this set — the app's inputs name this
  # package's sources.
  # SMA-512 PR 3: gateway-console-ts:{build,test,test-e2e} join this set, for the same reason as
  # the case above — the same '/ts/packages/paigasus-ui/src/**/*' glob on all three tasks. This is
  # the COMPONENT-side anchor of the pair, so it is what proves that glob is not narrowable to
  # src/styles/ for the new zone either.
  run_task_case_ci "ui-components->console" "ts/packages/paigasus-ui/src/components/table.tsx" \
    "paigasus-app-shell-ts:build,paigasus-app-shell-ts:test,paigasus-app-shell-ts:test-e2e,iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,paigasus-ui-ts:build,paigasus-ui-ts:test,ts:lint,gateway-console-ts:typecheck,iam-console-ts:typecheck,paigasus-app-shell-ts:typecheck,paigasus-ui-ts:typecheck,agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,agents-console-ts:typecheck,paigasus-next-config-ts:test"
  # SMA-506 — a @paigasus/auth SOURCE edit must select its own build/test AND the new
  # Docker-backed `test-e2e` task (`^:build`-free — the filter widening above admits it) — plus
  # `ts:lint`. Nothing asserted this task was reachable from an edit to the package before this
  # case; without it a typo'd input glob in the package's moon.yml would serve a cached PASS on
  # every PR touching `src/`. The expected set is DERIVED with the same no-flag
  # `moon query tasks --affected` traversal `_assert_task_case_impl` uses, not typed by hand:
  #   printf '%s\n' ts/packages/paigasus-auth/src/config.ts | moon query tasks --affected | ...
  # SMA-510: paigasus-app-shell-ts:{build,test,test-e2e} join this set — app-shell's inputs name
  # this package's sources.
  # SMA-511: iam-console-ts:{build,test,test-e2e} join this set — the app's inputs name this
  # package's sources.
  # SMA-512: paigasus-console-core-ts:{build,test} join this set — the new package's `build` and
  # `test` inputs both name `/ts/packages/paigasus-auth/src/**/*` (no test-e2e task exists there).
  # SMA-512 PR 3: gateway-console-ts:{build,test,test-e2e} join this set — the second zone runs the
  # same session and login flow, so its build, test and test-e2e each list
  # '/ts/packages/paigasus-auth/src/**/*' in their own `inputs`.
  run_task_case_ci "auth->auth-tasks" "ts/packages/paigasus-auth/src/config.ts" \
    "paigasus-app-shell-ts:build,paigasus-app-shell-ts:test,paigasus-app-shell-ts:test-e2e,paigasus-auth-ts:build,paigasus-auth-ts:test,paigasus-auth-ts:test-e2e,iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,paigasus-console-core-ts:build,paigasus-console-core-ts:test,ts:lint,gateway-console-ts:typecheck,iam-console-ts:typecheck,paigasus-app-shell-ts:typecheck,paigasus-auth-ts:typecheck,paigasus-console-core-ts:typecheck,paigasus-console-core-ts:test-e2e,agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,agents-console-ts:typecheck"
  # SMA-508 — a @paigasus/proto SOURCE edit must select the SDK's build and test.
  # This is the ONLY control on ts/packages/paigasus-sdk/moon.yml's `inputs` list. Remove that
  # list and the SDK's suite stops running on the PR that changes the generated code it consumes,
  # which is exactly the PR that can break it — and nothing else in the repo notices, because
  # `repo:input-liveness` scans `repo:*` tasks only and proves DECLARED inputs are live, never
  # that NEEDED ones are declared. MEASURED before the input existed (spec § 11.1, M11): the same
  # edit selected no paigasus-sdk-ts task at all.
  # Anchored on the generated error_pb.ts deliberately: SMA-625's error-mapping table test keys on
  # that file's descriptor, so this is the path whose selection that issue's AC depends on.
  # SMA-509: paigasus-discovery-ts joins this set for the same reason as paigasus-sdk-ts — its
  # build/typecheck/test key on `/ts/packages/paigasus-proto/src/**/*` too.
  # Strict equality: re-baseline deliberately when the set legitimately changes.
  # SMA-511: iam-console-ts:{build,test,test-e2e} join this set — the app's inputs name this
  # package's sources.
  # SMA-512: paigasus-console-core-ts:{build,test} join this set — the new package's `build` and
  # `test` inputs both name `/ts/packages/paigasus-proto/src/**/*`.
  # SMA-512 PR 3: gateway-console-ts:{build,test,test-e2e} join this set — the second zone compiles
  # the generated protobuf-es code directly, so its build, test and test-e2e each list
  # '/ts/packages/paigasus-proto/src/**/*' in their own `inputs`.
  run_task_case_ci "proto->sdk" "ts/packages/paigasus-proto/src/generated/paigasus/common/v1/error_pb.ts" \
    "paigasus-proto-ts:build,paigasus-proto-ts:test,paigasus-sdk-ts:build,paigasus-sdk-ts:test,ts:lint,paigasus-discovery-ts:build,paigasus-discovery-ts:test,iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,paigasus-console-core-ts:build,paigasus-console-core-ts:test,gateway-console-ts:typecheck,iam-console-ts:typecheck,paigasus-app-shell-ts:build,paigasus-app-shell-ts:typecheck,paigasus-console-core-ts:typecheck,paigasus-discovery-ts:typecheck,paigasus-proto-ts:typecheck,paigasus-sdk-ts:typecheck,paigasus-app-shell-ts:test,paigasus-console-core-ts:test-e2e,paigasus-discovery-ts:test-e2e,agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,agents-console-ts:typecheck"
  # SMA-508 final review fix — the SECOND anchor, and it is not redundant. MEASURED: narrowing all
  # three of paigasus-sdk-ts's `inputs` globs from `/ts/packages/paigasus-proto/src/**/*` to
  # `/ts/packages/paigasus-proto/src/generated/paigasus/common/**/*` still yields `PASS proto->sdk`
  # at rc 0 — yet that narrowed glob cannot match src/generated/paigasus/iam/v1/iam_pb.ts, the only
  # proto path src/iam.ts actually imports today. The case above alone would stay green while the
  # SDK stopped being selected by a regeneration of the file it depends on.
  # This repo's own precedent for a two-anchor pair is the `ui->console` /
  # `ui-components->console` pair above: "a single anchor leaves the input narrowable to the other
  # subtree while the case stays green." The two anchors here sit on opposite sides of the
  # `/ts/packages/paigasus-proto/src/**/*` glob — one under generated/paigasus/common, one under
  # generated/paigasus/iam — so together they prove the glob's WIDTH rather than one path inside
  # it. Keep the error_pb.ts case above too: SMA-625 keys on that path.
  # The expected set is DERIVED with the same no-flag `moon query tasks --affected` traversal
  # `_assert_task_case_impl` uses (see task-5-measurement-commands.md § B), not copied from the
  # case above; it happens to match, because both files sit inside the same declared input glob.
  # SMA-509: paigasus-discovery-ts joins this set too, for the same reason as the proto->sdk case
  # above — its build/typecheck/test also key on `/ts/packages/paigasus-proto/src/**/*`.
  # Strict equality: re-baseline deliberately when the set legitimately changes.
  # SMA-511: iam-console-ts:{build,test,test-e2e} join this set — the app's inputs name this
  # package's sources.
  # SMA-512: paigasus-console-core-ts:{build,test} join this set — the new package's `build` and
  # `test` inputs both name `/ts/packages/paigasus-proto/src/**/*`.
  # SMA-512 PR 3: gateway-console-ts:{build,test,test-e2e} join this set, on the same
  # '/ts/packages/paigasus-proto/src/**/*' glob as the case above. This is the generated/paigasus/iam
  # side of the two-anchor pair, so it is what proves that glob is not narrowable to
  # generated/paigasus/common for the new zone either.
  run_task_case_ci "proto-iam->sdk" "ts/packages/paigasus-proto/src/generated/paigasus/iam/v1/iam_pb.ts" \
    "paigasus-proto-ts:build,paigasus-proto-ts:test,paigasus-sdk-ts:build,paigasus-sdk-ts:test,ts:lint,paigasus-discovery-ts:build,paigasus-discovery-ts:test,iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,paigasus-console-core-ts:build,paigasus-console-core-ts:test,gateway-console-ts:typecheck,iam-console-ts:typecheck,paigasus-app-shell-ts:build,paigasus-app-shell-ts:typecheck,paigasus-console-core-ts:typecheck,paigasus-discovery-ts:typecheck,paigasus-proto-ts:typecheck,paigasus-sdk-ts:typecheck,paigasus-app-shell-ts:test,paigasus-console-core-ts:test-e2e,paigasus-discovery-ts:test-e2e,agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,agents-console-ts:typecheck"
  # SMA-509 — a @paigasus/discovery SOURCE edit must select its own build/test AND the
  # Docker-backed `test-e2e` task, plus `ts:lint`. Nothing else asserts this package's tasks are
  # reachable from an edit to it: `repo:input-liveness` scans `repo:*` tasks only and proves
  # DECLARED inputs are live, never that NEEDED ones are declared.
  # The expected set is DERIVED with the same no-flag `moon query tasks --affected` traversal
  # `_assert_task_case_impl` uses, not typed by hand.
  # SMA-510: paigasus-app-shell-ts:{build,test,test-e2e} join this set — app-shell's inputs name
  # this package's sources.
  # SMA-511: iam-console-ts:{build,test,test-e2e} join this set — the app's inputs name this
  # package's sources.
  # SMA-512: paigasus-console-core-ts:{build,test} join this set — the new package's `build` and
  # `test` inputs both name `/ts/packages/paigasus-discovery/src/**/*`.
  # SMA-512 PR 3: gateway-console-ts:{build,test,test-e2e} join this set — the second zone resolves
  # its upstream through the same discovery client, so its build, test and test-e2e each list
  # '/ts/packages/paigasus-discovery/src/**/*' in their own `inputs`.
  # SMA-648: paigasus-console-core-ts:test-e2e joins this set — the new Docker tier's inputs name
  # '/ts/packages/paigasus-discovery/src/**/*', because that package owns the preconditions the
  # tier's Redis client must meet. MEASURED with the no-flag `moon query tasks --affected`.
  run_task_case_ci "discovery->discovery-tasks" "ts/packages/paigasus-discovery/src/core/state.ts" \
    "paigasus-app-shell-ts:build,paigasus-app-shell-ts:test,paigasus-app-shell-ts:test-e2e,paigasus-discovery-ts:build,paigasus-discovery-ts:test,paigasus-discovery-ts:test-e2e,iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,paigasus-console-core-ts:build,paigasus-console-core-ts:test,paigasus-console-core-ts:test-e2e,ts:lint,gateway-console-ts:typecheck,iam-console-ts:typecheck,paigasus-app-shell-ts:typecheck,paigasus-console-core-ts:typecheck,paigasus-discovery-ts:typecheck,agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,agents-console-ts:typecheck"
  # The SECOND anchor, and it is not redundant. The case above anchors only on src/core/, so
  # narrowing the inherited `sources` file group to `src/core/**/*` would leave it green while an
  # edit to an ADAPTER stopped selecting anything — and the adapters are where the Redis lock
  # primitives live, which is exactly what the test-e2e task exists to exercise. Two anchors on
  # opposite sides of the glob prove its WIDTH rather than one path inside it. This repo's
  # precedent is the `ui->console` / `ui-components->console` pair.
  # SMA-510: paigasus-app-shell-ts:{build,test,test-e2e} join this set — app-shell's inputs name
  # this package's sources.
  # SMA-511: iam-console-ts:{build,test,test-e2e} join this set — the app's inputs name this
  # package's sources.
  # SMA-512: paigasus-console-core-ts:{build,test} join this set — the new package's `build` and
  # `test` inputs both name `/ts/packages/paigasus-discovery/src/**/*`.
  # SMA-512 PR 3: gateway-console-ts:{build,test,test-e2e} join this set, on the same
  # '/ts/packages/paigasus-discovery/src/**/*' glob as the case above. This is the adapters side of
  # the two-anchor pair, so it is what proves that glob is not narrowable to src/core/ for the new
  # zone either.
  # SMA-648: paigasus-console-core-ts:test-e2e joins this set — the new Docker tier's inputs name
  # '/ts/packages/paigasus-discovery/src/**/*', because that package owns the preconditions the
  # tier's Redis client must meet. MEASURED with the no-flag `moon query tasks --affected`.
  run_task_case_ci "discovery-adapters->discovery-tasks" "ts/packages/paigasus-discovery/src/adapters/memory-cache.ts" \
    "paigasus-app-shell-ts:build,paigasus-app-shell-ts:test,paigasus-app-shell-ts:test-e2e,paigasus-discovery-ts:build,paigasus-discovery-ts:test,paigasus-discovery-ts:test-e2e,iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,paigasus-console-core-ts:build,paigasus-console-core-ts:test,paigasus-console-core-ts:test-e2e,ts:lint,gateway-console-ts:typecheck,iam-console-ts:typecheck,paigasus-app-shell-ts:typecheck,paigasus-console-core-ts:typecheck,paigasus-discovery-ts:typecheck,agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,agents-console-ts:typecheck"
  # SMA-510 — a @paigasus/app-shell SOURCE edit must select its own build/test AND the browser-tier
  # `test-e2e` task, plus `ts:lint`. Nothing else asserts that this package's tasks are reachable
  # from an edit to it: `repo:input-liveness` scans `repo:*` tasks only, and it proves that
  # DECLARED inputs are live, never that NEEDED ones are declared.
  # The expected set is MEASURED with the no-flag `moon query tasks --affected` traversal that
  # `_assert_task_case_impl` uses, not typed by hand.
  # SMA-511: iam-console-ts:{build,test,test-e2e} join this set — the app's inputs name this
  # package's sources.
  # SMA-512 PR 3: gateway-console-ts:{build,test,test-e2e} join this set — the second zone renders
  # the same shell and cross-zone switcher, so its build, test and test-e2e each list
  # '/ts/packages/paigasus-app-shell/src/**/*' in their own `inputs`.
  run_task_case_ci "app-shell->app-shell-tasks" "ts/packages/paigasus-app-shell/src/zone/resolve.ts" \
    "paigasus-app-shell-ts:build,paigasus-app-shell-ts:test,paigasus-app-shell-ts:test-e2e,iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,ts:lint,gateway-console-ts:typecheck,iam-console-ts:typecheck,paigasus-app-shell-ts:typecheck,agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,agents-console-ts:typecheck"
  # The SECOND anchor, and it is not redundant: the case above anchors in src/zone/. Narrowing the
  # inherited `sources` group to `src/zone/**/*` would leave it green while an edit to a shell
  # component (where the Radix menus live) selected nothing. Two anchors on opposite sides of the
  # glob prove its WIDTH. Precedent: the `ui->console` / `ui-components->console` pair.
  # SMA-511: iam-console-ts:{build,test,test-e2e} join this set — the app's inputs name this
  # package's sources.
  # SMA-512 PR 3: gateway-console-ts:{build,test,test-e2e} join this set, on the same
  # '/ts/packages/paigasus-app-shell/src/**/*' glob as the case above. This is the src/shell/ side
  # of the two-anchor pair, so it is what proves that glob is not narrowable to src/zone/ for the
  # new zone either — and switcher.tsx is the cross-zone control the second zone exists to exercise.
  run_task_case_ci "app-shell-shell->app-shell-tasks" "ts/packages/paigasus-app-shell/src/shell/switcher.tsx" \
    "paigasus-app-shell-ts:build,paigasus-app-shell-ts:test,paigasus-app-shell-ts:test-e2e,iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,ts:lint,gateway-console-ts:typecheck,iam-console-ts:typecheck,paigasus-app-shell-ts:typecheck,agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,agents-console-ts:typecheck"
  # SMA-511 — a @paigasus/sdk SOURCE edit must select the iam-console's build, test and test-e2e,
  # plus the SDK's own build/test and ts:lint. This is the ONLY control on the three
  # '/ts/packages/paigasus-sdk/src/**/*' entries in ts/apps/iam-console/moon.yml: without them, an
  # SDK change serves a cached .next and a cached e2e verdict. Two anchors on opposite sides of the
  # glob (src/ root and src/errors/) prove its WIDTH, the precedent being the ui->console pair. The
  # expected set is DERIVED with the no-flag `moon query tasks --affected` traversal.
  # SMA-512: paigasus-console-core-ts:{build,test} join both sets — the new package's `build` and
  # `test` inputs both name `/ts/packages/paigasus-sdk/src/**/*`.
  # SMA-512 PR 3: gateway-console-ts:{build,test,test-e2e} join BOTH sets — the second zone talks to
  # IAM through the same SDK, so its build, test and test-e2e each list
  # '/ts/packages/paigasus-sdk/src/**/*' in their own `inputs`. Both anchors gain it, which is the
  # point of the pair: the glob must stay un-narrowable from src/ root AND from src/errors/.
  #
  # NAME MISMATCH, deliberate and not a defect: these two cases are still called `->iam-console`
  # though they now assert a second app as well. They are NOT renamed here because a renamed case
  # is invisible in a diff that also re-baselines it — the rename and the set change would have to
  # be read as one edit, and neither would be reviewable. Rename them in a later, set-preserving
  # commit if it is worth the churn.
  run_task_case_ci "sdk->iam-console" "ts/packages/paigasus-sdk/src/iam.ts" \
    "paigasus-sdk-ts:build,paigasus-sdk-ts:test,iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,paigasus-console-core-ts:build,paigasus-console-core-ts:test,ts:lint,gateway-console-ts:typecheck,iam-console-ts:typecheck,paigasus-console-core-ts:typecheck,paigasus-sdk-ts:typecheck,paigasus-console-core-ts:test-e2e,agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,agents-console-ts:typecheck"
  run_task_case_ci "sdk-errors->iam-console" "ts/packages/paigasus-sdk/src/errors/map-error.ts" \
    "paigasus-sdk-ts:build,paigasus-sdk-ts:test,iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,paigasus-console-core-ts:build,paigasus-console-core-ts:test,ts:lint,gateway-console-ts:typecheck,iam-console-ts:typecheck,paigasus-console-core-ts:typecheck,paigasus-sdk-ts:typecheck,paigasus-console-core-ts:test-e2e,agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,agents-console-ts:typecheck"
  # SMA-575 — an sdk TEST-file edit must select the sdk's own `build` (tsc over tests/, which holds
  # the expectTypeOf proof of AC 1) and `test`, plus `ts:lint`, and nothing downstream: a test file
  # is not a source of any consumer.
  #
  # CORRECTED, final review, and again by SMA-536: `typecheck` joined the name filter, so this case
  # now controls the `tests/**/*` line of BOTH the `build` and the `typecheck` task in
  # ts/packages/paigasus-sdk/moon.yml. Both tasks' `vitest.config.ts` line still has NO
  # affected-graph control: nothing here proves an edit to that line is load-bearing.
  run_task_case_ci "sdk-tests->sdk" "ts/packages/paigasus-sdk/tests/iam-factory.test.ts" \
    "paigasus-sdk-ts:build,paigasus-sdk-ts:test,ts:lint,paigasus-sdk-ts:typecheck"
  # SMA-511 — the file that holds the THIRD Tailwind sentinel (--paigasus-app-shell-source-probe,
  # spec § 7.6). ci/tailwind-source/run.mjs asserts it against the iam-console build, so an edit to
  # this file MUST rebuild the app. If the app's app-shell input narrowed away from this file, the
  # guard would read a cached .next and pass against stale CSS; this case is the control.
  # SMA-512 PR 3: gateway-console-ts:{build,test,test-e2e} join this set, and here that matters more
  # than elsewhere. This file holds the third Tailwind sentinel, and ci/tailwind-source/run.mjs is
  # now invoked once per app — so the new zone's own guard run asserts that sentinel against the new
  # zone's own .next. Without this edge that guard would read a cached build and pass against stale
  # CSS, which is exactly the staleness the iam-console half of this case already exists to prevent.
  run_task_case_ci "app-shell->console" "ts/packages/paigasus-app-shell/src/shell/app-shell.tsx" \
    "paigasus-app-shell-ts:build,paigasus-app-shell-ts:test,paigasus-app-shell-ts:test-e2e,iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,ts:lint,gateway-console-ts:typecheck,iam-console-ts:typecheck,paigasus-app-shell-ts:typecheck,agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,agents-console-ts:typecheck"
  # SMA-511 — the app's OWN code outside app/: lib/ (the composition root) and proxy.ts. Without
  # `lib/**/*` and `proxy.ts` in the app's `sources` group, and `apps/*/lib/**/*` and
  # `apps/*/proxy.ts` in the ts project's, an edit there serves a cached build, test, e2e and lint
  # (spec § 8). Two anchors, one per path, because the two are separate input lines.
  # SMA-512 RE-ANCHOR: the original anchor was `ts/apps/iam-console/lib/iam.ts`, which PR2 Task 1
  # deleted — the console's IAM composition moved into `@paigasus/console-core`. Re-anchored on
  # `lib/config.ts`, a file that still lives in the app's own `lib/` (not extracted into the
  # package), so this case keeps testing exactly what it always tested: the app's OWN `lib/**/*`
  # input, not the new package's. The expected set is unchanged — re-derived with the same no-flag
  # `moon query tasks --affected` traversal, not assumed: touching an app-local `lib/` file selects
  # no `paigasus-console-core-ts` task, because that package's inputs name its OWN `src/**/*`, not
  # the app's `lib/**/*`.
  # SMA-512 PR 4 RE-BASELINE: both sets gain gateway-console-ts:test-e2e, and ONLY that task. The
  # two-zone tier runs the iam-console standalone server, so that tier now lists the iam-console
  # tree in its own `inputs` (ts/apps/gateway-console/moon.yml). The new entry sits on that one
  # task, which is why no other gateway-console task joins either set. MEASURED, not predicted:
  # `printf 'ts/apps/iam-console/lib/config.ts\n' | moon query tasks --affected` returns
  # gateway-console-ts:test-e2e, and the proxy.ts anchor returns the same set.
  run_task_case_ci "iam-console-lib->iam-console-tasks" "ts/apps/iam-console/lib/config.ts" \
    "iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:test-e2e,ts:lint,iam-console-ts:typecheck"
  run_task_case_ci "iam-console-proxy->iam-console-tasks" "ts/apps/iam-console/proxy.ts" \
    "iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:test-e2e,ts:lint,iam-console-ts:typecheck"
  # SMA-512 PR 4 — the two-zone tier runs the iam-console standalone server, so ANY iam-console
  # change must re-run it. The two cases above anchor lib/ and proxy.ts; this one anchors app/,
  # the subtree neither reaches. The edge is an `inputs` entry on gateway-console-ts:test-e2e, not
  # a `deps` relation: deps schedule a build and never select a downstream (CLAUDE.md, Moon 2.5.3).
  # Revision 1 of the design claimed the `deps` relation carried it; under that claim this case
  # would report an EMPTY gateway-console half and the only proof of ACs 1 and 2 would never re-run.
  # The expected set is MEASURED with the same no-flag traversal the harness uses. The raw traversal
  # also returns repo:next-env-drift, repo:actionlint, repo:input-liveness, repo:next-public-free
  # and ts:fmt; the harness's name filter drops them, so this case does NOT cover those.
  # iam-console-ts:typecheck passes the filter since SMA-536, so this case asserts it.
  run_task_case_ci "iam-console-app->two-zone-tier" "ts/apps/iam-console/app/(console)/layout.tsx" \
    "iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:test-e2e,ts:lint,iam-console-ts:typecheck"
  # SMA-512 PR 3 — the second zone's OWN code outside app/, mirroring the iam-console pair above.
  # Its build, test and test-e2e all reach lib/**/* through fileGroups.sources; without this case,
  # narrowing that group would silently stop selecting them and every later change to the zone's
  # configuration would serve a cached pass. Two anchors, one per path, because `lib/**/*` and
  # `proxy.ts` are two separate input lines in the app's own `sources` group AND in ts/moon.yml's.
  #
  # Anchored on lib/config.ts deliberately: iam-console's original anchor was a file that PR 2
  # moved into @paigasus/console-core, which forced a re-anchor. config.ts holds the zone's own
  # env reading and stays app-local by design.
  #
  # The expected set is MEASURED with the same no-flag `moon query tasks --affected` traversal
  # `_assert_task_case_impl` uses, not copied from the iam-console pair — it happens to match,
  # because the apps declare the same `sources` group shape. The raw traversal also returns
  # ts:fmt and three repo:* gates; the harness's name filter drops them, so this case does NOT
  # cover those. gateway-console-ts:typecheck passes the filter since SMA-536, so this case
  # asserts it.
  run_task_case_ci "gateway-console-lib->gateway-console-tasks" "ts/apps/gateway-console/lib/config.ts" \
    "gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,ts:lint,gateway-console-ts:typecheck"
  # The zone's proxy. It sits at the PROJECT ROOT, not under a directory glob, so only the explicit
  # `proxy.ts` entry in fileGroups.sources reaches it — drop that one line and an edit to the zone's
  # entire request path serves a cached build, test and e2e verdict.
  run_task_case_ci "gateway-console-proxy->gateway-console-tasks" "ts/apps/gateway-console/proxy.ts" \
    "gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,ts:lint,gateway-console-ts:typecheck"
  # SMA-799: the same two anchors for the agents zone, for the same two input lines.
  run_task_case_ci "agents-console-lib->agents-console-tasks" "ts/apps/agents-console/lib/config.ts" \
    "agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,ts:lint,agents-console-ts:typecheck"
  run_task_case_ci "agents-console-proxy->agents-console-tasks" "ts/apps/agents-console/proxy.ts" \
    "agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,ts:lint,agents-console-ts:typecheck"
  # new (SMA-512) — a @paigasus/console-core SOURCE edit must select its own build/test AND the
  # iam-console's build, test and test-e2e, plus ts:lint. This is the ONLY control on the
  # '/ts/packages/paigasus-console-core/src/**/*' entries in ts/apps/iam-console/moon.yml: without
  # them, a change inside the package serves a cached .next and a cached e2e verdict — the same
  # staleness class the sdk->iam-console pair above guards against.
  # Two anchors, not one: a single anchor leaves the app's input glob narrowable to that one
  # subpath while the case stays green. `src/iam.ts` (the file spec § 3.1 originally named) no
  # longer exists — PR2 Task 5 dissolved it into `src/runtime.ts` — so the anchors are
  # `src/runtime.ts` and `src/prn-tenancy.ts`, two files on opposite ends of the package's flat
  # `src/` tree. Precedent: the `ui->console` / `ui-components->console` pair above. The expected
  # set is DERIVED with the no-flag `moon query tasks --affected` traversal, not typed by hand; it
  # is identical for both anchors because both files sit inside the same declared input glob.
  # SMA-512 PR 3: gateway-console-ts:{build,test,test-e2e} join BOTH sets — the second zone's
  # composition root calls the same createConsoleRuntime factory, so its build, test and test-e2e
  # each list '/ts/packages/paigasus-console-core/src/**/*' in their own `inputs`. SMA-799:
  # agents-console-ts joins BOTH sets for the same reason, so "consumers" is three apps.
  # SMA-648: paigasus-console-core-ts:test-e2e joins BOTH sets — the new Docker tier's inputs name
  # this package's own `src/**/*`. It is correctly ABSENT from the console-core-testing case below:
  # the tier imports nothing from testing/, so its inputs do not list it. MEASURED with the no-flag
  # `moon query tasks --affected`.
  run_task_case_ci "console-core->consumers" "ts/packages/paigasus-console-core/src/runtime.ts" \
    "paigasus-console-core-ts:build,paigasus-console-core-ts:test,paigasus-console-core-ts:test-e2e,iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,ts:lint,gateway-console-ts:typecheck,iam-console-ts:typecheck,paigasus-console-core-ts:typecheck,agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,agents-console-ts:typecheck"
  run_task_case_ci "console-core-prn-tenancy->consumers" "ts/packages/paigasus-console-core/src/prn-tenancy.ts" \
    "paigasus-console-core-ts:build,paigasus-console-core-ts:test,paigasus-console-core-ts:test-e2e,iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,ts:lint,gateway-console-ts:typecheck,iam-console-ts:typecheck,paigasus-console-core-ts:typecheck,agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,agents-console-ts:typecheck"
  # new (SMA-512, review finding I2) — the two cases above anchor on `src/**/*` only. Nothing
  # anchored on `testing/**/*`, the package's in-process fakes (fake-iam.ts, fake-idp.ts, tls.ts,
  # tls-terminator.ts, index.ts), even though iam-console's `typecheck`, `test` and `test-e2e`
  # each list '/ts/packages/paigasus-console-core/testing/**/*' in their own `inputs` for exactly
  # this reason. Without this case, dropping `testing/**/*` from `test-e2e`'s inputs would leave
  # every gate green while an edit to `fake-iam.ts` served a cached e2e verdict — and the e2e tier
  # is the only control for several spec rows. One anchor closes two findings at once: I1 added
  # 'packages/*/testing/**/*' to ts/moon.yml's `sources` fileGroup (without it, ts:lint does not
  # key on this directory), so this case's expected set is what pins THAT fact too — `ts:lint`
  # is in the expected set below because of I1, not because of anything already in this file.
  # The expected set is DERIVED with the same no-flag `moon query tasks --affected` traversal
  # `_assert_task_case_impl` uses, not typed by hand:
  #   printf '%s\n' ts/packages/paigasus-console-core/testing/fake-iam.ts | moon query tasks --affected | ...
  # `iam-console-ts:build` is correctly ABSENT: build's own `inputs` never lists `testing/**/*`
  # (only typecheck/test/test-e2e do), so a testing/ edit does not rebuild the app, only test it.
  # SMA-512 PR 3: gateway-console-ts:test and :test-e2e join this set — and gateway-console-ts:build
  # is correctly ABSENT, exactly as iam-console-ts:build is. MEASURED, not assumed: the new zone's
  # `typecheck`, `test` and `test-e2e` each list
  # '/ts/packages/paigasus-console-core/testing/**/*', while its `build` does not, so an edit to a
  # fake re-tests every zone without rebuilding one. That asymmetry is the reason this case is
  # worth having, and a re-baseline that quietly added a :build row here would have destroyed it.
  # SMA-799: agents-console-ts has the same input lines, so its `build` is absent too.
  run_task_case_ci "console-core-testing->consumers" "ts/packages/paigasus-console-core/testing/fake-iam.ts" \
    "paigasus-console-core-ts:build,paigasus-console-core-ts:test,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:test,gateway-console-ts:test-e2e,ts:lint,gateway-console-ts:typecheck,iam-console-ts:typecheck,paigasus-console-core-ts:typecheck,agents-console-ts:test,agents-console-ts:test-e2e,agents-console-ts:typecheck"
  # SMA-634 Task 8 fix round 1 — nothing anchored on the FIVE COMMITTED wasm artifacts (or on the
  # kernel source that produces them) and asserted a console task is selected, so a future edit
  # that dropped one of the eight input lines Task 8 added to console-core/iam-console/
  # gateway-console would leave every case above green while `repo:affected-smoke` itself missed
  # it. The three console/app `moon.yml`s deliberately declare no `deps` on a kernel task and no
  # `dependsOn` edge on the kernel or wasm crates — the artifacts are tracked files, so no console
  # task compiles Rust — so this pair of cases is the ONLY control on that wiring; no `dependsOn`
  # edge exists for `assert_task_case`'s `--downstream deep` twin to exercise instead.
  # First anchor: the committed wasm BINARY itself, `paigasus_wasm_bg.wasm` — the file whose
  # staleness the whole change is about. `paigasus-kernel-ts:test` is present because the
  # package's own vitest browser project loads the built `.wasm` file directly; it is NOT built by
  # `paigasus-kernel-ts:build`, so that row is correctly absent, unlike the second case below.
  # Expected set MEASURED with the same no-flag `moon query tasks --affected` traversal
  # `_assert_task_case_impl` uses:
  #   printf '%s\n' rs/crates/bindings/paigasus-wasm/paigasus_wasm_bg.wasm | moon query tasks --affected | ...
  # SMA-432: the private package paigasus-kernel-workerd-smoke-ts joins this case and the four cases
  # below (kernel source, napi glue, napi typings, wasm typings). It has no `dependsOn` edge on
  # purpose, so its task inputs are the only thing that selects it.
  run_task_case_ci "wasm-artifact->console" "rs/crates/bindings/paigasus-wasm/paigasus_wasm_bg.wasm" \
    "paigasus-console-core-ts:build,paigasus-console-core-ts:test,paigasus-console-core-ts:test-e2e,iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,paigasus-kernel-ts:test,gateway-console-ts:typecheck,iam-console-ts:typecheck,paigasus-console-core-ts:typecheck,agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,agents-console-ts:typecheck,paigasus-kernel-workerd-smoke-ts:test"
  # Second anchor: `paigasus-kernel/src/wasm.ts`, the hand-written TS loader that wraps the
  # generated glue — the kernel SOURCE side of the same wiring, one step upstream of the artifact
  # above. `paigasus-kernel-ts:build` and `ts:lint` join the set here because this file sits under
  # the package's own `src/**/*`, which those two tasks key on directly; the compiled `.wasm`
  # binary above triggers neither. Expected set MEASURED the same way:
  #   printf '%s\n' ts/packages/paigasus-kernel/src/wasm.ts | moon query tasks --affected | ...
  run_task_case_ci "kernel-wasm-src->console" "ts/packages/paigasus-kernel/src/wasm.ts" \
    "paigasus-console-core-ts:build,paigasus-console-core-ts:test,paigasus-console-core-ts:test-e2e,iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,paigasus-kernel-ts:build,paigasus-kernel-ts:test,ts:lint,gateway-console-ts:typecheck,iam-console-ts:typecheck,paigasus-console-core-ts:typecheck,paigasus-kernel-ts:typecheck,agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,agents-console-ts:typecheck,paigasus-kernel-workerd-smoke-ts:build,paigasus-kernel-workerd-smoke-ts:test,paigasus-kernel-workerd-smoke-ts:typecheck"
  # SMA-667 — the two committed napi glue files. A PR that changes only one of them reaches the
  # drift gate (paigasus-kernel-ts:test, tests/committed-napi-glue.test.ts) through the `test`
  # task's two input lines alone; no `dependsOn` edge carries it. Without these cases, an edit that
  # dropped either input line would leave every other case green while a glue-only PR selected no
  # task that runs the gate. Expected sets MEASURED with the same no-flag
  # `moon query tasks --affected` traversal `_assert_task_case_impl` uses.
  # SMA-736: A13 makes every vitest task whose package closure holds the napi binding key on
  # index.js, so a glue-only edit now also selects the console-core and app `test` tasks and
  # console-core's `test-e2e` (spec D6, R2). This case is A13's behavioural control. It was named
  # `napi-glue-js->kernel-test` until SMA-736.
  run_task_case_ci "napi-glue-js->vitest" "rs/crates/bindings/paigasus-node-bindings/index.js" \
    "paigasus-kernel-ts:test,gateway-console-ts:test,iam-console-ts:test,paigasus-console-core-ts:test,paigasus-console-core-ts:test-e2e,agents-console-ts:test,paigasus-kernel-workerd-smoke-ts:test"
  # SMA-536: index.d.ts is also an input of every `tsc` task whose package closure holds the napi
  # binding — the kernel's build and typecheck, console-core's build and typecheck, and each app's
  # typecheck — because the preflight holds the installed copy that `tsc` reads equal to this
  # file. Outside the kernel these rows are an accepted over-approximation (spec §3.4). The case
  # keeps its label, so existing references still find it.
  run_task_case_ci "napi-glue-dts->kernel-test" "rs/crates/bindings/paigasus-node-bindings/index.d.ts" \
    "paigasus-kernel-ts:test,gateway-console-ts:typecheck,iam-console-ts:typecheck,paigasus-console-core-ts:build,paigasus-console-core-ts:typecheck,paigasus-kernel-ts:build,paigasus-kernel-ts:typecheck,agents-console-ts:typecheck,paigasus-kernel-workerd-smoke-ts:build,paigasus-kernel-workerd-smoke-ts:typecheck"
  # SMA-536 — the wasm TYPINGS. `tsc` reads the installed copy of paigasus_wasm.d.ts, and the
  # preflight (ts/scripts/check-installed-bindings.mjs) holds that copy equal to this committed
  # file, so this file is a real input of every `tsc` task whose package closure holds the wasm
  # binding. This case is the behavioural control on those input lines: it must select the
  # `typecheck` of the kernel, console-core and every console app. Expected set MEASURED with the same
  # no-flag `moon query tasks --affected` traversal `_assert_task_case_impl` uses.
  run_task_case_ci "wasm-typings->typecheck" "rs/crates/bindings/paigasus-wasm/paigasus_wasm.d.ts" \
    "paigasus-kernel-ts:build,paigasus-kernel-ts:test,paigasus-kernel-ts:typecheck,paigasus-console-core-ts:build,paigasus-console-core-ts:test,paigasus-console-core-ts:test-e2e,paigasus-console-core-ts:typecheck,iam-console-ts:build,iam-console-ts:test,iam-console-ts:test-e2e,iam-console-ts:typecheck,gateway-console-ts:build,gateway-console-ts:test,gateway-console-ts:test-e2e,gateway-console-ts:typecheck,agents-console-ts:build,agents-console-ts:test,agents-console-ts:test-e2e,agents-console-ts:typecheck,paigasus-kernel-workerd-smoke-ts:build,paigasus-kernel-workerd-smoke-ts:typecheck"
  # SMA-432 — the two HAND-WRITTEN files of the wasm package, workerd-entry.js and its typings. No
  # generator writes them, so no other case anchors on them. The glue selects each vitest task whose
  # package closure holds the wasm binding (A13). The typings select each `tsc` task with that
  # closure (A12), and the `test` tasks that compare the installed copies (check 4 of the wasm drift
  # gate) or that list both files (paigasus-kernel-ts:test).
  # The console `build` and `test-e2e` tasks are ABSENT on purpose (spec § 5.5): Next cannot select
  # these files. Do not add them here to make a red case green. Remove the input line instead.
  # Expected sets MEASURED with the same no-flag `moon query tasks --affected` traversal
  # `_assert_task_case_impl` uses.
  run_task_case_ci "workerd-glue->smoke" "rs/crates/bindings/paigasus-wasm/workerd-entry.js" \
    "paigasus-kernel-workerd-smoke-ts:test,paigasus-kernel-ts:test,paigasus-console-core-ts:test,paigasus-console-core-ts:test-e2e,iam-console-ts:test,gateway-console-ts:test,agents-console-ts:test"
  run_task_case_ci "workerd-typings->typecheck" "rs/crates/bindings/paigasus-wasm/workerd-entry.d.ts" \
    "paigasus-kernel-workerd-smoke-ts:build,paigasus-kernel-workerd-smoke-ts:typecheck,paigasus-kernel-ts:build,paigasus-kernel-ts:test,paigasus-kernel-ts:typecheck,paigasus-console-core-ts:build,paigasus-console-core-ts:test,paigasus-console-core-ts:typecheck,iam-console-ts:test,iam-console-ts:typecheck,gateway-console-ts:test,gateway-console-ts:typecheck,agents-console-ts:test,agents-console-ts:typecheck"
  # SMA-625, spec § 8.4 and § 11.2 obligation 9 — a gateway chat.rs edit must select the SDK's
  # test. This is the ONLY control on the '/rs/.../chat.rs' entry in paigasus-sdk-ts:test's
  # `inputs`. tests/terminal-frame.test.ts reads TERMINAL_SSE_ERROR out of that Rust file by
  # constant name. Without this input, editing that constant selects no paigasus-sdk-ts task at
  # all, so Moon serves a cached PASS on exactly the PR that changes the frame — the same vacuity
  # M11 measured for the error registry, and nothing else in the repo notices.
  # The expected set is MEASURED with the same traversal _assert_task_case_impl uses, not copied
  # from the cases above: a chat.rs edit also selects the gateway crate's own Rust tasks
  # (build/lint/test), because chat.rs is that crate's own source. It does NOT select
  # paigasus-sdk-ts:build or ts:lint — only paigasus-sdk-ts's `test` task carries this input, and
  # ts:lint's own inputs do not reach a Rust file.
  # Strict equality: re-baseline deliberately when the set legitimately changes.
  # SMA-635: gateway-console-ts:test-e2e keys on the gateway's sources and upstreams (its playground project runs the real binary).
  # SMA-1175: + build, lint and test of the agent host, which has a dev-dependency on the gateway, and of
  # the egress proxy, which has one on the agent host.
  run_task_case_ci "gateway->sdk" "rs/crates/services/paigasus-gateway/src/adapters/http/chat.rs" \
    "paigasus-gateway-rs:build,paigasus-gateway-rs:lint,paigasus-gateway-rs:test,paigasus-agent-host-rs:build,paigasus-agent-host-rs:lint,paigasus-agent-host-rs:test,paigasus-egress-proxy-rs:build,paigasus-egress-proxy-rs:lint,paigasus-egress-proxy-rs:test,paigasus-sdk-ts:test,gateway-console-ts:test-e2e"
  # Generic Cargo<->Moon parity: catches a MISSING case, which is how SMA-524's bug survived review.
  assert_cargo_moon_parity || SUITE_RC=1
  run_affected_query
  # LAST deliberately: assert_ci_targets can exit 2 on a broken `moon query`, and an rc-2 abort
  # kills the script — so anything ordered after it would lose its diagnostics on exactly the
  # runs where they are most useful. `run_case`, `run_task_case` and `assert_cargo_moon_parity`
  # can all abort this way too, so ordering does NOT make the suite abort-proof; putting
  # assert_ci_targets last simply means its own abort costs nothing (SMA-541 D2).
  assert_ci_targets || SUITE_RC=1
  return "$SUITE_RC"
}

if [ "$NEGATIVE" = 1 ]; then
  echo "== negative control: assert deliberately-wrong expectations report red =="
  NEG_RC=0
  # expect_red LABEL FILE EXPECTED_CSV — assert the harness reports a red (rc=1) for a wrong
  # expectation; record a failed control if it green-lights one; abort on infra error (rc=2).
  expect_red() {
    local rc=0
    assert_case "$1" "$2" "$3" || rc=$?
    case "$rc" in
      1) echo "  OK   [$1] harness reported red as expected" ;;
      0) echo "  FAIL [$1] harness accepted a wrong expectation" >&2; NEG_RC=1 ;;
      *) echo "  INCONCLUSIVE [$1] infrastructure error (rc=$rc)" >&2; exit 2 ;;
    esac
  }
  # expect_red_task LABEL FILE EXPECTED_CSV — task-case twin of expect_red. Until SMA-528 the task
  # cases had NO negative control at all: expect_red calls assert_case, the project helper, so the
  # proof that a task case can report red was never executed.
  expect_red_task() {
    local rc=0
    assert_task_case_ci "$1" "$2" "$3" || rc=$?
    case "$rc" in
      1) echo "  OK   [$1] task harness reported red as expected" ;;
      0) echo "  FAIL [$1] task harness accepted a wrong expectation" >&2; NEG_RC=1 ;;
      *) echo "  INCONCLUSIVE [$1] infrastructure error (rc=$rc)" >&2; exit 2 ;;
    esac
  }
  # 1) wrong project: a kernel edit does NOT affect paigasus-proto-py, so requiring it must fail.
  expect_red "neg-wrong-expect"     "rs/crates/libs/paigasus-kernel/src/lib.rs" "paigasus-proto-py"
  # 2) default-deny direction (NEW in SMA-429): an INCOMPLETE expected set must fail on the extras.
  #    Under the old positive-superset model this PASSED (a subset satisfied the must-include check),
  #    silently unasserting every project left out — the exact gap strict equality closes.
  expect_red "neg-incomplete-expect" "rs/crates/libs/paigasus-kernel/src/lib.rs" "paigasus-kernel-rs"
  # 3) a task case must reject a WRONG task: a kernel edit does not select paigasus-proto-rs:lint.
  expect_red_task "neg-task-wrong"      "rs/crates/libs/paigasus-kernel/src/lib.rs" "paigasus-proto-rs:lint"
  # 4) default-deny for task cases: an INCOMPLETE expected set must fail on the extras, exactly as
  #    the project cases do. This is the direction that silently unasserts everything left out.
  expect_red_task "neg-task-incomplete" "rs/crates/libs/paigasus-kernel/src/lib.rs" "paigasus-kernel-rs:build"
  # 5) the regression this issue is about: an expectation that OMITS the consumers must not pass.
  #    If this ever goes green, the cascade is broken again and every other case is lying.
  expect_red_task "neg-task-no-cascade" "rs/crates/libs/paigasus-kernel/src/lib.rs" \
    "paigasus-kernel-rs:build,paigasus-kernel-rs:test,paigasus-kernel-rs:lint,paigasus-kernel-ts:build,paigasus-kernel-ts:test,paigasus-kernel-py:test"
  # 6) the pin of the CI query must fire when the query no longer asks for dependents (SMA-1018).
  AQ_TMP="$(mktemp)"
  sed 's/"--downstream", "direct"/"--downstream", "none"/' "$REPO_ROOT/ci/ci-shards/shards.py" > "$AQ_TMP"
  aq_rc=0
  assert_affected_query "$AQ_TMP" || aq_rc=$?
  rm -f "$AQ_TMP"
  case "$aq_rc" in
    1) echo "  OK   [neg-affected-query] harness reported red as expected" ;;
    0) echo "  FAIL [neg-affected-query] harness accepted a query without dependents" >&2; NEG_RC=1 ;;
    *) echo "  INCONCLUSIVE [neg-affected-query] infrastructure error (rc=$aq_rc)" >&2; exit 2 ;;
  esac
  # 7) the parity gate must fire on synthetic violations of each of its three assertions — a gate
  #    that can pass vacuously reproduces the very bug it exists to prevent (SMA-524 D6).
  python3 "$HERE/cargo_moon_parity.py" --self-test || NEG_RC=1
  # 8) the ci-target coverage gate must fire on synthetic violations of each of its five checks —
  #    including its two hand-rolled parsers, which are the part it cannot self-detect a fault in.
  python3 "$HERE/ci_targets.py" --self-test || NEG_RC=1
  if [ "$NEG_RC" = 0 ]; then
    echo "negative-control OK: harness reported red on all wrong expectations"; exit 0
  else
    echo "negative-control FAILED: harness green-lit a wrong expectation" >&2; exit 1
  fi
fi

if run_suite; then
  echo "== affected-graph cascade intact =="
else
  echo "== affected-graph REGRESSION (see FAILs above) ==" >&2
  exit 1
fi
