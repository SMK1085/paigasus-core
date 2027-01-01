// SPDX-License-Identifier: Apache-2.0

//! A forwarder that stops one connection at a marker, and keeps both sockets open.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

/// The URL of the database behind a forwarder. The first connection that sends a packet with
/// `marker` is lost after that packet: the server gets the packet, and then nothing goes in either
/// direction. Both sockets stay open, so neither side sees an end, as with a network path that
/// drops with no reset. Each other connection passes. The counter says how many connections froze.
pub async fn freeze_at(url: &str, marker: &'static str) -> (String, Arc<AtomicUsize>) {
    let (head, tail) = url.rsplit_once('@').expect("a user");
    let (address, path) = tail.split_once('/').expect("a database");
    let target = address.to_owned();
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let gate = format!("{head}@{}/{path}?sslmode=disable", listener.local_addr().expect("address"));
    let frozen = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&frozen);
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let (target, count) = (target.clone(), Arc::clone(&count));
            tokio::spawn(async move {
                let mut server = TcpStream::connect(target).await.expect("connect");
                let (mut up, mut down) = (vec![0; 65_536], vec![0; 65_536]);
                loop {
                    tokio::select! {
                        n = client.read(&mut up) => {
                            let Ok(n @ 1..) = n else { return };
                            let marked = up[..n].windows(marker.len()).any(|w| w == marker.as_bytes());
                            if server.write_all(&up[..n]).await.is_err() {
                                return;
                            }
                            if marked && count.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                                // Holds both sockets until the test ends.
                                std::future::pending::<()>().await;
                            }
                        }
                        n = server.read(&mut down) => {
                            let Ok(n @ 1..) = n else { return };
                            if client.write_all(&down[..n]).await.is_err() {
                                return;
                            }
                        }
                    }
                }
            });
        }
    });
    (gate, frozen)
}
