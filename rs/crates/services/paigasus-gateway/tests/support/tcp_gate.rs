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
}

impl TcpGate {
    pub async fn new(target: SocketAddr, mode: GateMode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind the gate");
        let addr = listener.local_addr().expect("the gate address");
        let (sender, receiver) = watch::channel(mode);
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                tokio::spawn(serve(client, target, receiver.clone()));
            }
        });
        TcpGate { addr, mode: sender }
    }

    pub fn set(&self, mode: GateMode) {
        self.mode.send_replace(mode);
    }

    /// `url` with the address of the gate in place of the address of `target`.
    pub fn url_of(&self, url: &str) -> String {
        let (head, tail) = url.rsplit_once('@').expect("a URL with a user");
        let path = tail.find('/').map_or("", |i| &tail[i..]);
        format!("{head}@{}{path}", self.addr)
    }
}

async fn serve(mut client: TcpStream, target: SocketAddr, mut mode: watch::Receiver<GateMode>) {
    let start = *mode.borrow_and_update();
    match start {
        GateMode::Closed => {}
        GateMode::Silent => {
            let _ = mode.changed().await;
        }
        GateMode::Forward => {
            let Ok(mut server) = TcpStream::connect(target).await else { return };
            tokio::select! {
                _ = tokio::io::copy_bidirectional(&mut client, &mut server) => return,
                _ = mode.wait_for(|m| *m != GateMode::Forward) => {}
            }
            if *mode.borrow_and_update() == GateMode::Silent {
                // Both sockets stay open, and no byte passes.
                let _ = mode.changed().await;
            }
        }
    }
}
