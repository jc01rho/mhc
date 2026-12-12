//! Server-to-client request answers (upstream `server-requests.ts`, #16501): the settings omo
//! holds as an LSP client, pushed once with `workspace/didChangeConfiguration` and read back by
//! `workspace/configuration`, so both answers always agree.

use crate::lsp::json_rpc_connection::JsonRpcConnection;
use serde_json::{Map, Value, json};
use std::sync::Arc;

fn client_settings() -> Map<String, Value> {
    let mut settings = Map::new();
    settings.insert("json".into(), json!({ "validate": { "enable": true } }));
    settings
}

/// The one workspace folder omo opens a server on, sent at initialize and on `workspace/workspaceFolders`.
pub fn workspace_folders_for(root: &str) -> Value {
    json!([{ "uri": crate::lsp::workspace_document_state::file_uri(root), "name": "workspace" }])
}

/// Answers one `workspace/configuration` item. LSP 3.17: the slot is the value at the dotted
/// `section` path, the whole settings without a section, and `null` when the client has no value.
/// An empty object instead of `null` makes strict servers (Roslyn/Razor) exit on startup (#16501).
pub fn resolve_configuration_section(
    settings: &Map<String, Value>,
    section: Option<&str>,
) -> Value {
    let Some(section) = section.filter(|section| !section.is_empty()) else {
        return Value::Object(settings.clone());
    };
    let mut current = Value::Object(settings.clone());
    for key in section.split('.') {
        let Some(object) = current.as_object() else {
            return Value::Null;
        };
        match object.get(key) {
            Some(next) => current = next.clone(),
            None => return Value::Null,
        }
    }
    if current.is_null() {
        Value::Null
    } else {
        current
    }
}

fn configuration_items(params: &Value) -> Vec<Value> {
    params
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// Registers a spec-valid reply for every server-to-client request omo can receive. A request the
/// client advertised (or that has no client-side meaning) must never come back `MethodNotFound`.
pub fn register_server_request_handlers(connection: &JsonRpcConnection, root: &str) {
    let root = Arc::new(root.to_string());
    connection.on_request("workspace/configuration", |params| async move {
        let settings = client_settings();
        let items = configuration_items(&params)
            .iter()
            .map(|item| {
                resolve_configuration_section(
                    &settings,
                    item.get("section").and_then(Value::as_str),
                )
            })
            .collect();
        Ok(Value::Array(items))
    });
    let folders_root = Arc::clone(&root);
    connection.on_request("workspace/workspaceFolders", move |_params| {
        let root = Arc::clone(&folders_root);
        async move { Ok(workspace_folders_for(&root)) }
    });
    connection.on_request("client/registerCapability", |_| async { Ok(Value::Null) });
    connection.on_request("client/unregisterCapability", |_| async { Ok(Value::Null) });
    connection.on_request("window/workDoneProgress/create", |_| async {
        Ok(Value::Null)
    });
    connection.on_request("window/showMessageRequest", |_| async { Ok(Value::Null) });
}

/// The settings pushed with `workspace/didChangeConfiguration` at initialize.
pub fn client_settings_value() -> Value {
    Value::Object(client_settings())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration_slots_follow_the_dotted_section_with_null_for_absent() {
        let settings = client_settings();
        assert_eq!(
            resolve_configuration_section(&settings, Some("json")),
            json!({ "validate": { "enable": true } })
        );
        assert_eq!(
            resolve_configuration_section(&settings, Some("json.validate.enable")),
            json!(true)
        );
        assert_eq!(
            resolve_configuration_section(&settings, Some("json.format")),
            Value::Null
        );
        assert_eq!(
            resolve_configuration_section(
                &settings,
                Some("csharp|code_style.formatting.indentation_and_spacing.tab_width")
            ),
            Value::Null
        );
        assert_eq!(
            resolve_configuration_section(&settings, None),
            Value::Object(settings.clone())
        );
        assert_eq!(
            resolve_configuration_section(&settings, Some("")),
            Value::Object(settings)
        );
    }
}
