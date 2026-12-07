#![cfg(unix)]
use maho_ext_api::{AbortSignal, ExecOptions};
use maho_ext_host::exec::exec_command;
use std::{path::Path, time::Duration};

#[tokio::test]
async fn captures_output_and_nonzero_exit() {
    let result = exec_command(
        "sh",
        &["-c".into(), "printf out; printf err >&2; exit 3".into()],
        Path::new("/tmp"),
        Default::default(),
    )
    .await;
    assert_eq!(
        (
            result.stdout.as_str(),
            result.stderr.as_str(),
            result.code,
            result.killed
        ),
        ("out", "err", 3, false)
    );
}

#[tokio::test]
async fn pre_aborted_exec_reports_termination() {
    let signal = AbortSignal::default();
    signal.abort();
    let result = exec_command(
        "sh",
        &["-c".into(), "while :; do :; done".into()],
        Path::new("/tmp"),
        ExecOptions {
            signal: Some(signal),
            ..Default::default()
        },
    )
    .await;
    assert!(result.killed);
}

#[tokio::test]
async fn quiet_inherited_pipe_releases_after_exit_idle_grace() {
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        exec_command(
            "sh",
            &["-c".into(), "sleep 60 & printf '%s' $!".into()],
            Path::new("/tmp"),
            Default::default(),
        ),
    )
    .await
    .expect("inherited pipe must not hold execution open");
    let pid = result.stdout.parse::<i32>().expect("background process id");
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid),
        nix::sys::signal::Signal::SIGKILL,
    )
    .expect("terminate inherited pipe owner");
    assert_eq!(result.code, 0);
    assert!(!result.killed);
}

#[tokio::test]
async fn timeout_terminates_running_process() {
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        exec_command(
            "sh",
            &["-c".into(), "while :; do :; done".into()],
            Path::new("/tmp"),
            ExecOptions {
                timeout_ms: Some(50),
                ..Default::default()
            },
        ),
    )
    .await
    .expect("timeout must terminate the process");
    assert!(result.killed);
}

async fn assert_descendant_terminated_on_cancel(drop_future: bool) {
    use std::io::Read;
    use std::net::{Shutdown, TcpListener, TcpStream};

    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind readiness listener");
    let address = listener.local_addr().expect("read listener address");
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
    let server = std::thread::spawn(move || {
        let Ok((mut socket, _)) = listener.accept() else {
            return;
        };
        let mut byte = [0];
        if socket.read_exact(&mut byte).is_err() {
            return;
        }
        let Ok(control) = socket.try_clone() else {
            return;
        };
        if ready_tx.send((byte, control)).is_err() {
            return;
        }
        let _ = closed_tx.send(socket.read(&mut byte));
    });

    let signal = AbortSignal::default();
    let child_signal = signal.clone();
    let script = format!(
        "bash -c 'trap \"\" TERM; exec 3<>/dev/tcp/127.0.0.1/{}; printf x >&3; read -r ignored <&3' & wait",
        address.port()
    );
    let mut task = tokio::spawn(async move {
        exec_command(
            "sh",
            &["-c".into(), script],
            Path::new("/tmp"),
            ExecOptions {
                signal: Some(child_signal),
                ..Default::default()
            },
        )
        .await
    });
    let ready = tokio::time::timeout(Duration::from_secs(5), ready_rx).await;
    let (byte, control) = match ready {
        Ok(Ok(ready)) => ready,
        _ => {
            signal.abort();
            let _ = TcpStream::connect(address).and_then(|socket| socket.shutdown(Shutdown::Both));
            if tokio::time::timeout(Duration::from_secs(5), &mut task)
                .await
                .is_err()
            {
                task.abort();
                let _ = task.await;
            }
            let _ = server.join();
            panic!("descendant did not signal readiness");
        }
    };
    if drop_future {
        task.abort();
    } else {
        signal.abort();
    }
    let result = tokio::time::timeout(Duration::from_secs(5), &mut task).await;
    let closed = tokio::time::timeout(Duration::from_secs(5), closed_rx).await;
    let _ = control.shutdown(Shutdown::Both);
    if result.is_err() {
        task.abort();
        let _ = task.await;
    }
    assert!(server.join().is_ok());
    assert_eq!(byte, *b"x");
    if drop_future {
        assert!(
            result
                .expect("exec timed out")
                .expect_err("exec task was not cancelled")
                .is_cancelled()
        );
    } else {
        assert!(result.expect("exec timed out").expect("exec task").killed);
    }
    assert!(matches!(closed, Ok(Ok(Ok(0)))));
}

#[tokio::test]
async fn abort_terminates_descendant_that_ignores_sigterm() {
    assert_descendant_terminated_on_cancel(false).await;
}

#[tokio::test]
async fn dropping_exec_future_terminates_descendant() {
    assert_descendant_terminated_on_cancel(true).await;
}
