//! The builtin agent tools - `read`, `bash`, `powershell`, `edit`, `write`, `grep`, `find`, `ls` -
//! with their output truncation, diffing, filesystem policy and managed helper-binary resolution.

pub mod ansi;
pub mod bash;
pub mod bash_executor;
pub mod bash_sandbox;
pub mod bounded_realpath;
pub mod credential_proxy_holds;
pub mod definition;
pub mod edit;
pub mod edit_diff;
pub mod env_scrub;
pub mod file_mutation_queue;
pub mod filesystem_policy;
pub mod find;
pub mod grep;
pub mod index;
pub mod json_usize;
pub mod kernel_process_identity;
pub mod kill_guard;
pub mod ls;
pub mod managed_tools;
pub mod model_only_text;
pub mod output_accumulator;
pub mod path_utils;
pub mod powershell;
pub mod read;
pub mod read_classifiers;
pub mod secret_output_redactor;
pub mod session_spawn_attestation;
pub mod shell;
pub mod syntax_check;
pub mod tail_window;
pub mod tool_definition_wrapper;
pub mod truncate;
pub mod unified_diff;
pub mod windows_nul_redirect;
pub mod write;
pub use definition::{
    KernelPrelude, ToolContext, ToolDefinition, ToolError, ToolPermissionParser,
    ToolPermissionRequest,
};
pub use filesystem_policy::{
    FilesystemPolicy, FilesystemPolicyChecker, FilesystemPolicyDecision, FilesystemPolicyRequest,
    WalkEntryCheck, WalkPruneCheck,
};
