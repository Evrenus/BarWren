//! Async client. Every step has a deadline, so a missing or frozen app never blocks a job.

use std::io;
use std::time::Duration;

use tokio::io::{BufReader, ReadHalf, WriteHalf, split};
use tokio::net::windows::named_pipe::NamedPipeClient;
use tokio::time::{Instant, sleep, timeout_at};
use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;

use crate::frame::{FrameError, FrameReader, write_frame};
use crate::message::{ErrorCode, Request, RequestEnvelope, Response};
use crate::{limits, pipe};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("BarWren is not running")]
    NotRunning,
    #[error("BarWren is not reachable from this process: access denied")]
    AccessDenied,
    #[error("BarWren did not answer in time")]
    Timeout,
    #[error("BarWren rejected the request: {message}")]
    Rejected { code: ErrorCode, message: String },
    #[error("connection to BarWren failed: {0}")]
    Io(io::Error),
}

impl From<io::Error> for ClientError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::NotRunning,
            io::ErrorKind::PermissionDenied => Self::AccessDenied,
            _ => Self::Io(error),
        }
    }
}

impl From<FrameError> for ClientError {
    fn from(error: FrameError) -> Self {
        match error {
            FrameError::Io(e) => e.into(),
            other => Self::Io(io::Error::new(io::ErrorKind::InvalidData, other)),
        }
    }
}

/// One connection. After an error other than [`ClientError::Rejected`], drop it: a late answer
/// could otherwise be read as the answer to the next request.
#[derive(Debug)]
pub struct Client {
    reader: FrameReader<BufReader<ReadHalf<NamedPipeClient>>>,
    writer: WriteHalf<NamedPipeClient>,
}

impl Client {
    /// Connects to the app of the current user.
    pub async fn connect(budget: Duration) -> Result<Self, ClientError> {
        let deadline = Instant::now() + budget;
        let name = pipe::pipe_name()?;
        let stream = loop {
            match pipe::open_client(&name) {
                Ok(stream) => break stream,
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                    if Instant::now() >= deadline {
                        return Err(ClientError::Timeout);
                    }
                    sleep(Duration::from_millis(10)).await;
                }
                Err(e) => return Err(e.into()),
            }
        };
        let (reader, writer) = split(stream);
        Ok(Self {
            reader: FrameReader::new(BufReader::new(reader), limits::MAX_RESPONSE_BYTES),
            writer,
        })
    }

    /// Returns when the app closes the connection. Only useful between two calls; cancel safe.
    pub async fn closed(&mut self) {
        // The app never sends anything without a request, so any result means the end.
        let _ = self.reader.next().await;
    }

    /// Sends one request and waits for its answer. `Response::Error` becomes `Rejected`.
    pub async fn call(
        &mut self,
        request: Request,
        budget: Duration,
    ) -> Result<Response, ClientError> {
        let exchange = async {
            write_frame(&mut self.writer, &RequestEnvelope::new(request)).await?;
            let frame = self.reader.next().await?.ok_or(ClientError::NotRunning)?;
            let response: Response =
                serde_json::from_slice(&frame).map_err(|e| ClientError::Io(e.into()))?;
            response
                .sanitize()
                .map_err(|e| ClientError::Io(io::Error::new(io::ErrorKind::InvalidData, e)))
        };
        match timeout_at(Instant::now() + budget, exchange).await {
            Err(_) => Err(ClientError::Timeout),
            Ok(Ok(Response::Error { code, message })) => {
                Err(ClientError::Rejected { code, message })
            }
            Ok(result) => result,
        }
    }
}
