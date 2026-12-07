use crate::session_threads::spawn_timeout;
use portable_pty::ChildKiller;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc};
use std::time::Duration;

#[derive(Debug)]
struct Recorder(mpsc::Sender<()>);

impl ChildKiller for Recorder {
    fn kill(&mut self) -> std::io::Result<()> {
        self.0.send(()).map_err(std::io::Error::other)
    }

    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        Box::new(Self(self.0.clone()))
    }
}

#[test]
fn released_deadline_terminates_without_signalling() {
    let (tx, rx) = mpsc::channel();
    let guard = spawn_timeout(
        Duration::from_secs(60),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
        None,
        Box::new(Recorder(tx)),
    );
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        drop(guard);
        done_tx.send(()).unwrap();
    });

    done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
}

#[test]
fn detached_deadline_still_signals_running_child() {
    let (tx, rx) = mpsc::channel();
    let guard = spawn_timeout(
        Duration::from_millis(50),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
        None,
        Box::new(Recorder(tx)),
    );
    guard.detach();

    rx.recv_timeout(Duration::from_secs(5)).unwrap();
}
