// SPDX-License-Identifier: Apache-2.0

//! `paigasus-gateway model-credentials reseal` (SMA-994 § 5.5): the built binary against the fake
//! IAM. The operator removes the old private key when the command exits with 0, so these tests show
//! that no row, cursor or answer of IAM is lost on the way.

mod support;

use std::collections::HashMap;
use std::io::Write;
use std::process::{Command, Stdio};

use paigasus_model_seal::{CredentialAad, KeyId, KeyRing, ScopeRef, open, seal};
use paigasus_proto::paigasus::iam::v1 as pb;
use support::model_iam::{FakeModelIam, ResealCall, Scripted, org_prn, project_prn, team_prn};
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

type Lists = Vec<Scripted<pb::ListResealCandidatesResponse>>;
type Writes = Vec<Scripted<pb::ResealModelCredentialResponse>>;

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
    /// Holds the port of `http_addr`, so a command that opens the port fails.
    _port: std::net::TcpListener,
}

impl Env {
    async fn new() -> Self {
        Self::with_timeout(LONG_MS).await
    }

    async fn with_timeout(call_timeout_ms: u64) -> Self {
        let env = Self {
            dir: TempDir::new().expect("tempdir"),
            iam: FakeModelIam::start().await,
            _port: std::net::TcpListener::bind("127.0.0.1:0").expect("bind"),
        };
        env.file("gateway-key", "gateway-credential\n");
        env.file("token", "operator-token\n");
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
        let text = format!(
            "http_addr = \"{}\"\n[iam]\ngrpc_addr = \"http://{}\"\nservice_credential_file = {:?}\ncall_timeout_ms = {call_timeout_ms}\ntls = {{ mode = \"loopback_insecure\" }}\n\
             [model_credentials]\nprivate_key_files = {keys:?}\n",
            self._port.local_addr().expect("addr"),
            self.iam.addr,
            self.path("gateway-key"),
        );
        self.file("gateway.toml", &text);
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
        for secret in ["canary", "operator-token", "gateway-credential"] {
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

    fn script(&self, lists: Lists, writes: Writes) {
        self.iam.script_reseal_lists(lists);
        self.iam.script_reseals(writes);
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
    assert_eq!(out.stdout, summary(3, 0, 0, 0, "0") + &old_keys(3));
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
    assert_eq!(out.stdout, format!("dry run: nothing was written\n{}{}", summary(0, 0, 0, 0, "1"), old_keys(1)));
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
    let (to, token) = (key_id(OLD).to_hex(), env.path("token"));
    let args = ["model-credentials", "reseal", "--to-key-id", &to, "--iam-credential-file", &token, "--no-agent-host"];
    let out = env.command(&args, "").await;
    assert_eq!((out.code, out.stderr.as_str()), (Some(0), ""));
    assert_eq!(out.stdout.lines().next(), Some(format!("target key: {to}").as_str()), "{}", out.stdout);
}

/// Exit code 0 lets the operator remove the old key. So it needs an answer about the agent host.
#[tokio::test]
async fn without_an_answer_about_the_agent_host_the_exit_is_2() {
    let env = Env::new().await;
    env.script(vec![list(vec![org_row(1)]), list(vec![])], vec![written(GENERATION + 1)]);
    let (to, token) = (key_id(NEW).to_hex(), env.path("token"));
    let out = env.command(&["model-credentials", "reseal", "--to-key-id", &to, "--iam-credential-file", &token], "").await;
    assert_eq!((out.code, env.calls()), (Some(2), (2, 1)), "{}", out.stderr);
    assert_eq!(out.stdout, summary(1, 0, 0, 0, "0") + &old_keys(1));
    assert!(out.stderr.contains("nobody checked the credentials of the external agents"), "{}", out.stderr);
}

#[tokio::test]
async fn no_agent_host_with_a_configured_agent_host_is_exit_1() {
    let env = Env::new().await;
    env.script(vec![list(vec![])], vec![]);
    let agents = format!(
        "[agents.host]\ngrpc_addr = \"http://127.0.0.1:1\"\nservice_credential_file = {:?}\ntls = {{ mode = \"loopback_insecure\" }}\n",
        env.path("agent-link-key")
    );
    let config = std::fs::read_to_string(env.dir.path().join("gateway.toml")).expect("a config");
    env.file("gateway.toml", &(config + &agents));
    let out = env.reseal(&[]).await;
    assert_eq!((out.code, out.stdout.as_str(), env.calls()), (Some(1), "", (0, 0)), "{}", out.stderr);
    assert!(out.stderr.contains("--no-agent-host") && out.stderr.contains("[agents.host]"), "{}", out.stderr);
}

/// This gateway cannot reseal the agent credentials yet. It must not read a token for them.
#[tokio::test]
async fn an_agent_host_token_is_exit_1_with_no_call() {
    let env = Env::new().await;
    env.script(vec![list(vec![])], vec![]);
    let (to, token) = (key_id(NEW).to_hex(), env.path("token"));
    for agent_token in ["canary-path", "-"] {
        let args = [
            "model-credentials",
            "reseal",
            "--to-key-id",
            &to,
            "--iam-credential-file",
            &token,
            "--agent-host-credential-file",
            agent_token,
        ];
        let out = env.command(&args, "canary-token\n").await;
        assert_eq!((out.code, out.stdout.as_str(), env.calls()), (Some(1), "", (0, 0)), "{}", out.stderr);
        assert!(out.stderr.contains("--agent-host-credential-file"), "{}", out.stderr);
    }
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
    assert_eq!(out.code, Some(1), "{}", out.stderr);
    assert!(out.stderr.contains(&to), "{}", out.stderr);
    assert_eq!(out.stdout, summary(0, 0, 0, 0, "unknown"));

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
        assert_eq!(out.stdout, summary(0, 0, 0, 0, "unknown"));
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
    assert_eq!(out.stdout, summary(0, 0, 0, 0, "unknown") + &old_keys(1));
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
        assert_eq!(out.stdout, summary(0, 1, 0, 0, "0") + &old_keys(1));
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
        assert_eq!(out.stdout, summary(0, 0, 0, 0, "unknown"));
        // A list call sends no blob, so the recipient key is not the cause.
        assert!(!out.stderr.contains(HINT), "{}", out.stderr);

        // The second write stops the run, and the summary keeps the first one.
        let env = Env::new().await;
        env.script(vec![list(vec![org_row(1), org_row(2), org_row(3)])], vec![written(GENERATION + 1), fail(code, Some(reason))]);
        let out = env.reseal(&[]).await;
        assert_eq!((out.code, env.calls()), (Some(2), (1, 2)), "{}", out.stderr);
        assert!(out.stderr.contains(&format!("{code:?}")) && out.stderr.contains(reason), "{}", out.stderr);
        assert_eq!(out.stdout, summary(1, 0, 0, 0, "unknown") + &old_keys(2));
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
    assert_eq!(out.stdout, summary(1, 1, 1, 0, "0") + &old_keys(3));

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
        assert_eq!(out.stdout, summary(0, 0, 0, 0, "unknown") + &old_keys(1));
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
    assert_eq!(out.stdout, summary(1, 0, 0, 3, "3") + &old_keys(1));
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
        assert_eq!(out.stdout, summary(0, 0, 0, 1, "1"), "row {n}");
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
