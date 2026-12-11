// SPDX-License-Identifier: Apache-2.0

//! The post-quantum guard (SMA-912 G5). Every handshake runs in memory, with no socket.

use std::sync::Arc;

use rustls::crypto::aws_lc_rs::kx_group;
use rustls::crypto::{CryptoProvider, SupportedKxGroup};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{ClientConfig, ClientConnection, ConnectionCommon, NamedGroup, RootCertStore, ServerConfig, ServerConnection, SideData};

/// Move bytes between the two sides until neither side is handshaking.
fn handshake(server_groups: Option<Vec<&'static dyn SupportedKxGroup>>) -> (ClientConnection, ServerConnection) {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("certificate");
    let cert_der: CertificateDer<'static> = cert.cert.der().clone();
    let key_der = PrivateKeyDer::try_from(cert.signing_key.serialize_der()).expect("key");

    let server_provider: Arc<CryptoProvider> = match server_groups {
        None => paigasus_tls::provider(),
        Some(groups) => {
            let mut p = (*paigasus_tls::provider()).clone();
            p.kx_groups = groups;
            Arc::new(p)
        }
    };
    let server_config = ServerConfig::builder_with_provider(server_provider)
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_no_client_auth()
        .with_single_cert(vec![cert_der.clone()], key_der)
        .expect("server config");

    let mut roots = RootCertStore::empty();
    roots.add(cert_der).expect("root");
    let client_config = ClientConfig::builder_with_provider(paigasus_tls::provider())
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();

    let mut client = ClientConnection::new(Arc::new(client_config), ServerName::try_from("localhost").expect("server name")).expect("client");
    let mut server = ServerConnection::new(Arc::new(server_config)).expect("server");

    for _ in 0..32 {
        if !client.is_handshaking() && !server.is_handshaking() {
            return (client, server);
        }
        pump(&mut client, &mut server);
        pump(&mut server, &mut client);
    }
    panic!("the handshake did not finish");
}

/// Write the TLS bytes of `from` and read them into `to`.
fn pump<A: SideData, B: SideData>(from: &mut ConnectionCommon<A>, to: &mut ConnectionCommon<B>) {
    let mut buf = Vec::new();
    while from.wants_write() {
        from.write_tls(&mut buf).expect("write_tls");
    }
    let mut slice = buf.as_slice();
    while !slice.is_empty() {
        to.read_tls(&mut slice).expect("read_tls");
        to.process_new_packets().expect("process_new_packets");
    }
}

#[test]
fn the_provider_puts_x25519mlkem768_first() {
    assert_eq!(paigasus_tls::provider().kx_groups[0].name(), NamedGroup::X25519MLKEM768);
}

#[test]
fn a_handshake_negotiates_x25519mlkem768_on_both_sides() {
    let (c, s) = handshake(None);
    assert_eq!(c.negotiated_key_exchange_group().map(|g| g.name()), Some(NamedGroup::X25519MLKEM768));
    assert_eq!(s.negotiated_key_exchange_group().map(|g| g.name()), Some(NamedGroup::X25519MLKEM768));
}

#[test]
fn a_server_without_ml_kem_falls_back_to_x25519() {
    let (c, _) = handshake(Some(vec![kx_group::X25519]));
    assert_eq!(c.negotiated_key_exchange_group().map(|g| g.name()), Some(NamedGroup::X25519));
}

#[test]
fn a_secp256r1_only_server_completes_after_a_hello_retry() {
    let (c, _) = handshake(Some(vec![kx_group::SECP256R1]));
    assert_eq!(c.negotiated_key_exchange_group().map(|g| g.name()), Some(NamedGroup::secp256r1));
    assert_eq!(c.handshake_kind(), Some(rustls::HandshakeKind::FullWithHelloRetryRequest));
}
