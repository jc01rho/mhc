use super::{error::OAuthError, storage::atomic_json};
use std::{collections::BTreeMap, fs, path::Path};

/// Index writes are read-modify-write without a lock, so a concurrent writer can drop an entry.
/// `list_all` recovers a missing entry from the token file's own key, keeping the index advisory.

pub type TokenIndex = BTreeMap<String, String>;

pub fn read_token_index(directory: &Path) -> Result<TokenIndex, OAuthError> {
    let bytes = match fs::read(directory.join("index.json")) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(TokenIndex::new()),
        Err(error) => return Err(error.into()),
    };
    Ok(serde_json::from_slice(&bytes)?)
}

pub fn save_token_index_entry(directory: &Path, hash: &str, key: &str) -> Result<(), OAuthError> {
    let mut index = read_token_index(directory)?;
    index.insert(hash.to_owned(), key.to_owned());
    atomic_json(&directory.join("index.json"), &index)
}

pub fn delete_token_index_entry(directory: &Path, hash: &str) -> Result<(), OAuthError> {
    let mut index = read_token_index(directory)?;
    if index.remove(hash).is_some() {
        atomic_json(&directory.join("index.json"), &index)?;
    }
    Ok(())
}
