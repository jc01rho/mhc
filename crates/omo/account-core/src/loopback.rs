//! omo `packages/account-core/src/loopback.ts`: the browser sign-in. It opens the accounts page with a PKCE challenge
//! and a one-time `state`, takes the redirect on a loopback callback server, and exchanges the code (with this
//! device's public keys) for a grant that it stores with the private halves.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures::future::{BoxFuture, try_join};
use serde_json::json;
use sha2::{Digest, Sha256};
use url::Url;
use url::form_urlencoded::Serializer;

use crate::device_keys::{DeviceKeys, generate_device_keys};
use crate::login_session::{
    AbortSignal, ApiCall, ChooseDevice, First, LoginError, LoginSession, MACHINE_EXISTS,
    credentials_of, invalid_response, throw_if_aborted,
};
use crate::loopback_server::{CallbackServer, cancelled};
use crate::protocol::{ApiRefusal, Grant, Platform, SignInError, json_request, service_origin};

const CALLBACK_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// The device-limit recovery removes one device per round; a service that keeps naming another is bounded here.
const MAX_LIMIT_RECOVERIES: usize = 5;

/// The sign-in could not be opened in a browser: callers fall back to the device code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserUnavailable {
    pub message: String,
}

impl Default for BrowserUnavailable {
    fn default() -> Self {
        Self {
            message: "No browser is available; use device sign-in.".to_string(),
        }
    }
}

impl fmt::Display for BrowserUnavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BrowserUnavailable {}

/// Opens a URL in the person's browser; `false` (or an error) means no browser opened.
pub type OpenBrowser =
    Arc<dyn Fn(&str) -> BoxFuture<'static, Result<bool, LoginError>> + Send + Sync>;

#[derive(Clone)]
pub struct LoopbackOptions {
    pub accounts: String,
    pub name: String,
    pub platform: Platform,
    pub open: OpenBrowser,
    pub choose_device: ChooseDevice,
    /// This machine's hardware digest (#6503), sent only when the service advertises machine identity.
    pub machine_digest: Option<String>,
}

struct Authorization {
    code: String,
    code_verifier: String,
}

fn random_token() -> Result<String, LoginError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| {
        Box::new(SignInError::new(
            "Unable to start the sign-in callback.",
            false,
        )) as LoginError
    })?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn browser_unavailable() -> LoginError {
    Box::new(BrowserUnavailable::default())
}

async fn authorize(
    accounts: &str,
    open: &OpenBrowser,
    signal: Option<AbortSignal>,
) -> Result<Authorization, LoginError> {
    let verifier = random_token()?;
    let state = random_token()?;
    let (answer, received) = First::<Result<String, LoginError>>::new();
    let server = CallbackServer::start(state.clone(), Arc::clone(&answer), CALLBACK_TIMEOUT)?;
    let mut url = Url::parse(&service_origin(accounts)?).map_err(|_| invalid_response())?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let query = Serializer::new(String::new())
        .append_pair("redirect_uri", &format!("{}/callback", server.origin()))
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", &state)
        .finish();
    url.set_query(Some(&query));
    let registration = signal.as_ref().map(|signal| {
        let abandoned = Arc::clone(&answer);
        signal.on_abort(move || abandoned.settle(Err(cancelled())))
    });
    let _registration = registration;
    if let Some(signal) = &signal {
        signal.throw_if_aborted()?;
    }
    let waiting = async { received.await.unwrap_or_else(|_| Err(cancelled())) };
    let opening = async {
        let opened = open(url.as_str()).await;
        if matches!(opened, Ok(true)) || server.accepted() {
            Ok(())
        } else {
            Err(browser_unavailable())
        }
    };
    let (code, ()) = try_join(waiting, opening).await?;
    Ok(Authorization {
        code,
        code_verifier: verifier,
    })
}

pub async fn login_loopback<S: LoginSession>(
    session: &S,
    options: &LoopbackOptions,
) -> Result<(), LoginError> {
    session.ready().await?;
    let keys = generate_device_keys()?;
    // The service may keep answering a recoverable refusal that names a removable device; a bound keeps a
    // misbehaving service from driving an endless browser/replace loop.
    let mut recoveries = 0usize;
    loop {
        let authorization = authorize(&options.accounts, &options.open, session.signal()).await?;
        throw_if_aborted(session.signal().as_ref())?;
        let error = match exchange_authorization(session, options, &keys, &authorization).await {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };
        // #6503: this machine already has its device. Terminal: never retried, never a reason to remove or inherit
        // that device. A refusal that names no device limit is not ours to recover from either.
        let Some(refusal) = error.downcast_ref::<ApiRefusal>() else {
            return Err(error);
        };
        if refusal.code.as_str() == MACHINE_EXISTS || refusal.detail.is_none() {
            return Err(error);
        }
        // The bound is checked before the removal, not after it: checking it afterwards removed one device past the
        // limit and then ended the sign-in, so the user lost a device the sign-in never went on to use.
        if recoveries >= MAX_LIMIT_RECOVERIES {
            return Err(Box::new(SignInError::new(
                "Sign-in gave up after removing several devices.",
                false,
            )));
        }
        if session
            .remove_for_limit(refusal, &options.choose_device)
            .await?
        {
            recoveries += 1;
            continue;
        }
        return Err(Box::new(SignInError::new(
            "Sign-in cancelled. No device was removed.",
            false,
        )));
    }
}

async fn exchange_authorization<S: LoginSession>(
    session: &S,
    options: &LoopbackOptions,
    keys: &DeviceKeys,
    authorization: &Authorization,
) -> Result<(), LoginError> {
    let mut body = json!({
        "code": authorization.code,
        "codeVerifier": authorization.code_verifier,
        "kind": "cli",
        "deviceName": options.name,
        "platform": options.platform.as_str(),
        "signingKey": keys.public.signing_key,
        "sealingKey": keys.public.sealing_key,
    });
    if let Some(digest) = &options.machine_digest {
        body["machineDigest"] = json!(digest);
    }
    let reply = session
        .exchange("/v1/session/exchange", &ApiCall::Post(json_request(&body)))
        .await?;
    let grant: Grant = serde_json::from_value(reply).map_err(|_| invalid_response())?;
    grant.validate().map_err(|_| invalid_response())?;
    session.save(&credentials_of(grant, keys)).await
}
