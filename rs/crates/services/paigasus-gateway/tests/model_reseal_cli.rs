// SPDX-License-Identifier: Apache-2.0

//! `paigasus-gateway model-credentials reseal` (SMA-994 § 5.5, SMA-1045 § 8): the built binary against
//! the fake IAM and the fake agent host. The operator removes the old private key when the command
//! exits with 0, so these tests show that no row, cursor or answer of a store is lost on the way.

mod support;

use std::collections::HashMap;
use std::io::Write;
use std::process::{Command, Stdio};

use paigasus_model_seal::{
    AgentCredentialAad, CredentialAad, KeyId, KeyRing, ScopeRef, UsageExportAad, open, open_agent_credential, open_usage_export, seal, seal_agent_credential, seal_usage_export,
};
use paigasus_proto::paigasus::agents::v1 as agents_pb;
use paigasus_proto::paigasus::iam::v1 as pb;
use support::agent_host::{AgentResealCall, FakeAgentHost};
use support::model_iam::{FakeModelIam, ResealCall, Scripted, org_prn, project_prn, team_prn};
use support::usage_export_iam::FakeExportIam;
use tempfile::TempDir;
use tonic::{Code, Status};
use tonic_types::{ErrorDetails, StatusExt};
use uuid::Uuid;
use zeroize::Zeroizing;

const ORG: Uuid = Uuid::from_u128(0x0a);
const TEAM: Uuid = Uuid::from_u128(0x31);
const PROJECT: Uuid = Uuid::from_u128(0x41);
const OLD: u8 = 1;
const NEW: u8 = 2;
const GENERATION: i64 = 4;
/// Long enough for a loaded CI host.
const LONG_MS: u64 = 10_000;
const OPERATOR: &str = "Bearer operator-token";
const AGENT_OPERATOR: &str = "Bearer agent-operator-token";

type ExportLists = Vec<Scripted<pb::ListUsageExportResealCandidatesResponse>>;
type ExportWrites = Vec<Scripted<pb::ResealUsageExportTargetResponse>>;
type Lists = Vec<Scripted<pb::ListResealCandidatesResponse>>;
type Writes = Vec<Scripted<pb::ResealModelCredentialResponse>>;
type AgentLists = Vec<Scripted<agents_pb::ListExternalAgentCredentialsToResealResponse>>;
type AgentWrites = Vec<Scripted<agents_pb::ResealExternalAgentCredentialResponse>>;

fn ring(seeds: &[u8]) -> KeyRing {
    KeyRing::new(seeds.iter().map(|s| Zeroizing::new([*s; 32])).collect()).expect("a ring")
}

fn key_id(seed: u8) -> KeyId {
    ring(&[seed]).ids()[0]
}

/// The secret of each test credential.
const SECRET: &str = "canary-secret";

/// A candidate with the id `n`, sealed to the old key.
fn row(n: u128, scope: ScopeRef, provider: pb::ModelProvider, base_url: Option<&str>) -> pb::ResealCandidate {
    let id = Uuid::from_u128(n);
    let blob = seal(ring(&[OLD]).public_key(&key_id(OLD)).expect("a key"), &aad(id, scope, GENERATION, provider, base_url), SECRET).expect("a seal");
    pb::ResealCandidate {
        credential_id: id.to_string(),
        scope_prn: match scope {
            ScopeRef::Org => org_prn(ORG),
            ScopeRef::Team(id) => team_prn(ORG, id),
            ScopeRef::Project(id) => project_prn(ORG, id),
        },
        provider: provider as i32,
        base_url: base_url.map(str::to_owned),
        generation: GENERATION,
        sealed: Some(pb::SealedSource { blob: blob.into() }),
    }
}

fn org_row(n: u128) -> pb::ResealCandidate {
    row(n, ScopeRef::Org, pb::ModelProvider::Openai, None)
}

fn aad(credential_id: Uuid, scope: ScopeRef, generation: i64, provider: pb::ModelProvider, base_url: Option<&str>) -> CredentialAad<'_> {
    CredentialAad {
        org: ORG,
        scope,
        credential_id,
        generation,
        provider: match provider {
            pb::ModelProvider::Anthropic => "anthropic",
            pb::ModelProvider::Openai => "openai",
            pb::ModelProvider::OpenaiCompatible => "openai_compatible",
            pb::ModelProvider::Unspecified => panic!("no provider"),
        },
        base_url,
    }
}

/// A page of an IAM that seals to the new key.
fn page(candidates: Vec<pb::ResealCandidate>, next_cursor: &str) -> pb::ListResealCandidatesResponse {
    pb::ListResealCandidatesResponse {
        recipient_key_id: key_id(NEW).as_bytes().to_vec().into(),
        candidates,
        next_cursor: next_cursor.to_owned(),
    }
}

fn list(rows: Vec<pb::ResealCandidate>) -> Scripted<pb::ListResealCandidatesResponse> {
    Scripted::Answer(page(rows, ""))
}

fn written(generation: i64) -> Scripted<pb::ResealModelCredentialResponse> {
    Scripted::Answer(pb::ResealModelCredentialResponse { generation })
}

/// A refusal of IAM. No test may find its message in an output.
fn refused(code: Code, reason: Option<&str>) -> Status {
    let mut details = ErrorDetails::new();
    if let Some(reason) = reason {
        details.set_error_info(reason, paigasus_proto::error::IAM_DOMAIN.as_str(), HashMap::new());
    }
    Status::with_error_details(code, "canary-message", details)
}

fn fail<T>(code: Code, reason: Option<&str>) -> Scripted<T> {
    Scripted::Fail(refused(code, reason))
}

struct Output {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

struct Env {
    dir: TempDir,
    iam: FakeModelIam,
    /// The `UsageExportService` on the address of `iam`. It starts with an empty list.
    exports: FakeExportIam,
    /// With it, the configuration has `[agents.host]`, and `[agents]` is off.
    host: Option<FakeAgentHost>,
    /// Holds the port of `http_addr`, so a command that opens the port fails.
    _port: std::net::TcpListener,
}

impl Env {
    async fn new() -> Self {
        Self::with_timeout(LONG_MS).await
    }

    async fn with_timeout(call_timeout_ms: u64) -> Self {
        Self::build(call_timeout_ms, None).await
    }

    /// A gateway with an agent host that needs nothing. IAM needs nothing too.
    async fn with_host() -> Self {
        let env = Self::build(LONG_MS, Some(FakeAgentHost::start().await)).await;
        env.script(vec![list(vec![])], vec![]);
        env.script_agents(vec![agent_list(vec![])], vec![]);
        env
    }

    async fn build(call_timeout_ms: u64, host: Option<FakeAgentHost>) -> Self {
        let exports = FakeExportIam::default();
        exports.script_lists(vec![export_list(vec![])]);
        let env = Self {
            dir: TempDir::new().expect("tempdir"),
            iam: FakeModelIam::start_with(exports.routes()).await,
            exports,
            host,
            _port: std::net::TcpListener::bind("127.0.0.1:0").expect("bind"),
        };
        env.file("gateway-key", "gateway-credential\n");
        env.file("token", "operator-token\n");
        env.file("agent-link-key", "agent-link-credential\n");
        env.file("agent-token", "agent-operator-token\n");
        for seed in [OLD, NEW] {
            std::fs::write(env.dir.path().join(format!("key-{seed}")), [seed; 32]).expect("write");
        }
        env.config(call_timeout_ms, &[OLD, NEW]);
        env
    }

    fn path(&self, name: &str) -> String {
        self.dir.path().join(name).to_str().expect("UTF-8").to_owned()
    }

    fn file(&self, name: &str, text: &str) {
        std::fs::write(self.dir.path().join(name), text).expect("write");
    }

    fn config(&self, call_timeout_ms: u64, seeds: &[u8]) {
        let keys: Vec<String> = seeds.iter().map(|s| self.path(&format!("key-{s}"))).collect();
        let mut text = format!(
            "http_addr = \"{}\"\n[iam]\ngrpc_addr = \"http://{}\"\nservice_credential_file = {:?}\ncall_timeout_ms = {call_timeout_ms}\ntls = {{ mode = \"loopback_insecure\" }}\n\
             [model_credentials]\nprivate_key_files = {keys:?}\n",
            self._port.local_addr().expect("addr"),
            self.iam.addr,
            self.path("gateway-key"),
        );
        if let Some(host) = &self.host {
            text += &format!(
                "[agents]\nenabled = false\n[agents.host]\ngrpc_addr = \"http://{}\"\nservice_credential_file = {:?}\ncall_timeout_ms = {call_timeout_ms}\n\
                 tls = {{ mode = \"loopback_insecure\" }}\n",
                host.addr,
                self.path("agent-link-key"),
            );
        }
        self.file("gateway.toml", &text);
    }

    /// Change the link of `table` to the mode `tls` with the CA file `ca`.
    fn tls(&self, table: &str, ca: &str) {
        let text = std::fs::read_to_string(self.dir.path().join("gateway.toml")).expect("read");
        let (before, link) = text.split_once(&format!("[{table}]\n")).expect("the table");
        let link = link
            .replacen("http://", "https://", 1)
            .replacen("mode = \"loopback_insecure\"", &format!("mode = \"tls\", ca_cert_path = {:?}", self.path(ca)), 1);
        self.file("gateway.toml", &format!("{before}[{table}]\n{link}"));
    }

    /// Run the binary with `args` as they are.
    async fn command(&self, args: &[&str], stdin: &str) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_paigasus-gateway"));
        command.args(args).current_dir(self.dir.path()).env_clear();
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let stdin = stdin.to_owned();
        let output = tokio::task::spawn_blocking(move || {
            let mut child = command.spawn().expect("run the paigasus-gateway binary");
            // A command that does not read stdin can close it first.
            let _ = child.stdin.take().expect("a stdin").write_all(stdin.as_bytes());
            child.wait_with_output().expect("an output")
        })
        .await
        .expect("join");
        let output = Output {
            code: output.status.code(),
            stdout: String::from_utf8(output.stdout).expect("UTF-8"),
            stderr: String::from_utf8(output.stderr).expect("UTF-8"),
        };
        for secret in ["canary", "operator-token", "gateway-credential", "agent-operator-token", "agent-link-credential"] {
            assert!(!output.stdout.contains(secret) && !output.stderr.contains(secret), "{secret}: {}{}", output.stdout, output.stderr);
        }
        output
    }

    /// Run `model-credentials reseal` to the new key, with the token file and no agent host.
    async fn reseal(&self, more: &[&str]) -> Output {
        let (to, token) = (key_id(NEW).to_hex(), self.path("token"));
        let mut args = vec!["model-credentials", "reseal", "--to-key-id", &to, "--iam-credential-file", &token, "--no-agent-host"];
        args.extend(more);
        self.command(&args, "").await
    }

    /// Run `model-credentials reseal` to the new key, with the token on stdin and no agent host.
    async fn reseal_with_stdin(&self, stdin: &str) -> Output {
        let to = key_id(NEW).to_hex();
        self.command(&["model-credentials", "reseal", "--to-key-id", &to, "--iam-credential-file", "-", "--no-agent-host"], stdin)
            .await
    }

    /// Run `model-credentials reseal` to the new key, with the two values of the credential files.
    async fn reseal_tokens(&self, iam: &str, agents: &str, more: &[&str], stdin: &str) -> Output {
        let to = key_id(NEW).to_hex();
        let mut args = vec!["model-credentials", "reseal", "--to-key-id", &to, "--iam-credential-file", iam, "--agent-host-credential-file", agents];
        args.extend(more);
        self.command(&args, stdin).await
    }

    /// Run `model-credentials reseal` to the new key, with the two token files.
    async fn reseal_both(&self, more: &[&str]) -> Output {
        self.reseal_tokens(&self.path("token"), &self.path("agent-token"), more, "").await
    }

    fn host(&self) -> &FakeAgentHost {
        self.host.as_ref().expect("an agent host")
    }

    fn script_agents(&self, lists: AgentLists, writes: AgentWrites) {
        self.host().script_reseal_lists(lists);
        self.host().script_reseals(writes);
    }

    /// The numbers of list calls and write calls of the agent host.
    fn agent_calls(&self) -> (usize, usize) {
        (self.host().reseal_list_calls().len(), self.host().reseal_calls().len())
    }

    /// The command ended with 1 before the first call, and stderr has `text`.
    fn assert_no_call(&self, out: &Output, text: &str) {
        assert_eq!((out.code, out.stdout.as_str()), (Some(1), ""), "{}", out.stderr);
        assert_eq!((self.calls(), self.agent_calls(), self.export_calls()), ((0, 0), (0, 0), (0, 0)), "{}", out.stderr);
        assert!(out.stderr.contains(text), "{}", out.stderr);
    }

    /// Each call of the agent host has the token of its operator.
    fn assert_agent_operator(&self) {
        let lists = self.host().reseal_list_calls().into_iter().map(|c| c.authorization);
        let writes = self.host().reseal_calls().into_iter().map(|c| c.authorization);
        let all: Vec<Option<String>> = lists.chain(writes).collect();
        assert!(!all.is_empty() && all.iter().all(|a| a.as_deref() == Some(AGENT_OPERATOR)), "{all:?}");
    }

    fn script(&self, lists: Lists, writes: Writes) {
        self.iam.script_reseal_lists(lists);
        self.iam.script_reseals(writes);
    }

    fn script_exports(&self, lists: ExportLists, writes: ExportWrites) {
        self.exports.script_lists(lists);
        self.exports.script_reseals(writes);
    }

    /// The numbers of list calls and write calls of the usage export targets.
    fn export_calls(&self) -> (usize, usize) {
        (self.exports.list_calls().len(), self.exports.reseal_calls().len())
    }

    /// The numbers of list calls and write calls.
    fn calls(&self) -> (usize, usize) {
        (self.iam.reseal_list_calls().len(), self.iam.reseal_calls().len())
    }

    /// Each call has the token of the operator, and never the service credential of the gateway.
    fn assert_operator(&self) {
        let lists = self.iam.reseal_list_calls().into_iter().map(|c| c.authorization);
        let writes = self.iam.reseal_calls().into_iter().map(|c| c.authorization);
        let all: Vec<Option<String>> = lists.chain(writes).collect();
        assert!(!all.is_empty() && all.iter().all(|a| a.as_deref() == Some(OPERATOR)), "{all:?}");
    }
}

/// The summary of a run to the new key.
fn summary(resealed: usize, changed: usize, gone: usize, failed: usize, remaining: &str) -> String {
    format!(
        "target key: {}\nresealed: {resealed}\nchanged: {changed}\ngone: {gone}\nfailed: {failed}\nremaining: {remaining}\n",
        key_id(NEW).to_hex()
    )
}

fn old_keys(n: usize) -> String {
    format!("candidates at the start, for each old key id:\n  {}: {n}\n", key_id(OLD))
}

/// The third block of the stdout.
fn export_block(summary: &str) -> String {
    format!("usage export targets:\n{summary}")
}

/// The third block of a write run with no export candidate.
fn no_exports() -> String {
    export_block(&summary(0, 0, 0, 0, "0"))
}

/// The stdout of a run with `--no-agent-host`: `model` is the summary of the model credentials,
/// and no export target is a candidate.
fn alone(model: &str) -> String {
    format!("model credentials:\n{model}external agent credentials: not checked (--no-agent-host)\n{}", no_exports())
}

/// The stdout of a run over the stores with no export candidate.
fn both(model: &str, agents: &str) -> String {
    format!("model credentials:\n{model}external agent credentials:\n{agents}{}", no_exports())
}

const AGENT_URL: &str = "https://canary-agent.example/invocations";
const AGENT_SECRET: &str = "canary-agent-secret";

fn agent_prn(n: u128) -> String {
    format!("prn:pgs:agents::{ORG}:agent/{}", Uuid::from_u128(n))
}

fn agent_aad(n: u128, generation: i64) -> AgentCredentialAad<'static> {
    AgentCredentialAad {
        org: ORG,
        agent_id: Uuid::from_u128(n),
        generation,
        url: AGENT_URL,
    }
}

/// The credential of the agent with the id `n`, sealed to the old key.
fn agent_row(n: u128) -> agents_pb::ExternalAgentCredentialToReseal {
    let blob = seal_agent_credential(ring(&[OLD]).public_key(&key_id(OLD)).expect("a key"), &agent_aad(n, GENERATION), AGENT_SECRET).expect("a seal");
    agents_pb::ExternalAgentCredentialToReseal {
        agent_prn: agent_prn(n),
        url: AGENT_URL.to_owned(),
        sealed: Some(agents_pb::SealedAgentCredential {
            blob: blob.into(),
            generation: GENERATION,
        }),
    }
}

/// A page of an agent host that seals to the new key.
fn agent_page(credentials: Vec<agents_pb::ExternalAgentCredentialToReseal>, next_cursor: &str) -> agents_pb::ListExternalAgentCredentialsToResealResponse {
    agents_pb::ListExternalAgentCredentialsToResealResponse {
        recipient_key_id: key_id(NEW).as_bytes().to_vec().into(),
        credentials,
        next_cursor: next_cursor.to_owned(),
    }
}

fn agent_list(rows: Vec<agents_pb::ExternalAgentCredentialToReseal>) -> Scripted<agents_pb::ListExternalAgentCredentialsToResealResponse> {
    Scripted::Answer(agent_page(rows, ""))
}

fn agent_written(generation: i64) -> Scripted<agents_pb::ResealExternalAgentCredentialResponse> {
    Scripted::Answer(agents_pb::ResealExternalAgentCredentialResponse { generation })
}

/// A refusal of the agent host. No test may find its message in an output.
fn agent_fail<T>(code: Code, reason: &str) -> Scripted<T> {
    let details = ErrorDetails::with_error_info(reason, paigasus_proto::error::AGENTS_DOMAIN.as_str(), HashMap::new());
    Scripted::Fail(Status::with_error_details(code, "canary-message", details))
}

#[tokio::test]
async fn a_run_over_grpc_reseals_and_exits_0() {
    const URL: &str = "https://canary-url.example/v1";
    let env = Env::new().await;
    let rows = [
        (1, ScopeRef::Org, pb::ModelProvider::Openai, None),
        (2, ScopeRef::Team(TEAM), pb::ModelProvider::Anthropic, None),
        (3, ScopeRef::Project(PROJECT), pb::ModelProvider::OpenaiCompatible, Some(URL)),
    ];
    let pb_rows: Vec<pb::ResealCandidate> = rows.iter().map(|(n, scope, provider, url)| row(*n, *scope, *provider, *url)).collect();
    let cursor = Uuid::from_u128(2).to_string();
    env.script(
        vec![Scripted::Answer(page(pb_rows[..2].to_vec(), &cursor)), list(pb_rows[2..].to_vec()), list(vec![])],
        vec![written(GENERATION + 1)],
    );
    let out = env.reseal(&[]).await;
    assert_eq!((out.code, out.stderr.as_str()), (Some(0), ""), "{}", out.stdout);
    assert_eq!(out.stdout, alone(&(summary(3, 0, 0, 0, "0") + &old_keys(3))));
    env.assert_operator();
    let cursors: Vec<String> = env.iam.reseal_list_calls().into_iter().map(|c| c.cursor).collect();
    assert_eq!(cursors, ["", &cursor, ""]);

    let writes = env.iam.reseal_calls();
    assert_eq!(writes.len(), 3);
    for (ResealCall { request, .. }, ((n, scope, provider, url), sent)) in writes.iter().zip(rows.iter().zip(&pb_rows)) {
        assert_eq!((&request.scope_prn, &request.credential_id), (&sent.scope_prn, &sent.credential_id));
        assert_eq!(request.expected_generation, GENERATION);
        assert_eq!(request.expected_key_id.as_ref(), key_id(OLD).as_bytes());
        // Only the new key opens the new blob, with the generation plus 1.
        let secret = open(&ring(&[NEW]), &aad(Uuid::from_u128(*n), *scope, GENERATION + 1, *provider, *url), &request.sealed_blob).expect("opens");
        assert_eq!(secret.as_str(), SECRET);
    }
}

#[tokio::test]
async fn a_dry_run_over_grpc_writes_nothing() {
    let env = Env::new().await;
    env.script(vec![list(vec![org_row(1)])], vec![written(GENERATION + 1)]);
    let out = env.reseal(&["--dry-run"]).await;
    assert_eq!((out.code, out.stderr.as_str()), (Some(3), ""), "{}", out.stdout);
    let want = alone(&format!("dry run: nothing was written\n{}{}", summary(0, 0, 0, 0, "1"), old_keys(1)));
    assert_eq!(
        out.stdout,
        want.replace(&no_exports(), &export_block(&format!("dry run: nothing was written\n{}", summary(0, 0, 0, 0, "0"))))
    );
    assert_eq!(env.calls(), (1, 0));
}

/// With the id of the old key and an IAM that still seals to the old key, the exit code is 0. Only
/// the line `target key:` shows the operator that this result is for the old key.
#[tokio::test]
async fn the_summary_shows_the_target_key_of_a_run_to_the_old_key() {
    let env = Env::new().await;
    let old_iam = pb::ListResealCandidatesResponse {
        recipient_key_id: key_id(OLD).as_bytes().to_vec().into(),
        ..page(vec![], "")
    };
    env.script(vec![Scripted::Answer(old_iam)], vec![]);
    let old_exports = pb::ListUsageExportResealCandidatesResponse {
        recipient_key_id: key_id(OLD).as_bytes().to_vec().into(),
        candidates: vec![],
        next_cursor: String::new(),
    };
    env.script_exports(vec![Scripted::Answer(old_exports)], vec![]);
    let (to, token) = (key_id(OLD).to_hex(), env.path("token"));
    let args = ["model-credentials", "reseal", "--to-key-id", &to, "--iam-credential-file", &token, "--no-agent-host"];
    let out = env.command(&args, "").await;
    assert_eq!((out.code, out.stderr.as_str()), (Some(0), ""));
    assert_eq!(out.stdout.lines().nth(1), Some(format!("target key: {to}").as_str()), "{}", out.stdout);
}

#[tokio::test]
async fn the_token_comes_from_stdin_with_a_dash() {
    let env = Env::new().await;
    env.script(vec![list(vec![org_row(1)]), list(vec![])], vec![written(GENERATION + 1)]);
    let out = env.reseal_with_stdin("operator-token\n").await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(env.calls(), (2, 1));
    env.assert_operator();
}

#[tokio::test]
async fn an_empty_token_is_exit_1_with_no_call() {
    let env = Env::new().await;
    env.script(vec![list(vec![])], vec![]);
    for text in ["", "\n", " \r\n"] {
        env.file("token", text);
        for out in [env.reseal(&[]).await, env.reseal_with_stdin(text).await] {
            assert_eq!((out.code, out.stdout.as_str()), (Some(1), ""), "{text:?}");
            assert!(out.stderr.contains("empty"), "{}", out.stderr);
        }
    }
    assert_eq!(env.calls(), (0, 0));
}

/// The limit of 4096 bytes is the same for a file and for stdin. The error never holds the token.
#[tokio::test]
async fn a_bad_token_is_exit_1_with_no_call_and_is_not_shown() {
    let env = Env::new().await;
    env.script(vec![list(vec![])], vec![]);
    for (text, reason) in [("operator-token".repeat(300), "too large"), ("operator-token\noperator-token".to_owned(), "invalid data")] {
        env.file("token", &text);
        for out in [env.reseal(&[]).await, env.reseal_with_stdin(&text).await] {
            assert_eq!((out.code, out.stdout.as_str()), (Some(1), ""));
            assert!(out.stderr.contains(reason), "{}", out.stderr);
        }
    }
    assert_eq!(env.calls(), (0, 0));
}

#[tokio::test]
async fn a_missing_file_a_bad_config_and_a_missing_target_key_are_exit_1() {
    let env = Env::new().await;
    env.script(vec![list(vec![])], vec![]);
    let to = key_id(NEW).to_hex();

    // The path can be a token that the operator typed by mistake.
    let args = ["model-credentials", "reseal", "--to-key-id", &to, "--iam-credential-file", "canary-path"];
    let out = env.command(&args, "").await;
    assert_eq!((out.code, out.stdout.as_str()), (Some(1), ""), "{}", out.stderr);
    assert!(out.stderr.contains("not found"), "{}", out.stderr);

    env.config(LONG_MS, &[OLD]);
    let out = env.reseal(&[]).await;
    assert_eq!((out.code, out.stdout.as_str()), (Some(1), ""), "{}", out.stderr);
    assert_eq!(out.stderr, format!("error: the key ring does not have the target key {to}\n"));

    // The key file does not exist.
    env.config(LONG_MS, &[OLD, NEW, 9]);
    let out = env.reseal(&[]).await;
    assert_eq!((out.code, out.stdout.as_str()), (Some(1), ""), "{}", out.stderr);
    assert!(out.stderr.contains("private_key_files"), "{}", out.stderr);

    // The first file does not load, and the second one does not pass the validation. The errors of
    // both hold the value.
    for (text, cause) in [
        ("http_addr = \"canary-value\"\n", "the gateway configuration does not load"),
        (
            "[iam]\ngrpc_addr = \"http://canary.example\"\ntls = { mode = \"loopback_insecure\" }\n",
            "the gateway configuration is not valid",
        ),
    ] {
        env.file("gateway.toml", text);
        let out = env.reseal(&[]).await;
        assert_eq!((out.code, out.stdout.as_str()), (Some(1), ""), "{}", out.stderr);
        assert!(out.stderr.contains(cause), "{}", out.stderr);
    }
    assert_eq!(env.calls(), (0, 0));
}

#[tokio::test]
async fn an_unavailable_iam_is_tried_three_times() {
    // One second is short for a test and long enough for the first connection.
    let env = Env::with_timeout(1000).await;
    let failures: [fn() -> Scripted<pb::ListResealCandidatesResponse>; 3] = [|| fail(Code::Unavailable, None), || fail(Code::DeadlineExceeded, None), || Scripted::Hang];
    let mut lists = 0;
    for (failure, code) in failures.iter().zip(["Unavailable", "DeadlineExceeded", "DeadlineExceeded"]) {
        env.script(vec![failure()], vec![]);
        let out = env.reseal(&[]).await;
        assert_eq!(out.code, Some(2), "{}", out.stderr);
        assert_eq!(out.stdout, alone(&summary(0, 0, 0, 0, "unknown")));
        assert!(out.stderr.contains(code) && out.stderr.contains("3 tries"), "{}", out.stderr);
        lists += 3;
        assert_eq!(env.calls(), (lists, 0));

        env.script(vec![failure(), failure(), list(vec![])], vec![]);
        let out = env.reseal(&[]).await;
        assert_eq!(out.code, Some(0), "{}", out.stderr);
        // Three tries of the first list, and the second list.
        lists += 4;
        assert_eq!(env.calls(), (lists, 0));
    }
}

/// IAM can have stored the blob or not, so the command does not know the number.
#[tokio::test]
async fn an_unavailable_iam_is_tried_three_times_for_a_write() {
    let env = Env::new().await;
    // The last answer of a script repeats, so a fourth try also fails.
    env.script(vec![list(vec![org_row(1)]), list(vec![])], vec![fail(Code::Unavailable, None)]);
    let out = env.reseal(&[]).await;
    assert_eq!((out.code, env.calls()), (Some(2), (1, 3)), "{}", out.stderr);
    assert!(
        out.stderr.contains("ResealModelCredential") && out.stderr.contains("Unavailable") && out.stderr.contains("3 tries"),
        "{}",
        out.stderr
    );
    assert_eq!(out.stdout, alone(&(summary(0, 0, 0, 0, "unknown") + &old_keys(1))));
}

/// IAM stored the blob, and the answer was lost. The next try then finds another credential.
#[tokio::test]
async fn a_lost_answer_to_a_write_is_changed() {
    let env = Env::with_timeout(1000).await;
    let lost: [Scripted<pb::ResealModelCredentialResponse>; 2] = [Scripted::Hang, fail(Code::Unavailable, None)];
    for (n, lost) in lost.into_iter().enumerate() {
        env.script(vec![list(vec![org_row(1)]), list(vec![])], vec![lost, fail(Code::Aborted, Some("model-credential-changed"))]);
        let out = env.reseal(&[]).await;
        assert_eq!(out.code, Some(0), "{}", out.stderr);
        assert_eq!(out.stdout, alone(&(summary(0, 1, 0, 0, "0") + &old_keys(1))));
        let writes = env.iam.reseal_calls();
        assert_eq!(writes.len(), 2 * (n + 1));
        assert!(writes[2 * n].request == writes[2 * n + 1].request, "each try sends the same request");
    }
}

#[tokio::test]
async fn other_answers_stop_at_once() {
    let cases = [
        (Code::Unauthenticated, "invalid-credential"),
        (Code::PermissionDenied, "permission-denied"),
        (Code::Internal, "internal"),
        (Code::InvalidArgument, "model-field-invalid"),
    ];
    const HINT: &str = "another recipient key";
    for (code, reason) in cases {
        let env = Env::new().await;
        env.script(vec![fail(code, Some(reason))], vec![]);
        let out = env.reseal(&[]).await;
        assert_eq!((out.code, env.calls()), (Some(2), (1, 0)), "{}", out.stderr);
        assert!(out.stderr.contains(&format!("{code:?}")) && out.stderr.contains(reason), "{}", out.stderr);
        assert_eq!(out.stdout, alone(&summary(0, 0, 0, 0, "unknown")));
        // A list call sends no blob, so the recipient key is not the cause.
        assert!(!out.stderr.contains(HINT), "{}", out.stderr);

        // The second write stops the run, and the summary keeps the first one.
        let env = Env::new().await;
        env.script(vec![list(vec![org_row(1), org_row(2), org_row(3)])], vec![written(GENERATION + 1), fail(code, Some(reason))]);
        let out = env.reseal(&[]).await;
        assert_eq!((out.code, env.calls()), (Some(2), (1, 2)), "{}", out.stderr);
        assert!(out.stderr.contains(&format!("{code:?}")) && out.stderr.contains(reason), "{}", out.stderr);
        assert_eq!(out.stdout, alone(&(summary(1, 0, 0, 0, "unknown") + &old_keys(2))));
        assert_eq!(out.stderr.contains(HINT), reason == "model-field-invalid", "{}", out.stderr);
    }
}

/// A reason is text of another process. Only plain characters go to the terminal.
#[tokio::test]
async fn an_unsafe_reason_is_not_printed() {
    let env = Env::new().await;
    env.script(vec![fail(Code::PermissionDenied, Some("canary\u{1b}[2J"))], vec![]);
    let out = env.reseal(&[]).await;
    assert_eq!(out.code, Some(2));
    assert!(out.stderr.contains("PermissionDenied"), "{}", out.stderr);
    assert!(!out.stderr.trim_end().chars().any(char::is_control), "{:?}", out.stderr);
}

#[tokio::test]
async fn unimplemented_separates_the_two_causes() {
    let env = Env::new().await;
    env.script(vec![fail(Code::Unimplemented, Some("capability-disabled"))], vec![]);
    let disabled = env.reseal(&[]).await;
    assert_eq!(disabled.code, Some(2));
    assert!(disabled.stderr.contains("iam.models") && !disabled.stderr.contains("too old"), "{}", disabled.stderr);

    env.script(vec![fail(Code::Unimplemented, None)], vec![]);
    let old = env.reseal(&[]).await;
    assert_eq!(old.code, Some(2));
    assert!(old.stderr.contains("too old") && !old.stderr.contains("iam.models"), "{}", old.stderr);
    assert_eq!(env.calls(), (2, 0));
}

#[tokio::test]
async fn changed_and_not_found_continue() {
    let changed = || fail(Code::Aborted, Some("model-credential-changed"));
    let gone = || fail(Code::NotFound, Some("model-credential-not-found"));
    let env = Env::new().await;
    env.script(vec![list(vec![org_row(1), org_row(2), org_row(3)]), list(vec![])], vec![changed(), gone(), written(GENERATION + 1)]);
    let out = env.reseal(&[]).await;
    assert_eq!((out.code, out.stderr.as_str()), (Some(0), ""));
    assert_eq!(out.stdout, alone(&(summary(1, 1, 1, 0, "0") + &old_keys(3))));

    // The code alone is not enough: the reason decides.
    for (code, reason) in [
        (Code::Aborted, Some("concurrent-update")),
        (Code::Aborted, None),
        (Code::NotFound, Some("organization-not-found")),
        (Code::NotFound, None),
    ] {
        let env = Env::new().await;
        env.script(vec![list(vec![org_row(1)]), list(vec![])], vec![fail(code, reason)]);
        let out = env.reseal(&[]).await;
        assert_eq!((out.code, env.calls()), (Some(2), (1, 1)), "{code:?} {reason:?}: {}", out.stderr);
    }
}

/// The new generation shows that IAM stored this blob over the row that the command read.
#[tokio::test]
async fn another_generation_in_the_answer_stops_the_run() {
    for generation in [0, GENERATION, GENERATION + 2] {
        let env = Env::new().await;
        env.script(vec![list(vec![org_row(1)]), list(vec![])], vec![written(generation)]);
        let out = env.reseal(&[]).await;
        assert_eq!((out.code, env.calls()), (Some(2), (1, 1)), "{}", out.stderr);
        assert!(out.stderr.contains("generation"), "{}", out.stderr);
        assert_eq!(out.stdout, alone(&(summary(0, 0, 0, 0, "unknown") + &old_keys(1))));
    }
}

fn bad_rows() -> Vec<pb::ResealCandidate> {
    let mut rows: Vec<pb::ResealCandidate> = (1..=8).map(org_row).collect();
    rows[0].provider = 99;
    rows[1].scope_prn = "bad-scope".to_owned();
    rows[2].sealed = None;
    rows[3].credential_id = "bad-id\u{1b}[2J".to_owned();
    rows[4].scope_prn = format!("prn:pgs:iam:::root/{}", Uuid::nil());
    rows[5].scope_prn = format!("prn:pgs:iam:::team/{TEAM}");
    rows[6].scope_prn = org_prn(ORG).replace(":iam:", ":agents:");
    rows[7].provider = 0;
    rows
}

#[tokio::test]
async fn a_candidate_that_cannot_be_read_is_failed() {
    let env = Env::new().await;
    // The unknown provider, the bad scope PRN and the absent blob, and then a good row.
    let mut rows = bad_rows()[..3].to_vec();
    rows.push(org_row(9));
    env.script(vec![list(rows), list(bad_rows()[..3].to_vec())], vec![written(GENERATION + 1)]);
    let out = env.reseal(&[]).await;
    assert_eq!(out.code, Some(3), "{}", out.stderr);
    assert_eq!(out.stdout, alone(&(summary(1, 0, 0, 3, "3") + &old_keys(1))));
    assert_eq!(out.stderr.lines().count(), 3, "{}", out.stderr);
}

/// A dropped bad row would make the last list empty, and the exit code 0.
#[tokio::test]
async fn no_bad_row_is_dropped() {
    for (n, bad) in bad_rows().into_iter().enumerate() {
        let env = Env::new().await;
        let (id, scope) = (bad.credential_id.escape_debug().to_string(), bad.scope_prn.clone());
        env.script(vec![list(vec![bad])], vec![]);
        let out = env.reseal(&[]).await;
        assert_eq!((out.code, env.calls()), (Some(3), (2, 0)), "row {n}: {}", out.stderr);
        assert_eq!(out.stdout, alone(&summary(0, 0, 0, 1, "1")), "row {n}");
        assert!(out.stderr.contains(&id) && out.stderr.contains(&scope), "row {n}: {}", out.stderr);
        assert!(!out.stderr.trim_end().chars().any(char::is_control), "row {n}: {:?}", out.stderr);
    }
}

/// A bad cursor that is read as "the last page" hides the rows of the next pages.
#[tokio::test]
async fn a_page_that_cannot_be_read_stops_the_run() {
    let short_key = pb::ListResealCandidatesResponse {
        recipient_key_id: vec![1; 7].into(),
        ..page(vec![], "")
    };
    let no_key = pb::ListResealCandidatesResponse {
        recipient_key_id: Vec::new().into(),
        ..page(vec![], "")
    };
    for (bad, text) in [(page(vec![], "canary-cursor"), "cursor"), (page(vec![], " "), "cursor"), (short_key, "key id"), (no_key, "key id")] {
        let env = Env::new().await;
        env.script(vec![Scripted::Answer(bad), list(vec![])], vec![]);
        let out = env.reseal(&[]).await;
        assert_eq!((out.code, env.calls()), (Some(2), (1, 0)), "{}", out.stderr);
        assert!(out.stderr.contains(text), "{}", out.stderr);
    }
}

#[tokio::test]
async fn an_unknown_subcommand_prints_the_usage() {
    let env = Env::new().await;
    for args in [
        &["model-credentials"][..],
        &["model-credentials", "x"],
        &["model-credentials", "reseal"],
        &["model-credentials", "reseal", "--canary"],
    ] {
        let out = env.command(args, "").await;
        assert_eq!((out.code, out.stdout.as_str()), (Some(1), ""), "{args:?}");
        assert!(out.stderr.contains("usage: paigasus-gateway model-credentials reseal"), "{args:?}: {}", out.stderr);
    }
    assert_eq!(env.calls(), (0, 0));
}

/// An operator uses `--help` to check that a deployed gateway has the command. It reads no
/// configuration and calls nothing.
#[tokio::test]
async fn help_prints_the_usage_and_exits_0() {
    let env = Env::new().await;
    env.file("gateway.toml", "not a configuration");
    for args in [&["model-credentials", "--help"][..], &["model-credentials", "reseal", "--help"]] {
        let out = env.command(args, "").await;
        assert_eq!((out.code, out.stderr.as_str()), (Some(0), ""), "{args:?}");
        assert!(out.stdout.starts_with("usage: paigasus-gateway model-credentials reseal"), "{args:?}: {}", out.stdout);
    }
    assert_eq!(env.calls(), (0, 0));
}

/// Exit code 0 of a run means that no candidate remains. So `--help` with other arguments is an
/// error: a command that did no run must not look like a complete one.
#[tokio::test]
async fn help_with_other_arguments_is_exit_1() {
    let env = Env::new().await;
    let (to, token) = (key_id(NEW).to_hex(), env.path("token"));
    for args in [
        &["model-credentials", "reseal", "--to-key-id", &to, "--iam-credential-file", &token, "--help"][..],
        &["model-credentials", "reseal", "--help", "--to-key-id", &to, "--iam-credential-file", &token],
        &["model-credentials", "--help", "reseal"],
    ] {
        let out = env.command(args, "").await;
        assert_eq!((out.code, out.stdout.as_str()), (Some(1), ""), "{args:?}");
        assert!(out.stderr.contains("usage: paigasus-gateway model-credentials reseal"), "{args:?}: {}", out.stderr);
    }
    assert_eq!(env.calls(), (0, 0));
}

#[tokio::test]
async fn both_stores_reseal_and_exit_0() {
    let env = Env::with_host().await;
    env.script(vec![list(vec![org_row(1)]), list(vec![])], vec![written(GENERATION + 1)]);
    let cursor = Uuid::from_u128(12).to_string();
    env.script_agents(
        vec![
            Scripted::Answer(agent_page(vec![agent_row(11), agent_row(12)], &cursor)),
            agent_list(vec![agent_row(13)]),
            agent_list(vec![]),
        ],
        vec![agent_written(GENERATION + 1)],
    );
    let out = env.reseal_both(&[]).await;
    assert_eq!((out.code, out.stderr.as_str()), (Some(0), ""), "{}", out.stdout);
    assert_eq!(out.stdout, both(&(summary(1, 0, 0, 0, "0") + &old_keys(1)), &(summary(3, 0, 0, 0, "0") + &old_keys(3))));
    assert_eq!(env.calls(), (2, 1));
    let cursors: Vec<String> = env.host().reseal_list_calls().into_iter().map(|c| c.cursor).collect();
    assert_eq!(cursors, ["", &cursor, ""]);

    let writes = env.host().reseal_calls();
    assert_eq!(writes.len(), 3);
    for (AgentResealCall { request, .. }, n) in writes.iter().zip(11..) {
        assert_eq!((request.agent_prn.as_str(), request.expected_generation), (agent_prn(n).as_str(), GENERATION));
        assert_eq!(request.expected_key_id.as_ref(), key_id(OLD).as_bytes());
        // Only the new key opens the new blob, with the generation plus 1 and the URL of the row.
        let secret = open_agent_credential(&ring(&[NEW]), &agent_aad(n, GENERATION + 1), &request.sealed_blob).expect("opens");
        assert_eq!(secret.as_str(), AGENT_SECRET);
    }
}

#[tokio::test]
async fn each_token_goes_to_its_own_service() {
    let env = Env::with_host().await;
    env.script(vec![list(vec![org_row(1)]), list(vec![])], vec![written(GENERATION + 1)]);
    env.script_agents(vec![agent_list(vec![agent_row(11)]), agent_list(vec![])], vec![agent_written(GENERATION + 1)]);
    let out = env.reseal_both(&[]).await;
    assert_eq!((out.code, env.calls(), env.agent_calls()), (Some(0), (2, 1), (2, 1)), "{}", out.stderr);
    // The two service credentials of the gateway are other values, so no call has one of them.
    env.assert_operator();
    env.assert_agent_operator();
}

#[tokio::test]
async fn two_equal_tokens_are_exit_1_with_no_call() {
    const TEXT: &str = "hold the same token";
    let env = Env::with_host().await;
    let (iam, agents) = (env.path("token"), env.path("agent-token"));
    env.file("token", "operator-token");
    // The newline is not a part of the token.
    env.file("agent-token", "operator-token\n");
    env.assert_no_call(&env.reseal_both(&[]).await, TEXT);
    env.assert_no_call(&env.reseal_tokens("-", &agents, &[], "operator-token").await, TEXT);
    env.assert_no_call(&env.reseal_tokens(&iam, "-", &[], "operator-token\r\n").await, TEXT);
    env.assert_no_call(&env.reseal_tokens("-", "-", &[], "iam operator-token\nagent-host operator-token\n").await, TEXT);
}

#[tokio::test]
async fn the_agent_token_can_come_from_stdin() {
    let env = Env::with_host().await;
    let out = env.reseal_tokens(&env.path("token"), "-", &[], "agent-operator-token\n").await;
    assert_eq!((out.code, env.calls(), env.agent_calls()), (Some(0), (2, 0), (2, 0)), "{}", out.stderr);
    env.assert_operator();
    env.assert_agent_operator();
}

#[tokio::test]
async fn both_tokens_can_come_from_stdin() {
    for stdin in ["iam operator-token\nagent-host agent-operator-token\n", "agent-host agent-operator-token\r\niam operator-token"] {
        let env = Env::with_host().await;
        let out = env.reseal_tokens("-", "-", &[], stdin).await;
        assert_eq!((out.code, env.calls(), env.agent_calls()), (Some(0), (2, 0), (2, 0)), "{}", out.stderr);
        env.assert_operator();
        env.assert_agent_operator();
    }
}

#[tokio::test]
async fn two_bare_tokens_on_stdin_are_exit_1_with_no_call() {
    const TEXT: &str = "with both credential files -, stdin must hold two lines: \"iam <token>\" and \"agent-host <token>\"";
    let env = Env::with_host().await;
    for stdin in ["operator-token\nagent-operator-token\n", "operator-token\n", ""] {
        env.assert_no_call(&env.reseal_tokens("-", "-", &[], stdin).await, TEXT);
    }
}

/// Each token has the limit of a token file, also when stdin holds the two of them.
#[tokio::test]
async fn a_token_that_is_too_large_on_a_shared_stdin_is_exit_1_with_no_call() {
    let env = Env::with_host().await;
    let (largest, larger) = ("x".repeat(4096 - 1), "x".repeat(4096 + 1));
    let out = env.reseal_tokens("-", "-", &[], &format!("iam {largest}y\r\nagent-host {largest}z\r\n")).await;
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let calls = (env.calls(), env.agent_calls());

    for stdin in [
        format!("iam {larger}\nagent-host agent-operator-token\n"),
        format!("iam operator-token\nagent-host {larger}\n"),
        format!("iam {larger}\nagent-host {larger}\n{larger}"),
    ] {
        let out = env.reseal_tokens("-", "-", &[], &stdin).await;
        assert_eq!((out.code, out.stdout.as_str()), (Some(1), ""), "{}", out.stderr);
        assert!(out.stderr.contains("too large") && !out.stderr.contains("xx"), "{}", out.stderr);
    }
    assert_eq!((env.calls(), env.agent_calls()), calls);
}

/// The text of a labelled line must not go to a service as a token.
#[tokio::test]
async fn a_labelled_line_with_one_stdin_file_is_exit_1_with_no_call() {
    let env = Env::with_host().await;
    let (iam, agents) = (env.path("token"), env.path("agent-token"));
    const SPACE: &str = "invalid data (it has a space)";
    env.assert_no_call(
        &env.reseal_tokens("-", &agents, &[], "iam operator-token\n").await,
        &format!("the token of --iam-credential-file: {SPACE}"),
    );
    env.assert_no_call(
        &env.reseal_tokens(&iam, "-", &[], "agent-host agent-operator-token\n").await,
        &format!("the token of --agent-host-credential-file: {SPACE}"),
    );

    let env = Env::new().await;
    env.script(vec![list(vec![])], vec![]);
    let out = env.reseal_with_stdin("iam operator-token\n").await;
    assert_eq!((out.code, out.stdout.as_str(), env.calls()), (Some(1), "", (0, 0)), "{}", out.stderr);
}

#[tokio::test]
async fn a_missing_agent_token_argument_is_exit_1_with_no_call() {
    let env = Env::with_host().await;
    let (to, token) = (key_id(NEW).to_hex(), env.path("token"));
    let out = env.command(&["model-credentials", "reseal", "--to-key-id", &to, "--iam-credential-file", &token], "").await;
    env.assert_no_call(&out, "--agent-host-credential-file");
}

#[tokio::test]
async fn no_agent_host_with_a_configured_agent_host_is_exit_1() {
    let env = Env::with_host().await;
    let out = env.reseal(&[]).await;
    env.assert_no_call(&out, "--no-agent-host");
    assert!(out.stderr.contains("[agents.host]"), "{}", out.stderr);
}

/// A bad token of the agent host stops the command before the model part writes.
#[tokio::test]
async fn a_bad_agent_token_or_a_missing_target_key_is_exit_1_with_no_call() {
    let env = Env::with_host().await;
    env.script(vec![list(vec![org_row(1)])], vec![written(GENERATION + 1)]);
    for (text, reason) in [("", "empty"), ("agent-operator-token\nagent-operator-token", "invalid data")] {
        env.file("agent-token", text);
        let out = env.reseal_both(&[]).await;
        env.assert_no_call(&out, reason);
        assert!(out.stderr.contains("--agent-host-credential-file"), "{}", out.stderr);
    }
    env.assert_no_call(&env.reseal_tokens(&env.path("token"), "canary-path", &[], "").await, "not found");

    env.file("agent-token", "agent-operator-token\n");
    env.config(LONG_MS, &[OLD]);
    let out = env.reseal_both(&[]).await;
    env.assert_no_call(&out, "the key ring does not have the target key");
    assert_eq!(out.stderr.lines().count(), 1, "{}", out.stderr);
}

/// tonic takes a CA file with no certificate and then trusts nothing. So the command must find it before
/// the model part writes. The command also refuses a file with a good certificate and a bad one.
#[tokio::test]
async fn a_ca_file_that_cannot_be_used_is_exit_1_with_no_call() {
    let good = rcgen::generate_simple_self_signed(vec!["ca.example.test".to_owned()]).expect("a certificate").cert.pem();
    let mixed = format!("{good}-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n");
    for table in ["iam", "agents.host"] {
        let text = format!(
            "error: the file of {table}.tls ca_cert_path cannot be used (the path is not shown): it must be readable, have a certificate in PEM form, and each certificate in it must be valid\n"
        );
        let env = Env::with_host().await;
        env.script(vec![list(vec![org_row(1)]), list(vec![])], vec![written(GENERATION + 1)]);
        env.tls(table, "canary-ca.pem");
        // The first run has no file. The other runs have a file that is not good.
        let out = env.reseal_both(&[]).await;
        env.assert_no_call(&out, "");
        assert_eq!(out.stderr, text);
        for pem in ["", "not a certificate", &mixed] {
            env.file("canary-ca.pem", pem);
            let out = env.reseal_both(&[]).await;
            env.assert_no_call(&out, "");
            assert_eq!(out.stderr, text);
        }
        // The good certificate alone passes the check. The fake servers have no TLS, so the run stops later.
        env.file("canary-ca.pem", &good);
        assert_eq!(env.reseal_both(&[]).await.code, Some(2), "{table}");
    }
}

/// Exit code 0 lets the operator remove the old key. So it needs an answer about the agent host.
#[tokio::test]
async fn without_an_agent_host_the_model_part_runs_and_the_exit_is_2() {
    let env = Env::new().await;
    let (to, token, agent_token) = (key_id(NEW).to_hex(), env.path("token"), env.path("agent-token"));
    let args = [
        "model-credentials",
        "reseal",
        "--to-key-id",
        &to,
        "--iam-credential-file",
        &token,
        "--agent-host-credential-file",
        &agent_token,
    ];
    // An agent token does not help when the gateway has no address to send it to.
    for (n, args) in [&args[..6], &args[..]].into_iter().enumerate() {
        env.script(vec![list(vec![org_row(1)]), list(vec![])], vec![written(GENERATION + 1)]);
        let out = env.command(args, "").await;
        assert_eq!((out.code, env.calls()), (Some(2), (2 * (n + 1), n + 1)), "{}", out.stderr);
        assert_eq!(
            out.stdout,
            format!(
                "model credentials:\n{}{}external agent credentials: not checked\n{}",
                summary(1, 0, 0, 0, "0"),
                old_keys(1),
                no_exports()
            )
        );
        assert_eq!(
            out.stderr,
            "nobody checked the credentials of the external agents: this gateway has no [agents.host]. Run the command in a gateway that has it, or give --no-agent-host when no agent host exists\n"
        );
    }
}

#[tokio::test]
async fn a_failure_of_one_store_does_not_stop_the_other() {
    let env = Env::with_host().await;
    env.script(vec![fail(Code::PermissionDenied, Some("permission-denied"))], vec![]);
    env.script_agents(vec![agent_list(vec![agent_row(11)]), agent_list(vec![])], vec![agent_written(GENERATION + 1)]);
    let out = env.reseal_both(&[]).await;
    assert_eq!((out.code, env.calls(), env.agent_calls()), (Some(2), (1, 0), (2, 1)), "{}", out.stderr);
    assert_eq!(out.stdout, both(&summary(0, 0, 0, 0, "unknown"), &(summary(1, 0, 0, 0, "0") + &old_keys(1))));

    let env = Env::with_host().await;
    env.script(vec![list(vec![org_row(1)]), list(vec![])], vec![written(GENERATION + 1)]);
    env.script_agents(vec![agent_fail(Code::PermissionDenied, "forbidden")], vec![]);
    let out = env.reseal_both(&[]).await;
    assert_eq!((out.code, env.calls(), env.agent_calls()), (Some(2), (2, 1), (1, 0)), "{}", out.stderr);
    assert_eq!(out.stdout, both(&(summary(1, 0, 0, 0, "0") + &old_keys(1)), &summary(0, 0, 0, 0, "unknown")));
    assert!(out.stderr.contains("PermissionDenied (forbidden)") && out.stderr.contains("agent host"), "{}", out.stderr);
}

#[tokio::test]
async fn an_old_agent_host_is_exit_2() {
    let env = Env::build(LONG_MS, Some(FakeAgentHost::start_with_routes_only().await)).await;
    env.script(vec![list(vec![])], vec![]);
    let out = env.reseal_both(&[]).await;
    assert_eq!((out.code, env.calls()), (Some(2), (2, 0)), "{}", out.stderr);
    for text in ["Unimplemented", "update the agent host", "agents.host.grpc_addr can also be wrong"] {
        assert!(out.stderr.contains(text), "{text}: {}", out.stderr);
    }
}

#[tokio::test]
async fn an_agent_host_that_does_not_answer_is_exit_2() {
    // One second is short for a test and long enough for the first connection.
    let env = Env::build(1000, Some(FakeAgentHost::start().await)).await;
    let cases: AgentLists = vec![agent_fail(Code::Unavailable, "service-migrating"), Scripted::Hang];
    for (n, (failure, code)) in cases.into_iter().zip(["Unavailable", "DeadlineExceeded"]).enumerate() {
        env.script(vec![list(vec![])], vec![]);
        env.script_agents(vec![failure], vec![]);
        let out = env.reseal_both(&[]).await;
        assert_eq!((out.code, env.agent_calls()), (Some(2), (3 * (n + 1), 0)), "{}", out.stderr);
        assert!(out.stderr.contains(code) && out.stderr.contains("3 tries"), "{}", out.stderr);
        assert_eq!(out.stdout, both(&summary(0, 0, 0, 0, "0"), &summary(0, 0, 0, 0, "unknown")));
    }

    // Nothing listens at the address.
    let mut env = Env::with_host().await;
    env.host.take().expect("an agent host").stop().await;
    let out = env.reseal_both(&[]).await;
    assert_eq!((out.code, env.calls()), (Some(2), (2, 0)), "{}", out.stderr);
    assert!(out.stderr.contains("Unavailable") && out.stderr.contains("3 tries"), "{}", out.stderr);
}

#[tokio::test]
async fn an_agent_host_with_a_different_key_is_exit_2() {
    for rows in [vec![], vec![agent_row(11)]] {
        let env = Env::with_host().await;
        let answer = agents_pb::ListExternalAgentCredentialsToResealResponse {
            recipient_key_id: key_id(OLD).as_bytes().to_vec().into(),
            ..agent_page(rows, "")
        };
        env.script_agents(vec![Scripted::Answer(answer)], vec![agent_written(GENERATION + 1)]);
        let out = env.reseal_both(&[]).await;
        assert_eq!((out.code, env.agent_calls()), (Some(2), (1, 0)), "{}", out.stderr);
        assert!(out.stderr.contains(&format!("the agent host seals to the key {}", key_id(OLD))), "{}", out.stderr);
    }
}

#[tokio::test]
async fn an_agent_host_with_no_key_setting() {
    let answer = |rows| {
        Scripted::Answer(agents_pb::ListExternalAgentCredentialsToResealResponse {
            recipient_key_id: Vec::new().into(),
            ..agent_page(rows, "")
        })
    };
    let env = Env::with_host().await;
    env.script_agents(vec![answer(vec![])], vec![]);
    let out = env.reseal_both(&[]).await;
    assert_eq!((out.code, out.stderr.as_str()), (Some(0), ""), "{}", out.stdout);
    assert_eq!(out.stdout, both(&summary(0, 0, 0, 0, "0"), &summary(0, 0, 0, 0, "0")));

    let env = Env::with_host().await;
    env.script_agents(vec![answer(vec![agent_row(11)])], vec![agent_written(GENERATION + 1)]);
    let out = env.reseal_both(&[]).await;
    assert_eq!((out.code, env.agent_calls()), (Some(2), (1, 0)), "{}", out.stderr);
    assert!(out.stderr.contains("external_agents.recipient_public_key_file"), "{}", out.stderr);
}

#[tokio::test]
async fn a_changed_agent_credential_continues() {
    let env = Env::with_host().await;
    env.script_agents(
        vec![agent_list(vec![agent_row(11), agent_row(12)]), agent_list(vec![])],
        vec![agent_fail(Code::Aborted, "agent-credential-changed"), agent_written(GENERATION + 1)],
    );
    let out = env.reseal_both(&[]).await;
    assert_eq!((out.code, out.stderr.as_str(), env.agent_calls()), (Some(0), "", (2, 2)));
    assert_eq!(out.stdout, both(&summary(0, 0, 0, 0, "0"), &(summary(1, 1, 0, 0, "0") + &old_keys(2))));

    // The code, the reason and the domain of the agent host decide. Each other answer stops the run.
    for failure in [
        agent_fail(Code::Aborted, "agent-version-mismatch"),
        agent_fail(Code::Internal, "agent-credential-changed"),
        fail(Code::Aborted, Some("agent-credential-changed")),
        fail(Code::Aborted, None),
        agent_fail(Code::InvalidArgument, "invalid-agent-field"),
    ] {
        let env = Env::with_host().await;
        env.script_agents(vec![agent_list(vec![agent_row(11), agent_row(12)]), agent_list(vec![])], vec![failure]);
        let out = env.reseal_both(&[]).await;
        assert_eq!((out.code, env.agent_calls()), (Some(2), (1, 1)), "{}", out.stderr);
        assert_eq!(out.stderr.contains("another recipient key"), out.stderr.contains("InvalidArgument"), "{}", out.stderr);
    }
}

/// The agent host stored the blob, and the answer was lost.
#[tokio::test]
async fn a_lost_answer_to_an_agent_write_is_changed() {
    let env = Env::with_host().await;
    env.script_agents(
        vec![agent_list(vec![agent_row(11)]), agent_list(vec![])],
        vec![agent_fail(Code::Unavailable, "store-unavailable"), agent_fail(Code::Aborted, "agent-credential-changed")],
    );
    let out = env.reseal_both(&[]).await;
    assert_eq!((out.code, env.agent_calls()), (Some(0), (2, 2)), "{}", out.stderr);
    let writes = env.host().reseal_calls();
    assert!(writes[0].request == writes[1].request, "each try sends the same request");
    env.assert_agent_operator();
}

#[tokio::test]
async fn a_dry_run_covers_both_stores() {
    const DRY: &str = "dry run: nothing was written\n";
    let env = Env::with_host().await;
    env.script_agents(vec![agent_list(vec![agent_row(11)])], vec![agent_written(GENERATION + 1)]);
    let out = env.reseal_both(&["--dry-run"]).await;
    assert_eq!((out.code, out.stderr.as_str()), (Some(3), ""), "{}", out.stdout);
    assert_eq!((env.calls(), env.agent_calls()), ((1, 0), (1, 0)));
    let (model, agents) = (summary(0, 0, 0, 0, "0"), summary(0, 0, 0, 0, "1") + &old_keys(1));
    let want = both(&format!("{DRY}{model}"), &format!("{DRY}{agents}"));
    assert_eq!(out.stdout, want.replace(&no_exports(), &export_block(&format!("{DRY}{}", summary(0, 0, 0, 0, "0")))));
}

#[tokio::test]
async fn an_agent_row_that_cannot_be_read_is_failed() {
    let mut bad: Vec<agents_pb::ExternalAgentCredentialToReseal> = (11..=16).map(agent_row).collect();
    bad[0].agent_prn = "bad-agent\u{1b}[2J".to_owned();
    bad[1].agent_prn = agent_prn(12).replace(":agent/", ":inbox/");
    bad[2].agent_prn = agent_prn(13).replace(":agents:", ":iam:");
    bad[3].agent_prn = format!("prn:pgs:agents:::agent/{}", Uuid::from_u128(14));
    bad[4].url = String::new();
    bad[5].sealed = None;
    for (n, bad) in bad.into_iter().enumerate() {
        let env = Env::with_host().await;
        let name = bad.agent_prn.escape_debug().to_string();
        // The good row after the bad one is written.
        env.script_agents(vec![agent_list(vec![bad.clone(), agent_row(20)]), agent_list(vec![bad])], vec![agent_written(GENERATION + 1)]);
        let out = env.reseal_both(&[]).await;
        assert_eq!((out.code, env.agent_calls()), (Some(3), (2, 1)), "row {n}: {}", out.stderr);
        assert_eq!(out.stdout, both(&summary(0, 0, 0, 0, "0"), &(summary(1, 0, 0, 1, "1") + &old_keys(1))), "row {n}");
        assert!(out.stderr.contains(&name), "row {n}: {}", out.stderr);
        assert!(!out.stderr.trim_end().chars().any(char::is_control), "row {n}: {:?}", out.stderr);
    }
}

#[tokio::test]
async fn an_agent_answer_that_cannot_be_read_stops() {
    let cursor = Uuid::from_u128(12).to_string();
    let short_key = agents_pb::ListExternalAgentCredentialsToResealResponse {
        recipient_key_id: vec![1; 7].into(),
        ..agent_page(vec![], "")
    };
    let cases = [
        (vec![Scripted::Answer(short_key)], 1, "key id"),
        (vec![Scripted::Answer(agent_page(vec![], "canary-cursor"))], 1, "cursor"),
        // The last answer repeats, so the second page has the same cursor.
        (vec![Scripted::Answer(agent_page(vec![], &cursor))], 2, "cursor"),
    ];
    for (lists, calls, text) in cases {
        let env = Env::with_host().await;
        env.script_agents(lists, vec![]);
        let out = env.reseal_both(&[]).await;
        assert_eq!((out.code, env.agent_calls()), (Some(2), (calls, 0)), "{}", out.stderr);
        assert!(out.stderr.contains(text) && out.stderr.contains("the agent host"), "{}", out.stderr);
    }

    for generation in [0, GENERATION, GENERATION + 2] {
        let env = Env::with_host().await;
        env.script_agents(vec![agent_list(vec![agent_row(11)]), agent_list(vec![])], vec![agent_written(generation)]);
        let out = env.reseal_both(&[]).await;
        assert_eq!((out.code, env.agent_calls()), (Some(2), (1, 1)), "{}", out.stderr);
        assert!(out.stderr.contains("unexpected generation"), "{}", out.stderr);
        assert_eq!(out.stdout, both(&summary(0, 0, 0, 0, "0"), &(summary(0, 0, 0, 0, "unknown") + &old_keys(1))));
    }
}

// --- the usage export targets (SMA-1178) ----------------------------------------------------------

/// As received: the blob is bound to this text, with no change.
const EXPORT_ENDPOINT: &str = "https://canary-lf.example/Base";
const EXPORT_SECRET: &str = "canary-export-secret";
const EXPORT_PUBLIC_KEY: &str = "pk-lf-1";

fn export_aad(n: u128, generation: i64) -> UsageExportAad<'static> {
    UsageExportAad {
        org: Uuid::from_u128(n),
        target_id: Uuid::from_u128(n + 1000),
        generation,
        kind: "langfuse",
        endpoint: EXPORT_ENDPOINT,
        public_ref: Some(EXPORT_PUBLIC_KEY),
    }
}

/// The target of the organization `n`, sealed to the old key.
fn export_row(n: u128) -> pb::UsageExportRoute {
    let blob = seal_usage_export(ring(&[OLD]).public_key(&key_id(OLD)).expect("a key"), &export_aad(n, GENERATION), EXPORT_SECRET).expect("a seal");
    pb::UsageExportRoute {
        org_prn: org_prn(Uuid::from_u128(n)),
        target_id: Uuid::from_u128(n + 1000).to_string(),
        settings: Some(pb::UsageExportSettings {
            endpoint: EXPORT_ENDPOINT.to_owned(),
            backend: Some(pb::usage_export_settings::Backend::Langfuse(pb::LangfuseExportSettings {
                public_key: EXPORT_PUBLIC_KEY.to_owned(),
            })),
        }),
        generation: GENERATION,
        sealed: Some(pb::SealedUsageExportSecret { blob: blob.into() }),
    }
}

fn export_list(candidates: Vec<pb::UsageExportRoute>) -> Scripted<pb::ListUsageExportResealCandidatesResponse> {
    Scripted::Answer(pb::ListUsageExportResealCandidatesResponse {
        recipient_key_id: key_id(NEW).as_bytes().to_vec().into(),
        candidates,
        next_cursor: String::new(),
    })
}

fn export_written(generation: i64) -> Scripted<pb::ResealUsageExportTargetResponse> {
    Scripted::Answer(pb::ResealUsageExportTargetResponse { generation })
}

#[tokio::test]
async fn a_run_reseals_the_export_targets() {
    let env = Env::with_host().await;
    env.script_exports(vec![export_list(vec![export_row(1), export_row(2)]), export_list(vec![])], vec![export_written(GENERATION + 1)]);
    let out = env.reseal_both(&[]).await;
    assert_eq!((out.code, out.stderr.as_str()), (Some(0), ""), "{}", out.stdout);
    let zero = summary(0, 0, 0, 0, "0");
    assert_eq!(
        out.stdout,
        format!(
            "model credentials:\n{zero}external agent credentials:\n{zero}{}",
            export_block(&(summary(2, 0, 0, 0, "0") + &old_keys(2)))
        )
    );
    let flags: Vec<bool> = env.iam.reseal_list_calls().into_iter().map(|c| c.reseals_usage_export).collect();
    assert!(!flags.is_empty() && flags.iter().all(|f| *f), "{flags:?}");

    let authorizations = env.exports.list_calls().into_iter().map(|c| c.authorization);
    let writes = env.exports.reseal_calls();
    assert!(authorizations.chain(writes.iter().map(|c| c.authorization.clone())).all(|a| a.as_deref() == Some(OPERATOR)));
    assert_eq!(writes.len(), 2);
    for (n, call) in [1_u128, 2].into_iter().zip(&writes) {
        let request = &call.request;
        assert_eq!(request.org_prn, org_prn(Uuid::from_u128(n)));
        assert_eq!(request.target_id, Uuid::from_u128(n + 1000).to_string());
        assert_eq!(request.expected_generation, GENERATION);
        assert_eq!(request.expected_key_id.as_ref(), key_id(OLD).as_bytes());
        // Only the new key opens the new blob, with the generation plus 1 and the endpoint as received.
        let secret = open_usage_export(&ring(&[NEW]), &export_aad(n, GENERATION + 1), &request.sealed_blob).expect("opens");
        assert_eq!(secret.as_str(), EXPORT_SECRET);
    }
}

#[tokio::test]
async fn a_dry_run_writes_no_export_target() {
    let env = Env::new().await;
    env.script(vec![list(vec![])], vec![]);
    env.script_exports(vec![export_list(vec![export_row(1)])], vec![export_written(GENERATION + 1)]);
    let out = env.reseal(&["--dry-run"]).await;
    assert_eq!((out.code, out.stderr.as_str()), (Some(3), ""), "{}", out.stdout);
    let block = export_block(&format!("dry run: nothing was written\n{}{}", summary(0, 0, 0, 0, "1"), old_keys(1)));
    assert!(out.stdout.ends_with(&block), "{}", out.stdout);
    assert_eq!(env.export_calls(), (1, 0));
}

#[tokio::test]
async fn a_missing_export_role_is_a_failure() {
    let env = Env::with_host().await;
    env.script(vec![list(vec![org_row(1)]), list(vec![])], vec![written(GENERATION + 1)]);
    env.script_agents(vec![agent_list(vec![agent_row(11)]), agent_list(vec![])], vec![agent_written(GENERATION + 1)]);
    env.script_exports(vec![fail(Code::PermissionDenied, Some("forbidden"))], vec![]);
    let out = env.reseal_both(&[]).await;
    assert_eq!((out.code, env.calls(), env.agent_calls(), env.export_calls()), (Some(2), (2, 1), (2, 1), (1, 0)), "{}", out.stderr);
    assert!(out.stdout.ends_with(&export_block(&summary(0, 0, 0, 0, "unknown"))), "{}", out.stdout);
    assert!(out.stderr.contains("the account needs the role usage_export_resealer at Root"), "{}", out.stderr);
    assert!(out.stderr.contains("ListUsageExportResealCandidates failed with PermissionDenied (forbidden)"), "{}", out.stderr);
}

#[tokio::test]
async fn an_iam_without_the_service_is_too_old() {
    let env = Env::new().await;
    env.script(vec![list(vec![])], vec![]);
    // tonic answers `Unimplemented` with no reason for a service that it does not have.
    env.script_exports(vec![Scripted::Fail(Status::unimplemented("canary-message"))], vec![]);
    let out = env.reseal(&[]).await;
    assert_eq!(out.code, Some(2), "{}", out.stderr);
    assert!(out.stderr.contains("IAM is too old and does not have this call"), "{}", out.stderr);
    assert!(out.stdout.ends_with(&export_block(&summary(0, 0, 0, 0, "unknown"))), "{}", out.stdout);
}

#[tokio::test]
async fn an_export_row_that_cannot_be_read_counts_as_failed() {
    let env = Env::new().await;
    env.script(vec![list(vec![])], vec![]);
    // One row with no backend, and one with no endpoint. The command can build no AAD for them.
    let mut no_backend = export_row(1);
    no_backend.settings.as_mut().expect("settings").backend = None;
    let mut no_endpoint = export_row(2);
    no_endpoint.settings.as_mut().expect("settings").endpoint = String::new();
    env.script_exports(vec![export_list(vec![no_backend.clone(), no_endpoint.clone()])], vec![]);
    let out = env.reseal(&[]).await;
    assert_eq!((out.code, env.export_calls()), (Some(3), (2, 0)), "{}", out.stderr);
    assert!(out.stdout.ends_with(&export_block(&summary(0, 0, 0, 2, "2"))), "{}", out.stdout);
    let line = |org: &str| format!("cannot read the usage export target of {org}\n");
    assert_eq!(out.stderr, line(&no_backend.org_prn) + &line(&no_endpoint.org_prn));
}

#[tokio::test]
async fn another_recipient_key_gives_a_hint() {
    let env = Env::new().await;
    env.script(vec![list(vec![])], vec![]);
    env.script_exports(vec![export_list(vec![export_row(1)])], vec![fail(Code::InvalidArgument, Some("usage-export-field-invalid"))]);
    let out = env.reseal(&[]).await;
    assert_eq!(out.code, Some(2), "{}", out.stderr);
    assert!(out.stderr.contains("(usage-export-field-invalid): IAM can have another recipient key"), "{}", out.stderr);
}

#[tokio::test]
async fn a_changed_and_a_removed_target_are_counted() {
    let env = Env::new().await;
    env.script(vec![list(vec![])], vec![]);
    env.script_exports(
        vec![export_list(vec![export_row(1), export_row(2)]), export_list(vec![])],
        vec![fail(Code::Aborted, Some("usage-export-target-changed")), fail(Code::NotFound, Some("usage-export-target-not-found"))],
    );
    let out = env.reseal(&[]).await;
    assert_eq!((out.code, env.export_calls()), (Some(0), (2, 2)), "{}", out.stderr);
    assert!(out.stdout.ends_with(&export_block(&(summary(0, 1, 1, 0, "0") + &old_keys(2)))), "{}", out.stdout);
}

#[tokio::test]
async fn the_export_run_reads_each_page() {
    let env = Env::new().await;
    env.script(vec![list(vec![])], vec![]);
    let cursor = Uuid::from_u128(1).to_string();
    let first = pb::ListUsageExportResealCandidatesResponse {
        recipient_key_id: key_id(NEW).as_bytes().to_vec().into(),
        candidates: vec![export_row(1)],
        next_cursor: cursor.clone(),
    };
    env.script_exports(
        vec![Scripted::Answer(first), export_list(vec![export_row(2)]), export_list(vec![])],
        vec![export_written(GENERATION + 1)],
    );
    let out = env.reseal(&[]).await;
    assert_eq!((out.code, out.stderr.as_str()), (Some(0), ""), "{}", out.stdout);
    assert!(out.stdout.ends_with(&export_block(&(summary(2, 0, 0, 0, "0") + &old_keys(2)))), "{}", out.stdout);
    let cursors: Vec<String> = env.exports.list_calls().into_iter().map(|c| c.cursor).collect();
    assert_eq!(cursors, ["", &cursor, ""]);
}

/// A bad cursor that is read as "the last page" hides the rows of the next pages.
#[tokio::test]
async fn an_export_cursor_that_cannot_be_read_stops_the_run() {
    let env = Env::new().await;
    env.script(vec![list(vec![])], vec![]);
    let bad = pb::ListUsageExportResealCandidatesResponse {
        recipient_key_id: key_id(NEW).as_bytes().to_vec().into(),
        candidates: vec![],
        next_cursor: "canary-cursor".to_owned(),
    };
    env.script_exports(vec![Scripted::Answer(bad), export_list(vec![])], vec![]);
    let out = env.reseal(&[]).await;
    assert_eq!((out.code, env.export_calls()), (Some(2), (1, 0)), "{}", out.stderr);
    assert!(out.stderr.contains("cursor"), "{}", out.stderr);
}

/// The marker row of IAM (SMA-1178) is no credential. The code that reads a model row did not
/// change, so this is also what a command of an older release does.
#[tokio::test]
async fn the_marker_row_gives_exit_code_3() {
    let marker = pb::ResealCandidate {
        credential_id: "usage-export-targets".to_owned(),
        scope_prn: "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000".to_owned(),
        provider: pb::ModelProvider::Unspecified as i32,
        base_url: None,
        generation: 0,
        sealed: None,
    };
    for more in [&["--dry-run"][..], &[]] {
        let env = Env::new().await;
        env.script(vec![list(vec![marker.clone()])], vec![]);
        let out = env.reseal(more).await;
        assert_eq!((out.code, env.calls().1), (Some(3), 0), "{}", out.stderr);
        assert!(out.stderr.contains("cannot read the model credential usage-export-targets"), "{}", out.stderr);
    }
}

#[tokio::test]
async fn no_output_has_a_secret_an_endpoint_or_a_token() {
    let env = Env::new().await;
    env.script(vec![list(vec![])], vec![]);
    let mut unopenable = export_row(2);
    unopenable.generation = GENERATION + 3;
    // The row that does not open comes first: the stop at the second row must not hide it.
    // `Env::command` refuses each output with "canary": the secret, the endpoint and the message
    // of a status all have that word, and the tokens are on its list.
    for ((lists, writes), (unopened, stop)) in [
        (vec![export_list(vec![unopenable, export_row(1)])], vec![export_written(GENERATION + 9)]),
        (vec![export_list(vec![export_row(1)])], vec![fail(Code::Internal, None)]),
    ]
    .into_iter()
    .zip([(Some(org_prn(Uuid::from_u128(2))), "unexpected generation"), (None, "failed with Internal")])
    {
        env.script_exports(lists, writes);
        let out = env.reseal(&[]).await;
        assert_eq!(out.code, Some(2), "{}", out.stderr);
        assert!(!out.stderr.contains(EXPORT_PUBLIC_KEY), "{}", out.stderr);
        assert!(out.stderr.contains(stop), "{}", out.stderr);
        if let Some(org) = unopened {
            assert!(out.stderr.contains(&format!("cannot reseal the usage export target of {org}: ")), "{}", out.stderr);
        }
    }
}
