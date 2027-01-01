#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Provisions the gateway tool decision log (SMA-755 § 5.10): the PAIGASUS_GATEWAY account, its six
# users, the GATEWAY_DECISIONS stream, (SMA-821) the GATEWAY_DECISIONS_GEN key-value bucket and (SMA-1044) the
# GATEWAY_AGENT_CALLS stream of the agent call records. Only this script makes the bucket and the call stream
# (D20); the relays only get them. The account allows 3 streams: the decision stream, the stream
# KV_GATEWAY_DECISIONS_GEN of the bucket and the call stream use all of them.
# It is idempotent: run it again and it changes nothing that exists. `provision.sh` calls it for a new
# environment, and an operator can run it alone for an environment that already has the IAM account.
#
# Inputs are the same as `provision.sh`: OPERATOR, OUT_DIR, NATS_URL and PUSH. With PUSH unset, the
# script makes the account, the users and the creds files and stops. With PUSH=1 it pushes the account
# to the running broker and creates the streams and the bucket when they do not exist. It needs `nsc`,
# and with PUSH=1 also the `nats` CLI and `jq`.
#
# The stream and bucket values come from `subjects.env`; edit them there, never here. The decision relay in
# `paigasus-gateway` makes the same decision stream with the same values (P-20).
#
# The creds files:
#   gateway-decision-publisher.creds   deploy with the gateway
#   gateway-decision-reader.creds      for the export CLI only; never deploy with the gateway
#   gateway-decision-exporter.creds    for the gateway export route; deploy it with the gateway
#   gateway-decision-provisioner.creds operator artifact; never deploy
#   agent-host-decision-publisher.creds deploy with the agent host (SMA-793)
#   gateway-agent-call-publisher.creds  deploy with the gateway (SMA-1044)
set -euo pipefail

(( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 3) )) || {
  echo "this script needs bash >= 4.3 (macOS ships 3.2 — try: brew install bash)" >&2; exit 1; }

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=/dev/null
source "$here/subjects.env"

OPERATOR="${OPERATOR:-paigasus}"
OUT_DIR="${OUT_DIR:-$here/out}"
NATS_URL="${NATS_URL:?set NATS_URL, e.g. tls://nats.internal:4222}"

# Every file below holds a secret: restrict the creation mode before the first one exists.
umask 077
mkdir -p "$OUT_DIR"

# Select the operator for every `nsc` call below. `OPERATOR` was read but never passed on, so a run used
# whichever operator was current in the nsc store. Under `set -e` an unknown operator stops the script.
nsc env --operator "$OPERATOR" >/dev/null

# --- 1. Account and limits ---------------------------------------------------------------------
nsc add account --name "$GATEWAY_ACCOUNT" 2>/dev/null || echo "account $GATEWAY_ACCOUNT already exists"

# --js-mem-storage 0: the stream is file-backed. The ordered consumer of the reader asks for memory storage of
# its state (async-nats 0.53 sets memory_storage), and the broker accepts it under a memory limit of 0.
nsc edit account --name "$GATEWAY_ACCOUNT" \
  --js-mem-storage 0 \
  --js-disk-storage "$DECISIONS_ACCOUNT_DISK_BYTES" \
  --js-streams 3 \
  --js-consumer 32

# The 10 % of the account disk that the decision stream leaves free must hold the generation bucket and the call
# stream. A `max_bytes` of 0 means no limit to JetStream, so a call stream below 1 MiB is refused.
if (( AGENT_CALLS_MAX_BYTES < 1048576
      || DECISIONS_ACCOUNT_DISK_BYTES - DECISIONS_MAX_BYTES < DECISIONS_GEN_MAX_BYTES + AGENT_CALLS_MAX_BYTES )); then
  echo "DECISIONS_ACCOUNT_DISK_BYTES=$DECISIONS_ACCOUNT_DISK_BYTES is too small: the call stream needs at least 1 MiB" \
       "(5 % is $AGENT_CALLS_MAX_BYTES bytes), and the 10 % left after the decision stream" \
       "($(( DECISIONS_ACCOUNT_DISK_BYTES - DECISIONS_MAX_BYTES )) bytes) must hold the generation bucket" \
       "($DECISIONS_GEN_MAX_BYTES bytes) and the call stream" >&2
  exit 1
fi

# A byte value for the `nats` CLI. The CLI refuses a bare number ("bytes must end in B, K, KB, …"), and it
# refuses a `B` value above 2147483647. It reads K, M, G and T as powers of 1024 (measured with nats-box 0.20.2:
# `--max-bytes 18GB` gives max_bytes 19327352832). So write the value in the largest unit that divides it.
cli_bytes() {
  local n="$1" unit
  for unit in T:1099511627776 G:1073741824 M:1048576 K:1024; do
    if (( n >= ${unit#*:} && n % ${unit#*:} == 0 )); then echo "$(( n / ${unit#*:} ))${unit%%:*}B"; return 0; fi
  done
  if (( n > 2147483647 )); then
    echo "$n bytes is not a multiple of 1024 and is above 2147483647: the nats CLI cannot take it" >&2
    return 1
  fi
  echo "${n}B"
}
# Assignments, not inline `$(…)` in the arguments: under `set -e` only an assignment stops the script on a failure.
# Each value is converted in the branch that uses it, so a value that the CLI cannot take stops only that branch.

# --- 2. Users ----------------------------------------------------------------------------------
add_user() {
  local name="$1"; shift
  local -n pub_ref="$1"; shift
  local -n sub_ref="$1"; shift
  local edit="${1:-}"

  local args=() s
  for s in "${pub_ref[@]}"; do args+=(--allow-pub "$s"); done
  for s in "${sub_ref[@]}"; do args+=(--allow-sub "$s"); done

  # No --expiry, as in `provision.sh`: a non-expiring user JWT cannot strand a running process.
  nsc add user --account "$GATEWAY_ACCOUNT" --name "$name" "${args[@]}" 2>/dev/null || echo "user $name already exists"
  # An existing user keeps its old grants: `nsc add user` fails for it. With `edit`, add the grants now, so a
  # user that exists before SMA-821 gets the generation bucket subjects. `nsc edit user` adds and is idempotent.
  if [ "$edit" = "edit" ]; then
    nsc edit user --account "$GATEWAY_ACCOUNT" --name "$name" "${args[@]}"
  fi
  nsc generate creds --account "$GATEWAY_ACCOUNT" --name "$name" > "$OUT_DIR/$name.creds"
  chmod 600 "$OUT_DIR/$name.creds"
}

add_user gateway-decision-publisher   GW_DEC_PUBLISHER_PUB   GW_DEC_PUBLISHER_SUB edit
add_user gateway-decision-reader      GW_DEC_READER_PUB      GW_DEC_READER_SUB
add_user gateway-decision-exporter    GW_DEC_EXPORTER_PUB    GW_DEC_EXPORTER_SUB
add_user gateway-decision-provisioner GW_DEC_PROVISIONER_PUB GW_DEC_PROVISIONER_SUB
# SMA-793: the agent host writes its own records with its own identity (A8).
add_user agent-host-decision-publisher AGENT_HOST_DEC_PUBLISHER_PUB AGENT_HOST_DEC_PUBLISHER_SUB
# SMA-1044: the gateway writes the records of the agent calls with its own identity.
add_user gateway-agent-call-publisher GW_CALL_PUBLISHER_PUB GW_CALL_PUBLISHER_SUB edit

if [ "${PUSH:-0}" != "1" ]; then
  echo "decision-log account and creds are in $OUT_DIR." \
       "Re-run with PUSH=1 to push the account and make the streams and the bucket"
  exit 0
fi

# --- 3. Push and streams -----------------------------------------------------------------------
nsc push --account "$GATEWAY_ACCOUNT"

# The stream is made only when it is absent: `stream add` on an existing stream with other values
# fails, and an edit of a live stream is an operator decision (RUNBOOK-nats.md).
prov_creds="$OUT_DIR/gateway-decision-provisioner.creds"

prov_nats() {
  nats --server "$NATS_URL" --creds "$prov_creds" --inbox-prefix "$GW_DEC_PROVISIONER_INBOX_PREFIX" "$@"
}

# D20 (SMA-821): refuse an existing stream that is a mirror or has sources. Before provisioning, the publisher
# can make `GATEWAY_DECISIONS` or the bucket stream with any config (`STREAM.CREATE.GATEWAY_DECISIONS`). A mirror
# or a source stream would copy the data of the other stream. With a second argument, the subjects of the stream
# must be exactly that list (comma separated, sorted). With a third and a fourth argument, `max_bytes` and
# `max_msgs_per_subject` must be those values. Needs `jq`. Prints the reason on stderr and returns 1.
check_stream_shape() {
  local name="$1" expected_subjects="${2:-}" expected_bytes="${3:-}" expected_per_subject="${4:-}" info bad subjects limits
  if ! info="$(prov_nats stream info "$name" --json)"; then
    echo "cannot read the stream info of $name" >&2
    return 1
  fi
  bad="$(printf '%s' "$info" | jq -r 'if .config.mirror != null then "a mirror" elif ((.config.sources // []) | length) > 0 then "sources" else "" end')"
  if [ -n "$bad" ]; then
    echo "REFUSED: the existing stream $name has $bad configured. This script makes neither. Check who made it," \
         "delete it, and run the script again." >&2
    return 1
  fi
  if [ -n "$expected_subjects" ]; then
    subjects="$(printf '%s' "$info" | jq -r '(.config.subjects // []) | sort | join(",")')"
    if [ "$subjects" != "$expected_subjects" ]; then
      echo "REFUSED: the existing stream $name has the subjects '$subjects', not '$expected_subjects'." \
           "Check who made it, delete it, and run the script again." >&2
      return 1
    fi
  fi
  if [ -n "$expected_bytes" ]; then
    limits="$(printf '%s' "$info" | jq -r '"\(.config.max_bytes) \(.config.max_msgs_per_subject)"')"
    if [ "$limits" != "$expected_bytes $expected_per_subject" ]; then
      local remedy_bytes
      remedy_bytes="$(cli_bytes "$expected_bytes")"
      echo "REFUSED: the existing stream $name has max_bytes and max_msgs_per_subject '$limits'," \
           "not '$expected_bytes $expected_per_subject'. This script changes no live stream." \
           "To change it, run 'nats stream edit $name --max-bytes $remedy_bytes" \
           "--max-msgs-per-subject $expected_per_subject' with the provisioner creds, then run this script again." \
           "A smaller limit removes the oldest records." >&2
      return 1
    fi
  fi
}

if prov_nats stream info "$DECISIONS_STREAM_NAME" >/dev/null 2>&1; then
  check_stream_shape "$DECISIONS_STREAM_NAME" "$DECISIONS_SUBJECTS"
  echo "stream $DECISIONS_STREAM_NAME already exists; left unchanged"
else
  # This script sets no per-stream limit on the account. The relay also caps max_bytes at the account
  # storage_max_stream_bytes. If an operator adds a per-stream limit, apply the same cap here.
  stream_max_bytes="$(cli_bytes "$DECISIONS_MAX_BYTES")"
  stream_max_msg_size="$(cli_bytes "$DECISIONS_MAX_MSG_SIZE")"
  nats --server "$NATS_URL" --creds "$prov_creds" --inbox-prefix "$GW_DEC_PROVISIONER_INBOX_PREFIX" \
    stream add "$DECISIONS_STREAM_NAME" \
    --subjects "$DECISIONS_SUBJECTS" \
    --storage file \
    --retention limits \
    --max-age "${DECISIONS_MAX_AGE_SECS}s" \
    --max-bytes "$stream_max_bytes" \
    --discard old \
    --dupe-window "${DECISIONS_DUPE_WINDOW_SECS}s" \
    --max-msg-size "$stream_max_msg_size" \
    --replicas 1 \
    --defaults
fi

# The generation bucket (SMA-821). It is the stream KV_GATEWAY_DECISIONS_GEN. `--max-bucket-size` is the flag of
# `nats kv add`; `kv add` has no `--max-bytes`. The relay reads the bucket with DIRECT.GET only, so the stream must
# have allow_direct. `kv add` has no flag for it and sets it by default. MEASURED (SMA-821 final review): this
# script ran twice with PUSH=1 against a `nats:2.10.14` broker in operator mode, with the `nats` and `nsc` CLIs of
# the image `natsio/nats-box:0.20.2` (nsc 2.15.0). `stream info KV_GATEWAY_DECISIONS_GEN` showed allow_direct
# true, and the publisher put and read a key. The second run changed no grant of the publisher.
if nats --server "$NATS_URL" --creds "$prov_creds" --inbox-prefix "$GW_DEC_PROVISIONER_INBOX_PREFIX" kv info "$DECISIONS_GEN_BUCKET" >/dev/null 2>&1; then
  check_stream_shape "KV_$DECISIONS_GEN_BUCKET"
  echo "bucket $DECISIONS_GEN_BUCKET already exists; left unchanged"
else
  gen_max_bytes="$(cli_bytes "$DECISIONS_GEN_MAX_BYTES")"
  nats --server "$NATS_URL" --creds "$prov_creds" --inbox-prefix "$GW_DEC_PROVISIONER_INBOX_PREFIX" \
    kv add "$DECISIONS_GEN_BUCKET" \
    --history 1 \
    --storage file \
    --replicas 1 \
    --max-bucket-size "$gen_max_bytes"
fi

# The stream of the agent call records (SMA-1044). The gateway has no create grant for it, so this script (or the
# stream tool of a deployment) must make it. It is made only when it is absent. An existing stream must have the
# size and the subject limit of `subjects.env`, and this script does not change it.
if prov_nats stream info "$AGENT_CALLS_STREAM_NAME" >/dev/null 2>&1; then
  check_stream_shape "$AGENT_CALLS_STREAM_NAME" "$AGENT_CALLS_SUBJECTS" "$AGENT_CALLS_MAX_BYTES" "$AGENT_CALLS_MAX_MSGS_PER_SUBJECT"
  echo "stream $AGENT_CALLS_STREAM_NAME already exists; left unchanged"
else
  calls_max_bytes="$(cli_bytes "$AGENT_CALLS_MAX_BYTES")"
  calls_max_msg_size="$(cli_bytes "$AGENT_CALLS_MAX_MSG_SIZE")"
  prov_nats stream add "$AGENT_CALLS_STREAM_NAME" \
    --subjects "$AGENT_CALLS_SUBJECTS" \
    --storage file \
    --retention limits \
    --max-age "${AGENT_CALLS_MAX_AGE_SECS}s" \
    --max-bytes "$calls_max_bytes" \
    --max-msgs-per-subject "$AGENT_CALLS_MAX_MSGS_PER_SUBJECT" \
    --discard old \
    --dupe-window "${AGENT_CALLS_DUPE_WINDOW_SECS}s" \
    --max-msg-size "$calls_max_msg_size" \
    --replicas 1 \
    --defaults
fi

echo "provisioned. Deploy gateway-decision-publisher.creds with the gateway."
echo "Deploy gateway-agent-call-publisher.creds with the gateway."
echo "Deploy agent-host-decision-publisher.creds with the agent host."
echo "KEEP gateway-decision-reader.creds and gateway-decision-provisioner.creds OUT of any gateway deployment."
