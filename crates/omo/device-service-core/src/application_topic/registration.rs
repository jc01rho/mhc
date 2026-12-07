use std::fmt;
use std::fs::DirBuilder;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::inbox::{
    ApplicationTopicMessage, MalformedInboxLine, application_topic_inbox_path, inbox_size,
    is_application_topic, read_application_topic_inbox,
};

#[derive(Clone, Debug, PartialEq)]
pub enum ApplicationTopicEvent {
    Message(ApplicationTopicMessage),
    Malformed(MalformedInboxLine),
    ReadError(String),
}

#[derive(Debug)]
pub enum RegisterTopicError {
    InvalidTopic,
    Io(io::Error),
}

impl fmt::Display for RegisterTopicError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTopic => formatter.write_str("invalid application topic"),
            Self::Io(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for RegisterTopicError {}

impl From<io::Error> for RegisterTopicError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

type Listeners = Arc<Mutex<Vec<Sender<ApplicationTopicEvent>>>>;

pub struct ApplicationTopicRegistration {
    topic: String,
    last_seq: Arc<AtomicU64>,
    listeners: Listeners,
    stop: Option<Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

impl ApplicationTopicRegistration {
    pub fn topic(&self) -> &str {
        &self.topic
    }

    pub fn last_seq(&self) -> u64 {
        self.last_seq.load(Ordering::SeqCst)
    }

    pub fn subscribe(&self) -> io::Result<Receiver<ApplicationTopicEvent>> {
        if self.worker.is_none() {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "reader stopped"));
        }
        let (sender, receiver) = mpsc::channel();
        self.listeners
            .lock()
            .map_err(|_| io::Error::other("topic listeners poisoned"))?
            .push(sender);
        Ok(receiver)
    }

    pub fn stop(&mut self) -> io::Result<()> {
        let Some(worker) = self.worker.take() else {
            return Ok(());
        };
        drop(self.stop.take());
        worker
            .join()
            .map_err(|_| io::Error::other("topic reader panicked"))?;
        self.listeners
            .lock()
            .map_err(|_| io::Error::other("topic listeners poisoned"))?
            .clear();
        Ok(())
    }
}

impl Drop for ApplicationTopicRegistration {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            eprintln!("application topic reader cleanup failed: {error}");
        }
    }
}

fn publish(listeners: &Listeners, event: ApplicationTopicEvent) -> io::Result<()> {
    listeners
        .lock()
        .map_err(|_| io::Error::other("topic listeners poisoned"))?
        .retain(|listener| listener.send(event.clone()).is_ok());
    Ok(())
}

pub fn register_application_topic(
    state_dir: &Path,
    topic: &str,
    after_seq: u64,
) -> Result<
    (
        ApplicationTopicRegistration,
        Receiver<ApplicationTopicEvent>,
    ),
    RegisterTopicError,
> {
    if !is_application_topic(topic) {
        return Err(RegisterTopicError::InvalidTopic);
    }
    let path = application_topic_inbox_path(state_dir, topic);
    let inbox_dir = state_dir.join("machine").join("inbox");
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(inbox_dir)?;
    let (sender, receiver) = mpsc::channel();
    let listeners = Arc::new(Mutex::new(vec![sender]));
    let last_seq = Arc::new(AtomicU64::new(after_seq));
    let (stop, stopped) = mpsc::channel();
    let worker_listeners = Arc::clone(&listeners);
    let worker_seq = Arc::clone(&last_seq);
    let worker = thread::spawn(move || {
        let mut offset = 0;
        let read_once = |offset: &mut u64| -> io::Result<()> {
            if inbox_size(&path)?.is_some_and(|size| size < *offset) {
                *offset = 0;
            }
            let read = read_application_topic_inbox(&path, *offset)?;
            *offset = read.next_offset;
            for malformed in read.malformed {
                publish(
                    &worker_listeners,
                    ApplicationTopicEvent::Malformed(malformed),
                )?;
            }
            for message in read.messages {
                if message.seq <= worker_seq.load(Ordering::SeqCst) {
                    continue;
                }
                worker_seq.store(message.seq, Ordering::SeqCst);
                publish(&worker_listeners, ApplicationTopicEvent::Message(message))?;
            }
            Ok(())
        };
        loop {
            if let Err(error) = read_once(&mut offset) {
                if let Err(publish_error) = publish(
                    &worker_listeners,
                    ApplicationTopicEvent::ReadError(error.to_string()),
                ) {
                    eprintln!("application topic reader could not report error: {publish_error}");
                }
                break;
            }
            match stopped.recv_timeout(Duration::from_secs(1)) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    });
    Ok((
        ApplicationTopicRegistration {
            topic: topic.to_owned(),
            last_seq,
            listeners,
            stop: Some(stop),
            worker: Some(worker),
        },
        receiver,
    ))
}
