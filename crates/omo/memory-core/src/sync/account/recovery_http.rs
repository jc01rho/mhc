//! Source: packages/memory-core/src/sync/{account/http.ts,recovery/ports.ts}.

use std::{rc::Rc, sync::Arc};

use serde_json::Value;

use super::http::{AccountHttp, create_account_http};
use crate::sync::{
    engine::{
        adapters::http_transport::{
            HttpClient, HttpRequest, HttpResponse, HttpTransportOptions, StreamResponse,
        },
        error::EngineError,
        ports::PortFuture as EngineFuture,
    },
    recovery::{
        RecoveryError,
        ports::{AppendResult, KeyringAppendRequest, PortFuture, RecoveryTransport},
    },
};

pub type SharedAccountTokenSource = Arc<dyn Fn() -> EngineFuture<'static, String> + Send + Sync>;

/// Shared inputs are thread-safe; each returned request future remains local to its caller.
pub struct RecoveryHttpOptions {
    pub base_url: String,
    pub token: SharedAccountTokenSource,
    pub client: Arc<dyn HttpClient + Send + Sync>,
}

pub struct AccountRecoveryHttp {
    options: RecoveryHttpOptions,
}

pub fn create_account_recovery_http(options: RecoveryHttpOptions) -> AccountRecoveryHttp {
    AccountRecoveryHttp { options }
}

struct SharedHttpClient(Arc<dyn HttpClient + Send + Sync>);

impl HttpClient for SharedHttpClient {
    fn send(&self, request: HttpRequest) -> EngineFuture<'_, HttpResponse> {
        self.0.send(request)
    }

    fn open_stream(&self, request: HttpRequest) -> EngineFuture<'_, StreamResponse> {
        self.0.open_stream(request)
    }
}

impl AccountRecoveryHttp {
    fn account_http(&self) -> AccountHttp {
        let token = Arc::clone(&self.options.token);
        create_account_http(HttpTransportOptions {
            base_url: self.options.base_url.clone(),
            token: Rc::new(move || token()),
            client: Rc::new(SharedHttpClient(Arc::clone(&self.options.client))),
        })
    }
}

fn recovery_error(error: EngineError) -> RecoveryError {
    RecoveryError::Port(Box::new(error))
}

impl RecoveryTransport for AccountRecoveryHttp {
    fn list_keys(&self) -> PortFuture<'_, Value> {
        let http = self.account_http();
        Box::pin(async move {
            http.list_keys()
                .await
                .map(|rows| rows.map_or(Value::Null, Value::Array))
                .map_err(recovery_error)
        })
    }

    fn list_entries(&self) -> PortFuture<'_, Value> {
        let http = self.account_http();
        Box::pin(async move {
            http.list_entries()
                .await
                .map(|rows| rows.map_or(Value::Null, Value::Array))
                .map_err(recovery_error)
        })
    }

    fn list_recovery_wraps(&self) -> PortFuture<'_, Value> {
        let http = self.account_http();
        Box::pin(async move {
            http.list_recovery_wraps()
                .await
                .map(|rows| rows.map_or(Value::Null, Value::Array))
                .map_err(recovery_error)
        })
    }

    fn append_keys(&self, request: KeyringAppendRequest) -> PortFuture<'_, AppendResult> {
        let http = self.account_http();
        Box::pin(async move { http.append_keys(request).await.map_err(recovery_error) })
    }

    fn recovery_join(&self, request: KeyringAppendRequest) -> PortFuture<'_, AppendResult> {
        let http = self.account_http();
        Box::pin(async move { http.recovery_join(request).await.map_err(recovery_error) })
    }
}

#[cfg(test)]
#[path = "recovery_http_tests.rs"]
mod tests;
