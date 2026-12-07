use std::cell::RefCell;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use maho_tui::terminal::{
    ProcessIo, ProcessTerminal, ProcessTerminalOptions, Terminal, TerminalError, TerminalIo,
};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

const CHILD_ENV: &str = "MAHO_TUI_PTY_TEST_CHILD";
const FIRST_CHUNK: &[u8] = b"\x1b[200~hello\x1b[20";

struct ObservedIo {
    inner: ProcessIo,
    received: Vec<u8>,
    acknowledged: bool,
}

impl TerminalIo for ObservedIo {
    fn write(&mut self, data: &str) {
        self.inner.write(data);
    }
    fn is_raw(&self) -> bool {
        self.inner.is_raw()
    }
    fn set_raw_mode(&mut self, raw: bool) -> Result<(), TerminalError> {
        self.inner.set_raw_mode(raw)
    }
    fn size(&self) -> Option<(u16, u16)> {
        self.inner.size()
    }
    fn read_input(&mut self, timeout_ms: u64) -> Result<Option<Vec<u8>>, TerminalError> {
        let Some(bytes) = self.inner.read_input(timeout_ms)? else {
            return Err(TerminalError::new("PTY input event timed out"));
        };
        if !self.acknowledged {
            self.received.extend_from_slice(&bytes);
            if self.received.len() >= FIRST_CHUNK.len() {
                assert_eq!(self.received.as_slice(), FIRST_CHUNK);
                self.acknowledged = true;
                println!("PTY_FIRST_READ");
                std::io::stdout().flush().expect("flush read event");
            }
        }
        Ok(Some(bytes))
    }
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        match self.0.try_wait() {
            Ok(Some(_)) => {}
            Ok(None) => {
                if let Err(error) = self.0.kill() {
                    eprintln!("could not stop PTY child: {error}");
                }
                if let Err(error) = self.0.wait() {
                    eprintln!("could not reap PTY child: {error}");
                }
            }
            Err(error) => eprintln!("could not inspect PTY child: {error}"),
        }
    }
}

fn await_marker(receiver: &Receiver<String>, marker: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut output = String::new();
    loop {
        let line = receiver
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|error| panic!("missing PTY event {marker}: {error}\n{output}"));
        if line.contains(marker) {
            return;
        }
        output.push_str(&line);
        assert!(
            !line.contains("PTY_EOF"),
            "PTY closed before {marker}\n{output}"
        );
    }
}

fn run_child() {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&events);
    let mut terminal = ProcessTerminal::new(ProcessTerminalOptions {
        io: Some(Box::new(ObservedIo {
            inner: ProcessIo,
            received: Vec::new(),
            acknowledged: false,
        })),
        ..ProcessTerminalOptions::default()
    });
    terminal.start(
        Box::new(move |data| sink.borrow_mut().push(data.to_string())),
        Box::new(|| {}),
    );
    println!("PTY_READY");
    std::io::stdout().flush().expect("flush ready event");
    while events.borrow().last().is_none_or(|event| event != "z") {
        terminal.pump(5_000).expect("read PTY input");
    }
    terminal.stop().expect("restore terminal");
    assert_eq!(*events.borrow(), ["\x1b[200~hello\x1b[201~", "z"]);
    println!("PTY_RESULT_OK");
}

#[test]
fn delivers_a_split_paste_and_following_key_through_a_real_pty() {
    if std::env::var_os(CHILD_ENV).is_some() {
        run_child();
        return;
    }

    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)
        .expect("open PTY master");
    grantpt(&master).expect("grant PTY slave");
    unlockpt(&master).expect("unlock PTY slave");
    let name = ptsname(&master, Vec::new()).expect("get PTY slave path");
    let slave = OpenOptions::new()
        .read(true)
        .write(true)
        .open(Path::new(OsStr::from_bytes(name.as_bytes())))
        .expect("open PTY slave");
    let mut child = ChildGuard(
        Command::new(std::env::current_exe().expect("current test executable"))
            .args([
                "--exact",
                "terminal_pty::delivers_a_split_paste_and_following_key_through_a_real_pty",
                "--nocapture",
            ])
            .env(CHILD_ENV, "1")
            .env("PI_TUI_KEYBOARD_PROTOCOL", "off")
            .env_remove("TMUX")
            .stdin(Stdio::from(slave.try_clone().expect("clone PTY stdin")))
            .stdout(Stdio::from(slave.try_clone().expect("clone PTY stdout")))
            .stderr(Stdio::from(slave.try_clone().expect("clone PTY stderr")))
            .spawn()
            .expect("spawn PTY child"),
    );
    drop(slave);

    let mut master = File::from(master);
    let reader = master.try_clone().expect("clone PTY master");
    let (sender, receiver) = mpsc::channel();
    let reader_thread = std::thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    if sender.send(line).is_err() {
                        return;
                    }
                }
                Err(error) if error.raw_os_error() == Some(5) => break,
                Err(error) => {
                    eprintln!("PTY reader failed: {error}");
                    break;
                }
            }
        }
        if sender.send("PTY_EOF".to_string()).is_err() {
            eprintln!("PTY event receiver closed before EOF");
        }
    });

    await_marker(&receiver, "PTY_READY");
    master
        .write_all(FIRST_CHUNK)
        .expect("write first paste chunk");
    await_marker(&receiver, "PTY_FIRST_READ");
    master.write_all(b"1~z").expect("write final paste chunk");
    await_marker(&receiver, "PTY_RESULT_OK");
    await_marker(&receiver, "PTY_EOF");
    assert!(child.0.wait().expect("wait for PTY child").success());
    reader_thread.join().expect("join PTY reader");
}
