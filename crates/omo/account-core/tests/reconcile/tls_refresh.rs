//! The half of omo `tls-refresh.test.ts` that needs no session: a real TLS handshake with the
//! `tlsTestCertificate` fixture is refused by a client that trusts no one, and the server never
//! sees an HTTP request. What the session then does with that refusal (a retryable, not-sent
//! failure that leaves the stored sign-in as it was) belongs to the session module.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use tokio::io::AsyncReadExt;
use tokio_rustls::rustls::crypto::ring::default_provider;
use tokio_rustls::rustls::{ClientConfig, RootCertStore, ServerConfig};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use super::tls_test_certificate::tls_test_certificate;

fn decode_pem(pem: &str) -> Vec<u8> {
    let body: String = pem
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .collect();
    STANDARD
        .decode(body)
        .expect("base64 between the PEM markers")
}

#[test]
fn a_client_that_trusts_no_one_refuses_the_fixture_before_any_http_request() {
    let tls = tls_test_certificate();
    assert!(tls.cert.starts_with("-----BEGIN CERTIFICATE-----\n"));
    assert!(tls.key.starts_with("-----BEGIN PRIVATE KEY-----\n"));

    let provider = Arc::new(default_provider());
    let server_config = ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(decode_pem(&tls.cert))],
            PrivateKeyDer::Pkcs8(decode_pem(&tls.key).into()),
        )
        .expect("the key matches the certificate");
    let client_config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_root_certificates(RootCertStore::empty())
        .with_no_client_auth();

    let requests = Arc::new(AtomicUsize::new(0));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    let refused = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a loopback port");
        let address = listener.local_addr().expect("the bound address");
        let acceptor = TlsAcceptor::from(Arc::new(server_config));
        let served = Arc::clone(&requests);
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.expect("a connection");
            let mut head = [0u8; 1];
            let read = match acceptor.accept(socket).await {
                Ok(mut stream) => stream.read(&mut head).await.unwrap_or(0),
                Err(_) => 0,
            };
            if read > 0 {
                served.fetch_add(1, Ordering::SeqCst);
            }
        });

        let socket = tokio::net::TcpStream::connect(address)
            .await
            .expect("the client connects");
        let name = ServerName::try_from("localhost").expect("a server name");
        let outcome = TlsConnector::from(Arc::new(client_config))
            .connect(name, socket)
            .await;
        server.await.expect("the server task finished");
        outcome.err()
    });

    let error = refused.expect("the handshake is refused");
    assert!(error.to_string().to_lowercase().contains("certificate"));
    assert_eq!(requests.load(Ordering::SeqCst), 0);
}
