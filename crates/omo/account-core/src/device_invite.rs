//! omo `packages/account-core/src/device-invite.ts`: the device invite's wire rules
//! (#14368) — the transcripts a device signs, the hashes they name, the jti, and the access
//! token claims. Each transcript is fixed lines of printable ASCII joined by one `\n`, with no
//! trailing newline.
use std::sync::LazyLock;

use aws_lc_rs::signature::Ed25519KeyPair;
use base64::Engine;
use base64::alphabet::URL_SAFE;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, URL_SAFE_NO_PAD};
use regex::Regex;
use sha2::{Digest, Sha256};

use crate::protocol::{Platform, SignInError};

const MINT_DOMAIN: &str = "omo-device-invite-mint/v1";
const REDEEM_DOMAIN: &str = "omo-device-invite-redeem/v1";
/// The enrollment grant's spend (the service's contract `enrollment-grant-spend.ts`).
const GRANT_SPEND_DOMAIN: &str = "omo-enrollment-grant-spend/v1";

/// `dit1.<account segment>.<32 random bytes, base64url>`: the only shape an invite is ever
/// passed on in.
pub fn device_invite_pattern() -> &'static Regex {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^dit1\.[A-Za-z0-9_-]{1,172}\.[A-Za-z0-9_-]{43}$").expect("static regex")
    });
    &RE
}

/// The session issuer a transcript names: an https URL, or `http://127.0.0.1:<port>` for a
/// local test service.
pub fn invite_issuer_pattern() -> &'static Regex {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^https://[A-Za-z0-9.-]+(:[0-9]{1,5})?(/[\x21-\x7e]*)?$|^http://127\.0\.0\.1:[0-9]{1,5}(/[\x21-\x7e]*)?$",
        )
        .expect("static regex")
    });
    &RE
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteMintBody {
    pub signing_key: String,
    pub platform: Platform,
    pub name: String,
}

/// What a grant spend signs beyond the mint's body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantSpendBody {
    pub mint: InviteMintBody,
    pub grant: String,
    pub session: String,
    pub provider: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteClaims {
    pub acc: String,
    pub dev: String,
    pub iat: i64,
    pub jti: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedeemClaims {
    pub invite: String,
    pub iat: i64,
    pub jti: String,
    pub machine_digest: Option<String>,
    pub signing_key: String,
    pub sealing_key: String,
}

pub fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// TS throws `RangeError` for a non-printable line; this answers it as `Err`.
fn transcript(domain: &str, issuer: &str, fields: &[String]) -> Result<String, String> {
    let lines: Vec<&str> = [domain, issuer]
        .into_iter()
        .chain(fields.iter().map(String::as_str))
        .collect();
    if lines
        .iter()
        .any(|line| !line.bytes().all(|b| (0x20..=0x7e).contains(&b)))
    {
        return Err("a transcript line holds printable ASCII only".to_string());
    }
    Ok(lines.join("\n"))
}

/// The seven lines the inviting device signs with its registered key.
pub fn invite_mint_transcript(
    issuer: &str,
    claims: &InviteClaims,
    body: &InviteMintBody,
) -> Result<String, String> {
    transcript(
        MINT_DOMAIN,
        issuer,
        &[
            claims.acc.clone(),
            claims.dev.clone(),
            claims.iat.to_string(),
            claims.jti.clone(),
            sha256_hex(&format!(
                "{}\n{}\n{}",
                body.signing_key,
                body.platform.as_str(),
                body.name
            )),
        ],
    )
}

/// The seven lines the spending device signs; no provider is an empty line in the digest.
pub fn grant_spend_transcript(
    issuer: &str,
    claims: &InviteClaims,
    body: &GrantSpendBody,
) -> Result<String, String> {
    let digest = [
        body.mint.signing_key.as_str(),
        body.mint.platform.as_str(),
        body.mint.name.as_str(),
        body.grant.as_str(),
        body.session.as_str(),
        body.provider.as_deref().unwrap_or(""),
    ]
    .join("\n");
    transcript(
        GRANT_SPEND_DOMAIN,
        issuer,
        &[
            claims.acc.clone(),
            claims.dev.clone(),
            claims.iat.to_string(),
            claims.jti.clone(),
            sha256_hex(&digest),
        ],
    )
}

/// The eight lines the new machine signs with the key the invite names; no digest is an
/// empty line.
pub fn invite_redeem_transcript(issuer: &str, claims: &RedeemClaims) -> Result<String, String> {
    transcript(
        REDEEM_DOMAIN,
        issuer,
        &[
            sha256_hex(&claims.invite),
            claims.iat.to_string(),
            claims.jti.clone(),
            claims.machine_digest.clone().unwrap_or_default(),
            claims.signing_key.clone(),
            claims.sealing_key.clone(),
        ],
    )
}

/// 24 random bytes as unpadded base64url: 32 URL-safe characters.
pub fn new_jti() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Sign UTF-8 text with an Ed25519 PKCS#8 key held as standard base64, answering unpadded
/// base64url.
///
/// The decoder mirrors `Buffer.from(key, "base64")`: it accepts the url-safe alphabet, skips any
/// byte outside it, stops at the first `=`, and drops one trailing character when the surviving
/// length leaves a single-byte remainder. A key that does not name this curve is refused.
pub fn sign_with_device_key(private_key_pkcs8: &str, text: &str) -> Result<String, SignInError> {
    let refusal = || SignInError::new("invalid device signing key", false);
    let mut encoded: String = private_key_pkcs8
        .bytes()
        .take_while(|&byte| byte != b'=')
        .filter_map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/' => Some(char::from(byte)),
            b'-' => Some('+'),
            b'_' => Some('/'),
            _ => None,
        })
        .collect();
    if encoded.len() % 4 == 1 {
        encoded.pop();
    }
    let decoder = GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    let der = decoder.decode(encoded).map_err(|_| refusal())?;
    let key = Ed25519KeyPair::from_pkcs8(&der).map_err(|_| refusal())?;
    Ok(URL_SAFE_NO_PAD.encode(key.sign(text.as_bytes()).as_ref()))
}

pub fn epoch_seconds(now_ms: i64) -> i64 {
    now_ms.div_euclid(1000)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccessTokenClaims {
    pub iss: Option<String>,
    pub acc: Option<String>,
    pub dev: Option<String>,
}

/// The access token's issuer, account and device, read from its payload; `None` for a claim
/// it does not carry. The payload decodes padded or unpadded, like Node's `base64url`.
pub fn access_token_claims(token: &str) -> AccessTokenClaims {
    let Some(payload) = token.split('.').nth(1) else {
        return AccessTokenClaims::default();
    };
    let lenient = GeneralPurpose::new(
        &URL_SAFE,
        GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    let Some(claims) = lenient
        .decode(payload)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .filter(serde_json::Value::is_object)
    else {
        return AccessTokenClaims::default();
    };
    let text = |key: &str| {
        claims
            .get(key)
            .and_then(serde_json::Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    AccessTokenClaims {
        iss: text("iss"),
        acc: text("acc"),
        dev: text("dev"),
    }
}
