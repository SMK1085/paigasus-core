# paigasus-agent-host

The agent host service. This crate holds the configuration, the database migrations, the event
inbox and the HTTP surface of the service. The surface serves `/healthz`, `/readyz` and `/metrics`.
It also serves the event ingress and the agent API when `[iam]` is set. Any other path returns the 404 error envelope.

The agent host needs its own database. A separate schema in a shared database is not supported.

## Configuration

A TOML file `agent-host.toml` and environment variables set the configuration. The environment
prefix is `AGENT_HOST_`. A double underscore sets a nested key, for example
`AGENT_HOST_METRICS__ADDR`. An environment variable overrides the file.

| Key | Environment variable | Default | Meaning |
|---|---|---|---|
| `http_addr` | `AGENT_HOST_HTTP_ADDR` | `0.0.0.0:8086` | Address of the HTTP listener. |
| `grpc_addr` | `AGENT_HOST_GRPC_ADDR` | none | Address of the gRPC listener of the agent API. It needs `[iam]`. Its port must differ from the ports of `http_addr` and `metrics.addr`. |
| `grpc_tls.cert_path` | `AGENT_HOST_GRPC_TLS__CERT_PATH` | none | Certificate of the gRPC listener: a PEM file with the leaf first, then the intermediates. An absolute path. Required when you set `[grpc_tls]`. See "TLS on the gRPC listener". |
| `grpc_tls.key_path` | `AGENT_HOST_GRPC_TLS__KEY_PATH` | none | Private key of that certificate: a PEM file that is not encrypted. An absolute path. Required when you set `[grpc_tls]`. |
| `database_url` | `AGENT_HOST_DATABASE_URL` | none (required) | Postgres connection string. |
| `log_level` | `AGENT_HOST_LOG_LEVEL` | `info` | Log filter. |
| `metrics.enabled` | `AGENT_HOST_METRICS__ENABLED` | `true` | Serve `/metrics`. |
| `metrics.addr` | `AGENT_HOST_METRICS__ADDR` | none | Separate metrics listener. Its port must differ from the port of `http_addr`. |
| `migration.lock_wait_secs` | `AGENT_HOST_MIGRATION__LOCK_WAIT_SECS` | `120` | Seconds to wait for the migration lock. Range 1 to 3600. |
| `worker.enabled` | `AGENT_HOST_WORKER__ENABLED` | `true` | Start the worker pool. `memory.backend = "s3"` needs `false`. |
| `worker.host_fault_pause_after` | `AGENT_HOST_WORKER__HOST_FAULT_PAUSE_AFTER` | `3` | Number of host faults in a row on one key after which that key pauses. The key is the host, or one model. See "The pause after host faults". Range 1 to 100. |
| `worker.host_fault_pause_secs` | `AGENT_HOST_WORKER__HOST_FAULT_PAUSE_SECS` | `30` | Length of the first pause. Each next pause is double, up to 600 seconds. Range 1 to 600. |
| `gateway.base_url` | `AGENT_HOST_GATEWAY__BASE_URL` | none (required in `[gateway]`) | URL of the AI Gateway. The scheme is `https`, or `http` for a loopback host. No user name, password, query or fragment. A path prefix is allowed. |
| `gateway.api_key_file` | `AGENT_HOST_GATEWAY__API_KEY_FILE` | none (required in `[gateway]`) | Path of the file that holds the gateway API key. No config key holds the key. The path has no space at the start or end. |
| `gateway.ca_file` | `AGENT_HOST_GATEWAY__CA_FILE` | none | PEM file of trust anchors. The file REPLACES the platform roots. It must hold every root that the gateway chain needs. |
| `gateway.connect_timeout_ms` | `AGENT_HOST_GATEWAY__CONNECT_TIMEOUT_MS` | `5000` | Time limit to make the connection. Range 100 to 60000. It counts in the run budget rule of `gateway.read_timeout_ms`. |
| `gateway.read_timeout_ms` | `AGENT_HOST_GATEWAY__READ_TIMEOUT_MS` | `60000` | Time limit of each read. Range 1000 to 600000. Three times the sum of `gateway.connect_timeout_ms` and this value, plus two waits of 5000 ms, must be less than `run.timeout_secs` in milliseconds. This check is a lower bound, not a guarantee. See Known limit. |
| `models` | none | none | Removed. The host refuses to start when the file has a `[[models]]` key. The models come from IAM. See the Model gateway section. |
| `lease.ttl_secs` | `AGENT_HOST_LEASE__TTL_SECS` | `30` | Time to live of an inbox lease. Range 3 to 600, and at least 3 times `lease.heartbeat_interval_secs`. |
| `lease.heartbeat_interval_secs` | `AGENT_HOST_LEASE__HEARTBEAT_INTERVAL_SECS` | `10` | Seconds between two lease heartbeats. Range 1 to 200. |
| `claim.batch_limit` | `AGENT_HOST_CLAIM__BATCH_LIMIT` | `20` | Maximum number of events in one claim. Range 1 to 500. |
| `claim.max_attempts` | `AGENT_HOST_CLAIM__MAX_ATTEMPTS` | `5` | Number of attempts after which an event is dead. Range 1 to 100. |
| `claim.thread_ttl_secs` | `AGENT_HOST_CLAIM__THREAD_TTL_SECS` | `86400` | Time to live of a thread. Range 60 to 31536000. |
| `external_agents.max_per_org` | `AGENT_HOST_EXTERNAL_AGENTS__MAX_PER_ORG` | `50` | The most active external agents of one organization. Range 1 to 500. A smaller value archives no agent: it only refuses the next registration. See "External agents". |
| `external_agents.recipient_public_key_file` | `AGENT_HOST_EXTERNAL_AGENTS__RECIPIENT_PUBLIC_KEY_FILE` | none | Absolute path of the file with the public key of the gateway (32 bytes). The host seals the credential of an external agent to this key, and it cannot open the result. The host reads the file again on each seal. A missing file does not stop the start: a write of a credential then fails. With no setting, the host refuses a new or a resealed credential. It can still clear a credential. |
| `external_agents.health_period_secs` | `AGENT_HOST_EXTERNAL_AGENTS__HEALTH_PERIOD_SECS` | `60` | Seconds from the claim of a health probe to the next due time, before the jitter. Range 10 to 3600. |
| `external_agents.claim_secs` | `AGENT_HOST_EXTERNAL_AGENTS__CLAIM_SECS` | `60` | Length of a claim of a probe in seconds. Range 10 to 3600. A value below 53 can end the claim of a detection probe of a slow agent too early. |
| `external_agents.detection_period_secs` | `AGENT_HOST_EXTERNAL_AGENTS__DETECTION_PERIOD_SECS` | `86400` | Seconds from a stored framework detection to the next detection probe, before the jitter. Range 3600 to 604800. |
| `ingress.max_body_bytes` | `AGENT_HOST_INGRESS__MAX_BODY_BYTES` | `262144` | Largest request body of the ingress. Range 1024 to 4194304. |
| `iam.grpc_addr` | `AGENT_HOST_IAM__GRPC_ADDR` | none | Address of the IAM gRPC endpoint. Required when you set `[iam]`. |
| `iam.tls` | `AGENT_HOST_IAM__TLS` | none (required in `[iam]`) | `{ mode = "tls" }` with the optional `ca_cert_path`, `client_cert_path` and `client_key_path`. Or `{ mode = "loopback_insecure" }` for a loopback `iam.grpc_addr` only. A `ca_cert_path` replaces the trust store. Set `client_cert_path` and `client_key_path` together. |
| `iam.call_timeout_ms` | `AGENT_HOST_IAM__CALL_TIMEOUT_MS` | `2000` | Timeout of one IAM call. Range 100 to 30000. With a `[permissions]` section, it must be less than `permissions.decision_timeout_ms`. |
| `mid_run.policy` | `AGENT_HOST_MID_RUN__POLICY` | `queue` | Only `queue` is valid. The service refuses `fold` and `interrupt` at boot. |
| `nats.url` | `AGENT_HOST_NATS__URL` | none | NATS server URL. Required when you set `[nats]`. |
| `nats.creds_file` | `AGENT_HOST_NATS__CREDS_FILE` | none | Credentials file of the `agent-host-consumer` identity. |
| `nats.ca_file` | `AGENT_HOST_NATS__CA_FILE` | none | CA bundle for the NATS TLS link. The bundle replaces the system root certificates. It must hold every root that the server chain needs. |
| `nats.stream` | `AGENT_HOST_NATS__STREAM` | none | Must be `IAM_EVENTS`. |
| `nats.durable` | `AGENT_HOST_NATS__DURABLE` | none | Must be `agent-host-inbox`. |
| `nats.channels` | none (TOML only) | none | List of `[[nats.channels]]` tables. At least one is required. See the NATS section. |
| `memory.backend` | `AGENT_HOST_MEMORY__BACKEND` | `postgres` | Memory store backend: `postgres` or `s3`. A backend switch does not move data. `s3` needs the `memory.s3` section. |
| `memory.caps.max_file_bytes` | `AGENT_HOST_MEMORY__CAPS__MAX_FILE_BYTES` | `65536` | Largest memory file, in bytes. Greater than 0. |
| `memory.caps.max_store_bytes` | `AGENT_HOST_MEMORY__CAPS__MAX_STORE_BYTES` | `1048576` | Largest memory total of a scope, in bytes. Greater than 0. |
| `memory.caps.max_store_files` | `AGENT_HOST_MEMORY__CAPS__MAX_STORE_FILES` | `512` | Largest number of memory files in a scope. Greater than 0. |
| `memory.caps.max_loaded_file_bytes` | `AGENT_HOST_MEMORY__CAPS__MAX_LOADED_FILE_BYTES` | `8192` | The cut of each file that the run start loads into the context. A longer file is cut with a truncation note. `view` does not use it (it cuts at 16,000 characters). Greater than 0, at most `max_file_bytes`. |
| `memory.s3.bucket` | `AGENT_HOST_MEMORY__S3__BUCKET` | none (required) | The bucket. 3 to 63 characters of `a-z`, `0-9`, `.` and `-`. It starts and ends with a letter or digit. It has no `..`. |
| `memory.s3.prefix` | `AGENT_HOST_MEMORY__S3__PREFIX` | none (required) | The key prefix of the store. At most 128 bytes and 8 segments. No empty segment, no leading or trailing `/`. Each segment has 1 to 64 bytes from `A-Z a-z 0-9 . _ -` and does not start with `.`. |
| `memory.s3.region` | `AGENT_HOST_MEMORY__S3__REGION` | `us-east-1` | The region. An `AWS_REGION` variable does not change it. |
| `memory.s3.endpoint` | `AGENT_HOST_MEMORY__S3__ENDPOINT` | not set (AWS) | The URL of an S3-compatible store. Scheme `http` or `https`. No user name, password, query or fragment. An `http` URL needs `allow_http`. |
| `memory.s3.path_style` | `AGENT_HOST_MEMORY__S3__PATH_STYLE` | `true` with an `endpoint` or a bucket name with a `.`, else `false` | Path-style addressing. A bucket name with a `.` does not match the AWS wildcard certificate in virtual-hosted style. With `false` and an `endpoint`, the endpoint must already hold the bucket. |
| `memory.s3.allow_http` | `AGENT_HOST_MEMORY__S3__ALLOW_HTTP` | `false` | Allow an `http` endpoint. Use it for local tests and development only. |
| `memory.s3.extra_ca_bundle_path` | `AGENT_HOST_MEMORY__S3__EXTRA_CA_BUNDLE_PATH` | not set | A PEM file of extra trust anchors. It ADDs to the platform roots. The bundle must hold roots only. The host reads it once at boot. An empty or padded path is refused. |
| `memory.s3.apply_deadline_secs` | `AGENT_HOST_MEMORY__S3__APPLY_DEADLINE_SECS` | `10` | The time limit of one change set. At least 1 and less than `lease.ttl_secs`. |
| `timers.enabled` | `AGENT_HOST_TIMERS__ENABLED` | `true` | Run the scheduler loop. `false` stops only the loop. The tools still work. No range. |
| `timers.poll_interval_secs` | `AGENT_HOST_TIMERS__POLL_INTERVAL_SECS` | `5` | Seconds between two passes. Range: 1 to 300. |
| `timers.pass_limit` | `AGENT_HOST_TIMERS__PASS_LIMIT` | `100` | Most rows that one pass processes. Range: 1 to 1000. |
| `timers.statement_timeout_ms` | `AGENT_HOST_TIMERS__STATEMENT_TIMEOUT_MS` | `5000` | `SET LOCAL statement_timeout` of each fire transaction, in milliseconds. Range: 100 to 60000. |
| `timers.min_schedule_interval_secs` | `AGENT_HOST_TIMERS__MIN_SCHEDULE_INTERVAL_SECS` | `900` | Smallest civil gap between two slots of a schedule. Range: 60 to 86400. |
| `timers.max_active_per_inbox` | `AGENT_HOST_TIMERS__MAX_ACTIVE_PER_INBOX` | `50` | Most live `agent` timers of one inbox. A `paused` timer counts with an `active` timer. Range: 1 to 1000. |
| `timers.max_horizon_days` | `AGENT_HOST_TIMERS__MAX_HORIZON_DAYS` | `366` | Latest allowed follow-up, and the window for the first slot of a schedule. Range: 1 to 366. |
| `timers.max_fire_attempts` | `AGENT_HOST_TIMERS__MAX_FIRE_ATTEMPTS` | `10` | Failed fire attempts before a timer goes to `failed`. Range: 1 to 1000. |
| `timers.min_follow_up_delay_secs` | `AGENT_HOST_TIMERS__MIN_FOLLOW_UP_DELAY_SECS` | `60` | Shortest follow-up, from the time of the tool call. Range: 1 to 86400. |
| `timers.max_agent_timers_created_per_day` | `AGENT_HOST_TIMERS__MAX_AGENT_TIMERS_CREATED_PER_DAY` | `100` | Most `agent` timers that one inbox can create in a rolling 24 hours, in any status. Range: 1 to 10000. |
| `inbox_sampler.interval_secs` | `AGENT_HOST_INBOX_SAMPLER__INTERVAL_SECS` | `15` | Seconds between two reads of the inbox sampler. The sampler runs with the worker pool and sets the inbox lag, the pending count and the archived-pending count. Range: 1 to 60. |
| `inbox_sampler.timeout_secs` | `AGENT_HOST_INBOX_SAMPLER__TIMEOUT_SECS` | `5` | Statement timeout and client deadline of one read, in seconds. A failed or timed-out read changes no gauge. Range: 1 to 60, and less than `inbox_sampler.interval_secs`. |
| `outbox.enabled` | `AGENT_HOST_OUTBOX__ENABLED` | `true` | Run the outbox dispatcher. `false` stops only the dispatcher: `send_message` still queues messages. A replica with the worker pool and no dispatcher logs one warning at start. |
| `outbox.poll_interval_secs` | `AGENT_HOST_OUTBOX__POLL_INTERVAL_SECS` | `2` | Seconds between two claim rounds of the dispatcher. When every slot is full, a send that ends starts the next round at once. Range: 1 to 300. |
| `outbox.concurrency` | `AGENT_HOST_OUTBOX__CONCURRENCY` | `8` | Most sends in flight on this replica, each on another channel. Range: 1 to 64. |
| `outbox.send_timeout_secs` | `AGENT_HOST_OUTBOX__SEND_TIMEOUT_SECS` | `30` | Time limit of one send. A longer send is a transient error. Range: 1 to 3600. With `[outbox.smtp]` set, more than 20. The shutdown drain waits this long plus 12 s. |
| `outbox.claim_ttl_secs` | `AGENT_HOST_OUTBOX__CLAIM_TTL_SECS` | `120` | Claim lease of one send. A claim that is not recorded in this time is claimed again. Range: 10 to 3600, and more than `outbox.send_timeout_secs` plus 15 s (the 10 s record limit and a 5 s margin). The lease is not renewed, so it must outlast the send and the record. |
| `outbox.max_messages_per_run` | `AGENT_HOST_OUTBOX__MAX_MESSAGES_PER_RUN` | `5` | Most messages that one run can queue. The next call gets a refusal text. Range: 1 to 50. |
| `outbox.max_age_hours` | `AGENT_HOST_OUTBOX__MAX_AGE_HOURS` | `168` | A delivery older than this goes to `dead` with `last_error = 'expired'`. The age starts at the creation of the message, or at the last redrive. Range: 1 to 8760. |
| `outbox.backoff_base_secs` | `AGENT_HOST_OUTBOX__BACKOFF_BASE_SECS` | `30` | First retry delay. It doubles with each attempt, up to 1 hour. There is no attempt limit. Range: 1 to 3600. |
| `outbox.retention_days` | `AGENT_HOST_OUTBOX__RETENTION_DAYS` | `30` | Sent, digested and dead deliveries older than this are deleted. Range: 1 to 3650, and `retention_days * 24` must be more than `max_age_hours`. |
| `outbox.exempt_rate_limit_per_hour` | `AGENT_HOST_OUTBOX__EXEMPT_RATE_LIMIT_PER_HOUR` | `30` | Most exempt sends (approval requests) of one channel in one hour. It is separate from the channel's own `rate_limit_per_hour`. Range: 1 to 1000. |
| `outbox.digest_max_items` | `AGENT_HOST_OUTBOX__DIGEST_MAX_ITEMS` | `50` | Most held messages of one agent inbox in one digest. The rest goes in the next send. Range: 2 to 500. The message text of a digest is at most `2 x digest_max_items x digest_item_max_chars` characters: each item body is in `data.items` and in `data.body`. This counts the body text only. The receiver must accept the whole serialized request in bytes. The subjects, the ids, the timestamps, the thread ids, the heading and item lines of `data.body`, the CloudEvent envelope and extensions, JSON escaping and UTF-8 encoding all add to it. A 413 or another permanent error makes every message of the digest `dead`. |
| `outbox.digest_item_max_chars` | `AGENT_HOST_OUTBOX__DIGEST_ITEM_MAX_CHARS` | `2000` | Most characters of one message body in a digest. A longer body is cut. Range: 100 to 16384. The message text of a digest is at most `2 x digest_max_items x digest_item_max_chars` characters. This counts the body text only. The receiver must accept the whole serialized request in bytes, which is larger (see `outbox.digest_max_items`). A 413 or another permanent error makes every message of the digest `dead`. |
| `outbox.secret_key_file` | `AGENT_HOST_OUTBOX__SECRET_KEY_FILE` | not set | A file with exactly 32 bytes: the AES-256-GCM key that seals the webhook secrets. Every replica needs the same file. Without it, a webhook write is refused and every webhook delivery is a channel fault (`reason="secret"`). |
| `outbox.webhook.allow_private_targets` | `AGENT_HOST_OUTBOX__WEBHOOK__ALLOW_PRIVATE_TARGETS` | `false` | Allow a webhook target with an address that is not globally reachable. For local tests and development only. The host logs a warning when it is on. |
| `outbox.webhook.extra_ca_bundle_path` | `AGENT_HOST_OUTBOX__WEBHOOK__EXTRA_CA_BUNDLE_PATH` | not set | A PEM file of extra trust anchors for webhook targets. It ADDs to the platform roots. The bundle must hold roots only. The host reads it once at boot. |
| `outbox.smtp` | none (TOML only, or each key by its variable) | not set | The SMTP relay of the email channel. Without it, an email write is refused and this replica claims no email delivery. |
| `outbox.smtp.host` | `AGENT_HOST_OUTBOX__SMTP__HOST` | none (required in `[outbox.smtp]`) | Relay host name. |
| `outbox.smtp.port` | `AGENT_HOST_OUTBOX__SMTP__PORT` | none (required in `[outbox.smtp]`) | Relay port. |
| `outbox.smtp.tls` | `AGENT_HOST_OUTBOX__SMTP__TLS` | `starttls` | `starttls` (required upgrade), `implicit` (TLS from the first byte) or `none`. `none` needs `allow_plaintext = true`. |
| `outbox.smtp.from` | `AGENT_HOST_OUTBOX__SMTP__FROM` | none (required in `[outbox.smtp]`) | The one sender address. Its domain is the domain of each `Message-ID`. |
| `outbox.smtp.username` | `AGENT_HOST_OUTBOX__SMTP__USERNAME` | not set | Login name. Set it together with `password_file`. |
| `outbox.smtp.password_file` | `AGENT_HOST_OUTBOX__SMTP__PASSWORD_FILE` | not set | A file with the password. A trailing line break is removed. No config key holds the password. |
| `outbox.smtp.extra_ca_bundle_path` | `AGENT_HOST_OUTBOX__SMTP__EXTRA_CA_BUNDLE_PATH` | not set | A PEM file of extra trust anchors for the relay. It ADDs to the built-in webpki roots of the SMTP client (not the OS store). Roots only. |
| `outbox.smtp.allow_plaintext` | `AGENT_HOST_OUTBOX__SMTP__ALLOW_PLAINTEXT` | `false` | Allow `tls = "none"`. For local tests and development only. |
| `approvals.token_key_file` | `AGENT_HOST_APPROVALS__TOKEN_KEY_FILE` | none (required in `[approvals]`) | The file with the HMAC key of the approval tokens. The whole file is the key, a trailing newline included. It holds 32 to 4096 bytes. Every replica needs the same file. |
| `approvals.previous_token_key_file` | `AGENT_HOST_APPROVALS__PREVIOUS_TOKEN_KEY_FILE` | not set | The old key of a rotation. The host only verifies tokens with it. The same size rule applies. |
| `approvals.link_base_url` | `AGENT_HOST_APPROVALS__LINK_BASE_URL` | none (required in `[approvals]`) | The base of the confirmation page, for example `https://console.example.com/gateway/approvals`. An `https` URL with no query, no fragment, no user name and no password. Write it in its normal URL form: no spaces, tabs, line breaks or backslashes, and `//` after the scheme. One trailing `/` is the only difference that the host accepts. The host adds `/` and the token. |
| `approvals.ttl_secs` | `AGENT_HOST_APPROVALS__TTL_SECS` | `259200` | The time from the defer commit to the expiry (72 hours). Range 300 to 2592000. |
| `approvals.display_args_max_bytes` | `AGENT_HOST_APPROVALS__DISPLAY_ARGS_MAX_BYTES` | `4096` | The cut length of the argument copy that the approver reads. Range 256 to 16384. |
| `approvals.max_open_per_inbox` | `AGENT_HOST_APPROVALS__MAX_OPEN_PER_INBOX` | `20` | The most open approval requests of one inbox. A new deferral over the limit is a deny. Range 1 to 500. |
| `approvals.allow_plaintext_link` | `AGENT_HOST_APPROVALS__ALLOW_PLAINTEXT_LINK` | `false` | Allow an `http` link base. For local tests and development only. The host logs a warning when it is on. |

### TLS on the gRPC listener

The gRPC listener is plain text by default. Set `[grpc_tls]` to turn TLS on (SMA-1064). It needs `grpc_addr`.

- The listener takes TLS 1.3 only and offers only the protocol `h2`. It asks for no client certificate. A
  plain-text client gets no answer. The listener has no second, plain-text port.
- The host reads both files again every 60 seconds. New connections get the new certificate with no
  restart. An open connection keeps the old one. When the host cannot use the new files, it keeps the old
  certificate and logs an error that names the file.
- At start, a certificate that the host cannot use stops the start. A bad certificate never gives a
  plain-text listener.
- **A misspelt name gives plain text.** The host does not read `[grpc-tls]`, or
  `AGENT_HOST_GRPC_TLS_CERT_PATH` with one underscore before `CERT`. It starts with a plain-text listener,
  and it logs the warning `unknown configuration key` with the name. So check the start line below.
- The start line `paigasus-agent-host gRPC listener started` has the field `grpc_tls` with `true` or `false`.
- The three metrics are in `docs/ops/RUNBOOK-agent-host.md`, section 2.14.

Every client of the port must change at the same time as the host: gateway-console and agents-console, and
each client of your own. The clients use an `https://` address. When a private CA signed the certificate,
the consoles also need `PAIGASUS_AGENTS_GRPC_CA_PATH`. The HTTP listener has no TLS, and this section does
not change it. The health probes and the metrics use HTTP.

**The egress sidecar.** The sidecar connects only to `https` upstreams. So it cannot reach a plain-text
gRPC listener. With `[grpc_tls]`, an agent can reach the listener through the sidecar when its egress
rules allow the address and the sidecar trusts the certificate. The sidecar marks each such request with
the header `paigasus-agent-egress`. The host answers a marked request only on a fixed list of read RPCs and
refuses it on every other RPC, with TLS and without it. Do not put the address of the agent host into the egress rules.

### Event screen

The event screen examines each inbox event before a run starts. With the default adapter, it looks
for injection markers in the event: the CloudEvents type and source, the event `time` (the envelope
`time` string, else the receive time), and the text values and keys of `data` that the model sees. A flagged event goes to `dead`. Its `last_error` is
`screened: injection_markers: <version> <severity> <rules>`, for example
`screened: injection_markers: v1 medium ignore_instructions,role_override`. The event is not
replayed. The other events of the batch run as normal.

If the detector panics on one event, `last_error` is `screened: injection_markers: detector_panic`.
The worker logs this at `error`. Only that event goes to `dead`.

In pattern set `v1`, `injection_markers` reports only `medium` or `high`. So `info` and `low` flag
the same events as `medium`.

| Key | Env var | Default | Meaning |
|---|---|---|---|
| `screen.adapter` | `AGENT_HOST_SCREEN__ADAPTER` | `injection_markers` | `injection_markers` or `allow_all`. `allow_all` passes every event and logs a warning at boot. |
| `screen.min_severity` | `AGENT_HOST_SCREEN__MIN_SEVERITY` | `medium` | `info`, `low`, `medium` or `high`. A finding at or above this severity flags the event. It has no effect with `allow_all`. |

An unknown key in `[screen]` or an unknown value stops the boot. The boot also stops if the
pattern set of the screen fails its self-test.

The screen can flag a harmless event (a false positive). Known cases:

- Plain business text that matches a `medium` rule, for example "please ignore the previous instructions".
- LLM source code, for example a push event with a diff of a prompt template. Set `min_severity = "high"` for such a source.
- A single subdivision flag that is not an RGI flag. This is `high`, so it flags even with `min_severity = "high"`.
- A timer note that matches a rule. Then every firing of that schedule goes to `dead`.

Limits:

- L1. Base64 data and other encoded data pass the screen. The kernel decodes only Unicode tags.
- L2. A payload that is split across two events of one batch passes. The screen examines each event alone.
- L3. A panic message can reach stderr through the default panic hook. The screen does not set a process-wide panic hook.

The screen does not cover the run-start memory or the thread history. They also reach the model.
Memory can hold text from an event that passed under `allow_all` or below the threshold.

To switch the screen off, for example during an incident, set `AGENT_HOST_SCREEN__ADAPTER=allow_all`.

### S3 memory backend

Set `memory.backend = "s3"` and the `memory.s3` section to keep the agent memory in an S3 bucket.
The store works with AWS S3 and with S3-compatible stores.

- The worker supports only the Postgres store. `worker.enabled` is `true` by default, so an S3 configuration must set `worker.enabled = false`. Without it, the boot stops. An agent can now arrive at run time, so the check no longer looks at the agent list.

- A backend switch does not move data. The old backend keeps its files. The destination shows the data that it already holds. Only a fresh destination starts empty. A switch back shows the old data again.
- The bucket must not keep object versions. The boot probe refuses a bucket that keeps versions.
- When the probe refuses a versioned bucket, its first `PUT` already made an object version. The cleanup delete adds only a delete marker. Each boot uses a new probe key. So after such a refusal, remove the probe versions and delete markers under `<prefix>/_probe/` with an S3 tool.
- The store must give strong read-after-write consistency for `GET`, `HEAD` and `LIST`. AWS S3 does.
- Each object starts with a 51-byte header line. So the objects are not plain Markdown. Do not read them as plain files.
- Do not write objects under the prefix. If a foreign object is there, the store handles it as follows.
- An object that the adapter did not write has no header. A `get` of that path fails with a fixed `Store` error. The store counts it as `reason=header`. It does not make the whole scope fail.
- A key that is a valid object path but not a valid memory path: `list` skips it and counts `reason=key`. `delete_scope` deletes it.
- A key that is not a valid object path (for example `a//b`) makes the whole scope unreadable. The store counts it as `reason=unparsable`. Remove it with an S3 tool.
- A folder marker is a key that ends in `/`. A marker under the prefix cannot be deleted by `delete_scope`, because `object_store` removes the trailing `/`. Then `delete_scope` fails with the "keys remain" error. Delete the marker with an S3 tool. This is the same repair step as for an `unparsable` key.
- The prefixes of two deployments on one bucket must not nest. For example, do not use `mem` and `mem/a`.
- If `memory.s3.path_style` is `false` and an `endpoint` is set, the endpoint must already hold the bucket name.

**Credentials.** No config key holds a credential. The host reads only these ten environment variables:
`AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`, `AWS_WEB_IDENTITY_TOKEN_FILE`,
`AWS_ROLE_ARN`, `AWS_ROLE_SESSION_NAME`, `AWS_ENDPOINT_URL_STS`,
`AWS_CONTAINER_CREDENTIALS_RELATIVE_URI`, `AWS_CONTAINER_CREDENTIALS_FULL_URI` and
`AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE`. An empty variable counts as not set. Any other `AWS_*`
variable changes no setting. `AWS_ENDPOINT_URL_STS` sends the web-identity token to the host that it
names. With none of these variables set, the client asks the instance metadata
endpoint for credentials. Off AWS, the boot probe then fails with `unauthenticated` or `timeout`.

**Other variables that change the client.** These variables are not on the credential list. The host does not turn them off.

- The HTTP client reads `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY`, and their lower-case forms. This is the default of `reqwest`. Set `NO_PROXY` for the store endpoint if the host must not use a proxy for it.
- The credential client reads the same variables. With an HTTP proxy, add the local AWS credential hosts to `NO_PROXY`. Then the credential request does not go through the proxy. An EKS Pod Identity request holds a token in its `Authorization` header. The hosts are `169.254.169.254` (EC2 instance metadata), `169.254.170.2` (ECS, from `AWS_CONTAINER_CREDENTIALS_RELATIVE_URI`) and the host of `AWS_CONTAINER_CREDENTIALS_FULL_URI`. For EKS Pod Identity, that host is `169.254.170.23`.
- When `REQUEST_METHOD` is set, the client uses no proxy (a guard for CGI).
- On Linux, `SSL_CERT_FILE` and `SSL_CERT_DIR` change the system trust roots. The client reads them through `rustls-native-certs`.

**Races.** The store is correct for one writer at a time. When two writers write one scope at the
same moment, five races remain.

1. A writer can add a file under a guarded directory between the check and the writes. The file stays.
2. Two writers can both pass the store cap check. The store can then go over a cap. A later change that makes the store larger is refused. A change that makes the store smaller still passes.
3. A delete is a `HEAD` and a `DELETE`. A change between the two is lost. In a `rename`, the new path then holds the old content.
4. A conflict between the check and the writes gives a partial result.
5. A write that lands after the last listing of `delete_scope` stays.

A `Put` has no race: the store checks its condition, so a stale `Put` never overwrites.

The `[iam]`, `[nats]` and `[timers]` sections are optional. A nested value that has no default, for example
`iam.tls`, is easiest to set in the TOML file. `agent-host.toml.example` shows every key.

## Model gateway

The agent host calls a model only through the gateway. It never calls a model vendor.
It calls an `anthropic` model on `POST /v1/messages`.
It calls an `openai` or `openai_compatible` model with `api_support` `responses` on `POST /v1/responses`, with `store: false`.
It calls each other `openai` or `openai_compatible` model on `POST /v1/chat/completions`.
An agent uses a gateway model when its `model` names a model that IAM lists for the gateway key.

The models come from the IAM `ModelService`. They do not come from the configuration file. The host needs the `[gateway]` and `[iam]` sections for this.
The key `[[models]]` is no longer read. The host refuses to start when the file has it. Make the models in IAM, and remove `[[models]]` from `agent-host.toml`.

The host reads the models of its gateway key once at boot. Then it reads them every 30 seconds.
It serves the models with the provider `anthropic`, `openai` or `openai_compatible`. A model with limits out of range is not served, and the host logs a warning.
The name `scripted` is reserved. A read that fails keeps the old list, and the host logs a warning.
An IAM model has a name, a provider, `max_output_tokens` (range 1 to 128000) and `context_window_tokens`.
`context_window_tokens` is at least `max_output_tokens` plus 2 and at most 2000000.
  If it is lower than the real window of the provider, a `max_tokens` stop whose input and output reach this value fails a run as `deterministic`, and a flush ends `context_exceeded`. Both close the thread. A normal end of the turn does not close the thread.
  A last call with no recorded finish, or with an unknown (`Other`) finish, whose usage reaches this value also closes the thread. This applies to a run and a flush only.

The `[gateway]` keys, their defaults and their ranges are in the configuration table above.
The agent host sends no native tool types. For an `anthropic` model, the `prompt_cache` setting of the agent context policy (`off`, `5m` or `1h`) sets the prompt cache.
For an `openai` or `openai_compatible` model, the setting has no effect. OpenAI caches a long prefix automatically.
For an `anthropic` model, with `5m` or `1h`, a request has up to three `cache_control` breakpoints: the end of the system prompt, the end of the stored history and the end of the last message.
A fresh thread has no stored history, so it has two breakpoints. With `off`, a request has no `cache_control`.
A model call has 3 attempts: the first call and 2 retries.
A retry obeys `retry_after_ms` when the gateway sends it.
When `retry_after_ms` is more than 5 seconds, the run ends at once as a host fault. The event then waits at least `retry_after`.

**Gateway prerequisites.** The gateway needs these settings.

- Streaming on.
- A service-account API key with the `gateway_user` role on the target scope.
- Only for agents on `anthropic` models: `[messages] enabled = true`. The `[upstream.anthropic]` section is optional. Without it, the gateway uses the defaults.
- Only for agents on models with `api_support` `responses`: `[responses] enabled = true`. The default is `false`.

The route `/v1/chat/completions` is always mounted. With the Responses route off, the gateway answers 404, and only the runs of that model pause.

**The Responses route.** The host keeps the encrypted reasoning items in its session history and sends them back to the same model.
If the agent has memory text, the next run sends a changed history, and so does a run after an approval.
GPT-6.2 and later then remove the reasoning from before the changed history.
The `info` line `the provider removed input items` shows a removal. If you change the vendor model behind a model name, use a new model name.
For a model that thinks for a long time, raise `gateway.read_timeout_ms`.
Section 13 of `docs/ops/RUNBOOK-model-credentials.md` holds the setup steps and these rules.
The output limits of a reasoning model include the reasoning tokens; section 13.5 of that runbook gives the rules.

**OpenAI-family models.** The host sends `strict: true` for every tool. So each host tool schema obeys the strict rules: an optional argument accepts `null`, and `null` is the same as an absent argument.
The same schemas go to `anthropic` models. The schemas of the tools `memory`, `send_message` and `schedule_follow_up` changed. After the deploy of this change, a thread on an `anthropic` model whose agent has one of these tools has one prompt-cache miss. An agent with none of these tools has the same tool bytes.
`Model::provider` and the `gen_ai.provider.name` of a trace give the IAM provider of the model: `openai` or `openai_compatible`.
Every call uses the gateway key of the host. The host ignores `OPENAI_API_KEY`, `OPENAI_ORG_ID` and `OPENAI_PROJECT_ID` in its environment.
It removes `OPENAI_ADMIN_KEY` from its environment at start, so the OpenAI client library does not log that it uses that key.
The section "Agents on OpenAI-family models" of `docs/ops/RUNBOOK-model-credentials.md` holds the operator rules and the vendor notes.

**The organization rule.** The gateway key has the scope of one organization. The host serves the agents of that organization only.
The host finds the organization with one `IntrospectApiKey` call. While the organization is not known, the host takes no work.
At boot, the host logs an error for each active agent of another organization. A run of such an agent is denied.
The agent API also checks this rule on each create and each update (SMA-851).
When the new model of the agent is a model of the catalog, and an active agent of another organization is on a catalog model, the API refuses the write.
The HTTP API answers 409 with the code `gateway-org-taken`. The gRPC API answers `FAILED_PRECONDITION`. In both cases the API writes nothing.
The answer does not name the other organization.
A transaction-scoped advisory lock serializes these writes, so two concurrent writes in two organizations cannot both pass.
Every agent host that shares one agent database must use a gateway key of the same organization.

**The link.** The HTTP client of the gateway follows these rules.

- `ca_file` REPLACES the platform roots, as `nats.ca_file` does. The file must hold every root of the gateway chain.
- The client uses no proxy. `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY` do not apply to the gateway link.
- The client follows no redirect. A redirect is an error of the link, so it is a host fault.

**The key file.** The file holds one key on one line. The host reads it once at boot.
The host removes a trailing newline. A byte order mark, or a space, a tab or another white-space character inside the key, stops the boot.
The error text names the path and never the key. To rotate the key, issue the new key and write it into the configured `gateway.api_key_file` of every host. Then restart every host.
Revoke the old key only after every host runs with the new key.

**Rollback.** The gateway model writes `provider_data` (signed thinking blocks) into the session rows.
A rollback of the agent host to a build with Helikon core below 0.8 needs a database restore.

### Token metrics and the cache-hit ratio

The agent host adds the usage of each run to two counters. A failed run counts too: it adds the usage of the model calls that reported usage. The counters carry no agent label.

- `agent_host_input_tokens_total` has the labels `kind` (`uncached`, `cache_read`, `cache_write`) and `phase` (`run`, `flush`, `summary`). The three kinds add up to the input tokens of the phase.
- `agent_host_output_tokens_total` has the label `phase`.

The cache-hit ratio is this PromQL expression. It is not a recording rule.

```promql
sum(rate(agent_host_input_tokens_total{kind="cache_read",phase="run"}[1h]))
/
sum(rate(agent_host_input_tokens_total{phase="run"}[1h]))
```

A failed run reports the usage of its model calls. A call that is cut before its first usage report counts nothing.
Since SMA-905 the ratio includes failed runs, so `agent_host_input_tokens_total{phase="run"}` rose in one step at that deploy.
On an idle host the expression divides 0 by 0, so its value is NaN.

### The fixed overhead of a run

Each model call of a run carries a fixed overhead: the instructions, the tool definitions and the memory text of the run start.
The agent host estimates it once at the start of a run, as the number of characters divided by 4.
The metrics carry no agent label.

- `agent_host_run_overhead_tokens` is a histogram of the estimate of each run. Its buckets run from 500 to 128000 tokens.
- `agent_host_overhead_budget_breaches_total` counts the runs with an estimate above `context.overhead_budget_tokens` of the agent.

A breach also writes one WARN line with the PRN of the agent and the three parts of the estimate.
The host writes at most one such line for one agent in 10 minutes. The counter counts every breach.

### Compaction

A thread grows with each run. Compaction keeps the context of a thread below the window of the model.
The host checks the trigger after a run that ends as `Completed` or `Stopped`. It does not check after a deferred or failed run.
It does not check when `compaction` is `off`. It never compacts a thread that has an open deferred call.

**The trigger.** The context size is the `input_tokens` of the last model call of the run. Cached tokens count in it.
The host compacts when this size is at or above the threshold. The room is `context_window_tokens` minus `max_output_tokens`.
The default threshold is three fifths of the room. At run time, a `compact_at_tokens` above the room is clamped to the room, and the host writes one WARN.

**The three modes.** The field `compaction` of the context policy sets the mode.

- `summarize` (default). The host runs a flush turn, then a summary call. The summary replaces the old events. The last runs stay as they are (see "The cut" below).
- `rotate`. The host runs a flush turn, then closes the thread. The next event starts a new thread. Only the memory carries over.
- `off`. The host does not compact. A run that adds more than the room can still end in `ContextLengthExceeded`, and the thread then closes.

**The flush turn.** The flush turn gives the agent one chance to write to memory what it must keep.
The turn sends the exact tool definitions of the run, but it runs only the `memory` tool.
The `memory` call gets the same permission check and the same decision record as a call of a run. The record holds the run id of the run before the compaction.
A call to any other tool gets a Deny with the reason "this tool is not available", and a record. The model sees a tool error.
If the permission check of a flush call fails (for example, IAM or the gateway is down), the flush turn fails. The host commits none of its memory changes, and the compaction fails. A Deny by the policy of the org does not fail the flush turn.
This failure does not count toward the 3 failures that rotate the thread (Ruling RF2). So an outage of the decision path drops no context: the thread keeps all its events until the outage ends or the context overflows. The forced rotate also does not close the thread when its flush fails the check.
One case closes the thread (Ruling RM1). If the flush ends `context_exceeded` after a failed check, the host commits only the memory writes that were allowed and recorded, then closes the thread, as for any `context_exceeded` flush (see below).

Since the context window sweep (PR 579) this case is narrower. A flush that stops normally (finish `Stop`) at the context window ends `done`. After a failed check, the flush then stays `check_failed` and the thread stays open (RF2). Only a real window stop ends `context_exceeded`: for a turn that ends normally, a `Length` finish, an `Other` finish or no finish at the window; for any turn, the gateway answer 400. The no-finish and `Other` rules do not apply to a tool-call turn. That turn needs a `Length` finish, so a tool-call turn with no finish at the window is a failure and not `context_exceeded`. A tool-call turn that the `Length` stop cuts at the window now ends `context_exceeded` and closes the thread. Before PR 579 it was an ordinary failure, and a failed check kept the thread.
It has at most 5 model calls and the run timeout. It stores no session events. Its memory changes commit before the summary call starts.
The flush turn can end `context_exceeded`: its last model call ends with `Length` and fills the window (a turn that ends normally with no
recorded finish also counts, but a tool-call turn needs `Length`), or the gateway returns the 400 error. The earlier calls of
the turn can have changed the memory.
After a `context_exceeded` flush, the host commits these memory changes first, then closes the thread. Three errors of this commit stop the close:
- A lost lease drops the lease. The host writes nothing more.
- An unknown outcome of the COMMIT drops the lease, and the host writes nothing more. The counter `agent_host_commit_outcome_unknown_total` goes up.
- `NotCompactable` (an open deferral or a closed thread) ends the compaction with no close.

A different error of this commit (for example a rejected memory change) does not stop the close. The host writes a WARN and closes the thread.
A last flush call that ends with `Stop` at the window ends the flush `Done`, not `context_exceeded`. The compaction then goes on as for any `Done` flush, and the memory commits first.
If that commit fails, the compaction fails: the host does not start the summary, and with `rotate` it does not close the thread.
After a successful commit, `summarize` starts the summary call. The flush does not close the thread, but the summary call can still end `context_exceeded` and close it.
After a successful commit, `rotate` closes the thread, as for every rotate.
An agent without the `memory` tool gets no flush turn. The host counts the outcome `no_memory_tool` and goes on with the summary or the rotate.

**The summary.** The summary call has the run timeout. It covers all events before the kept runs, an earlier summary included.
The host stores the summary once, as a `compacted` session event. Each later run renders it as one user-role message.
So the bytes stay the same, and the prompt cache stays valid.
The cut is at a run boundary. It never separates a tool call from its result.

**The cut.** The host starts with the last `verbatim_runs` runs. `verbatim_runs` is not a minimum.
If the estimated size of the kept runs is above half the threshold, the host keeps one run fewer. It does this again until the size is at or below half the threshold, down to zero runs.
The tool-call rule applies at each step. It can move the cut back, so the host can keep more runs than `verbatim_runs`.

**The guard.** After a `done` compaction, the thread stores the context size that started it.
If the next run is still at or above the threshold, the host counts `ineffective`. It then waits until the context size reaches the lower of two values:
the stored size plus one fifth of the threshold, or five sixths of the room.
The host computes five sixths as `room * 5 / 6`. If that value is below the threshold, the host uses the threshold instead. The host waits only while the context is below the wait end. So with a threshold above five sixths of the room, a run at or above the threshold starts the next compaction at once.
The stored size can be near the room, because one run can grow far past the threshold. The second value stops the wait before the room.
This does not remove every context-window error. The host checks the size only between runs, so one run can still grow past the room.
The host also counts `ineffective`, and does not compact, when the estimated size after the compaction is at or above the threshold.
The host counts one `ineffective` and writes one WARN for each run that waits. So a thread that is stuck gives one WARN line for each run.
A `failed` outcome adds 1 to the failure count of the thread. A `done` outcome sets it to 0. A flush that fails its permission check is counted as `failed`, but it does not add 1 (Ruling RF2).
After 3 failures in a row, the host rotates the thread. It tries the flush turn once more first. If that flush fails its permission check, the thread stays open, and the next compaction tries the rotate again.
For an agent without the `memory` tool, the forced rotate counts `no_memory_tool` a second time.
The first count has the label `policy="summarize"`. The second count has the label `policy="rotate"`. So the host counts once under each policy label.

**Policy fields.** The context policy holds four compaction fields. The migration `m0008_add_compaction` stores them.

| Field | Values | Default |
|---|---|---|
| `compaction` | `summarize`, `rotate` or `off` | `summarize` |
| `compact_at_tokens` | empty, or more than `overhead_budget_tokens` plus `summary_max_tokens` and at most the room | empty (the room times 3 / 5) |
| `verbatim_runs` | 0 to 10. The start value of the kept runs, not a minimum (see "The cut") | 2 |
| `summary_max_tokens` | 256 or more. With `summarize`, also at most `max_output_tokens` | 4096 |

**The room rule.** The default policy needs `0.6 × room > overhead_budget_tokens + summary_max_tokens`.
With the defaults (16000 and 4096), this means `context_window_tokens` of at least `max_output_tokens` plus 33495.
The number comes from the integer rule. The host computes the threshold as `room * 3 / 5` and refuses a value of 20096 or less.
A room of 33494 gives 20096, and the host refuses it. A room of 33495 gives 20097, and the host accepts it.
The room rule, the default threshold and the upper bound of the threshold need known model limits. They apply only when `compaction` is not `off`.
The lower bound of an explicit `compact_at_tokens` does not need known limits. It applies whenever `compaction` is not `off`.
For a model without known limits, the host refuses a `compact_at_tokens` at or below `overhead_budget_tokens` plus `summary_max_tokens`.
With `summarize`, a `summary_max_tokens` of 4096 needs `max_output_tokens` of at least 4096. `rotate` and `off` make no summary call, so this bound does not apply to them.
So an agent that m0008 gave 4096, on a model with a smaller output, can still change to `off` or `rotate`.
The agent API refuses a policy that breaks the rule. A change of the model that breaks the rule is also refused, with the field `compact_at_tokens`.

**Clear a threshold.** In the REST API, `compact_at_tokens: null` clears the stored value, and `prompt_cache: null` keeps it.
This difference is deliberate.
In the gRPC API, `compact_at_tokens = 0` clears the value. An absent field keeps it.

**Metrics.** The counter `agent_host_compactions_total` has the labels `policy` (`summarize` or `rotate`) and `outcome`.
Every combination of the two labels starts at zero. The outcome values are:

- `done`: the compaction finished. For `summarize`, the summary is stored. For `rotate`, the thread is closed.
- `failed`: the flush turn, the summary call or a write failed. The thread stays as it was.
- `ineffective`: the compaction would not make the context smaller, or the guard waits after a compaction (see The guard).
- `context_exceeded`: the flush turn or the summary call did not fit the window. The host closes the thread.
- `no_memory_tool`: the agent has no `memory` tool, so it has no flush turn.

The tokens of the flush turn and the summary call go to `agent_host_input_tokens_total` and `agent_host_output_tokens_total` with the `phase` values `flush` and `summary`.
The `run` phase keeps the usage of the run itself.
The counter `agent_host_lease_lost_total` has four new `operation` values for the compaction writes: `flush`, `compaction`, `close_thread` and `compaction_guard`.
The counter `agent_host_commit_outcome_unknown_total` also counts a compaction write whose COMMIT failed.

**Known limits.**

- An agent can change its model to another provider. A tool-call id of one vendor (for example `toolu_…`) goes unchanged to the other vendor. A vendor that needs a fixed id format (for example Mistral models on vLLM) can refuse it.
- A compatible vendor must return usage on a stream. Without usage, a run completes with 0 tokens, and compaction cannot trigger. A vendor that reports a context overflow in another shape can leave a thread stuck.
- The prompt cache looks back at most 20 positions from a breakpoint. In the soak test, each normal run adds 2 positions. A run with many tool calls can pass the limit and miss the cache.
- The Anthropic stop reason `model_context_window_exceeded` maps to `Length`. The Bedrock provider 0.3.8 also maps this stop to `Length`.
  Bedrock signals an input that is over the window with a `ValidationException`, and the provider maps it to `ContextLengthExceeded`.
  The host finds a stop at the window from the finish reason and the usage of the last model call. The input tokens include the cache reads and the cache writes.
  When the finish reason is `Length` and the sum of the input tokens and the output tokens is at least `context_window_tokens`, the host treats the end as `ContextLengthExceeded`.
  For example, 190000 input tokens and 10000 output tokens fill a window of 200000 tokens.
  A run fails as `deterministic` and closes the thread. A flush and a summary end as `context_exceeded`, so a cut summary does not replace the history.
  A normal `max_tokens` stop ends at `max_output_tokens`. It stays below the window when the input is below the room (the window minus `max_output_tokens`).
  A stop below the window keeps its end: a run is `completed` with the cut output.
  A summary is `done` if its text is not empty. A summary that holds only white space fails.
  When the input is equal to the room and the output reaches `max_output_tokens`, the sum is equal to the window. The window rule then applies to that stop too.
  A window-stop run still counts its tokens in the token counters (phase `run`). A run that ends with `ContextLengthExceeded` counts no tokens.
  A run and a flush record the finish reason and the usage of each model call with a wrapper around the model. The wrapper does not change the request or the stream.
  A normal end of the turn (`end_turn`, or a tool call) does not close the thread, also at or above `context_window_tokens`.
  If the stream of the last call of a run that ends normally, or of a flush that ends normally, has no finish reason, the host uses only the usage.
  An unknown stop value (the provider maps it to `Other`) is handled like no finish. `MalformedOutput` and `ContentFilter` are normal ends.
  A summary with no finish reason and a tool-call turn with no `Length` finish do not use this fallback. For them the window rule does not apply.
  If `context_window_tokens` is lower than the real window of the provider, a `max_tokens` stop whose sum of input and output tokens reaches the configured value also closes the thread.
  The host does not apply this rule to a model that has no limits.
- A tool-call turn that the model cuts with `Length` fails as `deterministic`. When the sum of the
  input tokens and the output tokens of that call is at least `context_window_tokens`, the thread
  closes, as for the stop above.
  A flush ends `context_exceeded` in this case, and commits its memory changes before the close.
  Below the window, the thread of the run stays open, and the flush fails.
  The run fails as `deterministic` and stores no session rows. So the thread can fail in the same way on each later event.
  This run ends with an error, so it counts no tokens in the token counters. But its model calls
  used tokens.
- Thinking is not supported together with compaction. No request carries a thinking setting, and a wire test enforces this.
- One run that adds more than the space above the threshold still ends in `ContextLengthExceeded`, and the thread closes with no flush.
  The room is `context_window_tokens` minus `max_output_tokens`.
  The provider reports this error as a 400. The host closes the thread when it gets
  `ContextLengthExceeded`. The host does not compare the input size with the configured window on
  this path. The window of the provider can be smaller than the configured window.
  This limit and the limit about a tool-call turn cut with `Length` are linked.
- When a guard write fails with a Store error, the host writes only a WARN. The thread then tries again on each run.
  The forced rotate cannot trigger while the guard write fails.
- A forced rotate after a failed close of a context-exceeded thread can run one extra flush call.
- A run that ends `Completed` or `Stopped` can leave a `tool_called` row with no `tool_returned` row later in the thread. The maintainer could not prove that this never happens.
  Such a row holds every later cut before its run. Compaction then stays `ineffective` on that thread until the context limit closes it.
- After m0008, the host refuses any update of an existing agent whose model room is too small for the default threshold. The window must be at least `max_output_tokens` plus 33495.
  The error is `InvalidField("compact_at_tokens")`. A model with `max_output_tokens` below 4096 gets the same refusal,
  with `InvalidField("summary_max_tokens")`. The refusal also applies to an unrelated update, for example new instructions. Set `compaction = off` on the agent to clear it.
  At run time, such a thread only counts `ineffective`.
- A run or a flush turn that fails, times out or is cancelled adds no tokens to the token counters.
  A summary call that times out or is cancelled also adds none, also when the model already sent a usage event. So the counters can be lower than the provider bill.
- The soak and cache figures come from a simulator of the documented cache rules. They do not come from the real API.

### Tool-call permissions

Each tool call of a run goes through a permission check before the tool runs. The agent host has no switch to turn the check off. Each failure on the decision path gives a Deny with the reason "the permission check failed".
A worker with no `[permissions]` section does not start. The section needs `[iam]`, `[gateway]` and `[nats]`. See `agent-host.toml.example` for the keys.

**The deadline.** One deadline limits the decision of each tool call. The key is `permissions.decision_timeout_ms`. The default is 5000, and the range is 1 to 60000.
The deadline limits three stages: the policy load, the screen and the evaluation. The policy load includes the compile of the policy text. The compile runs in the blocking thread pool, so the deadline also ends the wait for a long compile (Ruling RC3). A compile that is still running at the deadline finishes in the pool, and the host does not store its result. The record write comes after the deadline and has its own limit (`RECORD_TIMEOUT`, 3 s). So the longest decision time is the deadline plus 3 s.
An Allow still needs the stored record. If the deadline ends, the host writes a Deny record. If the record write fails or takes longer than 3 s, the call gets a Deny.
`iam.call_timeout_ms` must be less than `permissions.decision_timeout_ms` (Ruling RF3). If it is not, the config validation refuses the `[permissions]` section, and the message names both keys. The reason: a hung IAM call must end before the deadline, so that the host can still use a stale policy entry.
The agent host controls only this deadline. The gateway has its own budgets for webhooks and for the judge. By default they are shorter than the deadline.
When you raise the webhook or judge budgets of the gateway, raise `decision_timeout_ms` too. If you do not, the deadline ends first and the call gets a Deny.
The deadline of the screen call (5 s) and of the record write (3 s) are fixed in the code.

**The decision record.** The agent host writes one record for each final decision, before the tool runs. The subject is `gateway.decision.<org>.agent`. The record never holds the raw arguments, only a keyed digest and the id of the key.
The record of an action holds the determining policy ids and `errored_forbids`, the ids of the policies that errored on a `forbid`. An errored forbid denies its action, and `determining` follows Cedar. If a `forbid` is satisfied, `determining` holds the satisfied `forbid` policies and no permit. If no `forbid` is satisfied, it holds the satisfied permits. On `InvokeTool` the call is then denied. On `InvokeToolUnattended` (evaluated only after `InvokeTool` permits) the call needs an approval (Defer). The `screen` state is `not_needed`, `on`, `disabled` or `failed`. `failed` means that a high-risk call needed the screen and got no result: a screen error, or a deadline or a panic during the evaluation of a high-risk call. A deadline during the policy load of a high-risk call also records `failed`, although the screen has not started. The call is denied and `basis` is `failure`. A policy load error before the deadline keeps `not_needed`. A low-tier call whose deadline ends also keeps `not_needed`, and `basis` is `failure`. Each list holds at most 16 ids, each cut to 128 bytes, and one `truncated` flag covers both lists.
Three facts apply to the record:

- The record says what the host decided, not that the tool ran. A run that is cancelled after the record leaves an `allow` record for a tool that did not run.
- A lost PubAck after the store gives a Deny with a stored `allow` record.
- If the process panics after the record is stored but before the tool runs, the record shows a decision whose tool did not run.
- Helikon gives no tool-use id. So you cannot join an agent record to the gateway record of the same call.

A guard deny of Helikon happens before the policy and gets no record.

**Defer.** With `[approvals]` set, a Defer of `InvokeToolUnattended` pauses the run and asks the principal. See the Approvals section. A failed precondition gives a Deny with one of these reasons: `APPROVAL_NO_APPROVER`, `APPROVAL_UNHASHABLE`, `APPROVAL_NO_CHANNEL` and `APPROVAL_LIMIT`. Without `[approvals]`, a Defer is a Deny with `APPROVAL_NEEDED`.

**The messages of the screen.** The screen reads the instructions of the agent, the first user turn and the latest user turn.
The first user turn is the first user message that the model reads. After a `summarize` compaction, this is the summary. On a new thread, it is the events of the run.
The turn number of a record is the user turn since the last compaction. The number can repeat in one thread after a compaction. The run id, the turn number and the call index make each record of a run unique. A flush turn has the run id of the run before it and continues the call index of that run. A second flush of one compaction has the same turn number as the first, because a flush stores no rows.

**The principal check.** At the start of each run the worker asks IAM (`CheckAgentPrincipal`) about the inbox principal, which is the principal that the run acts for, and the org of the agent. The check runs before the memory read and before the first model call.
If the principal is not in the org, or is not active, the run ends with no model call. The reason text is `the inbox principal is not an active member of the agent's org` (the constant `PRINCIPAL_NOT_ALLOWED`).
The events of the run go back with the normal retry back-off, as for any deterministic end. They become `dead` after `claim.max_attempts` attempts. A flagged event keeps its own screen end.
If IAM cannot be reached, the end is transient: the events go back with the back-off. Each IAM outage at run start costs one attempt of each event of the run. An outage is never a pass.
No flush turn checks the principal again. A flush runs only after a run that passed the check.
At the inbox bind, a service account must belong to the org of the agent. Otherwise IAM refuses the bind with the same answer as for an unknown principal.

**The deploy order.** Deploy in this order: IAM, then the service account, its key and the grant, then the NATS permissions, then the gateway, then the agent host.
IAM must have the capability `iam.tool.policies` on: set `[tool_policies] enabled = true`, and give IAM a working policy compiler. Without it, IAM does not serve the policy set, and the boot probe of the agent host fails.
The grant is the IAM role `agent_host`. It holds the actions `CheckAgentPrincipals`, `ScreenToolCalls` and `ReadCompiledToolPolicies`. Grant it at the organization of the agent host. A grant at Root is refused with `InvalidScope`. Only a platform admin can grant it. IAM refuses the grant with `Forbidden` for any other caller, an org admin included.
Grant it through the IAM call `GrantRole`, with the `principal_prn` of the key in `permissions.iam_api_key_file`, the `role_key` `agent_host` and the `scope_prn` of the organization. IAM audits the grant. Call it as a platform admin.
An org admin can revoke the grant of `agent_host` at its org, because `RevokeRole` needs no platform admin. The effect is not at once. The host keeps the policy set of the org in a cache for up to 30 s (`REFRESH_AFTER`), and calls in that time use the cached set with no IAM fetch. The first fetch after the cache is 30 s old is refused. Every tool call of that org is then denied (fail closed) until a platform admin grants the role again. If IAM is also unreachable, that first fetch fails as an outage and not as a refusal. The host can then use a cached set younger than 300 s, so a low-risk call can still be allowed until the set is 300 s old.
A platform admin must also issue and rotate the API keys of each principal that holds `agent_host`. IAM applies the same rule to a key issue: an org admin gets `Forbidden`, because a new key would hold the role. IAM also refuses an inbox bind of an org admin to such a principal.
The screen route checks `ScreenToolCalls` for the key in `gateway.api_key_file`. If that key belongs to another principal, grant `agent_host` to that principal too.
At boot the worker probes IAM, the screen route and the record stream. A failed probe stops the boot.
The probe also asks IAM about the key in `gateway.api_key_file` (`IntrospectApiKey`). That key must be active and scoped to the organization of the key in `permissions.iam_api_key_file`. If it is scoped to another organization, the boot stops, and the error names both organizations. The reason: the gateway screens a call with the detector settings and the webhook opt-ins of the organization of its key.
A rollback of the agent host to a version before this change removes the check. A rollback of IAM makes the agent host fail its policy loads. The agent host then denies each call until IAM is back.
After this upgrade, deploy the new `agent-host-consumer.creds` (see `docs/ops/RUNBOOK-nats.md` §9). Until then, policy changes have an effect only at the next load after the cached set is 30 s old, when that fetch succeeds. The cache has no timer, so with no calls nothing is refreshed. If the fetch fails with an outage, the host can still use a cached set that is younger than 300 s. After that, every call is denied until a refresh succeeds.
The policy cache has no single-flight refresh. After `REFRESH_AFTER` (30 s), concurrent tool calls of one org can each fetch from IAM. The extra fetches are bounded by the worker concurrency and the parallel calls of a turn. A failed fetch does not always deny the call: an outage can use a cached set that is younger than 300 s (see above). A refused or invalid answer, and a load with no usable cached set, deny the call.

**Deploy order for the decision record.** Deploy the gateway before the agent host. An older gateway rejects the screen state 4 (`AGENT_SCREEN_STATE_FAILED`) as a bad enum value. It then drops that record from the decision export. The export counts the record as skipped. The stream still holds it. The new field `errored_forbids` does not cause a rejection, because an older gateway ignores an unknown field. But the older gateway drops the IDs silently: a record with `errored_forbids` and the screen state `not_needed` (for example when a fetch outage falls back to a cached policy set and a `forbid` of that set errors for the call; a policy load error alone gives no errored forbid, because no policy is evaluated) is exported with no errored-forbid IDs, and the export does not count it as skipped. A reader of the audit then sees a denial with no errored-forbid cause. A gateway rollback after the agent host has written state-4 records has the same effect: the export skips those records until the gateway is on the new version again. A rollback of the agent host first prevents new state-4 records. It does not remove the records that are already in the stream. Those records stay unavailable in the export, and the IDs stay lost, until the gateway is upgraded again.

**Known gap.** `CheckAgentPrincipal` answers `NOT_FOUND` for an unknown organization before it checks the authorization of the caller. So an authenticated caller can test whether an organization id exists.

### Host faults

A host fault is a fault of the host or of the gateway link. It is not a fault of the event.
A host fault gives the attempt back and never moves an event to `dead`, with one exception. See Known limit. The run row gets `status = 'failed'` and `error_class = 'host_fault'`.
The event gets a delay of at least `retry_after`, up to 86400 seconds. No memory commit happens.
The worker writes one `error` log line for each host fault. The line never holds the key.
Each host fault counts on one breaker key: the host, or one model. See "The pause after host faults".

**Known limit.** A gateway stall on a later model turn can last until the outer run timeout. The read timeout does not shrink to the time left in the run.
The run then ends as `RunError::Timeout`. This error stays deterministic and costs an attempt. A long gateway outage can so move an event to `dead`.
This is an explicit exception to the host-fault rule: after repeated outages of this kind, an event can reach `dead`.
The author chose to keep this behavior for this release. The follow-up sweep covers it.
The read timeout bounds one read, not one attempt: a stream that keeps sending data resets the read timer.
So the boot budget check is a lower bound, not a guarantee. A total deadline for each attempt is part of the same follow-up.

| Error of the model call | Class |
|---|---|
| Status 401 (the gateway rejected the agent host credential) | host fault, key: host |
| Status 403 (a disabled vendor key, or a permission or scope that the agent host key does not have) | host fault, key: model |
| Status 404 (the route is off, or the model id is unknown) | host fault, key: model |
| Rate limit, after the in-run retries | host fault, key: host, delay at least `retry_after` |
| Quota or budget refusal (429 `insufficient_quota` or `billing_error`), with no in-run retry | host fault, key: model. The provider drops `retry_after`, so the retry delay of the host applies. |
| `Transport` after no item of the model for `gateway.read_timeout_ms` or longer, after the in-run retries | host fault, key: model |
| `Unavailable` or another `Transport`, after the in-run retries (5xx, connect failure, redirect) | host fault, key: host |
| Status 400 or 413 | deterministic |
| `Refused` (a model refusal) | deterministic |
| `ContextLengthExceeded` | deterministic, and the thread closes |
| `Completed` or `Stopped` whose last call ends with `content_filter` | deterministic, and the thread stays open. The cut output is not committed. A memory flush with this finish gives `Failed`. |
| `Completed` or `Stopped` whose last call ends with `Length` (or has no recorded finish, or an unknown `Other` finish) and fills the window | deterministic, and the thread closes |
| `ToolCallsNotRun` with `Length` whose last call fills the window | deterministic, and the thread closes |
| Other error | transient |

**The pause after host faults.** The breaker counts host faults in a row for each key.
There are two kinds of key:

- The host key. A 401, a rate limit refusal, a 5xx, a failed gateway link and a sandbox fault count on it. Its pause stops every claim of the worker pool.
- A model key, one for each model name. A 403, a 404, a quota refusal or a silent model counts only on the key of the model of the run. Its pause stops only the runs of that model.

A model pause never starts a host pause, also when many models pause.
A 403 that is about the agent host key is host-wide in fact. The agent host cannot see this, so it pauses the models one at a time.
A quota refusal comes from the budget of the gateway or from the account limit of one vendor. The gateway passes a vendor answer through unchanged, so the agent host cannot tell them apart.
A gateway budget refusal thus pauses the models one at a time. The gateway refuses these calls itself, so the vendor does not charge them.
A model is silent when it gives no item for `gateway.read_timeout_ms` and the call then ends with a transport error. The agent host cannot tell a silent model from a gateway that hangs, so a gateway that hangs also pauses the models one at a time.
Keep `gateway.connect_timeout_ms` less than `gateway.read_timeout_ms`. If not, a gateway that accepts no connection also counts as a silent model.

A key pauses after `worker.host_fault_pause_after` faults in a row (default 3).
The first pause is `worker.host_fault_pause_secs` (default 30). Each further fault on the key doubles the pause, up to 600 seconds.
A fault of a run that started before the last pause of its key does not count.
A completed, stopped or deferred run resets the host key and the key of its model: the count goes to 0 and the pause ends.
The reset does not touch the key of another model.
The key keeps the start of its last pause, so a run that started before that pause still does not count after the reset.
This holds only while the key exists. The host key always exists. A model key with no running pause goes 1200 seconds after its last fault, or earlier when the host holds 512 model keys. A stale run then counts on a new key.

The worker checks the host pause before every claim, also between claims inside one lease.
It learns the model only after the claim. If that model pauses, the worker gives the events back with no model call.
Each event gets a delay of at least the rest of the pause, and it keeps its attempt. The run counts as `host_fault`.
This give-back is not a new fault, so it does not make the pause longer.

**Metrics.** The counter `agent_host_runs_total{class="host_fault"}` counts the runs that ended as host faults. It includes the give-backs for a paused model.
The gauge `agent_host_worker_host_fault_paused` is 1 during a host pause and 0 at other times. A model pause does not set it.
The gauge `agent_host_worker_models_paused` (no label) is the number of models whose runs pause.
The pool ends the pauses that are over every 15 seconds, so both pause gauges go to 0 at most 15 seconds after a pause ends. This holds also while every worker task is inside a long run.
The log line `the runs of one model pause after host faults in a row` names the model.

**The boot probe.** At boot, the host sends `GET <base_url>/v1/models` with the key. Any status that is not 2xx, or a connect failure, writes one `warn` line.
The boot does not stop, because the gateway can be down for a short time during a deploy.
For a 404, the warning says that the route is off or missing. Agents on `anthropic` models need `[messages] enabled = true` on the gateway.
The route `/v1/chat/completions` is always mounted. Agents on `responses` models use `/v1/responses`, which needs `[responses] enabled = true`. The probe does not call a model route.

## Event ingress

SMA-787 adds the event inbox. A caller sends an event to an inbox, and the service stores it.
The ingress routes are mounted only when `[iam]` is set. The ingress needs `[iam]`, because every
request is authenticated through IAM.

| Route | Meaning |
|---|---|
| `POST /v1/inboxes/{inbox}/events` | Store one CloudEvent in the inbox. `{inbox}` is the inbox UUID. |
| `GET /v1/service-info` | Return the service descriptor. The slug is `agents`. |
| `GET /v1/approvals/{token}`, `POST /v1/approvals/{token}` | Read and decide a deferred tool call. They need `[iam]` and `[approvals]`. See the Approvals section. |

The `POST` route accepts only `application/cloudevents+json`. The service checks the request in
this order:

| Status | Code | Cause |
|---|---|---|
| 415 | `unsupported-content-type` | The content type is not `application/cloudevents+json`. |
| 413 | `request-too-large` | The body is larger than `ingress.max_body_bytes`. |
| 401 | `invalid-token` | The credential is missing, inactive or a DPoP credential. |
| 503 | `iam-unavailable` | The service cannot reach IAM. This includes the self-query of step 5. |
| 403 | `forbidden` | The inbox is unknown, or the caller has no right to write to it. |
| 400 | `invalid-request-body` | The body is not valid JSON. |
| 400 | `invalid-request-schema` | The body is not a valid CloudEvent, or its `type` starts with `agents.`. |
| 503 | `store-unavailable` | A database error occurred. The caller can retry. |
| 202 | none | The event is stored, or it is a duplicate. The body is `{"id": "<event uuid>"}`. |

An unknown inbox looks the same as an inbox that the caller may not write to. The service makes
the same IAM calls for both, and it gives the same `403`. When IAM is unavailable, both get `503`
`iam-unavailable`. So an IAM outage does not show which inboxes exist to a caller that is not the
owner. An OIDC caller that owns the inbox but is not a member of the inbox org gets `403` with no
IAM call, also during an outage. That answer does not reveal other inboxes. The owner of an inbox
needs no self-query, so an outage of the self-query does not stop the owner.

The probe for an unknown inbox makes the same IAM call, and writes the same denial-audit row, as
a non-owner request to an existing inbox. So it adds no new class of load.

The type `agents.approval.decision` is a host event. The ingress refuses it, as it refuses every type that starts with `agents.`. Only the reply route writes it, with the source `urn:paigasus:agents:approval`.

A duplicate returns the id of the stored row. A retry by the client gets the same body.
A `Content-Length` larger than the limit gives 413 before the authentication. A chunked body that
grows too large gives 413 after the authentication.

The service sets these fields. It does not trust the caller for them. `source` becomes
`urn:paigasus:agents:http:<principal PRN>`. `actorprn` becomes the PRN of the caller.
The service sets the relational column `inbox_event.thread_id` from `threadid` only if the thread
belongs to the inbox. Otherwise the column is null, and the event starts a new thread. The original
`threadid` extension stays in the stored `envelope` in both cases. The service sets `actorprn` in
the envelope and replaces any value from the caller.

`GET /v1/service-info` uses the same authentication and has no authorisation check. It reports the
capabilities `agents.registry` and `agents.operations` when `grpc_addr` is set, because the host
then serves `AgentService` and `OperatorService` over gRPC. It also reports `agents.approvals`
when `[iam]` and `[approvals]` are set, because the approval desk then exists. It reports
`agents.memory` when `memory.backend` is `postgres`. It reports `agents.timers` when `grpc_addr`
is set, because `OperatorService` holds the timer RPCs. It reports `agents.authoring` when
`grpc_addr` is set, because the host then serves `GetAgentOptions`. It reports `agents.external`
when `grpc_addr` is set, because the host then serves `ExternalAgentService` and
`AgentRouteService`. It reports `agents.external.credential` when `grpc_addr` and
`external_agents.recipient_public_key_file` are set, also when the file is missing. It shows that the
host can seal a credential of an external agent. Without `grpc_addr` the
capability list is empty.

### Authentication and authorisation

The credential is `Authorization: Bearer <secret>`. The service tries `IntrospectApiKey` first and
then `Introspect`. It does not use the `paigasus-org` header. The organization comes from the inbox.

An API key must have the scope Root or the organization of the inbox. Then two cases apply:

- The caller is the principal of the inbox. The caller is allowed. An OIDC user must also be a
  member of the organization of the inbox.
- The caller is another principal. The service asks IAM for `WriteInboxEvent` on the organization
  of the inbox. The role `agent_event_writer` grants only this action.

The service compares principals by UUID, not by string. The owner path does not run the IAM policy
`forbid-archived-writes`. An owner in an archived organization can still write to the own inbox.

## Agent API

An agent is a row of the table `agent`. It holds the name, the model, the instructions and the list
of tool names. The API makes, changes and archives agents, and binds an agent to a principal through
an inbox. The `[[agents]]` section of the configuration is removed. A configuration that has it, or
an `AGENT_HOST_AGENTS*` variable, fails the boot with the message "`[[agents]]` is removed; use the
agent API (SMA-852)". The API needs `[iam]`.

The API is on `http_addr` (REST) and, when `grpc_addr` is set, on `grpc_addr` (gRPC `AgentService`).
The service does not terminate TLS. The ingress or the mesh in front of it does.

| Route | RPC | Action |
|---|---|---|
| `POST /v1/agents` | `CreateAgent` | Make an agent. Answer 201. |
| `GET /v1/agents?org=<org PRN>` | `ListAgents` | List the agents of an organization. Optional `include_archived`, `page_size` (1 to 100), `page_token`. |
| `GET /v1/agents/{agent}` | `GetAgent` | Read one agent. |
| `PATCH /v1/agents/{agent}` | `UpdateAgent` | Replace `name`, `model`, `instructions` and `tools`. The body needs the current `version`. The optional `context` changes only the fields that it holds. |
| `DELETE /v1/agents/{agent}` | `ArchiveAgent` | Archive the agent. It keeps the row and frees the name. |
| `POST /v1/agents/{agent}/inboxes` | `CreateInbox` | Bind the agent to a principal. Answer 201. |
| `GET /v1/agents/{agent}/inboxes` | `ListInboxes` | List the inboxes of an agent. |
| `GET /v1/inboxes/{inbox}` | `GetInbox` | Read one inbox. |

`GetAgentOptions` is a gRPC call with no REST route (SMA-1001). It takes `org_prn` and needs
`ManageAgents` on that organization. The answer says what a new agent can use:

- `models`: the models that `CreateAgent` accepts for this organization, sorted. They come from
  the IAM model list of the host organization. See the Model gateway section. A model of the
  provider `anthropic`, `openai` or `openai_compatible` is an option. A model that supports only
  the Responses API is also an option. Another organization gets no model. A model that is too small
  for the default context policy is not an option. The default policy needs two things:
  `context_window_tokens` of at least `max_output_tokens` plus 33495, and `max_output_tokens` of at
  least 4096. The Compaction section holds the room rule. Before the host has its first model list,
  the call gives `model-registry-unavailable` (gRPC `UNAVAILABLE`).
- `tools`: the tools that `CreateAgent` accepts. `Bash` is absent when the host has no
  `[sandbox]`. The sandbox probe at boot has no effect on this list. `schedule_follow_up` and
  `create_schedule` also need `list_timers` and `cancel_timer`.
- `egress_allow_domains`: the `[egress].allow_domains` patterns, without a port and without
  repeats. Empty when the host has no `[egress]`. The list is for the whole host, and every
  `agent_admin` can read it.
- `gateway_org_taken`: true when an active agent of another organization uses a gateway model, that
  is, a served model of the IAM list.
  `CreateAgent` still checks this rule, because the state can change after the call.

`{agent}` and `{inbox}` are UUIDs. An answer gives the PRN of an agent in `agent` and the PRN of
an inbox in `inbox`. A path takes only the last segment of the PRN, which is the UUID. A page token
is opaque. Use it only with the same organization and filter that made it. The default page size is
50. The maximum page size is 100.

The field names differ between the transports. REST uses `org` and `principal`. gRPC uses
`org_prn` and `principal_prn`. The metadata of `invalid-agent-field` names the field of the
transport that was called. A negative `version` is `invalid-agent-field` over gRPC and
`invalid-request-schema` over REST.

```sh
# Make an agent. The answer holds the PRN of the agent in "agent".
# The path takes only the UUID, the last segment of the PRN.
AGENT=$(curl -sS -X POST http://localhost:8086/v1/agents \
  -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"org":"<org PRN>","name":"support","model":"<model id>",
       "instructions":"Answer the customer.","tools":[],
       "context":{"prompt_cache":"1h","overhead_budget_tokens":8000,"compaction":"summarize",
                  "compact_at_tokens":90000,"verbatim_runs":2,"summary_max_tokens":4096}}' | jq -r '.agent | split("/") | last')

# Bind the agent to a principal. The answer holds the PRN of the inbox in "inbox".
# Use the same extraction for GET /v1/inboxes/{inbox}.
curl -sS -X POST "http://localhost:8086/v1/agents/$AGENT/inboxes" \
  -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"principal":"<principal PRN>"}' | jq -r '.inbox | split("/") | last'
```

The optional `context` object is the context policy of the agent. `prompt_cache` is `off`, `5m` or
`1h`, and the default is `5m`. `overhead_budget_tokens` is 1 to 200000, and the default is 16000. On
create, an absent field gets the default. On update, an absent `context` or an absent field keeps
the stored value, so a partial update does not reset the policy. Every answer holds the full stored
`context`. Another `prompt_cache` value, or a value that is not a string, is `invalid-agent-field`
with the field `context.prompt_cache`. This is the same answer as in gRPC. A budget out of range is
`invalid-agent-field` with the field `overhead_budget_tokens`. A negative or non-integer budget is
`invalid-request-schema`. A field that is `null` is an absent field. A `context` that is `null` is
`invalid-request-schema`.

The budget is for the instructions, the tool definitions and the memory text of the run start. It
must be less than the input room of the model: `context_window_tokens` minus `max_output_tokens`.
This rule also applies to the default budget. On a model with an input room of 16000 or less, a
create with no budget is `invalid-agent-field` with the field `overhead_budget_tokens`, so the
caller must set a smaller budget. An update with a stored budget that is too large for its model
gets the same answer.

The `context` object also holds the compaction policy:
`{"compaction":"summarize","compact_at_tokens":90000,"verbatim_runs":2,"summary_max_tokens":4096}`.
`compaction` is `summarize`, `rotate` or `off`. An absent `compact_at_tokens` keeps the stored value.
A `compact_at_tokens` of `null` clears it, and the threshold is then three fifths of the input room.
This differs from `prompt_cache`, where `null` is an absent field. `verbatim_runs` is 0 to 10.
Another `compaction` value, or a value that is not a string, is `invalid-agent-field` with the field
`context.compaction`. The Compaction section holds the ranges and the room rule.
In gRPC, `compact_at_tokens = 0` clears the stored value.

The `model` must be a model that this host serves. A tool name must be a tool that this host has.
In a build with no model, every create fails with `unknown-model` until SMA-851 adds a model.

### Authorization

The service authenticates the caller as the event ingress does. Then it asks IAM about the
organization of the agent. Two IAM actions apply:

- `ManageAgents` allows create, update, archive and bind.
- `ReadAgents` allows get and list.

The role template `agent_admin` holds both actions at an organization. The role `org_admin` holds
`ReadAgents` only. An `org_admin` grants `agent_admin` with **Edit roles** on the Members page of
the organization in the IAM console. The IAM call `GrantRole` does the same, with the
`principal_prn`, the `role_key` `agent_admin` and the `scope_prn` of the organization. IAM audits
the grant. An API key must have the scope Root or the organization of the agent. An unknown id, an
id of another organization, a key of another organization and a missing right all give the same
403 answer.

A request with the header `paigasus-agent-egress` cannot make an admin write (SMA-954). It cannot
create, update or archive an agent, create an inbox, or write a credential or a delivery setting.
It gets 403 on REST and `PERMISSION_DENIED` on gRPC, before authentication. On REST, only `GET` and `HEAD`
pass. On gRPC, only these methods pass: `GetAgent`, `ListAgents`, `GetInbox`, `ListInboxes`,
`GetCredential`, `ListCredentials`, `GetDeliverySettings`, `ListDeadDeliveries`,
`GetExternalAgent`, `ListExternalAgents` and `ListAgentChanges`. So a new
write on these routes and services is refused by default. Two other routes do not use this rule.
The event route `POST /v1/inboxes/{inbox}/events` accepts a request with the header. The approval
routes refuse it, for a read too.

A bind checks the principal with the credential of the caller (IAM `CheckPrincipalBind`). The caller
can bind itself when it is an active member of the org of the agent. The caller can bind a service
account only when the account belongs to the org of the agent and the caller passes every D15 check
of a key issue at that org. The caller cannot bind another user. A refusal, an unknown principal and
a service account of another org all give the same answer. A holder of `ManageAgents` alone cannot
bind an agent to another principal. This limit applies only to other principals: a service account
needs the D15 checks and the same-org rule, and another user cannot be bound. A caller can still
bind itself.

### Rollout

IAM must deploy before the agent host. The new IAM has the starter policy revision 9 and knows the
actions `ManageAgents` and `ReadAgents`. An agent host that asks an older IAM about them gets
`InvalidAction`, and the API answers 503.

The starter policy id `agent_admin` can collide with a policy of the same id that an operator made.
IAM then refuses the upgrade with `StarterPolicyIdCollision`. Rename that policy before the IAM
upgrade.

### NATS channels

A `[[nats.channels]]` entry needs its inbox at boot. The API is mounted after that check. So make
the inbox through the API first, then add the channel and restart the service once. HTTP ingress
works at once, with no restart.

### Errors

| Status | Code | Meaning |
|---|---|---|
| 400 | `unknown-model` | The host does not serve the model. The metadata key `model` names it. |
| 400 | `unknown-tool` | The host does not have the tool. The metadata key `tool` names it. |
| 400 | `invalid-agent-field` | A field is empty, too long or not valid. The metadata key `field` names the field. |
| 400 | `invalid-pagination` | The page size is out of range. |
| 400 | `invalid-cursor` | The page token is not valid for this list. |
| 400 | `invalid-query-parameter` | A query parameter is not valid or occurs twice. REST only. |
| 400 | `invalid-request-body` | The body is not JSON. REST only. |
| 400 | `invalid-request-schema` | The JSON does not have the shape of the route. REST only. |
| 400 | `invalid-uuid` | A path segment is not a UUID. REST only. |
| 413 | `request-too-large` | The body is larger than the limit. REST only. |
| 409 | `agent-name-taken` | An active agent of the organization has this name. The agent can be an external agent, which `ListAgents` does not show. The text of the error says it. |
| 400 | `agent-credential-decision-required` | The URL of an external agent changes, a credential is stored, and the request does not say what happens to it. There is no metadata. |
| 400 | `agent-credential-not-configured` | The host has no `external_agents.recipient_public_key_file`, so it cannot seal a credential. The gRPC code is `FAILED_PRECONDITION`. There is no metadata. |
| 503 | `agent-credential-sealing-failed` | The host cannot use the public key file, or the seal failed. There is no metadata. |
| 409 | `agent-credential-changed` | A reseal ran or the public key changed during the call, and 3 tries failed. For the reseal call, see "The reseal calls". The gRPC code is `ABORTED`. There is no metadata. |
| 409 | `external-agent-limit-reached` | The organization has the maximum number of active external agents. The metadata key `limit` holds the number. The gRPC code is `FAILED_PRECONDITION`. |
| 409 | `agent-version-mismatch` | The `version` is not the current version. The metadata key `version` holds the current one. |
| 409 | `agent-archived` | The agent is archived. |
| 409 | `timer-not-active` (936) | The timer is not in a status that allows the change: a pause needs `active`, a resume needs `paused`, a cancel needs `active` or `paused`. The gRPC code is `FAILED_PRECONDITION`. There is no metadata. The answer holds no note and no failure text. |
| 409 | `event-not-dead` | The event is not dead, so a replay is refused. Not retryable. See "Operator API". |
| 409 | `replay-ends-approval` | The replay ends an approval of the thread, and the owner did not confirm it. Not retryable. |
| 409 | `inbox-exists` | The agent has an inbox for this principal. The metadata key `inbox` holds its PRN. |
| 409 | `sandbox-not-configured` | The agent lists the `Bash` tool, and the host has no `[sandbox]` section. The gRPC code is `FAILED_PRECONDITION`. There is no metadata. |
| 409 | `gateway-org-taken` | The model is a gateway model, and an active agent of another organization is on a gateway model. The gateway serves one organization. There is no metadata. |

**`egress_domains`.** An agent has the list `egress_domains`. It holds the host patterns that the
agent may reach through the egress proxy. An empty list means none. On a create, a missing value
means none. On an update, a missing value keeps the stored list, and an empty list clears it. The
list has at most 64 entries and no repeat. Each entry is a valid host pattern. The `[egress]`
key `allow_domains` must cover each entry. With no `[egress]` section, any entry is refused with
`invalid-agent-field` for the field `egress_domains`. See "Credentials".

The shared codes `invalid-token` (401), `forbidden` (403), `iam-unavailable` (503),
`store-unavailable` (503) and `internal` (500) also apply. The error envelope has the optional key
`metadata` when the error has metadata.

### External agents

An external agent is an agent that a different server runs (SMA-1039, ADR-0034). The host keeps
its address and its settings. The host does not run it and does not call its address. An external
agent has no instructions, no model, no tools and no inbox. The database refuses an inbox for it.
The API needs `[iam]`. It also works on a host with `worker.enabled = false`.

| Route | RPC of `ExternalAgentService` | Action |
|---|---|---|
| `POST /v1/external-agents` | `RegisterExternalAgent` | Register an agent. Answer 201. |
| `GET /v1/external-agents?org=<org PRN>` | `ListExternalAgents` | List the agents. The same optional parameters as `GET /v1/agents`. |
| `GET /v1/external-agents/{agent}` | `GetExternalAgent` | Read one agent. |
| `PATCH /v1/external-agents/{agent}` | `UpdateExternalAgent` | Change the fields that the body holds. The body needs the current `version`. A change of the URL can need a decision about the credential. |
| `PUT /v1/external-agents/{agent}/enabled` | `SetExternalAgentEnabled` | Set `enabled`. With no `version` there is no version check. |
| `PUT /v1/external-agents/{agent}/credential` | `SetExternalAgentCredential` | Set or replace the credential. The body is `{"version": <number>, "credential": "<value>"}`. |
| `DELETE /v1/external-agents/{agent}/credential?version=<number>` | `ClearExternalAgentCredential` | Remove the credential. |
| `PUT /v1/external-agents/{agent}/declared-framework` | `SetDeclaredFramework` | Declare the framework of the agent, or clear the value. The body is `{"version": <number>, "framework": "<value>"}`. |
| `DELETE /v1/external-agents/{agent}` | `ArchiveExternalAgent` | Archive the agent. It keeps the row, frees the label and removes the credential. |
| `GET /v1/external-agents/{agent}/changes` | `ListAgentChanges` | List the change record, newest first. |

```sh
curl -sS -X POST http://localhost:8086/v1/external-agents \
  -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"org":"<org PRN>","label":"support","url":"https://agent.example.com/run","protocol":"ag_ui","entry_paths":["interactive"]}'
```

- `label` has 1 to 64 characters of `[A-Za-z0-9_-]`. It is unique among the active external agents
  of the organization with no regard to case. An active hosted agent with the same name also takes
  it. It cannot change. `mcp`, `inbox-run` and `approvals` are reserved.
- `url` has the scheme `https` or `http` and at most 2048 bytes. User info, a query and a fragment
  are refused. Do not put a secret into the path. The host stores the parsed form.
- `protocol` is `ag_ui`. `protocol_version` must then be empty.
- `entry_paths` accepts only `interactive`. An empty list permits no call.
- `description` has at most 512 characters. `allow_system_messages` is `false` by default.
- `health_path` starts with one `/` and has at most 256 bytes. An empty text clears it.

`version` increases with each change of a value. `route_generation` increases only with a change of
the URL, the protocol, the protocol version, `enabled`, the entry paths, `allow_system_messages` or the
credential. A reseal changes neither number.
A change of the URL or of the health path clears the result of the last health probe. A change of
the URL, a new credential and a removed credential set the credential result to not known. A change of
the URL also clears the detected framework and its history. An archive
stops the health probes of the agent. An archive keeps the credential result.

**Rights.** A write needs the IAM action `ManageExternalAgents` on the organization. The role
`external_agent_registrar` holds only this action, and `agent_admin` holds it too. A read needs that action or `ReadAgents`. A caller with only
`ReadAgents` gets the URL without its path, no `health_path` and no digest, and
`address_redacted` is `true`. A request with the agent marker (`paigasus-agent-egress`) can only read,
and its read counts only `ReadAgents`. So it always gets this reduced view.

**Change record.** Each change adds one row in the same transaction. The row holds the time, the
principal, the type of the credential, the id of the API key, the version and the names of the
changed fields. A change of the URL also holds the old and the new origin and the SHA-256 digests of
the two full URLs. No row holds a path.

Three actions are for the credential: `set_credential`, `clear_credential` and `reseal_credential`.
Their rows have no changed fields. A registration or an update that also writes the credential stays one
row, with `credential` in the changed fields. No row holds a value, a blob or a key id.

Two actions are for the declared framework: `set_declared_framework` and `clear_declared_framework`.
Their rows name the field and not the value.

**Routes for the gateway.** The gRPC call `AgentRouteService.ListAgentRoutes` returns the enabled and
active external agents of one organization. It has no REST route. It needs the IAM action
`ReadAgentRoutes`, which the role `agent_gateway` holds at Root. The scope of the API key is not a
rule for this call: only the IAM decision counts. The answer leaves out an agent in two cases:

- The row holds a word that this binary does not know.
- The agent has a credential, and the request does not set `accepts_sealed_credentials`. So a gateway
  that cannot send the credential answers 404 `agent-not-found` for this agent after its next load of
  the routes. A gateway later than 0.12.0 sets the field and sends the credential. An older gateway does
  not.

For each agent that it leaves out, the host logs a warning and adds 1 to
`agent_host_agent_routes_skipped_total`. A route with a credential holds the sealed blob and its
generation. The host cannot open the blob.

**Route changes for the gateway.** The gRPC call `ListAgentRouteChanges` of the same service returns the
organizations whose routes changed after a cursor, over all organizations (SMA-1175). It has no REST route and
needs the same IAM action at Root. One answer has at most 5000 organizations. A gateway calls it each 30 s and
then loads only these organizations. With a `[nats]` section, the host also publishes the event
`agents.route.changed` after each write. A credential report of a gateway that changes the stored credential
result counts as such a write: it gets a change number, it is in the answer of this call, and it has its event. It
ends no stream of a gateway. The event is a hint: a lost one costs only time. The times and the limits
are in `docs/ops/RUNBOOK-external-agents.md`, section 7.

**Probe work for the gateway.** The same service has two more gRPC calls (SMA-1047). They have no REST
route. Each one needs the IAM action `ReportAgentObservations` at Root, which the role `agent_gateway`
holds. The calls work over all organizations, and the scope of the API key is not a rule for them.

- `ClaimAgentProbes` returns the active agents whose probe is due, also the disabled ones. The caller
  names the probe kinds that it can run: health and detection. An empty list means health only. A
  caller that names only probe kinds that the host does not know gets no agent. One call returns at
  most 50 probes. The answer holds no credential. `claim_secs` is the length of the claim. When no
  report of a claim arrives, the agent is due again at the later of its due time and the end of the
  claim. So a `claim_secs` that is larger than the period then makes the real period longer.
- **The detection probe** (SMA-1052) has its own due time and its own claim. An agent is due at once
  after its registration and after a change of its URL. After a stored report, it is due again after
  `detection_period_secs`. With no stored report, it is due again after one hour. The two times have a
  jitter of 10 %. An archived agent is never due.
- `ReportAgentObservations` stores the results of the health probes, what an agent did with its
  credential at a real call, and the detected framework. One call has at most 100 entries. A longer list is refused with
  `invalid-agent-field` for the field `reports`, and the host stores none of them. The host stores the
  entries in their order.

A fence protects each stored value. The host ignores a result when the route generation changed. It
also ignores a result with a claim when a later claim or a new address ended the claim. When the route
generation of an active agent changed and the claim of the result is the right one, the host
makes the agent due at once. A framework result can have no claim. Then only the generation is its
fence, and the schedule does not change. An entry that is late or not valid adds 1 to `ignored` in the answer. It
is not an error.

Nothing calls the two calls before a gateway that probes. Until then, `reachability` of each external
agent stays `not_checked`.

**The framework of an external agent.** The host stores two values (SMA-1050). The detected value comes from
the reports of the gateway. The declared value comes from an admin with `ManageExternalAgents`. The answer
also has the effective value: the declared value if there is one, else the detected value.

- **The values are for display only.** An agent can forge each signal. So no value is in the route answer, in a
  request to IAM, in a policy, in a grant or in a limit.
- **The effective value** has a `source`: `declared`, `detected` or `none`. With no declared value and no
  report, it is `unknown` with the reason `no-observation`. When the last report says `unknown`, the reason is
  `not-identified`.
- **The detected value** is `helikon`, `strands`, `langgraph`, `langchain` or `unknown`. It can have a version.
  A known framework has a confidence (`low`, `medium` or `high`). The evidence is the list of the rules that
  matched in the last report. The host sets the times.
- **The history** holds the 10 values before the current one, newest first. A new framework or a new version
  adds an entry. A new confidence adds none.
- **The declared value** is one of the detected values or a custom name of at most 64 characters. Control
  characters and a space at the start or at the end are refused with `invalid-agent-field` for the field
  `framework`. An empty text clears the value. The stored value again changes nothing. A change increases
  `version` and adds a change row. It does not change `route_generation`, and it gives no route change.
- **A report** changes no number of the record and gives no route change. It counts only for the current
  route generation of an active agent.
- **The limits of a report.** The framework is one of the five values. The version has at most 64 characters of
  `[A-Za-z0-9.+_-]`. A report has at most 32 evidence items. A rule id has 1 to 64 characters of `[a-z0-9._-]`,
  and an evidence value has at most 128 printable ASCII characters. `unknown` has no version and no confidence.
- **A report over a limit** is refused as a whole. It adds 1 to `ignored`, and the host logs the name of the
  field and not the value. The stored detection stays. The health entries and the credential entries of the
  same call are stored.

The gateway sends a framework report after a detection probe (SMA-1052). An older gateway sends none. Then
the effective value is the declared value or `unknown`.

IAM must know the actions of this section first. An older IAM gives `InvalidAction`, and the API answers 503.

#### The credential of an external agent

An admin can give each external agent one bearer credential (SMA-1045). The host seals it to the public
key of the gateway and stores only the sealed blob. The host cannot open the blob. The setting is
`external_agents.recipient_public_key_file`. The capability `agents.external.credential` shows that the
host has the setting.

- **The value** has 1 to 4096 bytes, each one from `0x21` to `0x7E`. So a space, a line end and the
  prefix `Bearer ` are refused with `invalid-agent-field` for the field `credential`. The host does not
  trim the value.
- **No answer returns the value.** Each answer with an agent holds `credential_set`. Each reader of the
  agent can see it.
- **A set and a clear need `version`.** An old version gives `agent-version-mismatch`. So a credential
  never goes to a URL that the admin did not see. An archived agent gives `agent-archived`.
- **A clear** needs no public key. With no stored credential, it changes nothing and adds no change row.
- **A registration** accepts the optional field `credential`. For REST, `null` is the same as no field.
- **A disabled agent** keeps its credential. An archive removes it.

**Change the URL.** The credential belongs to one URL, and it never moves to a new URL. In the body of
`PATCH`, the field `credential` is the decision. A string is a new credential, `null` removes the stored
one, and no field says nothing. In gRPC, the fields are `new_credential` and `remove_credential`.
`remove_credential = false` says nothing. The host compares the stored form of the URL.

| Credential stored | URL changes | The request says | Result |
|---|---|---|---|
| yes | yes | nothing | Refused with `agent-credential-decision-required`. |
| yes | yes | new credential | New URL and new credential, in one transaction. |
| yes | yes | remove | New URL and no credential. |
| no | yes | nothing or remove | New URL and no credential. |
| no | yes | new credential | New URL and new credential. |
| yes or no | no, but the request holds a `url` | new credential or remove | The host sets or removes the credential. |
| yes or no | the request holds no `url` | new credential or remove | Refused with `invalid-agent-field` for the field `credential`. Use `PUT` or `DELETE` on the credential route. |

**A write reaches the gateway with a delay.** The gateway uses the new state in about 1 s when the
route change event arrives, and in a little more than 30 s without it. When it cannot load the routes, it
uses the old state for at most 300 s. Then it answers 503
(`agent-registry-unavailable`) until a load is successful. While it uses the old state, it can call the
agent with the state before the write. So keep an old credential valid at the agent for 300 s after the
write.

**A removal is not a revocation.** A person who can write in the database can put back an old blob, and
the gateway opens it. To revoke a credential, revoke it at the agent.

**The reseal calls.** After a change of the gateway key, the command `model-credentials reseal` of the
gateway seals each credential again. It uses two calls, which have no REST route:

- `ListExternalAgentCredentialsToReseal` lists the blobs that are not for the current public key, over
  all organizations. The list holds the disabled agents too. With no public key setting, it holds each
  blob, and `recipient_key_id` is empty.
- `ResealExternalAgentCredential` stores a new blob for one agent. If the stored generation or key id is
  not the expected one, the answer is `agent-credential-changed`. An agent that is unknown or has no
  credential gives the same answer.

Both calls need the IAM action `ResealAgentCredentials` at Root. The role `agent_credential_resealer`
holds only this action, and `platform_admin` holds it too. The scope of the API key is not a rule here.
An IAM that does not know the action makes both calls fail with `iam-unavailable`. The other calls work.

The operator steps are in `docs/ops/RUNBOOK-agent-host.md`, "The credentials of external agents". The
steps of a key rotation are in `docs/ops/RUNBOOK-model-credentials.md`, section 5.

### Rollback

A binary does not start on a database that holds a migration that the binary does not know. The
boot runs the migrations first. The migrator reads `agent_host_migrations` before it applies
anything, and it stops with an error for each row that has no migration in the binary. So a
rollback past a migration always needs a manual step.

#### m0021: the detection work of the external agents

Migration `m0021_add_agent_detection_work` adds three columns to `agent_observation`: `detection_due_at`,
`detection_claim_expires_at` and `detection_claim_seq`. They hold the schedule of the detection probes of
each external agent (SMA-1052). Each existing active external agent is due at once. An archived one is
never due. The host and the egress-proxy sidecar of this release need the migration. An old binary that
RESTARTS after m0021 does not start, because it does not know the migration.

**Upgrade order.** Deploy the new agent host first. Its boot applies the migration. Deploy the new
egress-proxy sidecar after the host, or together with it: the sidecar waits for m0021, because it is the
last migration. Deploy a gateway that runs detection probes after the host. An old replica that still
runs works with the new columns. But a change of the URL there does not make the agent due for a new
detection. The agent then shows the framework of the old URL until the next detection that completes. That
detection is normally due within `external_agents.detection_period_secs` plus 10 %. So replace all replicas
before an admin changes a URL.

**Rollback.** The old binary does not run `down`. Do these steps in this order:

1. Stop every pod of the new version and the egress-proxy sidecar first.
2. Run the block below. The block loses only the schedule of the detection probes. It keeps each
   detection result and each value that an admin set. After a new upgrade, each active agent is due at
   once.
3. Remove `external_agents.detection_period_secs` and `AGENT_HOST_EXTERNAL_AGENTS__DETECTION_PERIOD_SECS`
   when they are set. The old binary does not start with a key that it does not know.

The sidecar of the m0020 release waits for `m0020_add_agent_framework`, and it starts after step 2. A
gateway that runs detection probes works with the old host: it gets no detection work.

```sql
BEGIN;
ALTER TABLE agent_observation DROP COLUMN detection_due_at, DROP COLUMN detection_claim_expires_at, DROP COLUMN detection_claim_seq;
DELETE FROM agent_host_migrations WHERE version = 'm0021_add_agent_detection_work';
COMMIT;
```

The test `the_manual_rollback_of_m0021_in_the_readme_works` in `tests/schema_pg.rs` runs this block.

#### m0020: the framework of the external agents

Migration `m0020_add_agent_framework` adds the column `declared_framework` to `agent_external` and seven
columns `detected_*` to `agent_observation`. They hold the framework that an admin declared, and the last
detection result with its evidence and its history. Each existing external agent has no value. The host and
the egress-proxy sidecar of this release need the migration. An old binary that RESTARTS after m0020 does
not start, because it does not know the migration.

If m0021 is applied, first run its block (`#### m0021`, above).

**Upgrade order.** Deploy the new agent host first. Its boot applies the migration. Deploy the new
egress-proxy sidecar after the host, or together with it: the sidecar waits for the last migration
(`#### m0021`, above). From a version before 0.13.0, stop all old pods first: the same boot then also applies m0018,
and an old pod can block the two together. Replace all replicas before an admin declares a framework. An old replica that still runs
cannot list the changes of an agent with a declared value, and a change of the URL there does not clear the
detection.

**Rollback.** The old binary does not run `down`. Do these steps in this order:

1. Stop every pod of the new version and the egress-proxy sidecar first.
2. Run the block below. The block loses the declared frameworks and the detection results. After a new
   upgrade, an admin must declare each framework again. The block also deletes the change rows with the
   words `set_declared_framework` and `clear_declared_framework`, because an older host cannot read a list
   that holds them. It keeps every agent and every other change row.

The sidecar of the m0019 release waits for `m0019_create_agent_route_feed`, and it starts after step 2.

```sql
BEGIN;
DELETE FROM agent_change WHERE action IN ('set_declared_framework', 'clear_declared_framework');
ALTER TABLE agent_observation DROP COLUMN detected_framework, DROP COLUMN detected_version, DROP COLUMN detected_confidence, DROP COLUMN detected_first_at, DROP COLUMN detected_last_at, DROP COLUMN detected_evidence, DROP COLUMN detected_history;
ALTER TABLE agent_external DROP COLUMN declared_framework;
DELETE FROM agent_host_migrations WHERE version = 'm0020_add_agent_framework';
COMMIT;
```

The test `the_manual_rollback_of_m0020_in_the_readme_works` in `tests/schema_pg.rs` runs this block.

#### m0019: the change numbers of the external agent routes

Migration `m0019_create_agent_route_feed` adds two tables. `agent_route_head` has one row with the last
change number and the epoch of the numbers. `agent_route_org` has one row for each organization whose
external agents changed after the migration. Each write that adds a row to `agent_change` takes the next
number, except a write of the declared framework. The host and the egress-proxy sidecar of this release need the migration. An old binary that
RESTARTS after m0019 does not start, because it does not know the migration.

If m0021 is applied, first run its block (`#### m0021`, above). Then, if m0020 is applied, run its
block (`#### m0020`, above).

**Upgrade order.** Deploy the new agent host first. Its boot applies the migration. Deploy the new
egress-proxy sidecar after the host, or together with it: the sidecar waits for the last migration
(`#### m0021`, above). Replace all replicas. An old replica that still runs gives its writes no number.

**Rollback.** The old binary does not run `down`. Do these steps in this order:

1. Stop every pod of the new version and the egress-proxy sidecar first.
2. Run the block below. The block loses the change numbers. It loses no value that an admin set. A
   later upgrade makes a new epoch, so no reader uses an old number with the new tables.

The sidecar of the m0018 release waits for `m0018_add_agent_probe_work`, and it starts after step 2.

```sql
BEGIN;
DROP TABLE agent_route_org, agent_route_head;
DELETE FROM agent_host_migrations WHERE version = 'm0019_create_agent_route_feed';
COMMIT;
```

The test `the_manual_rollback_of_m0019_in_the_readme_works` in `tests/schema_pg.rs` runs this block.

#### m0018: the probe work of the external agents

Migration `m0018_add_agent_probe_work` adds five columns to `agent_observation`: `credential_result`,
`credential_checked_at`, `health_due_at`, `health_claim_expires_at` and `health_claim_seq`. They hold
the credential result and the schedule of the health probes of each external agent. Each existing
active external agent is due at once. An archived one is never due. The host and the egress-proxy
sidecar of this release need the migration. An old binary that RESTARTS after m0018 does not start,
because it does not know the migration.

If m0021 is applied, first run its block (`#### m0021`, above). Then, if m0020 is applied, run its
block (`#### m0020`, above). Then, if m0019 is applied, run its
block (`#### m0019`, above).

**Rollback.** The old binary does not run `down`. Do these steps in this order:

1. Stop every pod of the new version and the egress-proxy sidecar first.
2. Run the block below. The block loses the credential results and the probe schedule. It loses no
   value that an admin set.

The sidecar of the m0017 release waits for `m0017_add_agent_credential`, and it starts after step 2.

```sql
BEGIN;
ALTER TABLE agent_observation DROP COLUMN credential_result, DROP COLUMN credential_checked_at, DROP COLUMN health_due_at, DROP COLUMN health_claim_expires_at, DROP COLUMN health_claim_seq;
DELETE FROM agent_host_migrations WHERE version = 'm0018_add_agent_probe_work';
COMMIT;
```

The test `the_manual_rollback_of_m0018_in_the_readme_works` in `tests/schema_pg.rs` runs this block.

#### m0017: the credentials of the external agents

Migration `m0017_add_agent_credential` adds two columns to `agent_external`. `credential_blob` holds
the sealed credential of an external agent. `credential_generation` counts the changes of the
credential. Each existing external agent has no credential and the generation 0. The host and the
egress-proxy sidecar of this release need the migration. An old binary that RESTARTS after m0017
does not start, because it does not know the migration.

If m0021 is applied, first run its block (`#### m0021`, above). Then, if m0020 is applied, run its
block (`#### m0020`, above). Then, if m0019 is applied, run its
block (`#### m0019`, above). Then, if m0018 is applied, run its
block (`#### m0018`, above).

**Rollback.** The old binary does not run `down`. Do these steps in this order:

1. Stop every pod of the new version and the egress-proxy sidecar first.
2. Run the block below. The block loses every credential of an external agent. After a new upgrade,
   an admin must set each credential again. The block also deletes the change rows with the words
   `set_credential`, `clear_credential` and `reseal_credential`, because an older host cannot read a
   list that holds them. It keeps every agent and every other change row.

The sidecar of the m0016 release waits for `m0016_create_external_agent`, and it starts after step 2.

```sql
BEGIN;
DELETE FROM agent_change WHERE action IN ('set_credential', 'clear_credential', 'reseal_credential');
ALTER TABLE agent_external DROP COLUMN credential_blob, DROP COLUMN credential_generation;
DELETE FROM agent_host_migrations WHERE version = 'm0017_add_agent_credential';
COMMIT;
```

The test `the_manual_rollback_of_m0017_in_the_readme_works` in `tests/schema_pg.rs` runs this block.

#### m0016: the external agents

Migration `m0016_create_external_agent` adds the column `kind` to `agent`. Each existing agent gets
the kind `hosted` and keeps each value. It adds the tables `agent_external`, `agent_observation` and
`agent_change`. It adds the column `agent_kind` and a foreign key to `inbox`, so an external agent
cannot have an inbox. The migration takes an `ACCESS EXCLUSIVE` lock on `inbox` and then on `agent` for
a short time.

**Running replicas.** The lease poll of an old replica takes its locks in the same order, so it waits
for the migration and does not deadlock with it. Some rare writes of an old replica lock `agent` first,
for example the archive of an agent. Postgres can then stop the write or the migration with
`deadlock detected`. It undoes the stopped transaction as a whole. A stopped migration ends the boot,
and the next start tries it again. To prevent this, stop the old pods before the new pod applies m0016.
The `Recreate` strategy does this (the chart uses it).

An old binary that still runs does not know the kind. It shows an external agent as an agent with
no model. So replace all replicas before you register the first external agent. An old binary that
RESTARTS after m0016 does not start, because it does not know the migration.

If m0021 is applied, first run its block (`#### m0021`, above). Then, if m0020 is applied, run its
block (`#### m0020`, above). Then, if m0019 is applied, run its
block (`#### m0019`, above). Then, if m0018 is applied, run its
block (`#### m0018`, above). Then, if m0017 is applied, run its block (`#### m0017`, above).

**Rollback.** The old binary does not run `down`. Do these steps in this order:

1. Stop every pod of the new version and the egress-proxy sidecar first.
2. Save the external agents if you need them again. The block deletes them and their change record.
   `\copy (SELECT a.org_id, a.name, x.* FROM agent a JOIN agent_external x ON x.agent_id = a.id) TO 'external.csv' CSV HEADER`
   writes them to a file. The file holds the full URLs.
3. Run the block below. It keeps every hosted agent and every inbox.

The sidecar of the m0015 release waits for `m0015_add_timer_paused`, and it starts after step 3.

```sql
BEGIN;
ALTER TABLE inbox DROP CONSTRAINT inbox_hosted_agent_fk, DROP COLUMN agent_kind;
DROP TABLE agent_change;
DROP TABLE agent_observation;
DROP TABLE agent_external;
DELETE FROM agent WHERE kind = 'external';
DROP INDEX agent_external_label_active;
ALTER TABLE agent DROP CONSTRAINT agent_org_id_kind, DROP CONSTRAINT agent_external_is_empty, DROP CONSTRAINT agent_kind_words, DROP COLUMN kind;
DELETE FROM agent_host_migrations WHERE version = 'm0016_create_external_agent';
COMMIT;
```

The test `the_manual_rollback_of_m0016_in_the_readme_works` in `tests/schema_pg.rs` runs this block.

#### m0015: the paused timer status

Migration `m0015_add_timer_paused` lets a timer have the status `paused`. It replaces the CHECK
`timer_status_check` with `timer_status_words`. It replaces the index `timer_inbox_active` with
`timer_inbox_live`, and it adds the index `timer_inbox_agent_listed`. An old binary does not know
the status `paused`. It never selects a `paused` row, so it ignores a paused timer, and an archive
on an old binary does not cancel a paused timer. An old binary that RESTARTS after m0015 does not
start, because it does not know the migration. The upgrade rule is the same as in the CHANGELOG
and the runbook: run m0015 before an agent definition lists a timer tool. Replace all replicas
before an operator pauses a timer. The runbook `docs/ops/RUNBOOK-agent-host.md`, section "Upgrade
order for migration m0015", gives the steps.

If m0021 is applied, first run its block (`#### m0021`, above). Then, if m0020 is applied, run its
block (`#### m0020`, above). Then, if m0019 is applied, run its
block (`#### m0019`, above). Then, if m0018 is applied, run its
block (`#### m0018`, above). Then, if m0017 is applied, run its block (`#### m0017`, above). Then, if
m0016 is applied, run its block (`#### m0016`, above). Do not run the block of a migration that is not
applied: it fails.

**Rollback.** The old binary does not run `down`. Do these steps in this order:

1. Stop every pod of the new version and the egress-proxy sidecar first.
2. Run the first block below. It takes an `ACCESS EXCLUSIVE` lock on `timer`. It sets each
   `paused` row to `cancelled`, because the old CHECK does not allow `paused`. A cancelled timer
   does not come back. It drops the two new indexes and the new CHECK. It restores the old index
   and the old CHECK `timer_status_check`.
3. The block deletes the m0015 row of `agent_host_migrations`.
4. Run the second block if the old binary will fire the active agent timers, and no operator
   control exists for them. The old binary has no pause. The second block cancels each active
   `agent` timer. It is optional. It does not touch `system` timers, so approval expiry stays.

The sidecar of the m0014 release waits for `m0014_add_replay`, and it starts after step 3.

```sql
BEGIN;
LOCK TABLE timer IN ACCESS EXCLUSIVE MODE;
UPDATE timer SET status = 'cancelled', updated_at = now() WHERE status = 'paused';
DROP INDEX timer_inbox_agent_listed;
DROP INDEX timer_inbox_live;
CREATE INDEX timer_inbox_active ON timer (inbox_id) WHERE status = 'active';
ALTER TABLE timer DROP CONSTRAINT timer_status_words;
ALTER TABLE timer ADD CONSTRAINT timer_status_check CHECK (status IN ('active', 'done', 'cancelled', 'failed'));
DELETE FROM agent_host_migrations WHERE version = 'm0015_add_timer_paused';
COMMIT;
```

The optional statement:

```sql
UPDATE timer SET status = 'cancelled', updated_at = now() WHERE origin = 'agent' AND status = 'active';
```

The test `the_manual_rollback_of_m0015_in_the_readme_works` in `tests/schema_pg.rs` runs the two
SQL blocks above.

#### m0014: the dead reason and the replay facts

Migration `m0014_add_replay` adds four columns to `inbox_event`: `dead_reason`, `replay_count`,
`replayed_at` and `replayed_by`. It adds the CHECK `inbox_event_dead_reason_status` and five
indexes. An older binary reads and writes the table with no change in the schema, because the new
columns are nullable or have a default, and the older writers of `dead` leave `dead_reason` NULL.
This is true for the schema only. The migration holds an `ACCESS EXCLUSIVE` lock on `inbox_event`
and locks the tables in another order than an old worker. So stop the old pods before the new pod
applies m0014, and use the `Recreate` strategy (the chart does). An old pod that RESTARTS after
m0014 does not start, for the same reason as with m0013.

**Rollback.** The old binary does not run `down`. Do these steps in this order:

1. Stop every pod of the new version and the egress-proxy sidecar first.
2. Run the block below. It drops the five indexes, the CHECK and the four columns. It keeps every
   row. The dead reason and the replay facts are lost.
3. The block deletes the m0014 row of `agent_host_migrations`.

If m0015 is applied, roll it back first with its own block (`#### m0015` above). If you also
roll back m0013, run this block first. The m0013 block sets events to `dead`. It needs no m0014
column, and it leaves `dead_reason` empty.

The sidecar of the older release needs the last migration that is still applied:

- After this block only, the database ends at m0013. The sidecar of the m0013 release waits for
  `m0013_create_pending_tool_call`, and it starts after step 3.
- After this block and the m0013 block, the database ends at m0012. The sidecar of the m0012
  release waits for `m0012_create_credential`, and it starts after the m0013 block.

```sql
BEGIN;
DROP INDEX run_event_by_event;
DROP INDEX run_by_time;
DROP INDEX inbox_event_dead;
DROP INDEX inbox_event_by_time;
DROP INDEX inbox_event_by_status;
ALTER TABLE inbox_event DROP CONSTRAINT inbox_event_dead_reason_status;
ALTER TABLE inbox_event DROP COLUMN dead_reason, DROP COLUMN replay_count, DROP COLUMN replayed_at, DROP COLUMN replayed_by;
DELETE FROM agent_host_migrations WHERE version = 'm0014_add_replay';
COMMIT;
```

The test `the_manual_rollback_of_m0014_in_the_readme_works` in `tests/schema_pg.rs` runs the SQL
block above.

#### m0013: pending tool calls

Migration `m0013_create_pending_tool_call` makes the table `pending_tool_call`. It adds the column
`timer.deferral_id` and the column `inbox_event.parked_on`. It also lets a run with the status
`deferred` hold a report. An old pod that RESTARTS after m0013 does not start, for the same
reason as with m0012. An old host also does not know the rows of the table. It would run a
deferred thread without the resolutions of its open tool calls.

**Rollback.** The old binary does not run `down`. Do these steps in this order:

1. Do not start the old pods until the block below has run. Stop every pod of the new version
   and the egress-proxy sidecar first.
2. The block clears the report of each deferred run, because the old `run_report_check` does not
   allow the status `deferred`.
3. The block closes each thread with an open deferral. A session with an open deferral cannot
   run again without resolutions. The block also unparks each parked event. The thread of an open
   approval is closed, and the open approvals are lost.
4. The block sets each delivery of an `approval_request` message that is still `pending` or
   `sending` to `dead`, with the error `rolled back`. The old dispatcher accepts this kind. It
   would send an approval link for a call that no longer exists.
5. The block sets each inbox event of the approval feature that is still `pending` to `dead`, with
   the error `rolled back`. These are the decision events of the reply route (source
   `urn:paigasus:agents:approval`) and the fired expiry timers (system timer source, with a
   `deferralId` in the data). The old binary would claim them. It would start an agent run on a
   new thread and show them to the model as ordinary events. The agent timers stay unchanged.
6. The block cancels the active system timers that carry a deferral id. Then it drops the table,
   the two columns with their indexes, and it restores `run_report_check` of m0009.
7. The block deletes the m0013 row of `agent_host_migrations`.

The old egress-proxy sidecar waits for m0012, so it starts after step 7. If m0014 is applied,
roll it back first (`#### m0014` above). The m0013 block also runs after the m0014 rollback. If
you also roll back m0012 or an older migration, do their steps after these.

```sql
BEGIN;
UPDATE run SET report = NULL WHERE status = 'deferred';
UPDATE thread SET closed = true, open_deferral = false WHERE open_deferral;
UPDATE inbox_event SET not_before = now() WHERE parked_on IS NOT NULL AND status = 'pending';
UPDATE outbox_delivery SET state = 'dead', last_error = 'rolled back', claim_expires_at = NULL WHERE state IN ('pending', 'sending') AND message_id IN (SELECT id FROM outbox_message WHERE kind = 'approval_request');
UPDATE inbox_event SET status = 'dead', last_error = 'rolled back' WHERE status = 'pending' AND (source = 'urn:paigasus:agents:approval' OR (source = 'urn:paigasus:agents:timer:system' AND envelope -> 'data' ->> 'deferralId' IS NOT NULL));
UPDATE timer SET status = 'cancelled' WHERE deferral_id IS NOT NULL AND status = 'active';
DROP TABLE pending_tool_call;
DROP INDEX timer_deferral_active;
ALTER TABLE timer DROP COLUMN deferral_id;
DROP INDEX inbox_event_parked;
ALTER TABLE inbox_event DROP COLUMN parked_on;
ALTER TABLE run DROP CONSTRAINT run_report_check;
ALTER TABLE run ADD CONSTRAINT run_report_check CHECK (report IS NULL OR (report IN ('message', 'silent') AND status IN ('completed', 'stopped')));
DELETE FROM agent_host_migrations WHERE version = 'm0013_create_pending_tool_call';
COMMIT;
```

The test `the_manual_rollback_of_m0013_in_the_readme_works` in `tests/schema_pg.rs` runs the SQL
block above.

#### m0012: the credential vault

Migration `m0012_create_credential` makes the tables `credential` and `credential_token`. It also
adds the column `agent.egress_domains`. See "Credentials".

An old pod that already runs continues to work, because the new column has a default. An old pod
that RESTARTS after m0012 does not start. It stops with exit code 1, and the message says that the
file of the migration `m0012_create_credential` is missing. So do not restart an old pod after the
first new pod migrated.

**Rollback.** The old binary does not run `down`. Stop every pod of the new version and the
egress-proxy sidecar first. Then do one of these steps:

- Restore a backup that was made before the upgrade.
- Or run these statements, and then start the old image. They DELETE every credential, every
  sealed token and the egress domains of every agent. Do this only when you accept that loss. If
  you also roll back m0011 or an older migration, do their steps after these.

```sql
BEGIN;
ALTER TABLE agent DROP COLUMN egress_domains;
DROP TABLE credential_token;
DROP TABLE credential;
DELETE FROM agent_host_migrations WHERE version = 'm0012_create_credential';
COMMIT;
```

The test `m0012_down_drops_the_tables_and_the_column` in `tests/schema_pg.rs` runs the same `down`
statements against Postgres. The test `the_manual_rollback_of_m0012_in_the_readme_works` runs the
SQL block above.

#### m0011: the lease release flags

Migration `m0011_add_lease_release_flags` adds the columns `released` and `taken_over` to the
table `inbox_lease`. The columns let the host count a lease takeover for the metric
`agent_host_lease_takeovers_total`.

During a rollout, an old pod that already runs continues to work. The new columns have defaults,
and the old statements name their columns. An old pod that RESTARTS after m0011 does not start. It
stops with exit code 1 and this message:

```text
Error: migration failed under the advisory lock: Custom Error: Migration file of version 'm0011_add_lease_release_flags' is missing, this migration has been applied but its file is missing
```

So do not restart an old pod, and do not scale the old version up, after the first new pod migrated.
During the rollout, the takeover count can be too high or too low. See the runbook
`docs/ops/RUNBOOK-agent-host.md`, section 2.2.1.

**Rollback.** The old binary does not run `down`. Stop every pod of the new version first. Then do
one of these steps:

- Restore a backup that was made before the upgrade.
- Or run these statements, and then start the old image. They delete the two flag columns of
  `inbox_lease`. Every row stays. If you also roll back m0010 or m0009, do their steps after
  these.

```sql
BEGIN;
ALTER TABLE inbox_lease DROP COLUMN taken_over, DROP COLUMN released;
DELETE FROM agent_host_migrations WHERE version = 'm0011_add_lease_release_flags';
COMMIT;
```

The test `m0011_down_drops_only_the_two_columns` in `tests/schema_pg.rs` runs the same `down`
statement against Postgres. The test
`the_manual_rollback_of_m0011_in_the_readme_works` runs the SQL block above.

#### m0010: the sending index

Migration `m0010_add_outbox_sending_index` adds the partial index `outbox_delivery_sending_idx`.
It changes no data. An old pod that already runs continues to work with the schema. An old pod that
RESTARTS after m0010 does not start, for the same reason as with m0009.

If the database also has m0011, do the rollback steps of m0011 first.

**Rollback.** The old binary does not run `down`. Stop every pod of the new version first. Then run
these statements, and start the old image. Do the rollback steps of m0009 only when the target
binary is older than m0009. A binary that has m0009 but not m0010 (for example the first outbox
release) needs m0009 in place. For such a rollback, keep m0009 and remove only the m0010 index and
its migration row, as in the statements below.

```sql
BEGIN;
DROP INDEX outbox_delivery_sending_idx;
DELETE FROM agent_host_migrations WHERE version = 'm0010_add_outbox_sending_index';
COMMIT;
```

#### m0009: the outbox

Do the rollback steps of m0009 only when the target binary is older than m0009. If the database
also has m0011, do the rollback steps of m0011 first. If the database also has m0010, do the
rollback steps of m0010 next. If the target binary has m0009, keep m0009 and do only the steps of
the newer migrations that the target binary does not have.

Migration `m0009_create_outbox` makes the tables `delivery_settings`, `delivery_channel`,
`outbox_message` and `outbox_delivery`, and adds the column `report` to the table `run`.

During a rollout, an old pod that already runs continues to work: it does not read the new
tables, and the new column of `run` is nullable. The old pod has no `send_message` tool and no
dispatcher, so its runs queue no messages. An old pod that RESTARTS after m0009 does not start. It
stops with exit code 1 and this message:

```text
Error: migration failed under the advisory lock: Custom Error: Migration file of version 'm0009_create_outbox' is missing, this migration has been applied but its file is missing
```

So do not restart an old pod, and do not scale the old version up, after the first new pod migrated.

An old dispatcher does not apply pacing. Its claim query does not read `paced_until`, `held`, the
quiet hours or the rate limit of the channel. It sends each due delivery alone, and it does not make
digests. So during a mixed-version rollout a message can go out during quiet hours, over the rate
limit, or alone instead of in a digest. A `held` delivery can also go out alone. To keep pacing
strict, stop or drain every old dispatcher before the first new dispatcher starts.

An old dispatcher does not send a message twice and does not lose one because of a digest. It claims
only the head of a lane, and a member of a digest in flight is not the head while the head is
`sending`. An old dispatcher can claim a digest head after the claim of the new pod expired. Then
the old pod sends that message alone, and the new pod can have sent it in the digest too. This is
the same at-least-once case as an expired claim between two new pods.

A digest has a different identity from a single message. A single message uses its message id as
the CloudEvent `id` and as the `webhook-id` header. A digest uses the digest id for both. Each item
in `data.items` carries its own message id as `messageId`. So if a new pod sent a digest and its
claim expired, an old dispatcher can send the members again one by one. Each repeat has its message
id as `webhook-id`, and a receiver that deduplicates by `webhook-id` does not find it. A receiver
that must not see a repeat deduplicates by the item `messageId`.

Do not run old and new dispatchers at the same time. This is not enough alone. Stop every new
dispatcher before the old version starts, and a repeat can still happen. A receiver can accept a
digest, and the host can fail to record the result. The claim of the digest stays in `sending`. It
expires after the old version starts. Then the old dispatcher sends the members one by one with
their own ids. A response timeout has the same effect: the host records a transient error, and the
members go back to `pending` with their `digest_id`. After every pod of the new version has
stopped, run
`SELECT count(*) FROM outbox_delivery WHERE state IN ('pending', 'sending') AND digest_id IS NOT NULL;`.
With no pod running, the count does not go down by itself. If the count is 0, no digest can
repeat. If it is not 0, the old version can send the members of these digests again, one by one.
The count can also include digests that the host never sent. Then the receiver must deduplicate by
the item `messageId`.

**Rollback.** The old binary does not run `down`. Stop every pod of the new version first. A
delivery that is still `pending` or `sending` is then lost: no binary sends it after the rollback.
Then do one of these steps:

- Restore a backup that was made before the upgrade.
- Or run these statements, and then start the old image. They delete every outbox message and
  delivery, every delivery channel with its webhook secret, the delivery settings of every
  principal, and the report kind of each run. Every other row stays. After this, do the steps of
  m0008 if you roll back further.

```sql
BEGIN;
ALTER TABLE run DROP COLUMN report;
DROP TABLE outbox_delivery;
DROP TABLE outbox_message;
DROP TABLE delivery_channel;
DROP TABLE delivery_settings;
DELETE FROM agent_host_migrations WHERE version = 'm0009_create_outbox';
COMMIT;
```

The `/messages/recent.md` memory files stay. They are ordinary memory files for the old binary.
Keep `outbox.secret_key_file`: the old binary ignores the `[outbox]` section, and you need the
same key again if you upgrade later. The secrets that the key opened are gone with the table.

A test in `tests/schema_pg.rs` runs the statements of this section against Postgres.

#### m0008: the compaction policy

If the database also has m0009, do the rollback steps of m0009 first.

**Upgrade rule.** An agent host pod of the previous release (PR A) must not run when the first new pod serves.
That pod reads a `compacted` row with the old query, which has no kind filter. It uses the Helikon core 0.9.0 function `project`.
That function reads `original_count` as "drop the last N events before this row". It also puts the summary in the system role.
The new host appends the `compacted` row after the verbatim tail. So the old pod drops the newest verbatim runs and puts model text in the system role.
An old pod that keeps running after m0008 does not work correctly. Stop every old pod before the first new pod serves. Use a `Recreate` rollout.
The previous release has no `compaction` field, and m0008 creates it with the default `summarize`. So you cannot set `compaction = off` before the upgrade.
After the rollout ends, an operator can set `compaction = off` on chosen agents that must not compact.

The m0008 default turns on `summarize` for every existing agent. This adds flush calls and summary model calls.
A stored `compacted` row is not a valid Helikon compaction log. A consumer that runs Helikon `project` on stored rows gets a wrong history.

Roll back m0008 before m0007. Migration `m0008_add_compaction` adds the compaction columns to the
tables `agent` and `thread`, the column `covers_through_sequence` to the table `session_event`, and
the index `session_event_compacted_idx`.

With m0008 applied, an older binary does not start. It refuses the database because it does not know
the migration m0008, and not only because of m0007. The rollback is manual SQL. Stop every pod of the
new version first. Then run the `down` statements of m0008, and delete the m0008 row from
`agent_host_migrations`:

```sql
BEGIN;
DELETE FROM session_event WHERE kind = 'compacted';
DROP INDEX session_event_compacted_idx;
ALTER TABLE session_event DROP COLUMN covers_through_sequence;
ALTER TABLE thread DROP COLUMN compacted_at_tokens, DROP COLUMN compaction_failures;
ALTER TABLE agent DROP COLUMN summary_max_tokens, DROP COLUMN verbatim_runs;
ALTER TABLE agent DROP COLUMN compact_at_tokens, DROP COLUMN compaction;
DELETE FROM agent_host_migrations WHERE version = 'm0008_add_compaction';
COMMIT;
```

The first statement deletes the `compacted` rows of `session_event`. The older binary does not know
this kind, and the next statement drops the column that marks it. A thread then reads its full
history again. A thread that compaction kept small can then reach the context limit and close. The other statements delete the compaction policy of each agent and the compaction
state of each thread. Every other row stays. After this, do the steps of m0007 if you roll back further.

A test in `tests/schema_pg.rs` runs the statements of this section against Postgres.

#### m0007: the context policy

If the database also has m0008, do the rollback steps of m0008 first.

Migration `m0007_add_context_policy` adds the columns `prompt_cache` and `overhead_budget_tokens`
to the table `agent`, and the column `cache_creation_input_tokens` to the table `run`.

**Upgrade order.** Add `context_window_tokens` to every `[[models]]` table BEFORE you start the new
image. The new binary does not start without it. The old binary ignores the key, so this order is
safe. Then start the new image.

> **Note (SMA-986):** `[[models]]` is now removed. This upgrade note is history. The host refuses to
> start when the file has `[[models]]`. Make the models in IAM (`ModelService`), and set
> `max_output_tokens` and `context_window_tokens` there. See the Model gateway section.

During a rollout with only m0007, an old pod that already runs continues to work. This is not true for m0008: see the upgrade rule of m0008. The new columns of `agent` have
defaults, the new column of `run` is nullable, and the old statements name their columns. An old
pod that RESTARTS after m0007 does not start. It stops with exit code 1 and this message:

```text
Error: migration failed under the advisory lock: Custom Error: Migration file of version 'm0007_add_context_policy' is missing, this migration has been applied but its file is missing
```

So do not restart an old pod, and do not scale the old version up, after the first new pod migrated.

**Rollback.** The old binary does not run `down`. Stop every pod of the new version first. Then do
one of these steps:

- Restore a backup that was made before the upgrade.
- Or run these statements, and then start the old image. They delete the context policy of each
  agent and the cache-write tokens of each run. Every other row stays. You can keep
  `context_window_tokens` in the config.

```sql
BEGIN;
ALTER TABLE run DROP COLUMN cache_creation_input_tokens;
ALTER TABLE agent DROP COLUMN overhead_budget_tokens, DROP COLUMN prompt_cache;
DELETE FROM agent_host_migrations WHERE version = 'm0007_add_context_policy';
COMMIT;
```

A test in `tests/schema_pg.rs` runs the refusal and these statements against Postgres. No test runs
an old binary.

#### m0006: the agent table

If the database also has m0007, do the rollback steps of m0007 first.

Migration `m0006_create_agent` makes the table `agent` and the foreign key `inbox_agent_fk`. An
older binary (the build before SMA-852) does not start on a database that has m0006. It stops with
exit code 1 and this message:

```text
Error: migration failed under the advisory lock: Custom Error: Migration file of version 'm0006_create_agent' is missing, this migration has been applied but its file is missing
```

The refusal was measured with a binary built from the base of the branch against a Postgres 16
database that the new binary migrated. The old binary does not run `down`. To roll back, restore a
backup that was made before the upgrade. Or run `ALTER TABLE inbox DROP CONSTRAINT inbox_agent_fk`
and `DROP TABLE agent`, and delete the row `m0006_create_agent` from `agent_host_migrations`. These
manual steps are not measured. The old binary has no code that inserts a row into the table
`inbox`. Rows reach it only by SQL. With `inbox_agent_fk` in place, such an insert for an agent
with no `agent` row fails with `violates foreign key constraint "inbox_agent_fk"`. The old binary
does not read `agent`, so it serves no agent that was made through the API.

## Operator API

The operator API shows the inboxes of an organization to an owner and to an admin, and it lets them
replay a dead event, and it lets the owner of an inbox read and change the memory files of the agent.
It also lists the timers of an agent, and it lets the owner and an admin pause, resume or cancel one.
The admin of a service-account inbox has the same access (SMA-799). The agents console is its only
client. The API is on `grpc_addr` only, with no REST mirror. It needs `[iam]`. The service
`OperatorService` has these RPCs:

| RPC | Action |
|---|---|
| `ListOperatedInboxes` | List the inboxes of an organization with the agent name, the principal, the access level and the counts of dead events and open approvals. The filter `needs_attention` keeps inboxes with one or more of them. An inbox of an archived agent never matches. |
| `GetOperatedInbox` | Read one inbox with the same fields. |
| `ListInboxEvents` | List the events of an inbox by status, newest first. No event body. |
| `GetInboxEvent` | Read one event with the runs that claimed it. The body is for the owner. |
| `ReplayInboxEvent` | Set a dead event to `pending` again. |
| `ListRuns` | List the runs of an inbox or of an agent, newest first. |
| `ListMemoryFiles` | List the memory files of an inbox with path and size. It also gives `run_active` and `max_file_bytes`. No content, no version, no page token. |
| `GetMemoryFile` | Read one file with its content and version. A missing file gives `NotFound`. |
| `PutMemoryFile` | Create or update one file. It carries the version that the caller read, or `must_not_exist` for a new file. |
| `DeleteMemoryFile` | Delete one file. It carries the version that the caller read. |
| `ListTimers` | List the `agent` timers of an inbox, newest first by `(created_at, id)`. The filter `status` is `live` (`active` and `paused`, the default) or `failed`. The owner and an admin can call it. |
| `PauseTimer` | Set an `active` timer to `paused`. The owner and an admin can call it. |
| `ResumeTimer` | Set a `paused` timer to `active` again. The owner and an admin can call it. |
| `CancelTimer` | Set an `active` or `paused` timer to `cancelled`. The owner and an admin can call it. |

`ApprovalService` has two more RPCs for the queue: `ListPendingApprovals` and
`DecidePendingApproval`. All lists use `page_size` (default 50, maximum 100) and an opaque
`page_token`. A token of a newest-first list holds a (time, id) pair and is bound to the inbox and
the filter.

**Who can call it.** Only an OIDC user can call each RPC. An API key gets `forbidden` after the
authentication, and before any authorization call and any store read. A request with the header `paigasus-agent-egress` is refused.
No RPC of this service is in `AGENT_EGRESS_ALLOWED_METHODS`. A caller who is the principal of the
inbox and a member of its org is the owner. A caller with `ManageAgents` on the org is an admin.
The role `agent_admin` has this action. The role `org_admin` has `ReadAgents` only, so it sees no
inbox data. An unknown inbox and a refused inbox give the same answer. An IAM outage gives
`iam-unavailable`, and never a shorter list. A caller who has no access and no inbox gets an empty
list from `ListOperatedInboxes`.

**Private fields.** The server removes them. It does not send them to an admin. Each answer states
the access level (`InboxAccess`), so the console can show "Only the owner can see this".

| Data | Owner | Admin |
|---|---|---|
| Event type, source, time, status, attempts, dead reason, replay facts | yes | yes |
| Event subject, body, `last_error` | yes | no |
| Run status, report, `error_class`, times, tokens | yes | yes |
| Run `final_output` and `error` | yes | no |
| Approval row: agent, created and expiry time | yes | yes |
| Approval tool, prompt and arguments | yes | no |
| Decide an approval | yes | no |
| Memory file: path and size | yes | yes |
| Memory file: content, version, create, edit, delete | yes | no |

**Inboxes of a service account.** No person owns such an inbox. An admin of it gets the access
level `ADMIN_SERVICE_ACCOUNT` and sees the owner column of events and runs. An admin still never
sees the approval tool, the prompt or the arguments, and never decides (`approval-forbidden`). This
is safe: no call defers for a service account today. Such an admin can also read, write and delete
the memory files of the inbox, in the scope of the inbox principal. The host
learns the kind of a principal from IAM through the principal check that the worker pool builds
(`tool_call_policy`). **Limit:** a host with `worker.enabled = false` has no principal check. It
treats every principal as a person, and an admin of a service-account inbox sees the admin view
only. The boot writes one `info` line for this. A failed lookup of one call and an unknown kind
also count as a person. The host keeps the kind in a cache of at most 10 000 entries and runs at
most 8 lookups at the same time.

**Replay.** One conditional update in one transaction replays the event. It needs `status =
'dead'` and an agent that is not archived. It sets `status = 'pending'`, `attempts = 0` and
`not_before = now()`. It clears `claimed_run_id`, `parked_on`, `last_error` and `dead_reason`. It
keeps `thread_id`, and adds 1 to `replay_count`. It records `replayed_at` and `replayed_by`.
The store takes the locks in the order of the commit and of the archive: the agent `FOR SHARE`, the
thread `FOR NO KEY UPDATE`, then the event `FOR UPDATE`. The normal claim takes the event next. So the screen runs
again, and each tool call gets the normal permission decision. A tool call that already ran can
run again.

- Two replays at the same time: one succeeds, and the other gets `event-not-dead`.
- An archived agent gives `agent-archived`.
- A thread that waits for an approval, when the replay would supersede it: an admin gets
  `replay-ends-approval`. The owner can set `confirm_end_approval`. The flag has no effect for an
  admin. When the claim parks the event instead, the replay is accepted, and the answer says
  `waiting_on_approval`.
- There is no limit on the number of replays. `replay_count` shows it.
- The owner or an admin may replay. The approver client check of an approval does not apply to a
  replay or to a private read. It applies to a decision and to the private fields of the queue.

**Accepted limits of a replay:**

- An admin replay of an event that is bound to a deferred thread can close the thread. This
  happens when the runs of the event fail five more times, for example in an outage of the model
  gateway. The close abandons the open approval. This cause existed before SMA-799. The time to
  the close is about 15 minutes with the default settings. The five failed claims take 450 seconds
  (delays of 30, 60, 120 and 240 seconds). The event becomes dead, and the thread closes, at the
  next claim after a further 480 seconds. The jitter is 0.8 to 1.2. The time depends on
  `retry.base_delay_secs`, `retry.max_delay_secs` and `claim.max_attempts`.
- `waiting_on_approval` means that the next claim parks the event. It can be false for such an
  event.
- `confirm_end_approval` names no approval id. A different approval that opened between the two
  dialogs also ends.
- The server cannot prove that the owner read the prompt on the by-id path.

**The queue.** `ListPendingApprovals` lists the open rows that are not expired, earliest expiry
first, for an org or for one inbox. A row of an admin has no `approval` and says `NOT_OWNER`. A row
of an owner without an approver client has no `approval` and says `APPROVER_CLIENT_REQUIRED`.
`DecidePendingApproval` takes the inbox and the row id, and no token. It checks in this order: no
agent marker, a valid credential, an OIDC user, an approver client, the owner of the inbox, the row
in this inbox, an agent that is not archived, then the same decision as the token route. An unknown
inbox and a caller who is not the owner both get `approval-forbidden`, before the row is read.
The console uses the shared OIDC client `paigasus-console`, so a chart deployment needs no new `approver_clients` entry.

**Writes and logs.** A replay and a decision each write one `info` line with the action, the caller
PRN, the inbox and the row id. The line of a replay has no content. The line of a decision keeps
the tool name, as SMA-795 requires. The counter `agent_host_event_replays_total{result}` counts
the replays (`replayed`, `not_dead`, `archived`, `ends_approval`, `not_found`, `error`). A decision
uses the counters of the approval routes. The runbook `docs/ops/RUNBOOK-agent-host.md` section 2.12
lists the labels.

**Memory.** The four memory RPCs work on the memory of the agent in the scope of the inbox. The
scope is the agent and the principal of the inbox. It never comes from the request or from the
caller. The RPCs use the `MemoryStore` port, so they work on the Postgres adapter and on the S3
adapter. They are not in `AGENT_EGRESS_ALLOWED_METHODS`.

- **Access.** Only an owner, or an admin of a service-account inbox, can read content or write. An
  admin is a caller with `ManageAgents`, for example the role `agent_admin`. The role `org_admin`
  has no `ManageAgents`. An admin of a person's inbox can list paths and sizes. For `GetMemoryFile`,
  `PutMemoryFile` and `DeleteMemoryFile` the admin gets `forbidden`. The access check comes before
  the path check and before any memory read. An API key is refused.
- **Archived agent.** An archived agent refuses a write with `agent-archived`. It permits reads.
  An archive can land between the check and the write. The host accepts this race.
- **Rules of a change.** The path must be valid (at most 256 bytes and 8 parts, 64 bytes for each
  part). The content has no NUL character. The content is at most `memory.caps.max_file_bytes`.
  A new file cannot have a path that is a directory, and no part of its path can be a file. An
  update has no such rule, so the owner can repair old data.
- **Accepted races.** `DeleteMemoryFile` on an S3 store sends a `HEAD` for the version and then a
  `DELETE` with no condition, so a write between the two requests is lost. The Postgres store does
  not have this race. A create of `/a` and a create of `/a/b` at the same moment can leave a file
  under a file. The owner repairs it with a delete of one of the two files.
- **No change of a missing file.** A put with a version, and a delete, give `memory-conflict` when
  the file is missing. A put with `must_not_exist` gives `memory-conflict` when the file exists.
- **`run_active`.** `ListMemoryFiles` and `GetMemoryFile` say whether a run of the inbox is active.
  The flag can be wrong. A run that starts after the read makes it stale. A crashed run that no
  claim has closed yet makes it true. If a run writes the same path, its commit gets a conflict and
  it starts again.

| Reason | gRPC status | Metadata | Meaning |
|---|---|---|---|
| `memory-conflict` (933) | `ABORTED` | none | The file changed, or it is missing, or it exists. Read the file again. |
| `invalid-memory-file` (934) | `INVALID_ARGUMENT` | `rule`: `path-invalid`, `path-is-directory`, `path-under-file` or `content-nul` | The path or the content breaks a rule. |
| `memory-limit-reached` (935) | `FAILED_PRECONDITION` | `limit`: `file-bytes`, `store-bytes` or `store-files` | The change would pass a memory limit. |

The metadata holds a rule or a limit, never a path, a content or a version.

**Memory writes and logs.** A successful put or delete writes one `info` line with the action
(`PutMemoryFile` or `DeleteMemoryFile`), the caller PRN and the inbox. The line has no row id,
because the only id of a file is its path, and the path never goes into a log. A store failure
writes one `error` line with a fixed text and no cause. The counter
`agent_host_memory_edits_total{action,result}` counts each write that passed the access check. See
`docs/ops/RUNBOOK-agent-host.md` section 2.13. **Accepted limit:** a write whose client disconnects
after the commit can have no `info` line and no count. The write itself is correct.

**Capabilities.** `GET /v1/service-info` reports `agents.operations` (number 11) when `grpc_addr` is
set, and `agents.approvals` (number 12) when the approval desk exists. It reports `agents.memory`
(number 13) when `grpc_addr` is set and `memory.backend` is `postgres`. It reports
`agents.authoring` (number 17) and `agents.external` (number 19) when `grpc_addr` is set. It reports
`agents.external.credential` (number 22) when `grpc_addr` and
`external_agents.recipient_public_key_file` are set. A host with `s3` memory
does not report `agents.memory`, because the config refuses `s3` with a worker pool, so no run reads that
store. The memory RPCs still work on `s3`. `CAPABILITY_IAM_INVITATIONS` keeps number 10. The
console hides each section whose key is absent, so a host with `s3` memory has no Memory tab.
The host reports `agents.timers` (number 14) when `grpc_addr` is set. The timer RPCs use Postgres
only, so they also work on a replica that does not run the scheduler.

### Operator control of agent timers

The four timer RPCs work on `agent` timers only. A timer of another inbox, and a `system` timer,
give `NotFound`. An unknown inbox gives the same answer as a refused one.

- **Access.** The owner of the inbox, and an admin of a service-account inbox, see every field. An
  admin (`ManageAgents`) of a person's inbox sees every field except `note` and `failure`. The
  server leaves them out of every answer, the writes included, and it states the access level. An
  API key is refused. A request with the egress sidecar identity is refused.
- **Order of a change.** Each change is one transaction. It reads the agent with `FOR SHARE`, then
  it locks the timer row. An archived agent gives `agent-archived` for each of the three changes.
  A timer in a wrong status gives `timer-not-active`. The page must read the list again.
- **Resume.** A follow-up keeps `scheduled_at`, and it fires at the next scheduler tick if that
  time is past. A schedule keeps its stored next slot if the slot is still in the future. Else it
  moves to the first slot after the database time. A missed slot does not fire. A resume sets
  `fire_attempts` to 0. If the schedule cannot be computed (an unknown zone, for example), the
  resume sets the timer to `failed` and answers with that timer.
- **Logs and metrics.** Each change writes one `info` line with the action, the caller PRN, the
  inbox PRN and the timer id. The line holds no note, no failure text, no cron text and no zone
  text. The counter `agent_host_timer_operator_changes_total{action,result}` counts the changes.
  See the runbook, section 2.3.
- **Known effects.** A resumed follow-up that is in the past keeps `scheduled_at`, so
  `agent_host_timer_fire_lag_seconds` records the length of the pause. A follow-up that failed a
  fire, and then gets a pause and a resume before the back-off write, can wait one more back-off
  step.

**Migration m0014** adds the dead reason and the replay facts. A dead row from before m0014 gets
`screened` when `last_error` starts with `screened: `. A row with the error `rolled back` or with
no error gets NULL, and a row with another error gets `max_attempts`. The console shows NULL as
"unknown". An admin sees the reason word and not the error text. See "Rollback" for the manual
rollback block.

**Migration m0015** adds the status `paused` for a timer. See "Rollback" for the manual rollback
block.

## Credentials

The credential vault holds the secrets that the egress proxy injects into the requests of a
sandbox. A credential belongs to a principal in an organization. The agent host stores the secret
sealed. It never holds a key. The sidecar `paigasus-egress-proxy` holds the keys, and the agent
host seals a secret through the control socket of the sidecar. See
`rs/crates/services/paigasus-egress-proxy/README.md`.

The sidecar also registers each run, intercepts the HTTPS requests of its sandbox and injects the
credential. The agent host does not read a credential at any point.

The control socket carries three requests: `Seal`, `RegisterRun` and `UnregisterRun`. A reply is
`{"id": "…", "ok": {…}}` or `{"id": "…", "error": {"code": "…"}}`. A seal answer is
`ok.sealed`. The agent host reads only that answer. A registration answer (`ok.registered`)
or an unregistration answer to a seal request means a broken sidecar. The seal then fails with
`Unavailable`. An error code goes to the caller as a refusal with the code text. The codes are
`bad_request`, `seal_failed`, `internal`, `capacity`, `refused` and `store_unavailable`.

### The API

`CredentialService` is a gRPC service on `grpc_addr`. It has no REST routes. It needs `[iam]` and
`[egress]`.

| RPC | Action |
|---|---|
| `CreateCredential` | Make a credential. |
| `GetCredential` | Read one credential. |
| `ListCredentials` | List the credentials of a principal. The admin path also lists a whole organization. |
| `UpdateCredential` | Rename a credential, or move it between `active` and `disabled`. |
| `ReplaceCredentialSecret` | Seal a new secret. A `needs_reauthorization` or `unreadable` credential becomes `active`. A `disabled` credential stays `disabled`. |
| `DeleteCredential` | Delete the credential and its sealed token. |

An answer shows the display columns only: the name, the kind, the hosts, the state and the
audit fields. No answer holds the secret, a sealed blob or a key. The binding is sealed, and the
API cannot open a seal. `UpdateCredential` never moves a credential out of `needs_reauthorization`
or `unreadable`. Only `ReplaceCredentialSecret` does. An unknown credential id and a credential
that the caller may not use give the same answer, `PermissionDenied`.

A request with the header `paigasus-agent-egress` cannot write a credential (SMA-954). The four
writes get `PERMISSION_DENIED` before any IAM call. Get and list stay open. Every other write
method of the agent host is refused in the same way (see the agent section).

A request that holds a secret must reach the agent host over TLS. The service does not terminate
TLS. Put a mesh or an ingress with TLS in front of `CredentialService` before you expose it outside
the pod.

### The two access paths

Each call uses one of two paths.

- **The owner path.** The caller is the target principal and may act in the organization. The
  principal has an inbox in the organization. The caller is not a Root-scoped key. The call does
  not set `allow_private_cidrs`. The path needs no IAM action and allows every method.
- **The admin path.** All other calls. A read needs the action `ReadCredentials`. A write needs
  `ManageCredentials`. A create, a replace, a delete and an update to `active` also need the bind
  check for the target principal. So an admin cannot plant a credential on another user. A rename
  and an update to `disabled` need `ManageCredentials` only, so an admin can stop any credential
  of the organization.

The role `agent_admin` has both actions. The role `org_admin` has `ReadCredentials`. The starter
policy revision is 12. Only the admin path may set `allow_private_cidrs`.

### The binding rules

- A name matches `^[a-z0-9][a-z0-9-]{0,62}$`. It is unique for each organization and principal.
- A credential has at most 16 host patterns. A pattern is lower case and has no trailing dot. It is
  never an IP literal.
- A wildcard pattern `*.base` is valid only when `allow_wildcard` is set. It covers one label. The
  API refuses the base when it is a public suffix, in the ICANN or the PRIVATE section, or when the
  public suffix list has a rule below the base.
- **Every name under a wildcard base must belong to the credential issuer.** The API cannot check
  this. If a third party can register a name under the base, the third party can receive the
  credential. Use a wildcard only for a base that the issuer controls.
- Each port must be in `allowed_ports`. `allow_domains` does not limit credential hosts: it limits only the
  `egress_domains` of an agent. The hosts of a credential are limited by the public suffix rules and by
  the overlap rule, and the admin or the owner binds each credential to its hosts.
- A secret has at least 16 bytes and at most 64 KiB.
- A `client_secret` is valid only for an `OAuthRefresh` credential. It has 1 to 4096 bytes.
- A `Bearer` credential must use the header `authorization`. The check ignores case.
- A principal has at most `max_credentials_per_principal` credentials.

A validation error names the field only. It never holds a value.

### The `[egress]` keys

No `[egress]` section means no credential API. A configuration that has `[egress]` and no `[iam]`
fails the boot.

| Key | Default | Meaning |
|---|---|---|
| `control_socket` | none, required | The absolute path of the sidecar control socket. |
| `allow_domains` | `[]` | The host patterns that an agent may name in `egress_domains`: exact hosts and `*.base`. It does not limit credential hosts. |
| `allowed_ports` | `[443]` | The ports that a credential host may use. |
| `allow_private_cidrs` | `[]` | The private ranges that a credential may allow. |
| `max_credentials_per_principal` | 32 | The most credentials of one principal (1 to 1024). |
| `seal_timeout_secs` | 10 | The time limit of one seal call (1 to 60). |

Keep `allow_domains`, `allowed_ports` and `allow_private_cidrs` equal to the sidecar values. The sidecar reads the same three keys, and it uses them as the real limit.

### The `[sandbox]` keys

No `[sandbox]` section means no Bash tool. `[sandbox]` is valid on every OS, but only Linux builds
the sandbox.

| Key | Default | Meaning |
|---|---|---|
| `rootfs_dir` | none, required | The absolute path of the root file system. It is not inside `workspace_dir`. |
| `workspace_dir` | none, required | The absolute path of the parent of the work directories. It is not `/`, and it is not inside `rootfs_dir`. |
| `timeout_secs` | 30 | The time limit of one command, setup included (1 to `run.timeout_secs`). |
| `max_output_bytes` | 1048576 | The most output bytes of one command (1 KiB to 16 MiB). |
| `cpu_seconds` | none | The CPU time limit of one command. 1 or more, if set. |
| `file_size_bytes` | none | The largest file that a command may write. 1 MiB or more, if set. |
| `address_space_bytes` | none | The address space limit of one command. 64 MiB or more, if set. |
| `tmp_size_bytes` | 268435456 | The size of the `/tmp` file system (1 MiB to 4 GiB). |
| `max_processes` | 512 | The most processes of one command (16 to 4096). |
| `max_open_files` | 1024 | The most open files of one command (16 to 65536). |
| `max_relay_connections` | 64 | The most connections that the relay in the sandbox accepts (1 to 1024). Keep it at or below the sidecar `max_connections_per_run`. |

`[sandbox]` needs `[egress]`. The control calls use `[egress].seal_timeout_secs`. The listener port
in the sandbox is 3128; it is not a key. Use one `workspace_dir` for each agent-host process, with
a size limit (see the runbook, section 7). A host whose `run.timeout_secs` is below 30 must set
`sandbox.timeout_secs` explicitly, because the default 30 must not be above the run timeout.

### The rule for every future HTTP tool

Every future HTTP tool and every MCP client uses the sidecar. It never reads a credential. The
sandbox holds a placeholder value only. The sidecar injects the real value on the wire.

## Storage

The migration `m0003_create_inbox_event_tables` adds five tables: `thread`, `inbox_lease`, `run`,
`run_event` and `inbox_event`. The unique key of `inbox_event` is (`inbox_id`, `source`, `ce_id`).
It gives the deduplication. Composite foreign keys make the schema enforce that a thread, a run and an event
belong to one inbox.

`inbox_event.thread_id` has two states. Before the first claim, it is the thread that the ingress
kept, or null. From the first claim, it is the thread of the run that claimed the event. The
`threadid` that the HTTP caller sent stays in the `envelope` column. The NATS path removes `threadid`
and `actorprn` from the envelope before the insert.

An inbox has one lease row. The service takes the lease, claims a batch of events, and renews the
lease with a heartbeat. The worker (SMA-790) runs after it takes the lease.

**Shutdown and a lost lease during a read.** A Postgres read has no timeout, and a lock can make it
wait. The worker stops each store read before a run and each read of a compaction when a shutdown
comes or the lease is lost:

- A shutdown during the agent read or the memory read before a run releases the lease and gives
  the attempt back. The run counts as `agent_host_runs_total{class="shutdown"}`.
- A lost lease during such a read drops the lease with no write. The run counts as
  `class="discarded"`.
- The session read before a model loop stops on the cancel of the run. The run then ends as
  `Cancelled`, and the two rules above apply.
- A shutdown during a read of a compaction releases the lease. A lost lease drops it, with a WARN
  that names the read (`read_guard`, `read_tail` or `flush_memory`).

The event screen is not stopped in this way. It makes no store call, and the worker checks the
lease and the shutdown after it.

The heartbeat uses a separate lease pool. The take and the release use it too. The claim, the run,
the commit and the session and memory reads use the main pool. A read that the guard stops keeps
its main-pool connection busy until the lock goes. sqlx does not cancel the query on the server.
So many such reads can use all the connections of the main pool. New claims, runs and commits
then wait for a connection. The heartbeat does not wait, and the lease stays live. When the
database does not answer, the heartbeats fail, and the lease is lost at the local deadline
(`lease.ttl_secs` less one heartbeat interval). That stops the read. When the database answers
the heartbeat but a lock holds a read, the read waits until the lock goes. Only a shutdown stops
it. The host adds no timeout for this case. The stopped query is not cancelled on the server. Its
main-pool connection stays busy until the query ends.

## NATS source

The `[nats]` section is optional. Without it, no NATS task starts. The service never creates a
stream or a consumer. `ops/nats/provision.sh` creates the durable `agent-host-inbox` on the stream
`IAM_EVENTS`. The service uses the identity `agent-host-consumer`.

Each `[[nats.channels]]` table maps one subject filter to one inbox. It has these keys:
`subject`, `inbox` (the inbox UUID) and `source`. The `source` must start with
`urn:paigasus:agents:nats:`. The service refuses a section with no channel, two channels with the
same `source`, and two channels whose filters can match the same subject.

The service delivers an event only when the CloudEvents `subject` is the organization PRN of the
inbox, or a PRN in that organization. The service acks and skips all other events. An event with no
`subject` is skipped. The service drops `actorprn` and `threadid` of a NATS event.

At boot, the service reads the durable and compares its `filter_subjects` with the channel
subjects. If they differ, boot stops with a config error. After you change a channel subject,
change the filters of the durable to match. See `ops/nats/README.md`.

### First deployment

The boot order is: migrations first, then the check of each configured inbox. If an inbox does not
exist, boot stops with a config error. So do these steps in this order:

1. Boot the service without the `[nats]` section.
2. Create the inbox.
3. Add the `[nats]` section and the channel with the inbox UUID.
4. Restart the service.

## Timers

SMA-788 adds timers. A timer wakes an agent at a set time. The wake is an event in the inbox
of the timer. The event has the type `agents.timer.fired`.

The migration `m0004_create_timer` adds the table `timer`. A timer has a kind: `follow_up` (fires
once) or `schedule` (a cron pattern in an IANA time zone). A timer has an origin: `agent` or
`system`. The status of a timer is one of these:

| Status | Meaning |
|---|---|
| `active` | The timer waits for `next_fire_at`. |
| `paused` | An operator paused the timer. It does not fire. It counts against `timers.max_active_per_inbox`. A resume sets it to `active`. |
| `done` | A follow-up fired. |
| `cancelled` | The agent, an operator or the host cancelled the timer. |
| `failed` | The timer failed `timers.max_fire_attempts` times with a permanent error. |

### The scheduler loop

The scheduler loop runs when `timers.enabled` is `true`. It starts after boot, and the existing
drain stops it. Each pass reads the due rows with `FOR UPDATE OF t SKIP LOCKED`, one row for each
transaction. The database clock decides what is due. Each row has its own transaction, which inserts the event into the inbox and
updates the timer. Several replicas can run the loop. When a pass processes `timers.pass_limit`
rows, the next pass starts at once.

A duplicate fire gives no second event. The key of the event is stable for one timer and one slot.
`timers.enabled = false` stops only the loop. The tools still work, so timers wait until a replica
with the loop runs.

The metrics `agent_host_scheduler_lag_seconds` and
`agent_host_scheduler_last_pass_timestamp_seconds` show a late or a hung loop.

### The approval expiry timer

A deferred call has one system timer. Its origin is `system`, its kind is `follow_up`, and its note
is `approval expiry`. It fires at `expires_at` of the row. The agent limits of `[timers]` do not
count it: it is not an agent timer. The host cancels it when the row resolves. A replica with
`[approvals]` and `worker.enabled` needs `timers.enabled = true`.

### The agent tools

The service has four tools: `schedule_follow_up`, `create_schedule`, `list_timers` and
`cancel_timer`. A run gets a tool only when the `tools` list of the agent definition holds its
name. No existing definition lists a timer tool, so no agent can wake itself after an upgrade.

The tools come as a set. A definition that lists `schedule_follow_up` or `create_schedule` must
also list `list_timers` and `cancel_timer`. Else the registry refuses the definition with
`invalid-agent-field`. The reason: an agent that cannot list its timers cannot see that an
operator paused one, and it would make the same schedule again. A definition with only
`list_timers`, or with `list_timers` and `cancel_timer`, is valid. Every run that the worker
claims gets the tools of its definition. The summary request and the flush request carry the same
tool array, so they read the cache entry of the run.

Do not list a timer tool in a definition before the console with the Timers tab is deployed. Until
then, the four operator RPCs are the only control.

A `paused` timer is visible to the agent in `list_timers`. The agent can cancel it. It cannot
resume it, because no resume tool exists.

The tools refuse a request in these cases. The refusal is text for the model:

- A follow-up is not in the future, is sooner than `timers.min_follow_up_delay_secs`, or is later
  than `timers.max_horizon_days`.
- A cron text is invalid, or a schedule has a civil gap below `timers.min_schedule_interval_secs`.
- A time zone is not a known IANA zone.
- A schedule has no slot in `timers.max_horizon_days`.
- A create makes more than `timers.max_active_per_inbox` live `agent` timers. A `paused` timer counts.
- A create is over the creation budget.
- A note is longer than 1000 characters, or holds a NUL.

The note is untrusted model text. The service never writes it to a log line or to a metric label.

### The creation budget

A fired follow-up leaves the count of live timers. So an agent could set a follow-up in each run
and wake itself in a loop. The creation budget stops this. One inbox can create at most
`timers.max_agent_timers_created_per_day` `agent` timers in a rolling 24 hours. A timer counts in
any status, so cancel and create does not reset the budget. The service never enforces the budget
when a timer fires, so a schedule that exists always fires.

### The commit contract

The run commit calls `apply_in` in step 5c. The step runs after step 5b (the defer step) and
before the events (step 6).

The tools collect their changes in a run buffer. `TimerWorkspace::seal()` gives the inserts and
the cancels. `PgTimerStore::apply_in` writes them inside the run transaction. The commit calls
it after it takes the `inbox_lease` row lock with `FOR UPDATE`. That lock is the fence for a run
that lost its lease. The commit compares the current lease token with the token of the run under
that row lock, and rolls back the run on a mismatch (ADR (b) step 1). `apply_in` checks only that
the `inbox_lease` row exists. `apply_in` uses a savepoint, so an error leaves the caller transaction usable.

| Result of `apply_in` | Action of the commit |
|---|---|
| `Ok(report)` | Commit the run. A cancel of a timer that is not live is reported as `NotActive`. |
| `CapExceeded` or `BudgetExceeded` | Roll back the whole run as transient. The next attempt runs again. |
| `InboxMismatch` or `InvalidInsert` | Log one `error` line that names the variant. The commit is `Refused`, so the run transaction rolls back. The worker then writes a deterministic failure commit, and that commit skips step 5c. These are bugs. |
| A database error | Roll back the whole run and retry it. |

Timer changes do not commit with a `failed` run. A `failed` run keeps its claimed events
`pending`, so the next attempt runs the same events again. Each attempt makes a new timer id. With
`claim.max_attempts` of 5, one intent would make five timers. Timer changes commit only with a
run outcome that finishes its claimed events: `completed`, `deferred` or `stopped`. Step 5c
skips empty changes. For a commit with a non-empty change, step 1a locks the `agent` row with
`FOR SHARE`, as it does for a deferred commit. If the agent is archived, step 5c writes no timer
change. `apply_in` sorts its cancels by timer id, in the order that the archive locks the rows.

## Outbox

An agent reports to its principal with the tool `send_message` (SMA-792). The run commit writes
each message to the outbox in the same transaction as the run. The dispatcher of each replica then
sends one delivery per enabled channel of the principal. Delivery is at least once: a receiver
must remove duplicates by the message id.

### The tool

- An agent gets the tool only when its definition lists `send_message`.
- Arguments: `body` (required, plain text or Markdown, at most 16 KiB) and `subject` (optional,
  one line, at most 200 characters). Any other argument is refused.
- The tier is `external_write`, so the gateway screen checks each call. The default agent policy
  permits the tool unattended. An org with its own agent policy set must permit `send_message` for
  `InvokeToolUnattended` by name. Otherwise every call is deferred.
- A principal with no enabled channel gets no message. The tool tells the model this, and queues
  nothing.
- One run queues at most `outbox.max_messages_per_run` messages. The next call gets a refusal text.
- Each queued message adds a line to the memory file `/messages/recent.md` (newest first, at most
  20 lines). The run row gets `report = 'message'`, or `report = 'silent'` when the run queued none.

### The approval request

A deferred call adds one outbox message of the kind `approval_request`. The delivery is exempt from
the quiet hours and from the pacing of the channel. It has its own limit,
`outbox.exempt_rate_limit_per_hour`. The webhook event has the type
`agents.outbox.approval_request` and the source `urn:paigasus:agents:outbox`. Its data holds the
tool, the prompt, the cut argument copy, the argument hash, the expiry, the approval URL and the
token. The email subject is `Approval needed: <agent name> wants to run <tool>`. Control characters
become spaces, and the subject has at most 200 characters. The email body holds the link, the hash,
the expiry and the argument copy. The token is in the payload, so protect the stored message and
the webhook channel as you protect the link.

### Channels

- `webhook`: an HTTPS `POST` of a CloudEvent (`application/cloudevents+json`, source
  `urn:paigasus:agents:outbox`, type `agents.outbox.message`, or `agents.outbox.digest` for a
  digest). The headers `webhook-id` (the message id, or the digest id), `webhook-timestamp` and `webhook-signature` follow the Standard Webhooks scheme:
  `v1,<base64 HMAC-SHA256 over id.timestamp.body>`. After a rotation, the previous secret signs
  too for 24 hours, so the header holds two signatures. Only one previous secret is kept: a
  second rotation inside the 24 hours ends the older secret at once. A send in flight signs with
  the secrets that its claim read, not with the secrets of the database at send time. After two quick
  rotations, a receiver that already dropped the old secret can reject that one delivery. A 401 or
  403 pauses the channel and keeps the delivery, which the next claim signs with the current
  secret. A receiver that answers with another 4xx moves the delivery to `dead`. The client follows no redirect. It checks
  every resolved address and refuses an address that is not globally reachable.
- `email`: a `text/plain` mail through the relay of `[outbox.smtp]`. The `Subject` is the subject
  of the message, or "Message from <agent name>". The header `X-Paigasus-Message-Id` holds the
  message id. A mail has no reliable duplicate check, so a person can see a duplicate mail. A
  digest mail has the subject "Messages from <agent name> (<count>)", the digest id in
  `X-Paigasus-Message-Id` and in `Message-ID`, and the digest text as its body.

Retries: a transient error (a connect error, a timeout, 408, 425, 429, 5xx, or an SMTP 4xx on the
recipient) retries with back-off and has no attempt limit. A permanent error (400, 413, 415, 422,
another 4xx, or an SMTP 5xx on the recipient) moves the delivery to `dead`. A channel fault (401,
403, 404, 410, a 3xx, a target that fails the address check, or a secret that does not decrypt)
pauses the channel and keeps its deliveries. An SMTP 530 or 535, or a TLS or connect error to the
relay, pauses every email send of the replica. A relay that does not support `SMTPUTF8` (for a
non-ASCII address) refuses only that message: the delivery goes to `dead`, and nothing pauses. A delivery that is older than
`outbox.max_age_hours` goes to `dead` with `last_error = 'expired'`.

Order: the deliveries of one agent inbox on one channel go out in `seq` order. A later message
waits while an earlier one retries. A dead message does not block the messages after it.

Pacing: the dispatcher applies the quiet hours of the principal and the rate limit of the
channel. The decision is made at each claim, under the channel lock, on the database clock. A
message of an agent does not go out in the quiet hours of the principal's time zone, and at most
`rate_limit_per_hour` paced sends of the channel go out in one hour. The limit counts recorded
sends (`state = 'sent'` in the last hour) and live claims (`sending` with a claim that has not
expired). It does not count every request. A request that fails with a transient error (for
example HTTP 500) goes back to `pending` and no longer counts. Its retry can send another request
in the same hour. A send that the receiver accepted, but whose result the host did not record, can
go out again after its claim expires. The queue counts paced sends
and exempt sends separately. An exempt send (for example an approval request) does not count
against `rate_limit_per_hour`. So one channel can send both counts in one hour. A digest is one send, so more
messages than that can go out in one hour. A held message waits, and its
delivery is marked `held`. An approval request ignores the quiet hours. It has a separate limit,
`outbox.exempt_rate_limit_per_hour`, so it never waits behind held agent messages. A change of the
settings or of a channel makes the dispatcher decide again at the next claim.

Digest: when pacing allows a send again, the held messages of one agent inbox go out in one send,
a digest. The messages that are queued while pacing holds the channel are marked `held` when the
hold ends, so they join the digest too. Exception: a change of the settings or of a channel that
ends the hold clears `paced_until`. The next claim then does not mark these messages `held`. They
can go out one by one, up to the rate limit, and not in one digest. No message is lost and the
order holds. A digest starts at the oldest held message and takes the held messages after it, in
`seq` order, up to `outbox.digest_max_items`. It stops at the first message that is not held or
that waits for a retry, so it never skips a message. One held message goes out as a normal
message. A digest is one CloudEvent of type `agents.outbox.digest` with the digest id as its `id`.
Its `threadid` is the thread of the newest message. Its `data.items` lists each message with its
id, thread, subject, time and body; a body is cut to `outbox.digest_item_max_chars` characters.
`data.body` is the same list as plain text, and `data.subject` is empty. A digest counts once
against the rate limit. A retry of a digest sends the same messages with the same digest id. If
the oldest message of a digest expires before the retry, the other messages go out with the same
digest id. A message that was already sent alone once (for example before a crash) is sent alone
again, never inside a digest. Exception: an email whose connection drops after the relay took the
mail can arrive again in a digest, because email has no duplicate check. The messages of two agents never share a digest. An approval
request is never part of a digest.

Dispatcher: each replica has at most `outbox.concurrency` sends in flight, and at most one per
channel. A slow receiver holds only the slot of its own channel, for at most
`outbox.send_timeout_secs`. The other channels go on. The result of a send is recorded with a time
limit of 10 s. Housekeeping (the age rule, retention and the gauges) runs every 60 s, and again
after `outbox.poll_interval_secs` while a run reaches the batch of 100 rows. So the gauges can be up
to 60 s old. A housekeeping run does not stop the claims, and a claim that waits does not stop it: the loop polls both together. A housekeeping run ends after 30 s.

Send admission: just before a send, the dispatcher checks two things. If an email host pause
started after the claim, or the claim lease is too short for the send and the record, it sends
nothing and gives the claim back. The delivery is then `pending` again, and the attempt does not
count.

The SMTP client has its own time limit of 20 s for a step and for the whole send. A slow relay is
a host fault below 20 s, and a timeout (transient) above it. With `[outbox.smtp]` set,
`outbox.send_timeout_secs` must be more than 20, so that the SMTP limit ends a slow send first.

Shutdown: after the signal the dispatcher makes no new claim, starts no new send, stops a claim
or a housekeeping run in progress, and waits only for its sends in flight.
The drain of the process waits at least `outbox.send_timeout_secs` + 12 s (the record limit and a
margin), 42 s with the defaults. Set the termination grace period of the pod above that, or a send
can be cut. A cut send is not lost: its claim expires after `outbox.claim_ttl_secs`, and the
delivery goes out again with the same message id.

### Settings API

The REST routes are under `/v1/orgs/{org}/principals/{principal}/delivery`. The gRPC service
`paigasus.agents.v1.DeliverySettingsService` on `grpc_addr` has the same operations.

| Route | gRPC | What it does |
|---|---|---|
| `GET .../delivery` | `GetDeliverySettings` | The time zone, the quiet hours and the channels. |
| `PUT .../delivery` | `PutDeliverySettings` | Set the time zone and the quiet hours. |
| `PUT .../delivery/channels/{kind}` | `PutChannel` | Make or change the `webhook` or `email` channel. A new webhook channel returns its secret once. |
| `DELETE .../delivery/channels/{kind}` | `DeleteChannel` | Delete a channel. Its deliveries go to `dead` with `last_error = 'channel deleted'`. |
| `POST .../delivery/channels/webhook/rotate-secret` | `RotateWebhookSecret` | A new secret, returned once. |
| `GET .../delivery/dead` | `ListDeadDeliveries` | The dead deliveries, one page at a time. |
| `POST .../delivery/dead/{delivery}/redrive` | `RedriveDelivery` | Send a dead delivery again. Its age starts again. |

A request with the header `paigasus-agent-egress` can only call the two read operations, `GET
.../delivery` and `GET .../delivery/dead` (SMA-954). The other five operations get 403 on REST and
`PERMISSION_DENIED` on gRPC, before authentication. This includes `RotateWebhookSecret` and
`RedriveDelivery`.

Authorization: the principal can change their own settings in an org where they have an inbox. An
org admin with `ManageAgents` can change the settings of any principal with an inbox in the org.
A principal sets their own email channel with no address: the host stores the email of their IAM
user (`WhoAmI`). Only an admin can type an address, and only an admin can make the email channel of
a service account. Only the owner sees the full webhook target. Other callers see the scheme and
the host.

`PutChannel` writes `enabled` and `rate_limit_per_hour` on every call. A call with no
`rate_limit_per_hour` (or 0) sets the default of 10, and a gRPC call with no `enabled` disables the
channel. The target is different: an update with no target (or an empty one) keeps the stored
target. So an admin, who sees only the scheme and the host of a webhook, can disable a channel or
change its limit and leave the URL of the principal as it is. On the self path an empty IAM email
also keeps the stored address, so a service account can disable the email channel that an admin
made for it. A call that makes a new channel needs a target: a webhook with no target gets
`target-not-allowed`, and a self-path email with no IAM email gets `delivery-precondition-failed`.

Errors, in addition to the codes of the agent API:

| Status | Code | Meaning |
|---|---|---|
| 412 | `delivery-precondition-failed` | The host or the delivery does not allow the operation: no `outbox.secret_key_file` for a webhook write, no `[outbox.smtp]` for an email write, no IAM email for the principal, or a redrive of a delivery that is not dead or whose channel was deleted. |
| 400 | `target-not-allowed` | The webhook target breaks the target rules. The message is always "target not allowed or not reachable", so the answer does not show why. |

### Operator keys

- `outbox.secret_key_file`: 32 random bytes, the same file on every replica (for example
  `head -c 32 /dev/urandom > outbox.key`). A replica with another key cannot open the secrets, and
  its webhook sends are channel faults (`reason="secret"`).
- `outbox.smtp.password_file`: the relay password. No config key holds it, and no log shows it.

### Deploy order

Deploy IAM first. The agent host reads the email of the caller's IAM user through `WhoAmI` for the
own email channel. An older IAM returns no email, and that write fails with
`delivery-precondition-failed`.

### Metrics

`agent_host_outbox_messages_total{kind}` (`message`, `approval_request`), `agent_host_outbox_undeliverable_total`,
`agent_host_outbox_recent_skipped_total`, `agent_host_outbox_deliveries_total{kind, result}`
(`sent`, `retry`, `dead`; a digest counts once), `agent_host_outbox_channel_faults_total{kind, reason}`,
`agent_host_outbox_digests_total{kind}` (sent digests),
`agent_host_outbox_oldest_pending_age_seconds{kind}`, `agent_host_outbox_dead_deliveries` and
`agent_host_run_reports_total{report}`. Only a replica that runs the dispatcher sets the two
gauges, from housekeeping once a minute. A replica with `outbox.enabled = false` sets no outbox
gauge. So when no replica runs the dispatcher, the gauges have no sample: alert on the absence of
`agent_host_outbox_oldest_pending_age_seconds`, not only on its value. A kind that no dispatcher
can send (for example `email` when no replica has `[outbox.smtp]`) shows as a growing
`agent_host_outbox_oldest_pending_age_seconds{kind="email"}`, up to `outbox.max_age_hours`.

## Approvals

A permission policy can answer a tool call with Defer: the call needs a human approval. When
`[approvals]` is set, the host pauses the run, asks the person, and resumes the run with the
answer. Without `[approvals]`, a new Defer stays a Deny with the reason `APPROVAL_NEEDED`.

`[approvals]` needs `[iam]` and `outbox.enabled = true`. A replica with the worker pool also needs
`timers.enabled = true`. The host refuses to start without them.

### The life of a deferred call

1. The policy returns Defer. The run ends with the status `deferred`.
2. The run commit writes, in one transaction: the session, one row in `pending_tool_call` for
   each deferred call, one expiry timer for each row, and one outbox message for each row.
   It also sets `thread.open_deferral`.
3. The outbox dispatcher sends the request to the channels of the principal. The message holds a
   link: `approvals.link_base_url`, then `/`, then the token.
4. The principal opens the link, signs in, and decides. The reply route writes the decision on
   the row and stores a decision event in the same transaction.
5. A worker claims the decision event. The resolution step runs under the inbox lease. If a
   call has no decision yet, the run status is `waiting` and no model runs.
6. When every call of the turn has a decision, the host marks each approved row `executing`.
   The run then resumes with the results. The tool runs once.
7. The run commit stores the results, sets each row to `resolved`, cancels the timers and clears
   `thread.open_deferral`.

### The states

`decision` is `approve` or `deny`. Only the reply route writes it, and only once. `state` shows
the progress of the row.

| State | Meaning |
|---|---|
| `open` | The row waits for a decision. |
| `decided` | The principal decided. The `decision` column holds the answer. |
| `expired` | The expiry time passed with no decision. |
| `superseded` | A new user event replaced the open call. |
| `executing` | The host marked an approved call before it ran. |
| `resolved` | The result is in the session. The column `outcome` says what happened. |

The outcome of a resolved row is one of `executed`, `denied`, `expired`, `superseded`,
`outcome_unknown`, `refused` and `abandoned`. The result text of the tool call for the four
non-executed cases is `the approver denied this call`, `approval expired`,
`superseded by a new user message` and `outcome unknown: the approved call may or may not have run`.

### The at-most-once rule

The host writes the `executing` marker in the same transaction that approves the resume. If the
worker stops after the marker and before the run commit, the tool may have run. The next resume
does not run the tool again. It resolves the row as `outcome_unknown`. A shutdown after the marker
and before the run starts is different: no tool started, so the host puts the rows back to
`decided`, and the next claim runs the calls. If that write fails, the marker stays `executing`,
and the next claim resolves the row as `outcome_unknown`. The tool does not run. A later approval request
for the same tool and arguments then gets a warning line: an earlier approved call with the same
tool and arguments may have run already, and its outcome is unknown. The approver must read it.

### The token

The token is `v1.<id and nonce>.<mac>`. Both parts are base64url with no padding. The MAC is
HMAC-SHA256 under the key of `approvals.token_key_file`. It covers the inbox, the thread, the row,
the deferral, the call, the argument hash, the expiry and a random nonce. The host looks up the
row by its id and verifies the MAC in constant time. A bad format, an unknown row and a wrong MAC
all give the same answer, `approval-not-found`. No log line, metric label or error text holds a
token. The token alone does not approve: the approver must also sign in.

### The routes

The routes exist when `[iam]` and `[approvals]` are set. Without them the routes answer 404.

| Route | Meaning |
|---|---|
| `GET /v1/approvals/{token}` | Return the approval. |
| `POST /v1/approvals/{token}` | Record a decision. The body is `{"decision": "approve"}` or `{"decision": "deny"}`. |

The gRPC listener has the same two calls: `ApprovalService.GetApproval` and
`ApprovalService.DecideApproval`. It also has `ListPendingApprovals` and `DecidePendingApproval`
for the console queue (see "Operator API"). The host checks a request of the token routes in this
order:

| Status | Code | Cause |
|---|---|---|
| 401 | `invalid-token` | The bearer credential is missing or not active. |
| 503 | `iam-unavailable` | The host cannot reach IAM. |
| 403 | `approval-forbidden` | The caller is not an OIDC user. An API key is refused. |
| 404 | `approval-not-found` | The token does not parse, the row does not exist, or the MAC is wrong. |
| 403 | `approval-forbidden` | The caller is not the principal of the inbox, or the org of the inbox is not one of the caller's orgs. |
| 409 | `approval-closed` | The agent of the inbox is archived. |
| 400 | `invalid-request-body` | The `POST` body is not a valid decision. |
| 200 | none | The decision is recorded. A retry of the same decision by the same caller also gets 200. |
| 409 | `approval-closed` | The row has another decision, or it was superseded, or the agent is archived. |
| 410 | `approval-expired` | The row has no decision, and the expiry time passed. |
| 503 | `store-unavailable` | A database error occurred. |

A row that has a decision answers by that decision, also after the expiry time. The same
decision gets 200, and another decision gets `approval-closed`. Only a row with no decision gets
`approval-expired`. Read the error code, and do not depend on the status. The caller must be the
principal of the inbox.
The host does not check the standing of the principal at the reply. The run start checks it.

### The supersede rule

Only an event whose `threadid` names the deferred thread itself supersedes an open call. Its open
rows become `superseded`. An event whose `threadid` names an earlier thread of the chain is
parked until the thread resumes. An event with no `threadid` starts a new thread. The deferred
thread then waits for a decision or for the expiry.

A parked event waits at least 60 seconds before the host tries it again, also when the computed
time is in the past. An overdue parked event is claimed normally. The resolution step expires its
overdue rows. So a lost expiry timer delays the end of a call, and does not stop it.

### The thread-close cleanup

Some commits close a thread: a failed resume, an event that goes `dead`, an archive, the compaction
guard and a hash mismatch. Each of them, in the same transaction, ends the open rows. A row of a
hash mismatch ends as `refused`. All other rows end as `abandoned`. The host also cancels the
expiry timers and unparks the events that wait on the thread.

An archived agent does not resume. Its deferred run stops and writes no approval request. The
reply routes answer `approval-closed` for such an agent.

### The preconditions of a deferral

A new Defer becomes a Deny when a check fails. The host runs the checks in this order.

| Check | Deny reason |
|---|---|
| `[approvals]` is set | `APPROVAL_NEEDED` |
| The inbox principal is a user | `APPROVAL_NO_APPROVER`: no approver available: the inbox principal cannot sign in |
| Every number in the arguments is exact in `f64` | `APPROVAL_UNHASHABLE`: this call cannot wait for an approval: an argument holds a number that the host cannot check |
| The principal has an enabled delivery channel | `APPROVAL_NO_CHANNEL`: this call needs a human approval, and the principal has no delivery channel |
| The inbox has fewer than `approvals.max_open_per_inbox` open calls | `APPROVAL_LIMIT`: this call needs a human approval, and the inbox has too many open approval requests |

A service account cannot sign in. So an inbox of a service account never defers. It gets
`APPROVAL_NO_APPROVER`. An older IAM sends no principal kind, so every Defer is a Deny until IAM
is upgraded.

### Only the switch and the routes need `[approvals]`

The resume side runs in every replica. A replica with no `[approvals]` still claims a decision
event, resolves the rows, and resumes the run. Only two things need `[approvals]`: the switch that
turns a new Defer into a pause, and the reply routes. If an operator removes the section, the
open calls still end by a decision or by the expiry.

### The approver clients (SMA-954)

A read or a decision of an approval needs an access token that IAM issued to an approver client.
Step 2a of the reply checks this directly after the check that the caller is an OIDC user, and
before the token check. IAM reports the issuer and the authorized party of the token. The pair
must equal one entry of `approvals.approver_clients` (exact, case-sensitive). If not, the answer
is 403 `approval-forbidden` (gRPC `PERMISSION_DENIED`). The key is required: 1 to 16 entries, each
with an `https` issuer and a `client_id`. A boot without it fails and names
`approvals.approver_clients`.

A refusal writes one `warn` line (at most one each minute), `approval refused: the token is not
from an approver client`, with the principal, the issuer and the client id (or `none`). The
counter `agent_host_approval_refusals_total{reason="client"}` counts each refusal.

Step 0 runs before all of this. A request that carries the header `paigasus-agent-egress` came
through the egress sidecar, so an agent drove it. The host refuses it with the same 403 (gRPC
`PERMISSION_DENIED`) before any IAM call. Any value counts, the empty value too, and a repeated
header counts. A refusal increments `agent_host_approval_refusals_total{reason="agent_marker"}` and
writes the `warn` line `approval refused: the request came through the egress sidecar` (at most
one each minute). After a deploy, check the public approval route: `curl -H 'paigasus-agent-egress: 1'`
must answer 403, and the same request without the header must not answer 403 for the marker.

The check is only as strong as these identity-provider settings:

| # | Precondition | Checked by the product? |
|---|---|---|
| I1 | Every approver client is confidential. Its secret is only in the console BFF. | No |
| I2 | No other client can exchange a token into an approver client (token exchange, impersonation). | No |
| I3 | The ID tokens of the approver issuer are not access tokens to IAM. | Yes, fail closed: IAM names the authorized party only for an access token. |
| I4 | The allow-list names the issuer of each client. | Yes: the shape of the config. |
| I5 | **Required.** No inbox principal has identity-provider admin or impersonation rights. No login can be finished by one header or by a link alone, without a second factor. | No. This is the real control. |
| I6 | Every hop between the sidecar and the agent host or a console forwards `paigasus-agent-egress`. | No. Check each deployment after the deploy. |

Upgrade order: deploy IAM first. Until then, IAM names no authorized party, and every approval
read and decision is 403. Then deploy the agent host with `approver_clients` in the same roll.
Rollback: remove `approver_clients` from the config before the older binary starts, because the
section refuses an unknown key.

Troubleshooting: "every approval is 403 after the upgrade". Check the IAM version first. Then
compare the issuer and the client id in the `warn` line with `approver_clients`.

Residual risks. R3: a principal with identity-provider admin or impersonation rights can still
get a token of an approver client (I5). A refresh token of an approver client in the credential vault
is a way around the check only if the marker refusal or the client check fails. Do not store one. R11: a login that one header or one link can
finish is a way around the check (I5).

### Metrics

`agent_host_approval_requests_total`, `agent_host_approval_replies_total{result}`, `agent_host_approval_refusals_total{reason}`,
`agent_host_approval_resolutions_total{outcome}`, `agent_host_approval_wait_seconds`,
`agent_host_approvals_open` and `agent_host_approval_oldest_open_seconds`. The host sets each
series of the counters to 0 at boot. The two gauges come from the outbox housekeeping pass, so
each replica reports the same value. A dashboard must use `max()`, not `sum()`. The runbook
`docs/ops/RUNBOOK-agent-host.md` section 2.10 lists the labels.

### Deploy order

1. Deploy IAM, and the gateway that maps the `APPROVAL` basis of a decision record. This IAM
   must return `authorized_party` (SMA-954). An older IAM returns none, and every approval is 403.
2. Deploy the agent host with no `[approvals]` section. The boot runs all migrations.
   The egress sidecar waits for the last one, `m0021_add_agent_detection_work`. Deploy the host first,
   and the sidecar after it or together with it (see the runbook, "Upgrade order for migration
   m0014" and the seven sections after it).
3. Deploy the gateway-console confirmation page of the second release (PR 2). Set `grpc_addr` and
   point `PAIGASUS_AGENTS_GRPC_URL` of gateway-console at it. The host serves
   `ApprovalService` only when `[approvals]` is on. First check the console env. It must hold
   `PAIGASUS_AGENTS_GRPC_URL`, and the value must point at the agent host gRPC Service. The chart
   renders `http://<release>-<chart>-agent-host:<grpcPort>`, for example
   `http://paigasus-paigasus-agent-host:9096`. Run
   `kubectl exec <console pod> -- printenv PAIGASUS_AGENTS_GRPC_URL`. Compare the value with the
   agent host Service name from `kubectl get svc` and with `agentHost.grpcPort`. Until
   `[approvals]` is on, open the page with a well-formed test token: `/gateway/approvals/v1.`
   followed by 43 `A`, a `.`, and 43 `A` again. The page must show `Approvals are not available
   in this deployment.` The same text also shows when the URL is unset, and when the URL points at
   another gRPC server. So the text alone does not prove that the page reaches the host. The env
   check shows only that the URL is set and that it names the Service. The text shows only that the
   page made a call that did not reach an `ApprovalService`. Neither one shows that the Service has
   a ready pod. Run `kubectl get endpoints <agent host Service name>`. It must list the agent host
   pods. An empty list means that the Service selects no ready pod. Each pod address shows a port.
   Compare that port with the port in `grpc_addr`. Without the chart, the `targetPort` of the
   Service must equal the port in `grpc_addr`. Another error means that the
   page cannot reach the host. Fix that before step 4. Without the page, each approval link opens a missing page, and the deferred
   call waits for the full `approvals.ttl_secs`.
4. Make the key Secret. Add `[approvals]` and `timers.enabled = true` to the configuration.
   `[approvals]` must hold `approver_clients`: 1 to 16 entries, each `{ issuer, client_id }`. The
   issuer must equal the issuer that IAM reports, byte for byte. A host without `approver_clients`
   does not boot. Roll every replica. From then on a Defer pauses the run.

The key is the whole file, a trailing newline included. Make the file with a command that writes
no newline:

```sh
openssl rand -base64 32 | tr -d '\n' > token-key
kubectl create secret generic agent-host-approvals --from-file=token-key=./token-key
```

Do not use `echo` to write the key. `echo` adds a newline. Two replicas that read files made in
different ways get different keys, and each replica then refuses the tokens of the other. A key file
over 4096 bytes is refused at boot.

To rotate the key, use two phases. First put the new key in `previous_token_key_file` and keep the
old key in `token_key_file`. Roll every replica. Then swap the two files and roll again. Remove the
old key after `approvals.ttl_secs`.

## Migrations

The service keeps its migration state in the table `agent_host_migrations`. It runs the migrations
under the advisory lock with the key `5_580_786`.

## Local run

Run `moon run paigasus-agent-host-rs:dev`. The command calls `scripts/dev.sh`.

The script starts a Postgres 16 container on a free port of `127.0.0.1`. Then it runs
`cargo run --locked -p paigasus-agent-host` with `AGENT_HOST_DATABASE_URL` and
`AGENT_HOST_HTTP_ADDR=127.0.0.1:<free port>`. It also sets `AGENT_HOST_WORKER__ENABLED=false`
unless you set that variable. The worker needs `[permissions]`, and that section needs IAM, the
gateway and NATS (SMA-793). The script prints both ports. Press Ctrl-C to stop
the service. The script then removes its container.

Use `scripts/dev.sh --check` to test the boot. The script builds the service first. Then it starts
the service, waits up to 60 s for `/readyz` to return 200, and stops. It exits 0 on success and 1
on failure.

Each container has the label `paigasus.dev=agent-host` and the label `paigasus.dev.pid=<pid of the
script>`. At start, the script removes only labelled containers whose process is no longer alive.
A second run from another worktree keeps its own container. A SIGKILL leaves a container. The next
run removes it.
