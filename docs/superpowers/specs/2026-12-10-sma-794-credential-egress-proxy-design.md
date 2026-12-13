# SMA-794: credential-injecting egress proxy — agents never hold real secrets (design)

Linear: SMA-794. Related: SMA-785 (ADR-0028, the agent host; decision (k) gives this issue the
question of how a run carries the access of its principal), SMA-786 (agent-host skeleton, done),
SMA-793 (tool-call permissions and risk tiers), SMA-852 (agent registry and the inbox principal),
SMA-792 (delivery settings: the owner path), SMA-413 (Helikon `ExecutionBackend`, done), SMA-756
(MCP gateway, backlog), SMA-912 (ADR-0029: `aws-lc-rs` is the one crypto provider; not merged on
2026-12-10), Helikon ADR-14 (tool sandboxing; "Helikon owns the egress policy").

Status: revision 3, approved at Gate 1 on 2026-12-10. Revision 1 was changed by the builder check
and the first adversarial challenge; revision 2 by the second challenge. §15 and §16 list the
changes. On 2026-12-12, N3 was corrected: SMA-911 already deploys the agent host in the chart.

## 1. Intent

A prompt injection can make an agent send anything it can read to any place it can reach. So a
run must never hold a real secret. A proxy outside the run holds the credential and adds it to
each outgoing request that the credential is bound to. A prompt-injected agent cannot read a
stored credential, and it cannot send a stored credential to a host that the credential is not
bound to.

The first version must work for **unmodified** `curl`, git and SDKs that run in the Bash sandbox
of an agent. That decides the mechanism: the proxy terminates TLS with a certificate authority
(CA) that is new for each run, and the sandbox can reach only that proxy.

## 2. Goals, non-goals, anti-goals

### Goals

- G1. A `CredentialVault` port and a Postgres adapter. Each credential is sealed (envelope
  encryption) together with its binding: org, principal, destination host patterns, injection
  rule, OAuth parameters, and optional private address ranges.
- G2. An egress-proxy **sidecar** process. It is the only process that holds the key that opens
  a seal. It terminates TLS with a CA for each run, matches each request to a credential, removes
  the credential headers that the agent sent, injects the real credential, and forwards the
  request over verified TLS.
- G3. OAuth2 refresh in the sidecar: a stored refresh token, and `client_credentials`. One refresh
  for each credential at a time. A rotated refresh token is stored in the same transaction.
- G4. A Bash tool in the agent host that runs in a Linux sandbox. The sandbox has its own user,
  mount, network, PID, IPC and UTS namespaces, and it can reach only the proxy of its run.
- G5. The sandbox userland is an operator-selected root filesystem. The default image has `sh`,
  coreutils, `curl`, git and CA certificates.
- G6. Egress to public hosts without a credential: the operator sets the upper limit, and each
  agent definition selects from it (§7.4).
- G7. A management API for credentials (gRPC, `agents/v1`). A principal manages its own
  credentials. An `agent_admin` of the org manages the credentials of the principals that
  `CheckPrincipalBind` lets it bind (itself, and the service accounts that it may issue keys
  for), and can **disable** any credential in the org (§6.6).
- G8. The "done when" test of the issue: an agent calls an authenticated HTTPS API with `curl` and
  git in the sandbox, and a test that dumps the whole environment of the sandbox, the whole
  transcript and the logs of both processes finds no secret (§11.3).

### Non-goals (follow-up issues)

- N1. A "connect your account" OAuth flow (authorize redirect, callback, PKCE, consent).
- N2. A remote sandbox backend for platforms without user namespaces (EKS and ECS on Fargate,
  GKE Autopilot). There the Bash tool is not available in this version.
- N3. The `egress-proxy` sidecar in the Helm chart, and a separate deployment of the API and
  the workers. SMA-911 already deploys the agent host in `charts/paigasus` (the `agentHost`
  block, off by default) and gives its image the release chain `agent-host`. The chart does not
  deploy the sidecar, and the sidecar image has no release chain. This issue documents the pod
  requirements in the runbook and tests the container settings with Docker (§11.4). The
  follow-up SMA-924 adds the sidecar to the agent-host pod, its release chain, the pod settings
  of §10.2 and a kind test of the whole pod. That test also brings IAM and a model stub into
  kind. The separate API deployment is not in SMA-924 unless its plan adds it.
- N4. MCP clients. Core has none (SMA-756). A future MCP client must use the sidecar (§10.4).
- N5. KMS and OpenBao adapters for the key-encryption key. The `Sealer`/`Unsealer` ports allow
  them.
- N6. The Bash tool on macOS (no mount or network namespaces; the Helikon Seatbelt backend does
  not restrict reads). The vault, the API and the sidecar work on macOS for development.
- N7. Java, certificate-pinning and mTLS clients. They fail closed.
- N8. Injection into query strings or request bodies. Headers only.
- N9. A method and path allow-list for each credential (to limit APIs that mint new tokens,
  §3). The seal format has a version field, so this can be added.
- N10. A re-seal job (needed to retire an old key-encryption key).
- N11. Persistent workspaces between the runs of a thread.
- N12. An org setting that turns off the owner path, and the removal of a principal's
  credentials when the principal leaves the org (it needs an IAM event). Until then, such
  credentials stay, but no run can act for that principal, because the run start calls
  `CheckAgentPrincipal`.

### Anti-goals (the design fails, even if it works, if one of these is true)

- A1. A stored credential, or a value from which it can be computed, is in the environment, the
  files, the process memory or the transcript of a run.
- A2. A stored credential reaches a host that its sealed binding does not allow: by a redirect, by
  domain fronting through any authority field, by DNS rebinding, or by a field that the caller
  supplies. (LiteLLM CVE-2026-84377 is an example: a request field named the credential and the
  target.)
- A3. A failure of a check, a probe or a lookup lets a request go out without the check.
- A4. The sandbox can reach the network, the control socket, another run's proxy, or a file of the
  worker by a path that is not the proxy of its run.
- A5. The worker process can read a **stored** credential, the key-encryption key, or the CA key
  of a run. (Exception: a credential that an admin sends through the management API passes
  through the API process in plaintext for the time of that request, §6.7.)

## 3. Threat model and residual risks

| Actor | Can do | Must not be able to do |
|---|---|---|
| A prompt-injected model | Choose tool calls and arguments; run any command in the sandbox | Read a stored credential; send it to a host that is not bound; reach the network around the proxy |
| Code in the sandbox | What a process in the sandbox can do | The same; also reach the database, IAM, the gateway, the control socket, another run's proxy, or a file of the worker (A4) |
| An attacker who escapes the sandbox into the worker | What the worker can do, including writes to the agent-host database and `Seal` calls | Read a stored credential, the key-encryption key, or a run CA key (A5) |
| An upstream API that echoes requests | Put the injected value into a response | — (the sidecar masks it, best effort, §8.8) |
| An operator with database access only | Read sealed rows | Open them |

**Residual risks (accepted and documented in the runbook):**

- R1. **Use without reading.** An attacker in the worker can write a `run` row and a lease for any
  inbox, register that run, and use the credentials of that inbox's principal towards their
  sealed hosts. Approach (B) has the same residual (§5.1).
- R2. **Forged and rolled-back rows.** Any holder of a `Seal` call (the worker) can seal new rows
  with secrets that it knows. A copy of an old sealed row with its old `generation` opens again,
  so a narrowed binding or a deleted credential can come back. `state` is a column, not sealed.
  Such rows stay after the attacker is gone. The incident procedure (§12.3) handles this.
- R3. **Tokens that APIs mint.** An API that creates a new secret from the injected one (a GitLab
  personal access token, a GitHub App installation token, a cloud STS call), or a redirect that
  carries a derived token (a GitHub tarball URL, an S3 presigned URL), gives the agent a new
  secret that it can publish through a bound host. Masking does not cover it. Mitigation in this
  version: least-privilege credentials (runbook). N9 is the follow-up.
- R4. **Reflection in compressed or transformed form.** Masking (§8.8) covers the exact value and
  three encodings in uncompressed responses only.
- R5. **Lost refresh-token rotation.** If the identity provider accepts a refresh, and the commit
  that stores the new refresh token then fails, the credential needs a new token
  (`needs_reauthorization`).
- R6. **Resource exhaustion.** The sandbox runs with the outer uid of the worker, so a process
  limit for each run is not possible without a cgroup. A fork bomb can use the pids limit of the
  pod and stop the other runs of that pod until the run timeout kills its PID namespace. A full
  `workspace_dir` `emptyDir` makes Kubernetes evict the whole pod. The `/tmp` tmpfs of each
  sandbox has a fixed size (§9.1), and the relay has a connection cap (§9.1 item 4).
- R7. **Plaintext at creation** (A5 exception, §6.7).
- R8. **Egress domains are an exfiltration path.** An agent can send run data, and tokens of R3,
  to any host in its egress domains that accepts writes with a token that the agent supplies (for
  example a public paste service or a shared object store front end). Interception with the
  authority check (§7.4) stops domain fronting, but not a write to an allowed host. Operators keep
  the egress lists small.

## 4. Prior art (summary of the research for this issue)

- **Proxy on the sandbox host with TLS interception and a CA for each sandbox:** Vercel Sandbox,
  Modal, E2B, Cloudflare Sandbox, Anthropic `sandbox-runtime`. This is the only established way
  for unmodified tools.
- **Sealed secret that carries its own host binding:** Fly.io `tokenizer` (`allowed_hosts`,
  `allowed_host_pattern`). This design uses the same idea (§6.4).
- **Placeholder in the sandbox for tools that need a token to start:** Docker Sandboxes,
  `sandbox-runtime`, Claude Code on the web (`gh`).
- **Recurring defects:** a binding that checks the service but not the destination (Docker, fixed
  in 0.55.0); domain fronting (Vercel documents it; Modal checks SNI against `Host`); literal IPs
  and DNS rebinding; fail-open lookups (E2B); reflection by echo APIs (Docker masks, best effort).
- **Central LLM gateways (LiteLLM):** inject only for fixed targets; no forward proxy and no TLS
  interception; one static key for all stored secrets.
- **Token vaults (Composio, Pipedream, Nango, WorkOS Pipes):** only the proxy mode keeps the token
  away from agent code. Refresh-token rotation needs one refresh at a time for each credential.
- **User namespaces on managed platforms:** the default container seccomp profile allows
  `unshare` and namespace flags only with `CAP_SYS_ADMIN`. It works with configuration on k3s,
  EKS and ECS on EC2, AKS and GKE Standard. It does not work on Fargate or GKE Autopilot.
  Bottlerocket sets `user.max_user_namespaces=0`. Ubuntu 23.10 and later restrict unprivileged
  user namespaces through AppArmor. A new `/proc` mount fails in a normal container
  (`mount_too_revealing`). Many cells of that research are not verified, so the design probes the
  real sequence at startup (§9.6) and tests the container settings with Docker (§11.4).

## 5. Approaches

### 5.1 Where the proxy runs

| Approach | Trade-off | Decision |
|---|---|---|
| (A) In the worker process | Simplest; a sandbox escape exposes every stored credential on the worker | Rejected (A5) |
| **(A′) A sidecar process in the agent-host pod, with its own uid** | The worker never holds the key; the proxy is next to the sandbox; one more container | **Chosen by Sven** |
| (B) In the gateway, with a forwarder in the agent host | Policy in one place; but no Postgres in the gateway, one more hop, and the forwarder asserts the run identity (R1 again) | Rejected; the injection core is a library (§10.1), so (B) stays possible |
| (C) A separate egress-proxy service | Like (B), with its own deployment | Rejected |

### 5.2 How the proxy reads headers inside HTTPS

| Approach | Decision |
|---|---|
| **TLS interception with a CA for each run** | **Chosen** (unmodified tools are a requirement) |
| Plain HTTP from the client to the proxy | Rejected: only callers that we control |
| Base-URL rewrite (`http://proxy/<connection>/…`) | Rejected as the only mechanism |

### 5.3 How the sandbox is forced through the proxy (Linux)

| Approach | Decision |
|---|---|
| **(i) New namespaces for each command; only loopback exists; the worker relays a listener in that namespace to the proxy** | **Chosen by Sven** |
| (ii) A dedicated uid and iptables owner rules | Rejected: needs `CAP_SETUID` in the worker and iptables on the node |
| (iii) Landlock TCP rules only | Rejected: Landlock restricts ports, not addresses |

### 5.4 The sandbox userland

**(c) An operator-selected root filesystem, with a minimal default (a). Chosen by Sven.**

### 5.5 How credentials get into the vault

**Stored through the API (static secrets, refresh tokens, client credentials). Chosen by Sven.**
A connect flow is N1.

### 5.6 Sealing

| Approach | Trade-off | Decision |
|---|---|---|
| HPKE with a public key in the agent host and the private key in the sidecar | The worker can still seal (base mode has no sender authentication), so the protection against the worker is the same as below. After SMA-912, `aws-lc-rs` has X25519, so no `x25519-dalek` is needed (the builder would verify the HPKE support at the locked version). Benefit: no `Seal` call, so PR 1 needs no sidecar, and a future separate API deployment needs no route to a sidecar. Cost: a second key type (a key pair), and HPKE code that this repo does not have yet | Rejected |
| **A symmetric key-encryption key (KEK) only in the sidecar; the agent host calls `Seal` on the control socket** | One key type; the same pattern as the existing outbox `SecretBox`; the control socket exists anyway for `RegisterRun`. Cost: PR 1 needs a minimal sidecar, and a future separate API deployment needs a route to a sidecar | **Chosen (my call)** |

### 5.7 Egress to hosts without a credential

**Both: an operator allow-list in the sidecar is the upper limit; each agent definition selects a
subset. Chosen by Sven.**

### 5.8 Who manages credentials

**Both: `agent_admin` for any principal in the org, and each principal for its own credentials.
Chosen by Sven.**

## 6. The vault

### 6.1 Domain model (`paigasus-egress-core`, a new library crate)

A `Credential` has:

- `id` (UUID v7); `org` (UUID); `principal` (UUID — the same value as `inbox.principal_id`, which
  is a `uuid` column, `m0001_create_inbox.rs:20`; the domain type is `PrincipalId`, the PRN
  `prn:pgs:iam:::principal/<uuid>`, which has no org); `name` (unique for each (org, principal);
  `^[a-z0-9][a-z0-9-]{0,62}$`, because it goes into the tool description).
- Limits: at most `vault.max_credentials_per_principal` (default 32) credentials for each
  principal, and at most 16 host patterns for each credential.
- `generation` (an integer, +1 on every seal).
- `kind`:
  - `StaticHeader { header, format: Bearer | Raw }`. `Bearer` writes `Authorization: Bearer <s>`.
    `Raw` writes `<header>: <s>`. `header` must be an RFC 9110 token, and it must not be `Host`,
    `Content-Length`, `Transfer-Encoding`, `Connection`, `Keep-Alive`, `TE`, `Trailer`,
    `Upgrade`, `Expect`, `Forwarded`, a `Proxy-*` or `X-Forwarded-*` name, or a pseudo-header.
    The API checks at create time that the injected value is a valid `HeaderValue`.
  - `Basic { username }`. Writes `Authorization: Basic base64(username:secret)`. This covers git
    over HTTPS with a token as the password.
  - `OAuthRefresh { token_url, client_id, scopes, client_auth }`. Secret: the refresh token and,
    optionally, the client secret.
  - `OAuthClientCredentials { token_url, client_id, scopes, audience?, client_auth }`. Secret: the
    client secret.
  - `client_auth` is `client_secret_basic` (the default) or `client_secret_post`. A token response
    without `expires_in` gets a lifetime of 300 s.
- The injected value has at least 16 bytes (a shorter value would match inside unrelated response
  bytes and make masking damage them, §8.8).
- `hosts`: a non-empty list of `HostPattern`, each with a port. The port must be in the
  operator's `egress.allowed_ports` (default only 443). A pattern is an exact
  DNS name or, only when `allow_wildcard` is true, a single-label wildcard (`*.example.com`
  matches `a.example.com`, not `a.b.example.com` and not `example.com`). Validation:
  - Lower-case, no trailing dot, valid DNS labels, never an IP literal.
  - A wildcard base must not be a public suffix in **either** section of the Public Suffix List
    (ICANN and PRIVATE: so `*.blob.core.windows.net`, `*.herokuapp.com`, `*.github.io` and
    `*.cloudfront.net` are refused). A wildcard is also refused when the PSL has **any** rule below
    its base (so `*.amazonaws.com` is refused, because `s3.amazonaws.com` is a PSL entry). The API
    documentation says that every name under a wildcard base must belong to the issuer of the
    credential.
  - The hosts of one credential must not overlap the hosts of another credential of the same
    principal **in any state** (two patterns overlap when one host and port can match both). The
    API refuses an overlap at write time, under a `pg_advisory_xact_lock` on (org, principal), so
    two concurrent writes cannot both pass.
- `allow_private_cidrs`: an optional list of CIDR ranges. Empty by default. It lets this
  credential's hosts and its `token_url` resolve to a private address in these ranges (for a
  private API or an in-cluster identity provider). **Only the admin path can set it** (§6.6). Each
  range must be inside the operator's `egress.allow_private_cidrs` (default empty, so no
  credential can use a private address until the operator allows a range). It never covers the
  fixed metadata list or the operator deny list (§8.3).
- `upstream_ca_pem`: an optional CA certificate that the sidecar trusts, **in addition to** the
  platform roots, only for this credential's hosts and `token_url` (ADD semantics, per
  `rs/CLAUDE.md`). This replaces a global extra CA setting.
- `placeholder_env`: an optional env var name. The sandbox then gets
  `<NAME>=paigasus-egress-placeholder`. Validation: `^[A-Z_][A-Z0-9_]{0,63}$`; unique for each
  principal; not `PATH`, `HOME`, `ENV`, `BASH_ENV`, `NO_PROXY`, and not matching `*_PROXY`,
  `SSL_*`, `*_CA_*`, `LD_*`, `GIT_*`, `NODE_*`, `PYTHON*`, `CURL_*`, `REQUESTS_*`.
- `state`: `active`, `disabled`, `needs_reauthorization` (a refresh got `invalid_grant`),
  `unreadable` (the seal failed authentication under a known key). Only `ReplaceCredentialSecret`
  moves `needs_reauthorization` or `unreadable` back to `active`. `ReplaceCredentialSecret` on a
  `disabled` credential keeps it `disabled`.
- Audit fields: `created_at`, `created_by`, `updated_at`, `updated_by`.

### 6.2 What the agent knows

The Bash tool's description lists the names and host patterns of the active credentials of the
inbox principal, the placeholder env vars, and the egress domains of the agent. It never holds a
secret. (Helikon's `BashTool` has a fixed description, `bash.rs:60-67`; core wraps it in a tool
that delegates to it and has its own description.)

### 6.3 Seal format

- The KEK is a 32-byte AES-256-GCM key. The sidecar loads `vault.key_files` (a list) and
  `vault.primary_key_id`. Each key's id is the first 8 bytes of SHA-256 over the key, in hex. The
  file format is 32 raw bytes, the same as `outbox.secret_key_file`; the runbook gives the
  command that makes one (`head -c 32 /dev/urandom`).
- **Seal:** make a random 32-byte data key (DEK). Encrypt the plaintext with the DEK (AES-256-GCM,
  random nonce, AAD below). Encrypt the DEK with the primary KEK (AES-256-GCM, random nonce, the
  same AAD). Store `version ‖ key_id ‖ wrapped DEK ‖ nonces ‖ ciphertext`.
- **AAD:** a canonical length-prefixed encoding of a domain label and the row identity:
  - credential: (`"paigasus.egress.credential.v1"`, id, org, principal, generation);
  - access token: (`"paigasus.egress.access_token.v1"`, credential id, credential generation,
    `expires_at`).
  A blob copied to another row, another principal or another generation does not open.
- **Plaintext of a credential seal:** a versioned structure with the secret material **and the
  whole binding**: the kind with all its fields, `hosts` with `allow_wildcard`,
  `allow_private_cidrs`, `upstream_ca_pem`, and `placeholder_env`.
- The crypto provider is the one that ADR-0029 chooses: `aws-lc-rs` (SMA-912). If SMA-912 is not
  merged when PR 1 starts, the builder uses `ring` behind the same `Aead` wrapper and changes it
  with SMA-912. No code installs a process-wide rustls provider.
- The `Seal` and `Open` code is in `paigasus-egress-core` behind the `Sealer` and `Unsealer`
  ports. Only the sidecar builds an implementation with a key.

### 6.4 Why the binding is inside the seal

The worker must write to the agent-host database, so an attacker in the worker can change any
row. If the sidecar trusted a `hosts` column, the attacker could add `attacker.example` to a
credential and receive its secret. The sidecar uses **only** the binding that it finds in the
opened seal. A new seal needs the plaintext secret, which the worker never has. So one database
role is enough, and the design uses one. The remaining exposures are R1 and R2.

### 6.5 Storage

The agent-host migrator gets `m0012_create_credential.rs` (raw DDL, as `m0009_create_outbox.rs`):

- `credential`: `id uuid PK`, `org_id uuid`, `principal_id uuid`, `name text`, `kind text`,
  `generation bigint`, display columns (`hosts text[]`, `allow_wildcard bool`, `token_url text`,
  `scopes text[]`, `placeholder_env text`, `allow_private_cidrs cidr[]`), `state text`,
  `sealed bytea NOT NULL`, `key_id text NOT NULL`, the audit columns,
  `UNIQUE (org_id, principal_id, name)`, an index on `(org_id, principal_id)`.
  The display columns are never read into a seal and never used by the sidecar.
- `credential_token`: `credential_id uuid PK FK ON DELETE CASCADE`, `generation bigint`,
  `sealed bytea`, `key_id text`, `expires_at timestamptz`, `refreshed_at timestamptz`,
  `last_error text NULL` (a fixed error code, never a response body).
- An `agent` column `egress_domains text[] NOT NULL DEFAULT '{}'` (§7.4), in the same migration.

The vault is write-only to callers: no API returns a secret, a sealed blob or a token.

### 6.6 The management API

A new `CredentialService` in `contracts/proto/paigasus/agents/v1/agents.proto`, on the agent-host
gRPC server. It is served only when `[egress].control_socket` is set. No HTTP JSON twin in this
version (my call: it removes a second place where a secret can be echoed).

- `CreateCredential(org, principal, name, kind, binding, secret)`.
- `GetCredential(id)`, `ListCredentials(org, principal?)`: metadata only.
- `UpdateCredential(id, name?, state?)`: only `active` ↔ `disabled`.
- `ReplaceCredentialSecret(id, kind, binding, secret)`: the **full** kind and binding are
  required. The handler never reads a display column into a seal. In the same transaction it
  increments `generation` and deletes the `credential_token` row.
- `DeleteCredential(id)`.

For each RPC that seals, the handler validates (§6.1), then calls `Seal` on the control socket
with (id, org, principal, new generation, plaintext), then writes the row.

**Authorization** (`application/auth.rs`):

- New IAM actions `ManageCredentials` and `ReadCredentials` in `paigasus-iam-core/src/authz/`
  (`action.rs`, the Cedar `SCHEMA_SRC` in `schema.rs`, `roles.rs`). `agent_admin` gets both.
  `org_admin` gets `ReadCredentials`. `STARTER_POLICY_REVISION` goes from 11 to 12.
- **Admin path:** `authorize_org` with the action on the org. For `Create`,
  `ReplaceCredentialSecret`, `Delete`, and `UpdateCredential` to `active`, also `check_bind`
  (`CheckPrincipalBind`) for the target principal. That call refuses every user other than the
  caller (`paigasus-iam/src/application/agent_principals.rs:32-37,130-152`), so an admin cannot
  plant a credential on another user. `UpdateCredential` to `disabled` needs only
  `ManageCredentials`, so an admin can stop any credential in the org. Only the admin path can set
  `allow_private_cidrs`.
- **Owner path:** the full rule of the SMA-792 delivery settings
  (`application/delivery/mod.rs:263`): the caller's principal equals the target principal, the
  caller may act in the org (`may_act_in_org`), and the principal has an inbox in the org. A
  Root-scoped key does not use this path. The owner may use every RPC for its own credentials,
  except that it cannot set `allow_private_cidrs`.
- **Transport:** the gRPC server of the agent host has no TLS (`main.rs:234-238`). The runbook
  requires TLS at a mesh or an ingress before `CredentialService` is exposed outside the pod.
- Errors never contain a request value. Validation errors name the field only.
- The secret material is in its own proto message `CredentialSecret`. Its generated `Debug` is
  turned off (`skip_debug` in the prost options) and a manual `Debug` prints `[REDACTED]`. A test
  checks the `Debug` output of every request type that holds it (§11.1).

### 6.7 Plaintext at creation

A credential sent to `CreateCredential` or `ReplaceCredentialSecret` is in the agent-host process
in plaintext until the `Seal` call returns. An attacker in the worker of the same process can see
it (R7). A separate API deployment removes this (N3). During an incident, rotate credentials only
after §12.3 step 1.

## 7. Run registration and egress policy

### 7.1 The control socket

The sidecar listens on a control Unix socket in a directory that the pod shares between the
containers (an `emptyDir`). The socket mode allows the group of the worker. The sandbox never sees
this directory (§9.2). The sidecar also checks the peer with `SO_PEERCRED`: only `worker_uid`
may connect. The protocol is length-prefixed JSON with a maximum frame size of 1 MiB (my call: a
local protocol does not need a new proto package). Messages: `Seal`, `RegisterRun`,
`UnregisterRun`. Each has a request id and a typed error. At startup the sidecar waits until the
agent-host migrations are applied, and deletes every old socket in `runs_dir`.

### 7.2 `RegisterRun`

- Request: `run_id`, `inbox_id`, `lease_token`, `deadline` (run start + the run timeout of the
  agent host, from `run.timeout_secs`). The sidecar clamps `deadline` to `run.started_at` +
  3600 s (the maximum run timeout, `config.rs:690`).
- The sidecar checks in the database, in one query: the `run` row is `running`, its lease token
  equals `lease_token`, that token equals `inbox_lease.token`, the lease is live
  (`expires_at > clock_timestamp()`), and the lease `holder` starts with `<HOSTNAME>/`. The holder
  format is `{HOSTNAME}/{pid}/{index}` (`application/worker/pool.rs:37-40`). In a pod, both
  containers have the pod name as `HOSTNAME`. The runbook requires `setHostnameAsFQDN: false`.
  The sidecar refuses to start when `HOSTNAME` is empty (`pool.rs:38` falls back to
  `unknown-host`).
  `lease_token` is a fencing counter, not an authenticator: only access to the control socket
  protects registration.
- It reads the org, the principal and the agent from the `inbox` row (the `run` table has no
  agent column), and the agent's `egress_domains` from the `agent` row. Never from the request.
- It loads the credentials of the principal with state `active` and opens each seal. A
  credential is left out of the run (fail closed for that credential only), and a metric counts
  it, when:
  - its `key_id` is not in this sidecar's key list (for example during a rolling key rotation):
    **no state write**;
  - the seal fails authentication under a known key: the sidecar writes `state = unreadable` with
    `WHERE id = $1 AND generation = $seen`, so it cannot overwrite a row that the API replaced in
    the meantime. The same guard applies to every `needs_reauthorization` write.
  The sidecar also keeps the **hosts of every credential of the principal in any state**, for the
  rule in §8.2 step 3.
- It makes a **run CA**: ECDSA P-256 with `rcgen` (the `aws_lc_rs` feature; with `ring` only until
  SMA-912 merges). Name constraints: the permitted DNS subtrees are the hosts of the run's
  credentials **and** the run's egress domains (§7.4), because both are intercepted (for a run
  with neither: only `invalid`, RFC 6761). Excluded subtrees: all IPv4 and IPv6 addresses.
  `pathLenConstraint` is 0. Validity: from now to `deadline` + 5 minutes. The CA key stays in
  the sidecar's memory.
- It makes a **proxy socket for the run** (`<runs_dir>/<run_id>.sock`). The answer holds the
  socket path and the CA certificate (PEM). The socket is the only authenticator of the run: only
  the relay of that run connects to it (§9.1 item 4), and the sandbox cannot see `runs_dir`.
  (Revision 2 had a run token in the proxy URL. It protected against nothing that the socket
  does not, and it broke recovery after a sidecar restart, so it is removed.)
- `RegisterRun` is idempotent for each `run_id`: a second call returns the same socket and CA,
  after the same checks. After a sidecar restart the CA is new; §9.3 handles that.
- Limits: at most `egress.max_runs` (default 256) registered runs. Above it, the answer is a
  `capacity` error, and the worker fails the run as a host fault (ADR-0028, SMA-851 amendment), so
  the attempt is not counted.

### 7.3 Every 30 seconds

For each registered run, the sidecar evaluates the full predicate of §7.2 again. It reloads the
credentials whose `generation` or `state` changed. A credential that becomes disabled or
deleted, or whose new binding has other hosts, stops being used at once. A credential that is
created or turned on during the run, and a change of the agent's `egress_domains`, apply only
from the next run, because the run CA's name constraints are fixed at registration. If the
predicate fails, it removes the run (the
socket, the CA, the bindings). If the database cannot be reached for two checks in a row, it
removes the bindings of all runs; their requests get `503` until a check succeeds. `UnregisterRun`
removes a run at once.

### 7.4 Egress to hosts without a credential

- The sidecar config `egress.allow_domains` is the operator's upper limit. Each entry is an exact
  name or a single-label wildcard (the same rules as §6.1, including the PSL check). The port is
  always 443.
- Each agent definition has `egress_domains`: a new field in `CreateAgent` and `UpdateAgent`, as
  a wrapper message with presence semantics (absent keeps the stored value), the same as
  `context`, because `UpdateAgentRequest` otherwise replaces fields in full
  (`agents.proto:197-207`). The REST `UpdateBody` (`adapters/http/agents/dto.rs:44-57`) gets the
  same optional field. The API refuses an entry that is not covered by the operator list of the
  agent host (`[egress].allow_domains`, which the operator keeps the same as the sidecar's).
- At registration, the sidecar intersects the agent's list with its own list. Only the
  intersection is allowed. So a changed `agent` row can widen the run only up to the operator's
  limit.
- A host in the intersection is **intercepted without injection**: the sidecar terminates TLS
  with the run CA, and applies the SNI and authority checks, the method rules and the address
  checks of §8.3 and §8.4. It removes no header and injects nothing. (Revision 2 used an opaque
  tunnel with a ClientHello SNI check. That check misses ECH, fronting through `Host` on a shared
  front end, h2 connection reuse for other certificate names, and a second ClientHello, so it is
  replaced. The cost: a certificate-pinning client cannot reach an egress domain, N7.) The log
  line gives the path, which also improves the audit record. R8 remains.

## 8. The proxy for each run

### 8.1 Accepting a connection

The sandbox reaches the run socket through the relay of §9.1 item 4, as an HTTP proxy. The outer
proxy protocol is HTTP/1.1 only (an h2 `CONNECT` stream would go around the connection cap). The
sidecar accepts only `CONNECT host:port`. Limits for each run: `egress.max_connections_per_run`
(default 64), at most 256 leaf certificates in the cache of a run (a wildcard credential would
otherwise let the sandbox mint one for each `<n>.example.com`), and the h2 limits of §8.9 inside
the tunnel.

### 8.2 Matching

1. Refuse a host that is an IP literal or not a valid DNS name (`400`).
2. Find the credentials of the run whose host pattern matches the host and port. Overlaps are
   refused at write time (§6.1); if two still match (for example after R2), answer `403` and
   record `ambiguous_binding`.
3. **One match with a usable credential:** intercept with injection (§8.4). **A match with a
   credential that is not usable** (disabled, unreadable, `needs_reauthorization`, or in
   back-off): `403` or `502`, and **never** the egress-domain path, so the agent cannot send its
   own `Authorization` to a credential's host. **No match:** if the host is in the run's egress
   domains, intercept without injection (§7.4). Otherwise `403`, record `denied_host`. The
   sidecar resolves nothing before a match, so a denied host also causes no DNS query.

### 8.3 Address checks

The sidecar resolves the **absolute** name (`host.`), so the search domains of the pod do not
apply. It connects only to an address that passed the check, so DNS rebinding cannot change the
address after the check.

**The rule is an allow rule:** an address is allowed only when it is globally routable unicast
according to the IANA IPv4 and IPv6 special-purpose address registries (the builder encodes the
registries in `paigasus-egress-core`, with a reference and a test for each entry). IPv4-mapped
(`::ffff:0:0/96`, `::ffff:0:0:0/96`), IPv4-compatible (`::/96`), NAT64 (`64:ff9b::/96`,
`64:ff9b:1::/48`), 6to4 (`2002::/16`) and Teredo (`2001::/32`) addresses are refused, not
unwrapped. Then:

- The **fixed metadata list** is always refused, and no setting can open it:
  `169.254.0.0/16`, `100.100.100.200/32` (Alibaba), `168.63.129.16/32` (Azure),
  `fd00:ec2::254/128` (AWS), `192.0.0.192/32` (Oracle).
- The operator's `egress.deny_cidrs` is always refused (for pod or service ranges in global
  address space).
- A credential's sealed `allow_private_cidrs` permits non-global addresses in those ranges for
  that credential's hosts and `token_url` only. The sidecar intersects them with its own
  `egress.allow_private_cidrs` at registration, the same as §7.4, so a changed row cannot widen
  them. Loopback is never permitted. Egress domains (§7.4) never get a non-global address.

Tests do not use a config switch for this. The resolver and the address policy are ports that a
test injects (§11.2). (Helikon's `ip_blocked` misses several of these ranges,
`net/policy.rs:110-147`; the sidecar has its own list in `paigasus-egress-core`.)

### 8.4 Interception

1. Answer `200` to the `CONNECT`. Terminate TLS with a leaf certificate for the host, signed by the
   run CA (cached for the run). Offer ALPN `h2` and `http/1.1`. A ClientHello without SNI, or with
   an SNI other than the `CONNECT` host, closes the connection (`denied_fronting`).
2. For each HTTP request inside the tunnel:
   - **Authority:** every authority source that is present — the SNI, an absolute-form request
     target, every `Host` header, `:authority` — must equal the `CONNECT` host and port after
     normalization (lower case, no trailing dot, default port). More than one `Host`, or any
     mismatch, gets `421` and `denied_fronting`. The sidecar then **removes** the client's `Host`
     and builds the upstream URI and authority **only** from the `CONNECT` target.
   - **Methods:** `TRACE`, `TRACK` and `CONNECT` get `405`. An h2 extended `CONNECT` (RFC 8441)
     gets `405`. An HTTP/1.1 `Upgrade: websocket` is allowed (§8.6); every other `Upgrade` gets
     `405`.
   - **Remove** the agent's credential headers, case-insensitively and every copy:
     `Authorization`, `Proxy-Authorization`, `X-Api-Key`, `Api-Key`, `X-Auth-Token`,
     `Private-Token`, `X-Goog-Api-Key`, `X-Amz-Security-Token`, the injected header, and every
     name in `egress.strip_headers`. Remove the hop-by-hop headers and the headers that
     `Connection` names.
   - **Inject** the credential. It overwrites; it never merges. The `HeaderValue` is marked
     sensitive (HPACK never-indexed; redacted `Debug`). For an OAuth kind, get the access token
     first (§8.7).
   - Set `Accept-Encoding: identity` upstream (for masking, §8.8; my call).
3. Forward over TLS to the `CONNECT` host. The upstream SNI and the certificate name to verify are
   the `CONNECT` host. Verification uses the platform verifier, as the other upstream clients of
   this repo do, plus the credential's `upstream_ca_pem` if it has one. The upstream client has
   `.no_proxy()` and follows no redirects. A `3xx` goes back to the client, and its next `CONNECT`
   goes through §8.2 again.
4. Upstream connections are pooled only for one (run, credential, authority). For an egress
   domain, the pool key is (run, authority).

### 8.5 Fail closed

Every failure in §7 and §8 ends the request or the tunnel with an error status. No path sends a
request without its checks. A refresh failure gives `502` with a fixed body, and the upstream is
not called.

### 8.6 WebSockets

The handshake gets the credential. The frames after it are not masked (a documented limit, R4).

### 8.7 OAuth refresh

- The sidecar keeps the access token in memory and in `credential_token`. It uses a token that is
  valid for at least 60 more seconds; otherwise it refreshes.
- **Single flight:** one refresh at a time for each credential in the process; other requests wait
  for its result.
- **Transaction:** `SELECT … FROM credential WHERE id = $1 FOR UPDATE`, then read
  `credential_token`. If its `generation` equals the credential's and the token is valid, use it.
  Otherwise **open `credential.sealed` again inside the transaction** and use only that refresh
  token and that binding, never a copy from registration. Call the token endpoint. Then compute
  the **final** generation first: G+1 if the response has a new refresh token, otherwise G. Seal
  the new refresh token (if any) with the binding that was just opened, and the new access token,
  **both with the final generation**, write both rows, and commit. So a second sidecar sees a
  token row whose generation matches and makes no token-endpoint call.
- The token endpoint client: **one client for each credential** (so a connection made under one
  credential's `upstream_ca_pem` or private range is never reused for another); the `token_url`
  from the opened seal; `https` only; the address checks of §8.3 with the credential's
  `allow_private_cidrs` and `upstream_ca_pem`; `.no_proxy()`; no redirects; a total timeout of
  10 s. The HTTP call runs between statements while the row lock is held, so the transaction sets
  `idle_in_transaction_session_timeout` to 15 s (a `statement_timeout` would not cover it).
- Client authentication follows the sealed `client_auth` (§6.1).
- `invalid_grant` sets `needs_reauthorization`. Other errors set `last_error` (a fixed code) and
  start a back-off of 30 s for that credential, during which requests get `502`.
- After an upstream `401` on a request that used a cached token, the sidecar starts a refresh only
  if the token is older than 60 s or the response has `error="invalid_token"`, and only outside
  the back-off. It does not replay the request. The next request uses the new token.

### 8.8 Response masking (best effort)

The sidecar replaces each occurrence of the injected value in response headers and the response
body with the same number of `*` characters, so `Content-Length` and ranges stay valid. It also
masks the base64, base64url and percent encodings, and for `Basic` the encoded
`username:secret`. The match works across chunk boundaries. A response whose `Content-Encoding`
is not `identity` is passed without masking, and the log line records it (R4).

### 8.9 Sidecar hardening

- It refuses to start when its uid is 0 or equals `egress.worker_uid` (the worker's uid, 65532).
  The image sets `USER 65533`, not the `rs/Dockerfile` default `65532`.
- `PR_SET_DUMPABLE 0` and `RLIMIT_CORE 0` at startup.
- These hardening items, and the `SO_PEERCRED` check of §7.1, are in PR 1, because PR 1's sidecar
  already holds the KEK (§12.2).
- Keys, opened seals, tokens and CA keys are in types that zero their memory on drop
  (`secrecy`/`zeroize`, already in the workspace through the gateway).
- h2 server limits: at most 100 concurrent streams, a header list of at most 64 KiB, and hyper's
  limits for reset floods and CONTINUATION frames, all set explicitly.
- Each client (upstream and token) is built with `.no_proxy()`.
- No log line, error or metric holds a header value, a query string, a body, a token, or a run
  token.

### 8.10 Logs, metrics, alerts

- One log line for each `CONNECT` and each intercepted request: run id, credential id (if any),
  host (at most 253 characters), method, path without the query, status, outcome. Denied lines
  are rate-limited to 10 per second for each run, and a counter records the lines that were
  dropped. This log is the audit record in this version.
- Metrics (prefix `agent_host_egress_`, so the drift regex of `names.rs` needs no change):
  - `agent_host_egress_requests_total{outcome}`: `injected`, `passed` (an egress domain, no injection), `denied_host`,
    `denied_ip`, `denied_fronting`, `denied_method`, `ambiguous_binding`, `credential_unusable`,
    `upstream_error`, `refresh_failed`.
  - `agent_host_egress_credentials_skipped_total{reason}` (`unknown_key`, `auth_failed`).
  - `agent_host_egress_refreshes_total{outcome}`.
  - `agent_host_egress_runs_registered` (gauge).
  - `agent_host_egress_registration_failures_total{reason}`.
  - `agent_host_egress_credentials{state}` (gauge, sampled every 60 s).
  - `agent_host_sandbox_available` (gauge, set by the worker).
  No label holds an org, a principal, a host or a credential id.
- Alert rules in `ops/observability/prometheus/rules/agent-host.rules.yml`, with tests: the
  sandbox is configured but not available; registration failures; refresh failures; credentials
  in `needs_reauthorization` or `unreadable`.

## 9. The sandbox

### 9.1 Helikon changes (a separate issue and release in the Helikon repo)

Today the Linux `OsSandboxBackend` uses Landlock and a short seccomp deny-list, with an
all-or-nothing network (`exec/os_sandbox.rs:170-183`), and `ExecRequest` has only `command`. The
Helikon issue adds a namespace mode to `OsSandboxBackend`, with its own short design in that repo.
Required behaviour:

1. **Namespaces:** new user, mount, network, PID, IPC and UTS namespaces for each command. Inside
   the user namespace the sandbox runs as uid and gid 1000, mapped to the outer uid and gid of
   the worker; `setgroups` is denied.
2. **Mounts:** first make every mount `MS_REC|MS_PRIVATE`. Bind the given root filesystem
   directory read-only as the new root, the run workspace read-write at `/workspace`, the CA
   bundle read-only (§9.2), a `tmpfs` at `/tmp` with a fixed `size=` (`[sandbox].tmp_size_bytes`,
   default 256 MiB), and a minimal `/dev` (`null`, `zero`, `random`,
   `urandom`, `tty`). Then `pivot_root` and `umount2(old_root, MNT_DETACH)`. Nothing from the
   outer filesystem is bound, so the control socket, the run sockets and the files of the worker
   do not exist in the sandbox.
3. **`/proc`:** mount a new `proc` for the new PID namespace. If the kernel refuses it (a normal
   container, `mount_too_revealing`), continue without `/proc`. **Never bind the container's
   `/proc`.**
4. **Network:** only `lo` exists and is up. The init process makes a TCP listener on
   `127.0.0.1:<port>` inside the network namespace (no `SO_REUSEPORT`) and sends the listener's
   file descriptor to the worker over a socket pair (`SCM_RIGHTS`). The worker (Helikon code in
   the worker process) accepts on it and relays each connection. No forwarding process stays
   inside the sandbox. Rules for the relay:
   - The backend gets a **connector from the host** (an async function that returns a connected
     `UnixStream`), not a socket path. So core can register the run again after a sidecar
     restart, and Helikon needs no knowledge of `RegisterRun`.
   - It accepts exactly one file descriptor, refuses a truncated control message
     (`MSG_CTRUNC`), checks `SO_ACCEPTCONN`, `AF_INET` and `SOCK_STREAM` on it, and closes the
     socket pair after it arrives.
   - At most `egress.max_connections_per_run` relayed connections at once; at the cap it does not
     accept. An idle connection closes after 60 s.
   - It closes the listener when the command ends (the listener keeps the network namespace
     alive).
5. **Init:** the init starts with an empty environment. It is PID 1 of the new PID namespace. It
   calls `PR_SET_DUMPABLE 0`, does the
   steps above, closes every file descriptor above 2 (`close_range(3, ~0)`), drops every
   capability (permitted, effective, inheritable, bounding and ambient sets), sets
   `no_new_privs`, applies Landlock (read-only `/`, read-write `/workspace` and `/tmp`; and, with
   Landlock ABI 4 or later, TCP connect only to the listener's port), applies the seccomp filter,
   then starts the command and reaps children. When the command ends or times out, the PID
   namespace ends and the kernel kills every process in it. Because a multi-threaded process
   must not do this work between `fork` and `exec`, the init is the host binary executed again
   with a reserved argument (`__helikon-sandbox-init`), and Helikon provides the function that the
   host binary calls for it. (The Helikon builder may choose another way with the same result.)
6. **Seccomp in the namespace mode is an allow-list** (the moby default list without the
   namespace and mount calls). At least: `clone` with any `CLONE_NEW*` flag is denied; `clone3`
   returns `ENOSYS`; `unshare`, `setns`, `mount`, `umount2`, `pivot_root`, `chroot`, the new mount
   API (`open_tree`, `move_mount`, `fsopen`, `fsconfig`, `fsmount`, `fspick`, `mount_setattr`),
   `io_uring_setup`, `io_uring_enter`, `io_uring_register`, `process_vm_readv`,
   `process_vm_writev`, `pidfd_getfd`, `userfaultfd`, `keyctl`, `add_key`, `request_key`, `bpf`,
   `perf_event_open`, `ptrace`, `kexec_*` are denied; `socket` allows only `AF_UNIX`, `AF_INET`
   and `AF_INET6`; every syscall number at or above `0x40000000` (x32) kills the process; and any
   `arch` value other than the native architecture kills the process (the moby list allows the
   i386 and x32 sub-architectures, so `int 0x80` would otherwise go around the filter).
7. **Environment:** fixed env vars for each backend (a new builder method). The agent host builds
   one backend for each run.
8. **Probe:** a function that runs the real init sequence, and checks from inside **in the final
   restricted state** (after Landlock and seccomp): only `lo` exists; a connect to a public
   address on the listener's port gets `ENETUNREACH`; with Landlock ABI 4 or later, a connect on
   another port gets `EACCES`; a path from the outer filesystem does not resolve; a write to `/`
   fails; `clone(CLONE_NEWUSER)` and `unshare` get `EPERM`; `clone3` gets `ENOSYS`; and one relay
   round trip through the listener works. It returns the first step that failed. It reports
   whether `/proc` is available.
9. `guarantees().network` is `Isolation::Proxied`.
10. A new release of `paigasus-helikon-tools` and the `paigasus-helikon` facade. Core pins the
    facade at `=0.12.0`; the bump also brings the other Helikon changes after 0.12.0 (B2).

### 9.2 The run's view

- `/` is the operator-selected root filesystem (read-only).
- `/workspace` is a new, empty directory for each run, deleted at the end of the run (N11).
- `/etc/paigasus/ca-bundle.pem` is the run CA **plus** the WebPKI roots of the root filesystem
  image (its `/etc/ssl/certs/ca-certificates.crt`). The same file is also bound read-only over
  `/etc/ssl/certs/ca-certificates.crt`, for tools that read the system path and ignore the env.
  The worker writes this file outside the sandbox, in a directory that the sandbox cannot write,
  as a new file followed by a rename, with `O_NOFOLLOW`. Each Bash call binds the current file,
  so a command never reads a partial file.
- The env: `PATH`, `HOME=/workspace`, `HTTPS_PROXY`, `https_proxy`, `HTTP_PROXY`, `http_proxy`
  (all `http://127.0.0.1:<port>`; the sidecar accepts only `CONNECT`, so plain HTTP gets an
  error), `NO_PROXY=` (empty), `SSL_CERT_FILE`, `CURL_CA_BUNDLE`, `GIT_SSL_CAINFO`,
  `REQUESTS_CA_BUNDLE`, `NODE_EXTRA_CA_CERTS` (all `/etc/paigasus/ca-bundle.pem`),
  `NODE_USE_ENV_PROXY=1`, and the placeholder env vars of §6.1.

### 9.3 The Bash tool in the agent host

- A tool name `Bash` in `KNOWN_TOOLS` (`capabilities.rs`), a match arm in `build_agent`, and a
  `TieredTool` impl with `RiskTier::Destructive`. So every call goes through the permission policy
  of SMA-793. The gateway screen applies when detection is enabled; otherwise the decider decides
  by policy only (`permission/decider.rs:202,237`). The default agent policy refuses the
  `destructive` tier (`paigasus-kernel/tests/agent_policy_decide.rs:78`), so an operator must add
  a permit for `Bash`. The runbook says so, and the test of §11.3 installs one.
- The agent host enables the facade feature `tools-os-sandbox`.
- For each run whose agent has `Bash`: `RegisterRun` (§7.2); make the workspace; write the CA
  bundle; build the backend (root filesystem, binds, env, proxy socket, limits); build the tool.
  At the end of the run, for every outcome: `UnregisterRun`, then delete the workspace.
- If the connector cannot connect to the run socket (a sidecar restart), core calls
  `RegisterRun` again (idempotent), writes the new CA bundle (the new sidecar has a new CA), and
  connects. In-flight connections fail. A command that is running keeps the old bundle that it
  read, so its next TLS handshake fails until the next Bash call; the next Bash call works.
- If `RegisterRun` fails with `capacity` or the sidecar cannot be reached, the run fails as a host
  fault. Any other registration error fails the run as deterministic.
- At startup the agent host deletes every directory under `workspace_dir` (one pod has one
  agent-host process).
- If the probe failed at startup, the tool is a `RefusedTool` that answers "the sandbox is not
  available on this host".
- `CreateAgent` and `UpdateAgent` reject `Bash` with `FAILED_PRECONDITION` only when `[sandbox]` is
  not configured (not on the probe result, so every replica gives the same answer).

### 9.4 Agent-host config

- `[egress]`: `control_socket` (required for the `CredentialService` and the Bash tool),
  `allow_domains` (the operator limit, for API validation).
- `[sandbox]` (an `Option`; off by default): `rootfs_dir`, `workspace_dir` (both required),
  `timeout_secs`, `max_output_bytes`, `cpu_seconds`, `file_size_bytes`, `address_space_bytes`,
  `tmp_size_bytes` (Helikon defaults; ranges checked in `Config::validate`). `[sandbox]` requires
  `[egress]`.
- `[egress]` also gets `allowed_ports` and `allow_private_cidrs` (the operator limits, for API
  validation; the operator keeps them the same as the sidecar's).

### 9.5 Sidecar config (`egress-proxy.toml`)

`database_url`, `vault.key_files`, `vault.primary_key_id`, `control_socket`, `runs_dir`,
`worker_uid`, `allow_domains`, `allowed_ports`, `allow_private_cidrs`, `deny_cidrs`,
`strip_headers`, `max_runs`, `max_connections_per_run`, `http_addr` (health and metrics). Figment: defaults, the file, then
`EGRESS_PROXY_…` env (`__` is the nesting separator, for example
`EGRESS_PROXY_VAULT__PRIMARY_KEY_ID`), as the agent host does.

### 9.6 Startup probe

When `[sandbox]` is set, the agent host runs the probe (§9.1 item 8) at startup. On failure it
logs one `error` line with the failed step and a link to `docs/ops/RUNBOOK-agent-host.md`, sets
`agent_host_sandbox_available` to 0, and continues without the Bash tool. It never falls back to
the open network.

### 9.7 The default root filesystem image

`images/agent-sandbox/Dockerfile`: `sh`, coreutils, `curl`, git, `ca-certificates`. Built and
smoke-tested in `images.yml` (`curl --version`, `git --version`). No release chain in this issue
(N3). The runbook says how to make `rootfs_dir` from it: a Kubernetes image volume, or an init
container that copies the root filesystem into an `emptyDir`.

## 10. Crates and deployment

### 10.1 Crates

- `rs/crates/libs/paigasus-egress-core` (new, `publish = false`, no I/O): the domain types, the
  host-pattern matcher and validator (with the PSL), the address deny list, the seal format and
  the `Sealer`/`Unsealer`/`CredentialVault` ports, the header policy (authority check, removal,
  injection), the masker, and the tower layer that applies the header policy (so the gateway can
  host it later, approach (B)).
- `rs/crates/services/paigasus-egress-proxy` (new): the sidecar — control protocol, run CA and
  leaf certificates, TLS termination, the upstream and token clients, the Postgres adapter for
  reads and refresh, the key loading. Built from `rs/Dockerfile` with `USER 65533`; build and
  smoke in `ci/images/run.sh`, no release chain.
- `paigasus-agent-host`: the migration, the management adapter, `CredentialService`, the sidecar
  client, the Bash tool, `egress_domains` on agents.
- `paigasus-iam-core`: the two actions and the role change.
- Each new crate: a literal `members` line in `rs/Cargo.toml`, a `moon.yml` with a hand-written
  `dependsOn` and `fileGroups.upstreams`, and a `release-plz.toml` block with `release = false`.

### 10.2 Pod requirements (runbook; the Helm deployment is N3)

A new section in `docs/ops/RUNBOOK-agent-host.md`:

- Containers: `agent-host` (uid 65532) and `egress-proxy` (uid 65533; a native sidecar, an init
  container with `restartPolicy: Always`, so it starts first). A shared `emptyDir` for the control
  socket and the run sockets, with a supplementary group for the socket mode. An `emptyDir` with a
  `sizeLimit` for `workspace_dir`.
- The KEK files are mounted only into `egress-proxy`.
- `setHostnameAsFQDN: false`, `shareProcessNamespace: false`,
  `automountServiceAccountToken: false`, and a network policy that blocks the cloud metadata
  service for the pod.
- The `agent-host` container: a `Localhost` seccomp profile (the moby default plus `unshare`,
  `clone` with the namespace flags, `mount`, `umount2` and `pivot_root`, without
  `CAP_SYS_ADMIN`), shipped as a file and installable with the Kubernetes Security Profiles
  Operator. `Unconfined` is acceptable only because the Helikon allow-list filter (§9.1 item 6)
  applies inside each sandbox. On AppArmor nodes: an AppArmor profile that allows `mount`, or
  `Unconfined` AppArmor for this container (`runtime/default` denies `mount`).
- Optional: `hostUsers: false` with `procMount: Unmasked`, so the sandbox gets a `/proc` (§9.1
  item 3).
- Node settings: `user.max_user_namespaces` > 0 (Bottlerocket);
  `kernel.apparmor_restrict_unprivileged_userns=0` (Ubuntu 23.10 and later); Landlock in the LSM
  list.
- A platform table: works with configuration (k3s, EKS and ECS on EC2, AKS, GKE Standard); not
  available (Fargate, GKE Autopilot, N2).
- Key rotation: add the new key to `vault.key_files` of every sidecar first and restart each
  sidecar. Then change `vault.primary_key_id`, restart each sidecar again and confirm that each
  one loaded the new primary. The sidecar reads its key ring only at start. Retiring an old key
  needs N10.
- Credential guidance: use least-privilege tokens; prefer tokens that cannot mint other tokens
  (R3). Keep egress domain lists small (R8).
- The default agent policy refuses `Bash` (the `destructive` tier); add a permit (§9.3).
- Put TLS at a mesh or an ingress before `CredentialService` is exposed outside the pod (§6.6).

### 10.3 Local development

The vault, the API and the sidecar work on macOS. The Bash tool needs Linux (N6).

### 10.4 Rule for future HTTP tools and MCP clients

Every future tool or MCP client in the agent host that makes an authenticated HTTP call uses the
sidecar and never reads a credential. The builder adds this rule to
`rs/crates/services/paigasus-agent-host/README.md`.

## 11. Testing

### 11.1 Unit (`paigasus-egress-core`)

Host patterns (exact; single-label wildcard; no multi-label match; IP literals; both PSL
sections, including `*.blob.core.windows.net`; a wildcard with a PSL rule below its base,
`*.amazonaws.com`; case and trailing dot; overlap detection in every state); the `Raw` header-name
rules and the `HeaderValue` check; the minimum secret length; credential name rules;
placeholder validation; the address allow rule (each IANA registry entry, each refused
transition form, the fixed metadata list, the private-range intersection); the authority check (each source alone mismatching: SNI, absolute target,
`Host`, `:authority`, two `Host` headers); header removal (case variants, duplicates,
`Connection`-named headers); injection overwrites; method and `Upgrade` denial; the masker
(chunk boundaries, each encoding, same length); the seal round trip and AAD mismatch (another id,
org, principal, generation, or label);
the `Debug` output of every request type that holds `CredentialSecret`.

### 11.2 Sidecar integration (Postgres through `paigasus-test-docker`)

An HTTPS test server with its CA in the credential's `upstream_ca_pem`; the test injects a
resolver and an address policy that allow the test network. Cases: injection works; the agent's
`Authorization` is replaced; each authority-mismatch form gets `421`; `TRACE` gets `405`; a host
with no binding gets `403`, and no DNS query happens; an egress domain works without injection,
and a fronting attempt on it gets `421`; a host of a disabled credential that is also an egress
domain is refused, not passed; a `302` to another host is returned, and the next `CONNECT` has
no credential; a tampered `hosts` column does not change the binding; a tampered
`allow_private_cidrs` outside the operator limit has no effect; a moved sealed blob does not
open; an old blob with a newer `generation` column does not open (this proves the AAD binding;
a full rollback of both columns opens, as R2 says); registration fails for a run that is not
running, a wrong lease token, an expired lease, or another holder prefix; an unknown `key_id`
skips the credential with no state write; a disabled credential stops within one check;
`ReplaceCredentialSecret` removes the cached token; OAuth refresh with rotation under ten
concurrent requests and two sidecar instances makes exactly one token-endpoint call, and after a
rotating refresh a second sidecar uses the stored token with no call; `invalid_grant` sets
`needs_reauthorization`; an echo endpoint gets the value masked with the same length; the leaf
cache cap; a control-socket peer with another uid is refused.

The sidecar startup checks (the uid refusal, an empty `HOSTNAME`) are unit tests with injected
values, because the CI runner cannot start a process as another uid without root.

### 11.3 The "done when" test (Linux CI)

A real agent run with the `test-model` feature, Postgres, the HTTPS test API, and the sidecar as
**its own process** (the `paigasus-egress-proxy` binary that the test starts, with its stdout and
stderr captured at `TRACE`). The test installs an agent policy that permits `Bash` (§9.3).

- **Happy path:** the model calls `Bash` with `curl https://api.test/whoami` (HTTP/1.1 and
  `--http2`) and with `git ls-remote https://git.test/repo.git`. The API answers `200` only with
  the right credential. Cover `StaticHeader`, `Basic` and `OAuthRefresh`.
- **Hostile commands** (a test binary in the test root filesystem, run through `Bash`): a `Host`
  mismatch; an `:authority` mismatch; an absolute-form target; `curl --connect-to`; a connect to
  `169.254.169.254`; `ls /proc/1/root`; a connect to the control socket path; `clone(CLONE_NEWUSER)`;
  an `AF_VSOCK` socket; `TRACE`; 1000 open connections to the proxy (a second run on the same
  worker must still work). Each must fail or be limited, and the test asserts how.
- **The scan:** capture the env of every sandbox process (`/proc/*/environ` when `/proc` exists,
  and `env`), every file in `/workspace`, `/tmp` and `/etc/paigasus`, every row of the run
  (`session_event`, `run`, `outbox_message`, `inbox_event`, the permission decision rows),
  `credential_token.last_error`, the `/metrics` output of both processes, the log capture of the
  agent host at `TRACE` for all targets (`paigasus_logging::test_support`), and the captured
  stdout and stderr of the sidecar process at `TRACE`. Assert that no
  secret is present: plaintext, base64, base64url, URL encoding, and the `Basic` encoding.
- **Positive control:** a test-only path puts the secret into the sandbox env; the same scan must
  find it and fail.
- **CI:** a new Linux job that sets `kernel.apparmor_restrict_unprivileged_userns=0` (the GitHub
  `ubuntu-24.04` runner) and runs this test. The builder registers the job in the gate graph as
  `ci/CLAUDE.md` describes.

### 11.4 Container configuration test (Docker)

The bare VM of §11.3 does not prove the container settings of the runbook. A kind test of the
whole pod is not possible in this issue: the happy path needs the scripted model, and
`test-model` is a compile error in a release build (`paigasus-agent-host/src/lib.rs:6-7`,
`rs/Dockerfile:45`); and every run calls IAM `CheckAgentPrincipal`, so kind would need IAM and a
seeded policy. That test moves to N3.

This issue instead runs the agent-host image (and a debug build of the probe) with
`docker run` and the container settings of §10.2: uid 65532, the shipped `Localhost` seccomp
profile (`--security-opt seccomp=…`), the AppArmor setting, no added capabilities, and the
default masked `/proc`. It asserts:

- the probe passes, and reports that `/proc` is not available (the masked `/proc` case);
- with the Docker default seccomp profile instead, the probe fails at the namespace step, and
  the agent host starts without the Bash tool and logs the runbook link;
- the sidecar image starts as uid 65533 and refuses uid 65532.

It runs in the CI job of §11.3 (Docker is on the runner). The job is a required check for changes
under the paths of the three PRs.

### 11.5 Negative controls

Per the project rule "red-first is not proof": remove the header removal → the replace test fails;
remove the authority check → the fronting tests fail; let the sidecar use the `hosts` column → the
tamper test fails; remove the `generation` from the AAD → the AAD-binding test (old blob, newer
column) fails; remove the `umount2` of the old root → the `/proc/1/root` and control-socket tests
fail; remove the operator intersection of `allow_private_cidrs` → the private-range tamper test
fails; seal the access token with the old generation → the second-sidecar refresh test fails.

## 12. Process and operations

### 12.1 ADR

Before code, a Notion ADR records: the sidecar placement, TLS interception with a CA for each run,
the sealed binding, symmetric sealing in the sidecar, and the egress policy. It reconciles
Helikon ADR-14 ("Helikon owns the egress policy"): Helikon owns the **containment** (the namespace
mode and its probe); the sidecar in core owns the **egress policy and the credentials**, because
the policy depends on the principal of the run, which only the host knows.

### 12.2 Delivery order

0. The ADR (§12.1). SMA-912 merged (or the `ring` fallback of §6.3).
1. **Helikon** (its own Linear issue in the Helikon project, its own release): §9.1.
2. **Core PR 1 — the vault:** `paigasus-egress-core`, the migration (with `egress_domains`), the
   `CredentialService`, the IAM actions, and a minimal sidecar that serves only `Seal`, with the
   hardening of §8.9 and the `SO_PEERCRED` check, because it already holds the KEK. The
   agent-host tests reach `Seal` through an in-process fake behind the `Sealer` port (Cargo
   cannot build another package's binary for a test); one sidecar test covers the real socket.
3. **Core PR 2 — the proxy:** registration, interception (with and without injection), OAuth
   refresh, metrics, alerts, the image.
4. **Core PR 3 — the integration:** the Helikon bump, the Bash tool, `[sandbox]`, the probe, the
   root filesystem image, the runbook, the "done when" test, the container test.

**Linear and branches.** PRs link to Linear by branch name, and the merge of a PR can close its
issue. So each PR gets its own sub-issue of SMA-794, and its branch, title and commits name only
that sub-issue. Only PR 3 closes SMA-794.

### 12.3 Incident procedure (runbook)

After a suspected worker compromise:

1. Rebuild the agent-host fleet from known images.
2. Make a new KEK, add it to every sidecar and restart each sidecar. Make it primary, restart
   each sidecar again, and confirm that each one loaded the new primary (the sidecar reads its key
   ring only at start).
3. Create every credential again from its source (new tokens at the issuer). Select the old rows
   by the key id **inside the sealed blob**, not by the `key_id` column, because the column is
   not authenticated, and delete them. Then remove the old key from `vault.key_files` at once and restart each sidecar.
4. Review the audit log lines of §8.10 for the time of the compromise.

## 13. Open items for the builder (they do not change what gets built)

- B1. Check `cargo deny` for every new dependency (the PSL crate, `zeroize` if direct) before PR 1.
  A new advisory ignore, a banned crate or a licence outside the allow list: stop and ask.
- B2. Read the Helikon changelog from 0.12.0 to the new version before the bump in PR 3, and list
  the changes that affect the agent host.
- B3. Choose the PSL source (an embedded-list crate or a vendored file) and how it is updated.
- B4. Choose the exact JSON shape of the control protocol.
- B5. Choose the `rcgen` and `tokio-rustls` features that match SMA-912's provider.

## 14. Calls I made (for review at Gate 1)

- Symmetric sealing in the sidecar, not HPKE (§5.6).
- One database role; the binding is inside the seal (§6.4).
- Wildcards are opt-in, and both PSL sections are refused (§6.1).
- Overlapping bindings are refused at write time (§6.1).
- A per-credential sealed `upstream_ca_pem`, and a per-credential sealed `allow_private_cidrs`
  that only the admin path sets, inside an operator limit (§6.1, §8.3).
- A seal that does not open leaves out that credential only (§7.2).
- No HTTP JSON twin for `CredentialService` (§6.6).
- Egress domains are intercepted without injection, not tunneled (§7.4).
- No run token; the run socket is the authenticator (§7.2).
- The kind test moves to N3; this issue has a Docker container test (§11.4).
- No org switch for the owner path in this version (N12).
- `Accept-Encoding: identity` upstream, and same-length masking (§8.4, §8.8).
- No replay after a `401` (§8.7).
- No `/proc` in the sandbox when the kernel refuses a new one; never a bind of the container's
  `/proc` (§9.1).
- No persistent workspace (N11).
- The Bash tool description lists the bound hosts and egress domains (§6.2).
- Metrics use the prefix `agent_host_egress_` (§8.10).
- `aws-lc-rs` as the provider, after SMA-912 (§6.3).

## 15. Changes from revision 1

From the builder check: the principal is a UUID (§6.1); the agent egress allow-list (§7.4, Sven:
both levels); the registration cap and the full 30 s predicate (§7.2, §7.3); overlap refusal at
write time (§6.1); `deadline` in `RegisterRun` (§7.2); the client list of the test (§11.3).

From the adversarial challenge (verdict: NEEDS REWORK; every finding below was accepted):

- BLOCKER — the authority check covers every source and rebuilds the upstream authority (§8.4).
- BLOCKER — no relay process inside the sandbox; the listener goes to the worker by `SCM_RIGHTS`;
  `MS_PRIVATE`, `umount2`, `PR_SET_DUMPABLE`, `close_range`; the run token (§9.1, §8.1).
- BLOCKER — `/proc`: a new one or none, never a bind; `mount`, `umount2` and AppArmor in the pod
  profile; the kind test (§9.1, §10.2, §11.4).
- BLOCKER — the seccomp allow-list, uid 1000 inside, capabilities dropped, x32 killed (§9.1).
- MAJOR — wildcards opt-in and both PSL sections (§6.1).
- MAJOR — reflection and minted tokens: `TRACE`/`TRACK` denied, R3, same-length masking, N9
  (§3, §8.4, §8.8).
- MAJOR — `ReplaceCredentialSecret` needs the full binding; `generation` in both AADs; the cached
  token is deleted (§6.3, §6.6).
- MAJOR — integrity, not freshness: R1, R2 and the incident procedure (§3, §12.3).
- MAJOR — OAuth: re-open the seal inside the lock, single flight, a timeout, back-off on `401`
  (§8.7).
- MAJOR — sidecar hardening (§8.9).
- MAJOR — the address list, the absolute name, the private-range decision, test ports (§8.3).
- MAJOR — the "done when" test: both logs, the positive control, hostile commands, more kinds,
  CI (§11.3).
- MAJOR — failure classes: a seal that does not open, the database outage, the full predicate,
  sidecar restart, the probe runs the real sequence (§7.2, §7.3, §9.3, §9.1).
- MINOR — all accepted: the advisory text (now moot, §5.6); `skip_debug` (§6.6); the holder prefix
  (§7.2); the CA bundle (§9.2); placeholder validation (§6.1); `allow_domains` semantics and
  tunnel SNI check (§7.4); reload on `generation` (§7.3); the tool description wrapper (§6.2);
  the screen statement (§9.3); resource limits (R6, §9.3, §10.2); alerts (§8.10); runbook
  settings (§10.2); A5 restated; the ADR (§12.1); the API answer is not probe-dependent (§9.3);
  `[egress]` makes the service served (§6.6); Landlock in the namespace mode (§9.1).
- The challenger's questions: owner path (Sven: both, §6.6); no JSON twin (§6.6); a run with no
  credential still registers, with an `invalid`-only CA (§7.2); one bad seal leaves out that
  credential (§7.2); uid 1000 (§9.1); only `ReplaceCredentialSecret` resets the state (§6.1).

Also changed: SMA-912 bans `ring` and makes `aws-lc-rs` the one provider (§6.3).

Rejected: none.

## 16. Changes from revision 2

From the second adversarial challenge (verdict: APPROVE WITH CHANGES). Every finding was
accepted; two in a changed form (marked).

- BLOCKER — self-service private ranges: `allow_private_cidrs` only on the admin path, inside an
  operator limit that the sidecar intersects; credential ports inside `egress.allowed_ports`; a
  fixed metadata list that no setting opens (§6.1, §6.6, §8.3).
- MAJOR — `Raw` header-name rules and a `HeaderValue` check at create time (§6.1).
- MAJOR — sidecar restart: the run token is removed; the run socket is the authenticator; the
  Helikon backend gets a connector from the host; old sockets are deleted at startup (§7.1, §7.2,
  §9.1, §9.2, §9.3).
- MAJOR — OAuth: both blobs are sealed with the final generation; a test for the second sidecar
  (§8.7, §11.2).
- MAJOR — tunnel fronting: egress domains are intercepted without injection, with the full
  authority check; the run CA's name constraints include them; R8 (§3, §7.2, §7.4).
- MAJOR, changed — the kind test cannot run here (no scripted model in a release build; IAM is
  needed). It moves to N3. This issue gets a Docker container test of the runbook settings
  (§11.4).
- MAJOR — relay limits and file-descriptor rules (§9.1 item 4); a hostile test (§11.3).
- MAJOR — `unreadable`: no state write for an unknown key id; a generation guard on every state
  write (§7.2).
- MINOR — all accepted: the probe checks in the final restricted state (§9.1 item 8); the agent
  comes from `inbox`, and `deadline` is clamped (§7.2); the full owner-path rule (§6.6); G7 matches
  `check_bind`, and an admin can disable any credential (§2, §6.6); `egress_domains` presence
  semantics (§7.4); overlap in every state, under an advisory lock (§6.1); a host of an unusable
  credential is never passed (§8.2); one token client for each credential (§8.7);
  `idle_in_transaction_session_timeout` (§8.7); the AAD test renamed, and the incident procedure
  selects by the key id inside the blob (§11.2, §12.3); the CA bundle by rename with `O_NOFOLLOW`
  (§9.2); the leaf-cache cap and rate-limited denied logs (§8.1, §8.10); the second PSL rule
  (§6.1); the address rule is an allow rule from the IANA registries (§8.3); only the native
  `arch` in seccomp (§9.1 item 6); a `/tmp` size and pod eviction in R6 (§3, §9.1); PR 1 has the
  hardening and the `SO_PEERCRED` check, with an in-process `Sealer` fake for agent-host tests
  (§12.2); a sub-issue for each PR (§12.2); the default policy refuses `Bash` (§9.3, §10.2); TLS in
  front of the gRPC server (§6.6, §10.2); name rules, a minimum secret length, an empty `HOSTNAME`
  refused, HTTP/1.1 outer proxy, only `websocket` upgrades, `pathLenConstraint 0`, waiting for
  migrations, a frame-size limit, an empty init environment (§6.1, §7.1, §7.2, §8.1, §8.4, §9.1).
- MINOR, changed — the HPKE rationale: corrected in §5.6 (after SMA-912 HPKE needs no
  `x25519-dalek`). The decision stays symmetric sealing, for the reasons in §5.6.
- The challenger's questions, answered as calls: `ReplaceCredentialSecret` keeps `disabled`
  (§6.1); a credential created or turned on during a run, and a change of `egress_domains`, apply
  from the next run (§7.3); the sidecar is its own process in the test (§11.3); no org switch for
  the owner path, and no automatic removal when a principal leaves the org (N12);
  `client_secret_basic` by default, and 300 s without `expires_in` (§6.1).

Rejected: none.
