// SPDX-License-Identifier: Apache-2.0

//! A TCP forwarder with a fixed local address. The test selects what happens to connections, so it
//! can cut the database of one test and not stop a server that other tests use.

use std::net::SocketAddr;

use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateMode {
    Forward,
    /// Accept and close at once, and cut the open connections.
    Closed,
    /// Accept and send nothing. The open connections stop to carry bytes.
    Silent,
}

pub struct TcpGate {
    pub addr: SocketAddr,
    mode: watch::Sender<GateMode>,
    /// Counts the calls of [`TcpGate::drop_open_silently`].
    drops: watch::Sender<u64>,
}

impl TcpGate {
    pub async fn new(target: SocketAddr, mode: GateMode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind the gate");
        let addr = listener.local_addr().expect("the gate address");
        let (sender, receiver) = watch::channel(mode);
        let (drops, dropped) = watch::channel(0);
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let mut dropped = dropped.clone();
                dropped.mark_unchanged();
                tokio::spawn(serve(client, target, receiver.clone(), dropped));
            }
        });
        TcpGate { addr, mode: sender, drops }
    }

    pub fn set(&self, mode: GateMode) {
        self.mode.send_replace(mode);
    }

    /// The open connections stop to carry bytes and stay open, as after a NAT gateway forgot them. New
    /// connections follow the mode.
    pub fn drop_open_silently(&self) {
        self.drops.send_modify(|n| *n += 1);
    }

    /// `url` with the address of the gate in place of the address of `target`.
    pub fn url_of(&self, url: &str) -> String {
        let (head, tail) = url.rsplit_once('@').expect("a URL with a user");
        let path = tail.find('/').map_or("", |i| &tail[i..]);
        format!("{head}@{}{path}", self.addr)
    }
}

async fn serve(mut client: TcpStream, target: SocketAddr, mut mode: watch::Receiver<GateMode>, mut dropped: watch::Receiver<u64>) {
    let start = *mode.borrow_and_update();
    match start {
        GateMode::Closed => {}
        GateMode::Silent => {
            let _ = mode.changed().await;
        }
        GateMode::Forward => {
            let Ok(mut server) = TcpStream::connect(target).await else { return };
            let forgotten = tokio::select! {
                _ = tokio::io::copy_bidirectional(&mut client, &mut server) => return,
                _ = mode.wait_for(|m| *m != GateMode::Forward) => false,
                Ok(()) = dropped.changed() => true,
            };
            if forgotten {
                // Both sockets stay open until the gate closes each connection.
                let _ = mode.wait_for(|m| *m == GateMode::Closed).await;
                return;
            }
            if *mode.borrow_and_update() == GateMode::Silent {
                // Both sockets stay open, and no byte passes.
                let _ = mode.changed().await;
            }
        }
    }
}
