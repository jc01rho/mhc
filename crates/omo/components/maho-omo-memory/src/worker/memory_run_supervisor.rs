use super::{
    run_artifacts::{
        CHILD_EXIT_FILENAME, ChildExit, RunChildExit, RunLaunchManifest, RunOutcome, read_run_json,
        unlink_run_artifact, update_run_ledger, write_run_json_atomic,
    },
    supervisor_group_guard::{GroupGuard, start_group_guard, wait_until_only_own_children_remain},
    supervisor_process_identity::{
        SupervisorRuntimePlatform, get_supervisor_process_start, get_supervisor_runtime_platform,
        parse_supervisor_child_exit, read_supervisor_clock_now,
        record_supervisor_graceful_deadline, schedule_supervisor_deadline,
        signal_own_supervisor_group, taskkill_tree, terminate_supervisor_child_hard,
    },
};
use std::{collections::BTreeMap, io::Write, path::Path, process::Stdio};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};

fn wall_now() -> f64 {
    chrono::Utc::now().timestamp_millis() as f64
}
/// A clock the bootstrap cannot read counts as past the deadline, so recovery stays closed.
fn reached_deadline(now: f64, hard_deadline_at: f64) -> bool {
    !now.is_finite() || now >= hard_deadline_at
}
fn runtime_platform(env: &BTreeMap<String, String>) -> SupervisorRuntimePlatform {
    get_supervisor_runtime_platform(env, if cfg!(windows) { "win32" } else { "posix" })
}
fn exit_status(status: std::process::ExitStatus) -> ChildExit {
    #[cfg(unix)]
    let signal = {
        use std::os::unix::process::ExitStatusExt;
        status
            .signal()
            .and_then(|number| nix::sys::signal::Signal::try_from(number).ok())
            .map(|signal| signal.to_string())
    };
    #[cfg(not(unix))]
    let signal = None;
    ChildExit {
        code: status.code(),
        signal,
    }
}
fn write_bootstrap_status(status: &serde_json::Value) -> std::io::Result<()> {
    let mut output = std::io::stdout().lock();
    match writeln!(output, "{status}").and_then(|()| output.flush()) {
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}

#[cfg(unix)]
struct TerminationSignals {
    term: tokio::signal::unix::Signal,
    interrupt: tokio::signal::unix::Signal,
}
#[cfg(unix)]
impl TerminationSignals {
    fn new() -> std::io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            term: signal(SignalKind::terminate())?,
            interrupt: signal(SignalKind::interrupt())?,
        })
    }
    async fn receive(&mut self) -> std::io::Result<i32> {
        tokio::select! { _ = self.term.recv() => Ok(143), _ = self.interrupt.recv() => Ok(130) }
    }
}
#[cfg(not(unix))]
struct TerminationSignals;
#[cfg(not(unix))]
impl TerminationSignals {
    fn new() -> std::io::Result<Self> {
        Ok(Self)
    }
    async fn receive(&mut self) -> std::io::Result<i32> {
        tokio::signal::ctrl_c().await?;
        Ok(130)
    }
}

/// The grace kill runs on a monotonic timer armed when the deadline fires: a clock that
/// steps back during termination cannot postpone it (dfa940a211). Arming is idempotent,
/// mirroring upstream `armGraceKill`; the slot holds the pending kill's abort handle.
struct GraceKill;
impl GraceKill {
    fn arm<F>(
        slot: &std::sync::Arc<std::sync::Mutex<Option<tokio::task::AbortHandle>>>,
        delay_ms: f64,
        kill: F,
    ) where
        F: FnOnce() + Send + 'static,
    {
        let mut guard = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_some() {
            return;
        }
        let duration = std::time::Duration::from_secs_f64((delay_ms.max(0.0)) / 1000.0);
        let handle = tokio::spawn(async move {
            tokio::time::sleep(duration).await;
            kill();
        });
        *guard = Some(handle.abort_handle());
    }
    fn cancel(slot: &std::sync::Arc<std::sync::Mutex<Option<tokio::task::AbortHandle>>>) {
        if let Some(handle) = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            handle.abort();
        }
    }
}
type GraceSlot = std::sync::Arc<std::sync::Mutex<Option<tokio::task::AbortHandle>>>;
fn grace_slot() -> GraceSlot {
    std::sync::Arc::new(std::sync::Mutex::new(None))
}

/// The native bootstrap uses its stdout pipe for the source's fd 3 status
/// channel. Model stdout/stderr are opened separately from the launch manifest.
pub async fn run_child_bootstrap(run_dir: &Path) -> Result<(), String> {
    run_child_bootstrap_with_entry(run_dir, None, &[]).await
}

/// `--child-bootstrap` body. `executable`/`prefix` name the engine binary the group guard is
/// spawned from (upstream passes `fileURLToPath(import.meta.url)`); `None` skips the guard,
/// the shape the supervisor's containment path only takes on Windows.
pub async fn run_child_bootstrap_with_entry(
    run_dir: &Path,
    executable: Option<&Path>,
    prefix: &[String],
) -> Result<(), String> {
    let mut signals = TerminationSignals::new().map_err(|error| error.to_string())?;
    let mut release = [0_u8; 1];
    if tokio::io::stdin()
        .read(&mut release)
        .await
        .map_err(|error| error.to_string())?
        == 0
    {
        return Ok(());
    }
    let manifest: RunLaunchManifest =
        read_run_json(&run_dir.join("launch.json")).map_err(|error| error.to_string())?;
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let platform = runtime_platform(&env);
    let own_pid = std::process::id();

    // POSIX: start the group guard before the model exists, under a bounded startup deadline.
    // No model exists yet and the guard may not even be reading commands; only this detached
    // bootstrap can enforce the deadline without relying on the handshake (b0d3c14f7d).
    let mut finish_guard: Option<GroupGuard> = None;
    if platform == SupervisorRuntimePlatform::Posix
        && let Some(executable) = executable
    {
        let startup_env = env.clone();
        let mut cancel_startup =
            schedule_supervisor_deadline(manifest.hard_deadline_at, &env, wall_now, move || {
                if let Err(error) = signal_own_supervisor_group(own_pid, "SIGKILL", &startup_env) {
                    maho_ext_api::diagnostic(&error.to_string());
                }
            })
            .map_err(|error| error.to_string())?;
        let started = start_group_guard(executable, prefix, own_pid).await;
        cancel_startup.cancel();
        finish_guard = Some(started?);
        if read_supervisor_clock_now(&env, wall_now) >= manifest.hard_deadline_at {
            signal_own_supervisor_group(own_pid, "SIGKILL", &env)
                .map_err(|error| error.to_string())?;
        }
    }

    let mut command = tokio::process::Command::new(&manifest.command);
    command
        .args(&manifest.args)
        .current_dir(&manifest.cwd)
        .env_clear()
        .envs(&manifest.env)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(&manifest.stdout_path).map_err(|error| error.to_string())?)
        .stderr(std::fs::File::create(&manifest.stderr_path).map_err(|error| error.to_string())?);
    // The bootstrap runs without a console on Windows, so a console-subsystem child would allocate
    // a fresh visible one for the whole run unless it is created hidden.
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => {
            write_bootstrap_status(&serde_json::json!({"code":null,"signal":null}))
                .map_err(|error| error.to_string())?;
            return Ok(());
        }
    };
    write_bootstrap_status(&serde_json::json!({"code":child.id(),"signal":"MODEL_PID"}))
        .map_err(|error| error.to_string())?;
    let model_pid = child.id();

    let grace = grace_slot();
    let term_grace = grace.clone();
    let term_env = env.clone();
    let (graceful_sent, mut graceful_received) = tokio::sync::oneshot::channel();
    let deadline_fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let term_fired = deadline_fired.clone();
    let graceful = graceful_sent;
    let mut cancel_term =
        schedule_supervisor_deadline(manifest.hard_deadline_at, &env, wall_now, move || {
            term_fired.store(true, std::sync::atomic::Ordering::SeqCst);
            // The grace runs on a monotonic timer from the moment the deadline fired, so a clock
            // that steps back during termination cannot postpone the forced kill (dfa940a211).
            let kill_platform = runtime_platform(&term_env);
            let kill_env = term_env.clone();
            GraceKill::arm(&term_grace, manifest.termination_grace_ms, move || {
                let result = if kill_platform == SupervisorRuntimePlatform::Win32 {
                    taskkill_tree(own_pid, false, &kill_env)
                } else {
                    signal_own_supervisor_group(own_pid, "SIGKILL", &kill_env)
                };
                if let Err(error) = result {
                    maho_ext_api::diagnostic(&error.to_string());
                }
            });
            if kill_platform == SupervisorRuntimePlatform::Posix {
                if let Err(error) = signal_own_supervisor_group(own_pid, "SIGTERM", &term_env) {
                    maho_ext_api::diagnostic(&error.to_string());
                }
            } else if graceful.send(()).is_err() {
                maho_ext_api::diagnostic("bootstrap graceful deadline receiver closed");
            }
        })
        .map_err(|error| error.to_string())?;

    let mut tree_kill: Option<bool> = None;
    let status = loop {
        tokio::select! {
            status = child.wait() => break status.map_err(|error| error.to_string()),
            signal = signals.receive() => {
                signal.map_err(|error| error.to_string())?;
                if runtime_platform(&env) == SupervisorRuntimePlatform::Win32 || cfg!(windows) {
                    kill_model_tree(&mut tree_kill, model_pid, &env).await?;
                }
            }
            _ = &mut graceful_received, if runtime_platform(&env) == SupervisorRuntimePlatform::Win32 => {
                // A bare kill only terminates the model CLI; its descendants survive and keep writing
                // after the supervisor publishes timed_out. The bootstrap stays alive to record child-exit.
                record_supervisor_graceful_deadline(model_pid, &env)
                    .map_err(|error| error.to_string())?;
                kill_model_tree(&mut tree_kill, model_pid, &env).await?;
                break child.wait().await.map_err(|error| error.to_string());
            }
        }
    };
    let deadline_expired = deadline_fired.load(std::sync::atomic::Ordering::SeqCst);
    cancel_term.cancel();
    // The model can close while taskkill is still killing its descendants, so the tree kill finishes
    // before child-exit is recorded. If it failed, record nothing: without a child exit the timed-out
    // supervisor still runs its own forced tree kill at the grace deadline.
    if tree_kill == Some(false) {
        GraceKill::cancel(&grace);
        return Err("the model's process tree could not be terminated".into());
    }
    let status = exit_status(status?);
    // Durable before it is reported: a supervisor that dies after this point loses the pipe message,
    // and recovery may only trust a tip whose child is recorded as having finished cleanly in time.
    let timed_out = deadline_expired
        || reached_deadline(
            read_supervisor_clock_now(&env, wall_now),
            manifest.hard_deadline_at,
        );
    let child_exit = RunChildExit {
        version: 1,
        run_id: manifest.run_id.clone(),
        attempt: manifest.attempt,
        code: status.code,
        signal: status.signal.clone(),
        finished_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        timed_out,
    };
    write_run_json_atomic(&run_dir.join(CHILD_EXIT_FILENAME), &child_exit, 0o600)
        .map_err(|error| error.to_string())?;
    write_bootstrap_status(&serde_json::json!({"code":status.code,"signal":status.signal}))
        .map_err(|error| error.to_string())?;

    if platform == SupervisorRuntimePlatform::Posix && timed_out {
        // The POSIX model can exit on SIGTERM while descendants in our group are still running:
        // they keep the rest of the grace, and this group leader stays to enforce it without the
        // supervisor. It ends the group as soon as nothing else is left in it, since the
        // supervisor waits for the group (de6b26b0bd).
        let kill_env = env.clone();
        GraceKill::arm(&grace, manifest.termination_grace_ms, move || {
            let result = signal_own_supervisor_group(own_pid, "SIGKILL", &kill_env);
            if let Err(error) = result {
                maho_ext_api::diagnostic(&error.to_string());
            }
        });
        if !cfg!(windows) {
            wait_until_only_own_children_remain().await;
            GraceKill::cancel(&grace);
            signal_own_supervisor_group(own_pid, "SIGKILL", &env)
                .map_err(|error| error.to_string())?;
        }
        return Ok(());
    }
    // The model closed in time and its exit is durable, so contain the group now, whatever the
    // clock reads by this point: the deadline may cross while the exit is being published
    // (de6b26b0bd). Our command pipe closes on exit; the guard contains any remaining group
    // members before its witness disappears. The model's exit is already durable.
    if let Some(mut guard) = finish_guard.take() {
        GraceKill::cancel(&grace);
        if !cfg!(windows) {
            guard.finish().await;
            std::process::exit(0);
        }
        guard.finish().await;
    }
    Ok(())
}
/// Kills the model's whole tree once and remembers whether taskkill exited 0 (upstream `killModelTree`).
async fn kill_model_tree(
    done: &mut Option<bool>,
    pid: Option<u32>,
    env: &BTreeMap<String, String>,
) -> Result<(), String> {
    if done.is_none() {
        *done = Some(
            crate::worker::supervisor_process_identity::terminate_supervisor_win32_tree(pid, env)
                .await
                .map_err(|error| error.to_string())?,
        );
    }
    Ok(())
}

struct ContainedBootstrap {
    pid: Option<u32>,
    env: BTreeMap<String, String>,
}
impl Drop for ContainedBootstrap {
    fn drop(&mut self) {
        let Some(pid) = self.pid else {
            return;
        };
        let result = if runtime_platform(&self.env) == SupervisorRuntimePlatform::Win32 {
            taskkill_tree(pid, true, &self.env)
        } else {
            terminate_supervisor_child_hard(runtime_platform(&self.env), Some(pid), true, &self.env)
        };
        if let Err(error) = result {
            maho_ext_api::diagnostic(&error.to_string());
        }
    }
}

/// The terminal lock remains supplied by the native owner until memory-core
/// exposes the upstream's unbounded cross-process gate.
#[allow(clippy::too_many_lines)]
pub async fn run_supervisor(
    run_dir: &Path,
    executable: &Path,
    prefix: &[String],
    gate: impl FnOnce(&mut dyn FnMut() -> Result<(), String>) -> Result<(), String>,
) -> Result<(), String> {
    let mut signals = TerminationSignals::new().map_err(|error| error.to_string())?;
    let launch_path = run_dir.join("launch.json");
    let ledger_path = run_dir.join("ledger.json");
    // Admission publishes this supervisor as queued, waits for a machine slot and rebases both durable
    // deadlines by the queue duration. The manifest the child reads is the rebased one.
    let admission = super::supervisor_admission::admit_supervisor(run_dir)?;
    let manifest: RunLaunchManifest = admission.manifest.clone();
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let platform = runtime_platform(&env);

    // Containment witness (b0d3c14f7d): a detached reader whose EOF proves every writer in the
    // bootstrap's group is gone. Only the detached group holds writers after spawn; reader
    // failure requests containment but neither that request nor the reader's disappearance
    // proves EOF (61d9f09187). The slot names this supervisor with the bootstrap's group, so a
    // queued contender cannot reclaim it just because the leader was already reaped.
    let witness = if platform == SupervisorRuntimePlatform::Posix && !cfg!(windows) {
        Some(start_containment_witness().await?)
    } else {
        None
    };

    let mut command = tokio::process::Command::new(executable);
    command
        .args(prefix)
        .arg("--child-bootstrap")
        .arg(run_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut bootstrap = match command.spawn() {
        Ok(bootstrap) => bootstrap,
        Err(error) => {
            admission.lease.release();
            return Err(error.to_string());
        }
    };
    let pid = bootstrap
        .id()
        .ok_or("child bootstrap did not receive a pid")?;
    let mut containment = ContainedBootstrap {
        pid: Some(pid),
        env: env.clone(),
    };
    // The pipe gate keeps the child idle until its lease ownership and ledger are durable: the
    // slot now belongs to this supervisor and its detached group, so the supervisor may die
    // without freeing the capacity its group still uses (upstream retainFor with the group).
    let retain_result = if witness.is_some() {
        admission.retain_for_supervisor_group(pid)
    } else {
        admission.retain_for_child(pid)
    };
    if let Err(error) = retain_result {
        admission.lease.release();
        return Err(error);
    }
    update_run_ledger(
        &ledger_path,
        &serde_json::Map::from_iter([
            ("childPid".into(), pid.into()),
            (
                "childProcessStart".into(),
                get_supervisor_process_start(pid).into(),
            ),
        ]),
    )
    .map_err(|error| error.to_string())?;
    let control = bootstrap
        .stdout
        .take()
        .ok_or("child bootstrap status pipe is unavailable")?;
    let mut release = bootstrap
        .stdin
        .take()
        .ok_or("child bootstrap release pipe is unavailable")?;
    release
        .write_all(b"1\n")
        .await
        .map_err(|error| error.to_string())?;
    release
        .shutdown()
        .await
        .map_err(|error| error.to_string())?;
    drop(release);

    let timed_out = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let expired = timed_out.clone();
    let grace = grace_slot();
    let term_grace = grace.clone();
    let term_env = env.clone();
    let model_pid = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(pid));
    let kill_pid = model_pid.clone();
    let (kill_finished, killed) = tokio::sync::oneshot::channel();
    let mut cancel_term =
        schedule_supervisor_deadline(manifest.hard_deadline_at, &env, wall_now, move || {
            expired.store(true, std::sync::atomic::Ordering::SeqCst);
            // Monotonic grace from the moment the deadline fired: a clock step cannot postpone
            // the kill (dfa940a211).
            let kill_env = term_env.clone();
            let kill_model = kill_pid.load(std::sync::atomic::Ordering::SeqCst);
            let kill_platform = runtime_platform(&kill_env);
            let kill_finished = kill_finished;
            GraceKill::arm(&term_grace, manifest.termination_grace_ms, move || {
                let target = if kill_platform == SupervisorRuntimePlatform::Posix {
                    pid
                } else {
                    kill_model
                };
                let result = if kill_platform == SupervisorRuntimePlatform::Win32 {
                    taskkill_tree(target, false, &kill_env)
                } else {
                    terminate_supervisor_child_hard(kill_platform, Some(target), false, &kill_env)
                };
                if let Err(error) = result {
                    maho_ext_api::diagnostic(&error.to_string());
                }
                if kill_finished.send(()).is_err() {
                    maho_ext_api::diagnostic("supervisor hard-kill receiver closed");
                }
            });
            let result = match runtime_platform(&term_env) {
                SupervisorRuntimePlatform::Posix => {
                    crate::worker::supervisor_process_identity::signal_supervisor_process_group(
                        pid, "SIGTERM", &term_env,
                    )
                }
                SupervisorRuntimePlatform::Win32 => {
                    record_supervisor_graceful_deadline(Some(pid), &term_env)
                }
            };
            if let Err(error) = result {
                maho_ext_api::diagnostic(&error.to_string());
            }
        })
        .map_err(|error| error.to_string())?;

    let read_status = async {
        let mut text = String::new();
        let mut lines = tokio::io::BufReader::new(control).lines();
        while let Some(line) = lines.next_line().await.map_err(|error| error.to_string())? {
            if let Ok(message) = serde_json::from_str::<serde_json::Value>(&line)
                && message["signal"] == "MODEL_PID"
                && let Some(pid) = message["code"]
                    .as_u64()
                    .and_then(|pid| u32::try_from(pid).ok())
            {
                model_pid.store(pid, std::sync::atomic::Ordering::SeqCst);
            }
            text.push_str(&line);
            text.push('\n');
        }
        Ok::<_, String>(text)
    };
    let (wrapper_exit, status_text) = tokio::select! {
        result = async { tokio::join!(bootstrap.wait(), read_status) } => result,
        signal = signals.receive() => return Err(format!("memory supervisor interrupted with {}", signal.map_err(|error| error.to_string())?)),
    };
    let status_text = status_text?;
    // Await the group's EOF before releasing the slot (b0d3c14f7d): the bootstrap can be reaped
    // while its POSIX group survives.
    let mut witness = witness;
    if let Some(witness) = witness.as_mut() {
        witness.wait_for_eof().await?;
    }
    cancel_term.cancel();
    GraceKill::cancel(&grace);
    let parsed = parse_supervisor_child_exit(&status_text);
    if platform == SupervisorRuntimePlatform::Win32
        && timed_out.load(std::sync::atomic::Ordering::SeqCst)
        && parsed.is_none()
    {
        killed.await.map_err(|error| error.to_string())?;
    }
    let wrapper_exit = exit_status(wrapper_exit.map_err(|error| error.to_string())?);
    containment.pid = None;
    let clock_now = read_supervisor_clock_now(&env, wall_now);
    let deadline_reached = timed_out.load(std::sync::atomic::Ordering::SeqCst)
        || (clock_now.is_finite() && clock_now >= manifest.hard_deadline_at);
    // If the pipe was lost after the atomic write, keep the model's recorded status, not the
    // bootstrap's exit code or the signal that ended the group (16cc79539c, da148eb298).
    let recorded_exit = if platform == SupervisorRuntimePlatform::Posix && parsed.is_none() {
        read_recorded_child_exit(run_dir, &manifest)
    } else {
        None
    };
    let child_exit = match parsed {
        Some(status) => ChildExit {
            code: status.code.map(|code| code as i32),
            signal: status.signal,
        },
        None => recorded_exit.unwrap_or(wrapper_exit),
    };
    let outcome = RunOutcome {
        version: 1,
        run_id: manifest.run_id.clone(),
        attempt: Some(manifest.attempt),
        finished_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        child_exit,
        timed_out: deadline_reached,
        recovered_from_worktree: None,
    };
    // Capacity is freed only now, after the child's completion is confirmed: a slot released earlier
    // would admit a second run while this one still writes the memory repository.
    admission.lease.release();
    super::run_outcome_publication::publish_run_outcome(run_dir, &manifest, &outcome, gate)?;
    unlink_run_artifact(&launch_path).map_err(|error| error.to_string())
}

/// A kernel EOF independent of stdio teardown: only the detached group has writers after spawn.
/// Reader failure requests containment, but neither that request nor the reader's disappearance
/// proves EOF (upstream `startContainmentWitness`, 61d9f09187).
struct ContainmentWitness {
    exit: tokio::task::JoinHandle<Result<std::process::ExitStatus, String>>,
}

async fn start_containment_witness() -> Result<ContainmentWitness, String> {
    let mut reader = tokio::process::Command::new("/bin/cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|error| error.to_string())?;
    let exit = tokio::spawn(async move {
        reader
            .wait()
            .await
            .map_err(|error| format!("containment witness wait failed: {error}"))
    });
    Ok(ContainmentWitness { exit })
}

impl ContainmentWitness {
    async fn wait_for_eof(&mut self) -> Result<(), String> {
        // The reader exits cleanly only on EOF (every writer closed). A kill signal or a
        // nonzero code means the witness died without EOF; the slot proof then falls back to
        // the recorded posix group, so surface the failure loudly rather than freeing early.
        let status = (&mut self.exit)
            .await
            .map_err(|error| error.to_string())??;
        if !status.success() {
            return Err(format!(
                "containment witness exited without EOF: {}",
                status
                    .code()
                    .map_or_else(|| "signal".to_string(), |code| code.to_string())
            ));
        }
        Ok(())
    }
}

/// Reads the model's durable exit record when the status pipe was lost (upstream
/// `readRecordedChildExit`, 16cc79539c): run/attempt must match and the shapes must be sane.
fn read_recorded_child_exit(run_dir: &Path, manifest: &RunLaunchManifest) -> Option<ChildExit> {
    let value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join(CHILD_EXIT_FILENAME)).ok()?)
            .ok()?;
    let exit = read_recorded_child_exit_value(&value, manifest)?;
    Some(exit)
}

fn read_recorded_child_exit_value(
    value: &serde_json::Value,
    manifest: &RunLaunchManifest,
) -> Option<ChildExit> {
    if value.get("version").and_then(serde_json::Value::as_u64) != Some(1)
        || value.get("runId").and_then(serde_json::Value::as_str) != Some(manifest.run_id.as_str())
        || value.get("attempt").and_then(serde_json::Value::as_u64)
            != Some(u64::from(manifest.attempt))
    {
        return None;
    }
    let code = value.get("code")?;
    let signal = value.get("signal")?;
    let code_ok = code.is_number() || code.is_null();
    let signal_ok = signal.is_string() || signal.is_null();
    if !code_ok || !signal_ok {
        return None;
    }
    Some(ChildExit {
        code: code.as_i64().and_then(|value| i32::try_from(value).ok()),
        signal: signal.as_str().map(str::to_owned),
    })
}

pub async fn run_entry(
    args: &[String],
    executable: &Path,
    prefix: &[String],
    gate: impl FnOnce(&Path, &mut dyn FnMut() -> Result<(), String>) -> Result<(), String>,
) -> Result<(), String> {
    if args.first().is_some_and(|arg| arg == "--memory-hook") {
        // Runtime commit validation, not JS packaging: the installed git hooks run the engine's own
        // executable, which validates the staged memory commit here and exits non-zero when it refuses.
        let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let code = memory_core::memfs::run_memory_hook(&args[1..], &cwd);
        return if code == 0 {
            Ok(())
        } else {
            Err(format!(
                "memory hook {} refused the commit",
                args.get(1).map(String::as_str).unwrap_or("")
            ))
        };
    }
    if args.first().is_some_and(|arg| arg == "--group-guard") {
        let leader_pid = args
            .get(1)
            .and_then(|raw| raw.parse::<u32>().ok())
            .ok_or("group guard leader pid is required")?;
        let env: BTreeMap<String, String> = std::env::vars().collect();
        super::supervisor_group_guard::run_group_guard(leader_pid, &env);
        return Ok(());
    }
    if args.first().is_some_and(|arg| arg == "--child-bootstrap") {
        let directory = args.get(1).ok_or("run directory is required")?;
        return run_child_bootstrap_with_entry(Path::new(directory), Some(executable), prefix)
            .await;
    }
    let directory = Path::new(args.first().ok_or("run directory is required")?);
    run_supervisor(directory, executable, prefix, |operation| {
        gate(directory, operation)
    })
    .await
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::run_artifacts::{RunKind, write_run_json_atomic};
    use super::*;

    fn fixture(root: &Path) -> RunLaunchManifest {
        let manifest = RunLaunchManifest {
            version: 1,
            run_id: "run".into(),
            attempt: 1,
            next_attempt: None,
            kind: RunKind::Facts,
            command: "/bin/sh".into(),
            args: vec![],
            cwd: root.to_string_lossy().into_owned(),
            env: BTreeMap::new(),
            hard_deadline_at: wall_now() + 60_000.0,
            queued_at: None,
            memory_root: Some(root.join("memory-root").to_string_lossy().into_owned()),
            max_concurrent_runs: None,
            termination_grace_ms: 100.0,
            max_output_bytes: 1024,
            stdout_path: root.join("stdout").to_string_lossy().into_owned(),
            stderr_path: root.join("stderr").to_string_lossy().into_owned(),
        };
        std::fs::write(&manifest.stdout_path, "")
            .unwrap_or_else(|error| panic!("stdout fixture: {error}"));
        std::fs::write(&manifest.stderr_path, "")
            .unwrap_or_else(|error| panic!("stderr fixture: {error}"));
        write_run_json_atomic(&root.join("launch.json"), &manifest, 0o600)
            .unwrap_or_else(|error| panic!("launch fixture: {error}"));
        write_run_json_atomic(
            &root.join("ledger.json"),
            &serde_json::json!({"version":1,"runId":"run"}),
            0o600,
        )
        .unwrap_or_else(|error| panic!("ledger fixture: {error}"));
        manifest
    }

    #[test]
    fn unreadable_or_expired_clock_counts_as_past_the_deadline() {
        assert!(reached_deadline(f64::NAN, 10.0));
        assert!(reached_deadline(10.0, 10.0));
        assert!(!reached_deadline(9.0, 10.0));
    }

    #[tokio::test]
    async fn release_handshake_records_identity_and_publishes_child_status() {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        let prefix = vec!["-c".into(), "read release; [ \"$release\" = 1 ] || exit 9; printf '%s\\n' '{\"code\":7,\"signal\":null}'".into()];
        run_supervisor(root.path(), Path::new("/bin/sh"), &prefix, |operation| {
            operation()
        })
        .await
        .unwrap();
        let outcome: RunOutcome = read_run_json(&root.path().join("outcome.json")).unwrap();
        assert_eq!(outcome.child_exit.code, Some(7));
        assert!(!outcome.timed_out);
        assert!(!root.path().join("launch.json").exists());
        let ledger: serde_json::Value = read_run_json(&root.path().join("ledger.json")).unwrap();
        assert_eq!(ledger["launching"], false);
        assert_eq!(ledger["pid"], std::process::id());
        assert!(ledger["childPid"].as_u64().is_some());
    }

    #[tokio::test]
    async fn absent_bootstrap_status_uses_wrapper_exit() {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        let prefix = vec!["-c".into(), "read release; exit 4".into()];
        run_supervisor(root.path(), Path::new("/bin/sh"), &prefix, |operation| {
            operation()
        })
        .await
        .unwrap();
        let outcome: RunOutcome = read_run_json(&root.path().join("outcome.json")).unwrap();
        assert_eq!(outcome.child_exit.code, Some(4));
    }

    #[tokio::test]
    async fn terminal_gate_failure_keeps_launch_and_does_not_publish() {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        let prefix = vec![
            "-c".into(),
            "read release; printf '%s\\n' '{\"code\":0,\"signal\":null}'".into(),
        ];
        let result = run_supervisor(root.path(), Path::new("/bin/sh"), &prefix, |_| {
            Err("gate unavailable".into())
        })
        .await;
        assert_eq!(result.unwrap_err(), "gate unavailable");
        assert!(root.path().join("launch.json").exists());
        assert!(!root.path().join("outcome.json").exists());
    }
    #[tokio::test]
    async fn entry_requires_directory_before_spawning_or_acquiring_gate() {
        assert_eq!(
            run_entry(&[], Path::new("unused"), &[], |_, _| panic!("no directory"))
                .await
                .unwrap_err(),
            "run directory is required"
        );
        assert_eq!(
            run_entry(
                &["--child-bootstrap".into()],
                Path::new("unused"),
                &[],
                |_, _| panic!("bootstrap never locks")
            )
            .await
            .unwrap_err(),
            "run directory is required"
        );
    }
}
