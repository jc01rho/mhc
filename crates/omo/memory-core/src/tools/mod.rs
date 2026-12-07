//! Tools for interacting with git-backed memory files.
//! Source: packages/memory-core/src/tools/index.ts.

pub mod agreements_write_guard;
pub mod claim_frontmatter;
pub mod leaked_arguments;
pub mod memfs;
pub mod memory;
pub mod memory_apply_patch;
pub mod observed_versions;
pub mod patch_parser;
pub mod soul;
pub mod tool_errors;

pub use agreements_write_guard::*;
pub use claim_frontmatter::*;
pub use leaked_arguments::*;
pub use memfs::*;
pub use memory::*;
pub use memory_apply_patch::*;
pub use observed_versions::*;
pub use patch_parser::*;
pub use soul::*;
pub use tool_errors::*;

#[cfg(test)]
#[path = "memory_apply_patch_test_support.rs"]
pub mod memory_apply_patch_test_support;

#[cfg(test)]
#[path = "patch_parser_tests.rs"]
mod patch_parser_tests;

#[cfg(test)]
#[path = "memory_tests.rs"]
mod memory_tests;

#[cfg(test)]
#[path = "memory_cas_tests.rs"]
mod memory_cas_tests;

#[cfg(test)]
#[path = "memory_cas_directory_tests.rs"]
mod memory_cas_directory_tests;

#[cfg(test)]
#[path = "memory_review_fix_tests.rs"]
mod memory_review_fix_tests;

#[cfg(test)]
#[path = "memory_review_followup_tests.rs"]
mod memory_review_followup_tests;

#[cfg(test)]
#[path = "leaked_arguments_tests.rs"]
mod leaked_arguments_tests;

#[cfg(test)]
#[path = "memory_validation_tests.rs"]
mod memory_validation_tests;

#[cfg(test)]
#[path = "memory_write_outcome_tests.rs"]
mod memory_write_outcome_tests;

#[cfg(test)]
#[path = "memory_apply_patch_tests.rs"]
mod memory_apply_patch_tests;

#[cfg(test)]
#[path = "memory_apply_patch_validation_tests.rs"]
mod memory_apply_patch_validation_tests;

#[cfg(test)]
#[path = "memory_apply_patch_provenance_tests.rs"]
mod memory_apply_patch_provenance_tests;

#[cfg(test)]
#[path = "soul_edit_tests.rs"]
mod soul_edit_tests;
