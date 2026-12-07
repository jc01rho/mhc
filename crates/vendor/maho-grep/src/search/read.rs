use super::sink::search_slice;
use crate::cancel::{CancelToken, Checkpoint};
use crate::walk::Candidate;
use crate::{GrepMatch, GrepOptions, GrepWarning};
use grep_regex::RegexMatcher;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;
const READ_CHUNK: usize = 64 * 1024;

#[derive(Default)]
pub(super) struct FileResult {
    pub(super) rows: Vec<GrepMatch>,
    pub(super) matching: u32,
    pub(super) per_file_limit: bool,
    pub(super) prefix: bool,
    pub(super) skipped_oversized: bool,
    pub(super) binary: bool,
    pub(super) warning: Option<GrepWarning>,
}

fn read_prefix(file: &mut File, cancel: &CancelToken) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; READ_CHUNK];
    while bytes.len() < MAX_FILE_BYTES {
        cancel.check(Checkpoint::Read)?;
        let capacity = buffer.len().min(MAX_FILE_BYTES - bytes.len());
        let n = file.read(&mut buffer[..capacity])?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..n]);
    }
    cancel.check(Checkpoint::Read)?;
    Ok(bytes)
}

fn open_candidate(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        #[cfg(any(
            target_os = "illumos",
            target_os = "solaris",
            all(
                any(target_os = "linux", target_os = "android"),
                any(
                    target_arch = "mips",
                    target_arch = "mips64",
                    target_arch = "mips32r6",
                    target_arch = "mips64r6"
                )
            )
        ))]
        const O_NONBLOCK: i32 = 0x0080;
        #[cfg(all(
            any(target_os = "linux", target_os = "android"),
            any(target_arch = "sparc", target_arch = "sparc64")
        ))]
        const O_NONBLOCK: i32 = 0x4000;
        #[cfg(all(
            any(target_os = "linux", target_os = "android"),
            not(any(
                target_arch = "mips",
                target_arch = "mips64",
                target_arch = "mips32r6",
                target_arch = "mips64r6",
                target_arch = "sparc",
                target_arch = "sparc64"
            ))
        ))]
        const O_NONBLOCK: i32 = 0o4000;
        #[cfg(not(any(
            target_os = "linux",
            target_os = "android",
            target_os = "illumos",
            target_os = "solaris"
        )))]
        const O_NONBLOCK: i32 = 0x0004;
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, O_NONBLOCK);
        options.open(path)
    }
    #[cfg(not(unix))]
    {
        File::open(path)
    }
}

fn search_file(
    candidate: &Candidate,
    options: &GrepOptions,
    regex: &RegexMatcher,
    cancel: &CancelToken,
) -> io::Result<FileResult> {
    cancel.check(Checkpoint::BeforeRead)?;
    let mut file = open_candidate(&candidate.path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("candidate is no longer a regular file"));
    }
    let oversized = metadata.len() > MAX_FILE_BYTES as u64;
    let mut bytes = read_prefix(&mut file, cancel)?;
    // Classify the ENTIRE inspected window, including any incomplete tail.
    // A late NUL must discard earlier matches in every output mode.
    if memchr::memchr(0, &bytes).is_some() {
        return Ok(FileResult {
            binary: true,
            ..FileResult::default()
        });
    }
    if oversized {
        match memchr::memrchr(b'\n', &bytes) {
            Some(last) => bytes.truncate(last + 1),
            None => {
                return Ok(FileResult {
                    skipped_oversized: true,
                    ..FileResult::default()
                })
            }
        }
    }
    search_slice(candidate, options, regex, cancel, bytes, oversized)
}

pub(super) fn search_one(
    candidate: &Candidate,
    options: &GrepOptions,
    regex: &RegexMatcher,
    cancel: &CancelToken,
) -> io::Result<FileResult> {
    match search_file(candidate, options, regex, cancel) {
        Ok(result) => Ok(result),
        Err(error) if cancel.is_aborted() || cancel.timed_out() => Err(error),
        Err(error) => Ok(FileResult {
            skipped_oversized: candidate
                .path
                .metadata()
                .is_ok_and(|m| m.len() > MAX_FILE_BYTES as u64),
            warning: Some(GrepWarning {
                path: Some(candidate.display.clone()),
                code: "IO_ERROR".into(),
                message: error.to_string(),
            }),
            ..FileResult::default()
        }),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn candidate_replaced_by_fifo_returns_without_a_writer() {
        let temp = tempfile::tempdir().expect("tempdir");
        let path = temp.path().join("candidate");
        std::fs::write(&path, "regular file").expect("candidate");
        let candidate = Candidate {
            path: path.clone(),
            display: "candidate".into(),
        };
        std::fs::remove_file(&path).expect("replace candidate");
        assert!(std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .expect("mkfifo")
            .success());
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let options = GrepOptions {
                pattern: "needle".into(),
                ..Default::default()
            };
            let regex = crate::matcher::compile(&options).expect("regex");
            let result = search_file(&candidate, &options, &regex, &CancelToken::new(None));
            tx.send(result.err().map(|error| error.kind())).expect("result");
        });
        let observed = rx.recv_timeout(Duration::from_secs(5));
        let _release = if observed.is_err() {
            Some(
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&path)
                    .expect("release FIFO"),
            )
        } else {
            None
        };
        worker.join().expect("worker");
        assert_eq!(
            observed.expect("FIFO open must not block"),
            Some(io::ErrorKind::Other)
        );
    }
}
