# paigasus-egress-proxy

The egress-proxy sidecar. It runs next to the agent host in the same pod. It holds the keys of the
credential vault. The agent host never holds a key.

## What the sidecar does

The sidecar does these tasks:

- It reads the key files and checks the key id.
- It waits until the migration `m0013_create_pending_tool_call` is applied.
- It serves the control socket. The agent host sends a secret there and gets a sealed blob back.
  The agent host also registers and unregisters runs there.
- It makes a proxy socket and a CA for each registered run.
- It intercepts the HTTPS requests of the sandbox, removes the credential headers of the agent,
  and injects the real credential.
- It refreshes OAuth access tokens.
- It serves `/healthz`, `/readyz` and `/metrics` on `http_addr`.

The sidecar uses `aws-lc-rs` for its crypto. It is the one crypto provider of the workspace
(ADR-0029).

## Run registration

The agent host sends `RegisterRun` with the run id, the inbox id, the lease token and a deadline.
The sidecar reads the organization, the principal and the agent from the database. It never reads
them from the request. These steps run in order:

1. The sidecar checks the holder prefix (`<HOSTNAME>/`) and `max_runs`.
2. It checks that the run is `running` and that the lease token, the holder and the lease match.
   A failed part gives the code `refused`. One code covers every part.
3. It cuts the deadline to one hour after the start of the run. A deadline in the past gives
   `bad_request`.
4. It opens the credentials of the principal. It checks the sealed binding of each credential
   again with the limits of the sidecar. A credential that fails is skipped.
5. It makes the run CA and binds `<runs_dir>/<run_id>.sock` with mode 0660.

A second registration of the same run gives the same answer. `UnregisterRun` removes the run at
once. An unknown run is not an error.

The deadline after the cut is a hard stop. The first re-check after the deadline removes the run,
as `UnregisterRun` does: the socket closes, the socket file is deleted and the open tunnels stop.
This needs no database call, so it also works while the database is down. Each check removes the
runs that passed their deadline before it makes its first database call. So a run ends at most 30
seconds (one re-check interval) after its deadline. Delta from spec section 7.2: the spec uses the
deadline only for the validity of the run CA. The CA stays valid for 5 minutes after the
deadline, so the run ends before its CA.

A reply to `RegisterRun` is `{"id": "…", "ok": {"registered": {"socket_path": "…", "ca_pem": "…"}}}`.
A reply to `UnregisterRun` is `{"id": "…", "ok": {"unregistered": {}}}`. A reply to `Seal` keeps
the shape `{"id": "…", "ok": {"sealed": {…}}}`. An error reply is `{"id": "…", "error": {"code": "…"}}`.
The codes are `bad_request`, `seal_failed`, `internal`, `capacity`, `refused` and
`store_unavailable`.

Every 30 seconds the sidecar checks each run again. The run must still pass the predicate of the
registration. If it does not, the sidecar removes the run. The sidecar reloads a credential whose
generation or state changed. A check can take up to 20 seconds, and it reaches a run at any time
in that window. So a change in the database applies at most 50 seconds later: the interval of 30
seconds plus the time of the check.

- A credential that is disabled or deleted stops at the next re-check, within 50 seconds (30
  seconds plus up to 20 seconds for the check). This also applies to an open tunnel. It does not apply to an open websocket: see "An open
  websocket" below. The spec says "at once", so this is a delta.
- The hosts of every credential that the registration loaded stay blocked for the rest of the
  run. This also applies after the row of the credential is deleted. So such a host never takes
  the egress path, also when it is an egress domain.
- A credential whose new binding has other hosts stops for the rest of the run. It does not
  return in this run, also when the binding returns to the old hosts. It works again in the next
  run.
- A credential whose new binding has the same hosts stays usable, also when its upstream CA or
  its private ranges changed. A new tunnel uses the new binding. An open tunnel of the old
  binding gets 403 (`credential_unusable`) for each request until the agent connects again.
- A credential that is created or turned on during a run applies from the next run. The name
  constraints of the run CA are fixed at registration.
- If two checks in a row cannot read the database, the sidecar suspends all runs. Every request
  gets HTTP 503. A check that does not end within 20 seconds counts as a failed check. Each
  database call of a check has a limit of 10 seconds. The suspension ends at the first good
  check. The sidecar then reloads all bindings in full.
- A check reads up to 4 runs at the same time (`RECHECK_CONCURRENCY`). The re-check has its own
  database pool of 4 connections. A token refresh holds a connection of the main pool for up to
  15 seconds, and it cannot make a check wait for a connection. So one sidecar opens up to 14
  connections to Postgres: 10 in the main pool (the default of the pool) and 4 in the re-check
  pool. Count them in the connection limit of the database. A run with no change costs 2 database
  calls.
  At `max_runs` 256 a check makes 512 calls, 128 in a row for each of the 4 slots. So the mean
  database call must stay below about 156 ms (20 s / 128), else every check fails and every run
  gets 503. This limit fails closed.
- A check does not wait for a run that another reload holds. A run that is being registered
  skips the credential reload of one check. The registration reads the versions itself, and the
  next check reads them again. A skip is not a failed check.
- If the re-check task ends, the sidecar suspends all runs until you restart it. The alert
  `AgentHostEgressSuspended` fires.

## The proxy of a run

The sandbox connects to the proxy socket of its run. The proxy accepts only `CONNECT host:port`.
It checks in this order:

1. The method. Another method gives 405 (`denied_method`).
2. The target. An IP literal, a name that is not valid, or a target with userinfo gives 400
   (`denied_host`).
3. The suspension. A suspended sidecar gives 503 (`suspended`).
4. The route of the host and port. A host that no credential and no egress domain covers gives 403
   (`denied_host`). The sidecar makes no DNS query for it. Two credentials that match give 403
   (`ambiguous_binding`). A credential that is not usable gives 403 (`credential_unusable`).
5. The leaf certificate of the run CA. At the cap of leaf certificates, the answer is 503
   (`limited`). A failure to build a leaf certificate gives 500 (`upstream_error`).

Then the sidecar answers 200 and terminates TLS with a leaf certificate of the run CA. It offers
ALPN `h2` and `http/1.1`. For each request in the tunnel the sidecar does these things:

- It checks that the SNI, the `Host` header and the `:authority` equal the `CONNECT` host. A
  mismatch gives 421 (`denied_fronting`). A missing SNI closes the tunnel.
- It refuses `TRACE`, `TRACK`, `CONNECT` and every `Upgrade` except `websocket` with 405.
- It removes the hop-by-hop headers. When it injects a credential, it also removes the credential
  headers of the agent and the names in `strip_headers`. A request to an egress domain keeps the
  other headers of the agent. It builds the upstream URI from the `CONNECT` target only.
- It injects the credential. The injected value overwrites a header of the agent. It does not
  merge the two values.
- It removes every agent copy of `paigasus-agent-egress` and sets `paigasus-agent-egress: 1` on
  every request that it forwards. No setting turns this off. A WebSocket handshake gets the
  header. The bytes after `101` do not. A service that must refuse an agent-driven request reads
  this header.
- A `StaticHeader` credential with a `cookie` header is refused when it is written. A credential
  that was sealed earlier is `invalid_binding` at run time. The sidecar does not inject it, and the
  agent gets 403 for that host (`credential_unusable`). The row stays `active`. The operator signal is the
  `invalid_binding` skip label.
- It sets `Accept-Encoding: identity` and masks the injected value in the response.

An upstream error gives 502 (`upstream_error`). An address that the address rule refuses gives
403 (`denied_ip`). A refresh failure gives 502, and the sidecar does not call the upstream. The
sidecar waits at most 60 seconds for the response head of the upstream.

An egress domain that no credential covers is intercepted and forwarded with no injection
(outcome `passed`). A host that a credential names never takes this path, on any port. If the
credential is not usable, the answer is 403. So the proxy does not send the agent's own
`Authorization` header to a credential host. This rule is stricter than the match on host and
port that the injection uses. It also reads the display column `hosts` of a credential to find
such a host. The injection uses the sealed binding only.

## The address rule

The sidecar resolves the absolute name once. It connects only to an address that passed the check,
so DNS rebinding cannot change the address after the check.

An address is allowed only when it is globally routable unicast in the IANA special-purpose
registries. The sidecar refuses these address forms and does not unwrap them: IPv4-mapped,
IPv4-compatible, NAT64, 6to4 and Teredo. Then these rules apply:

- The fixed metadata list is always refused: `169.254.0.0/16`, `100.100.100.200/32`,
  `168.63.129.16/32`, `fd00:ec2::254/128` and `192.0.0.192/32`. No setting opens it.
- The ranges of `deny_cidrs` are always refused.
- A non-global address is allowed only for a credential host or its `token_url`. It must be in a
  private range that the sealed binding lists and that `allow_private_cidrs` also covers.
  Loopback is never allowed.
- An egress domain with no credential never gets a non-global address.

The sidecar dials the port of the `CONNECT` target. The route checked that port, and a resolver
answer cannot change it.

## OAuth credentials

The sidecar keeps the access token of each OAuth credential in memory and in `credential_token`.
It uses a token that has 60 s or more left. One refresh runs at a time for a credential in one
process. The database row lock does the same across sidecars. A refresh waits at most 15 s for
the row lock (`lock_timeout`), then it ends as the outcome `error` and injects no token. The
token endpoint must use
`https`. The sidecar follows no redirect, uses no proxy and applies the address rule to the token
host.

- The memory of a credential is removed when it is idle: no request uses it, it holds no live
  token and it is not in the back-off. The sidecar checks this at most once a minute, at the next
  token request. The next use of a removed credential reads the token row again.
- `invalid_grant` sets the credential to `needs_reauthorization`.
- Another error gives 502 for 30 seconds for that credential.
- A refresh task that panics gives 502 and counts as the outcome `error`, so the alert
  `AgentHostEgressRefreshFailures` fires. A task that counted an outcome before the panic is not
  counted again.
- If the endpoint rotated the refresh token and the commit fails, the credential is set to
  `needs_reauthorization` (R5). The rotated token is lost.
- After an upstream 401, the sidecar starts a refresh when the token is older than 60 s or the
  answer holds the auth parameter `error=invalid_token` (token or quoted string; text inside
  another quoted value does not count). It does not replay the request.
- A token that gets `error=invalid_token` counts as refused. It leaves the memory, and its token
  row expires at once (`expires_at` gets the time of the refusal), so no sidecar uses it again.
  This also holds when the refresh then fails or the back-off stops it: the requests of the
  credential then get 502 until a refresh succeeds. If the database cannot mark the row, the
  sidecar keeps the stamp of the refused token in memory. It does not read that row back as a good
  token. When a refresh reads the row, the stamp stays until the row expires. Without such a read,
  the stamp stays for the life of the token. When the sidecar does not know that life, the stamp
  stays until the mark of the row applies or a refresh reads the row. It also stays for at least
  one hour after the refusal. Another sidecar can still use the row until it expires.
- A refresh checks the refused stamps again before it gives out its token. If the upstream refused
  that token during the refresh, the refresh does not keep it and gives 502, with a back-off.
- A 401 without `invalid_token` on a token older than 60 s does not refuse the token. The token
  stays in memory and its row stays live. The old token serves until a new token arrives. A
  request that comes during the refresh waits for it, as for any refresh. A failed refresh does not
  remove the old token, and the back-off then stops a new refresh for 30 seconds.

## Residual risks

These risks are accepted. The spec names more risks. The main ones are R1, R3, R4, R5, R8 and R10.

- **R1, use without reading.** An attacker in the worker can write a `run` row and a lease for any
  inbox and register that run. The attacker can then use the credentials of that inbox towards
  their sealed hosts. The attacker still cannot read a credential.
- **R3, tokens that APIs mint.** An API can create a new secret from the injected one. A redirect
  can also carry a derived token. The agent can then publish that secret through a bound host.
  Masking does not cover it. Use credentials with the least privilege.
- **R4, masking is best effort.** The masker replaces the exact value, its base64 and base64url
  forms, and its percent-encoded forms with `*`. For a `Basic` credential it also masks the
  base64 of `user:secret`. It works across chunk boundaries. It does not cover these cases:
  - A response with a `Content-Encoding` other than `identity`. The sidecar passes it with no
    masking and logs this.
  - Base64 of the value at another alignment, for example inside a longer base64 string.
  - A match that a partial response or a `Range` request splits.
  - Percent encoding with mixed-case hex digits. The masker checks all-upper and all-lower case.
  - `+` for a space.
  - JSON escapes.
  - The frames of a websocket after the handshake.
- **R5, a lost refresh-token rotation.** The identity provider can rotate the refresh token, and
  the commit of the new token can then fail. The old refresh token can be spent. The sidecar
  sets the credential to `needs_reauthorization`, and a person must grant it again.
- **R8, egress domains are an exfiltration path.** An agent can send run data to any host in its
  egress domains that accepts writes. Interception stops domain fronting but not a write to an
  allowed host. Keep `allow_domains` short.
- **R10, every outside host sees the marker.** `paigasus-agent-egress: 1` goes to every host that
  the sidecar forwards to, with or without an injection. It holds no run id, agent id or org. The
  marker does not cover the sidecar's own `token_url` calls, a relay that the agent drives, or the
  bytes after a WebSocket `101`. An operator can also refuse the header at the IdP ingress for the
  login, impersonation and admin endpoints.

Other limits of this version:

- **The run CA.** The CA has name constraints and `pathLenConstraint` 0. It excludes all IP
  ranges. Webpki does not enforce `pathLenConstraint` or the validity of a trust anchor. These two
  are declarations only. The guarantees rest on three things: the key stays in the sidecar, the
  name constraints, and the per-run bundle. The bundle also holds the WebPKI roots. The `rcgen`
  `KeyPair` does not zeroize its key on drop.
- **Copies in memory.** The OAuth path holds some copies that the sidecar does not zeroize: the
  form body, the response body, the parsed strings, the joined scopes and the `Basic` header
  value.
- **A clock difference.** The 401 rule compares the age of a token with the clock of the sidecar.
  A skew between that clock and the clock of the identity provider changes the result.
- **A refused token.** An upstream that refuses every token with `invalid_token` causes one call
  to the identity provider for each refusal.
- **A rotation that fails.** A commit failure after a rotation, together with `invalid_grant`,
  sets no back-off. Each request of the credential can then make one call to the identity
  provider. This stops at the next re-check, within 50 seconds (30 seconds plus up to 20 seconds
  for the check), when the re-check reads the state `needs_reauthorization`. If the database cannot be read, the suspension after two failed
  checks stops it.
- **An open websocket.** A websocket that is open stays open after its credential is disabled or
  suspended. The re-check stops new requests only.
- **The `te` header.** The proxy removes `te: trailers`. A gRPC upstream that needs it can fail.
- **An idle tunnel.** An HTTP/1.1 tunnel closes after 30 seconds without a request. A client dials
  again. A request that is sent at the moment of the close can fail. An HTTP/2 tunnel stays open.

## Configuration

See `egress-proxy.toml.example`. Figment reads the defaults, then the file, then the environment.
The environment prefix is `EGRESS_PROXY_`. Use `__` between nested keys, for example
`EGRESS_PROXY_VAULT__PRIMARY_KEY_ID`. An unknown key stops the start. A list key in the environment
holds a JSON array, for example `EGRESS_PROXY_ALLOW_DOMAINS='["api.example.com"]'`.

**Kubernetes service links.** The sidecar refuses a key that it does not know. Kubernetes injects
the variables `EGRESS_PROXY_SERVICE_HOST`, `EGRESS_PROXY_PORT` and others into a pod when a Service
named `egress-proxy` exists in the same namespace. The sidecar then does not start. Give that Service
another name, or set `enableServiceLinks: false` in the pod spec.

| Key | Default | Meaning |
|---|---|---|
| `database_url` | none, required | The agent-host database. Prefer the environment for a URL with a password. |
| `http_addr` | `0.0.0.0:8087` | The address of the health and metrics server. |
| `log_level` | `info` | The log level. |
| `worker_uid` | `65532` | The uid of the agent-host worker. |
| `control_socket` | none, required | Absolute. The control socket, mode 0660. The sidecar and the worker need distinct uids and one shared group. Give the socket that group. Let the parent directory allow the worker to traverse it (mode 0750 with that group). |
| `runs_dir` | none, required | Absolute, at most 65 bytes. The directory of the run sockets. `control_socket` must not be inside it. The sidecar deletes every `*.sock` in it at start. |
| `vault.key_files` | none, required | At least one key file. |
| `vault.primary_key_id` | none, required | The key id that new seals use. |
| `allow_domains` | `[]` | The egress domains that an agent may use: `example.com` or `*.example.com`. The port is always 443, so `allowed_ports` must hold 443 when this list is not empty. Without 443 the start stops. A wildcard on a public suffix stops the start. |
| `allowed_ports` | `[443]` | The upstream ports that a request may reach. Not empty, 1 to 65535, no repeat. |
| `allow_private_cidrs` | `[]` | The private ranges that a credential may reach. A sealed range must be inside one of these. |
| `deny_cidrs` | `[]` | The ranges that no request may reach, whatever a credential says. |
| `strip_headers` | `[]` | More header names that the sidecar removes from a request that carries an injected credential. The fixed list stays. A request to an egress domain keeps the agent headers, except the hop-by-hop headers. The name `paigasus-agent-egress` is refused: the sidecar always sets it. |
| `max_runs` | `256` | The runs that the sidecar serves at one time (1 to 4096). |
| `max_connections_per_run` | `64` | The open `CONNECT` tunnels of one run (1 to 1024). |

Keep `allow_domains`, `allowed_ports` and `allow_private_cidrs` equal to the `[egress]` values of
the agent host. The agent host uses them to refuse a bad value at the API. The sidecar uses them
as the real limit.

Delta from spec section 7.4: the spec says that the egress port is always 443 and does not mention
`allowed_ports`. The sidecar also requires 443 in `allowed_ports`. If `allow_domains` is not empty
and `allowed_ports` has no 443, the sidecar refuses to start (`EgressDomainsNeed443`). The agent
host refuses the same `[egress]` setting at its start.

## Metrics and alerts

The sidecar exports its metrics on `/metrics`. Each name starts with `agent_host_egress_`. The
table is in section 2.9 of `docs/ops/RUNBOOK-agent-host.md`. Four alerts read these metrics:
`AgentHostEgressRegistrationFailures`, `AgentHostEgressRefreshFailures`,
`AgentHostEgressCredentialsNeedAttention` and `AgentHostEgressSuspended`. Their entries are in
section 4 of the runbook. The chart deploys the sidecar only in a later issue (SMA-924).

## The image

The image is built from `rs/Dockerfile` with the build argument `RUN_UID=65533`. The sidecar runs
as uid 65533, because it refuses to start as the worker uid 65532. `ci/images/run.sh` builds the
image and smoke-tests it. The smoke test checks that the process runs as uid 65533 and that a
start as uid 65532 exits with a refusal.

## The uid rules

- The sidecar refuses to start as uid 0.
- The sidecar refuses to start as `worker_uid`. The image runs as uid 65533 for this reason.
- The sidecar refuses to start when `HOSTNAME` is empty or not set.
- Only `worker_uid` may connect to the control socket.
- On Linux, the sidecar sets `PR_SET_DUMPABLE` to 0 and `RLIMIT_CORE` to 0. An ordinary process of the same uid cannot read
  its memory, and it writes no core file. This blocks ordinary access by a process of the same uid. It does not stop a
  process of the same uid that has `CAP_SYS_PTRACE` in the user namespace of the sidecar. Other security controls can
  also limit that access.

## The keys

A key file holds exactly 32 raw bytes. Make a key:

```sh
(umask 077 && set -o noclobber && head -c 32 /dev/urandom > kek.bin)
```

Own the key file by the sidecar user alone, with mode 0600, and mount it into the sidecar container
only. The command fails when `kek.bin` already exists, so it never replaces a key that seals use.
Do not rely on `umask 077` alone. A default ACL on the parent directory can override it. Make the key in a
directory without a default ACL (`getfacl -d <dir>` shows none). Before the sidecar uses the file, confirm that
its mode is 600 (`stat -c %a kek.bin` on Linux). Use a new file name for each new key.

The key id is the first 8 bytes of the SHA-256 of the key, in hex (16 characters). Get it:

```sh
sha256sum kek.bin | cut -c1-16
```

Put the id in `vault.primary_key_id`. The sidecar reads its key ring only at startup, so each
step of a rotation needs a restart of every sidecar:

1. Add the path of the new key file to `vault.key_files` in every sidecar configuration, then
   restart the sidecars. The old key stays the primary.
2. Change `vault.primary_key_id` to the new key and restart them. Confirm that every sidecar runs
   with the new primary.
3. Keep the old key file until no seal uses it. A credential write that is in flight can still
   persist a seal made with the old key after you check. So first make sure that every agent host
   seals with the new primary key (restart them and wait until their in-flight credential writes
   finish). Then check that no stored seal uses the old key. Only then remove the old key file and
   restart the sidecars again. If you remove the old key too early, a credential that carries the old
   key id stays unreadable. To recover, restore a backup of the old key file, add its path to
   `vault.key_files` again, and restart the sidecars. If no usable backup exists, replace the
   secret of the credential.

## Control frames

A control frame is a 4-byte big-endian length, then JSON. The maximum is 1 MiB (1 048 576 bytes).
