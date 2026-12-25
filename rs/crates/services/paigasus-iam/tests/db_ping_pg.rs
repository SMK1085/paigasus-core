// SPDX-License-Identifier: Apache-2.0

//! The readiness ping and the monitor's own connection against real Postgres (SMA-937).

mod support;

use std::time::Duration;

use paigasus_iam::adapters::db_health::DatabasePing;
use paigasus_iam::adapters::persistence::{PgDatabasePing, ping_database};
use sea_orm::{ConnectOptions, ConnectionTrait, Database, Statement};

#[tokio::test]
async fn the_own_pool_pings_a_live_database() {
    let Some((node, _db)) = support::start_migrated_postgres().await else {
        return;
    };
    let ping = PgDatabasePing::connect_lazy(&support::connection_url(&node).await).unwrap();
    assert!(ping.ping().await.is_ok());
}

#[tokio::test]
async fn the_own_pool_ignores_a_full_request_pool() {
    let Some((node, _db)) = support::start_migrated_postgres().await else {
        return;
    };
    let url = support::connection_url(&node).await;
    let mut options = ConnectOptions::new(url.clone());
    options.max_connections(1);
    let request_pool = Database::connect(options).await.unwrap();
    let held = sea_orm::TransactionTrait::begin(&request_pool).await.unwrap();
    let _ = held.execute_raw(Statement::from_string(held.get_database_backend(), "SELECT 1")).await.unwrap();

    let ping = PgDatabasePing::connect_lazy(&url).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), ping.ping()).await.expect("ping did not finish in 2 s");
    assert!(result.is_ok(), "{result:?}");
    drop(held);
}

#[tokio::test]
async fn ping_database_is_the_readiness_statement() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    ping_database(&db).await.unwrap();
}

#[tokio::test]
async fn the_own_pool_does_not_log_its_sql() {
    let Some((node, _db)) = support::start_migrated_postgres().await else {
        return;
    };
    let url = support::connection_url(&node).await;
    let (logs, _logs_guard) = paigasus_logging::test_support::capture_logs();
    let ping = PgDatabasePing::connect_lazy(&url).unwrap();
    assert!(ping.ping().await.is_ok());
    let text = logs.text();
    assert!(!text.contains("SELECT 1"), "the monitor connection logged its SQL: {text}");
}

/// A TCP proxy in front of Postgres. [`StallProxy::stall_first`] stops the bytes of the FIRST
/// connection in both directions and keeps its sockets open, like a peer that is black-holed by
/// a network change. Every later connection forwards normally. The tasks end with the test's
/// runtime.
struct StallProxy {
    port: u16,
    accepted: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    stalled: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl StallProxy {
    async fn start(upstream_port: u16) -> Self {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = Arc::new(AtomicUsize::new(0));
        let stalled = Arc::new(AtomicBool::new(false));
        let (acc, st) = (accepted.clone(), stalled.clone());
        tokio::spawn(async move {
            loop {
                let Ok((client, _)) = listener.accept().await else { return };
                let first = acc.fetch_add(1, Ordering::SeqCst) == 0;
                let Ok(server) = tokio::net::TcpStream::connect(("127.0.0.1", upstream_port)).await else { return };
                let (client_rx, client_tx) = client.into_split();
                let (server_rx, server_tx) = server.into_split();
                for (rx, tx) in [(client_rx, server_tx), (server_rx, client_tx)] {
                    let st = st.clone();
                    tokio::spawn(forward(rx, tx, first, st));
                }
            }
        });
        Self { port, accepted, stalled }
    }

    fn stall_first(&self) {
        self.stalled.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn accepted(&self) -> usize {
        self.accepted.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// One direction of a proxied connection. A stalled first connection drops what it reads and
/// then waits forever with both halves open.
async fn forward(mut rx: tokio::net::tcp::OwnedReadHalf, mut tx: tokio::net::tcp::OwnedWriteHalf, first: bool, stalled: std::sync::Arc<std::sync::atomic::AtomicBool>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let n = match rx.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        if first && stalled.load(std::sync::atomic::Ordering::SeqCst) {
            let _keep_open = (rx, tx);
            std::future::pending::<()>().await;
            return;
        }
        if tx.write_all(&buf[..n]).await.is_err() {
            return;
        }
    }
}

/// Finding 1 of PR 645. A ping that times out on a stalled connection must drop that
/// connection. The next ping must open a new connection and succeed, while the old socket
/// still hangs. Before the fix the pool returned the stalled connection with an unbounded
/// ping that kept the only pool permit, so every later ping timed out.
#[tokio::test]
async fn a_timed_out_ping_drops_its_connection_and_the_next_ping_reconnects() {
    let Some((node, _db)) = support::start_migrated_postgres().await else {
        return;
    };
    let url = support::connection_url(&node).await;
    let upstream_port: u16 = url.rsplit(':').next().unwrap().split('/').next().unwrap().parse().unwrap();
    let proxy = StallProxy::start(upstream_port).await;
    let proxied = url.replace(&format!(":{upstream_port}/"), &format!(":{}/", proxy.port));

    let ping_timeout = Duration::from_secs(2);
    let ping = PgDatabasePing::connect_lazy(&proxied).unwrap();
    assert_eq!(proxy.accepted(), 0, "the monitor connected before the first ping");
    // The monitor applies its own `timeout(ping_timeout)` around each ping. Do the same here.
    let first = tokio::time::timeout(ping_timeout, ping.ping()).await;
    assert!(matches!(first, Ok(Ok(()))), "{first:?}");
    assert_eq!(proxy.accepted(), 1);

    proxy.stall_first();
    let stalled = tokio::time::timeout(ping_timeout, ping.ping()).await;
    assert!(stalled.is_err(), "the ping on the stalled connection did not time out: {stalled:?}");

    let next = tokio::time::timeout(ping_timeout, ping.ping()).await;
    assert!(matches!(next, Ok(Ok(()))), "the ping after a timeout did not recover on a new connection: {next:?}");
    assert_eq!(proxy.accepted(), 2, "the ping after a timeout did not open a new connection");
    let again = tokio::time::timeout(ping_timeout, ping.ping()).await;
    assert!(matches!(again, Ok(Ok(()))), "{again:?}");
    assert_eq!(proxy.accepted(), 2, "a good connection was not kept for the next ping");
}

/// The server can close the kept connection while it is idle. The next ping must try one new
/// connection and succeed, not report a failure.
#[tokio::test]
async fn a_closed_kept_connection_is_replaced_in_the_same_ping() {
    let Some((node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let ping = PgDatabasePing::connect_lazy(&support::connection_url(&node).await).unwrap();
    assert!(ping.ping().await.is_ok());
    let killed = db
        .query_one_raw(Statement::from_string(
            db.get_database_backend(),
            "SELECT count(pg_terminate_backend(pid)) AS n FROM pg_stat_activity \
             WHERE datname = current_database() AND pid <> pg_backend_pid() AND backend_type = 'client backend'",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get::<i64>("", "n")
        .unwrap();
    assert!(killed >= 1, "no backend was terminated");
    let result = ping.ping().await;
    assert!(result.is_ok(), "{result:?}");
}
