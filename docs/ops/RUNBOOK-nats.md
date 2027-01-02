# NATS RUNBOOK — permissions, TLS and credentials (SMA-493)

Operator-facing reference for the `PAIGASUS_IAM` NATS account: the dedicated identities, subject
permissions, mandatory TLS, and credential rotation `paigasus-iam`'s outbox publisher
(`[outbox.publisher].backend = "nats"`, SMA-471) authenticates against. This document is
symptom-first — what you see, why, and what to do — written for someone already under pressure.
For the *design rationale* behind a specific grant (why the publisher needs a `subscribe` grant at
all, why a pull consumer can't be narrowed by permissions, what a JetStream domain changes), see
[`ops/nats/permissions.md`](../../ops/nats/permissions.md); for provisioning mechanics (`nsc`,
`provision.sh`, the two-pass run order), see [`ops/nats/README.md`](../../ops/nats/README.md).
This runbook does not repeat either — it points at them.

For the boot-time failure modes that have nothing to do with permissions or TLS (an unreachable
broker, a drifted `IAM_EVENTS` stream config), see `RUNBOOK-observability.md`'s ["NATS backend:
boot hard-fails…"](./RUNBOOK-observability.md#nats-backend-boot-hard-fails-on-an-unreachable-broker-or-a-drifted-stream-sma-471)
section instead.

**Read this before anything else below**: a denied publish does not look like a permissions error.
It looks like nothing at all — a slow, then failed, timeout. That single fact is why this document
exists, and §1/§2 are both variations of it.

The account holds exactly three identities — `iam-publisher` (deployed with the outbox relay),
`gateway-consumer` (SMA-492, deployed with the AI Gateway), and `iam-provisioner` (operator
tooling only, **never** deployed with a running service — see `permissions.md` §9). All three are
minted by `provision.sh` with **non-expiring** user JWTs by default: rotation stays available (the
service re-reads its `.creds` on every connection attempt, §5 below), it is simply not forced on a
schedule. An operator who does set `--expiry` when minting a user takes on monitoring the approach
of that expiry by hand — nothing in this stack alerts on it.

---

## 1. A denied publish looks like a timeout, not an error

**Symptom.** `event_outbox` rows fail to publish and retry across relay ticks;
`IamOutboxPublishFailures` (`RUNBOOK-observability.md` §4) fires when publishes keep failing for
about 90 s or more, and before that, `iam_nats_publish_duration_seconds`'s p99 (§2.2 of the same doc) creeps up
toward `[outbox.publisher].publish_timeout_secs` (default `2`). Nothing on the HTTP/gRPC surface
looks unhealthy — `/healthz`/`/readyz` do not gate on NATS after boot.

**Cause.** NATS evaluates and reports a publish permission violation **asynchronously**: the
broker sends `-ERR 'Permissions Violation for Publish to "<subject>"'` on the connection itself,
not as a reply to the specific request that triggered it. `NatsEventPublisher`'s ack-await
therefore has no reply to receive, and after `publish_timeout_secs` it fails as an ordinary
timeout (`NatsPublisherError::Publish`) — nothing at that call site distinguishes "the broker
refused this" from "the broker is merely slow" (`nats_publisher.rs`'s module doc, D9). This is the
single most likely misconfiguration in the whole design, and it presents as latency, not failure.

**Remediation.**
1. Grep the service log for `nats server error` — `NatsEventPublisher::connect`'s `event_callback`
   logs every `Event::ServerError` at `error` level with the broker's verbatim text, which names
   the refused subject: `nats server error: -ERR 'Permissions Violation for Publish to
   "iam.something"'`.
2. Cross-reference `IamOutboxPublishFailures` and the affected rows' `event_outbox.last_error`
   (`RUNBOOK-observability.md` §4) to confirm timing and scope.
3. Add the refused subject to the right identity's `PUBLISHER_PUB` / `CONSUMER_PUB` /
   `PROVISIONER_PUB` list in `ops/nats/subjects.env`. Keep `ops/nats/test/accounts.conf.tmpl` in
   sync — `check-subjects.sh` fails CI the instant the two disagree — then re-mint the widened
   grant and redeliver it (`nsc edit user`, `nsc generate creds`; see [`ops/nats/README.md`
   §"Widening an existing user's grant"](../../ops/nats/README.md#widening-an-existing-users-grant)
   for the exact commands and for which users a re-run of `provision.sh` is a silent no-op). A live
   connection carries the permission set from its original `CONNECT`, so the affected service needs
   to reconnect (restart it, or wait for its own reconnect) before the wider grant takes effect.

## 2. Every publish times out and the log names an `_INBOX` subscription — the inbox-prefix mismatch

**Symptom.** Identical to §1 from the outside — publishes time out, `IamOutboxPublishFailures`
fires, `iam_nats_publish_duration_seconds` creeps toward `publish_timeout_secs` — but the
`nats server error` line names a **subscription**, not a publish: `Permissions Violation for
Subscription to "_INBOX.…"`. The broker sends it when it refuses the subscription, not for each
publish. So look for it from the last connect or permission change, not only near the failed
publishes (measured on nats-server 2.15.3).

**Cause.** `[outbox.publisher].inbox_prefix` does not match the connecting identity's `subscribe`
grant. A JetStream publish is a request/reply under the hood: the client publishes, then waits for
the broker's `PubAck` on its own inbox. That inbox subscription is scoped by
`ConnectOptions::custom_inbox_prefix`, which `inbox_prefix` feeds directly (`config.rs`). Left
unset, async-nats falls back to its library default `_INBOX`, which matches **none** of
`subjects.env`'s three grants (`_INBOX_IAM_PUB`, `_INBOX_GW`, `_INBOX_PROV`). The broker
accepts the publish, but the ack has nowhere to land, so the publish itself fails as an ordinary
timeout with no mention of permissions. Only the `event_callback` line above names the cause.

**Remediation.**
1. Confirm `[outbox.publisher].inbox_prefix` is set and matches the deploying identity's prefix in
   `ops/nats/subjects.env` exactly — `_INBOX_IAM_PUB` for `iam-publisher`, `_INBOX_GW` for
   `gateway-consumer`, `_INBOX_PROV` for `iam-provisioner`. Do not include the trailing `.>` in the
   config value; async-nats appends the reply suffix itself.
2. Fix whichever side is wrong (config or account grant) and restart or let the service reconnect.
3. Do not "fix" this by widening the grant to a shared `_INBOX.>` — that reopens the exact
   cross-identity inbox read `permissions.md` §7 and its test
   (`neither_service_identity_can_subscribe_to_the_others_inbox`, `tests/nats_permissions.rs`)
   exist to close. Each identity keeps its own prefix; only the config's `inbox_prefix` changes.

At boot, the same mismatch fails the boot instead, because `connect` also waits for a reply on that
inbox: see §3.

## 3. Boot fails with `jetstream stream IAM_EVENTS could not be ensured`

**Symptom.** The process exits nonzero at boot, after its listeners bind and before it becomes
ready: `/readyz` answers `503` for a short time, then `CrashLoopBackOff` under an orchestrator (see
`RUNBOOK-observability.md`'s "NATS backend: boot hard-fails…" section for the general shape of
this). The log line `boot failed after the listeners were bound; draining` names the stream in its
`error` field: `jetstream stream IAM_EVENTS could not be ensured` (`NatsPublisherError::Ensure`).

**Cause.** `NatsEventPublisher::connect` establishes the stream by probing
`$JS.API.STREAM.INFO.IAM_EVENTS` first and falling through to `$JS.API.STREAM.CREATE.IAM_EVENTS`
only on a 404 (`get_or_create_stream`). If the connecting identity's `publish` grant is missing the
`STREAM.INFO` subject, the broker refuses the probe outright as a permissions violation instead of
answering with a 404 — `get_or_create_stream` never reaches its create path at all, so a missing
`STREAM.INFO` grant and a missing `STREAM.CREATE` grant produce the identical `Ensure` error.

Other causes produce the same `error` field. Read the `Caused by:` text on stderr, and the
`nats server error` line that comes before the boot failure in the log. The
third row comes from the source; the others were measured on nats-server 2.15.3.

| `Caused by:` | `nats server error` line | Cause |
|---|---|---|
| `jetstream request timed out` | `Permissions Violation for Publish to "$JS.API.STREAM.…"` | A missing grant: the remediation below |
| `jetstream request timed out` | `Permissions Violation for Subscription to "_INBOX…"` | `inbox_prefix` does not match the `subscribe` grant: the remediation of §2 |
| `jetstream request timed out` | none | The broker did not answer within `publish_timeout_secs`: check the health of the broker |
| `jetstream unavailable` | none | Nothing answers the JetStream API: check that JetStream is enabled on the server |
| `jetstream error: … (code …, error code …)` | none | The broker names the reason, e.g. `JetStream not enabled for account` or `insufficient storage resources available`: check the JetStream limits of the account (§7) |

**Remediation for a missing grant.** Confirm the connecting identity's `publish` grant carries **both**
`$JS.API.STREAM.INFO.IAM_EVENTS` and `$JS.API.STREAM.CREATE.IAM_EVENTS` — for `iam-publisher` this
is `PUBLISHER_PUB` in `ops/nats/subjects.env`, and both are required together, since the INFO probe
is what has to succeed before the CREATE fallback is ever reached. Fix `subjects.env`, keep the
test fixture in sync, re-provision, and restart. This is never transient: restarting the pod
without changing the grant reproduces the identical failure every time.

## 4. Boot fails naming the credentials file

**Symptom.** Same boot-time failure as §3, but the log names the credentials file:
`nats credentials file <path> could not be loaded` or `nats credentials file <path> could not be
parsed`.

**Cause.** A valid credential file has two labelled, properly-terminated blocks — a
`-----BEGIN NATS USER JWT-----` … `------END NATS USER JWT------` block and a
`-----BEGIN USER NKEY SEED-----` … `------END USER NKEY SEED------` block — exactly what `nsc
generate creds` produces. The loader also accepts a bare seed-only file: just the `USER NKEY SEED`
block, no JWT block, for nkey-only authentication (`creds.rs`'s module doc). Two deliberately
distinct error variants (`nats_publisher.rs`), split because "the file is missing" and "the file is
not what you think it is" have different remediations:

- `NatsPublisherError::Credentials` — the file could not be **read**: absent, wrong permissions, an
  unmounted volume. Wraps the underlying `io::Error`.
- `NatsPublisherError::CredentialsParse` — the file **was** read but is not a valid `.creds`:
  neither `-----BEGIN USER NKEY SEED-----` was found (`CredsError::MissingSeed`) nor, if a JWT
  block was opened, its matching `END NATS USER JWT` marker (`CredsError::MissingJwt`), or the seed
  present doesn't parse as a valid nkey (`CredsError::BadSeed`). This loader is deliberately
  stricter than async-nats' own parser — it keys on the block **labels**, not "whichever two dashed
  blocks appear first" — so a reordered or mislabelled file fails loudly instead of being silently
  misread as something else (`creds.rs`'s module doc).

**Remediation.** For `Credentials`, check the mount first — path exists, permissions, the volume
actually attached — before assuming the credential itself is bad. For `CredentialsParse`, open the
file and confirm both blocks are present and each properly closed; `nsc generate creds` always
produces this exact two-block shape, so a hand-edited or partially-copied file is the usual cause.
Both are re-read fresh on every connection attempt (D8), so once the file is fixed, the next
connection attempt (or a restart) picks it up with no code change.

## 5. Reconnects fail right after a credential rotation

**Symptom.** A previously-healthy connection stops reconnecting cleanly immediately after a
`.creds` file is rotated: `iam_nats_connected` (`RUNBOOK-observability.md` §2.2) drops and stays at
`0`, and the log carries either `auth callback failed` (logged directly by async-nats, wrapping the
same `Credentials`/`CredentialsParse`-shaped text as §4 — "...could not be read: ..." or "...is
malformed: ...") or a broker-side authorization refusal.

**Cause.** `NatsEventPublisher::connect` installs an auth **callback** rather than
`ConnectOptions::with_credentials_file`, specifically so the credential is re-read from disk on
**every** connection attempt rather than cached from the first — that is what makes rotation
possible without a restart (D8). It cuts both ways: a reconnect failure right after a rotation
means the *new* file is the problem, not the old one. Two distinct causes produce the two log
shapes above: the new file itself is malformed (the callback fails before the broker ever
evaluates the credential — see §4's two variants), or the file parses fine but its user has been
removed from `PAIGASUS_IAM` (the JWT is well-formed, but the account no longer recognizes it, and
the broker refuses the authentication).

**Remediation.** Roll back to the previous, known-good `.creds` file — no restart needed either
way, since the very next connection attempt re-reads whatever is on disk. Then re-mint the intended
credential correctly (`nsc generate creds`) and confirm its user still exists in the account before
redeploying it. **How the file is delivered matters as much as its content**: replace it via
atomic replacement — a Kubernetes `Secret` volume's symlink swap, or a hand-rolled temp-file +
`rename(2)` over the target path — never a truncate-and-rewrite in place, which opens a window
where a reconnect racing the rewrite reads a partially-written, unparseable file and fails for a
reason that has nothing to do with the credential's actual validity (`permissions.md` §8).

## 6. TLS handshake fails after the broker's certificate changes

**Symptom.** Every connection attempt fails with a bare TLS/certificate-verification error — no
permissions violation, no authentication error, just a handshake failure — starting right after the
broker's certificate (or its issuing CA) changed.

**Cause.** `[outbox.publisher].root_ca_bundle` **replaces** the system trust store; it does not
extend it. Once any bundle is configured, async-nats assigns exactly the certificates named in that
file instead of also loading the OS trust store (`config.rs`'s field doc; `permissions.md` §6). A
deployment that names only its private CA and then moves the broker behind a publicly-trusted
certificate — or the reverse — loses **all** trust it wasn't already holding in that one file. This
is a total outage, not a partial one, and the bare handshake failure it presents as points nowhere
near the actual cause.

**Remediation.** If the broker now presents a certificate from a CA not already in the bundle,
concatenate the new CA into that same file — there is no way to layer multiple `root_ca_bundle`
values; one file must carry every CA the client needs to trust. If the broker moved to a
publicly-trusted certificate, unset the field entirely to fall back to the system trust store. The
bundle is re-read on every connection attempt, exactly like the credential (D7), so once the file
is fixed no restart is needed.

## 7. Publishes fail with `insufficient resources`

**Symptom.** Publishes start failing broker-side with `insufficient resources` — distinct from a
permissions violation or a timeout: the connection is healthy and the subject is permitted, but
JetStream itself refuses the write.

**Cause.** The `PAIGASUS_IAM` account's JetStream disk-storage limit — set by `provision.sh`'s
`nsc edit account --js-disk-storage` (10 GiB / `10737418240` bytes by default) — has been reached.
This is an **account-level** ceiling, independent of `IAM_EVENTS`'s own `max_age_secs`: the stream
can be well within its own configured retention window and still hit the account limit if
`max_age_secs` is generous (or `0`, unlimited) relative to what the account was provisioned with.

**Remediation.** Either raise the account's JetStream limit (`nsc edit account --js-disk-storage
<bytes>`, then `nsc push`) or shorten `[outbox.publisher].max_age_secs` so the stream ages out
messages before it can grow to fill the account limit. Do not run with `max_age_secs = 0` unless
the account limit is generous enough to absorb genuinely unbounded growth — `NatsEventPublisher::
connect` already warns at startup when `max_age_secs = 0` for exactly this reason.

## 8. A JetStream domain reshapes every `$JS.*` grant

**Symptom.** Not a live incident on its own — a planning note for the day someone introduces a
JetStream domain (for cross-account or leaf-node bridging). The moment a domain is turned on, every
existing `$JS.*` grant across all three identities silently stops matching, and every publish, ack,
and pull starts failing permission checks simultaneously.

**Cause.** Today's deployment sets no `domain` anywhere (`permissions.md` §5). Introducing one
moves the JetStream API prefix from `$JS.API.…` to **`$JS.<domain>.API.…`** — so, for example,
`$JS.API.STREAM.INFO.IAM_EVENTS` becomes `$JS.<domain>.API.STREAM.INFO.IAM_EVENTS` — and moves the
ack-publish subject from `$JS.ACK.<stream>.<consumer>.>` to **`$JS.ACK.<domain>.<account-hash>.
<stream>.<consumer>.>`**. Every `$JS.API.*` grant and `gateway-consumer`'s `$JS.ACK.*` grant in
`ops/nats/subjects.env` needs the new segments spliced in.

**Remediation.** Do not pre-emptively widen these grants "just in case" — an unused wildcard
segment loosens every grant beyond what the undomained deployment needs today. When a domain is
actually introduced, rewrite `subjects.env` and `test/accounts.conf.tmpl` together, in the same
commit that turns the domain on, and let `check-subjects.sh` confirm the two didn't drift apart.
See `ops/nats/permissions.md` §5 for the exact widened forms.

## 9. The gateway tool-policy cache does not get invalidation events

**Symptom.** A tenant changes a tool policy, but the gateway keeps the old decision until the next
timed refresh (`tool_policy.refresh_secs`). The log has one line: `tool-policy NATS server error`.
No metric counts this fault.

**Cause.** The gateway uses a core subscription (not JetStream) on `iam.policy.>` to drop a cached
policy early (SMA-752). The `gateway-consumer` identity needs a subscribe grant for `iam.policy.>`.
`ops/nats/subjects.env` now has this grant. A deployment that did not apply it gets a
`ServerError` (permissions violation) from the server. The gateway still works. It only loses the
early invalidation.

**Remediation.** You do not need a run of `ops/nats/provision.sh` for this. Edit the existing user,
so that it gets only the new grant. (Since SMA-1175 a run of the script also adds the grants of
`gateway-consumer`.)

The file holds the user's private NKEY seed. Set `umask 077` before you write it, as
`ops/nats/provision.sh` does. Set `OUT_DIR` to the directory for the new file. The default of the
script is `ops/nats/out`. Run the commands from the repository root.

```bash
OUT_DIR="${OUT_DIR:-ops/nats/out}"
umask 077
mkdir -p "$OUT_DIR"
nsc edit user --account PAIGASUS_IAM --name gateway-consumer --allow-sub 'iam.policy.>'
nsc generate creds --account PAIGASUS_IAM --name gateway-consumer > "$OUT_DIR/gateway-consumer.creds"
chmod 600 "$OUT_DIR/gateway-consumer.creds"
```

Deploy the new `gateway-consumer.creds` with the gateway. Then restart the gateway: the server
reads the permissions from the user JWT when the client connects. Check that the log has no new
`ServerError` line. Do not look for a metric: none exists.

**The agent host (SMA-793).** The `agent-host-consumer` identity now also subscribes to
`iam.agent_policy.>`, the agent policy events. For an existing user, `ops/nats/provision.sh` runs
`nsc edit user`, and that re-issues the user JWT. After this upgrade, deploy the new
`agent-host-consumer.creds` with the agent host, then restart the agent host. Until then the server
refuses the subscription to the policy events. The agent host still works, but a policy change has an
effect only at the next 30 s refresh of its policy cache.

---

## 10. The gateway decision log: account, stream and identities (SMA-755)

The gateway tool decision log keeps its events in the stream `GATEWAY_DECISIONS` in the account
`PAIGASUS_GATEWAY`. The account is separate from `PAIGASUS_IAM`, so a full decision stream cannot
stop `IAM_EVENTS`. The reasons for each grant are in
[`ops/nats/permissions.md`](../../ops/nats/permissions.md) §11.

**Identities.**

| identity | use | deploy it? |
|---|---|---|
| `gateway-decision-publisher` | the gateway relay | yes, with the gateway (`[decision_log.nats] creds_file`) |
| `gateway-decision-reader` | the export CLI | **never** with the gateway; give it to the person who runs the export |
| `gateway-decision-exporter` | the gateway export route | **yes**, with the gateway, as `[decision_log.export] creds_file` |
| `gateway-decision-provisioner` | makes the stream | **never**; an operator artifact |
| `agent-host-decision-publisher` | the agent host decision recorder (SMA-793) | **yes**, with the agent host only; it writes `gateway.decision.<org>.agent` and nothing else. It cannot create the `GATEWAY_DECISIONS` stream: the gateway relay or an operator must create it first, or the agent host boot probe fails |
| `gateway-agent-call-publisher` | the gateway relay of the agent call records (SMA-1044, §11) | yes, with the gateway (`[agents.call_log.nats] creds_file`). It publishes `gateway.agent_call.>` and `$JS.API.STREAM.INFO.GATEWAY_AGENT_CALLS`, and it subscribes `_INBOX_GW_CALL.>`. It cannot make or read a stream |

**Stream.** Name `GATEWAY_DECISIONS`, subjects `gateway.decision.>`, file storage, retention
limits, `max-age` 30 days, `max-bytes` 90 % of the account disk, `discard old`, duplicate window
120 s, max message size 65 536, 1 replica. The values are in `ops/nats/subjects.env`. The relay makes
the same stream if it is absent, and it warns about a drift but does not change a stream that exists.

**Sizing.** The stream gets 90 % of the account disk (`max-bytes`), not the full disk. So
`disk = peak decisions per second x average event bytes x 86 400 x 30 / 0.9`. At 600 bytes per event,
the default disk of 20 GiB gives a stream of 19 327 352 832 bytes. That holds about 12.4 decisions per
second, sustained, for 30 days. At 13 decisions per second, `discard old` removes events before 30 days.
For more traffic, set `DECISIONS_ACCOUNT_DISK_BYTES` before you run `provision-decisions.sh`, or
accept that `discard old` keeps fewer days.

**Existing deployment: change `DECISIONS_ACCOUNT_DISK_BYTES`.** The script changes only the account limit.
It does not change a stream that exists. It also compares the size of `GATEWAY_AGENT_CALLS` (5 % of the
disk, §11) with the live stream. If they differ, the script exits 1 and changes no stream. Under
`provision.sh`, the parent script stops too. So edit the two streams yourself.

The `nats` CLI refuses a number with no unit. Write each value in MiB with the unit `MB`, rounded down:

- `GATEWAY_DECISIONS`: 90 % of the new disk.
- `GATEWAY_AGENT_CALLS`: 5 % of the new disk. This value must be exact, or the script refuses the stream.

The two edit commands use the provisioner identity:

```bash
nats --server "$NATS_URL" --creds "$OUT_DIR/gateway-decision-provisioner.creds" --inbox-prefix _INBOX_GW_PROV \
  stream edit GATEWAY_DECISIONS --max-bytes <90 % of the disk in MiB>MB
nats --server "$NATS_URL" --creds "$OUT_DIR/gateway-decision-provisioner.creds" --inbox-prefix _INBOX_GW_PROV \
  stream edit GATEWAY_AGENT_CALLS --max-bytes <5 % of the disk, full MiB>MB
```

- **A larger disk.** 1. Run `PUSH=1 provision-decisions.sh` with the new value. It raises the account limit and
  then refuses the call stream (exit 1). 2. Edit the two streams. 3. Run the script again with the same value.
  It must exit 0.
- **A smaller disk.** 1. Edit the two streams first. A smaller limit removes the oldest records. 2. Run
  `PUSH=1 provision-decisions.sh` with the new value. If you lower the account limit first, the broker refuses
  each edit with `insufficient storage resources available`. Then run the script with the old value, and start
  again.

If the new `max-bytes` of `GATEWAY_DECISIONS` differs from the value of the relay, the relay logs a `max_bytes`
drift warning. The value of the relay is 90 % of the account disk and never above 19 327 352 832 bytes. With a
larger disk, this warning is expected.

**The relay and the account limit.** Before the relay makes or checks `GATEWAY_DECISIONS`, it reads the account
storage limit with `$JS.API.INFO`. It sets `max-bytes` to 90 % of that limit, the rule of `subjects.env`, when
that is below the default of 19 327 352 832 bytes. With no limit, or a larger one, it uses the default. If the
account also has a per-stream limit (`storage_max_stream_bytes`, untiered or in the tier `R1`), the value is
never above that limit, because the broker refuses a stream above it too. So a
smaller `DECISIONS_ACCOUNT_DISK_BYTES` does not make the broker refuse the create, and a stream that
`provision-decisions.sh` made for that limit is not a drift. If the query fails, the relay logs
`the relay cannot read the account limits; it uses the default max_bytes` and uses the default. A publisher user
that was made before the `$JS.API.INFO` grant does not have it: add it with `nsc edit user --account
PAIGASUS_GATEWAY --name gateway-decision-publisher --allow-pub '$JS.API.INFO'` (§9 shows the pattern). Without it, each stream check waits for the request timeout, and the broker reports a permission
violation, which the relay logs as `the decision-log NATS publisher has no permission to publish`.

**Provision.** `ops/nats/provision-decisions.sh` takes the inputs of `provision.sh` (`OPERATOR`,
`OUT_DIR`, `NATS_URL`, `PUSH`). It is safe to run again. Without `PUSH=1` it makes the account, the
users and the creds files. With `PUSH=1` it pushes the account, and makes the stream only if
`nats stream info` finds none. An existing user keeps its old permissions: use `nsc edit user` to
change one (§9 shows the pattern). `provision.sh` calls the script for a new environment.

**Rollout order.** 1. Provision (the script above). 2. Deploy `gateway-decision-publisher.creds`
with the gateway and set `[decision_log.nats]`. 3. Set `[decision_log] enabled = true`. Events wait
in Redis until the relay can publish.

**Turn on the trace export route (SMA-802).** The route reads the stream with the user
`gateway-decision-exporter`. Do the steps in this order.

1. Deploy the IAM service first. Every IAM replica must run the new version before the gateway
   serves the route. The route writes an audit row for each export, and an old IAM replica does not
   know the action.
2. On an existing account, run `ops/nats/provision-decisions.sh` again with `PUSH=1`. It makes the
   user `gateway-decision-exporter` and its creds file. It also raises `--js-consumer` from 16 to 32,
   because each export makes one short-lived consumer.
3. Deploy `gateway-decision-exporter.creds` with the gateway.
4. Set `[decision_log.export]` in the gateway config. `gateway.toml.example` shows the keys. The
   route is on when the table is present. It does not need `[decision_log] enabled = true`.
5. Restart the gateway. Use an `org_admin` token to call
   `GET /v1/decisions/trace?since=<RFC 3339 start>&until=<RFC 3339 end>`. Both bounds are required.
   Example: `since=2026-11-30T00:00:00Z&until=2026-11-30T01:00:00Z`. A call without both bounds
   returns a range refusal. This refusal does not mean that the rollout failed.

**Operator rules.**

- The reader creds are never deployed with the gateway. The provisioner creds are an operator artifact.
- The exporter creds go with the gateway. Revoke them separately from the reader creds.
- Write access to the Redis of the decision log equals write access to the decision log. Protect it as
  you protect the log.
- Use Redis 7.0 or later with `maxmemory-policy noeviction` and `appendonly yes`. Use a Redis instance
  apart from the limits store.
- The gateway hosts need NTP. A clock skew of a few seconds can put two calls in the wrong order.
- Keep an old `digest_key` for 30 days after a rotation, the same as the stream retention. Without it,
  you cannot check an old event.

---

## 11. The gateway agent call records: account, stream and identity (SMA-1044)

The gateway keeps one record for each call to an external agent in the stream `GATEWAY_AGENT_CALLS` in the
account `PAIGASUS_GATEWAY`. The record, the settings, the rollout and the rollback are in
[`RUNBOOK-external-agents.md`, section 8](RUNBOOK-external-agents.md#8-the-call-record). The grants are in
[`ops/nats/permissions.md`](../../ops/nats/permissions.md) §11.2.

**The account.** It permits 3 streams: `GATEWAY_DECISIONS`, the stream of the generation bucket and
`GATEWAY_AGENT_CALLS`.

**The user.** `gateway-agent-call-publisher` (§10). Its creds file is `gateway-agent-call-publisher.creds`.
Only a creds file gives credentials: the gateway does not use a `user:password` part of
`agents.call_log.nats.url` for the sign-in.

**The stream.** Only an operator tool makes it: `ops/nats/provision-decisions.sh`, or the stream tool of a
deployment. The gateway has no create grant and never makes it.

| Value | `GATEWAY_AGENT_CALLS` |
|---|---|
| Subjects | `gateway.agent_call.>` (`gateway.agent_call.<org>` and `gateway.agent_call._none`) |
| Retention, storage | limits, file, 1 replica, discard old |
| Maximum age | 30 days |
| Maximum bytes | 5 % of the account disk, down to a full MiB (1 GiB with the default disk of 20 GiB) |
| Maximum messages for each subject | 500000 |
| Duplicate window | 120 s |
| Maximum message size | 16 KiB |

**What the script does with an existing call stream.** It changes nothing. It refuses (exit 1) a stream that
is a mirror or has sources, and a stream with other subjects, another `max_bytes` or another limit for each
subject. The message names the edit command. The relay only warns about a difference, and it does not compare
`max_bytes` or the number of replicas.

**Size.** A typical record is about 0.8 KiB (785 bytes). A record at the field limits is about 3.5 KiB (3623
bytes). The 1 GiB stream holds about 1.4 million typical records. The limit of 500000 messages for each subject
decreases the harm that one org can do to the others. It does not isolate the orgs. Three full subjects are
larger than the stream, and one org with records at the limits can fill it. `_none` is one subject, and each
signed-in person can write to it. At a size limit, the stream removes the oldest records of all orgs. 1 GiB
holds 30 days only below about 0.5 calls for each second, for all orgs together, refused calls included.
The drop alert and the stalled-relay alert do not show this case.

**Grant changes.** A creds file holds the grants of its user. After `nsc edit user` or a new run of the script,
deploy the new `gateway-agent-call-publisher.creds` with the gateway, and then restart the gateway.

**Redis.** The records wait in the Redis stream `<key_prefix>:agent_calls` until the relay publishes them. These
rules apply also to a Redis that only this lane uses:

- Use Redis 7.0 or later with `maxmemory-policy noeviction` and `appendonly yes`.
- Use a Redis instance apart from the limits store.
- Write access to this Redis equals write access to the records. Protect it as you protect the records.
- The script that makes the consumer group also writes the key `<key_prefix>:agent_calls:gen`. The lane does not
  use its value.
- Plan memory for a full backlog of `stream_max_len` records (100000 by default): about 80 MB of typical
  records, and about 360 MB of records at the field limits. Redis needs more for its own structures.

## 12. The route change event of the external agents (SMA-1175)

The agent host publishes `agents.route.changed` with the identity `agent-host-consumer`. The gateway
subscribes to it with the identity `gateway-consumer`. Both are in the account `PAIGASUS_IAM`
([`permissions.md`](../../ops/nats/permissions.md) §3.2).

**The order of an upgrade.**

1. The new grants and credentials.
2. The agent host (with the egress sidecar).
3. The gateway.

**The grants of users that exist.** A run of `ops/nats/provision.sh` adds them: it runs
`nsc edit user` for `gateway-consumer` and for `agent-host-consumer`. To add them by hand, run these
commands from the repository root. `OUT_DIR` and `umask 077` are as in §9. The changed script
and the two `nsc edit user` commands were not run against `nsc` in this change (SMA-1175).

```bash
OUT_DIR="${OUT_DIR:-ops/nats/out}"
umask 077
mkdir -p "$OUT_DIR"
nsc edit user --account PAIGASUS_IAM --name agent-host-consumer --allow-pub 'agents.route.changed'
nsc edit user --account PAIGASUS_IAM --name gateway-consumer --allow-sub 'agents.route.changed'
for name in agent-host-consumer gateway-consumer; do
  nsc generate creds --account PAIGASUS_IAM --name "$name" > "$OUT_DIR/$name.creds"
  chmod 600 "$OUT_DIR/$name.creds"
done
```

Deploy the new `agent-host-consumer.creds` with the agent host and the new `gateway-consumer.creds`
with the gateway. A connection holds the permissions of its user JWT from the time of the connect, so
restart each service after its new file is in place.

**A grant is missing.** No write fails and no request fails. The gateway finds each change at its
next pull, at most 30 s later. The signs are:

- The agent host has no publish grant: its log has `the NATS server reported an error`. The counter
  `agent_host_agent_route_events_total` still counts `published`, because that result means that the
  host handed the event to the NATS client.
- The gateway has no subscribe grant: the server refuses the subscription and reports the error on
  the connection. No event arrives.

A deployment where the agent host has no `[nats]` section, or the gateway has no `[iam_events.nats]`
section, has no event. It does not need these grants. The times with and without the event are in
[`RUNBOOK-external-agents.md` section 6](RUNBOOK-external-agents.md#how-a-change-reaches-the-gateway).
