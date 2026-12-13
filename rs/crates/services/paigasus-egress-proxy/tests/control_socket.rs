// SPDX-License-Identifier: Apache-2.0

//! The control socket against a real Unix socket in a temporary directory. The server's
//! `worker_uid` is the test's own uid, except in the peer test. The run registry uses a fake
//! store (ruling F10); `registration_pg` covers the Postgres store.

mod support;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use paigasus_egress_core::control::MAX_FRAME_BYTES;
use paigasus_egress_core::{ControlErrorCode, ControlOk, ControlRequest, ControlResponse, ControlResult, CredentialAad, CredentialState, KeyRing, PlaintextB64, Unsealer as _};
use paigasus_egress_proxy::control::{bind_control_socket, clear_runs_dir, serve_control};
use paigasus_egress_proxy::registry::RunRegistry;
use paigasus_egress_proxy::store::{CredentialRow, CredentialVersion, EgressStore, RunContext, RunQuery, StoreError};
use serde_json::json;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;
use tokio::sync::watch;
use uuid::Uuid;

/// A read that waits longer than this has hung.
const READ_LIMIT: Duration = Duration::from_secs(10);

fn own_uid() -> u32 {
    nix::unistd::getuid().as_raw()
}

fn ring() -> Arc<KeyRing> {
    support::ring_of(9)
}

/// A store that knows one run (`uuid(6)`, token 7) and no credential. The run `uuid(66)` gives a
/// store failure.
struct FakeStore;

#[async_trait]
impl EgressStore for FakeStore {
    async fn check_run(&self, q: &RunQuery) -> Result<Option<RunContext>, StoreError> {
        if q.run_id == uuid(66) {
            return Err(StoreError::Unavailable);
        }
        Ok((q.run_id == uuid(6) && q.lease_token == 7).then(|| RunContext {
            org: uuid(1),
            principal: uuid(2),
            agent: uuid(3),
            started_at: chrono::Utc::now(),
            egress_domains: vec!["api.test".to_owned()],
        }))
    }
    async fn load_credentials(&self, _: Uuid, _: Uuid) -> Result<Vec<CredentialRow>, StoreError> {
        Ok(Vec::new())
    }
    async fn credential_versions(&self, _: Uuid, _: Uuid) -> Result<Vec<CredentialVersion>, StoreError> {
        Ok(Vec::new())
    }
    async fn mark_state(&self, _: Uuid, _: i64, _: CredentialState) -> Result<bool, StoreError> {
        Ok(false)
    }
    async fn count_by_state(&self) -> Result<Vec<(CredentialState, i64)>, StoreError> {
        Ok(Vec::new())
    }
}

fn aad() -> CredentialAad {
    CredentialAad {
        id: uuid(1),
        org: uuid(2),
        principal: uuid(3),
        generation: 4,
    }
}

fn uuid(n: u128) -> uuid::Uuid {
    uuid::Uuid::from_u128(n)
}

/// A server on a fresh socket. Dropping it stops the server.
struct Server {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    registry: Arc<RunRegistry>,
    _stop: watch::Sender<bool>,
}

fn registry(dir: &Path, worker_uid: u32, ring: Arc<KeyRing>) -> Arc<RunRegistry> {
    let runs = dir.join("runs");
    clear_runs_dir(&runs).unwrap();
    let mut deps = support::test_deps(Arc::new(FakeStore), runs);
    deps.worker_uid = worker_uid;
    deps.ring = ring;
    RunRegistry::new(deps)
}

async fn start(worker_uid: u32, ring: Arc<KeyRing>) -> Server {
    let dir = support::short_tempdir();
    let path = dir.path().join("control.sock");
    let listener = bind_control_socket(&path).unwrap();
    let registry = registry(dir.path(), worker_uid, ring);
    let (stop, rx) = watch::channel(false);
    tokio::spawn(serve_control(listener, Arc::clone(&registry), rx));
    Server {
        _dir: dir,
        path,
        registry,
        _stop: stop,
    }
}

async fn write_frame(stream: &mut UnixStream, body: &[u8]) {
    stream.write_all(&(body.len() as u32).to_be_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
}

/// One answer frame, or `None` at the end of the stream.
async fn read_frame(stream: &mut UnixStream) -> Option<Vec<u8>> {
    let mut len = [0u8; 4];
    match tokio::time::timeout(READ_LIMIT, stream.read_exact(&mut len)).await.expect("the read hung") {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return None,
        Err(e) => panic!("read: {e}"),
    }
    let mut body = vec![0u8; u32::from_be_bytes(len) as usize];
    stream.read_exact(&mut body).await.unwrap();
    Some(body)
}

/// Read to the end. A reset counts as the end too: the server may close with unread bytes.
async fn bytes_until_close(stream: &mut UnixStream) -> Vec<u8> {
    let mut out = Vec::new();
    match tokio::time::timeout(READ_LIMIT, stream.read_to_end(&mut out)).await.expect("the read hung") {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => {}
        Err(e) => panic!("read: {e}"),
    }
    out
}

fn seal_request(id: &str, plaintext: &[u8]) -> Vec<u8> {
    serde_json::to_vec(&ControlRequest::Seal {
        id: id.to_owned(),
        aad: aad(),
        plaintext_b64: PlaintextB64::encode(plaintext),
    })
    .unwrap()
}

async fn connect(path: &Path) -> UnixStream {
    UnixStream::connect(path).await.unwrap()
}

#[tokio::test]
async fn a_seal_request_returns_a_blob_that_opens_with_the_ring() {
    let ring = ring();
    let server = start(own_uid(), ring.clone()).await;
    let mut stream = connect(&server.path).await;
    write_frame(&mut stream, &seal_request("r1", b"a secret of 24 bytes....")).await;
    let answer: ControlResponse = serde_json::from_slice(&read_frame(&mut stream).await.expect("an answer")).unwrap();
    assert_eq!(answer.id, "r1");
    let ControlResult::Ok(ControlOk::Sealed(sealed)) = answer.result else {
        panic!("not ok: {answer:?}");
    };
    assert_eq!(sealed.key_id, ring.primary().to_hex());
    let blob = sealed.to_blob().expect("base64");
    assert_eq!(&ring.open(&aad(), &blob.bytes).unwrap()[..], b"a secret of 24 bytes....");
    // The blob is bound to the row identity.
    let other = CredentialAad { generation: 5, ..aad() };
    assert!(ring.open(&other, &blob.bytes).is_err());
}

#[tokio::test]
async fn a_peer_with_another_uid_gets_no_answer() {
    let server = start(own_uid() + 1, ring()).await;
    let mut stream = connect(&server.path).await;
    // A valid request still gets no answer. The write can fail when the server has closed.
    let body = seal_request("r1", b"a secret of 24 bytes....");
    let mut framed = (body.len() as u32).to_be_bytes().to_vec();
    framed.extend_from_slice(&body);
    let _ = stream.write_all(&framed).await;
    assert!(bytes_until_close(&mut stream).await.is_empty());

    // Positive control: the same request to a server of the own uid gets an answer.
    let server = start(own_uid(), ring()).await;
    let mut stream = connect(&server.path).await;
    write_frame(&mut stream, &body).await;
    assert!(read_frame(&mut stream).await.is_some());
}

#[tokio::test]
async fn a_frame_over_1_mib_is_refused_and_closed() {
    let server = start(own_uid(), ring()).await;
    let mut stream = connect(&server.path).await;
    // Only the header: the codec refuses the frame at its length, before any body byte.
    let len = u32::try_from(MAX_FRAME_BYTES + 1).unwrap();
    stream.write_all(&len.to_be_bytes()).await.unwrap();
    assert!(bytes_until_close(&mut stream).await.is_empty());

    // Positive control: a frame of exactly 1 MiB is read and answered (not JSON, so bad_request).
    let mut stream = connect(&server.path).await;
    write_frame(&mut stream, &vec![b' '; MAX_FRAME_BYTES]).await;
    let answer: ControlResponse = serde_json::from_slice(&read_frame(&mut stream).await.expect("an answer")).unwrap();
    assert_eq!(answer.result, ControlResult::Error { code: ControlErrorCode::BadRequest });
}

#[tokio::test]
async fn bad_json_gets_bad_request_with_an_empty_id() {
    let server = start(own_uid(), ring()).await;
    let want = json!({"id": "", "error": {"code": "bad_request"}});
    let aad = json!({
        "id": "00000000-0000-0000-0000-000000000001",
        "org": "00000000-0000-0000-0000-000000000002",
        "principal": "00000000-0000-0000-0000-000000000003",
        "generation": 4,
    });
    let mut extra_aad_key = aad.clone();
    extra_aad_key["extra"] = json!(1);
    let bodies = [
        b"{not json".to_vec(),
        serde_json::to_vec(&json!({"op": "unseal", "id": "r1", "aad": aad, "plaintext_b64": "aGVsbG8="})).unwrap(),
        // An AAD with an unknown key does not parse (`deny_unknown_fields`).
        serde_json::to_vec(&json!({"op": "seal", "id": "r1", "aad": extra_aad_key, "plaintext_b64": "aGVsbG8="})).unwrap(),
    ];
    for body in bodies {
        let mut stream = connect(&server.path).await;
        write_frame(&mut stream, &body).await;
        let answer: serde_json::Value = serde_json::from_slice(&read_frame(&mut stream).await.expect("an answer")).unwrap();
        assert_eq!(answer, want, "{}", String::from_utf8_lossy(&body));
        assert!(read_frame(&mut stream).await.is_none(), "the server closes after bad_request");
    }
}

#[tokio::test]
async fn a_bad_base64_gets_bad_request_with_the_id() {
    let server = start(own_uid(), ring()).await;
    let mut stream = connect(&server.path).await;
    let body = serde_json::to_vec(&json!({"op": "seal", "id": "r7", "aad": serde_json::to_value(aad()).unwrap(), "plaintext_b64": "not base64!"})).unwrap();
    write_frame(&mut stream, &body).await;
    let answer: serde_json::Value = serde_json::from_slice(&read_frame(&mut stream).await.expect("an answer")).unwrap();
    assert_eq!(answer, json!({"id": "r7", "error": {"code": "bad_request"}}));
}

#[tokio::test]
async fn two_requests_on_one_connection_both_answer() {
    let ring = ring();
    let server = start(own_uid(), ring.clone()).await;
    let mut stream = connect(&server.path).await;
    write_frame(&mut stream, &seal_request("first", b"the first secret value")).await;
    write_frame(&mut stream, &seal_request("second", b"the second secret value")).await;
    for (id, plaintext) in [("first", &b"the first secret value"[..]), ("second", &b"the second secret value"[..])] {
        let answer: ControlResponse = serde_json::from_slice(&read_frame(&mut stream).await.expect("an answer")).unwrap();
        assert_eq!(answer.id, id);
        let ControlResult::Ok(ControlOk::Sealed(sealed)) = answer.result else {
            panic!("not ok");
        };
        assert_eq!(&ring.open(&aad(), &sealed.to_blob().unwrap().bytes).unwrap()[..], plaintext);
    }
}

#[tokio::test]
async fn the_server_stops_on_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("control.sock");
    let listener = bind_control_socket(&path).unwrap();
    let (stop, rx) = watch::channel(false);
    let task = tokio::spawn(serve_control(listener, registry(dir.path(), own_uid(), ring()), rx));
    stop.send(true).unwrap();
    tokio::time::timeout(READ_LIMIT, task).await.expect("the server stops").unwrap();
}

#[tokio::test]
async fn register_and_unregister_are_dispatched() {
    let server = start(own_uid(), ring()).await;
    let deadline = chrono::Utc::now() + chrono::Duration::minutes(10);
    let result = support::control_client::register(&server.path, uuid(6), uuid(4), 7, deadline).await;
    let ControlResult::Ok(ControlOk::Registered(reply)) = result else {
        panic!("not registered: {result:?}");
    };
    assert!(reply.socket_path.ends_with(&format!("/runs/{}.sock", uuid(6))), "{}", reply.socket_path);
    assert!(reply.ca_pem.starts_with("-----BEGIN CERTIFICATE-----"));
    assert_eq!(server.registry.len(), 1);
    // A wrong lease token is refused with the request id.
    let result = support::control_client::register(&server.path, uuid(6), uuid(4), 8, deadline).await;
    assert_eq!(result, ControlResult::Error { code: ControlErrorCode::Refused });
    // A store failure is its own code (decision D5).
    let result = support::control_client::register(&server.path, uuid(66), uuid(4), 7, deadline).await;
    assert_eq!(
        result,
        ControlResult::Error {
            code: ControlErrorCode::StoreUnavailable
        }
    );
    let result = support::control_client::unregister(&server.path, uuid(6)).await;
    assert_eq!(result, ControlResult::Ok(ControlOk::Unregistered {}));
    assert_eq!(server.registry.len(), 0);
}

#[test]
fn bind_control_socket_replaces_a_stale_file_and_sets_mode_0660() {
    use std::os::unix::fs::PermissionsExt as _;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let _guard = rt.enter();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("control.sock");
    std::fs::write(&path, b"stale").unwrap();
    let _listener = bind_control_socket(&path).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o660);
}

#[test]
fn clear_runs_dir_deletes_old_sockets() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let runs = dir.path().join("runs");
    // A missing directory is created with mode 0750.
    clear_runs_dir(&runs).unwrap();
    assert_eq!(std::fs::metadata(&runs).unwrap().permissions().mode() & 0o777, 0o750);

    // A real old socket and a plain file with the same suffix both go; other files stay.
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    {
        let _guard = rt.enter();
        let _old = tokio::net::UnixListener::bind(runs.join("run-1.sock")).unwrap();
    }
    std::fs::write(runs.join("run-2.sock"), b"").unwrap();
    std::fs::write(runs.join("keep.txt"), b"").unwrap();
    clear_runs_dir(&runs).unwrap();
    let mut left: Vec<String> = std::fs::read_dir(&runs).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, vec!["keep.txt".to_owned()]);
}
