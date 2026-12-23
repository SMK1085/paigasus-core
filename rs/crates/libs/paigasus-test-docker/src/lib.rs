// SPDX-License-Identifier: Apache-2.0

//! The one Docker-skip policy for every container-backed test suite in this workspace (SMA-538,
//! SMA-521). Moved out of `paigasus-iam`'s `tests/support/docker.rs` by SMA-726 (D22), so the
//! gateway's Redis suites use the same policy as IAM's, not a copy.
//!
//! A DEV-ONLY crate: list it under `[dev-dependencies]` only. `repo:iam-docker-policy-single-site`
//! fails if a suite in IAM or the gateway reads `CI` or imports `AsyncRunner` itself instead of
//! calling [`start_or_skip`].
//!
//! With the feature `postgres` the crate also holds the Postgres server that the tests of one crate
//! share ([`postgres`]) and the scan that keeps their SQL apart ([`server_wide_sql`]).
//!
//! Each crate that uses it keeps its own canary (`tests/docker_preflight.rs`), because a skip is
//! silent: nextest discards a passing test's stderr, and Moon discards a passing task's output.

#[cfg(feature = "postgres")]
pub mod postgres;
#[cfg(feature = "postgres")]
pub mod server_wide_sql;

use std::ffi::OsStr;
use std::io::ErrorKind;
use std::time::Duration;
use testcontainers::Image;
use testcontainers::ImageExt;
use testcontainers::bollard::errors::Error as BollardError;
use testcontainers::core::ContainerAsync;
use testcontainers::core::ContainerRequest;
use testcontainers::core::error::{ClientError, TestcontainersError};
use testcontainers::runners::AsyncRunner;
use testcontainers_modules::redis::Redis;

/// How long [`mapped_port`] waits for the container runtime to publish a host-side port mapping.
/// A LOAD BUDGET, not an expectation — it returns on the first success, which on an idle machine
/// is immediate. Matches the 90s ceiling `paigasus-iam`'s `tests/nats_publisher.rs` uses for the same race.
const PORT_READY_BUDGET: Duration = Duration::from_secs(90);

/// What the container runtime reports about a container after a port probe failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerRunState {
    /// The container id.
    pub id: String,
    /// Whether the runtime reports the container as running.
    pub running: bool,
    /// The exit code, when the container has stopped and the runtime reports one.
    pub exit_code: Option<i64>,
}

/// Anything that can report a host-side port for a container port.
///
/// Exists so [`mapped_port`]'s retry loop can be tested without Docker: production code uses the
/// `ContainerAsync<I>` impl below, and `tests/support_docker_retry.rs` substitutes a counter that
/// fails a fixed number of times first.
pub trait PortSource {
    fn host_port(&self, port: u16) -> impl std::future::Future<Output = Result<u16, String>> + Send;

    /// The run state of the container, or `None` when it is not known. [`try_mapped_port`] reads
    /// it after a failed probe: a container that is not running never publishes a port, so the
    /// probe stops at once. The default is `None`, so an implementation written before this
    /// method still compiles and keeps the old behaviour (retry until the budget ends).
    fn run_state(&self) -> impl std::future::Future<Output = Option<ContainerRunState>> + Send {
        async { None }
    }
}

impl<I: Image> PortSource for ContainerAsync<I> {
    async fn host_port(&self, port: u16) -> Result<u16, String> {
        self.get_host_port_ipv4(port).await.map_err(|e| e.to_string())
    }

    async fn run_state(&self) -> Option<ContainerRunState> {
        // An inspect error tells nothing about the state, so the probe keeps its retry.
        let running = self.is_running().await.ok()?;
        let exit_code = if running { None } else { self.exit_code().await.ok().flatten() };
        Some(ContainerRunState {
            id: self.id().to_string(),
            running,
            exit_code,
        })
    }
}

/// The container part of a [`try_mapped_port`] error.
fn describe(state: Option<&ContainerRunState>) -> String {
    match state {
        Some(s) => format!("container {} (running: {}, exit code: {:?})", s.id, s.running, s.exit_code),
        None => "container (state unknown)".to_string(),
    }
}

/// Resolves a container's mapped host port, retrying until the runtime publishes it or `budget`
/// ends. Returns `Err` at once when the runtime reports that the container is not running: a
/// stopped container never publishes a port, so a wait for the budget only delays the failure.
///
/// Use this form when the caller can start a new container on `Err`, for example a retry loop
/// over the container start. The error names the container id, the run state, the exit code and
/// the last probe error.
///
/// Each failed probe also inspects the container, so a failed probe makes 1 or 2 more Docker API
/// calls (the run state, and the exit code of a stopped container). The remaining budget also
/// bounds that inspection. An inspection that does not end in time gives an unknown state, so the
/// deadline check then returns the error.
pub async fn try_mapped_port(src: &impl PortSource, port: u16, what: &str, budget: Duration) -> Result<u16, String> {
    let deadline = std::time::Instant::now() + budget;
    loop {
        let e = match src.host_port(port).await {
            Ok(mapped) => return Ok(mapped),
            Err(e) => e,
        };
        // A Docker inspect has no timeout of its own, so the remaining budget bounds it.
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let state = tokio::time::timeout(remaining, src.run_state()).await.unwrap_or(None);
        if let Some(s) = state.as_ref()
            && !s.running
        {
            return Err(format!("{what}: {} is not running, so port {port} is never published; last error: {e}", describe(Some(s))));
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!("{what}: {} did not publish container port {port} within {budget:?}; last error: {e}", describe(state.as_ref())));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Resolves a container's mapped host port, retrying until the runtime publishes it.
///
/// **Why this is not a bare `get_host_port_ipv4(..).unwrap()`** (which is what it replaced at 11
/// sites): `AsyncRunner::start` returns once the server has logged that it is listening, but the
/// runtime publishes the host-side port mapping independently — an inspect issued in that gap
/// comes back `PortNotExposed`. It is rare for one container and reproducible when the suite
/// races many of them (`paigasus-iam`'s `tests/nats_publisher.rs:46-50` documents the same race).
///
/// This is the FAST failure class of SMA-521: it fails in milliseconds, so a nextest retry
/// budget cannot absorb it — all attempts land inside the same contention burst. Retrying here,
/// where the race actually is, is the fix; the retry budget is the backstop.
///
/// Panics after [`PORT_READY_BUDGET`] so a genuinely missing port still fails loudly. Panics at
/// once when the runtime reports that the container is not running. The panic message is the
/// error of [`try_mapped_port`]. A caller that can start a new container uses that function.
/// Each failed probe also inspects the container, so a failed probe makes 1 or 2 more Docker API
/// calls.
pub async fn mapped_port(src: &impl PortSource, port: u16, what: &str) -> u16 {
    match try_mapped_port(src, port, what, PORT_READY_BUDGET).await {
        Ok(mapped) => mapped,
        Err(e) => panic!("{e}"),
    }
}

/// Why one start of a server container failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartFailure {
    /// The runtime did not publish the host port in time, or the container stopped.
    PortNotPublished(String),
    /// Another server answers on the host port.
    WrongServer(String),
    /// The right server did not accept a connection in time.
    NotReady(String),
}

impl StartFailure {
    /// Whether a new container can help. A new container gets a new host port. A server that is
    /// slow under load is as slow in a new container, so `NotReady` ends the start.
    pub fn needs_new_container(&self) -> bool {
        match self {
            Self::PortNotPublished(_) | Self::WrongServer(_) => true,
            Self::NotReady(_) => false,
        }
    }
}

impl std::fmt::Display for StartFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (kind, cause) = match self {
            Self::PortNotPublished(cause) => ("no host port", cause),
            Self::WrongServer(cause) => ("wrong server on the host port", cause),
            Self::NotReady(cause) => ("server not ready", cause),
        };
        write!(f, "{kind}: {cause}")
    }
}

/// Runs `start` until it succeeds, at most `attempts` times, and only while
/// [`StartFailure::needs_new_container`] holds. It prints the cause of each failed start. The
/// error holds every cause. `start` makes a new container each time and removes it on failure.
pub async fn start_with_retry<T, F, Fut>(what: &str, attempts: usize, mut start: F) -> Result<T, String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, StartFailure>>,
{
    let mut causes = Vec::new();
    loop {
        let failure = match start().await {
            Ok(started) => return Ok(started),
            Err(failure) => failure,
        };
        let cause = format!("{what}: start {} of {attempts} failed: {failure}", causes.len() + 1);
        eprintln!("{cause}");
        causes.push(cause);
        if causes.len() >= attempts || !failure.needs_new_container() {
            return Err(causes.join("\n"));
        }
    }
}

/// Parses a human-typed on/off environment variable: `1`, `true` or `yes`, case-insensitively
/// and ignoring surrounding whitespace. Everything else — including `0`, the empty string and
/// unset — is off.
///
/// Deliberately NOT the presence-based form the adjacent `CI` check uses. `CI` is set by a
/// platform and any value it carries means "in CI"; these two are typed by a human, for whom
/// `PAIGASUS_REQUIRE_DOCKER=0` silently meaning "on" would be a footgun.
///
/// Takes the raw value rather than reading the environment itself so it can be unit-tested
/// without `unsafe { std::env::set_var(..) }` (unsafe under edition 2024) and without assuming
/// anything about process isolation between tests.
pub fn env_flag(raw: Option<&OsStr>) -> bool {
    let Some(v) = raw.and_then(OsStr::to_str) else {
        return false;
    };
    matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
}

/// Whether `raw`, the raw value of the `CI` environment variable, means "in CI".
///
/// Presence-based: a platform sets `CI`, and any value means "in CI", the empty string, `false`
/// and `0` included. This is the rule of [`skip_docker`], [`require_docker`] and
/// [`start_or_skip`]. It takes the raw value so that a unit test needs no `std::env::set_var`.
pub fn ci_flag(raw: Option<&OsStr>) -> bool {
    raw.is_some()
}

/// Whether this process runs in CI, by the rule of [`ci_flag`].
///
/// This crate holds the only read of `CI` in the test code of the scanned crates.
/// `repo:iam-docker-policy-single-site` fails if a suite reads `CI` itself. A suite that needs a
/// CI-only value (for example a looser timing bound on a shared runner) calls this function.
pub fn in_ci() -> bool {
    ci_flag(std::env::var_os("CI").as_deref())
}

/// Whether the caller has explicitly accepted skipping the Docker-backed suites.
///
/// `CI` outranks it: a stray `PAIGASUS_SKIP_DOCKER` in a workflow file must not be able to
/// green a CI run that tested nothing.
pub fn skip_docker() -> bool {
    !in_ci() && env_flag(std::env::var_os("PAIGASUS_SKIP_DOCKER").as_deref())
}

/// Whether a missing daemon must be a hard failure rather than a skip. `CI` implies it.
pub fn require_docker() -> bool {
    in_ci() || env_flag(std::env::var_os("PAIGASUS_REQUIRE_DOCKER").as_deref())
}

/// Whether `e` or anything in its `source()` chain is an [`std::io::Error`] with
/// [`ErrorKind::PermissionDenied`].
///
/// Exists because `hyper_util`'s error keeps the real cause behind `source()` and exposes no
/// accessor for it: `is_connect()` reports only that the failure happened during connect. A
/// docker socket we are not permitted to open fails during connect, and must NOT be treated as
/// "no daemon there" — it is a misconfiguration a developer needs to see.
///
/// Takes `&dyn Error` rather than a concrete type so it is testable:
/// `hyper_util::client::legacy::Error` has no public constructor, so the hyper path itself cannot
/// be unit-tested, but the chain-walking logic can be, and is
/// (`tests/support_docker_policy.rs`).
pub fn source_chain_is_permission_denied(e: &(dyn std::error::Error + 'static)) -> bool {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(err) = cur {
        if let Some(io) = err.downcast_ref::<std::io::Error>()
            && io.kind() == ErrorKind::PermissionDenied
        {
            return true;
        }
        cur = err.source();
    }
    false
}

/// Whether a failed `start()` means the Docker daemon could not be reached at all, as opposed
/// to a container that genuinely failed with a healthy daemon.
///
/// **Classifies by TYPE, never by message text.** An earlier draft of SMA-538 substring-matched
/// the rendered error for markers like `connection refused`, which fails OPEN: bollard's
/// `DockerResponseServerError` interpolates daemon-authored free text into its `Display`, and
/// `async_runner.rs:343-358` pulls an uncached image whenever `create_container` returns 404,
/// so a healthy daemon that cannot reach the registry relays the registry's own
/// `connect: connection refused` and every suite would have skipped with Docker running.
///
/// It also removes any need to know that `client.rs:259` mis-maps a container-START failure to
/// `ClientError::Init`: that error carries a daemon RESPONSE, so it lands on the `false` side
/// structurally.
///
/// **The split, plainly:** `true` means "the daemon never answered" (a raw transport error —
/// socket absent, connection refused/reset/aborted); `false` means "the daemon answered, or we
/// are misconfigured" — including a request timeout. A timeout is deliberately on the `false`
/// (failure) side: it cannot distinguish a daemon that is stalled-but-alive under load from one
/// that never answered at all, and treating it as unreachable would silently skip a real,
/// diagnosable problem. `PAIGASUS_SKIP_DOCKER` is the escape hatch for a genuinely dead
/// `DOCKER_HOST`, not this classifier.
pub fn is_daemon_unreachable(e: &TestcontainersError) -> bool {
    let TestcontainersError::Client(client) = e else {
        // WaitContainer (which carries container LOG output), PortNotExposed, Exec, MissingInfo,
        // Io and Other are all failures of a daemon that answered us.
        return false;
    };

    // EXHAUSTIVE on purpose — no `_` arm. `ClientError` is not `#[non_exhaustive]`, so a
    // testcontainers upgrade that adds a variant becomes a COMPILE ERROR here rather than a
    // silent reclassification. If rustc reports a missing variant, decide which side it belongs
    // on: does it carry a raw transport error, or did the daemon answer?
    let bollard: &BollardError = match client {
        // The daemon never answered — these wrap a raw transport error.
        ClientError::Init(b)
        | ClientError::ListContainers(b)
        | ClientError::CreateContainer(b)
        | ClientError::RemoveContainer(b)
        | ClientError::StartContainer(b)
        | ClientError::StopContainer(b)
        | ClientError::PauseContainer(b)
        | ClientError::UnpauseContainer(b)
        | ClientError::InspectContainer(b)
        | ClientError::CreateNetwork(b)
        | ClientError::InspectNetwork(b)
        | ClientError::ListNetworks(b)
        | ClientError::RemoveNetwork(b)
        | ClientError::InitExec(b)
        | ClientError::InspectExec(b)
        | ClientError::UploadToContainerError(b) => b,

        // The daemon ANSWERED, or we never reached it for a reason of our own making. Never a
        // skip — `PullImage` in particular is where the fail-open lived.
        ClientError::PullImage { .. }
        | ClientError::BuildImage { .. }
        | ClientError::Configuration(_)
        | ClientError::InvalidDockerHost(_)
        | ClientError::PortMapping(_)
        | ClientError::CopyToContainerError(_)
        | ClientError::CopyFromContainerError(_) => return false,
    };

    // The split below is "the daemon never answered" (`true`) vs "the daemon answered, or we
    // are misconfigured" (`false`) — never message text.
    match bollard {
        BollardError::SocketNotFoundError(_) => true,
        // `is_connect()` separates a genuine connect failure from a post-connect protocol error —
        // but it is only `matches!(self.kind, ErrorKind::Connect)` (hyper-util 0.1.20), so it says
        // NOTHING about why the connect failed. EACCES on the docker socket is a connect-phase
        // failure, so `is_connect()` alone would skip on it. That is the same misconfiguration the
        // `IOError` arm below deliberately hard-fails, and this is the path it actually travels:
        // `connect_with_unix` goes through the hyper-util client, not through `IOError`. Hence the
        // source-chain check — without it, "permission denied fails closed" would be true only on
        // a variant nothing reaches (CodeRabbit, SMA-538).
        BollardError::HyperLegacyError { err } => err.is_connect() && !source_chain_is_permission_denied(err),
        // `NotFound` is deliberately absent here, and so is `PermissionDenied`. The genuine
        // missing-socket case is `SocketNotFoundError` above — bollard checks the path first and
        // returns that, never an io `NotFound` (verified empirically, and in bollard 0.20.2's
        // `connect_with_unix`). So an io error reaching this arm did NOT come from an absent
        // socket, and the only kinds that mean "nobody answered" are the connection ones.
        //
        // No producer of `IOError { NotFound }` is known on the reachable paths in bollard 0.20.2
        // — a missing TLS `ca.pem` maps to `CertPathError`, not to this variant, and falls to the
        // catch-all below. That is a reason this arm is right, not a reason to widen it: anything
        // unrecognised must red rather than skip, exactly like the `PermissionDenied` case, which
        // is a client misconfiguration against a perfectly healthy daemon.
        BollardError::IOError { err } => matches!(err.kind(), ErrorKind::ConnectionRefused | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted),
        // Deliberately `false`, not `true`. testcontainers sets a 120s per-request timeout
        // (testcontainers' `bollard_client.rs`) and bollard raises this from a `tokio::time::timeout`
        // wrapped around the whole request — so it fires on a LIVE daemon whose `create_container`
        // merely stalled past 120s under load (`rs/.config/nextest.toml` documents runs stretching
        // to 123.4s under contention). A timeout cannot distinguish "stalled but alive" from "never
        // answered", so it goes on the failure side: `PAIGASUS_SKIP_DOCKER` is the recourse for a
        // genuinely blackholed `DOCKER_HOST`, not a silent skip that hides a real slowdown.
        BollardError::RequestTimeoutError => false,
        // NOT exhaustive here, unlike the match above: several bollard variants are
        // `#[cfg(feature = ...)]`-gated (ssl_providerless, websocket, http, ssh, pipe), so an
        // exhaustive match would stop compiling whenever a feature toggles anywhere in the
        // workspace. `false` fails CLOSED — an unrecognised bollard error reds, never skips.
        // Notably this is where `DockerResponseServerError` lands.
        _ => false,
    }
}

/// The SINGLE definition of what happens when a container will not start (SMA-538).
///
/// Ordered rules, first match wins:
///   1. `Ok` -> `Some(node)`
///   2. `CI` present -> panic. Docker is mandatory in CI, and `CI` outranks
///      `PAIGASUS_SKIP_DOCKER` so no workflow-file env var can green a run that tested nothing.
///   3. `PAIGASUS_SKIP_DOCKER` on -> skip. The escape hatch for a Docker Hub rate limit or a
///      daemon restart; it outranks REQUIRE because it is the recourse of last resort.
///   4. `PAIGASUS_REQUIRE_DOCKER` on -> panic.
///   5. daemon unreachable -> skip.
///   6. otherwise -> panic. A container that failed with a REACHABLE daemon is a real failure,
///      not a reason to skip (AC 2).
///
/// A skip emits `SKIP[docker-unavailable] {what}: {e}` on stderr. That line is discarded by
/// nextest on the passing path (`success-output` defaults to `never`) and again by Moon
/// (`buffer-only-failure`), which is exactly why each consuming crate has a
/// `tests/docker_preflight.rs` canary: it turns a Docker-less run into one loud red instead of a
/// run of quiet passes.
pub async fn start_or_skip<T, I>(image: T, what: &str) -> Option<ContainerAsync<I>>
where
    T: Into<ContainerRequest<I>> + Send,
    I: Image,
{
    match image.start().await {
        Ok(node) => Some(node),
        Err(e) => {
            if in_ci() {
                panic!("{what}: Docker is required in CI: {e}");
            }
            if skip_docker() {
                eprintln!("SKIP[docker-unavailable] {what}: {e}");
                return None;
            }
            if require_docker() {
                panic!("{what}: PAIGASUS_REQUIRE_DOCKER is set and Docker is unusable: {e}");
            }
            if is_daemon_unreachable(&e) {
                eprintln!("SKIP[docker-unavailable] {what}: {e}");
                return None;
            }
            panic!("{what}: the Docker daemon is reachable but the container failed to start, which is a real failure, not a reason to skip. Set PAIGASUS_SKIP_DOCKER=1 to skip anyway: {e}");
        }
    }
}

/// An ephemeral Redis plus its connection URL — the shape six suites each hand-rolled.
pub async fn start_redis_or_skip(what: &str) -> Option<(ContainerAsync<Redis>, String)> {
    let node = start_or_skip(Redis::default(), what).await?;
    let port = mapped_port(&node, 6379, "redis").await;
    Some((node, format!("redis://127.0.0.1:{port}")))
}

/// An ephemeral Redis of a pinned image `tag`, plus its URL (SMA-677 D22). `start_redis_or_skip`
/// keeps `Redis::default()`, so IAM's tests keep the image they use today (A13); the gateway pins
/// `6.2-alpine` (the stated minimum) and `7.4-alpine` (the version kind runs) with this one. The
/// skip-versus-fail decision is `start_or_skip`'s, unchanged.
pub async fn start_redis_image_or_skip(tag: &str, what: &str) -> Option<(ContainerAsync<Redis>, String)> {
    let node = start_or_skip(Redis::default().with_tag(tag), what).await?;
    let port = mapped_port(&node, 6379, "redis").await;
    Some((node, format!("redis://127.0.0.1:{port}")))
}
