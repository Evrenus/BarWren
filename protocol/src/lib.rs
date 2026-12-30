//! Shared contract between the `barwren` command line tool and the desktop app.
//!
//! * [`message`]: the wire types and their validation. Everything that arrives over the pipe is
//!   untrusted until it has passed [`Request::validate`].
//! * [`text`]: plain-text sanitizing.
//! * [`frame`]: newline-delimited JSON framing with a hard size limit.
//! * [`pipe`]: the per-user Windows named pipe (name, access control, peer verification).
//! * [`client`]: an async client whose every step is bounded by a deadline.

pub mod client;
pub mod frame;
pub mod limits;
pub mod message;
pub mod pipe;
pub mod text;

pub use message::{
    ErrorCode, FinishTask, Lifetime, Outcome, PROTOCOL_VERSION, Progress, Request, RequestEnvelope,
    Response, Source, StartTask, TaskState, TaskSummary, UpdateTask, ValidationError,
};
