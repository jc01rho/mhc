use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::UNIX_EPOCH;

use memory_core::locks::process_identity::{
    ProcessLiveness, get_pid_liveness, get_process_start_identity, start_identities_conflict,
};

use super::{CREDENTIAL_LOCK_STALE_AFTER_MS, LockError};

static INSTANCE: Mutex<Option<String>> = Mutex::new(None);
static HELD: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

pub(super) struct Observed {
    pub(super) content: String,
    modified_ms: i64,
}

pub(super) struct Holder {
    pub(super) pid: u32,
    pub(super) acquired_ms: i64,
    instance: Option<String>,
    process_start: Option<String>,
}

pub(super) fn random_id() -> Result<String, LockError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(uuid::Uuid::from_bytes(bytes).to_string())
}

fn instance_id() -> Result<String, LockError> {
    let mut instance = INSTANCE.lock().map_err(|_| LockError::RegistryPoisoned)?;
    if let Some(value) = instance.as_ref() {
        return Ok(value.clone());
    }
    let value = random_id()?;
    *instance = Some(value.clone());
    Ok(value)
}

fn start_identity(pid: u32) -> String {
    #[cfg(target_os = "macos")]
    {
        let mut command = std::process::Command::new("/bin/ps");
        command
            .args(["-o", "lstart=", "-p", &pid.to_string()])
            .env("TZ", "UTC")
            .env("LC_ALL", "C")
            .env("LANG", "C");
        if let Some((status, output)) =
            crate::bounded_command::run_bounded(&mut command, std::time::Duration::from_secs(2))
            && status.success()
            && let Ok(start) =
                chrono::NaiveDateTime::parse_from_str(output.trim(), "%a %b %e %H:%M:%S %Y")
        {
            return format!("proc-start-epoch:{}", start.and_utc().timestamp());
        }
    }
    let Some(value) = get_process_start_identity(pid) else {
        return "unavailable".to_owned();
    };
    match value.strip_prefix("windows-process-creation-filetime:") {
        Some(ticks) => format!("win32-creation-filetime:{ticks}"),
        None => value,
    }
}

pub(super) fn make_record(tag: &str, pid: u32) -> Result<String, LockError> {
    if tag.contains(['\n', '\r']) {
        return Err(LockError::InvalidHandover(
            "invalid lock owner tag".to_owned(),
        ));
    }
    let instance = if pid == std::process::id() {
        instance_id()?
    } else {
        random_id()?
    };
    Ok(format!(
        "{tag} {}\n{pid}\n{}\n{instance}\n{}\n",
        random_id()?,
        chrono::Utc::now().timestamp_millis(),
        start_identity(pid)
    ))
}

pub(super) fn mark_released(record: &str) -> Result<(), LockError> {
    HELD.lock()
        .map_err(|_| LockError::RegistryPoisoned)?
        .remove(record);
    Ok(())
}

pub(super) fn publish(path: &Path, record: &str) -> Result<bool, LockError> {
    HELD.lock()
        .map_err(|_| LockError::RegistryPoisoned)?
        .insert(record.to_owned());
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(error) => {
            mark_released(record)?;
            return if error.kind() == io::ErrorKind::AlreadyExists {
                Ok(false)
            } else {
                Err(error.into())
            };
        }
    };
    if let Err(error) = file.write_all(record.as_bytes()) {
        mark_released(record)?;
        drop(file);
        if let Err(cleanup) = fs::remove_file(path)
            && cleanup.kind() != io::ErrorKind::NotFound
        {
            return Err(
                io::Error::other(format!("{error}; lock cleanup failed: {cleanup}")).into(),
            );
        }
        return Err(error.into());
    }
    Ok(true)
}

pub(super) fn observe(path: &Path) -> Result<Option<Observed>, LockError> {
    let content = match fs::read(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let modified = metadata
        .modified()?
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let modified_ms = i64::try_from(modified.as_millis()).map_err(io::Error::other)?;
    Ok(Some(Observed {
        content,
        modified_ms,
    }))
}

pub(super) fn holder(record: &str) -> Option<Holder> {
    let lines: Vec<_> = record.lines().filter(|line| !line.is_empty()).collect();
    if !(3..=5).contains(&lines.len()) {
        return None;
    }
    let pid = lines.get(1)?.parse::<u32>().ok().filter(|pid| *pid > 0)?;
    let acquired_ms = lines.get(2)?.parse::<i64>().ok().filter(|time| *time > 0)?;
    Some(Holder {
        pid,
        acquired_ms,
        instance: lines.get(3).map(|value| (*value).to_owned()),
        process_start: lines.get(4).map(|value| (*value).to_owned()),
    })
}

pub(super) fn stale(record: &Observed) -> Result<bool, LockError> {
    let now = chrono::Utc::now().timestamp_millis();
    let Some(owner) = holder(&record.content) else {
        return Ok(now.saturating_sub(record.modified_ms) > CREDENTIAL_LOCK_STALE_AFTER_MS);
    };
    match get_pid_liveness(owner.pid) {
        ProcessLiveness::Dead => {
            return Ok(owner.instance.is_some()
                || now.saturating_sub(owner.acquired_ms) > CREDENTIAL_LOCK_STALE_AFTER_MS);
        }
        ProcessLiveness::Unknown => return Ok(false),
        ProcessLiveness::Alive => {}
    }
    if let Some(recorded) = owner.process_start.as_deref() {
        let actual = start_identity(owner.pid);
        if start_identities_conflict(recorded, &actual) {
            return Ok(true);
        }
    }
    if owner.pid == std::process::id() && owner.instance.as_deref() == Some(instance_id()?.as_str())
    {
        return Ok(!HELD
            .lock()
            .map_err(|_| LockError::RegistryPoisoned)?
            .contains(&record.content));
    }
    Ok(false)
}
