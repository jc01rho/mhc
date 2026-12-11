//! Read and set a folder's `model_profile` (its `.omo/omo.jsonc`) over RPC (#13188, #13193).
//!
//! Upstream counterpart: `components/model-profile/project-model-profile-rpc.ts`. Only that one key is ever
//! written, through omo-config-core's writer (atomic, comment-preserving, refuses symlinks and unparsable
//! files). A write needs the folder to be trusted, the same gate as the engine's `set_project_setting` and
//! `write_project_file`; both verbs reach the engine as `extension_request`, which the device service classes
//! `device_admin`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use omo_config_core::loader::paths::{process_env, resolve_home_dir};
use omo_config_core::loader::types::{DIAGNOSTIC_PARSE, LoadOmoConfigOptions};
use omo_config_core::writer::types::OmoConfigEdit;
use omo_config_core::writer::writer::update_omo_config;
use omo_config_core::{OmoConfigEnv, PathSegment, UpdateOmoConfigOptions, load_omo_config};
use serde_json::{Value, json};

use crate::builtin_profiles::builtin_model_profiles;

pub const PROJECT_MODEL_PROFILE_GET: &str = "omo.project.model_profile.get";
pub const PROJECT_MODEL_PROFILE_SET: &str = "omo.project.model_profile.set";

const MAX_PROFILE_LENGTH: usize = 200;

/// The session a folder's `model_profile` is read and written for: its cwd and whether the folder is trusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectModelProfileSession {
    pub cwd: PathBuf,
    pub is_project_trusted: bool,
}

/// A folder's project `model_profile` state, as the read verb answers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectModelProfileState {
    pub path: String,
    pub exists: bool,
    pub model_profile: Option<String>,
    pub parse_error: Option<String>,
}

/// The environment to read and write with: the caller's map when given, else the process environment.
fn env_or_process(env: Option<&OmoConfigEnv>) -> OmoConfigEnv {
    env.cloned().unwrap_or_else(process_env)
}

/// The bound session a request names: its `session_id` payload field selects the folder binding. An absent or
/// unknown id binds nothing, so the verbs answer `no_session` rather than another live session's folder.
pub fn session_for_request(
    sessions: &std::sync::Mutex<std::collections::BTreeMap<String, ProjectModelProfileSession>>,
    request: &Value,
) -> Option<ProjectModelProfileSession> {
    let id = request.get("session_id").and_then(Value::as_str)?;
    sessions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(id)
        .cloned()
}

fn refused(code: &str, message: impl Into<String>) -> Value {
    json!({ "kind": "refused", "code": code, "message": message.into() })
}

fn real_or_self(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// A home folder's `.omo` is the user layer, never a project layer.
fn is_home_folder(cwd: &Path, env: &OmoConfigEnv) -> bool {
    let folder = real_or_self(cwd);
    let home = resolve_home_dir(env);
    real_or_self(Path::new(&home)) == folder
}

fn project_config_path(cwd: &Path) -> PathBuf {
    let jsonc = cwd.join(".omo").join("omo.jsonc");
    if jsonc.exists() {
        return jsonc;
    }
    let json = cwd.join(".omo").join("omo.json");
    if json.exists() { json } else { jsonc }
}

fn load_senpi_view(cwd: &Path, env: Option<&OmoConfigEnv>) -> Value {
    let options = LoadOmoConfigOptions {
        cwd: Some(cwd.to_string_lossy().into_owned()),
        env: env.cloned(),
        ..Default::default()
    };
    let loaded = maho_omo_config_resolution::load_senpi_omo_config(options).config;
    loaded
}

fn read_state(
    cwd: &Path,
    env: Option<&OmoConfigEnv>,
) -> (ProjectModelProfileState, BTreeSet<String>) {
    let path = project_config_path(cwd);
    let loaded = load_omo_config(&LoadOmoConfigOptions {
        cwd: Some(cwd.to_string_lossy().into_owned()),
        env: env.cloned(),
        ..Default::default()
    });
    let path_text = path.to_string_lossy().into_owned();
    let layer = loaded
        .layers
        .iter()
        .find(|layer| layer.source.scope == "project" && layer.source.path == path_text);
    let parse_error = loaded
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.path == path_text && diagnostic.kind == DIAGNOSTIC_PARSE)
        .map(|diagnostic| diagnostic.message.clone());
    let value = layer
        .and_then(|layer| layer.config.get("model_profile"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    // Profile ids come from the native harness view, the one session startup resolves a model_profile against.
    let senpi = load_senpi_view(cwd, env);
    let mut ids: BTreeSet<String> = builtin_model_profiles()
        .keys()
        .map(|id| (*id).to_owned())
        .collect();
    if let Some(profiles) = senpi.get("model_profiles").and_then(Value::as_object) {
        ids.extend(profiles.keys().cloned());
    }
    (
        ProjectModelProfileState {
            path: path_text,
            exists: path.exists(),
            model_profile: value,
            parse_error,
        },
        ids,
    )
}

fn has_invisible(value: &str) -> bool {
    value.chars().any(|character| {
        matches!(character, '\u{0000}'..='\u{001f}' | '\u{007f}' | '\u{0085}' | '\u{00ad}' | '\u{061c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff0}'..='\u{ffff}' | '\u{2028}' | '\u{2029}')
    })
}

fn valid_profile(value: &str, ids: &BTreeSet<String>) -> bool {
    if value.is_empty() || value.chars().count() > MAX_PROFILE_LENGTH || value != value.trim() {
        return false;
    }
    if has_invisible(value) {
        return false;
    }
    if ids.contains(value) {
        return true;
    }
    match value.find('/') {
        Some(index) => index > 0 && index < value.len() - 1,
        None => false,
    }
}

fn state_reply(state: &ProjectModelProfileState) -> Value {
    json!({
        "kind": "ok",
        "path": state.path,
        "exists": state.exists,
        "modelProfile": state.model_profile,
        "parseError": state.parse_error,
    })
}

/// `omo.project.model_profile.get`: the folder's pinned profile, refused when no session is bound or the folder
/// is the home folder.
pub fn get_project_model_profile(
    session: Option<&ProjectModelProfileSession>,
    env: Option<&OmoConfigEnv>,
) -> Value {
    let Some(session) = session else {
        return refused("no_session", "No session is bound to answer for a folder.");
    };
    let env_owned = env_or_process(None);
    let env = env.unwrap_or(&env_owned);
    if is_home_folder(&session.cwd, env) {
        return refused(
            "home_folder",
            "The home folder has no project config; its .omo is the user layer.",
        );
    }
    let (state, _ids) = read_state(&session.cwd, Some(env));
    state_reply(&state)
}

/// `omo.project.model_profile.set`: pin (or, with `null`, unpin) the folder's `model_profile`. Only that key is
/// ever written; the writer's pre-write backup is deleted once the atomic rename lands, so no backup copies are
/// left in `.omo`.
pub fn set_project_model_profile(
    session: Option<&ProjectModelProfileSession>,
    data: &Value,
    env: Option<&OmoConfigEnv>,
) -> Value {
    let Some(session) = session else {
        return refused("no_session", "No session is bound to answer for a folder.");
    };
    let value = data.get("modelProfile");
    if !matches!(value, Some(Value::Null) | Some(Value::String(_))) {
        return refused(
            "invalid_model_profile",
            "modelProfile must be a string or null.",
        );
    }
    let env_owned = env_or_process(None);
    let env = env.unwrap_or(&env_owned);
    if is_home_folder(&session.cwd, env) {
        return refused(
            "home_folder",
            "The home folder has no project config; its .omo is the user layer.",
        );
    }
    if !session.is_project_trusted {
        return refused(
            "project_not_trusted",
            "The folder is not trusted; its omo config is not changed.",
        );
    }
    let (current, ids) = read_state(&session.cwd, Some(env));
    if let Some(error) = &current.parse_error {
        return refused(
            "project_config_parse_error",
            format!("{} does not parse: {error}", current.path),
        );
    }
    let pin: Option<String> = match value {
        Some(Value::String(text)) => Some(text.clone()),
        _ => None,
    };
    if let Some(pin) = &pin
        && !valid_profile(pin, &ids)
    {
        return refused(
            "invalid_model_profile",
            format!("{pin:?} is not a profile id or a provider/model pin."),
        );
    }
    let edit = match &pin {
        Some(text) => OmoConfigEdit::set(vec![PathSegment::key("model_profile")], json!(text)),
        None => OmoConfigEdit::remove(vec![PathSegment::key("model_profile")]),
    };
    let written = update_omo_config(&UpdateOmoConfigOptions {
        scope: "project",
        project_dir: Some(session.cwd.to_string_lossy().into_owned()),
        edits: vec![edit],
        env: Some(env.clone()),
        ..Default::default()
    });
    match written {
        Ok(written) => {
            // The write is an atomic rename, so the writer's pre-write copy has served its purpose.
            if let Some(backup) = &written.backup_path {
                let _ = std::fs::remove_file(backup);
            }
            let (state, _ids) = read_state(&session.cwd, Some(env));
            state_reply(&state)
        }
        Err(error) => {
            if error.operation == "parse" {
                refused("project_config_parse_error", error.to_string())
            } else {
                refused("project_config_write_failed", error.to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(content: Option<&str>) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let cwd = std::fs::canonicalize(dir.path()).expect("canonical");
        if let Some(content) = content {
            std::fs::create_dir_all(cwd.join(".omo")).expect("mkdir");
            std::fs::write(cwd.join(".omo").join("omo.jsonc"), content).expect("write");
        }
        (dir, cwd)
    }

    fn config_text(cwd: &Path) -> String {
        std::fs::read_to_string(cwd.join(".omo").join("omo.jsonc")).expect("read config")
    }

    const COMMENTED: &str =
        "// project omo config\n{\n  // keep me\n  \"side_panel\": { \"enabled\": true }\n}\n";

    #[test]
    fn a_pin_on_a_trusted_folder_writes_only_model_profile_and_reads_back() {
        let (_dir, cwd) = folder(Some(COMMENTED));
        let session = ProjectModelProfileSession {
            cwd: cwd.clone(),
            is_project_trusted: true,
        };
        let reply = set_project_model_profile(
            Some(&session),
            &json!({ "modelProfile": "anthropic/claude-opus-5-5" }),
            None,
        );
        assert_eq!(reply["kind"], "ok");
        assert_eq!(reply["exists"], true);
        assert_eq!(reply["modelProfile"], "anthropic/claude-opus-5-5");
        assert_eq!(reply["parseError"], Value::Null);
        let text = config_text(&cwd);
        assert!(text.contains("// keep me"));
        assert!(text.contains("\"side_panel\""));
        let read = get_project_model_profile(Some(&session), None);
        assert_eq!(read["modelProfile"], "anthropic/claude-opus-5-5");
    }

    #[test]
    fn a_builtin_profile_creates_the_file_and_null_removes_the_key() {
        let (_dir, cwd) = folder(None);
        let session = ProjectModelProfileSession {
            cwd: cwd.clone(),
            is_project_trusted: true,
        };
        let reply = set_project_model_profile(
            Some(&session),
            &json!({ "modelProfile": "daily-heavy" }),
            None,
        );
        assert_eq!(reply["kind"], "ok");
        assert_eq!(reply["modelProfile"], "daily-heavy");
        assert!(config_text(&cwd).contains("\"model_profile\": \"daily-heavy\""));

        let removed =
            set_project_model_profile(Some(&session), &json!({ "modelProfile": null }), None);
        assert_eq!(removed["kind"], "ok");
        assert_eq!(removed["modelProfile"], Value::Null);
        assert!(!config_text(&cwd).contains("model_profile"));
    }

    #[test]
    fn untrusted_and_parse_error_folders_are_refused_untouched() {
        let (_dir, cwd) = folder(Some(COMMENTED));
        let untrusted = ProjectModelProfileSession {
            cwd: cwd.clone(),
            is_project_trusted: false,
        };
        let reply = set_project_model_profile(
            Some(&untrusted),
            &json!({ "modelProfile": "daily-heavy" }),
            None,
        );
        assert_eq!(reply["kind"], "refused");
        assert_eq!(reply["code"], "project_not_trusted");
        assert_eq!(config_text(&cwd), COMMENTED);

        let broken = "{ \"side_panel\": ";
        let (_dir2, cwd2) = folder(Some(broken));
        let trusted = ProjectModelProfileSession {
            cwd: cwd2.clone(),
            is_project_trusted: true,
        };
        let reply = set_project_model_profile(
            Some(&trusted),
            &json!({ "modelProfile": "daily-heavy" }),
            None,
        );
        assert_eq!(reply["code"], "project_config_parse_error");
        assert_eq!(config_text(&cwd2), broken);
    }

    #[test]
    fn invalid_values_and_no_session_are_refused_before_any_write() {
        let (_dir, cwd) = folder(Some(COMMENTED));
        let session = ProjectModelProfileSession {
            cwd: cwd.clone(),
            is_project_trusted: true,
        };
        for value in [
            json!("not-a-profile"),
            json!("provider/"),
            json!("/model"),
            json!(" daily-heavy"),
            json!("a/b\nc"),
            json!("a/b\u{2028}c"),
            json!("a/\u{202e}b"),
            json!("a/\u{200b}b"),
            json!(42),
            json!("x".repeat(201)),
        ] {
            let reply =
                set_project_model_profile(Some(&session), &json!({ "modelProfile": value }), None);
            assert_eq!(reply["kind"], "refused", "{value}");
            assert_eq!(reply["code"], "invalid_model_profile", "{value}");
        }
        assert_eq!(config_text(&cwd), COMMENTED);
        assert_eq!(get_project_model_profile(None, None)["code"], "no_session");
        assert_eq!(
            set_project_model_profile(None, &json!({ "modelProfile": "daily-heavy" }), None)["code"],
            "no_session"
        );
    }

    #[test]
    fn repeated_sets_leave_no_backup_copies() {
        let (_dir, cwd) = folder(Some(COMMENTED));
        let session = ProjectModelProfileSession {
            cwd: cwd.clone(),
            is_project_trusted: true,
        };
        for value in [
            json!("daily-heavy"),
            json!("a/b"),
            json!(null),
            json!("daily-normal"),
            json!("c/d"),
        ] {
            let reply =
                set_project_model_profile(Some(&session), &json!({ "modelProfile": value }), None);
            assert_eq!(reply["kind"], "ok", "{value}");
        }
        let mut names: Vec<String> = std::fs::read_dir(cwd.join(".omo"))
            .expect("read .omo")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        assert_eq!(names, vec!["omo.jsonc".to_owned()]);
    }

    #[test]
    fn the_home_folder_is_refused_and_its_user_layer_untouched() {
        let (_dir, home) = folder(Some(COMMENTED));
        let mut env: OmoConfigEnv = process_env();
        env.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
        let session = ProjectModelProfileSession {
            cwd: home.clone(),
            is_project_trusted: true,
        };
        let set = set_project_model_profile(
            Some(&session),
            &json!({ "modelProfile": "a/b" }),
            Some(&env),
        );
        assert_eq!(set["code"], "home_folder");
        assert_eq!(
            get_project_model_profile(Some(&session), Some(&env))["code"],
            "home_folder"
        );
        assert_eq!(config_text(&home), COMMENTED);
    }

    #[test]
    fn a_custom_profile_defined_only_for_the_native_harness_is_accepted() {
        let (_dir, cwd) = folder(Some(
            "{ \"[native]\": { \"model_profiles\": { \"custom\": { \"models\": [\"a/b\"] } } } }\n",
        ));
        let session = ProjectModelProfileSession {
            cwd: cwd.clone(),
            is_project_trusted: true,
        };
        let reply =
            set_project_model_profile(Some(&session), &json!({ "modelProfile": "custom" }), None);
        assert_eq!(reply["kind"], "ok", "{reply}");
        assert_eq!(reply["modelProfile"], "custom");
    }
}

#[cfg(test)]
mod session_binding_tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    #[test]
    fn two_simultaneous_sessions_never_cross_write_and_shutdown_unbinds() {
        let (_dir_a, cwd_a) = folder_like("a");
        let (_dir_b, cwd_b) = folder_like("b");
        let sessions: Mutex<BTreeMap<String, ProjectModelProfileSession>> = Mutex::new(
            [
                (
                    "session-a".to_owned(),
                    ProjectModelProfileSession {
                        cwd: cwd_a.clone(),
                        is_project_trusted: true,
                    },
                ),
                (
                    "session-b".to_owned(),
                    ProjectModelProfileSession {
                        cwd: cwd_b.clone(),
                        is_project_trusted: false,
                    },
                ),
            ]
            .into_iter()
            .collect(),
        );

        // B (untrusted) started after A: its set refuses on B's own folder, never writes A's.
        let b_session =
            session_for_request(&sessions, &json!({ "session_id": "session-b" })).expect("b bound");
        let reply = set_project_model_profile(
            Some(&b_session),
            &json!({ "modelProfile": "daily-heavy" }),
            None,
        );
        assert_eq!(reply["kind"], "refused");
        assert_eq!(reply["code"], "project_not_trusted");
        assert!(
            !cwd_a.join(".omo").join("omo.jsonc").exists(),
            "A's folder untouched"
        );

        // A (trusted) writes its own folder only.
        let a_session =
            session_for_request(&sessions, &json!({ "session_id": "session-a" })).expect("a bound");
        let reply = set_project_model_profile(
            Some(&a_session),
            &json!({ "modelProfile": "daily-heavy" }),
            None,
        );
        assert_eq!(reply["kind"], "ok", "{reply}");
        assert!(cwd_a.join(".omo").join("omo.jsonc").exists());
        assert!(
            !cwd_b.join(".omo").join("omo.jsonc").exists(),
            "B's folder untouched"
        );

        // After A ends, its id binds nothing: a stale request answers no_session, never B's folder.
        sessions.lock().expect("sessions").remove("session-a");
        let gone = session_for_request(&sessions, &json!({ "session_id": "session-a" }));
        assert!(gone.is_none());
        let reply = set_project_model_profile(
            gone.as_ref(),
            &json!({ "modelProfile": "daily-normal" }),
            None,
        );
        assert_eq!(reply["code"], "no_session");
        assert!(session_for_request(&sessions, &json!({})).is_none());
    }

    fn folder_like(name: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join(name);
        std::fs::create_dir_all(&root).expect("mkdir");
        let cwd = std::fs::canonicalize(&root).expect("canonical");
        (dir, cwd)
    }
}
