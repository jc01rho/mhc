use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

type Routes = HashMap<String, (u16, Value)>;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(error) => panic!("test fixture mutex poisoned: {error}"),
    }
}

#[derive(Clone)]
pub struct TokenExpectation {
    pub grant_type: String,
    pub code_or_refresh: String,
    pub challenge: Option<String>,
    pub redirect_uri: Option<String>,
    pub resource: String,
}

#[derive(Clone, Default)]
struct Shared {
    routes: Arc<Mutex<Routes>>,
    hits: Arc<Mutex<Vec<String>>>,
    token: Arc<Mutex<Option<TokenExpectation>>>,
}

pub struct TestServer {
    pub base: String,
    shared: Shared,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl TestServer {
    pub async fn start() -> Self {
        let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
            Ok(listener) => listener,
            Err(error) => panic!("bind test server: {error}"),
        };
        let address = match listener.local_addr() {
            Ok(address) => address,
            Err(error) => panic!("test server address: {error}"),
        };
        let base = format!("http://{address}");
        let shared = Shared::default();
        let router = Router::new().fallback(handle).with_state(shared.clone());
        let task = tokio::spawn(async move {
            if let Err(error) = axum::serve(listener, router).await {
                panic!("serve test requests: {error}");
            }
        });
        Self {
            base,
            shared,
            task: Some(task),
        }
    }

    pub fn route(&self, path: &str, status: u16, value: Value) {
        lock(&self.shared.routes).insert(path.into(), (status, value));
    }

    pub fn token(&self, expectation: TokenExpectation) {
        *lock(&self.shared.token) = Some(expectation);
    }

    pub fn hits(&self) -> Vec<String> {
        lock(&self.shared.hits).clone()
    }

    pub fn standard_metadata(&self) {
        self.route(
            "/.well-known/oauth-protected-resource/mcp",
            200,
            json!({
                "authorization_servers": [self.base],
                "resource": format!("{}/mcp", self.base),
                "scopes_supported": ["read"]
            }),
        );
        self.route(
            "/.well-known/oauth-authorization-server",
            200,
            json!({
                "issuer": self.base,
                "authorization_endpoint": format!("{}/authorize", self.base),
                "token_endpoint": format!("{}/token", self.base),
                "code_challenge_methods_supported": ["S256"],
                "scopes_supported": ["offline_access"],
                "authorization_response_iss_parameter_supported": true
            }),
        );
    }

    pub async fn close(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            match task.await {
                Ok(()) => (),
                Err(error) if error.is_cancelled() => (),
                Err(error) => panic!("test server task failed: {error}"),
            }
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

async fn handle(State(state): State<Shared>, uri: Uri, body: String) -> Response {
    let path = uri.path().to_owned();
    lock(&state.hits).push(path.clone());
    if path == "/register" {
        let registration = serde_json::from_str::<Value>(&body).unwrap_or(Value::Null);
        let native = registration.get("application_type").and_then(Value::as_str) == Some("native");
        let callback = registration
            .get("redirect_uris")
            .and_then(Value::as_array)
            .and_then(|values| values.first())
            .and_then(Value::as_str)
            .is_some_and(|value| value.starts_with("http://127.0.0.1:"));
        if !native || !callback {
            return StatusCode::BAD_REQUEST.into_response();
        }
    }
    if path == "/token" {
        let expected = lock(&state.token).clone();
        let params: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
            .into_owned()
            .collect();
        let valid = expected.as_ref().is_some_and(|expected| {
            let code_field = if expected.grant_type == "refresh_token" {
                "refresh_token"
            } else {
                "code"
            };
            params.get("grant_type") == Some(&expected.grant_type)
                && params.get(code_field) == Some(&expected.code_or_refresh)
                && params.get("resource") == Some(&expected.resource)
                && params
                    .get("client_id")
                    .is_some_and(|value| value == "test-client")
                && expected
                    .redirect_uri
                    .as_ref()
                    .is_none_or(|redirect| params.get("redirect_uri") == Some(redirect))
                && expected.challenge.as_ref().is_none_or(|challenge| {
                    params.get("code_verifier").is_some_and(|verifier| {
                        URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())) == *challenge
                    })
                })
        });
        if valid {
            return Json(json!({
                "access_token": "access-new",
                "refresh_token": "refresh-new",
                "token_type": "Bearer",
                "expires_in": 3600
            }))
            .into_response();
        }
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"invalid_grant"})),
        )
            .into_response();
    }
    let response = lock(&state.routes).get(&path).cloned();
    match response {
        Some((status, value)) => match StatusCode::from_u16(status) {
            Ok(status) => (status, Json(value)).into_response(),
            Err(error) => panic!("invalid test status: {error}"),
        },
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
