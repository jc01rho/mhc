use account_core::device_invite::sign_with_device_key;
use account_core::device_keys::generate_device_keys;
use aws_lc_rs::{
    agreement,
    signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};

const NODE_PRIVATE: &str = "MC4CAQAwBQYDK2VwBCIEIAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEB";
const NODE_PUBLIC: &str = "iojj3XQJ8ZX9UtstPLpdcspnCb8dlBIb83SIAbQPb1w";
const NODE_SIGNATURE: &str =
    "977qG3983_H6S4dYvpHpyX3VlwcjhHmmc3xq90FJ6sUotaaMCjl6zs6EI9YA5CXiBNazHSps85iUzmGKdlQdAw";
/// A second Node-generated key whose standard base64 carries both `+` and `/`.
const NODE_PLUS_SLASH_PRIVATE: &str =
    "MC4CAQAwBQYDK2VwBCIEIAAAAAKKqcjnBiVEY4KhwN/+HTxbepm41/YVNFNykbDP";
const NODE_PLUS_SLASH_URL_PRIVATE: &str =
    "MC4CAQAwBQYDK2VwBCIEIAAAAAKKqcjnBiVEY4KhwN_-HTxbepm41_YVNFNykbDP";
const NODE_PLUS_SLASH_SIGNATURE: &str =
    "iIPfdy_roCpXwEUlpdHylSySVa8bjiDO0GgyfyPm5K4-VghXbKbckHqRaCe7f2OiREsmEV6yoXWAJ2cZcaT0AQ";
/// PKCS#8 v1, `OneAsymmetricKey` with no public-key attributes: what `node:crypto` exports.
const ED25519_PKCS8_V1_PREFIX: &[u8] = &[
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];

#[test]
fn signs_utf8_with_a_node_generated_pkcs8_key() {
    let signature = sign_with_device_key(NODE_PRIVATE, "device invite 한글").expect("sign");
    assert_eq!(signature, NODE_SIGNATURE);
    let public = URL_SAFE_NO_PAD.decode(NODE_PUBLIC).expect("public key");
    let signature = URL_SAFE_NO_PAD.decode(signature).expect("signature");
    UnparsedPublicKey::new(&ED25519, public)
        .verify("device invite 한글".as_bytes(), &signature)
        .expect("signature verifies");
}

#[test]
fn accepts_base64_whitespace_like_node() {
    let key = format!("{}\n{}", &NODE_PRIVATE[..20], &NODE_PRIVATE[20..]);
    let signature = sign_with_device_key(&key, "device invite 한글").expect("sign");
    assert_eq!(signature, NODE_SIGNATURE);
}

#[test]
fn accepts_the_url_safe_alphabet_like_node() {
    assert!(NODE_PLUS_SLASH_PRIVATE.contains('+') && NODE_PLUS_SLASH_PRIVATE.contains('/'));
    let signature =
        sign_with_device_key(NODE_PLUS_SLASH_URL_PRIVATE, "device invite 한글").expect("sign");
    assert_eq!(signature, NODE_PLUS_SLASH_SIGNATURE);
}

#[test]
fn drops_a_trailing_character_that_leaves_a_one_byte_remainder_like_node() {
    // 65 url-safe characters: `Buffer.from(key, "base64")` pops the last one and decodes 48 bytes.
    let key = format!("{NODE_PLUS_SLASH_PRIVATE}A");
    assert_eq!(key.len() % 4, 1);
    let signature = sign_with_device_key(&key, "device invite 한글").expect("sign");
    assert_eq!(signature, NODE_PLUS_SLASH_SIGNATURE);
}

#[test]
fn refuses_a_key_with_interior_padding_like_node() {
    // Node drops everything from the first `=` on, leaving a key too short to parse.
    let key = format!("{}={}", &NODE_PRIVATE[..20], &NODE_PRIVATE[20..]);
    assert!(sign_with_device_key(&key, "text").is_err());
}

#[test]
fn generated_private_keys_match_their_public_keys() {
    let keys = generate_device_keys().expect("generate");
    let signing_der = STANDARD
        .decode(&keys.private.signing_private_key)
        .expect("signing DER");
    assert_eq!(
        signing_der.len(),
        ED25519_PKCS8_V1_PREFIX.len() + 32,
        "PKCS#8 v1 holds one 32-byte seed and no public-key attributes"
    );
    assert_eq!(
        &signing_der[..ED25519_PKCS8_V1_PREFIX.len()],
        ED25519_PKCS8_V1_PREFIX,
        "the signing key is PKCS#8 v1, as Node's export produces"
    );
    let signing = Ed25519KeyPair::from_pkcs8(&signing_der).expect("signing PKCS8");
    assert_eq!(
        URL_SAFE_NO_PAD
            .decode(&keys.public.signing_key)
            .expect("key"),
        signing.public_key().as_ref()
    );
    let sealing_der = STANDARD
        .decode(&keys.private.sealing_private_key)
        .expect("sealing DER");
    assert_eq!(
        &sealing_der[..16],
        &[
            0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x04, 0x22,
            0x04, 0x20
        ]
    );
    let sealing = agreement::PrivateKey::from_private_key(&agreement::X25519, &sealing_der[16..])
        .expect("sealing scalar");
    let public = sealing.compute_public_key().expect("sealing public");
    assert_eq!(
        URL_SAFE_NO_PAD
            .decode(&keys.public.sealing_key)
            .expect("key"),
        public.as_ref()
    );
    let signature =
        sign_with_device_key(&keys.private.signing_private_key, "transcript").expect("sign");
    UnparsedPublicKey::new(&ED25519, signing.public_key().as_ref())
        .verify(
            b"transcript",
            &URL_SAFE_NO_PAD.decode(signature).expect("signature"),
        )
        .expect("signature verifies");
}

#[test]
fn signing_rejects_invalid_and_wrong_algorithm_private_keys() {
    assert!(sign_with_device_key("not a key", "text").is_err());
    let keys = generate_device_keys().expect("generate");
    assert!(sign_with_device_key(&keys.private.sealing_private_key, "text").is_err());
}

#[test]
fn x25519_public_key_matches_node_pkcs8_vector() {
    let der = STANDARD
        .decode("MC4CAQAwBQYDK2VuBCIEIAICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgIC")
        .expect("PKCS8");
    let sealing = agreement::PrivateKey::from_private_key(&agreement::X25519, &der[16..])
        .expect("sealing scalar");
    let public = sealing.compute_public_key().expect("sealing public");
    assert_eq!(
        URL_SAFE_NO_PAD.encode(public.as_ref()),
        "zo060cy2M-x7cMF4FKXHbs0CloUFDTRHRboFhw5YfVk"
    );
}
