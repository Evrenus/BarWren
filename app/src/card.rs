//! What the panel shows.

use barwren_protocol::{Progress, Source, TaskState};

/// The edge of the panel that stays in place when its height changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Anchor {
    Top,
    #[default]
    Bottom,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub id: String,
    pub title: String,
    pub source: Source,
    pub project: Option<String>,
    pub step: Option<String>,
    pub state: TaskState,
    pub progress: Progress,
    pub elapsed_ms: u64,
    pub eta_seconds: Option<u64>,
    pub stale_minutes: Option<u64>,
    pub message: Option<String>,
}
