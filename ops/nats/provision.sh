#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Provisions one environment's NATS account, users, stream and durable consumer (SMA-493).
# Run ONCE per environment, by an operator, from a machine that can reach the broker.
#
# Requires THREE tools — nsc alone cannot do this job:
#   nsc   — mints the operator, accounts, users and .creds files
#   nats  — creates the stream and the filtered durable consumer (a running-server operation)
#   a nats-server that loads the generated resolver config (see step 3 below)
#
# The subject lists come from `subjects.env`; edit them there, never here.
#
# TWO PASSES, because minting identities and getting a broker to recognize them are genuinely
# separate steps with a manual action (include the resolver config, restart the broker) in
# between: pass one (default, PUSH unset) mints the operator/account/users and generates the
# resolver config, then STOPS. Pass two (PUSH=1) pushes the account to the now-restarted broker
# and only then creates the stream and durable consumer. See the "phase split" comment below for
# why the broker-facing half cannot run on pass one.
set -euo pipefail

# `local -n` (nameref) below needs bash >= 4.3; macOS ships 3.2 as `/bin/bash`. Guard first so an
# operator running this locally gets an actionable message instead of a raw syntax error.
(( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 3) )) || {
  echo "this script needs bash >= 4.3 (macOS ships 3.2 — try: brew install bash)" >&2; exit 1; }

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=/dev/null
source "$here/subjects.env"

OPERATOR="${OPERATOR:-paigasus}"
OUT_DIR="${OUT_DIR:-$here/out}"
NATS_URL="${NATS_URL:?set NATS_URL, e.g. tls://nats.internal:4222}"

# Restrict the creation mode of everything below (the .creds files' JWT + nkey seed included) BEFORE
# anything secret is created — the operator's umask (typically 0644-permissive, e.g. 022) would
# otherwise leave `nsc generate creds`'s redirected output world- or group-readable for the window
# between the shell creating the file and the following `chmod 600` narrowing it. `chmod 600` below
# stays as belt-and-braces.
umask 077

mkdir -p "$OUT_DIR"

# --- 1. Operator + accounts -----------------------------------------------------------------
nsc add operator --name "$OPERATOR" --sys 2>/dev/null || echo "operator $OPERATOR already exists"
nsc add account --name PAIGASUS_IAM 2>/dev/null || echo "account PAIGASUS_IAM already exists"

# Account-level JetStream limits (SMA-493 D1). --js-mem-storage 0 disables memory storage: the
# stream is File-backed (SMA-471 D8) and a memory stream loses everything on a broker restart.
nsc edit account --name PAIGASUS_IAM \
  --js-mem-storage 0 \
  --js-disk-storage 10737418240 \
  --js-streams 4 \
  --js-consumer 32

# --- 2. Users -------------------------------------------------------------------------------
# `nsc add user` takes repeated --allow-pub / --allow-sub flags; the arrays are expanded one
# subject per flag so the lists stay declarative in subjects.env.
add_user() {
  local name="$1"; shift
  local -n pub_ref="$1"; shift
  local -n sub_ref="$1"; shift
  local edit="${1:-}"

  local args=()
  for s in "${pub_ref[@]}"; do args+=(--allow-pub "$s"); done
  for s in "${sub_ref[@]}"; do args+=(--allow-sub "$s"); done

  # No --expiry: a non-expiring user JWT cannot strand a long-running process on a reconnect
  # (SMA-493 §3.1). Rotation stays available — the service re-reads its .creds on every
  # connection attempt (D8) — it is simply not forced on a schedule. An operator who DOES set an
  # expiry takes on monitoring it; nothing here alerts on approaching expiry.
  #
  # Guarded the same way the operator/account calls above are: pass one must be safely
  # re-runnable (and pass two re-runs this same code path before reaching the phase split below),
  # so a user that already exists is not a failure.
  nsc add user --account PAIGASUS_IAM --name "$name" "${args[@]}" 2>/dev/null || echo "user $name already exists"
  # `nsc add user` fails for a user that exists, so that user keeps its old grants. With `edit`, add the
  # grants now. SMA-793 gave `agent-host-consumer` the subscribe grant `iam.agent_policy.>`. SMA-1175
  # gave it the publish grant `agents.route.changed`, and gave `gateway-consumer` the subscribe grant
  # for the same subject. `nsc edit user` only adds grants and is idempotent.
  if [ "$edit" = "edit" ]; then
    nsc edit user --account PAIGASUS_IAM --name "$name" "${args[@]}"
  fi
  nsc generate creds --account PAIGASUS_IAM --name "$name" > "$OUT_DIR/$name.creds"
  chmod 600 "$OUT_DIR/$name.creds"
}

add_user iam-publisher    PUBLISHER_PUB   PUBLISHER_SUB
add_user gateway-consumer CONSUMER_PUB    CONSUMER_SUB edit
add_user agent-host-consumer AGENT_HOST_CONSUMER_PUB AGENT_HOST_CONSUMER_SUB edit
add_user iam-provisioner  PROVISIONER_PUB PROVISIONER_SUB

# --- 2b. The gateway decision-log account (SMA-755) ----------------------------------------------
# A separate account with its own limits and six users. It is a child run of the same bash, with the
# same OPERATOR, OUT_DIR, NATS_URL and PUSH. It is idempotent, so a re-run of this script is safe. On
# pass two (PUSH=1) it also pushes its account and makes the GATEWAY_DECISIONS and GATEWAY_AGENT_CALLS streams. It runs before the
# resolver config below, so that the config holds both accounts.
"${BASH:-bash}" "$here/provision-decisions.sh"

# --- 3. Resolver config -----------------------------------------------------------------------
# The broker needs this stanza to validate the account JWTs minted above. Without it, every
# service authenticates against a server that has never heard of the account.
nsc generate config --nats-resolver > "$OUT_DIR/resolver.conf"

# --- Phase split -------------------------------------------------------------------------------
# Everything below this point talks to a RUNNING broker that must already have the resolver
# config above loaded — `nsc push` and every `nats` CLI call after it authenticate against
# PAIGASUS_IAM, which the broker does not recognize until an operator has included
# $OUT_DIR/resolver.conf in its nats-server.conf and restarted it. On a first (pass-one) run that
# is never true yet, so continuing past this point would just fail against a server that has
# never heard of this account. Stopping here on pass one is deliberate — not a missing step, and
# not something to "simplify" away — it is what makes it safe to hand the operator the resolver
# config, wait for them to install it and restart the broker, and only THEN continue with
# PUSH=1.
if [ "${PUSH:-0}" != "1" ]; then
  echo "include the generated $OUT_DIR/resolver.conf in the broker's nats-server.conf, restart it, then re-run with PUSH=1"
  exit 0
fi

# --- 4. Push + stream + durable (nats CLI, against the running broker) ------------------------
# `nsc push` uploads the account itself; without it the broker still would not recognize
# PAIGASUS_IAM even with the resolver config loaded and the broker restarted.
nsc push --account PAIGASUS_IAM

# The stream config MUST match `PublisherConfig`'s defaults: SMA-471 D7 fails the service's boot
# when an adopted stream is weaker than configured. `storage` is NEVER editable in place, and
# `retention` cannot change to/from `workqueue` either (both rejected outright by the Stream
# Update API) — fixing either kind of drift means deleting the stream, i.e. a maintenance window.
# `duplicate_window`, and a `retention` drift to `interest` (this stream's only other invalid
# state), ARE editable via `nats stream edit` — verified empirically, SMA-493 CodeRabbit round 1.
# See rs/crates/services/paigasus-iam/src/config.rs (`impl Default for PublisherConfig`) and
# ops/nats/permissions.md §10 for the full picture.
nats --server "$NATS_URL" --creds "$OUT_DIR/iam-provisioner.creds" \
  stream add "$STREAM_NAME" \
  --subjects "iam.>" \
  --storage file \
  --retention limits \
  --dupe-window 1h \
  --max-age 7d \
  --replicas 1 \
  --discard old \
  --max-msgs=-1 --max-bytes=-1 --max-msg-size=-1 --max-msgs-per-subject=-1 \
  --no-allow-rollup --no-deny-delete --no-deny-purge --defaults

# The durable carries the subject filter, because a pull consumer's permissions cannot (D5).
# `--filter` is REPEATABLE (natscli's StringsVar), not comma-splitting — comma-splitting only
# happens on the interactive prompt path, which `--filter` on the command line skips entirely. A
# single comma-joined value would be accepted as ONE literal filter subject containing commas,
# which starts with `iam.` (so it passes the stream's subject-overlap check with no error) and
# then matches no real event subject ever again — the consumer looks healthy and silently
# delivers nothing. Pass one `--filter` per subject, the same pattern `add_user` above uses for
# `--allow-pub`/`--allow-sub`. Do NOT collapse this back into a comma-joined string.
filter_args=()
for s in "${CONSUMER_FILTER_SUBJECTS[@]}"; do filter_args+=(--filter "$s"); done
nats --server "$NATS_URL" --creds "$OUT_DIR/iam-provisioner.creds" \
  consumer add "$STREAM_NAME" "$DURABLE_NAME" \
  --pull "${filter_args[@]}" \
  --ack explicit \
  --deliver all \
  --max-deliver 5 \
  --defaults

# The agent host's durable (SMA-787 §9.2). The host never creates a stream or a consumer, so the
# operator makes this durable here. Each flag has a reason:
#   --pull            the host fetches batches; no push delivery, no deliver subject.
#   --ack explicit    the host acks each message after its handler ran; no ack, no progress.
#   --deliver new     a new durable reads only events from now on. The host does not replay history.
#   --max-deliver=-1  unlimited redelivery. A failed message must not drop out of the inbox. The
#                     `=` form is needed because natscli reads `-1` as a flag otherwise.
#   --wait 30s        the ack wait. A message with no ack in 30 s is redelivered.
# One `--filter` per subject, never comma-joined (see the gateway durable above).
agent_filter_args=()
for s in "${AGENT_HOST_FILTER_SUBJECTS[@]}"; do agent_filter_args+=(--filter "$s"); done
nats --server "$NATS_URL" --creds "$OUT_DIR/iam-provisioner.creds" \
  consumer add "$STREAM_NAME" "$AGENT_HOST_DURABLE_NAME" \
  --pull "${agent_filter_args[@]}" \
  --ack explicit \
  --deliver new \
  --max-deliver=-1 \
  --wait 30s \
  --defaults

echo "provisioned. Deploy iam-publisher.creds with paigasus-iam, gateway-consumer.creds with the gateway and agent-host-consumer.creds with the agent host."
echo "KEEP iam-provisioner.creds OUT of any deployment — it can create and delete streams."
