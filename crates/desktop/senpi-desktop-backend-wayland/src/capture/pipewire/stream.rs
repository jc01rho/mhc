//! One frame from a ScreenCast PipeWire node: connect over the portal's
//! remote fd, negotiate a packed RGB format, copy the first buffer, quit.
//! Everything PipeWire calls back into lives in one heap `Grab` that
//! outlives the main loop run.

use std::ffi::{c_char, c_int, c_void, CStr};
use std::os::fd::{IntoRawFd, OwnedFd};
use std::ptr;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use image::RgbaImage;

use super::ffi::{
    PwBuffer, PwMainLoop, PwStream, PwStreamEvents, SpaCallbacks, SpaHook, SpaPod,
    PW_STREAM_FLAG_AUTOCONNECT, PW_STREAM_FLAG_MAP_BUFFERS, PW_STREAM_STATE_ERROR,
    PW_VERSION_STREAM_EVENTS, SPA_DIRECTION_INPUT, SPA_PARAM_FORMAT,
};
use super::lib::PipeWire;
use super::pixels::to_rgba;
use super::pod::{enum_format, parse_format, Negotiated};

const STREAM_PROPERTIES: &CStr = c"media.type=Video media.category=Capture media.role=Screen";

// Public pw_loop and SPA loop-control ABI from PipeWire 1.x.
#[repr(C)]
struct LoopLayout {
    system: *mut c_void,
    loop_: *mut c_void,
    control: *mut LoopControl,
}

#[repr(C)]
struct LoopControl {
    type_: *const c_char,
    version: u32,
    callbacks: SpaCallbacks,
}

#[repr(C)]
struct LoopControlMethods {
    version: u32,
    get_fd: Option<unsafe extern "C" fn()>,
    add_hook: Option<unsafe extern "C" fn()>,
    enter: Option<unsafe extern "C" fn(*mut c_void)>,
    leave: Option<unsafe extern "C" fn(*mut c_void)>,
}

struct LoopEntry {
    data: *mut c_void,
    leave: unsafe extern "C" fn(*mut c_void),
}

impl Drop for LoopEntry {
    fn drop(&mut self) {
        // SAFETY: entry and leave run on the capture thread while the loop is alive.
        unsafe { (self.leave)(self.data) };
    }
}

unsafe fn enter_loop(loop_: *mut super::ffi::PwLoop) -> Result<LoopEntry, String> {
    // SAFETY: the caller provides PipeWire's live loop; these repr(C) prefixes
    // match pw_loop and spa_loop_control in the PipeWire 1.x headers.
    unsafe {
        if loop_.is_null() {
            return Err("PipeWire loop control is unavailable".to_owned());
        }
        let control = (*loop_.cast::<LoopLayout>()).control;
        if control.is_null() || (*control).callbacks.funcs.is_null() {
            return Err("PipeWire loop control is unavailable".to_owned());
        }
        let callbacks = &(*control).callbacks;
        let methods = &*callbacks.funcs.cast::<LoopControlMethods>();
        let (Some(enter), Some(leave)) = (methods.enter, methods.leave) else {
            return Err("PipeWire loop control is unavailable".to_owned());
        };
        enter(callbacks.data);
        Ok(LoopEntry {
            data: callbacks.data,
            leave,
        })
    }
}

struct WatchDeadline {
    timeout: Duration,
    retry: Duration,
}

impl WatchDeadline {
    const FIRST_FRAME: Self = Self {
        timeout: Duration::from_secs(5),
        retry: Duration::from_millis(10),
    };
}

fn watch_first_frame(
    deadline: WatchDeadline,
    waiting: &mpsc::Receiver<()>,
    quit: impl Fn(),
) -> bool {
    match waiting.recv_timeout(deadline.timeout) {
        Ok(()) | Err(RecvTimeoutError::Disconnected) => false,
        Err(RecvTimeoutError::Timeout) => loop {
            quit();
            match waiting.recv_timeout(deadline.retry) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => return true,
                Err(RecvTimeoutError::Timeout) => {}
            }
        },
    }
}

struct Grab {
    pipewire: &'static PipeWire,
    main_loop: *mut PwMainLoop,
    stream: *mut PwStream,
    format: Option<Negotiated>,
    result: Option<Result<RgbaImage, String>>,
}

impl Grab {
    fn finish(&mut self, result: Result<RgbaImage, String>) {
        if self.result.is_none() {
            self.result = Some(result);
            // SAFETY: `main_loop` is alive for the whole run that invokes callbacks.
            unsafe { (self.pipewire.main_loop_quit)(self.main_loop) };
        }
    }

    /// Copies the first mapped buffer; `Ok(false)` waits for another one.
    fn take_frame(&mut self, buffer: *mut PwBuffer) -> Result<bool, String> {
        let format = self.format.ok_or("PipeWire sent a frame before a format")?;
        // SAFETY: PipeWire returns a valid `pw_buffer` from `dequeue` with a
        // `spa_buffer` whose `datas` array has `n_datas` entries.
        let data = unsafe {
            let spa = (*buffer).buffer;
            if spa.is_null() || (*spa).n_datas == 0 {
                return Ok(false);
            }
            &*(*spa).datas
        };
        if data.data.is_null() || data.chunk.is_null() {
            return Err("PipeWire frame buffer is not memory-mapped (MAP_BUFFERS)".to_owned());
        }
        // SAFETY: `chunk` is non-null and valid while the buffer is dequeued.
        let chunk = unsafe { &*data.chunk };
        let stride = usize::try_from(chunk.stride)
            .map_err(|_| format!("unsupported stride {}", chunk.stride))?;
        let maxsize = data.maxsize as usize;
        let offset = (chunk.offset as usize) % maxsize.max(1);
        let size = (chunk.size as usize).min(maxsize.saturating_sub(offset));
        if size == 0 {
            return Ok(false);
        }
        // SAFETY: with MAP_BUFFERS `data` maps `maxsize` bytes, and
        // `offset + size <= maxsize` by the clamps above.
        let bytes = unsafe { std::slice::from_raw_parts(data.data.cast::<u8>().add(offset), size) };
        self.finish(to_rgba(format, bytes, stride));
        Ok(true)
    }
}

unsafe extern "C" fn on_state(data: *mut c_void, _old: c_int, state: c_int, error: *const c_char) {
    // SAFETY: `data` is the `Grab` registered with the listener.
    let grab = unsafe { &mut *data.cast::<Grab>() };
    if state == PW_STREAM_STATE_ERROR {
        let reason = if error.is_null() {
            "unknown error".to_owned()
        } else {
            // SAFETY: PipeWire passes a NUL-terminated message or null.
            unsafe { CStr::from_ptr(error) }
                .to_string_lossy()
                .into_owned()
        };
        grab.finish(Err(format!("PipeWire stream error: {reason}")));
    }
}

unsafe extern "C" fn on_param(data: *mut c_void, id: u32, param: *const SpaPod) {
    // SAFETY: `data` is the registered `Grab`.
    let grab = unsafe { &mut *data.cast::<Grab>() };
    if id != SPA_PARAM_FORMAT || param.is_null() {
        return;
    }
    // SAFETY: a spa_pod starts with its u32 body size; the whole pod is that
    // plus the 8-byte header, valid for the duration of the callback.
    let pod = unsafe {
        let size = ptr::read_unaligned(param.cast::<u32>()) as usize;
        std::slice::from_raw_parts(param.cast::<u8>(), size + 8)
    };
    match parse_format(pod) {
        Some(format) => grab.format = Some(format),
        None => grab.finish(Err(
            "PipeWire negotiated a format this capture cannot read".to_owned()
        )),
    }
}

unsafe extern "C" fn on_process(data: *mut c_void) {
    // SAFETY: `data` is the registered `Grab`.
    let grab = unsafe { &mut *data.cast::<Grab>() };
    // SAFETY: `stream` is alive while the loop runs.
    let buffer = unsafe { (grab.pipewire.stream_dequeue_buffer)(grab.stream) };
    if buffer.is_null() {
        return;
    }
    if let Err(message) = grab.take_frame(buffer) {
        grab.finish(Err(message));
    }
    // SAFETY: returns the buffer dequeued above to the same stream.
    unsafe { (grab.pipewire.stream_queue_buffer)(grab.stream, buffer) };
}

static EVENTS: PwStreamEvents = PwStreamEvents {
    version: PW_VERSION_STREAM_EVENTS,
    destroy: None,
    state_changed: Some(on_state),
    control_info: None,
    io_changed: None,
    param_changed: Some(on_param),
    add_buffer: None,
    remove_buffer: None,
    process: Some(on_process),
    drained: None,
    command: None,
    trigger_done: None,
};

pub fn grab_frame(
    pipewire: &'static PipeWire,
    node: u32,
    fd: OwnedFd,
) -> Result<RgbaImage, String> {
    // SAFETY: libpipewire's lifecycle order (loop, context, core, stream;
    // torn down in the opposite order) with each pointer null-checked first.
    // `run_stream` boxes the callback state and hook so their addresses are
    // fixed while PipeWire holds them and destroys the stream before either drops.
    unsafe {
        let main_loop = (pipewire.main_loop_new)(ptr::null());
        if main_loop.is_null() {
            return Err("pw_main_loop_new failed".to_owned());
        }
        let context =
            (pipewire.context_new)((pipewire.main_loop_get_loop)(main_loop), ptr::null_mut(), 0);
        let outcome = if context.is_null() {
            Err("pw_context_new failed".to_owned())
        } else {
            let core = (pipewire.context_connect_fd)(context, fd.into_raw_fd(), ptr::null_mut(), 0);
            let outcome = if core.is_null() {
                Err("PipeWire refused the portal remote".to_owned())
            } else {
                let outcome = run_stream(pipewire, main_loop, core, node);
                (pipewire.core_disconnect)(core);
                outcome
            };
            (pipewire.context_destroy)(context);
            outcome
        };
        (pipewire.main_loop_destroy)(main_loop);
        outcome
    }
}

/// # Safety
/// `main_loop` and `core` are live libpipewire objects of the calling thread.
unsafe fn run_stream(
    pipewire: &'static PipeWire,
    main_loop: *mut PwMainLoop,
    core: *mut super::ffi::PwCore,
    node: u32,
) -> Result<RgbaImage, String> {
    // SAFETY: see `grab_frame`; the stream is destroyed before `grab` and
    // `hook` drop at the end of this function.
    unsafe {
        let properties = (pipewire.properties_new_string)(STREAM_PROPERTIES.as_ptr());
        let stream = (pipewire.stream_new)(core, c"senpi-desktop-capture".as_ptr(), properties);
        if stream.is_null() {
            return Err("pw_stream_new failed".to_owned());
        }
        let mut grab = Box::new(Grab {
            pipewire,
            main_loop,
            stream,
            format: None,
            result: None,
        });
        let mut hook = Box::new(SpaHook::zeroed());
        let grab_ptr: *mut Grab = &mut *grab;
        (pipewire.stream_add_listener)(stream, &mut *hook, &EVENTS, grab_ptr.cast());
        let format = enum_format();
        let mut params = [format.as_ptr().cast::<SpaPod>()];
        let flags = PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS;
        let connected = (pipewire.stream_connect)(
            stream,
            SPA_DIRECTION_INPUT,
            node,
            flags,
            params.as_mut_ptr(),
            1,
        );
        if connected < 0 {
            (pipewire.stream_destroy)(stream);
            return Err(format!("pw_stream_connect failed ({connected})"));
        }
        if let Some(outcome) = grab.result.take() {
            (pipewire.stream_destroy)(stream);
            return outcome;
        }
        let entered = match enter_loop((pipewire.main_loop_get_loop)(main_loop)) {
            Ok(entered) => entered,
            Err(error) => {
                (pipewire.stream_destroy)(stream);
                return Err(error);
            }
        };
        let (stop, waiting) = mpsc::channel::<()>();
        let quit = pipewire.main_loop_quit;
        let loop_address = main_loop as usize;
        let watchdog = match std::thread::Builder::new()
            .name("pw-first-frame".into())
            .spawn(move || {
                watch_first_frame(WatchDeadline::FIRST_FRAME, &waiting, || {
                    // This thread is joined before `pw_main_loop_destroy` runs, and
                    // the capture thread entered the loop first, so PipeWire queues
                    // the stop onto that loop instead of running it here.
                    quit(loop_address as *mut PwMainLoop);
                })
            }) {
            Ok(watchdog) => watchdog,
            Err(error) => {
                drop(entered);
                (pipewire.stream_destroy)(stream);
                return Err(format!("PipeWire first-frame watchdog: {error}"));
            }
        };
        (pipewire.main_loop_run)(main_loop);
        drop(stop);
        let joined = watchdog.join();
        drop(entered);
        (pipewire.stream_destroy)(stream);
        drop(hook);
        let timed_out = joined.map_err(|_| "PipeWire first-frame watchdog panicked".to_owned())?;
        grab.result.take().unwrap_or_else(|| {
            if timed_out {
                Err(format!(
                    "PipeWire produced no frame within {}s (capture timeout)",
                    WatchDeadline::FIRST_FRAME.timeout.as_secs()
                ))
            } else {
                Err("PipeWire stream ended before producing a frame".to_owned())
            }
        })
    }
}

#[cfg(test)]
#[path = "stream_fake_tests.rs"]
mod stream_fake_tests;

#[cfg(test)]
mod deadline_tests {
    use super::{watch_first_frame, WatchDeadline};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{mpsc, Mutex};
    use std::time::Duration;

    #[test]
    fn a_stream_that_finishes_before_the_deadline_never_quits_the_loop() {
        let (stop, waiting) = mpsc::channel::<()>();
        drop(stop);
        let quits = AtomicUsize::new(0);

        let deadline = WatchDeadline {
            timeout: Duration::from_secs(5),
            retry: Duration::from_millis(5),
        };
        let timed_out = watch_first_frame(deadline, &waiting, || {
            quits.fetch_add(1, Ordering::SeqCst);
        });

        assert!(!timed_out, "a finished stream is not a timeout");
        assert_eq!(quits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_quit_lost_before_the_loop_runs_is_retried_until_the_loop_stops() {
        let (stop, waiting) = mpsc::channel::<()>();
        let stop = Mutex::new(Some(stop));
        let quits = AtomicUsize::new(0);

        let deadline = WatchDeadline {
            timeout: Duration::from_millis(20),
            retry: Duration::from_millis(5),
        };
        let timed_out = watch_first_frame(deadline, &waiting, || {
            // The first two quits are the ones libpipewire drops when the main
            // loop has not marked itself running yet.
            if quits.fetch_add(1, Ordering::SeqCst) == 2 {
                drop(stop.lock().expect("test holds the sender").take());
            }
        });

        assert!(timed_out, "no frame means a reported timeout");
        assert_eq!(
            quits.load(Ordering::SeqCst),
            3,
            "quits are retried until the loop actually stops"
        );
    }

    #[test]
    fn timeout_quit_finishes_when_loop_signals_stop() {
        let (stop, waiting) = mpsc::channel::<()>();
        let (quit, quit_seen) = mpsc::channel::<()>();
        let (finished, result) = mpsc::channel::<bool>();
        let watchdog = std::thread::spawn(move || {
            let deadline = WatchDeadline {
                timeout: Duration::from_millis(20),
                retry: Duration::from_secs(5),
            };
            let timed_out = watch_first_frame(deadline, &waiting, || {
                quit.send(()).expect("test receives the quit event");
            });
            finished
                .send(timed_out)
                .expect("test receives the watchdog result");
        });

        quit_seen
            .recv_timeout(Duration::from_secs(2))
            .expect("deadline must trigger loop termination");
        drop(stop);
        assert!(result
            .recv_timeout(Duration::from_secs(2))
            .expect("watchdog must stop after loop termination"));
        watchdog.join().expect("watchdog thread must join");
        assert!(matches!(
            quit_seen.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
    }
}
