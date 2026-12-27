//! Control channel that holds Cargo runtime execution until validation.

use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::io::Write as _;
#[cfg(unix)]
use std::net::Shutdown;
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
#[cfg(unix)]
use std::thread::JoinHandle;
#[cfg(unix)]
use std::time::{Duration, SystemTime};

#[cfg(unix)]
struct CaptureState {
    released: bool,
    streams: Vec<UnixStream>,
}

#[cfg(unix)]
pub(super) struct CaptureControl {
    dir: PathBuf,
    socket: PathBuf,
    state: Arc<Mutex<CaptureState>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

#[cfg(unix)]
impl CaptureControl {
    pub(super) fn start() -> io::Result<Self> {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let dir = platform::fs::temporary_root()?.join(format!(
            "crabinary-capture-{}-{nanos}",
            platform::process::current_process_id()
        ));
        fs::create_dir(&dir)?;
        platform::fs::make_directory_private(&dir)?;
        let socket = dir.join("control.sock");
        let listener = UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        let state = Arc::new(Mutex::new(CaptureState {
            released: false,
            streams: Vec::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let state = Arc::clone(&state);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || accept_capture_connections(&listener, &state, &stop))
        };
        Ok(Self {
            dir,
            socket,
            state,
            stop,
            thread: Some(thread),
        })
    }

    pub(super) fn socket_path(&self) -> &Path {
        &self.socket
    }

    pub(super) fn release(&self) {
        let mut state = lock_state(&self.state);
        state.released = true;
        for mut stream in state.streams.drain(..) {
            let _ = stream.write_all(b"1");
        }
    }
}

#[cfg(unix)]
impl Drop for CaptureControl {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        shutdown_streams(&self.state);
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(unix)]
fn lock_state(state: &Mutex<CaptureState>) -> MutexGuard<'_, CaptureState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(unix)]
fn shutdown_streams(state: &Mutex<CaptureState>) {
    let mut state = lock_state(state);
    for stream in state.streams.drain(..) {
        let _ = stream.shutdown(Shutdown::Both);
    }
}

#[cfg(unix)]
fn accept_capture_connections(
    listener: &UnixListener,
    state: &Arc<Mutex<CaptureState>>,
    stop: &Arc<AtomicBool>,
) {
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => accept_one(stream, state),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(2)),
        }
    }
}

#[cfg(unix)]
fn accept_one(mut stream: UnixStream, state: &Arc<Mutex<CaptureState>>) {
    let mut state = lock_state(state);
    if state.released {
        let _ = stream.write_all(b"1");
    } else {
        state.streams.push(stream);
    }
}

#[cfg(not(unix))]
pub(super) struct CaptureControl {
    socket: PathBuf,
}

#[cfg(not(unix))]
impl CaptureControl {
    pub(super) fn start() -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "capture control requires Unix sockets",
        ))
    }

    pub(super) fn socket_path(&self) -> &Path {
        &self.socket
    }

    pub(super) fn release(&self) {}
}
