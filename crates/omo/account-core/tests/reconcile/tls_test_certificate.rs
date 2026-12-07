//! omo `tls-test-certificate.ts`: a self-signed certificate for `localhost` whose generated
//! private key never leaves memory. Node builds its X.509 by hand around an RSA key; rcgen builds
//! the same shape around an ECDSA P-256 key, which the test TLS stack accepts as readily.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

/// The pair `Bun.serve({ tls })` takes: a PKCS#8 private key and a certificate, both PEM.
pub struct TlsTestCertificate {
    pub key: String,
    pub cert: String,
}

fn pem(label: &str, der: &[u8]) -> String {
    let encoded = STANDARD.encode(der);
    let lines: Vec<&str> = encoded
        .as_bytes()
        .chunks(64)
        .map(|chunk| std::str::from_utf8(chunk).expect("base64 is ASCII"))
        .collect();
    format!(
        "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
        lines.join("\n")
    )
}

pub fn tls_test_certificate() -> TlsTestCertificate {
    let key_pair = rcgen::KeyPair::generate().expect("a key pair");
    let params = rcgen::CertificateParams::new(vec!["localhost".to_owned()])
        .expect("certificate parameters");
    let certificate = params
        .self_signed(&key_pair)
        .expect("a self-signed certificate");
    TlsTestCertificate {
        key: pem("PRIVATE KEY", &key_pair.serialize_der()),
        cert: pem("CERTIFICATE", certificate.der()),
    }
}
