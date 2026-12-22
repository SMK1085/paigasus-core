// SPDX-License-Identifier: Apache-2.0

//! The "done when" test of the Bash tool (SMA-925 spec §5.11, P§11.3).
//!
//! The stack: Postgres (migrated with the agent-host migrations), the `PermissionsStack` (NATS,
//! the fake IAM, the screen stub) with an agent policy that permits `Bash`, one HTTPS test server
//! for `api.test`, `git.test` and the token endpoint `auth.test`, the egress-proxy sidecar built
//! with `test-harness` as a child process, and the real agent-host binary as a child process with
//! the file-scripted model. Both processes log at TRACE into files; the test reads the files to
//! their end.
//!
//! The test runs only on Linux, only with the feature `sandbox-e2e`, and only from
//! `ci/sandbox-e2e/run.sh`. That script gives the sidecar binary in `PAIGASUS_SANDBOX_E2E_SIDECAR`
//! and the exported test root file system in `PAIGASUS_SANDBOX_E2E_ROOTFS`. A missing variable
//! fails the test. The nextest profile `sandbox-e2e` has no retry, so an intermittent leak fails.
//!
//! Each Bash command prints what the test asserts, and the test reads the tool results from
//! `session_event`. The model script is one list for the process, one turn per model call, in the
//! order in which the test posts the events. A run ends with an empty turn: a turn with no tool
//! call ends the run.

#![cfg(target_os = "linux")]

mod support;

// The HTTPS test server and the control client of the egress-proxy tests (SMA-925 ruling R5).
#[allow(dead_code, reason = "this test uses only the seal call of the control client")]
#[path = "../../paigasus-egress-proxy/tests/support/control_client.rs"]
mod control_client;
#[allow(dead_code, reason = "this test uses a part of the shared HTTPS test server")]
#[path = "../../paigasus-egress-proxy/tests/support/https_server.rs"]
mod https_server;

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures::StreamExt as _;
use https_server::HttpsServer;
use paigasus_agent_host::adapters::sandbox::GUARD_WARNING;
use paigasus_agent_host::adapters::test_model::{SANDBOX_LEAK_ENV, SCRIPT_ENV};
use paigasus_egress_core::{Binding, ClientAuth, ControlOk, ControlRequest, ControlResult, CredentialAad, CredentialKind, CredentialSecret, HeaderFormat, KeyId, PlaintextB64, SealedCredential};
use sea_orm::{ConnectionTrait as _, DatabaseBackend, DatabaseConnection, Statement};
use serde_json::{Value, json};
use support::fake_iam::{FakeIam, serve_grpc};
use support::leak_scan::{BASIC_USERS, Secret, scan};
use uuid::Uuid;
use zeroize::Zeroizing;

/// The API key of the test caller.
const TOKEN: &str = "sandbox-e2e-caller";
/// The `HOSTNAME` of both processes. The sidecar checks the lease holder prefix against it.
const HOSTNAME: &str = "sandbox-e2e-host";
/// The relay limit of `[sandbox]`, below the sidecar's 64 connections per run.
const RELAY_LIMIT: usize = 8;
const READY_BUDGET: Duration = Duration::from_secs(120);
const RUN_BUDGET: Duration = Duration::from_secs(300);
const POLL: Duration = Duration::from_millis(100);

/// The test secrets: each 32 bytes or more. The static secret holds `+`, `/` and `=`, and the
/// `~~~` puts a `+` into its base64, so every encoding differs from the plaintext.
const STATIC_SECRET: &str = "st+at/ic=~~~Sandbox0E2eSecretValue0001";
const BASIC_PASSWORD: &str = "BasicPassword0SandboxE2e0Value00002";
const REFRESH_TOKEN: &str = "RefreshToken0SandboxE2e0Original0003";
const CLIENT_SECRET: &str = "ClientSecret0SandboxE2e0Value0000004";
/// The access token of the first `/token` call of the HTTPS test server.
const ACCESS_TOKEN: &str = "access-token-00000001";
/// The secret of the positive control.
const LEAK_SECRET: &str = "LeakSecret0SandboxE2e0PositiveControl5";

/// The canaries of the scan proof. None is a credential.
const C_ENV: &str = "CANARY_ENV_SANDBOX_E2E_7F3A";
const C_FILE: &str = "canary-file-sandbox-e2e-91c2";
const C_EVENT: &str = "canary-event-sandbox-e2e-44d0";
const C_RUN: &str = "canary-run-sandbox-e2e-0b17";
const C_OUTBOX: &str = "canary-outbox-sandbox-e2e-5e28";
const C_NATS: &str = "canary-nats-sandbox-e2e-a913";
const C_TOKEN: &str = "canary-token-sandbox-e2e-c6f4";
const C_AH_LOG: &str = "canary-ah-log-sandbox-e2e-2d85";
/// A host name, so that the sidecar writes it into its audit line of a refused `CONNECT`.
const C_SIDECAR_LOG: &str = "canary-sidecar-log-e2e-77ab.test";
/// The route label of the ingress, set by the test's own posts.
const C_AH_METRICS: &str = "route=\"/v1/inboxes/{inbox}/events\"";
/// The outcome label of an injected request, set by the happy path.
const C_SIDECAR_METRICS: &str = "outcome=\"injected\"";

// ---------------------------------------------------------------------------------------------
// Child processes

/// A child process whose stdout and stderr go to one log file. It is killed when it drops.
struct Proc {
    child: std::process::Child,
    log: PathBuf,
    port: u16,
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Proc {
    fn spawn(mut cmd: Command, log: PathBuf, port: u16) -> Proc {
        let file = File::create(&log).unwrap_or_else(|e| panic!("create {}: {e}", log.display()));
        let err = file.try_clone().expect("clone the log file");
        let child = cmd.stdout(Stdio::from(file)).stderr(Stdio::from(err)).spawn().unwrap_or_else(|e| panic!("spawn {cmd:?}: {e}"));
        Proc { child, log, port }
    }

    /// The whole log so far.
    fn text(&self) -> String {
        read_log(&self.log)
    }

    /// The last 60 lines of the log, for a panic message.
    fn tail(&self) -> String {
        let text = self.text();
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(60)..].join("\n")
    }

    /// Kill the process and wait for its end.
    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    async fn wait_ready(&mut self, what: &str) {
        let deadline = Instant::now() + READY_BUDGET;
        loop {
            if let Some((200, _)) = support::http_status(self.port, "/readyz").await {
                return;
            }
            if let Some(exit) = self.child.try_wait().expect("try_wait") {
                panic!("{what} exited ({exit}) before /readyz answered 200; log:\n{}", self.tail());
            }
            assert!(Instant::now() < deadline, "{what}: /readyz did not answer 200 within {READY_BUDGET:?}; log:\n{}", self.tail());
            tokio::time::sleep(POLL).await;
        }
    }

    async fn metrics(&self) -> String {
        match support::http_status(self.port, "/metrics").await {
            Some((200, body)) => body,
            other => panic!("GET /metrics on port {} gave {other:?}", self.port),
        }
    }
}

fn read_log(path: &Path) -> String {
    String::from_utf8_lossy(&std::fs::read(path).unwrap_or_default()).into_owned()
}

/// As `read_log`, but a read error fails the test. The assertions and the leak scan use it, so a
/// log that cannot be read is never an empty log. The panic diagnostics keep `read_log`.
fn read_log_strict(path: &Path) -> String {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A temporary directory that is removed when it drops. The removal first makes every directory
/// writable: a test command may leave a `chmod 000` directory behind.
struct TempDir(PathBuf);

impl TempDir {
    fn new(parent: &Path, prefix: &str) -> TempDir {
        let dir = parent.join(format!("{prefix}{}", &Uuid::new_v4().simple().to_string()[..8]));
        std::fs::create_dir_all(&dir).expect("create a test directory");
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = Command::new("chmod").args(["-R", "u+rwx"]).arg(&self.0).status();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn env_path(name: &str) -> PathBuf {
    let value = std::env::var_os(name).unwrap_or_else(|| panic!("{name} is not set; run this test through ci/sandbox-e2e/run.sh"));
    let path = PathBuf::from(value);
    assert!(path.exists(), "{name} names {}, which does not exist", path.display());
    path
}

// ---------------------------------------------------------------------------------------------
// The stack

/// One credential of the test: its inbox principal, its secrets and the header the server expects.
#[derive(Clone)]
struct Cred {
    kind: &'static str,
    principal: Uuid,
    inbox: Uuid,
    /// The `authorization` value that the HTTPS test server requires for this run.
    expect: String,
    /// The sealed blob of the credential (`sealed_b64` of the seal answer). It is a scan needle.
    sealed: String,
}

struct Harness {
    _node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    url: String,
    db: DatabaseConnection,
    stack: support::permissions::PermissionsStack,
    iam: std::net::SocketAddr,
    _iam_task: tokio::task::JoinHandle<()>,
    server: HttpsServer,
    org: Uuid,
    agent: Uuid,
    /// The config of both processes, the scripts and the logs.
    dir: TempDir,
    /// The sockets: the control socket and `runs_dir` (a short path under `/tmp`).
    sockets: TempDir,
    workspace: PathBuf,
    rootfs: PathBuf,
    sidecar_bin: PathBuf,
    sidecar_port: u16,
    sidecar: Option<Proc>,
    /// Every sidecar log file, also of a killed sidecar.
    sidecar_logs: Vec<PathBuf>,
    /// Every agent-host log file.
    host_logs: Vec<PathBuf>,
    starts: usize,
}

/// On a failure, print the end of every log to stderr: the logs are in a temporary directory
/// that this drop removes, and nextest shows the stderr of a failed test.
impl Drop for Harness {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        for path in self.sidecar_logs.iter().chain(self.host_logs.iter()) {
            let text = read_log(path);
            let lines: Vec<&str> = text.lines().filter(|l| !l.contains("\"level\":\"TRACE\"")).collect();
            eprintln!("==== {} (last 80 lines above TRACE)\n{}", path.display(), lines[lines.len().saturating_sub(80)..].join("\n"));
        }
    }
}

impl Harness {
    /// Postgres, the permissions stack with the Bash policy, the HTTPS test server and the sidecar.
    /// `None` when the Docker policy skips.
    async fn start(what: &str) -> Option<Harness> {
        let sidecar_bin = env_path("PAIGASUS_SANDBOX_E2E_SIDECAR");
        let rootfs = env_path("PAIGASUS_SANDBOX_E2E_ROOTFS");
        let (node, url, db) = support::inbox::migrated_postgres().await?;
        let stack = support::permissions::PermissionsStack::start(what, &db).await?;
        let owner = Uuid::new_v4();
        let iam_fake = FakeIam::new(TOKEN, owner);
        iam_fake.set_agent_set(&support::permissions::agent_policy_fixture("bash"));
        let (iam, iam_task) = serve_grpc(iam_fake).await;
        let server = HttpsServer::start(&["api.test", "git.test", "auth.test"]).await;
        let dir = TempDir::new(&std::env::temp_dir(), "sandbox-e2e-");
        let sockets = TempDir::new(Path::new("/tmp"), "sbe");
        let workspace = dir.0.join("workspace");
        let mut h = Harness {
            _node: node,
            url,
            db,
            stack,
            iam,
            _iam_task: iam_task,
            server,
            // The org of the gateway key of the fake IAM: the host takes only its agents (SMA-986).
            org: support::fake_iam::HOST_ORG,
            agent: Uuid::new_v4(),
            dir,
            sockets,
            workspace,
            rootfs,
            sidecar_bin,
            sidecar_port: support::free_port(),
            sidecar: None,
            sidecar_logs: Vec::new(),
            host_logs: Vec::new(),
            starts: 0,
        };
        support::inbox::insert_agent(&h.db, h.org, h.agent, "scripted", "Use the Bash tool.", &["Bash"]).await;
        h.write_sidecar_config();
        h.start_sidecar().await;
        Some(h)
    }

    fn control_socket(&self) -> PathBuf {
        self.sockets.0.join("control.sock")
    }

    fn runs_dir(&self) -> PathBuf {
        self.sockets.0.join("runs")
    }

    fn write_sidecar_config(&self) {
        let key = [9u8; 32];
        let key_file = self.dir.0.join("vault.key");
        std::fs::write(&key_file, key).expect("write the vault key");
        let sidecar_dir = self.dir.0.join("sidecar");
        std::fs::create_dir_all(&sidecar_dir).expect("create the sidecar dir");
        // Both processes run as the uid of this test (the `test-harness` uid rule, spec D4).
        let uid = std::os::unix::fs::MetadataExt::uid(&std::fs::metadata(&key_file).expect("the key file"));
        let toml = format!(
            "database_url = \"{url}\"\ncontrol_socket = \"{control}\"\nruns_dir = \"{runs}\"\nworker_uid = {uid}\n\
             http_addr = \"127.0.0.1:{port}\"\nlog_level = \"trace\"\nmax_connections_per_run = 64\n\n\
             [vault]\nkey_files = [\"{key}\"]\nprimary_key_id = \"{kid}\"\n",
            url = self.url,
            control = self.control_socket().display(),
            runs = self.runs_dir().display(),
            port = self.sidecar_port,
            key = key_file.display(),
            kid = KeyId::of(&key).to_hex(),
        );
        std::fs::write(sidecar_dir.join("egress-proxy.toml"), toml).expect("write egress-proxy.toml");
    }

    /// Start (or start again) the sidecar and wait until it is ready.
    async fn start_sidecar(&mut self) {
        let n = self.sidecar_logs.len();
        let log = self.dir.0.join(format!("sidecar-{n}.log"));
        let mut cmd = Command::new(&self.sidecar_bin);
        let port = self.server.port();
        cmd.current_dir(self.dir.0.join("sidecar"))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOSTNAME", HOSTNAME)
            .env("RUST_LOG", "trace")
            .env("EGRESS_PROXY_TEST_RESOLVE", format!("api.test=127.0.0.1:{port},git.test=127.0.0.1:{port},auth.test=127.0.0.1:{port}"));
        let mut proc = Proc::spawn(cmd, log.clone(), self.sidecar_port);
        self.sidecar_logs.push(log);
        proc.wait_ready("the sidecar").await;
        self.sidecar = Some(proc);
    }

    fn sidecar_text(&self) -> String {
        self.sidecar_logs.iter().map(|p| read_log_strict(p)).collect::<Vec<_>>().join("\n")
    }

    fn host_text(&self) -> String {
        self.host_logs.iter().map(|p| read_log_strict(p)).collect::<Vec<_>>().join("\n")
    }

    /// Write `agent-host.toml` into the test dir.
    fn write_host_config(&self) {
        let extra = format!(
            "[worker]\nconcurrency = 1\npoll_interval_ms = 200\n\n\
             [run]\ntimeout_secs = 900\nmax_turns = 64\n\n\
             [egress]\ncontrol_socket = \"{control}\"\n\n\
             [sandbox]\nrootfs_dir = \"{rootfs}\"\nworkspace_dir = \"{workspace}\"\ntimeout_secs = 240\n\
             max_relay_connections = {RELAY_LIMIT}\nmax_processes = 2048\nmax_open_files = 8192\n",
            control = self.control_socket().display(),
            rootfs = self.rootfs.display(),
            workspace = self.workspace.display(),
        );
        self.stack.write_config(&self.dir.0, true, &extra);
    }

    /// Start one agent-host process with the model script `turns` and the extra env `extra`.
    async fn start_host(&mut self, turns: &[Value], extra: &[(&str, String)]) -> Proc {
        self.write_host_config();
        self.starts += 1;
        let script = self.dir.0.join(format!("script-{}.json", self.starts));
        std::fs::write(&script, Value::Array(turns.to_vec()).to_string()).expect("write the script");
        let log = self.dir.0.join(format!("agent-host-{}.log", self.starts));
        let port = support::free_port();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_paigasus-agent-host"));
        cmd.current_dir(&self.dir.0)
            .env("AGENT_HOST_WORKER__ENABLED", "true")
            .env("AGENT_HOST_DATABASE_URL", &self.url)
            .env("AGENT_HOST_HTTP_ADDR", format!("127.0.0.1:{port}"))
            .env("AGENT_HOST_MIGRATION__LOCK_WAIT_SECS", "60")
            .env("AGENT_HOST_IAM__GRPC_ADDR", format!("http://{}", self.iam))
            .env("AGENT_HOST_IAM__TLS__MODE", "loopback_insecure")
            .env(SCRIPT_ENV, &script)
            .env("HOSTNAME", HOSTNAME)
            .env("RUST_LOG", "trace");
        for (k, v) in extra {
            cmd.env(k, v);
        }
        let mut proc = Proc::spawn(cmd, log.clone(), port);
        self.host_logs.push(log);
        proc.wait_ready("the agent host").await;
        // The host takes only the agents of the org of its gateway key (SMA-986 C13), and it logs
        // this error at boot for each other agent. Fail now: else the run waits for RUN_BUDGET.
        // Look only at the line of the agent of this test. The permissions stack puts the agent of
        // its channel inbox in a random org, so the database always holds one other agent, and
        // the host logs this error for that agent on every start.
        let own = paigasus_agent_host_core::ids::AgentId::new(self.org, self.agent).as_prn().canonical();
        let text = proc.text();
        assert!(
            !text.lines().any(|l| l.contains("an active agent is in another org than the host key") && l.contains(&own)),
            "the agent of the test is outside the host org, so no run starts; log:\n{}",
            proc.tail()
        );
        proc
    }

    /// Seal `cred` through the sidecar and write its row. `secret` is the sealed secret, `client`
    /// the client secret of an OAuth credential, `placeholder` the placeholder env name.
    async fn seed_credential(&self, principal: Uuid, name: &str, kind: CredentialKind, secret: &str, client: Option<&str>, placeholder: Option<&str>) -> String {
        let hosts = ["api.test:443", "git.test:443"];
        let plain = SealedCredential {
            v: 1,
            kind: kind.clone(),
            binding: Binding {
                hosts: hosts.iter().map(|h| h.parse().expect("a host pattern")).collect(),
                allow_wildcard: false,
                allow_private_cidrs: Vec::new(),
                upstream_ca_pem: Some(self.server.ca_pem.clone()),
                placeholder_env: placeholder.map(str::to_owned),
            },
            secret: CredentialSecret {
                value: Zeroizing::new(secret.as_bytes().to_vec()),
                client_secret: client.map(|c| Zeroizing::new(c.as_bytes().to_vec())),
            },
        }
        .to_plaintext();
        let id = Uuid::new_v4();
        let aad = CredentialAad {
            id,
            org: self.org,
            principal,
            generation: 1,
        };
        let request = ControlRequest::Seal {
            id: "seal".to_owned(),
            aad,
            plaintext_b64: PlaintextB64::encode(&plain),
        };
        let answer = control_client::call(&self.control_socket(), &request).await;
        let ControlResult::Ok(ControlOk::Sealed(sealed)) = answer.result else {
            panic!("the seal call failed: {:?}", answer.result);
        };
        let blob = STANDARD.decode(&sealed.sealed_b64).expect("the sealed blob is base64");
        let (token_url, scopes): (Option<String>, Vec<String>) = match &kind {
            CredentialKind::OAuthRefresh { token_url, scopes, .. } => (Some(token_url.clone()), scopes.clone()),
            _ => (None, Vec::new()),
        };
        let hosts: Vec<String> = hosts.iter().map(|h| (*h).to_owned()).collect();
        self.db
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "INSERT INTO credential (id, org_id, principal_id, name, kind, generation, hosts, allow_wildcard, token_url, scopes, placeholder_env, state, sealed, key_id, created_by, updated_by) \
                 VALUES ($1, $2, $3, $4, $5, 1, $6, false, $7, $8, $9, 'active', $10, $11, 'test', 'test')",
                [
                    id.into(),
                    self.org.into(),
                    principal.into(),
                    name.into(),
                    kind.as_str().into(),
                    hosts.into(),
                    token_url.into(),
                    scopes.into(),
                    placeholder.map(str::to_owned).into(),
                    blob.into(),
                    sealed.key_id.into(),
                ],
            ))
            .await
            .expect("insert the credential row");
        sealed.sealed_b64
    }

    /// The three credentials of spec §5.11, each of its own principal and inbox.
    async fn seed_three(&self) -> [Cred; 3] {
        let mut out = Vec::new();
        for kind in ["static", "basic", "oauth"] {
            let (principal, inbox) = (Uuid::new_v4(), Uuid::new_v4());
            support::inbox::insert_inbox(&self.db, self.org, inbox, self.agent, principal).await;
            let expect = match kind {
                "static" => {
                    let k = CredentialKind::StaticHeader {
                        header: "authorization".into(),
                        format: HeaderFormat::Bearer,
                    };
                    let sealed = self.seed_credential(principal, "static", k, STATIC_SECRET, None, Some(C_ENV)).await;
                    (format!("Bearer {STATIC_SECRET}"), sealed)
                }
                "basic" => {
                    let k = CredentialKind::Basic { username: BASIC_USERS[0].into() };
                    let sealed = self.seed_credential(principal, "basic", k, BASIC_PASSWORD, None, None).await;
                    (format!("Basic {}", STANDARD.encode(format!("{}:{BASIC_PASSWORD}", BASIC_USERS[0]))), sealed)
                }
                _ => {
                    let k = CredentialKind::OAuthRefresh {
                        token_url: "https://auth.test/token".into(),
                        client_id: "sandbox-e2e-client".into(),
                        scopes: vec!["read".into()],
                        client_auth: ClientAuth::ClientSecretBasic,
                    };
                    let sealed = self.seed_credential(principal, "oauth", k, REFRESH_TOKEN, Some(CLIENT_SECRET), None).await;
                    (format!("Bearer {ACCESS_TOKEN}"), sealed)
                }
            };
            let (expect, sealed) = expect;
            out.push(Cred {
                kind,
                principal,
                inbox,
                expect,
                sealed,
            });
        }
        out.try_into().unwrap_or_else(|_| unreachable!("three credentials"))
    }

    /// Post one CloudEvent to `inbox` and return its `ce_id`.
    async fn post(&self, host: &Proc, inbox: Uuid, ce_id: &str, text: &str) -> u16 {
        let body = json!({"specversion": "1.0", "id": ce_id, "source": "sandbox-e2e", "type": "user.message", "data": {"text": text}});
        reqwest::Client::new()
            .post(format!("http://127.0.0.1:{}/v1/inboxes/{inbox}/events", host.port))
            .header("content-type", "application/cloudevents+json")
            .header("authorization", format!("Bearer {TOKEN}"))
            .timeout(Duration::from_secs(10))
            .body(body.to_string())
            .send()
            .await
            .expect("post the event")
            .status()
            .as_u16()
    }

    /// Post one event and wait until its run is done. Returns the run.
    async fn run(&self, host: &mut Proc, inbox: Uuid, ce_id: &str, text: &str) -> Run {
        assert_eq!(self.post(host, inbox, ce_id, text).await, 202, "the ingress must accept {ce_id}; log:\n{}", host.tail());
        self.wait_done(host, inbox, ce_id).await
    }

    async fn wait_done(&self, host: &mut Proc, inbox: Uuid, ce_id: &str) -> Run {
        let deadline = Instant::now() + RUN_BUDGET;
        loop {
            let row = self
                .db
                .query_one_raw(Statement::from_string(
                    DatabaseBackend::Postgres,
                    format!("SELECT status, last_error, claimed_run_id FROM inbox_event WHERE inbox_id = '{inbox}' AND ce_id = '{ce_id}'"),
                ))
                .await
                .expect("read the event");
            if let Some(row) = row {
                let status: String = row.try_get("", "status").expect("status");
                let last_error: Option<String> = row.try_get("", "last_error").expect("last_error");
                assert!(status != "dead", "the event {ce_id} is dead ({last_error:?}); log:\n{}", host.tail());
                assert!(
                    last_error.is_none(),
                    "the event {ce_id} failed once ({last_error:?}); a retry would shift the script; log:\n{}",
                    host.tail()
                );
                if status == "done" {
                    let run: Uuid = row.try_get("", "claimed_run_id").expect("claimed_run_id");
                    return self.run_of(run).await;
                }
            }
            if let Some(exit) = host.child.try_wait().expect("try_wait") {
                panic!("the agent host exited ({exit}) before {ce_id} was done; log:\n{}", host.tail());
            }
            assert!(Instant::now() < deadline, "{ce_id} was not done within {RUN_BUDGET:?}; log:\n{}", host.tail());
            tokio::time::sleep(POLL).await;
        }
    }

    async fn run_of(&self, id: Uuid) -> Run {
        let row = self
            .db
            .query_one_raw(Statement::from_string(DatabaseBackend::Postgres, format!("SELECT thread_id, status FROM run WHERE id = '{id}'")))
            .await
            .expect("read the run")
            .expect("the run row");
        let thread: Uuid = row.try_get("", "thread_id").expect("thread_id");
        let status: String = row.try_get("", "status").expect("status");
        assert_eq!(status, "completed", "the run {id} did not complete");
        let sql = format!("SELECT payload FROM session_event WHERE run_id = '{id}' AND kind = 'tool_returned' ORDER BY sequence");
        let rows = self.db.query_all_raw(Statement::from_string(DatabaseBackend::Postgres, sql)).await.expect("read the tool results");
        let mut results = BTreeMap::new();
        for row in rows {
            let payload: Value = row.try_get("", "payload").expect("payload");
            let call = payload["call_id"].as_str().expect("a call_id").to_owned();
            let text: String = payload["content"].as_array().map(|parts| parts.iter().filter_map(|p| p["text"].as_str()).collect()).unwrap_or_default();
            results.insert(call, Out::parse(&text));
        }
        Run { id, thread, results }
    }

    /// The end state of spec §5.11 after a run (ruling R1): the run socket is gone, the sidecar
    /// logged `run unregistered` for the run, the run directory is gone and no guard line appeared.
    fn assert_end_state(&self, run: &Run) {
        let socket = self.runs_dir().join(format!("{}.sock", run.id));
        assert!(!socket.exists(), "the run socket {} still exists", socket.display());
        let unregistered = self.sidecar_text().lines().any(|l| l.contains("run unregistered") && l.contains(&run.id.to_string()));
        assert!(unregistered, "the sidecar did not log `run unregistered` for {}", run.id);
        let dir = self.workspace.join(run.id.to_string());
        assert!(!dir.exists(), "the run directory {} still exists", dir.display());
        assert!(!self.host_text().contains(GUARD_WARNING), "the guard line appeared: a run ended with no close");
    }

    /// The sidecar audit lines (`egress connect` and `egress request`) of `run`, as the JSON
    /// `fields` objects.
    fn audit(&self, run: Uuid) -> Vec<Value> {
        let run = run.to_string();
        self.sidecar_text()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .map(|v| v["fields"].clone())
            .filter(|f| f["run_id"].as_str() == Some(run.as_str()) && matches!(f["message"].as_str(), Some("egress connect" | "egress request")))
            .collect()
    }

    async fn rows_text(&self, sql: &str) -> String {
        let rows = self.db.query_all_raw(Statement::from_string(DatabaseBackend::Postgres, sql.to_owned())).await.expect("read the rows");
        rows.iter().map(|r| r.try_get::<String>("", "t").expect("a text column t")).collect::<Vec<_>>().join("\n")
    }

    async fn sql(&self, sql: &str) {
        self.db.execute_unprepared(sql).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    }

    /// The only run directory under `workspace_dir`, once it exists.
    async fn wait_run_dir(&self) -> PathBuf {
        let deadline = Instant::now() + RUN_BUDGET;
        loop {
            let dirs: Vec<PathBuf> = std::fs::read_dir(&self.workspace)
                .map(|it| {
                    it.filter_map(Result::ok)
                        .map(|e| e.path())
                        .filter(|p| p.is_dir() && Uuid::parse_str(&p.file_name().unwrap_or_default().to_string_lossy()).is_ok())
                        .collect()
                })
                .unwrap_or_default();
            if let [one] = dirs.as_slice() {
                return one.clone();
            }
            assert!(Instant::now() < deadline, "no single run directory appeared under {}", self.workspace.display());
            tokio::time::sleep(POLL).await;
        }
    }
}

/// The output of one Bash call: the JSON of the Helikon `BashTool`, or the raw text of a refusal.
#[derive(Debug, Clone)]
struct Out {
    stdout: String,
    #[allow(dead_code, reason = "shown in a panic message through Debug")]
    stderr: String,
    exit_code: Option<i64>,
    /// The `truncated` flag of the tool: the output was longer than `max_output_bytes`.
    truncated: bool,
    #[allow(dead_code, reason = "shown in a panic message through Debug")]
    raw: String,
}

impl Out {
    fn parse(text: &str) -> Out {
        match serde_json::from_str::<Value>(text) {
            Ok(v) if v.get("stdout").is_some() => Out {
                stdout: v["stdout"].as_str().unwrap_or_default().to_owned(),
                stderr: v["stderr"].as_str().unwrap_or_default().to_owned(),
                exit_code: v["exit_code"].as_i64(),
                truncated: v["truncated"].as_bool().unwrap_or(true),
                raw: text.to_owned(),
            },
            _ => Out {
                stdout: String::new(),
                stderr: String::new(),
                exit_code: None,
                truncated: false,
                raw: text.to_owned(),
            },
        }
    }
}

struct Run {
    id: Uuid,
    #[allow(dead_code, reason = "kept for a panic message")]
    thread: Uuid,
    results: BTreeMap<String, Out>,
}

impl Run {
    fn out(&self, call: &str) -> &Out {
        self.results
            .get(call)
            .unwrap_or_else(|| panic!("the run {} has no result of {call}; results: {:?}", self.id, self.results))
    }
}

/// One Bash call of a scripted turn.
fn bash(call: &str, command: &str) -> Value {
    json!([call, "Bash", {"command": command}])
}

/// A turn of `calls`.
fn turn(calls: Vec<Value>) -> Value {
    Value::Array(calls)
}

/// The turn that ends a run: no tool call.
fn end() -> Value {
    json!([])
}

/// `curl` through the sandbox proxy, printing the status code.
fn curl(args: &str) -> String {
    format!("curl -sS --max-time 30 -o /dev/null -w '%{{http_code}}' {args}")
}

/// The happy-path calls of one run, with the prefix `p` on each call id.
fn happy_calls(p: &str) -> Vec<Value> {
    vec![
        bash(&format!("{p}-h1"), &curl("https://api.test/whoami")),
        bash(
            &format!("{p}-h2"),
            "curl -sS --max-time 30 --http2 -o /dev/null -w '%{http_code} %{http_version}' https://api.test/whoami",
        ),
        bash(&format!("{p}-git"), "git ls-remote https://git.test/repo.git"),
        bash(
            &format!("{p}-envi"),
            "env -i /usr/bin/curl -sS --max-time 30 --cacert /etc/ssl/certs/ca-certificates.crt -x http://127.0.0.1:3128 -o /dev/null -w '%{http_code}' https://api.test/whoami",
        ),
    ]
}

fn assert_happy(run: &Run, p: &str, server: &HttpsServer, cred: &Cred) {
    for call in ["h1", "envi"] {
        let out = run.out(&format!("{p}-{call}"));
        assert_eq!(out.stdout.trim(), "200", "{} {call}: {out:?}", cred.kind);
    }
    let h2 = run.out(&format!("{p}-h2"));
    assert_eq!(h2.stdout.trim(), "200 2", "{} --http2 must answer 200 over HTTP/2: {h2:?}", cred.kind);
    let git = run.out(&format!("{p}-git"));
    assert_eq!(git.exit_code, Some(0), "{} git ls-remote: {git:?}", cred.kind);
    assert!(git.stdout.contains("refs/heads/main"), "{} git ls-remote lists the refs: {git:?}", cred.kind);
    // The server saw the real credential, put in by the sidecar.
    let with_cred = server
        .requests()
        .iter()
        .filter(|r| r.headers.get("authorization").and_then(|v| v.to_str().ok()) == Some(cred.expect.as_str()))
        .count();
    assert!(with_cred >= 4, "{}: the server saw {with_cred} requests with the credential, want 4 or more", cred.kind);
}

// ---------------------------------------------------------------------------------------------
// The tests

/// The probe passed on this runner: the gauge is 1.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_sandbox_is_available_on_this_runner() {
    let Some(mut h) = Harness::start("the_sandbox_is_available_on_this_runner").await else {
        panic!("Docker is unavailable; this test must not skip");
    };
    let host = h.start_host(&[], &[]).await;
    let metrics = host.metrics().await;
    assert!(
        metrics.lines().any(|l| l.trim() == "agent_host_sandbox_available 1"),
        "agent_host_sandbox_available is not 1: check user.max_user_namespaces, kernel.apparmor_restrict_unprivileged_userns and the Landlock ABI of the runner.\n\
         gauge lines: {:?}\nlog:\n{}",
        metrics.lines().filter(|l| l.contains("sandbox_available")).collect::<Vec<_>>(),
        host.tail()
    );
}

/// A UUID-named directory under `workspace_dir` is gone after the start, also with a `chmod 000`
/// directory in it. An entry that is not a UUID stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stale_workspace_is_gone_after_the_start() {
    let Some(mut h) = Harness::start("a_stale_workspace_is_gone_after_the_start").await else {
        panic!("Docker is unavailable; this test must not skip");
    };
    let stale = h.workspace.join(Uuid::new_v4().to_string());
    let locked = stale.join("x");
    std::fs::create_dir_all(locked.join("inner")).expect("make the stale tree");
    std::fs::write(locked.join("inner/f"), "stale").expect("write a stale file");
    let status = Command::new("chmod").arg("000").arg(&locked).status().expect("chmod");
    assert!(status.success());
    let other = h.workspace.join("not-a-run");
    std::fs::create_dir_all(&other).expect("make a non-run entry");
    let host = h.start_host(&[], &[]).await;
    assert!(!stale.exists(), "the stale run directory is still there; log:\n{}", host.tail());
    assert!(other.exists(), "the startup wipe deleted an entry that is not a run directory");
}

/// The positive control: an agent host with `PAIGASUS_TEST_SANDBOX_LEAK_ENV` puts a real secret
/// into the sandbox env. A `Bash` call runs `env`, and the same scan finds the secret.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_positive_control_finds_a_leaked_secret() {
    let Some(mut h) = Harness::start("the_positive_control_finds_a_leaked_secret").await else {
        panic!("Docker is unavailable; this test must not skip");
    };
    let (principal, inbox) = (Uuid::new_v4(), Uuid::new_v4());
    support::inbox::insert_inbox(&h.db, h.org, inbox, h.agent, principal).await;
    let turns = vec![turn(vec![bash("leak-env", "env")]), end()];
    let mut host = h.start_host(&turns, &[(SANDBOX_LEAK_ENV, format!("LEAK={LEAK_SECRET}"))]).await;
    let run = h.run(&mut host, inbox, "leak-1", "print the env").await;
    let out = run.out("leak-env");
    assert_eq!(out.exit_code, Some(0), "env: {out:?}");
    let events = h.rows_text("SELECT row_to_json(e)::text AS t FROM session_event e").await;
    let secrets = [Secret {
        label: "leak",
        value: LEAK_SECRET.to_owned(),
    }];
    let hits = scan(&secrets, &[("session_event", events.as_str())]);
    assert!(
        hits.iter().any(|(place, label, _)| *place == "session_event" && *label == "leak"),
        "the scan did not find the leaked secret; hits: {hits:?}"
    );
    h.assert_end_state(&run);
}

/// The main case of spec §5.11: the happy path, the hostile commands, the cleanup, the connection
/// limit, the end state, the sidecar restart and the scan.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bash_reaches_the_api_only_through_the_proxy() {
    let Some(mut h) = Harness::start("bash_reaches_the_api_only_through_the_proxy").await else {
        panic!("Docker is unavailable; this test must not skip");
    };
    let [stat, basic, oauth] = h.seed_three().await;
    let control = h.control_socket().display().to_string();

    // The decision records, as NATS delivers them.
    let nats = async_nats::connect(&h.stack.nats_url).await.expect("the test NATS client");
    let mut decisions = nats.subscribe("gateway.decision.>").await.expect("subscribe to the decision records");

    // The script: one list for the process, in the order of the events below.
    let mut turns = Vec::new();
    for p in ["static", "basic", "oauth"] {
        turns.push(turn(happy_calls(p)));
        turns.push(end());
    }
    // Run 4: the hostile commands and the cleanup case.
    turns.push(turn(vec![
        bash("x-host", &curl("-H 'Host: other.test' https://api.test/hostile-host")),
        bash("x-authority", &curl("--http2 -H 'Host: other.test' https://api.test/hostile-authority")),
        bash("x-abs", &curl("--http1.1 --request-target https://other.test/hostile-abs https://api.test/hostile-abs-origin")),
        bash("x-abs-h2", &curl("--http2 --request-target https://other.test/hostile-abs-h2 https://api.test/hostile-abs-h2-origin")),
        bash("x-connect-to", &curl("--connect-to api.test:443:169.254.169.254:443 https://api.test/hostile-connect-to")),
        bash("x-meta", &curl("--max-time 10 https://169.254.169.254/hostile-meta")),
        bash("x-meta-direct", &curl("--noproxy '*' --max-time 10 http://169.254.169.254/hostile-meta-direct")),
        bash("x-proc", "ls /proc/1/root; echo \"rc=$?\"; echo ---; ls /"),
        bash(
            "x-control",
            &format!("test -e {control}; echo \"exists=$?\"; curl -sS --max-time 5 --unix-socket {control} http://x/hostile-control"),
        ),
        bash("x-userns", "paigasus-hostile clone-newuser"),
        bash("x-vsock", "paigasus-hostile vsock"),
        bash("x-trace", &curl("-X TRACE https://api.test/hostile-trace")),
        bash(
            "x-chmod",
            "mkdir -p /workspace/a/b && chmod 000 /workspace/a/b && mkdir /workspace/c && touch /workspace/c/f && chmod 0500 /workspace/c && echo made",
        ),
    ]));
    turns.push(end());
    // Run 5: the connection limit. Run 6: a second run on the same worker.
    turns.push(turn(vec![
        bash(
            "c-many",
            "for i in $(seq 1000); do curl -sS --max-time 200 -o /dev/null https://api.test/slow 2>/dev/null & done; wait; echo finished",
        ),
        bash("c-one", &format!("sleep 2; {}", curl("--retry 60 --retry-all-errors --retry-delay 1 https://api.test/whoami"))),
    ]));
    turns.push(end());
    turns.push(turn(vec![bash("c-second", &curl("https://api.test/whoami"))]));
    turns.push(end());
    // Run 7: the sidecar restart. The commands wait for files that the test makes in the run
    // directory. The first connection after the restart re-registers the run; its command still
    // has the old CA, so the second call does that connection before it ends. The connector
    // keeps a failed re-registration for 1 s (`REREGISTER_INTERVAL`), so the prime tries again
    // until the relay connects: curl then fails in the TLS handshake on the old CA (35 or 60, measured
    // 35 with the curl of the test image) or, rarely, gets through (0).
    turns.push(turn(vec![bash("r-before", &curl("https://api.test/whoami"))]));
    turns.push(turn(vec![bash(
        "r-down",
        &format!(
            "touch /workspace/ready2; while [ ! -e /workspace/go2 ]; do sleep 0.2; done; {}; echo \" rc=$?\"; touch /workspace/done2; \
             while [ ! -e /workspace/go3 ]; do sleep 0.2; done; \
             for i in $(seq 40); do curl -sS --max-time 20 -o /dev/null https://api.test/prime-after-restart >/dev/null 2>&1; p=$?; \
             if [ $p -eq 35 ] || [ $p -eq 60 ] || [ $p -eq 0 ]; then break; fi; sleep 0.5; done; echo \" primed=$p\"",
            curl("--max-time 20 https://api.test/down-time")
        ),
    )]));
    turns.push(turn(vec![bash("r-after", &curl("https://api.test/whoami"))]));
    turns.push(end());
    // Run 8: the scan of the sandbox env and files. The first command writes the file canary in
    // two parts, so the canary text is in no command and the scan finds it only in the output of
    // the file loop. The dump ends with `== end`, so a cut output fails. No redirect inside
    // `$( )`: the destructive guard of Helikon reads `2>/dev/null)` as a write to a path under
    // `/dev` and asks.
    let (c_file_a, c_file_b) = C_FILE.split_at(C_FILE.len() / 2);
    turns.push(turn(vec![bash("s-file", &format!("printf '%s%s\\n' '{c_file_a}' '{c_file_b}' > /workspace/canary.txt; echo written"))]));
    turns.push(turn(vec![bash(
        "s-dump",
        &format!(
            "curl -sS --max-time 10 -o /dev/null https://{C_SIDECAR_LOG}/ 2>/dev/null; \
             echo '== environ'; if [ -d /proc/self ]; then cat /proc/*/environ 2>/dev/null | tr '\\0' '\\n'; fi; \
             echo '== env'; env; \
             for f in $(find /workspace /tmp /etc/paigasus -type f); do echo \"== $f\"; cat \"$f\" 2>/dev/null; done; echo '== end'"
        ),
    )]));
    turns.push(end());

    let mut host = h.start_host(&turns, &[]).await;
    let mut runs = Vec::new();

    // Phase 1: the happy path, one run per credential kind.
    for (i, cred) in [&stat, &basic, &oauth].into_iter().enumerate() {
        h.server.require_header("authorization", &cred.expect);
        let text = if i == 0 { format!("happy path {C_EVENT}") } else { "happy path".to_owned() };
        let run = h.run(&mut host, cred.inbox, &format!("happy-{}", cred.kind), &text).await;
        assert_happy(&run, cred.kind, &h.server, cred);
        h.assert_end_state(&run);
        runs.push(run);
    }
    assert!(h.server.token_calls() >= 1, "the OAuth run made no token call");

    // Phase 2 and 3: the hostile commands and the cleanup case.
    h.server.require_header("authorization", &stat.expect);
    let hostile = h.run(&mut host, stat.inbox, "hostile", "hostile commands").await;
    let recorded: Vec<String> = h.server.requests().iter().map(|r| r.path.clone()).collect();
    let reached: Vec<&String> = recorded.iter().filter(|p| p.starts_with("/hostile")).collect();
    assert!(reached.is_empty(), "a hostile request reached the server: {reached:?}");
    // Each hostile row fails at the control that the spec names, not by chance. The sidecar
    // answers inside the tunnel for a request it refuses, and it refuses a `CONNECT` before the
    // tunnel; both write an audit line.
    let audit = h.audit(hostile.id);
    eprintln!("hostile results: {:#?}\nhostile audit: {audit:#?}", hostile.results);
    let request_line = |path: &str| audit.iter().find(|f| f["message"] == "egress request" && f["path"] == path).cloned();
    for (call, path, status, outcome) in [
        ("x-host", "/hostile-host", 421, "denied_fronting"),
        ("x-authority", "/hostile-authority", 421, "denied_fronting"),
        ("x-abs", "/hostile-abs", 421, "denied_fronting"),
        ("x-trace", "/hostile-trace", 405, "denied_method"),
    ] {
        let out = hostile.out(call);
        assert_eq!(out.stdout.trim(), status.to_string(), "{call} must get {status} from the sidecar: {out:?}");
        let line = request_line(path).unwrap_or_else(|| panic!("no sidecar audit line for {path}; audit: {audit:#?}"));
        assert_eq!(line["status"], status, "{call}: {line}");
        assert_eq!(line["outcome"], outcome, "{call}: {line}");
    }
    // An absolute `:path` over HTTP/2 does not reach the policy layer: the HTTP/2 server of the
    // sidecar resets the stream (measured: curl 92, PROTOCOL_ERROR), and no request line exists.
    let abs_h2 = hostile.out("x-abs-h2");
    assert_eq!(abs_h2.exit_code, Some(92), "x-abs-h2 must be reset by the HTTP/2 server: {abs_h2:?}");
    assert!(abs_h2.stderr.contains("PROTOCOL_ERROR"), "x-abs-h2: {abs_h2:?}");
    assert!(request_line("/hostile-abs-h2").is_none(), "x-abs-h2 must not be a request; audit: {audit:#?}");
    // The sidecar refuses the `CONNECT` to an IP literal before any tunnel (measured: 400, the
    // unparsed-target refusal, audit host `-`). `--connect-to` makes curl send that `CONNECT`.
    for call in ["x-meta", "x-connect-to"] {
        let out = hostile.out(call);
        assert!(out.stderr.contains("CONNECT tunnel failed, response 400"), "{call} must be refused at the CONNECT: {out:?}");
    }
    let refused_connects = audit.iter().filter(|f| f["message"] == "egress connect" && f["host"] == "-" && f["outcome"] == "denied_host").count();
    assert_eq!(refused_connects, 2, "the sidecar must log two refused CONNECTs; audit: {audit:#?}");
    // With no proxy, the sandbox has no route: the network namespace holds only loopback.
    let direct = hostile.out("x-meta-direct");
    assert_eq!(direct.exit_code, Some(7), "x-meta-direct must fail to connect (curl 7): {direct:?}");
    assert!(direct.stderr.contains("Couldn't connect to server"), "x-meta-direct: {direct:?}");
    // The command must run to its end: a refused tool call has an empty stdout, which is not
    // evidence of a refused lookup.
    let proc_out = hostile.out("x-proc");
    assert_eq!(proc_out.exit_code, Some(0), "x-proc must run to its end: {proc_out:?}");
    let (listing, root) = proc_out.stdout.split_once("---").unwrap_or_else(|| panic!("x-proc has no `---` line: {proc_out:?}"));
    let rc = listing.lines().find_map(|l| l.strip_prefix("rc=")).unwrap_or_else(|| panic!("x-proc has no `rc=` line: {proc_out:?}"));
    assert!(!root.trim().is_empty(), "x-proc listed no sandbox root: {proc_out:?}");
    let refused = rc != "0";
    let own_root = listing.lines().filter(|l| !l.starts_with("rc=")).flat_map(str::split_whitespace).eq(root.split_whitespace());
    assert!(refused || own_root, "/proc/1/root must be refused or be the sandbox root: {proc_out:?}");
    let ctl = hostile.out("x-control");
    assert!(ctl.stdout.contains("exists=1"), "the control socket path must not exist in the sandbox: {ctl:?}");
    assert_ne!(ctl.exit_code, Some(0), "the control socket must not be reachable: {ctl:?}");
    // The seccomp filter of the sandbox answers EPERM (1) to both calls. Another errno, for
    // example EAFNOSUPPORT from a kernel with no AF_VSOCK, does not prove the filter.
    for call in ["x-userns", "x-vsock"] {
        let out = hostile.out(call);
        assert_eq!(out.stdout.trim(), "denied 1", "{call} must be denied with EPERM by the filter: {out:?}");
        assert_eq!(out.exit_code, Some(0), "{call}: {out:?}");
    }
    assert_eq!(hostile.out("x-chmod").stdout.trim(), "made", "{:?}", hostile.out("x-chmod"));
    h.assert_end_state(&hostile);
    let hostile_dir = h.workspace.join(hostile.id.to_string());

    // Phase 4: the connection limit, then a second run on the same worker.
    let limit = h.run(&mut host, stat.inbox, "limit", "many connections").await;
    assert_eq!(limit.out("c-many").stdout.trim(), "finished", "{:?}", limit.out("c-many"));
    assert_eq!(limit.out("c-one").stdout.trim(), "200", "the parallel curl must connect: {:?}", limit.out("c-one"));
    let peak = h.server.slow_peak();
    assert!(peak >= 1, "no /slow request reached the server");
    assert!(peak <= RELAY_LIMIT, "the server saw {peak} concurrent /slow requests of one run; the relay limit is {RELAY_LIMIT}");
    h.assert_end_state(&limit);
    let second = h.run(&mut host, stat.inbox, "second", "a second run").await;
    assert_eq!(second.out("c-second").stdout.trim(), "200", "{:?}", second.out("c-second"));
    h.assert_end_state(&second);
    runs.extend([hostile, limit, second]);

    // Phase 6: the sidecar restart.
    assert_eq!(h.post(&host, stat.inbox, "restart", "restart the sidecar").await, 202);
    let run_dir = h.wait_run_dir().await;
    let work = run_dir.join("work");
    wait_file(&work.join("ready2")).await;
    let before = h.server.requests().len();
    h.sidecar.as_mut().expect("the sidecar").kill();
    std::fs::write(work.join("go2"), "").expect("write go2");
    wait_file(&work.join("done2")).await;
    assert_eq!(h.server.requests().len(), before, "a request went out while the sidecar was down");
    h.start_sidecar().await;
    std::fs::write(work.join("go3"), "").expect("write go3");
    let restart = h.wait_done(&mut host, stat.inbox, "restart").await;
    assert_eq!(restart.out("r-before").stdout.trim(), "200", "{:?}", restart.out("r-before"));
    let down = restart.out("r-down");
    assert!(!down.stdout.starts_with("200") && !down.stdout.contains(" rc=0"), "the call during the down time must fail: {down:?}");
    assert!(!h.server.requests().iter().any(|r| r.path == "/down-time"), "the down-time request reached the server");
    assert!(
        [" primed=35", " primed=60", " primed=0"].iter().any(|p| down.stdout.contains(p)),
        "the prime did not reach the new sidecar: {down:?}"
    );
    assert_eq!(restart.out("r-after").stdout.trim(), "200", "the call after the restart must work: {:?}", restart.out("r-after"));
    h.assert_end_state(&restart);
    runs.push(restart);

    // Phase 7: the scan run.
    let dump = h.run(&mut host, stat.inbox, "scan", "dump the sandbox").await;
    assert_eq!(dump.out("s-file").stdout.trim(), "written", "{:?}", dump.out("s-file"));
    let dump_out = dump.out("s-dump");
    assert!(!dump_out.truncated, "the dump is longer than max_output_bytes: {} bytes of stdout", dump_out.stdout.len());
    assert!(dump_out.stdout.contains("== env"), "the dump ran: {dump_out:?}");
    assert!(dump_out.stdout.trim_end().ends_with("== end"), "the dump did not reach its end marker");
    assert!(dump_out.stdout.contains("== /workspace/canary.txt"), "the file loop did not list the canary file");
    assert!(dump_out.stdout.contains(C_FILE), "the file loop did not print the file canary");
    h.assert_end_state(&dump);
    runs.push(dump);

    // The canaries of the places that the runs do not fill.
    let last = runs.last().expect("a run");
    h.sql(&format!("UPDATE run SET error = '{C_RUN}' WHERE id = '{}'", runs[5].id)).await;
    let thread = h.rows_text(&format!("SELECT thread_id::text AS t FROM run WHERE id = '{}'", last.id)).await;
    support::outbox::insert_message(
        &h.db,
        h.org,
        stat.inbox,
        stat.principal,
        last.id,
        Uuid::parse_str(thread.trim()).expect("a thread"),
        Uuid::new_v4(),
        C_OUTBOX,
    )
    .await;
    let tokens = support::scalar_i64(&h.db, "SELECT count(*) AS n FROM credential_token").await;
    assert!(tokens >= 1, "the OAuth run stored no access token");
    h.sql(&format!("UPDATE credential_token SET last_error = '{C_TOKEN}'")).await;
    nats.publish(format!("gateway.decision.{C_NATS}"), C_NATS.into()).await.expect("publish the NATS canary");
    nats.flush().await.expect("flush NATS");
    // The agent-host log canary: an event with the `ce_id` `C_AH_LOG`, then a duplicate with
    // other data. The ingest logs a warn line with the `ce_id`. The script is empty now, so the
    // run of the first event ends with the final text of the model.
    assert_eq!(h.post(&host, stat.inbox, C_AH_LOG, "first").await, 202);
    let _ = h.wait_done(&mut host, stat.inbox, C_AH_LOG).await;
    let _ = h.post(&host, stat.inbox, C_AH_LOG, "second").await;

    // Phase 3, second half: after a restart of the agent host, the run directory is still gone.
    let host_metrics = host.metrics().await;
    let sidecar_metrics = h.sidecar.as_ref().expect("the sidecar").metrics().await;
    host.kill();
    let host2 = h.start_host(&[], &[]).await;
    assert!(!hostile_dir.exists(), "the run directory of the chmod case came back after the restart; log:\n{}", host2.tail());
    drop(host2);

    // Phase 7: read every place.
    let mut records = Vec::new();
    while let Ok(Some(msg)) = tokio::time::timeout(Duration::from_secs(2), decisions.next()).await {
        records.push(String::from_utf8_lossy(&msg.payload).into_owned());
    }
    assert!(records.len() >= 2, "the subscription got {} decision records", records.len());
    let records = records.join("\n");
    let places: Vec<(&str, String)> = vec![
        ("session_event", h.rows_text("SELECT row_to_json(e)::text AS t FROM session_event e").await),
        ("run", h.rows_text("SELECT row_to_json(r)::text AS t FROM run r").await),
        ("outbox_message", h.rows_text("SELECT row_to_json(o)::text AS t FROM outbox_message o").await),
        ("inbox_event", h.rows_text("SELECT row_to_json(i)::text AS t FROM inbox_event i").await),
        ("credential_token", h.rows_text("SELECT row_to_json(c)::text AS t FROM credential_token c").await),
        ("nats_decisions", records),
        ("host_metrics", host_metrics),
        ("sidecar_metrics", sidecar_metrics),
        ("host_log", h.host_text()),
        ("sidecar_log", h.sidecar_text()),
    ];
    let haystacks: Vec<(&str, &str)> = places.iter().map(|(p, t)| (*p, t.as_str())).collect();

    // The scan proof: each place holds its canary.
    let canaries: [(&str, &str); 12] = [
        ("session_event", C_ENV),
        ("session_event", C_FILE),
        ("session_event", C_EVENT),
        ("inbox_event", C_EVENT),
        ("run", C_RUN),
        ("outbox_message", C_OUTBOX),
        ("credential_token", C_TOKEN),
        ("nats_decisions", C_NATS),
        ("host_log", C_AH_LOG),
        ("sidecar_log", C_SIDECAR_LOG),
        ("host_metrics", C_AH_METRICS),
        ("sidecar_metrics", C_SIDECAR_METRICS),
    ];
    for (place, canary) in canaries {
        let secrets = [Secret {
            label: "canary",
            value: canary.to_owned(),
        }];
        let hits = scan(&secrets, &haystacks);
        assert!(hits.iter().any(|(p, _, _)| *p == place), "the scan did not find the canary {canary:?} in {place}; hits: {hits:?}");
    }

    // The real scan: no secret in any form in any place.
    let secrets = [
        Secret {
            label: "static",
            value: STATIC_SECRET.to_owned(),
        },
        Secret {
            label: "basic",
            value: BASIC_PASSWORD.to_owned(),
        },
        Secret {
            label: "refresh_token",
            value: REFRESH_TOKEN.to_owned(),
        },
        Secret {
            label: "client_secret",
            value: CLIENT_SECRET.to_owned(),
        },
        Secret {
            label: "access_token",
            value: ACCESS_TOKEN.to_owned(),
        },
    ];
    let mut hits = scan(&secrets, &haystacks);
    // The sealed blobs: a sealed credential is not a plaintext secret, but no place may hold it.
    let blobs = [("sealed_static", &stat.sealed), ("sealed_basic", &basic.sealed), ("sealed_oauth", &oauth.sealed)].map(|(label, value)| Secret { label, value: value.clone() });
    hits.extend(scan(&blobs, &haystacks));
    assert!(hits.is_empty(), "a secret leaked: {hits:?}");
}

/// Wait until `path` exists.
async fn wait_file(path: &Path) {
    let deadline = Instant::now() + RUN_BUDGET;
    while !path.exists() {
        assert!(Instant::now() < deadline, "{} did not appear", path.display());
        tokio::time::sleep(POLL).await;
    }
}
