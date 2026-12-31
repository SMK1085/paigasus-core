// SPDX-License-Identifier: Apache-2.0

//! SMA-1148: the gateway process with a usage store. It serves without its database, it writes and
//! drains, and a wrong `kind` stops it.

mod support;

use std::path::Path;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use support::gateway_process::{Gateway, closed_addr, fake_iam, upstream};
use support::model_iam::{FakeModelIam, TEST_PRIVATE_KEY};
use support::usage_pg::{self, connect, scalar_i64};
use tempfile::TempDir;

const PASSWORD: &str = "canary-pw-93d1";

/// A gateway with `[usage]` and a store of `kind` at `database_url`.
async fn spawn(kind: &str, database_url: &str, iam: &FakeModelIam, upstream: &str) -> Gateway {
    let dir = TempDir::new().unwrap();
    let file = |name: &str, bytes: &[u8]| -> String {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).expect("write");
        path.to_str().map(str::to_owned).expect("utf-8")
    };
    let iam_key = file("iam-key", b"iam-credential-of-the-test");
    let model_key = file("model-key", &TEST_PRIVATE_KEY);
    let addr = closed_addr().await;
    let iam = iam.addr;
    let text = format!(
        r#"
        http_addr = "{addr}"
        log_level = "debug"
        [upstream.openai]
        base_url = "{upstream}"
        [model_credentials]
        private_key_files = ["{model_key}"]
        [iam]
        grpc_addr = "http://{iam}"
        service_credential_file = "{iam_key}"
        tls = {{ mode = "loopback_insecure" }}
        [usage]
        enabled = true
        [usage.store]
        kind = "{kind}"
        database_url = "{database_url}"
        "#
    );
    assert!(Path::new(&iam_key).exists());
    Gateway::start(dir, addr, &text)
}

async fn metrics(gateway: &Gateway) -> String {
    gateway.http.get(format!("{}/metrics", gateway.url)).send().await.expect("metrics").text().await.expect("text")
}

async fn until_metric(gateway: &Gateway, line: &str) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let text = metrics(gateway).await;
        if text.lines().any(|l| l == line) {
            return;
        }
        assert!(Instant::now() < deadline, "{line}: {text}\n{}", gateway.log());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn the_binary_serves_without_its_database() {
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let url = format!("postgres://usage:{PASSWORD}@{}/usage", closed_addr().await);
    let mut gateway = spawn("postgres", &url, &iam, &upstream.base_url).await;
    gateway.wait_ready().await;
    assert_eq!(gateway.chat().await, StatusCode::OK, "{}", gateway.log());
    until_metric(&gateway, "gateway_usage_store_up 0").await;
    let log = gateway.log();
    assert!(log.contains("usage is on") && !log.contains(PASSWORD), "{log}");
    assert!(gateway.child.try_wait().unwrap().is_none(), "the gateway still runs");
}

#[tokio::test]
async fn the_binary_writes_and_drains() {
    let Some((_pg, url)) = usage_pg::empty_postgres().await else { return };
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let mut gateway = spawn("postgres", &url, &iam, &upstream.base_url).await;
    gateway.wait_ready().await;
    until_metric(&gateway, "gateway_usage_store_up 1").await;
    assert_eq!(gateway.chat().await, StatusCode::OK, "{}", gateway.log());
    // The signal goes to the process that this test started.
    let sent = std::process::Command::new("kill").arg("-TERM").arg(gateway.child.id().to_string()).status().expect("kill");
    assert!(sent.success());
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = gateway.child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "the gateway did not stop: {}", gateway.log());
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(status.success(), "{status}: {}", gateway.log());
    let db = connect(&url).await;
    assert_eq!(scalar_i64(&db, "SELECT count(*)::bigint AS n FROM usage_record").await, 1, "{}", gateway.log());
}

#[tokio::test]
async fn a_wrong_kind_stops_the_binary() {
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let url = format!("postgres://usage:{PASSWORD}@127.0.0.1:1/usage");
    let mut gateway = spawn("mysql", &url, &iam, &upstream.base_url).await;
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = gateway.child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "the gateway did not stop: {}", gateway.log());
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let log = gateway.log();
    assert!(!status.success() && log.contains("mysql") && !log.contains(PASSWORD), "{status}: {log}");
}

/// A secret and a host that no output of the process may hold.
const CANARY: &str = "S3cretCanary";
const CANARY_HOST: &str = "db-canary.invalid";

/// The boot errors, the boot log, the TLS warning, the list of refused addresses and the connect errors at
/// `log_level = "debug"`: none of them holds a part of a malformed database URL.
#[tokio::test]
async fn no_output_of_the_binary_holds_a_part_of_the_database_url() {
    let (iam, upstream) = (fake_iam().await, upstream().await);
    let closed = closed_addr().await;
    // (the URL, the gateway starts)
    for (url, starts) in [
        (format!("postgres://usage:?{CANARY}@{CANARY_HOST}/usage"), false),
        (format!("postgres://usage:12?{CANARY}@{CANARY_HOST}/usage"), false),
        (format!("postgres://usage:{CANARY}@/usage"), false),
        (format!("postgres://usage:p@{CANARY_HOST}/usage?sslmode={CANARY}"), false),
        // A `#` or a `/` moves the rest of the password and the host: the URL parses, with another host.
        (format!("postgres://usage:#{CANARY}@{CANARY_HOST}/usage"), true),
        (format!("postgres://usage:12#{CANARY}@{CANARY_HOST}/usage"), true),
        (format!("postgres://usage:/{CANARY}@{CANARY_HOST}/usage"), true),
        (format!("postgres://usage:pa@{CANARY}@{CANARY_HOST}/usage"), true),
        (format!("postgres://usage:pa {CANARY}@{CANARY_HOST}/usage"), true),
        (format!("postgres://usage:{CANARY}@{closed}/usage?application_name={CANARY}"), true),
    ] {
        let mut gateway = spawn("postgres", &url, &iam, &upstream.base_url).await;
        if starts {
            gateway.wait_ready().await;
            assert_eq!(gateway.chat().await, StatusCode::OK, "{}", gateway.log());
            let deadline = Instant::now() + Duration::from_secs(30);
            while !gateway.log().contains("the usage store is not ready") {
                assert!(Instant::now() < deadline, "{}", gateway.log());
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        } else {
            let deadline = Instant::now() + Duration::from_secs(30);
            while gateway.child.try_wait().unwrap().is_none() {
                assert!(Instant::now() < deadline, "the gateway did not stop: {}", gateway.log());
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        let log = gateway.log();
        assert!(!log.contains(CANARY) && !log.contains(CANARY_HOST), "{url}: {log}");
    }
}
