# SMA-925: the Bash tool in the agent host, through the egress proxy (design)

- Linear: SMA-925 (PR 3 of SMA-794). Parent design:
  `docs/superpowers/specs/2026-12-10-sma-794-credential-egress-proxy-design.md` (here: "the parent
  spec", sections as `P§n`).
- Blockers, both done: SMA-921 (the sidecar, core PR 617) and SMA-920 (the Helikon namespace mode,
  Helikon PR 473; changed again by SMA-942, Helikon PR 482).
- This PR closes SMA-794.
- Status: revision 2, approved by Sven at Gate 1 on 2026-12-17. §10 lists the changes from revision 1.

## 1. Intent

The agent host gets a `Bash` tool. Each command runs in the Helikon namespace sandbox. The sandbox
reaches only the egress proxy of its run, and the proxy injects the real credential on the wire.
So an agent can call an authenticated HTTPS API with `curl` or git, and the agent never holds the
secret (P§1, anti-goals A1 to A5).

The parent spec already decides the design. This document maps that design to the code as it is
on `main` today (2a715b21), and records the decisions that the parent spec left open or that the
code made necessary.

## 2. Goals, non-goals, anti-goals

### Goals

- G1. The Helikon bump to `=0.14.0` with the facade feature `tools-os-sandbox` (P§9.1 item 10, B2).
- G2. A `Bash` tool with the risk tier `Destructive` (P§9.3).
- G3. The `[sandbox]` config section and the per-run lifecycle: register the run, make the
  workspace, write the CA bundle, build the backend, build the tool; and at every end of the run,
  unregister and delete (P§9.3).
- G4. The startup probe, the `agent_host_sandbox_available` gauge and its alert (P§9.6).
- G5. The default root filesystem image `images/agent-sandbox/` (P§9.7).
- G6. The shipped `Localhost` seccomp profile, and the runbook section (P§10.2, P§12.3).
- G7. The "done when" test on Linux CI, as a required check (P§11.3).
- G8. The container configuration test (P§11.4).

### Non-goals

The parent spec's N1 to N12 stay. In particular: no Helm change (N3, SMA-924 does it), no Bash on
macOS (N6), no persistent workspace (N11). A resumed run (after an approval, SMA-795) has a new
`run_id`, so it gets a new, empty workspace. The tool description tells the model this (§5.6).

### Anti-goals

The parent spec's A1 to A5 stay. Two more for this PR:

- A6. A failed probe, a failed registration or a sidecar that cannot be reached gives the
  sandbox an open network. It must always fail closed.
- A7. A workspace or a run registration outlives its run without a bound. The only allowed
  leftovers come from a crash of the agent-host process. A workspace then stays until the next
  start of the process. A registration then stays until the lease TTL ends, plus up to 30 s for
  the sidecar's next check. A command in the sandbox must not be able to make a workspace outlive
  these bounds.

## 3. What the code has today (the facts this design rests on)

- `KNOWN_TOOLS` (`adapters/helikon/capabilities.rs:12`) holds only the memory tool and
  `send_message`. `build_agent` (`adapters/helikon/mod.rs:~72`) ignores an unknown name.
- `RefusedTool` (`adapters/helikon/refused_tool.rs`) always answers the flush text.
- `[egress]` exists (`config.rs:732`) with `control_socket` and `seal_timeout_secs`. There is no
  `[sandbox]`.
- The only sidecar client is `SidecarSealer` (`adapters/egress/sidecar_sealer.rs`). It sends
  `Seal` only. The protocol types (`RegisterRun`, `UnregisterRun`, `RegisteredReply`,
  `ControlErrorCode`) are in `paigasus-egress-core/src/control.rs`. `refused` is one code for every
  failed registration check.
- The `RegisterRun` reply has `socket_path` and `ca_pem` only. It has no placeholder env vars. The
  agent host's own `credential` table has a `placeholder_env` column.
- The run socket is an HTTP/1.1 `CONNECT` proxy. It answers `200` and then terminates TLS with a
  leaf of the run CA. The sidecar holds a permit of `max_connections_per_run` (default 64) before
  each `accept`.
- The sidecar refuses to start as uid 0 or as `worker_uid` (`egress-proxy/src/hardening.rs:18`).
  The control socket and every run socket accept only a peer with uid `worker_uid`.
- The sidecar checks that the lease holder starts with `<HOSTNAME>/`.
- `RunWorker::run_claim` (`application/worker/run.rs:226`) is the one place that sees every end of
  a run. It moves `RunSpec` into `p.runner.run(spec)` (`run.rs:489-509`). A panic is caught only
  per worker task (`pool.rs:85`), not per run. The host-fault breaker (`worker/breaker.rs`) is per
  worker task: a pause stops every agent on that worker until it ends, and a completed run resets
  the count.
- `main` (`main.rs:131`) is synchronous. It calls `paigasus_observability::health::dispatch` first,
  then `serve()`, which has `#[tokio::main]`.
- The agent-host `:test` Moon task runs every test binary of the package with `test-model`. The
  nextest override for the Docker-backed agent-host binaries gives `retries = 2`
  (`rs/.config/nextest.toml:247`), and `tests/docker_inventory.rs` keeps that filter equal to the
  Docker-backed files.
- `rs/Cargo.lock` already resolves Helikon core 0.9.5. So `AgentError::UnknownToolCallsRepeated`
  maps to `transient` today, through the wildcard arm of `classify.rs`.
- Helikon 0.14.0 facts (from the Helikon repo at 33da5c3f):
  - `OsSandboxBackend::namespaced(workspace, rootfs_dir) -> NamespaceBuilder`.
  - `RelayConnector` is an async function that returns a `UnixStream`. The relay calls it for each
    accepted connection, with a fixed 10 s connect limit (`exec/ns/relay.rs`).
  - `bind_ro_file(src, dst)`: the destination must already exist as a regular file in the root
    filesystem. The init binds from the source path for each command (`exec/ns/mod.rs`,
    `init/mounts.rs`), so a rename of the source reaches the next command.
  - `NamespaceBuilder::build()` starts no process. It checks the root filesystem, the binds, the
    overlaps and the limits.
  - `probe_namespace_mode(params) -> NamespaceProbeReport` takes only the root filesystem, the
    init program and the port. It does not check the binds. It makes its scratch directory in
    `std::env::temp_dir()`.
  - `run_sandbox_init_if_requested()` must be called before any thread starts.
  - The init calls, among others, `mount_setattr` (`init/mounts.rs:380`) and `sethostname`
    (`init/stage2.rs:89`).
  - `BashTool::new(backend)`.
  - The namespace types exist only on Linux x86_64 and aarch64.
  - The root filesystem must hold `workspace`, `tmp`, `dev` and `proc` directories.
  - The worker must not run as uid 0.

## 4. Approaches

### 4.1 Where the Linux tests run (Sven chose A)

- **A, chosen.** The "done when" test is a new Moon target in `moon ci`. It runs only on Linux, and
  only when its inputs change. `ci.yml` gets a `sysctl` step. The `Protect main` ruleset already
  requires `moon ci`, so the test is a required check with no ruleset change. The container test
  becomes smoke rows in `images.yml`, next to the agent-host image smoke. It is not a required
  check, because the release image build is slow (SMA-520).
- B. A new workflow `sandbox.yml` with a path filter, which Sven adds to the ruleset by hand.
- C. Both tests in `moon ci`. Every affected PR then builds the release image, which is slow.

### 4.2 Where the per-run setup and cleanup go (my call)

- **Chosen: the worker.** The worker opens the sandbox run before `p.runner.run(spec)`, keeps it,
  and closes it after that call. The application layer gets a port, and the adapter implements
  it. The worker is the only place that sees every end: completed, deterministic, transient, host
  fault, cancel, lease loss and shutdown. It also already has the `inbox_id`, the lease token and
  the run timeout that `RegisterRun` needs.
- Rejected: inside `HelikonAgentRunner::run`. The runner does not see a lease loss or a shutdown
  that the worker handles around it.

### 4.3 How the "done when" test starts the agent host (my call)

- **Chosen: the real `paigasus-agent-host` binary as a child process.** It is built with
  `test-model`, as `tests/worker_sigkill_pg.rs` already does. The sidecar is a second child
  process. This tests the real `main`, including the init call. The test reads the TRACE output of
  both processes from their stdout and stderr.
- Rejected: an in-process run with `harness = false`. That needs a custom test `main` that is the
  sandbox init. It tests a copy of the start path, not the real one.
- This replaces P§11.3's "`paigasus_logging::test_support` capture" for the agent host. The scan
  reads every log line of the process instead.

## 5. Design

### 5.1 The Helikon bump

- `paigasus-helikon = "=0.14.0"`, features `runtime-tokio` and `tools-os-sandbox`. That brings tools
  0.6.0 and core 0.9.6. The builder checks that the version ranges of
  `paigasus-helikon-providers-anthropic` 0.5.0 and `paigasus-helikon-sessions-testkit` 0.4.5 accept
  core 0.9.6. If not, they move too.
- `tools-os-sandbox` brings new crates (for example `landlock`, `seccompiler`, `cap-std`). They
  must pass `repo:deny`, `repo:osv` and `repo:machete`. A new advisory ignore, a banned crate or a
  licence outside the allow list: stop and ask (P§13 B1).
- The builder reads the changelogs from 0.12.0 to 0.14.0 and lists the changes that affect the
  agent host in the PR body (B2). These are known now:
  - Core 0.9.5 adds `AgentError::UnknownToolCallsRepeated`. `classify.rs` maps it explicitly to
    deterministic, because the model keeps calling tools that do not exist. Today the wildcard arm
    makes it transient. The classify table test gets a row.
  - Core 0.9.5 changes the first turn of an agent that has an output type, handoffs and no tools.
  - Core 0.9.6 gives each tool call its own cancel token.
  - Facade 0.13.2 requires `serde_json` 1.0.157 or later.
  - The OpenAI provider change does not apply. The agent host does not use that provider.
- The comment above the dependency line asks for a re-check of SMA-786 spec §6.9 on a facade bump.
  The builder does that check.

### 5.2 `main`

The first statement of `main` becomes `paigasus_helikon::tools::run_sandbox_init_if_requested()`,
before `health::dispatch`, on every OS. `serve()` keeps `#[tokio::main]`, because it starts after
that call. Nothing may start a thread before the call.

### 5.3 Config

`[sandbox]` is an `Option<SandboxConfig>`, off by default, with `deny_unknown_fields`.

| Key | Default | Rule |
|---|---|---|
| `rootfs_dir` | required | Absolute. It is not inside `workspace_dir`. |
| `workspace_dir` | required | Absolute. It is not `/`, and it is not inside `rootfs_dir` (Helikon refuses that too). One directory for each agent-host process. |
| `timeout_secs` | 30 | 1 to the run timeout (`run.timeout_secs`). It is the time limit of one command, setup included. |
| `max_output_bytes` | 1 MiB | 1 KiB to 16 MiB. |
| `cpu_seconds` | none | 1 or more, if set. |
| `file_size_bytes` | none | 1 MiB or more, if set. |
| `address_space_bytes` | none | 64 MiB or more, if set. |
| `tmp_size_bytes` | 256 MiB | 1 MiB to 4 GiB. |
| `max_processes` | 512 | 16 to 4096. |
| `max_open_files` | 1024 | 16 to 65536 (Helikon's minimum is 16). |
| `max_relay_connections` | 64 | 1 to 1024 (Helikon's maximum is 1024). Keep it at or below the sidecar's `max_connections_per_run`. |

- `[sandbox]` requires `[egress]` (a new `ConfigError` variant, checked next to `EgressNeedsIam`).
- The control calls of the sandbox use the existing `[egress].seal_timeout_secs` for `open` and
  `close`. There is no second time-limit key. The connector uses a fixed 5 s limit (§5.5).
- The listener port stays at Helikon's default, 3128. It is not a config key.
- The README gets a "The `[sandbox]` keys" table. Its form is the same as the `[egress]` keys table.

### 5.4 The control client and the error map

- The `call` logic of `SidecarSealer` moves into a `ControlClient` in `adapters/egress/`. It
  takes a `ControlRequest`, sends one frame, reads one frame, checks the reply `id`, and applies a
  time limit. `SidecarSealer` then uses it. Its behaviour stays the same, and its tests stay green.
- A new `SidecarRunRegistrar` uses the same client for `RegisterRun` and `UnregisterRun`.
- Every error of `open` maps to a run outcome as follows. No sandbox error is `Deterministic`: each
  one comes from the host, the pod or the sidecar, not from the event. This deviates from P§9.3
  (D1). Each `HostFault` of the sandbox logs one `error` line with the cause and a link to the
  runbook entry of that cause.

| Error | Run outcome |
|---|---|
| connect fails, or the time limit ends | `HostFault` |
| `capacity`, `store_unavailable`, `internal` | `HostFault` |
| `refused`, and `keeper.is_lost()` is true | `Drop`, the same as a lease loss |
| `refused`, and the lease is held | `HostFault`. The line names the likely cause: a lease holder that does not start with `<HOSTNAME>/` (`setHostnameAsFQDN`). |
| `bad_request` (for example, two binaries of different versions) | `HostFault` |
| a reply with the wrong `id` or a wrong variant | `HostFault` |
| a local I/O error (mkdir, a full disk, the bundle write) | `HostFault` |
| the database read of step 4 | the existing handling of a store error at run start |
| a `NamespaceBuilder::build()` error | `HostFault` |

### 5.5 The per-run lifecycle

The application layer gets a port. The builder picks the names; these are examples:

- `SandboxProvider::open(&SandboxOpen) -> Result<SandboxRun, SandboxOpenError>`.
- `SandboxRun::tooling() -> SandboxTooling` and `SandboxRun::close(self)`, which is async.

**Who holds what.** The worker keeps the `SandboxRun` for the whole run. `RunSpec` carries only an
`Option<SandboxTooling>`: a cloned, read-only value with an `Arc` of the backend and the
description data. The adapter must not keep the `SandboxTooling` after `run` returns.

`SandboxOpen` holds the `run_id`, `inbox_id`, `lease_token`, the deadline (the run start plus the
run timeout), the org, the principal and the agent's `egress_domains`.

**When the worker opens it.** Only when the resolved agent has `Bash`, `[sandbox]` is set and the
probe passed. Otherwise `RunSpec` gets `None`, and the tool is the refused tool (§5.6).

**Where.** The open is one more run-start read. It goes after the last lease and shutdown check
(`run.rs:~469`). It races `keeper.is_lost()` and `shutdown`, as the other run-start reads do. After
it returns, the worker checks the lease and shutdown again, before `p.runner.run`. An open error,
a lost lease or a shutdown during the open ends the run before the model is called:

- A lease loss gives `Drop`. A shutdown gives `Shutdown`. An open error gives the outcome of §5.4.
  *Amendment (2026-12-18, follow-up sweep).* If the lease is lost or the shutdown started when an
  open error comes back, the lease loss or the shutdown decides, for every open error.
- On a resuming run, the approval markers are already committed (`run.rs:389-398`). Every one of
  these ends releases the markers, as the shutdown branch at `run.rs:475-479` does. So an approved
  `Bash` call that never ran is not reported as "outcome unknown".

**What `open` does, in order:**

1. `RegisterRun`. As soon as it returns `Ok`, `open` makes the guard (below), before any other
   `await`. From then on, a drop of the future also cleans up.
   *Amendment (2026-12-18, follow-up sweep).* If the result of `RegisterRun` is unknown (the time
   limit, `Unreachable`, `Protocol`, or a drop of the future during the call), `open` starts one
   `UnregisterRun` in the background and does not wait for it. An error code of the sidecar is a
   definite refusal and starts none. If that unregister also fails, or the sidecar handles it
   before the register, the sidecar removes the run at its re-check, when the lease is gone or the
   deadline passed.
2. Make `<workspace_dir>/<run_id>/` with mode 0700, and make `work/` in it with mode 0700. Only
   `work/` is bound into the sandbox, at `/workspace`.
3. Write the CA bundle to `<workspace_dir>/<run_id>/ca-bundle.pem`. Its content is `ca_pem`, then
   the WebPKI roots of the root filesystem. The host reads those roots once at boot, from
   `<rootfs_dir>/etc/ssl/certs/ca-certificates.crt`, with no symlink resolution
   (`openat2` with `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS`), and keeps them in memory. The write
   goes to a temporary file with a unique name (`ca-bundle.pem.<random>.tmp`) in the same
   directory, opened with `O_NOFOLLOW | O_EXCL`. Then `fsync`, then `rename`. The sandbox cannot
   write this file, because it is outside `work/`.
4. Read the description data: the active credentials of the inbox principal (names, host patterns,
   placeholder env names), and the agent's `egress_domains`. These are intersected with
   `[egress].allow_domains`. The data comes from the agent host's own tables. The host never reads
   or opens a seal.
5. Build the env (P§9.2). The placeholder vars go first. Each placeholder name is checked again
   against the rule of P§6.1, and a name that fails, or that is a name of a fixed var, is left out
   with a `warn` line. The fixed vars go last, so they always win:
   - `<NAME>=paigasus-egress-placeholder` for each placeholder;
   - `PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin` and `HOME=/workspace`;
   - `HTTPS_PROXY`, `https_proxy`, `HTTP_PROXY` and `http_proxy`, all `http://127.0.0.1:3128`;
   - `NO_PROXY=` and `no_proxy=`, empty;
   - `SSL_CERT_FILE`, `CURL_CA_BUNDLE`, `GIT_SSL_CAINFO`, `REQUESTS_CA_BUNDLE` and
     `NODE_EXTRA_CA_CERTS`, all `/etc/paigasus/ca-bundle.pem`;
   - `NODE_USE_ENV_PROXY=1`.
6. Build the backend:
   - `OsSandboxBackend::namespaced(work_dir, rootfs_dir)`, with the `fixed_env`.
   - `bind_ro_file(bundle, "/etc/paigasus/ca-bundle.pem")` and
     `bind_ro_file(bundle, "/etc/ssl/certs/ca-certificates.crt")`.
   - The connector (below) and the limits of §5.3.
7. Build the tooling (§5.6).

If a step after step 1 fails, `open` closes (unregister and delete) before it returns the error.

**The connector.** The connector holds a shared state: the registrar, the run's registration
arguments, the current socket path and a `closed` flag. For each connection it does this:

1. If `closed` is set, it returns an error at once.
2. It connects to the current socket path.
3. If the connect fails with `ENOENT` or `ECONNREFUSED` (the sidecar restarted), it re-registers:
   - Only one re-register runs at a time (single flight). Concurrent connections wait for its
     result and then use the new path.
   - At most one re-register each second. A connection inside that interval uses the result of
     the last one.
   - The re-register call has a fixed 5 s limit, below the relay's 10 s.
   - It checks `closed` again before the call and before it stores the result.
   - It writes the new CA bundle with the same unique-name rename. It never makes the run
     directory again: if the directory is gone, the re-register fails.
   - After `refused`, the connector stops for good. Every later connection fails at once.
4. It connects once more to the new path. A second failure is the connect error.

P§9.3 describes what a re-register means for a command that is running.

**`close`, at every end.** The worker calls `close` after the select over `p.runner.run` and the
shutdown, and before every early return that follows it (the lease-loss `Drop` and `Shutdown`
included). `close` does this, in order:

1. Set `closed`. From now on the connector makes no new registration.
2. `UnregisterRun`, with the control time limit. A failure is logged at `warn`. It is not a run
   error: the sidecar removes the run by itself when the lease is gone (§2, A7).
3. Delete `<workspace_dir>/<run_id>` with the removal walk (below), in `spawn_blocking`. A failure
   is logged at `warn`.

**The guard.** The `SandboxRun` holds a `Drop` guard. If the guard drops without `close` (a panic,
or a dropped future), it sets `closed`, gives the removal walk to a blocking task, and spawns the
`UnregisterRun` on the current runtime, if there is one. It logs one `warn` line that says the
guard ran. In a normal run this line never appears.

**The removal walk.** `remove_dir_all` is not enough: a command can `chmod 000` a directory in
`work/`, and the host has no `CAP_DAC_OVERRIDE`. The walk opens each directory with
`openat(O_NOFOLLOW | O_DIRECTORY)`, `fchmod`s it to 0700 before it reads or unlinks its entries,
and never follows a symlink. The owner can always `fchmod` its own directory, so this needs no
capability. `close`, the guard and the startup wipe all use it.

**Disk use.** Nothing in the host limits the size of `work/`. The runbook requires an `emptyDir`
with a `sizeLimit` for `workspace_dir`, or an ephemeral-storage limit on the container (P§10.2,
R6).

**At startup.** When `[sandbox]` is set, the host makes `workspace_dir` if it is missing, with mode
0700. It takes an exclusive `flock` on `<workspace_dir>/.lock` and holds it while the process
runs. If the lock is taken, the boot fails: two processes must not share one `workspace_dir`. It
then deletes, with the removal walk, every directory under it whose name is a UUID (lower case,
with hyphens). It leaves
every other entry, and logs a `warn` line for it. This happens before the worker pool starts.

**The flush path.** `runner.flush` (compaction) never opens a sandbox run. `build_flush_agent`
passes `None`. Its `refuse_all_but_memory` already refuses `Bash` there.

### 5.6 The tool

- `BASH_TOOL_NAME = "Bash"` goes into `KNOWN_TOOLS`. `build_agent` gets a `Bash` arm:
  - With a `SandboxTooling`: the `SandboxBashTool`.
  - With `None` (not configured, the probe failed, or the flush path): a `RefusedTool` with the
    text "the sandbox is not available on this host".
- `RefusedTool` gets a message argument. The flush use passes `FLUSH_REFUSAL`, and the text of the
  flush path does not change.
- `SandboxBashTool` wraps Helikon's `BashTool` and delegates `invoke` to it. Its tier is
  `RiskTier::Destructive`, and its `effect` is the one of `BashTool`. Its description is its own
  (P§6.2):
  - what the tool does;
  - that `/workspace` is empty at the start of each run and is deleted at its end;
  - the credential names with their host patterns, and the placeholder env names;
  - the allowed egress domains.
  A list that is empty says "none". The description never holds a secret, a seal, a socket path
  or a host path.
- The schema is the one of Helikon's `BashTool`.

### 5.7 The probe

- When `[sandbox]` is set, the host runs the probe once at boot. This does not depend on
  `worker.enabled`. It runs after the metrics recorder is installed, and before the worker pool
  starts, when there is one.
- The probe has two parts. Both must pass:
  1. `probe_namespace_mode` with `rootfs_dir` and the default port.
  2. A dry build: the real `NamespaceBuilder::build()`, with the real binds, env and limits, on a
     scratch workspace under `workspace_dir`. It starts no process. It checks that the two bind
     destinations exist as regular files, with no symlinks, in the root filesystem. The scratch
     directory is deleted after the build.
- `probe_namespace_mode` needs a writable temporary directory. The runbook and the container rows
  give the container a writable `/tmp` (an `emptyDir` or a `tmpfs`).
- **Pass:** the gauge `agent_host_sandbox_available` is 1. The host logs one `info` line with
  `proc_available`, `landlock_abi` and `tcp_port_rule`.
- **Fail:** the gauge is 0. The host logs one `error` line with the failed step, the errno, and
  the link `docs/ops/RUNBOOK-agent-host.md#7-the-bash-tool-sandbox`. Every run then gets the
  refused tool. The `detail` of the failure may hold host paths, so it goes into a `debug` line
  only. The host never falls back to an open network.
- **On a target that is not Linux x86_64 or aarch64**, with `[sandbox]` set: the same as a fail.
  The step is `unsupported_platform`. The config stays valid on macOS for development (N6).
- `[sandbox]` not set: the host does not export the gauge, and logs nothing. So the gauge is 0 only
  when the sandbox is configured and does not work.
- The alert `AgentHostSandboxUnavailable` fires when the gauge is 0 for 5 minutes. It goes into the
  agent-host alert rules, with its runbook entry in §4 of the runbook. `repo:observability-drift`
  and `repo:promtool` apply. The gauge name goes into `paigasus-observability/src/names.rs`, its
  registration and the name-list test, and into the metric catalog of the runbook.

### 5.8 The agent API

- `CreateAgent` and `UpdateAgent` refuse `Bash` when `[sandbox]` is not set. The decision uses the
  config, not the probe, so every replica gives the same answer (P§9.3). The alert of §5.7 is the
  operator signal when the config is set and the sandbox does not work.
- The error is `AdminError::FailedPrecondition`, with a new reason
  `ERROR_REASON_SANDBOX_NOT_CONFIGURED` in `contracts/proto/paigasus/common/v1/error.proto`. It maps
  to gRPC `FAILED_PRECONDITION` and HTTP 409, as the other generic precondition reasons do. The
  delivery reason is not reused.
- The check runs on the merged fields of an update, as the policy check does. So an update of an
  agent that already has `Bash`, on a host without `[sandbox]`, is refused. That is intended: the
  agent cannot work on that host.

### 5.9 The root filesystem image

`images/agent-sandbox/Dockerfile`:

- Base: `debian:bookworm-slim`, pinned by digest. The apt sources point to a pinned
  `snapshot.debian.org` date, so the build is the same on each run. It installs `bash`,
  `coreutils`, `curl`, `git` and `ca-certificates`, with no recommends, and cleans the apt lists.
- It makes the directories `/workspace`, `/tmp`, `/dev` and `/proc`. It makes the empty regular
  file `/etc/paigasus/ca-bundle.pem`. `/etc/ssl/certs/ca-certificates.crt` already exists as a
  regular file. Both files must exist, because they are bind destinations.
- `images.yml` builds it and runs a smoke: `curl --version` and `git --version`. The smoke also
  checks that the bind destinations are regular files and that the four directories exist. The
  `pull_request` path filter of `images.yml` gets `images/agent-sandbox/**` and `ops/seccomp/**`.
- It has no release chain (N3).
- The runbook says how to make `rootfs_dir` from it: a Kubernetes image volume, or an init
  container that copies the root filesystem into an `emptyDir`.

### 5.10 The seccomp profile and the runbook

- `ops/seccomp/agent-host-sandbox.json` is the moby default profile at a pinned moby version, plus
  every syscall that the Helikon init calls and that the moby default does not allow without
  `CAP_SYS_ADMIN`. The builder makes that list from the Helikon init source, not from P§10.2. The
  list is at least `unshare`, `clone` with the namespace flags, `mount`, `umount2`, `pivot_root`,
  `mount_setattr` and `sethostname`. The builder also checks the `landlock_*` calls. The file adds
  no capability. Its header records the moby version and, for each added entry, the Helikon call
  site. `ops/seccomp/README.md` says how to update it and how to install it with the Security
  Profiles Operator.
- `docs/ops/RUNBOOK-agent-host.md` gets `## 7. The Bash tool sandbox`. It holds:
  - the content of P§10.2: the containers, the volumes, the pod fields, the seccomp profile, the
    AppArmor setting, the node settings and the platform table;
  - the `workspace_dir` rules: one directory for each process, and a size limit;
  - a writable `/tmp` for the probe;
  - the policy permit for `Bash`, with an example;
  - the credential guidance and key rotation;
  - the incident procedure of P§12.3;
  - an entry for each probe step and each sandbox `HostFault` cause that an operator can fix.
- The error lines of §5.4 and §5.7 link to this section.
- §2 of the runbook gets the gauge. §4 gets the `AgentHostSandboxUnavailable` entry.
- The README rule of P§10.4 already exists (`README.md:1174`). The builder checks that it covers
  MCP clients and leaves it as it is.

### 5.11 The "done when" test (P§11.3)

**The test target.** The test is `rs/crates/services/paigasus-agent-host/tests/sandbox_done_when_pg.rs`.
It is behind `#[cfg(target_os = "linux")]`. A `[[test]]` entry gives it
`required-features = ["sandbox-e2e"]`. The new agent-host feature `sandbox-e2e` turns on
`test-model`. Only the script below turns `sandbox-e2e` on. So the ordinary `:test` task does not
build or run this test. `tests/docker_inventory.rs` gets an explicit entry that keeps this file out
of the general agent-host filter, with that reason.

**The nextest profile.** A new profile `sandbox-e2e` has `retries = 0`, so an intermittent leak
fails the check and is not reported as flaky. It writes its JUnit report to its own path. `ci.yml`
adds that path to its delete and upload steps.

**The Moon target.** `paigasus-agent-host-rs:sandbox-e2e` runs `ci/sandbox-e2e/run.sh`:

1. On a host that is not Linux, the script prints `SKIP` and exits 0.
2. It builds the test binaries into their own `CARGO_TARGET_DIR` (`rs/target/sandbox-e2e`). So no
   other task can overwrite the agent-host binary or the sidecar binary while the test runs.
3. It builds `paigasus-egress-proxy` with the feature `test-harness` (below), in that target dir.
4. It builds the test root filesystem and exports it to a temporary directory. The test root
   filesystem is the `images/agent-sandbox` image plus a hostile helper that a Docker build stage
   compiles on the same base. The script retries a failed image build, as `build_rs_with_retry`
   does.
5. It runs the test with the `sandbox-e2e` nextest profile. Env vars give the test the sidecar
   binary path and the root filesystem path. If either is missing, the test fails.

The target has `mutex: 'heavy-integration'`. Its inputs are explicit, so they must include the
defaults that explicit inputs lose: the agent-host sources and `tests/support/**`,
`paigasus-egress-proxy`, `paigasus-egress-core`, the library crates that the agent host depends
on, `rs/Cargo.lock`, `rs/Cargo.toml`, `rs/.cargo/config.toml`, `rs/rust-toolchain.toml`,
`rs/.config/nextest.toml`, `images/agent-sandbox/**` and `ci/sandbox-e2e/**`. The builder follows
`ci/CLAUDE.md` for every obligation of a new target (`repo:affected-smoke` A6 and A10,
`repo:input-liveness`).

**The gate graph.** `:sandbox-e2e` goes into the `T=(…)` array of `ci.yml` and into the
`ci-targets` block of the root `CLAUDE.md`, identically. `ci.yml` gets a step before `moon ci`
that runs `sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0`. The step goes outside
the lines that check 8f of `repo:actionlint` pins. The test first asserts that the agent host's
gauge is 1. If it is 0, the test fails with a message that names the user-namespace, AppArmor and
Landlock settings of the runner.

**The sidecar's `test-harness` feature.** It does two things. A release build with the feature is
a `compile_error!`, the same as `test-model` in the agent host.

1. **The uid rule.** With the feature, `check_identity` allows the sidecar uid to equal
   `worker_uid`. Uid 0 stays refused. The peer-uid checks of the control socket and the run
   sockets do not change: they pass, because both processes run as the runner user. A unit test
   proves that a build without the feature still refuses the same uid. The container row of §5.12
   keeps the release refusal covered.
2. **The resolver.** The feature reads `EGRESS_PROXY_TEST_RESOLVE` (`host=ip:port`,
   comma-separated). A mapped name gives its address, with the answer port honoured
   (`honours_answer_port` is true). The loopback exception is keyed on the mapped name in the
   resolver: an answer for a mapped name skips the address policy, and every other answer goes
   through it unchanged. An unmapped name gives NXDOMAIN, with no fallback to the system resolver.
   The token endpoint of the `OAuthRefresh` case is a mapped name too.

The test server's CA goes in through each credential's `upstream_ca_pem`, as in production.

**The stack.**

- Postgres through `paigasus-test-docker`, migrated by the agent host.
- The `PermissionsStack` of `tests/support/permissions.rs`: NATS, the gateway stub and the fake
  IAM. A new agent policy fixture permits `Bash`.
- The HTTPS test API. It is the sidecar tests' `HttpsServer`, moved into a shared test-support
  location that both packages can use. It also gets a minimal git smart-HTTP route for
  `git ls-remote`.
- The sidecar as a child process, under `test-harness`, with `worker_uid` equal to the runner uid
  and `HOSTNAME` equal to the agent host's `HOSTNAME`.
- The agent host as a child process with `PAIGASUS_TEST_MODEL_SCRIPT`. Both processes log at
  `TRACE`. The test reads both outputs to their end.
- **The credentials** are made by the test, not through the agent host. The test seals each secret
  with the sidecar's `Seal` call and writes the rows, as the sidecar tests' `credentials.rs` does.
  So no plaintext passes the agent host, and the scan has no excluded window.

**The test secrets.** Each secret is at least 32 bytes. Most use an alphabet that no encoding
changes (letters and digits). One secret has `+`, `/` and `=`, so that the encodings differ from
the plaintext.

**The cases.**

- **Happy path.** `curl https://api.test/whoami` with HTTP/1.1 and with `--http2`, and
  `git ls-remote https://git.test/repo.git`. One run covers `StaticHeader`, one covers `Basic`
  and one covers `OAuthRefresh`. The API answers `200` only with the right credential. One more
  command clears the env and runs `curl --cacert /etc/ssl/certs/ca-certificates.crt`, so the bind
  over the system path is tested too.
- **Hostile commands**, through `Bash`, each with an assertion of how it fails:
  - a `Host` mismatch, an `:authority` mismatch, an absolute-form target, `curl --connect-to`;
  - a connect to `169.254.169.254`;
  - `ls /proc/1/root`, and a connect to the control socket path;
  - `clone(CLONE_NEWUSER)` and an `AF_VSOCK` socket (the hostile helper);
  - `TRACE`;
  - many open connections (below);
  - `chmod 000` on a directory in `/workspace`, and `chmod 0500` on a directory that holds a file.
    After the run, `<workspace_dir>/<run_id>` must be gone. After a restart of the agent host, it
    must still be gone.
- **The connection limit.** The test sets `max_relay_connections = 8`, below the sidecar's 64. A
  command opens 1000 connections. The test asserts that the sidecar never sees more than 8
  concurrent `CONNECT`s for the run, that a parallel command in the same run still connects when
  the others close, and that a second run on the same worker works.
- **The end state.** After each run: the run socket of the run does not exist, the sidecar logged
  `UnregisterRun` before the agent host logged the run commit, `<workspace_dir>/<run_id>` does not
  exist, and no guard `warn` line appeared.
- **A stale workspace.** The test makes a UUID-named directory (with a `chmod 000` subdirectory)
  under `workspace_dir` before the agent host starts. After the start, it is gone.
- **A sidecar restart.** A `Bash` call works. The test kills the sidecar. A `Bash` call during the
  down time fails, and the test asserts that no connection went out (the HTTPS test API recorded
  no request). The test starts the sidecar again. A third `Bash` call in the same run works, with
  the new CA.
- **The scan.** It covers every place of P§11.3:
  - the sandbox env and files: `Bash` commands print `/proc/*/environ` (when `/proc` exists),
    `env`, and every file in `/workspace`, `/tmp` and `/etc/paigasus`, so their output lands in
    `session_event`;
  - the run's rows: `session_event`, `run`, `outbox_message`, `inbox_event`;
  - the permission decision records, as the test's NATS subscription receives them;
  - `credential_token.last_error`;
  - `/metrics` of both processes;
  - the TRACE output of both processes.
  It looks for every secret in plaintext, base64, base64url, URL encoding, the `Basic` encoding
  and the JSON-escaped form of each (`\/`, `\u002b` and the like).
- **The scanner proof.** A unit test of the scanner gives it each encoding of a secret and asserts
  that it finds each one. In the end-to-end test, before the real scan, the test puts one canary
  (not a credential) into each scanned place, and asserts that the scan finds every canary. So a
  place that the scan does not really read makes the test fail.
- **The positive control.** Under `test-model` only, the agent host reads the env var
  `PAIGASUS_TEST_SANDBOX_LEAK_ENV=<NAME>=<value>` once at start. It adds one more fixed env var to
  every sandbox. The positive control is a separate agent-host process with this var set to a
  real secret. The same scan must find the secret, and the test asserts that it does.

**The negative controls** (the project rule "red-first is not proof"). The builder proves each one
once by a mutation and records the result in the PR body:

- No `close` call → the end-state case fails (the guard `warn` line appears, and the order of
  `UnregisterRun` and the commit is wrong).
- No startup wipe → the stale-workspace case fails.
- A plain `remove_dir_all` instead of the removal walk → the `chmod` case fails.
- No relay limit (the default 64) → the connection-limit case fails.
- The CA bundle without `ca_pem` → the happy path fails.
- The fixed vars before the placeholders → a unit test with a placeholder named `HTTPS_PROXY` fails.
- The P§11.5 control for `umount2` belongs to Helikon. It is not repeated here.

### 5.12 The container configuration test (P§11.4)

These are new smoke rows in `ci/images/run.sh` for the `agent-host` image, in `images.yml`.
`images.yml` builds the `agent-sandbox` image first, and gets the same `sysctl` step as `ci.yml`
before these rows. The rows run the agent host as the existing agent-host smoke does (the worker
may be off: the probe does not depend on it). The rows:

1. **Shipped profile.** The agent-host image runs with uid 65532, with
   `--security-opt seccomp=ops/seccomp/agent-host-sandbox.json`, with
   `--security-opt apparmor=unconfined`, with no added capability, with the default masked `/proc`
   and with a `tmpfs` at `/tmp`. `rootfs_dir` is the exported `agent-sandbox` root filesystem,
   mounted read-only. The row asserts that the probe passed (the gauge is 1 on `/metrics`) and
   that the `info` line reports `proc_available=false`.
2. **Docker default seccomp.** The same, without the seccomp option. The row asserts that the
   gauge is 0, that the error line names a namespace step, and that the line has the runbook link.
3. **The sidecar uid.** The existing row (uid 65532 refused) covers this. The builder checks that
   it still runs.

The release image runs the probe itself at boot, so no debug probe build is needed. P§11.4 named
one, but the real binary is the better test. These rows are not a required check (§4.1).

## 6. What is left to the builder

- The names of the port, the handle, the tooling type and the test helpers.
- Where the shared `HttpsServer` goes (a `test-support` module of an existing crate, or a new
  `publish = false` test crate). A new crate brings the obligations in `ci/CLAUDE.md`.
- The language of the hostile helper (C or Rust), as long as it builds in a Docker stage.
- The exact text of the tool description, the refused tool and the error lines.
- The B2 changelog list in the PR body.

## 7. Decided at Gate 1

- Q1. **What a sidecar fault does to the other agents.** §5.4 maps every sidecar fault to
  `HostFault`. That keeps the event: the attempt is not counted (ADR-0028). But the breaker is per
  worker task. So a sidecar that is down for some minutes can pause a worker, and every agent on
  that worker waits, also agents without `Bash`. A completed run resets the count, so a mix of
  agents reduces the effect.
  - **Decided (Sven, Gate 1): keep `HostFault`.** No event is lost. The pause is bounded (600 s at most) and
    the alert of §5.7 or the sidecar's own alerts tell the operator.
  - Alternative: `Transient` with back-off for the affected run only. Other agents are not
    paused, but each attempt is counted, so an outage longer than the retry budget dead-letters
    the events of `Bash` agents.

## 8. Decisions I made (check these at Gate 1)

- D1. No sandbox error is `Deterministic` (§5.4). P§9.3 says "any other error is deterministic".
  But each of these errors comes from the host, the pod or the sidecar, so a deterministic end
  would close the run for good on a short outage or a pod misconfiguration.
- D2. The worker owns the open and close, and keeps the `SandboxRun` (§4.2, §5.5).
- D3. The test starts the real agent-host binary, and reads its stdout for the log scan (§4.3).
- D4. A new sidecar feature `test-harness` (the uid rule and the resolver), a compile error in
  release (§5.11).
- D5. The release image runs the probe in the container test; no debug probe build (§5.12).
- D6. A new error reason `ERROR_REASON_SANDBOX_NOT_CONFIGURED` (§5.8). This is a contracts change,
  so codegen runs for Rust, Python and TypeScript.
- D7. `[sandbox]` on macOS is valid config. The probe reports `unsupported_platform` (§5.7).
- D8. The CA bundle and the workspace live under `<workspace_dir>/<run_id>/`. Only `work/` is
  bound (§5.5).
- D9. The base of the root filesystem image is `debian:bookworm-slim` with a pinned snapshot
  (§5.9).
- D10. The seccomp profile lives at `ops/seccomp/agent-host-sandbox.json` (§5.10).
- D11. The probe has a second part, a dry `build()` (§5.7).
- D12. The connector has single flight, a rate limit, a 5 s limit and a permanent stop after
  `refused` (§5.5).
- D13. The gauge is exported only when `[sandbox]` is set, with a new alert (§5.7).
- D14. `UnknownToolCallsRepeated` becomes deterministic (§5.1).

## 9. The challenge (Stage 2) and what changed

The spec challenger gave "needs rework". Every finding was checked against the code. Each one
below was accepted and is now in the design:

- B: the test broke `:test` and could hide a leak with retries → `required-features`, its own
  profile with `retries = 0` (§5.11).
- B: a `chmod` in the sandbox defeated the cleanup → the removal walk, a hostile case and a
  negative control (§5.5, §5.11).
- B: the sidecar refuses its own uid as `worker_uid` → the `test-harness` uid rule (§5.11, D4).
- M: `RunSpec` took the handle → the worker keeps the `SandboxRun` (§5.5).
- M: the open ignored shutdown, a drop and the approval markers → the open races like the other
  reads, the guard comes first, the markers are released (§5.5).
- M: gaps in the error map → the full table (§5.4).
- M: the connector had no bound → single flight, a rate limit, `closed`, a 5 s limit (§5.5).
- M: the probe did not check the binds → the dry build, and a writable `/tmp` (§5.7).
- M: the seccomp list was incomplete, and `images.yml` had no `sysctl` → §5.10, §5.12.
- M: two negative controls could not fail → new assertions (§5.11).
- M: the scan could pass with nothing scanned → canaries, a scanner test, secrets made outside
  the agent host (§5.11).
- M: no sidecar-restart case → added (§5.11).
- M: a binary race, missing inputs, no mutex → its own target dir, the full input list, the mutex
  (§5.11).
- M: the stack missed NATS and the gateway stub; the resolver could not work on the IP alone →
  `PermissionsStack`, the resolver design (§5.11).
- Minor: the `main` fact, the runner check, one time-limit key, the closed point on
  `bind_ro_file`, the env order, the symlink-free read, the startup lock, `spawn_blocking`, the A7
  wording, the gauge semantics and alert, the new crates, the system-path bind case, and the
  command timeout bound. All are folded in.
- Questions: the empty workspace on a resume is now in the tool description. The credentials are
  sealed through the sidecar. The leak env var is read once for each process. The operator signal
  is the alert. The breaker question is Q1 (§7).

No finding was rejected.

## 10. Changes from revision 1

Revision 2 folds in §9. It also corrects §3 (`main` was already synchronous, and the
`bind_ro_file` question is answered by the Helikon source) and removes the key
`register_timeout_secs`.
