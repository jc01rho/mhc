use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::LockError;
use super::guard::{self, Reclaim};
use super::record;

#[derive(Clone)]
pub struct CredentialLockLease {
    inner: Arc<Mutex<LeaseState>>,
    idle: Arc<tokio::sync::Notify>,
}

impl PartialEq for CredentialLockLease {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl Eq for CredentialLockLease {}

struct LeaseState {
    path: PathBuf,
    owner_record: String,
    owner_tag: String,
    handed_to: Option<String>,
    active: bool,
    closing: bool,
    reentries: usize,
    on_idle: Option<Box<dyn FnOnce() + Send>>,
}

pub(super) struct Reentry {
    lease: CredentialLockLease,
}

impl Drop for Reentry {
    fn drop(&mut self) {
        let callback = match self.lease.inner.lock() {
            Ok(mut state) => {
                state.reentries -= 1;
                if state.reentries == 0 {
                    let callback = state.on_idle.take();
                    if callback.is_some() {
                        state.closing = true;
                    }
                    callback
                } else {
                    None
                }
            }
            Err(_) => {
                eprintln!("credential lock reentry registry is poisoned");
                return;
            }
        };
        self.lease.idle.notify_one();
        if let Some(callback) = callback {
            callback();
        }
    }
}

impl CredentialLockLease {
    pub(super) fn new(path: PathBuf, owner_record: String, owner_tag: String) -> Self {
        Self {
            inner: Arc::new(Mutex::new(LeaseState {
                path,
                owner_record,
                owner_tag,
                handed_to: None,
                active: true,
                closing: false,
                reentries: 0,
                on_idle: None,
            })),
            idle: Arc::new(tokio::sync::Notify::new()),
        }
    }

    pub fn hand_over(&self, pid: u32) -> Result<(), LockError> {
        let mut state = self.inner.lock().map_err(|_| LockError::RegistryPoisoned)?;
        if !state.active || state.closing {
            return Err(LockError::LeaseLost);
        }
        if state.handed_to.is_some() {
            return Err(LockError::InvalidHandover(
                "the credential lock is already handed over".to_owned(),
            ));
        }
        if pid == 0 || pid == std::process::id() {
            return Err(LockError::InvalidHandover(format!(
                "cannot hand the credential lock to pid {pid}"
            )));
        }
        remove_leftover_temps(&state.path)?;
        let handed = record::make_record(&state.owner_tag, pid)?;
        swap_record(&state.path, &state.owner_record, &handed)?;
        state.handed_to = Some(handed);
        Ok(())
    }

    pub(super) fn is_active(&self) -> Result<bool, LockError> {
        let state = self.inner.lock().map_err(|_| LockError::RegistryPoisoned)?;
        Ok(state.active && !state.closing)
    }

    pub(super) fn reenter(&self) -> Result<Option<Reentry>, LockError> {
        let mut state = self.inner.lock().map_err(|_| LockError::RegistryPoisoned)?;
        if !state.active || state.closing {
            return Ok(None);
        }
        state.reentries = state
            .reentries
            .checked_add(1)
            .ok_or_else(|| io::Error::other("credential lock reentry count overflow"))?;
        Ok(Some(Reentry {
            lease: self.clone(),
        }))
    }

    pub(super) async fn wait_until_idle(&self) -> Result<(), LockError> {
        loop {
            let notified = self.idle.notified();
            {
                let mut state = self.inner.lock().map_err(|_| LockError::RegistryPoisoned)?;
                if state.reentries == 0 {
                    state.closing = true;
                    return Ok(());
                }
            }
            notified.await;
        }
    }

    pub(super) fn release_when_idle(
        &self,
        callback: Box<dyn FnOnce() + Send>,
    ) -> Result<(), LockError> {
        let mut state = self.inner.lock().map_err(|_| LockError::RegistryPoisoned)?;
        if state.reentries == 0 {
            state.closing = true;
            drop(state);
            callback();
        } else {
            state.on_idle = Some(callback);
        }
        Ok(())
    }

    pub fn restore(&self) -> Result<(), LockError> {
        let mut state = self.inner.lock().map_err(|_| LockError::RegistryPoisoned)?;
        if !state.active || state.closing {
            return Err(LockError::LeaseLost);
        }
        let Some(handed) = state.handed_to.clone() else {
            return Err(LockError::InvalidHandover(
                "the credential lock is not handed over".to_owned(),
            ));
        };
        swap_record(&state.path, &handed, &state.owner_record)?;
        state.handed_to = None;
        Ok(())
    }

    pub(super) fn release(&self) -> Result<(), LockError> {
        let mut state = self.inner.lock().map_err(|_| LockError::RegistryPoisoned)?;
        if !state.active {
            return Err(LockError::LeaseLost);
        }
        state.active = false;
        record::mark_released(&state.owner_record)?;
        match guard::reclaim(&state.path, &state.owner_record)? {
            Reclaim::Removed | Reclaim::Absent => Ok(()),
            Reclaim::Changed => match (&state.handed_to, record::observe(&state.path)?) {
                (Some(handed), Some(current)) if current.content == *handed => Ok(()),
                _ => Err(LockError::LeaseLost),
            },
            Reclaim::Busy => Err(io::Error::other("credential lock release guard is busy").into()),
        }
    }
}

/// Replaces `expected` with `replacement` under the reclaim guard of `expected`, so no reaper
/// or other swap can act on the record between the compare and the rename.
fn swap_record(path: &Path, expected: &str, replacement: &str) -> Result<(), LockError> {
    let swapped = guard::with_guard(path, expected, || {
        if record::observe(path)?.is_none_or(|current| current.content != expected) {
            return Err(LockError::LeaseLost);
        }
        replace_record(path, replacement)
    })?;
    swapped.ok_or(LockError::LeaseLost)
}

fn replace_record(path: &Path, content: &str) -> Result<(), LockError> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("credential lock has no parent directory"))?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("credential lock has no filename"))?
        .to_string_lossy();
    let temporary = directory.join(format!(".{name}.{}.lease", record::random_id()?));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| -> Result<(), io::Error> {
        let mut file = options.open(&temporary)?;
        file.write_all(content.as_bytes())?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if let Err(error) = result {
        if let Err(cleanup) = fs::remove_file(&temporary)
            && cleanup.kind() != io::ErrorKind::NotFound
        {
            return Err(
                io::Error::other(format!("{error}; lease cleanup failed: {cleanup}")).into(),
            );
        }
        return Err(error.into());
    }
    Ok(())
}

fn remove_leftover_temps(path: &Path) -> Result<(), LockError> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("credential lock has no parent directory"))?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("credential lock has no filename"))?
        .to_string_lossy();
    let prefix = format!(".{name}.");
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        let Some(id) = file_name
            .strip_prefix(&prefix)
            .and_then(|value| value.strip_suffix(".lease"))
        else {
            continue;
        };
        if uuid::Uuid::parse_str(id).is_ok() && id.len() == 36 {
            match fs::remove_file(entry.path()) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(())
}
