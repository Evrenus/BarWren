//! What the panel shows. The JSON shape is a fixed contract with the UI.

use barwren_protocol::{Progress, Source, TaskState};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Snapshot {
    pub compact: bool,
    pub anchor: Anchor,
    pub tasks: Vec<Card>,
}

/// The edge of the panel that stays in place when its height changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Anchor {
    Top,
    #[default]
    Bottom,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_matches_the_ui_contract() {
        let snapshot = Snapshot {
            compact: true,
            anchor: Anchor::Top,
            tasks: vec![Card {
                id: "abc".into(),
                title: "Build".into(),
                source: Source::ClaudeCode,
                project: None,
                step: Some("link".into()),
                state: TaskState::Running,
                progress: Progress::Steps {
                    current: 1,
                    total: 2,
                },
                elapsed_ms: 5,
                eta_seconds: None,
                stale_minutes: Some(11),
                message: None,
            }],
        };
        assert_eq!(
            serde_json::to_string(&snapshot).unwrap(),
            r#"{"compact":true,"anchor":"top","tasks":[{"id":"abc","title":"Build","source":"claude-code","project":null,"step":"link","state":"running","progress":{"kind":"steps","current":1,"total":2},"elapsed_ms":5,"eta_seconds":null,"stale_minutes":11,"message":null}]}"#
        );
    }
}
