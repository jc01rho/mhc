//! omo `packages/account-core/src/keyring/keystore.ts`: the OS key stores the CLI device
//! keyring accepts. Anything that can only persist in plaintext (a dotfile, an unencrypted
//! sqlite row, a world-readable registry value) is never a fallback: an unsupported platform
//! is refused instead.
//!
//! Secret material travels only on the child's stdin, never on argv. The command runner and the
//! `Bun.secrets` stand-in are injected, so every backend is exercised with fake ones.

use std::fmt;
use std::io::{self, Read, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;

const DEFAULT_SERVICE: &str = "omo-cli";

/// Node's `execFile` default `maxBuffer` for each of stdout and stderr.
const MAX_BUFFER: u64 = 1024 * 1024;

/// A sanitized keystore failure. The message names the platform action and never carries
/// backend output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyStoreError {
    message: String,
}

impl KeyStoreError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for KeyStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for KeyStoreError {}

/// `KeyStore`: one named secret record in an OS credential store.
pub trait KeyStore: Send + Sync {
    /// The stored value, or `None` when no record exists yet.
    fn read(&self) -> Result<Option<String>, KeyStoreError>;
    fn write(&self, value: &str) -> Result<(), KeyStoreError>;
}

/// `SecretCommandResult`. Deliberately no derived `Debug`: stdout of a read is the secret.
pub struct SecretCommandResult {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl fmt::Debug for SecretCommandResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretCommandResult")
            .field("code", &self.code)
            .finish_non_exhaustive()
    }
}

/// `RunSecretCommand`: runs a secret-handling CLI. Secret material is passed only on the
/// child's stdin (`input`), never on argv. An `Err` is a command that could not run to an exit
/// code (spawn failure, killed by a signal, output past the buffer bound).
pub trait SecretCommandRunner: Send + Sync {
    fn run(&self, argv: &[String], input: Option<&str>) -> io::Result<SecretCommandResult>;
}

impl<F> SecretCommandRunner for F
where
    F: Fn(&[String], Option<&str>) -> io::Result<SecretCommandResult> + Send + Sync,
{
    fn run(&self, argv: &[String], input: Option<&str>) -> io::Result<SecretCommandResult> {
        self(argv, input)
    }
}

/// `defaultRun`: runs the command as a child process with `input` on its stdin.
pub struct SystemSecretCommandRunner;

impl SecretCommandRunner for SystemSecretCommandRunner {
    fn run(&self, argv: &[String], input: Option<&str>) -> io::Result<SecretCommandResult> {
        let (file, args) = argv
            .split_first()
            .ok_or_else(|| io::Error::other("empty command"))?;
        let mut child = Command::new(file)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let payload = input.unwrap_or("").as_bytes().to_vec();
        // Every pipe is serviced on its own thread, so a child that fills one pipe while the
        // parent feeds another cannot deadlock.
        let writer = thread::spawn(move || {
            if let Some(mut stdin) = stdin {
                // A child that exits without reading closes the pipe; its exit code says why.
                let _ = stdin.write_all(&payload);
            }
        });
        let out = thread::spawn(move || read_capped(stdout));
        let err = thread::spawn(move || read_capped(stderr));
        let status = child.wait()?;
        let _ = writer.join();
        let stdout = out
            .join()
            .map_err(|_| io::Error::other("stdout reader panicked"))??;
        let stderr = err
            .join()
            .map_err(|_| io::Error::other("stderr reader panicked"))??;
        // `error.code` is not a number when a signal ended the child: Node rejects.
        let code = status
            .code()
            .ok_or_else(|| io::Error::other("terminated by a signal"))?;
        Ok(SecretCommandResult {
            code,
            stdout,
            stderr,
        })
    }
}

/// Reads one pipe to its end; output past `MAX_BUFFER` is drained and reported as an error, the
/// way `execFile` rejects a child that overruns `maxBuffer`.
fn read_capped<R: Read>(pipe: Option<R>) -> io::Result<String> {
    let Some(mut pipe) = pipe else {
        return Ok(String::new());
    };
    let mut bytes = Vec::new();
    (&mut pipe).take(MAX_BUFFER + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BUFFER {
        io::copy(&mut pipe, &mut io::sink())?;
        return Err(io::Error::other("output exceeded the buffer bound"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// A secret failure of the `Bun.secrets` stand-in; the cause is dropped on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecretApiError;

/// `SecretApi`: the `Bun.secrets` shape (`get`/`set`) a runtime-provided credential facility
/// exposes. When one is injected it replaces the CLI backend on every supported platform.
pub trait SecretApi: Send + Sync {
    fn get(&self, service: &str, name: &str) -> Result<Option<String>, SecretApiError>;
    fn set(&self, service: &str, name: &str, value: &str) -> Result<(), SecretApiError>;
}

/// Everything `createOsKeyStore` reads from its arguments and the process environment.
pub struct OsKeyStoreOptions {
    /// Node's `process.platform` name: `darwin`, `linux`, `win32` or another (unsupported) one.
    pub platform: String,
    pub run: Arc<dyn SecretCommandRunner>,
    /// `Some` selects the runtime credential API over the CLI backend.
    pub secrets: Option<Arc<dyn SecretApi>>,
    /// `process.env.LOCALAPPDATA`, read by the Windows blob path only.
    pub local_app_data: Option<String>,
    /// `userHomeDir()`, the Windows blob path's fallback root.
    pub home_dir: String,
}

impl OsKeyStoreOptions {
    /// The running process: its platform, the system command runner and its environment.
    pub fn from_process() -> Self {
        let platform = node_platform();
        let env = |key: &str| std::env::var(key).ok();
        Self {
            home_dir: crate::account_home::user_home_dir(&env, &platform),
            local_app_data: env("LOCALAPPDATA"),
            platform,
            run: Arc::new(SystemSecretCommandRunner),
            secrets: None,
        }
    }
}

/// `process.platform` for the host this crate was built for.
pub fn node_platform() -> String {
    if cfg!(target_os = "macos") {
        "darwin".to_owned()
    } else if cfg!(target_os = "windows") {
        "win32".to_owned()
    } else {
        std::env::consts::OS.to_owned()
    }
}

/// `createOsKeyStore`: the encrypted OS keystore backend for `name`. A platform with none is
/// refused.
pub fn create_os_key_store(
    name: &str,
    options: OsKeyStoreOptions,
) -> Result<Box<dyn KeyStore>, KeyStoreError> {
    let OsKeyStoreOptions {
        platform,
        run,
        secrets,
        local_app_data,
        home_dir,
    } = options;
    match platform.as_str() {
        "darwin" | "linux" | "win32" => {}
        other => return Err(unsupported(other)),
    }
    if let Some(secrets) = secrets {
        return Ok(Box::new(BunSecretsKeyStore {
            name: name.to_owned(),
            secrets,
        }));
    }
    Ok(match platform.as_str() {
        "darwin" => Box::new(MacOsKeychainKeyStore {
            account: format!("omo-device-keys-{name}"),
            run,
        }),
        "linux" => Box::new(LibsecretKeyStore {
            account: format!("omo-device-keys-{name}"),
            run,
        }),
        _ => Box::new(DpapiKeyStore::new(name, run, local_app_data, &home_dir)),
    })
}

fn unsupported(platform: &str) -> KeyStoreError {
    KeyStoreError::new(format!(
        "omo account keys: no supported encrypted OS keystore on {platform}. \
         Device keys are only ever stored in the macOS Keychain, the Linux Secret Service (libsecret), or Windows DPAPI (a per-user encrypted blob). \
         Refusing to store private keys in plaintext."
    ))
}

/// `guarded`: runs one backend command and folds a runner failure into the sanitized error.
fn guarded(
    run: &dyn SecretCommandRunner,
    fail: fn() -> KeyStoreError,
    argv: &[&str],
    input: Option<&str>,
) -> Result<SecretCommandResult, KeyStoreError> {
    let argv: Vec<String> = argv.iter().map(|part| (*part).to_owned()).collect();
    run.run(&argv, input).map_err(|_| fail())
}

/// `value.replace(/\n$/, "")`: one trailing newline only.
fn without_trailing_newline(value: String) -> String {
    match value.strip_suffix('\n') {
        Some(stripped) => stripped.to_owned(),
        None => value,
    }
}

struct BunSecretsKeyStore {
    name: String,
    secrets: Arc<dyn SecretApi>,
}

fn secrets_unavailable() -> KeyStoreError {
    KeyStoreError::new(
        "omo account keys: cannot access the OS credential store. Unlock the login keychain (macOS), the Secret Service keyring (Linux), or DPAPI (Windows), then try again. \
         Private keys are only ever stored through the OS credential facility.",
    )
}

impl KeyStore for BunSecretsKeyStore {
    fn read(&self) -> Result<Option<String>, KeyStoreError> {
        self.secrets
            .get(DEFAULT_SERVICE, &self.name)
            .map_err(|_| secrets_unavailable())
    }

    fn write(&self, value: &str) -> Result<(), KeyStoreError> {
        self.secrets
            .set(DEFAULT_SERVICE, &self.name, value)
            .map_err(|_| secrets_unavailable())
    }
}

struct MacOsKeychainKeyStore {
    account: String,
    run: Arc<dyn SecretCommandRunner>,
}

fn keychain_unavailable() -> KeyStoreError {
    KeyStoreError::new(
        "omo account keys: macOS Keychain is unavailable. Unlock the login keychain (open Keychain Access) and try again. \
         Private keys are only ever stored through the OS credential facility.",
    )
}

impl KeyStore for MacOsKeychainKeyStore {
    fn read(&self) -> Result<Option<String>, KeyStoreError> {
        let result = guarded(
            self.run.as_ref(),
            keychain_unavailable,
            &[
                "security",
                "find-generic-password",
                "-s",
                DEFAULT_SERVICE,
                "-a",
                &self.account,
                "-w",
            ],
            None,
        )?;
        if result.code != 0 {
            // Exit 44 is errSecItemNotFound (no record yet); anything else is a locked or broken keychain.
            if result.code == 44 {
                return Ok(None);
            }
            return Err(keychain_unavailable());
        }
        Ok(Some(without_trailing_newline(result.stdout)))
    }

    fn write(&self, value: &str) -> Result<(), KeyStoreError> {
        // `add-generic-password -w <value>` would put the secret on argv, where any process can
        // read it from the process list. `-w` with no value makes security prompt on the TTY
        // (twice), which breaks non-interactive use. `security -i` reads commands from stdin
        // instead, so the whole add line, secret included, travels on stdin only. The -i parser
        // splits on whitespace, so the value goes in a double-quoted argument with `\` and `"`
        // escaped; this round-trips arbitrary JSON bytes verbatim.
        //
        // A line break would end the add line and start another command, so a value carrying one
        // is refused instead of sent (upstream has no such guard; its only caller writes JSON).
        if value.contains(['\n', '\r']) {
            return Err(keychain_unavailable());
        }
        let quoted = format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""));
        let script = format!(
            "add-generic-password -U -s {DEFAULT_SERVICE} -a {} -w {quoted}\n",
            self.account
        );
        let result = guarded(
            self.run.as_ref(),
            keychain_unavailable,
            &["security", "-i"],
            Some(&script),
        )?;
        if result.code != 0 {
            return Err(keychain_unavailable());
        }
        Ok(())
    }
}

struct LibsecretKeyStore {
    account: String,
    run: Arc<dyn SecretCommandRunner>,
}

fn secret_service_unavailable() -> KeyStoreError {
    KeyStoreError::new(
        "omo account keys: the Linux Secret Service is unavailable. Install libsecret (secret-tool) and unlock your login keyring, then try again. \
         Private keys are only ever stored through the OS credential facility.",
    )
}

impl KeyStore for LibsecretKeyStore {
    fn read(&self) -> Result<Option<String>, KeyStoreError> {
        let result = guarded(
            self.run.as_ref(),
            secret_service_unavailable,
            &[
                "secret-tool",
                "lookup",
                "service",
                DEFAULT_SERVICE,
                "account",
                &self.account,
            ],
            None,
        )?;
        if result.code != 0 {
            // A missing record exits 1 with empty stderr; any other failure carries a backend message.
            if result.code == 1 && result.stderr.is_empty() {
                return Ok(None);
            }
            return Err(secret_service_unavailable());
        }
        if result.stdout.is_empty() {
            return Ok(None);
        }
        Ok(Some(without_trailing_newline(result.stdout)))
    }

    fn write(&self, value: &str) -> Result<(), KeyStoreError> {
        let result = guarded(
            self.run.as_ref(),
            secret_service_unavailable,
            &[
                "secret-tool",
                "store",
                "--label=omo device keys",
                "service",
                DEFAULT_SERVICE,
                "account",
                &self.account,
            ],
            Some(value),
        )?;
        if result.code != 0 {
            return Err(secret_service_unavailable());
        }
        Ok(())
    }
}

/// Windows DPAPI backend: PowerShell's ProtectedData API (CurrentUser scope) encrypts to a
/// per-user blob only this account can decrypt. The secret travels on stdin; the blob path is
/// not secret and may sit on argv. Paths are embedded as PowerShell single-quoted literals with
/// `'` doubled, so a profile path containing a quote cannot break out of the string.
struct DpapiKeyStore {
    run: Arc<dyn SecretCommandRunner>,
    directory: String,
    file: String,
}

const DPAPI_PRELUDE: &str = "Add-Type -AssemblyName System.Security; ";

fn dpapi_unavailable() -> KeyStoreError {
    KeyStoreError::new(
        "omo account keys: Windows DPAPI is unavailable. Sign in with your Windows account (DPAPI needs the account credential) and try again. \
         Private keys are only ever stored through DPAPI (a per-user encrypted blob).",
    )
}

/// `path.join(base, part)` with Windows separators.
fn windows_join(base: &str, part: &str) -> String {
    if base.is_empty() {
        return part.to_owned();
    }
    format!("{}\\{part}", base.trim_end_matches(['\\', '/']))
}

/// `'` + literal with every `'` doubled + `'`.
fn ps_literal(literal: &str) -> String {
    format!("'{}'", literal.replace('\'', "''"))
}

impl DpapiKeyStore {
    fn new(
        name: &str,
        run: Arc<dyn SecretCommandRunner>,
        local_app_data: Option<String>,
        home_dir: &str,
    ) -> Self {
        // `name.replace(/[^A-Za-z0-9._-]/g, "-")` replaces per UTF-16 code unit.
        let safe_name: String = name
            .chars()
            .flat_map(|c| {
                let keep = c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
                let count = if keep { 1 } else { c.len_utf16() };
                std::iter::repeat_n(if keep { c } else { '-' }, count)
            })
            .collect();
        let root = local_app_data
            .unwrap_or_else(|| windows_join(&windows_join(home_dir, "AppData"), "Local"));
        let directory = windows_join(&root, "omo");
        let file = windows_join(&directory, &format!("device-keys-{safe_name}.bin"));
        Self {
            run,
            directory,
            file,
        }
    }

    fn powershell(
        &self,
        script: &str,
        input: Option<&str>,
    ) -> Result<SecretCommandResult, KeyStoreError> {
        guarded(
            self.run.as_ref(),
            dpapi_unavailable,
            &[
                "powershell",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                script,
            ],
            input,
        )
    }
}

impl KeyStore for DpapiKeyStore {
    fn read(&self) -> Result<Option<String>, KeyStoreError> {
        let file = ps_literal(&self.file);
        let script = format!(
            "{DPAPI_PRELUDE}if (-not [IO.File]::Exists({file})) {{ exit 3 }} \
             $e = [IO.File]::ReadAllBytes({file}); \
             $b = [Security.Cryptography.ProtectedData]::Unprotect($e, $null, 'CurrentUser'); \
             [Console]::Out.Write([Text.Encoding]::UTF8.GetString($b))"
        );
        let result = self.powershell(&script, None)?;
        if result.code != 0 {
            if result.code == 3 {
                return Ok(None);
            }
            return Err(dpapi_unavailable());
        }
        if result.stdout.is_empty() {
            return Ok(None);
        }
        Ok(Some(result.stdout))
    }

    fn write(&self, value: &str) -> Result<(), KeyStoreError> {
        let directory = ps_literal(&self.directory);
        let file = ps_literal(&self.file);
        let script = format!(
            "{DPAPI_PRELUDE}[IO.Directory]::CreateDirectory({directory}) | Out-Null; \
             $s = [Console]::In.ReadToEnd(); \
             $b = [Text.Encoding]::UTF8.GetBytes($s); \
             $e = [Security.Cryptography.ProtectedData]::Protect($b, $null, 'CurrentUser'); \
             [IO.File]::WriteAllBytes({file}, $e)"
        );
        let result = self.powershell(&script, Some(value))?;
        if result.code != 0 {
            return Err(dpapi_unavailable());
        }
        Ok(())
    }
}
