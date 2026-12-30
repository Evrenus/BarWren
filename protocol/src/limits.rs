//! Hard limits. The app enforces all of them; clients shorten text before they send it.

use std::time::Duration;

/// Largest accepted request, in bytes, without the trailing newline.
pub const MAX_REQUEST_BYTES: usize = 8 * 1024;
/// Largest accepted response. `list` can return [`MAX_ACTIVE_TASKS`] summaries.
pub const MAX_RESPONSE_BYTES: usize = 256 * 1024;

pub const MAX_TITLE_CHARS: usize = 80;
pub const MAX_STEP_CHARS: usize = 120;
pub const MAX_MESSAGE_CHARS: usize = 200;
pub const MAX_PROJECT_CHARS: usize = 60;
pub const MAX_ID_CHARS: usize = 16;

pub const MAX_TOTAL: u64 = 1_000_000_000_000;
/// Oldest start time a client may claim for a job that is already running.
pub const MAX_ELAPSED: Duration = Duration::from_secs(30 * 24 * 60 * 60);

pub const MAX_ACTIVE_TASKS: usize = 64;
pub const MAX_CONNECTIONS: usize = 96;

/// Token bucket for each connection.
pub const RATE_PER_SECOND: u32 = 50;
pub const RATE_BURST: u32 = 100;
/// Token bucket for all connections together.
pub const GLOBAL_RATE_PER_SECOND: u32 = 1_000;
pub const GLOBAL_RATE_BURST: u32 = 2_000;

/// Total time a client may spend to reach the app before it gives up.
pub const CONNECT_BUDGET: Duration = Duration::from_millis(300);
/// Time for an answer on an open connection when no job waits for it. Giving up drops the
/// connection, and with it the cards that belong to it.
pub const CALL_BUDGET: Duration = Duration::from_secs(2);
