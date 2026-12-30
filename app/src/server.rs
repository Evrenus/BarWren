//! The named pipe server. Everything it reads is untrusted.

use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use barwren_protocol::frame::{FrameError, FrameReader};
use barwren_protocol::pipe::PipeListener;
use barwren_protocol::{ErrorCode, PROTOCOL_VERSION, Request, RequestEnvelope, Response, limits};
use serde::Deserialize;
use tokio::io::{AsyncRead, BufReader, Interest, ReadBuf};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

use crate::clock;
use crate::hub::StoreHandle;
use crate::rate::TokenBucket;
use crate::store::ConnectionId;

#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    /// A connection without a running task has this long for each complete request.
    pub idle: Duration,
    /// A client has this long to take an answer.
    pub write: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(30),
            write: Duration::from_secs(2),
        }
    }
}

/// Requests over the limit that a connection may send before it is closed.
const ABUSE_BURST: u32 = 100;
const ABUSE_PER_SECOND: u32 = 5;

const RETRY_MIN: Duration = Duration::from_millis(50);
const RETRY_MAX: Duration = Duration::from_secs(2);

/// Stops accepting clients when dropped.
#[derive(Debug)]
pub struct ServerHandle {
    accepting: JoinHandle<()>,
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

struct Shared {
    store: StoreHandle,
    global_rate: Mutex<TokenBucket>,
    slots: Arc<Semaphore>,
    next_id: AtomicU64,
    timeouts: Timeouts,
}

/// Takes the pipe name and serves clients in the background.
///
/// Fails when the name is already taken. Must be called inside a Tokio runtime with I/O and time.
pub fn spawn(store: StoreHandle, pipe_name: String) -> io::Result<ServerHandle> {
    spawn_with(store, pipe_name, Timeouts::default())
}

pub fn spawn_with(
    store: StoreHandle,
    pipe_name: String,
    timeouts: Timeouts,
) -> io::Result<ServerHandle> {
    let (listener, first) = PipeListener::bind(pipe_name)?;
    let shared = Arc::new(Shared {
        store,
        global_rate: Mutex::new(TokenBucket::new(
            limits::GLOBAL_RATE_PER_SECOND,
            limits::GLOBAL_RATE_BURST,
            clock::now(),
        )),
        slots: Arc::new(Semaphore::new(limits::MAX_CONNECTIONS)),
        next_id: AtomicU64::new(1),
        timeouts,
    });
    let accepting = tokio::spawn(accept(listener, first, shared));
    Ok(ServerHandle { accepting })
}

async fn accept(listener: PipeListener, mut waiting: NamedPipeServer, shared: Arc<Shared>) {
    let mut failures = 0u32;
    loop {
        let connected = waiting.connect().await.is_ok();
        if connected {
            failures = 0;
        } else {
            back_off(&mut failures).await;
        }
        // The old instance stays open until the next one exists, so the name is never free.
        let next = loop {
            match listener.next_instance() {
                Ok(next) => break next,
                Err(_) => back_off(&mut failures).await,
            }
        };
        let client = std::mem::replace(&mut waiting, next);
        if !connected {
            continue;
        }
        match shared.slots.clone().try_acquire_owned() {
            Ok(slot) => {
                tokio::spawn(Connection::new(client, shared.clone(), slot).serve());
            }
            Err(_) => refuse(&client),
        }
    }
}

async fn back_off(failures: &mut u32) {
    let delay = RETRY_MIN * 2u32.pow((*failures).min(6));
    *failures = failures.saturating_add(1);
    sleep(delay.min(RETRY_MAX)).await;
}

/// Answers without waiting: a client over the connection limit must not cost anything. The
/// answer fits into the empty buffer of the new pipe instance.
fn refuse(client: &NamedPipeServer) {
    let response = Response::error(ErrorCode::RateLimited, "too many connections");
    if let Ok(bytes) = encode(&response) {
        let _ = client.try_write(&bytes);
    }
}

fn encode(response: &Response) -> serde_json::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(response)?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Reads from a pipe that others write to at the same time.
struct PipeReader(Arc<NamedPipeServer>);

impl AsyncRead for PipeReader {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            ready!(self.0.poll_read_ready(context))?;
            match self.0.try_read(buffer.initialize_unfilled()) {
                Ok(count) => {
                    buffer.advance(count);
                    return Poll::Ready(Ok(()));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
    }
}

/// Whether the connection goes on after a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    Continue,
    Close,
}

struct Connection {
    id: ConnectionId,
    pipe: Arc<NamedPipeServer>,
    frames: FrameReader<BufReader<PipeReader>>,
    rate: TokenBucket,
    abuse: TokenBucket,
    shared: Arc<Shared>,
    _slot: OwnedSemaphorePermit,
}

impl Drop for Connection {
    /// Also runs after a panic.
    fn drop(&mut self) {
        let id = self.id;
        self.shared.store.change(|store, _| store.disconnect(id));
    }
}

impl Connection {
    fn new(pipe: NamedPipeServer, shared: Arc<Shared>, slot: OwnedSemaphorePermit) -> Self {
        let pipe = Arc::new(pipe);
        let now = clock::now();
        Self {
            id: shared.next_id.fetch_add(1, Ordering::Relaxed),
            frames: FrameReader::new(
                BufReader::new(PipeReader(pipe.clone())),
                limits::MAX_REQUEST_BYTES,
            ),
            pipe,
            rate: TokenBucket::new(limits::RATE_PER_SECOND, limits::RATE_BURST, now),
            abuse: TokenBucket::new(ABUSE_PER_SECOND, ABUSE_BURST, now),
            shared,
            _slot: slot,
        }
    }

    async fn serve(mut self) {
        while let Some(frame) = self.next_frame().await {
            let (response, then) = match frame {
                Ok(frame) => self.answer(&frame),
                Err(FrameError::TooLarge(max)) => (
                    Response::error(ErrorCode::Malformed, FrameError::TooLarge(max)),
                    Then::Close,
                ),
                Err(FrameError::Truncated | FrameError::Io(_)) => return,
            };
            if self.write(&response).await.is_err() {
                // Cancels a write that still waits for a client that does not read.
                let _ = self.pipe.disconnect();
                return;
            }
            if then == Then::Close {
                return;
            }
        }
    }

    /// `None` when the client is gone or idle for too long.
    async fn next_frame(&mut self) -> Option<Result<Vec<u8>, FrameError>> {
        loop {
            match timeout(self.shared.timeouts.idle, self.frames.next()).await {
                Ok(frame) => return frame.transpose(),
                Err(_) => {
                    let id = self.id;
                    let busy = self.shared.store.access(|store, now| {
                        store.expire(now);
                        store.owns_running_task(id)
                    });
                    if !busy {
                        return None;
                    }
                }
            }
        }
    }

    fn answer(&mut self, frame: &[u8]) -> (Response, Then) {
        let now = clock::now();
        // The order matters: a connection over its own limit takes nothing from the others.
        if !self.rate.take(now) {
            let then = if self.abuse.take(now) {
                Then::Continue
            } else {
                Then::Close
            };
            return (
                Response::error(ErrorCode::RateLimited, "too many requests"),
                then,
            );
        }
        let global_ok = self
            .shared
            .global_rate
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take(now);
        if !global_ok {
            return (
                Response::error(ErrorCode::RateLimited, "BarWren is busy"),
                Then::Continue,
            );
        }
        let request = match parse(frame) {
            Ok(request) => request,
            Err(rejected) => return *rejected,
        };
        let id = self.id;
        let response = if request == Request::List {
            self.shared
                .store
                .access(|store, now| store.handle(id, request, now))
        } else {
            self.shared
                .store
                .change(|store, now| store.handle(id, request, now))
        };
        (response, Then::Continue)
    }

    /// Returns when the pipe has taken everything, so that closing it loses nothing and leaves
    /// no write behind that waits for the client.
    async fn write(&self, response: &Response) -> io::Result<()> {
        let bytes = encode(response)?;
        let write_all = async {
            let mut rest = bytes.as_slice();
            loop {
                self.pipe.writable().await?;
                if rest.is_empty() {
                    return Ok(());
                }
                // `try_write` only starts the write. `WouldBlock` makes Tokio forget that the
                // pipe is writable, until the write is complete.
                let started = self.pipe.try_io(Interest::WRITABLE, || {
                    let count = self.pipe.try_write(rest)?;
                    rest = &rest[count..];
                    Err::<(), _>(io::ErrorKind::WouldBlock.into())
                });
                match started {
                    Err(e) if e.kind() != io::ErrorKind::WouldBlock => return Err(e),
                    _ => {}
                }
            }
        };
        timeout(self.shared.timeouts.write, write_all).await?
    }
}

#[derive(Deserialize)]
struct VersionOnly {
    v: u32,
}

fn parse(frame: &[u8]) -> Result<Request, Box<(Response, Then)>> {
    let malformed = || {
        let response = Response::error(ErrorCode::Malformed, "not a valid BarWren request");
        Box::new((response, Then::Close))
    };
    // First the version alone: another version may have fields that this one does not know.
    let VersionOnly { v } = serde_json::from_slice(frame).map_err(|_| malformed())?;
    if v != PROTOCOL_VERSION {
        let text = format!("protocol version {v} is not supported, only {PROTOCOL_VERSION}");
        let response = Response::error(ErrorCode::UnsupportedVersion, text);
        return Err(Box::new((response, Then::Continue)));
    }
    let envelope: RequestEnvelope = serde_json::from_slice(frame).map_err(|_| malformed())?;
    envelope.request.validate().map_err(|e| {
        let response = Response::error(ErrorCode::Invalid, e);
        Box::new((response, Then::Continue))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rejection(json: &str) -> (ErrorCode, Then) {
        match *parse(json.as_bytes()).unwrap_err() {
            (Response::Error { code, .. }, then) => (code, then),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn sorts_bad_requests_by_kind() {
        for json in ["", "x", "[]", r#"{"v":-1}"#, r#"{"v":1}"#, "\u{feff}{}"] {
            let expected = (ErrorCode::Malformed, Then::Close);
            assert_eq!(rejection(json), expected, "{json}");
        }
        let newer = r#"{"v":2,"request":{"type":"dance"},"more":true}"#;
        assert_eq!(
            rejection(newer),
            (ErrorCode::UnsupportedVersion, Then::Continue)
        );
        let invalid = r#"{"v":1,"request":{"type":"finish","id":"../","outcome":"success"}}"#;
        assert_eq!(rejection(invalid), (ErrorCode::Invalid, Then::Continue));
        let deep = format!(r#"{{"v":{}"#, "[".repeat(8_000));
        assert_eq!(rejection(&deep), (ErrorCode::Malformed, Then::Close));
        assert!(parse(br#"{"v":1,"request":{"type":"list"}}"#).is_ok());
    }

    #[test]
    fn a_full_list_fits_into_one_response() {
        use barwren_protocol::{Progress, Source, TaskState, TaskSummary};
        // `\u{1f468}` takes four bytes, `"` is escaped to two.
        let worst = |chars| "\u{1f468}".repeat(chars);
        let task = TaskSummary {
            id: "abcdefgh".into(),
            title: worst(limits::MAX_TITLE_CHARS),
            source: Source::ClaudeCode,
            project: Some(worst(limits::MAX_PROJECT_CHARS)),
            step: Some(worst(limits::MAX_STEP_CHARS)),
            state: TaskState::Succeeded,
            progress: Progress::Steps {
                current: limits::MAX_TOTAL,
                total: limits::MAX_TOTAL,
            },
            elapsed_ms: u64::MAX,
        };
        let tasks = vec![task; limits::MAX_ACTIVE_TASKS];
        let bytes = encode(&Response::Tasks { tasks }).unwrap();
        assert!(bytes.len() <= limits::MAX_RESPONSE_BYTES, "{}", bytes.len());
    }
}
