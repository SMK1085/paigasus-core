// SPDX-License-Identifier: Apache-2.0

//! The container start of `support::start_postgres`: which connect errors get a new container. The
//! retry loop itself has its tests in `paigasus-test-docker` (`tests/support_docker_retry.rs`).

mod support;

use std::cell::Cell;
use std::time::Duration;

use sea_orm::ConnectOptions;
use support::docker::StartFailure;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A server that answers every connection with an HTTP error, so its first byte is `H`.
async fn http_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = [0; 64];
            let _ = stream.read(&mut request).await;
            let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
        }
    });
    port
}

fn url(port: u16) -> String {
    format!("postgres://postgres:postgres@127.0.0.1:{port}/postgres")
}

#[tokio::test]
async fn another_server_on_the_port_is_a_wrong_server_at_once() {
    let opts = ConnectOptions::new(url(http_server().await));
    let connect = support::connect_when_ready(opts, Duration::from_secs(60));
    let failure = tokio::time::timeout(Duration::from_secs(10), connect)
        .await
        .expect("the answer does not wait for the budget")
        .unwrap_err();
    assert!(matches!(&failure, StartFailure::WrongServer(cause) if cause.contains("0x48")), "{failure}");
}

#[tokio::test]
async fn a_closed_port_is_not_ready() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let mut opts = ConnectOptions::new(url(port));
    opts.connect_timeout(Duration::from_millis(100)).acquire_timeout(Duration::from_millis(100));
    let failure = support::connect_when_ready(opts, Duration::from_millis(200)).await.unwrap_err();
    assert!(matches!(&failure, StartFailure::NotReady(_)), "{failure}");
}

/// The first start reaches the HTTP server in place of its container. The second start succeeds.
#[tokio::test]
async fn a_wrong_server_gets_a_new_container() {
    let wrong = http_server().await;
    let starts = Cell::new(0);
    let options = |real: String| {
        starts.set(starts.get() + 1);
        ConnectOptions::new(if starts.get() == 1 { url(wrong) } else { real })
    };
    let Some((_node, db)) = support::start_postgres("a_wrong_server_gets_a_new_container", options).await else {
        return;
    };
    assert_eq!(starts.get(), 2);
    db.ping().await.expect("the second container answers");
}
