#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# SMA-875 — the self-test for the rs image build retry in ci/images/run.sh.
#
# What it tests: `rootfs_step_failed` (the classifier), `build_rs_with_retry` (the loop) and the two
# constants RS_BUILD_ATTEMPTS and RS_BUILD_PAUSES. The rows are D1 to D7 of the SMA-875 spec, plus
# the helper mutations of D9. .github/workflows/images.yml runs it before the first build step. It
# is NOT a Moon task, for the reason in the header of ci/images/run.sh.
#
# How it loads the code under test: awk copies each function named in FUNCS out of run.sh, from
# its `<name>() {` line to the next line that is exactly `}`. The copy goes through `bash -n`, is
# sourced, and each name must then be a defined function. grep copies the two constant lines. The
# script never sources run.sh itself: its dispatch code at the end exits before a function can run.
#
# How it calls the code under test: in the production shape. A behaviour row runs
# `set +e; ( set -euo pipefail; build_rs_with_retry … ); rc=$?; set -e`. The `docker` and `sleep`
# commands are stub FILES on PATH, not functions: the loop runs docker on the left of `| tee`, so a
# function would run in a subshell and lose its state. The stubs keep their state in files in $T.
# The docker stub prints a real raw build log from ci/images/fixtures/build-retry/ for each call.
#
# The fixtures are real `docker buildx build --progress=plain` logs (SMA-875 Task 2 report). F-two
# is the one exception: it joins two real summary blocks by hand, and its first line says so.
#
# Bash 3.2 (macOS /bin/bash) and bash 5 both run it: no mapfile, no declare -A, no local -n, no
# here-string, no heredoc, no pipe into an early-exit reader, no ${v,,}.
#
# Output: one PASS or FAIL line for each row. On a FAIL the captured output follows, every line
# prefixed with `    | `, so no output line starts with `::` and the Actions runner makes no
# false annotation. Exit 1 on any FAIL, 2 on an infrastructure error in the loader.
set -euo pipefail
export PROTO_REPORTER=text
# No row reads the two constants from the environment. The copied lines must set them.
unset RS_BUILD_ATTEMPTS RS_BUILD_PAUSES

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
RUN_SH="$HERE/run.sh"
FX="$REPO/ci/images/fixtures/build-retry"

# The functions copied out of run.sh and sourced.
FUNCS="rootfs_step_failed build_rs_with_retry"
# The functions copied out of run.sh for the call-site pins only. They are NOT sourced: they need
# the globals of run.sh and they call docker.
PIN_FUNCS="build_one build_oci_service chisel_self_test"

T="$(mktemp -d "${TMPDIR:-/tmp}/paigasus-build-retry-selftest.XXXXXX")"
trap 'rm -rf "$T"' EXIT

N_PASS=0
N_FAIL=0
# QUIET is set inside a mutation subshell. A row then does not print. A failed row appends its
# name to $T/quiet-fails, and the mutation row reads that file.
QUIET=""

infra() {
  echo "build-retry-selftest: infrastructure error (rc=2): $*" >&2
  exit 2
}

say_pass() {
  if [ -n "$QUIET" ]; then return 0; fi
  echo "PASS $1"
  N_PASS=$((N_PASS + 1))
}

# say_fail <row> <reason> [<file>...] — every line of each non-empty file follows, prefixed.
say_fail() {
  local row="$1" why="$2" f
  shift 2
  if [ -n "$QUIET" ]; then
    printf '%s\n' "$row" >> "$T/quiet-fails"
    return 0
  fi
  echo "FAIL ${row} — ${why}"
  for f in "$@"; do
    [ -s "$f" ] || continue
    echo "    | --- ${f##*/}"
    sed 's/^/    | /' "$f"
  done
  N_FAIL=$((N_FAIL + 1))
}

# --- loader ------------------------------------------------------------------------------------
extract_fn() {
  want="$1() {" awk 'BEGIN { want = ENVIRON["want"] } $0 == want { on = 1 } on { print } on && $0 == "}" { on = 0 }' "$RUN_SH"
}

[ -d "$FX" ] || infra "no fixture directory ${FX}"
for f in F-rootfs F-builder F-dpkgtest F-two F-ok; do
  [ -s "$FX/$f.log" ] || infra "no fixture ${f}.log in ${FX}"
done

: > "$T/funcs.sh"
for fn in $FUNCS; do
  extract_fn "$fn" > "$T/fn-$fn.sh" || infra "awk could not read ${RUN_SH}"
  [ -s "$T/fn-$fn.sh" ] || infra "no '${fn}() {' line in ci/images/run.sh; the loader copies from that line to the next line that is exactly '}'"
  cat "$T/fn-$fn.sh" >> "$T/funcs.sh"
done
for fn in $PIN_FUNCS; do
  extract_fn "$fn" > "$T/fn-$fn.sh" || infra "awk could not read ${RUN_SH}"
  [ -s "$T/fn-$fn.sh" ] || infra "no '${fn}() {' line in ci/images/run.sh; the loader copies from that line to the next line that is exactly '}'"
  "$BASH" -n "$T/fn-$fn.sh" || infra "bash -n rejected ${fn} copied out of ci/images/run.sh"
done
"$BASH" -n "$T/funcs.sh" || infra "bash -n rejected the functions copied out of ci/images/run.sh"
# shellcheck source=/dev/null
. "$T/funcs.sh"
for fn in $FUNCS; do
  declare -F "$fn" >/dev/null || infra "${fn} is not a defined function after the copy was sourced"
done

grep -E '^RS_BUILD_(ATTEMPTS|PAUSES)=' "$RUN_SH" > "$T/consts.sh" || true
n_consts="$(awk 'END { print NR + 0 }' "$T/consts.sh")"
[ "$n_consts" -eq 2 ] || infra "found ${n_consts} top-level RS_BUILD_ATTEMPTS= or RS_BUILD_PAUSES= lines in ci/images/run.sh, expected exactly 2"
"$BASH" -n "$T/consts.sh" || infra "bash -n rejected the constant lines copied out of ci/images/run.sh"
# shellcheck source=/dev/null
. "$T/consts.sh"

# --- stubs -------------------------------------------------------------------------------------
# printf, not a heredoc: bash 5 writes a heredoc into a pipe before its reader starts, and on a
# host whose new pipe holds only 512 bytes that write can hang (CLAUDE.md, SMA-612).
mkdir -p "$T/bin"
{
  printf '%s\n' '#!/usr/bin/env bash'
  printf 't=%q\n' "$T"
  printf 'fx=%q\n' "$FX"
  # shellcheck disable=SC2016 # the lines are written into the stub file literally
  printf '%s\n' \
    'printf "%s\n" "$*" >> "$t/argv"' \
    'n="$(cat "$t/calls")"' \
    'n=$((n + 1))' \
    'printf "%s\n" "$n" > "$t/calls"' \
    'name="$(sed -n "${n}p" "$t/outcomes")"' \
    'if [ -z "$name" ]; then echo "stub docker: no outcome for call $n" >&2; exit 99; fi' \
    'f="$fx/$name.log"' \
    '[ -f "$f" ] || f="$t/$name.log"' \
    'cat "$f"' \
    'if [ "$name" = F-ok ] || [ "$name" = F-novertex ]; then exit 0; fi' \
    'exit 17'
} > "$T/bin/docker"
{
  printf '%s\n' '#!/usr/bin/env bash'
  printf 't=%q\n' "$T"
  # shellcheck disable=SC2016 # the line is written into the stub file literally
  printf '%s\n' 'printf "%s\n" "$1" >> "$t/sleeps"' 'exit 0'
} > "$T/bin/sleep"
chmod +x "$T/bin/docker" "$T/bin/sleep"

# F-novertex is made at run time: a successful log with no `#N [rootfs N/M]` line, the last five
# lines of F-ok. The docker stub looks for a fixture in $FX first and then in $T.
tail -n 5 "$FX/F-ok.log" > "$T/F-novertex.log"
[ -s "$T/F-novertex.log" ] || infra "could not make F-novertex.log"

# join_lines <file> — the lines of the file, joined with one space.
join_lines() {
  awk '{ s = s (NR > 1 ? " " : "") $0 } END { print s }' "$1"
}

# --- behaviour rows (D1 to D5) -----------------------------------------------------------------
# run_retry <row> "<F-a F-b …>" <want_rc> <want_calls> "<want_sleeps>" — the docker stub answers
# call N with fixture N of the list. The row passes when the rc, the number of docker calls and the
# sleeps are the expected ones, and each docker call got the argv `buildx build --progress=plain
# -f x .`: the helper adds `--progress=plain` exactly once and passes the caller's arguments on.
ARGV_WANT="buildx build --progress=plain -f x ."
run_retry() {
  local row="$1" outcomes="$2" want_rc="$3" want_calls="$4" want_sleeps="$5" rc calls sleeps o n_argv n_bad
  : > "$T/outcomes"
  for o in $outcomes; do printf '%s\n' "$o" >> "$T/outcomes"; done
  printf '%s\n' 0 > "$T/calls"
  : > "$T/sleeps"
  : > "$T/argv"
  set +e
  ( PATH="$T/bin:$PATH"; set -euo pipefail; build_rs_with_retry "$T/$row.log" -f x . ) > "$T/$row.out" 2>&1
  rc=$?
  set -e
  calls="$(cat "$T/calls")"
  sleeps="$(join_lines "$T/sleeps")"
  n_argv="$(awk 'END { print NR + 0 }' "$T/argv")"
  n_bad="$(want="$ARGV_WANT" awk 'BEGIN { want = ENVIRON["want"] } $0 != want { n++ } END { print n + 0 }' "$T/argv")"
  if [ "$rc" -ne "$want_rc" ]; then
    say_fail "$row" "rc ${rc}, expected ${want_rc}" "$T/$row.out"
  elif [ "$calls" != "$want_calls" ]; then
    say_fail "$row" "${calls} docker calls, expected ${want_calls}" "$T/$row.out"
  elif [ "$sleeps" != "$want_sleeps" ]; then
    say_fail "$row" "sleeps '${sleeps}', expected '${want_sleeps}'" "$T/$row.out"
  elif [ "$n_argv" != "$want_calls" ] || [ "$n_bad" -ne 0 ]; then
    say_fail "$row" "the docker argv is not '${ARGV_WANT}' on each call" "$T/argv" "$T/$row.out"
  else
    say_pass "$row"
  fi
}

row_R1() {
  run_retry R1 "F-rootfs F-ok" 0 2 "30"
  # The log holds the last attempt only: the loop truncates it before each attempt.
  if cmp -s "$T/R1.log" "$FX/F-ok.log"; then
    say_pass R1-log
  else
    say_fail R1-log "the log is not equal to F-ok.log (the loop must truncate it before each attempt)" "$T/R1.out"
  fi
  # The warning names the attempt, the matched summary line of F-rootfs and the pause.
  local want_warn='::warning::rs image build attempt 1 of 3 failed in the rootfs stage:  > [rootfs 2/4] RUN set -eux;'
  case "$(cat "$T/R1.out")" in
    *"$want_warn"*"; retrying in 30 s"*) say_pass R1-warn ;;
    *) say_fail R1-warn "the output does not hold '${want_warn} … ; retrying in 30 s'" "$T/R1.out" ;;
  esac
  # F-ok holds rootfs vertex lines, so the log-format warning must NOT be printed.
  case "$(cat "$T/R1.out")" in
    *"the BuildKit log format may have changed"*) say_fail R1-nofmt "the log-format warning was printed for a log that holds rootfs vertex lines" "$T/R1.out" ;;
    *) say_pass R1-nofmt ;;
  esac
}
# R8: a successful build whose log has no rootfs vertex line. The rc is 0 and the warning is printed.
row_R8() {
  run_retry R8 "F-novertex" 0 1 ""
  case "$(cat "$T/R8.out")" in
    *"the BuildKit log format may have changed"*) say_pass R8-warn ;;
    *) say_fail R8-warn "the log-format warning was not printed for a log with no rootfs vertex line" "$T/R8.out" ;;
  esac
}
row_R2() { run_retry R2 "F-builder" 17 1 ""; }
row_R3() { run_retry R3 "F-dpkgtest" 17 1 ""; }
row_R4() { run_retry R4 "F-rootfs F-rootfs F-rootfs" 17 3 "30 60"; }
row_R5() { run_retry R5 "F-rootfs F-builder" 17 2 "30"; }

# --- classifier rows (D6) ----------------------------------------------------------------------
# classify_row <row> <fixture> <want_rc> — rootfs_step_failed in the production shape.
classify_row() {
  local row="$1" fx="$2" want_rc="$3" rc
  set +e
  ( set -euo pipefail; rootfs_step_failed "$FX/$fx.log" ) > "$T/$row.out" 2>&1
  rc=$?
  set -e
  if [ "$rc" -eq "$want_rc" ]; then
    say_pass "$row"
  else
    say_fail "$row" "rootfs_step_failed ${fx}.log exited ${rc}, expected ${want_rc}" "$T/$row.out"
  fi
}
row_R6a() { classify_row R6a F-rootfs 0; }
row_R6b() { classify_row R6b F-two 0; }
row_R6c() { classify_row R6c F-builder 1; }
row_R6d() { classify_row R6d F-dpkgtest 1; }
row_R6e() { classify_row R6e F-ok 1; }

# --- whole-line pins ---------------------------------------------------------------------------
# Each awk in this file reads its wanted text from ENVIRON, not from `-v`. awk applies escape
# processing to a `-v` value, and gawk and busybox awk drop a trailing backslash, so the pin on
# 'build_rs_with_retry "$build_log" \' found 0 copies on the arm64 runner, which uses gawk.
count_line() {
  want="$2" awk 'BEGIN { want = ENVIRON["want"] } { l = $0; sub(/^[[:space:]]+/, "", l); if (l == want) n++ } END { print n + 0 }' "$1"
}

drop_line() {
  want="$2" awk 'BEGIN { want = ENVIRON["want"] } { l = $0; sub(/^[[:space:]]+/, "", l); if (l != want) print }' "$1"
}

# pin_rows <row> <fn-file> <line> — the pin on the real text, then on a copy without the line.
pin_rows() {
  local row="$1" file="$2" line="$3" n
  n="$(count_line "$file" "$line")"
  if [ "$n" -eq 1 ]; then
    say_pass "$row"
  else
    say_fail "$row" "found ${n} copies of the line '${line}' in ${file##*/}, expected exactly 1"
  fi
  drop_line "$file" "$line" > "$T/$row-mut.sh"
  if cmp -s "$file" "$T/$row-mut.sh"; then
    say_fail "$row-mut" "mutation did not apply"
    return 0
  fi
  n="$(count_line "$T/$row-mut.sh" "$line")"
  if [ "$n" -eq 0 ]; then
    say_pass "$row-mut"
  else
    say_fail "$row-mut" "the pin still found the line after the mutation deleted it"
  fi
}

# --- constant rows (D7) ------------------------------------------------------------------------
row_R7() {
  if [ "${RS_BUILD_ATTEMPTS:-}" = 3 ]; then
    say_pass R7a
  else
    say_fail R7a "RS_BUILD_ATTEMPTS is '${RS_BUILD_ATTEMPTS:-}', expected 3" "$T/consts.sh"
  fi
  if [ "${RS_BUILD_PAUSES[*]:-}" = "30 60" ]; then
    say_pass R7b
  else
    say_fail R7b "RS_BUILD_PAUSES is '${RS_BUILD_PAUSES[*]:-}', expected '30 60'" "$T/consts.sh"
  fi
  # The exact text: a form such as RS_BUILD_ATTEMPTS=${RS_BUILD_ATTEMPTS:-3} also gives 3 here,
  # but lets the environment change it.
  if [ "$(count_line "$T/consts.sh" 'RS_BUILD_ATTEMPTS=3')" -eq 1 ] \
    && [ "$(count_line "$T/consts.sh" 'RS_BUILD_PAUSES=(30 60)')" -eq 1 ]; then
    say_pass R7c
  else
    say_fail R7c "the constant lines are not exactly 'RS_BUILD_ATTEMPTS=3' and 'RS_BUILD_PAUSES=(30 60)'" "$T/consts.sh"
  fi
}

run_all_rows() {
  row_R1
  row_R2
  row_R3
  row_R4
  row_R5
  row_R8
  row_R6a
  row_R6b
  row_R6c
  row_R6d
  row_R6e
}

run_all_rows
row_R7

# --- call-site pins (D8) -----------------------------------------------------------------------
# The truncate line of the loop: without it the log holds every attempt, and the classifier reads
# an old failure.
pin_rows P7 "$T/fn-build_rs_with_retry.sh" ': > "$log"'
# Each rs build goes through the helper. pin_rows also deletes the line and checks the pin sees it.
CALL='build_rs_with_retry "$build_log" \'
pin_rows P1 "$T/fn-build_one.sh" "$CALL"
pin_rows P2 "$T/fn-build_oci_service.sh" "$CALL"
pin_rows P3 "$T/fn-chisel_self_test.sh" "$CALL"
# No raw `docker buildx build \` line is left in the two callers.
for fn in build_one build_oci_service; do
  n="$(count_line "$T/fn-$fn.sh" 'docker buildx build \')"
  if [ "$n" -eq 0 ]; then
    say_pass "P4-$fn"
  else
    say_fail "P4-$fn" "${fn} holds ${n} raw docker buildx build line(s); use build_rs_with_retry" "$T/fn-$fn.sh"
  fi
done
# The workflow runs the subcommand once and holds no raw build of the test stage.
YML="$REPO/.github/workflows/images.yml"
[ -s "$YML" ] || infra "no ${YML}"
pin_rows P5 "$YML" 'run: ci/images/run.sh chisel-self-test'
n="$(grep -c -e '--target chisel-dpkg-status-test' "$YML" || true)"
if [ "$n" -eq 0 ]; then
  say_pass P5-noraw
else
  say_fail P5-noraw "images.yml holds ${n} line(s) with '--target chisel-dpkg-status-test'; use the subcommand"
fi
# The self-test step comes before the build step.
pin_rows P6 "$YML" 'run: ci/images/build-retry-selftest.sh'
l6="$(awk '{ l = $0; sub(/^[[:space:]]+/, "", l) } l == "run: ci/images/build-retry-selftest.sh" { print NR; exit }' "$YML")"
l5="$(awk '{ l = $0; sub(/^[[:space:]]+/, "", l) } l == "run: ci/images/run.sh chisel-self-test" { print NR; exit }' "$YML")"
if [ -n "$l6" ] && [ -n "$l5" ] && [ "$l6" -lt "$l5" ]; then
  say_pass P6-order
else
  say_fail P6-order "the retry self-test step (line '${l6}') is not before the chisel self-test step (line '${l5}')"
fi

# --- helper mutations (D9) ---------------------------------------------------------------------
# mutate_row <row> <fn> <sed-script> "<target rows>" — sed changes the copy of <fn>, a subshell
# sources the changed copy and runs every behaviour and classifier row quietly. The mutation row
# passes when each target row FAILS under the mutation.
mutate_row() {
  local row="$1" fn="$2" script="$3" targets="$4" tr missed=""
  sed "$script" "$T/fn-$fn.sh" > "$T/mut-$row.sh"
  if cmp -s "$T/fn-$fn.sh" "$T/mut-$row.sh"; then
    say_fail "$row" "mutation did not apply" "$T/mut-$row.sh"
    return 0
  fi
  : > "$T/quiet-fails"
  set +e
  (
    set -e
    # shellcheck source=/dev/null
    . "$T/mut-$row.sh"
    QUIET=1
    run_all_rows
  ) > "$T/$row.out" 2>&1
  set -e
  for tr in $targets; do
    if [ "$(count_line "$T/quiet-fails" "$tr")" -eq 0 ]; then missed="${missed} ${tr}"; fi
  done
  if [ -z "$missed" ]; then
    say_pass "${row} (red under the mutation: $(join_lines "$T/quiet-fails"))"
  else
    say_fail "$row" "row(s)${missed} stayed green under the mutation" "$T/mut-$row.sh" "$T/quiet-fails" "$T/$row.out"
  fi
}

# M1: the classifier loses its `^ > ` anchor, so it matches any `[rootfs N/M] ` text.
mutate_row M1 rootfs_step_failed 's/\^ > //' "R2 R6c"
# M1b: the classifier matches the bare word `rootfs` in any line.
mutate_row M1b rootfs_step_failed 's/^\( *\)grep -qE .*"\$1"$/\1grep -q rootfs "$1"/' "R2 R6c"
# M2: the loop never retries.
mutate_row M2 build_rs_with_retry 's/if \[ "\$attempt" -lt "\$RS_BUILD_ATTEMPTS" \] && rootfs_step_failed "\$log"; then/if false; then/' "R1 R4"
# M3: the loop retries every failure.
mutate_row M3 build_rs_with_retry 's/rootfs_step_failed "\$log"/true/' "R2"
# M4: the loop returns 1 in place of the docker status.
mutate_row M4 build_rs_with_retry 's/return "\$rc"/return 1/' "R2 R4"

# M5: the log-format check is inverted: it warns when a vertex line exists, and not when none does.
mutate_row M5 build_rs_with_retry 's/if ! grep -qE /if grep -qE /' "R1-nofmt R8-warn"

echo "build-retry-selftest: ${N_PASS} passed, ${N_FAIL} failed"
if [ "$N_FAIL" -ne 0 ]; then exit 1; fi
exit 0
