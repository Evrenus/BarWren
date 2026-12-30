//! Copies the output of the job to our own output, unchanged and without delay.

use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, RawHandle};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use barwren_protocol::Progress;
use tokio::sync::watch;
use windows_sys::Win32::Foundation::{
    CompareObjectHandles, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
};

use super::Event;
use crate::progress::{Parser, Stream};

const CHUNK_BYTES: usize = 64 * 1024;
const QUEUED_CHUNKS: usize = 32;
/// A pause after which an unfinished line is taken as it is.
const SETTLE_AFTER: Duration = Duration::from_millis(200);

/// Our own output streams.
pub struct Outputs {
    stdout: Option<File>,
    stderr: Option<File>,
    /// Both lead to the same place, for example after `2>&1`. The job then gets one pipe for both,
    /// because two pipes would mix up the order of its output.
    shared: bool,
}

impl Outputs {
    /// Also stops children from inheriting our own handles. A background process would otherwise
    /// keep the caller's pipe open, and the caller would wait for it.
    pub fn prepare() -> Self {
        let (stdin, stdout, stderr) = (io::stdin(), io::stdout(), io::stderr());
        let shared = (stdout.is_terminal() && stderr.is_terminal())
            || same_object(stdout.as_raw_handle(), stderr.as_raw_handle());
        for handle in [
            stdin.as_raw_handle(),
            stdout.as_raw_handle(),
            stderr.as_raw_handle(),
        ] {
            if is_usable(handle) {
                // SAFETY: the standard handle is open for the whole life of the process. `std`
                // makes its own inheritable copy of stdin for the child.
                unsafe { SetHandleInformation(handle as _, HANDLE_FLAG_INHERIT, 0) };
            }
        }
        Self {
            stdout: duplicate(stdout.as_handle()),
            stderr: duplicate(stderr.as_handle()),
            shared,
        }
    }

    /// Starts the job with piped output.
    pub fn spawn(self, mut command: Command) -> io::Result<(Child, Vec<Source>)> {
        if self.shared {
            let (reader, writer) = io::pipe()?;
            command.stdout(writer.try_clone()?).stderr(writer);
            let child = command.spawn()?;
            // `command` still holds the write ends. End of file needs them closed.
            drop(command);
            let source = Source::new(Stream::Stdout, reader, self.stdout);
            return Ok((child, vec![source]));
        }
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let mut sources = Vec::new();
        if let Some(reader) = child.stdout.take() {
            sources.push(Source::new(Stream::Stdout, reader, self.stdout));
        }
        if let Some(reader) = child.stderr.take() {
            sources.push(Source::new(Stream::Stderr, reader, self.stderr));
        }
        Ok((child, sources))
    }
}

fn is_usable(handle: RawHandle) -> bool {
    !handle.is_null() && handle as isize != INVALID_HANDLE_VALUE as isize
}

fn same_object(a: RawHandle, b: RawHandle) -> bool {
    // SAFETY: both handles are open.
    is_usable(a) && is_usable(b) && unsafe { CompareObjectHandles(a as _, b as _) } != 0
}

/// `File` writes raw bytes, while `io::Stdout` buffers lines and rejects some bytes on a console.
fn duplicate(handle: BorrowedHandle<'_>) -> Option<File> {
    if !is_usable(handle.as_raw_handle()) {
        return None;
    }
    handle.try_clone_to_owned().ok().map(File::from)
}

/// One output pipe of the job and where it goes.
pub struct Source {
    stream: Stream,
    reader: Box<dyn Read + Send>,
    target: Option<File>,
}

impl Source {
    fn new(stream: Stream, reader: impl Read + Send + 'static, target: Option<File>) -> Self {
        Self {
            stream,
            reader: Box::new(reader),
            target,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PumpState {
    /// Waits for output since this moment.
    Reading(Instant),
    /// Our own reader has not taken the output yet.
    Writing,
    Closed,
}

/// Watches one copying thread.
pub struct Pump(Arc<Mutex<PumpState>>);

impl Pump {
    /// Copies until the pipe or our own output closes, then sends [`Event::OutputClosed`].
    pub fn start(source: Source, tap: Tap, events: Sender<Event>) -> io::Result<Self> {
        let state = Arc::new(Mutex::new(PumpState::Reading(Instant::now())));
        let pump = Self(Arc::clone(&state));
        thread::Builder::new()
            .name("output".into())
            .spawn(move || {
                copy(source, &tap, &state);
                *lock(&state) = PumpState::Closed;
                let _ = events.send(Event::OutputClosed);
            })?;
        Ok(pump)
    }

    pub fn state(&self) -> PumpState {
        *lock(&self.0)
    }
}

fn copy(source: Source, tap: &Tap, state: &Mutex<PumpState>) {
    let Source {
        stream,
        mut reader,
        mut target,
    } = source;
    let mut buffer = vec![0; CHUNK_BYTES];
    let mut after_gap = false;
    loop {
        *lock(state) = PumpState::Reading(Instant::now());
        let len = match reader.read(&mut buffer) {
            Ok(0) => return,
            Ok(len) => len,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        };
        *lock(state) = PumpState::Writing;
        // On failure the read end closes, and the job sees a broken pipe as it would without us.
        // Without any output of our own there is nobody to tell.
        if let Some(target) = &mut target
            && target.write_all(&buffer[..len]).is_err()
        {
            return;
        }
        after_gap = !tap.offer(stream, &buffer[..len], after_gap);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Chunk {
    stream: Stream,
    bytes: Vec<u8>,
    after_gap: bool,
}

/// Hands copies of the output to the parser. Never waits for it.
#[derive(Clone)]
pub struct Tap {
    chunks: Arc<Mutex<Option<SyncSender<Chunk>>>>,
    active: Arc<AtomicBool>,
}

impl Tap {
    /// Starts the parser. `progress` closes after [`Tap::close`], when all chunks are parsed.
    pub fn start(parser: Parser) -> io::Result<(Self, watch::Receiver<Option<Progress>>)> {
        let (chunks, queue) = sync_channel(QUEUED_CHUNKS);
        let (publish, progress) = watch::channel(None);
        thread::Builder::new()
            .name("progress".into())
            .spawn(move || parse(parser, &queue, &publish))?;
        let tap = Self {
            chunks: Arc::new(Mutex::new(Some(chunks))),
            active: Arc::default(),
        };
        Ok((tap, progress))
    }

    /// Set when output arrives. The reader clears it.
    pub fn activity(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.active)
    }

    pub fn close(&self) {
        lock(&self.chunks).take();
    }

    /// False when the parser is too slow and this chunk was dropped.
    fn offer(&self, stream: Stream, bytes: &[u8], after_gap: bool) -> bool {
        self.active.store(true, Ordering::Relaxed);
        let chunk = Chunk {
            stream,
            bytes: bytes.to_vec(),
            after_gap,
        };
        match &*lock(&self.chunks) {
            Some(sender) => !matches!(sender.try_send(chunk), Err(TrySendError::Full(_))),
            None => true,
        }
    }
}

fn parse(mut parser: Parser, queue: &Receiver<Chunk>, publish: &watch::Sender<Option<Progress>>) {
    loop {
        let next = if parser.needs_settle() {
            queue.recv_timeout(SETTLE_AFTER)
        } else {
            queue.recv().map_err(RecvTimeoutError::from)
        };
        match &next {
            Ok(chunk) => {
                if chunk.after_gap {
                    parser.gap(chunk.stream);
                }
                parser.push(chunk.stream, &chunk.bytes, Instant::now());
            }
            Err(_) => parser.settle(Instant::now()),
        }
        let latest = parser.latest();
        publish.send_if_modified(|shown| {
            let changed = *shown != latest;
            *shown = latest;
            changed
        });
        if matches!(next, Err(RecvTimeoutError::Disconnected)) {
            return;
        }
    }
}
