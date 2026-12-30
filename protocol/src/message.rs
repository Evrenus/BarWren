//! Wire types and validation.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{limits, text};

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestEnvelope {
    pub v: u32,
    pub request: Request,
}

impl RequestEnvelope {
    pub fn new(request: Request) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            request,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    Start(StartTask),
    Update(UpdateTask),
    Finish(FinishTask),
    List,
}

/// The tool that started the job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    ClaudeCode,
    Codex,
    #[default]
    Other,
}

/// What keeps a card alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lifetime {
    /// `barwren run`: lives as long as the connection. Never expires.
    Process,
    /// MCP: removed when the connection closes, and after 60 minutes without an update.
    Session,
    /// `barwren start`: outlives its connection. Removed after 60 minutes without an update.
    Detached,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartTask {
    pub title: String,
    pub source: Source,
    pub lifetime: Lifetime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    /// How long the job has already been running.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub elapsed_ms: u64,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

/// An update without any progress or step is a sign of life: it only resets the stale timer.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateTask {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Success,
    Failure,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinishTask {
    pub id: String,
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Started { id: String },
    Ok,
    Tasks { tasks: Vec<TaskSummary> },
    Error { code: ErrorCode, message: String },
}

impl Response {
    pub fn error(code: ErrorCode, message: impl fmt::Display) -> Self {
        Self::Error {
            code,
            message: message.to_string(),
        }
    }

    /// Makes an answer safe to show in a terminal or to hand to an agent.
    pub fn sanitize(self) -> Result<Self, ValidationError> {
        Ok(match self {
            Self::Started { id } => Self::Started { id: check_id(id)? },
            Self::Ok => Self::Ok,
            Self::Tasks { tasks } => Self::Tasks {
                tasks: tasks
                    .into_iter()
                    .map(|task| {
                        Ok(TaskSummary {
                            id: check_id(task.id)?,
                            title: text::shorten(&task.title, limits::MAX_TITLE_CHARS),
                            project: task
                                .project
                                .map(|p| text::shorten(&p, limits::MAX_PROJECT_CHARS)),
                            step: task.step.map(|s| text::shorten(&s, limits::MAX_STEP_CHARS)),
                            ..task
                        })
                    })
                    .collect::<Result<_, _>>()?,
            },
            Self::Error { code, message } => Self::Error {
                code,
                message: text::shorten(&message, limits::MAX_MESSAGE_CHARS),
            },
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Not JSON, not a known request, or too large. The app closes the connection.
    Malformed,
    UnsupportedVersion,
    Invalid,
    UnknownTask,
    TooManyTasks,
    RateLimited,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Progress {
    Unknown,
    Percent { value: f64 },
    Steps { current: u64, total: u64 },
}

impl Progress {
    /// Completed share from 0 to 1, or `None` when unknown.
    pub fn fraction(self) -> Option<f64> {
        match self {
            Self::Unknown => None,
            Self::Percent { value } => Some(value / 100.0),
            Self::Steps { current, total } => Some(current as f64 / total as f64),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Running,
    Succeeded,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskSummary {
    pub id: String,
    pub title: String,
    pub source: Source,
    pub project: Option<String>,
    pub step: Option<String>,
    pub state: TaskState,
    pub progress: Progress,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ValidationError {
    #[error("{0} is empty")]
    Empty(&'static str),
    #[error("{field} is longer than {max} characters")]
    TooLong { field: &'static str, max: usize },
    #[error("{0} is out of range")]
    OutOfRange(&'static str),
    #[error("use either percent or current/total, not both")]
    MixedProgress,
    #[error("id is not valid")]
    BadId,
}

impl Request {
    /// Checks every limit and returns the request with sanitized text.
    pub fn validate(self) -> Result<Self, ValidationError> {
        Ok(match self {
            Self::Start(task) => Self::Start(StartTask {
                title: required("title", &task.title, limits::MAX_TITLE_CHARS)?,
                project: optional("project", task.project, limits::MAX_PROJECT_CHARS)?,
                step: optional("step", task.step, limits::MAX_STEP_CHARS)?,
                total: task.total.map(check_total).transpose()?,
                elapsed_ms: if u128::from(task.elapsed_ms) <= limits::MAX_ELAPSED.as_millis() {
                    task.elapsed_ms
                } else {
                    return Err(ValidationError::OutOfRange("elapsed_ms"));
                },
                source: task.source,
                lifetime: task.lifetime,
            }),
            Self::Update(update) => {
                if update.percent.is_some() && (update.current.is_some() || update.total.is_some())
                {
                    return Err(ValidationError::MixedProgress);
                }
                if let Some(percent) = update.percent
                    && !(0.0..=100.0).contains(&percent)
                {
                    return Err(ValidationError::OutOfRange("percent"));
                }
                let total = update.total.map(check_total).transpose()?;
                if let Some(current) = update.current
                    && current > total.unwrap_or(limits::MAX_TOTAL)
                {
                    return Err(ValidationError::OutOfRange("current"));
                }
                Self::Update(UpdateTask {
                    id: check_id(update.id)?,
                    current: update.current,
                    total,
                    percent: update.percent,
                    step: optional("step", update.step, limits::MAX_STEP_CHARS)?,
                })
            }
            Self::Finish(finish) => Self::Finish(FinishTask {
                id: check_id(finish.id)?,
                outcome: finish.outcome,
                message: optional("message", finish.message, limits::MAX_MESSAGE_CHARS)?,
            }),
            Self::List => Self::List,
        })
    }
}

fn check_total(total: u64) -> Result<u64, ValidationError> {
    if (1..=limits::MAX_TOTAL).contains(&total) {
        Ok(total)
    } else {
        Err(ValidationError::OutOfRange("total"))
    }
}

fn check_id(id: String) -> Result<String, ValidationError> {
    let well_formed = !id.is_empty()
        && id.len() <= limits::MAX_ID_CHARS
        && id.bytes().all(|b| b.is_ascii_alphanumeric());
    if well_formed {
        Ok(id)
    } else {
        Err(ValidationError::BadId)
    }
}

fn required(field: &'static str, value: &str, max: usize) -> Result<String, ValidationError> {
    let clean = text::sanitize(value);
    if !text::is_visible(&clean) {
        return Err(ValidationError::Empty(field));
    }
    if clean.chars().count() > max {
        return Err(ValidationError::TooLong { field, max });
    }
    Ok(clean)
}

fn optional(
    field: &'static str,
    value: Option<String>,
    max: usize,
) -> Result<Option<String>, ValidationError> {
    match value {
        Some(value) if text::is_visible(&text::sanitize(&value)) => {
            required(field, &value, max).map(Some)
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(title: &str) -> StartTask {
        StartTask {
            title: title.into(),
            source: Source::Other,
            lifetime: Lifetime::Detached,
            project: None,
            step: None,
            total: None,
            elapsed_ms: 0,
        }
    }

    fn update() -> UpdateTask {
        UpdateTask {
            id: "abc123".into(),
            ..UpdateTask::default()
        }
    }

    fn check(update: UpdateTask) -> Result<Request, ValidationError> {
        Request::Update(update).validate()
    }

    #[test]
    fn wire_format_is_stable() {
        let json = r#"{"v":1,"request":{"type":"start","title":"Build","source":"claude-code","lifetime":"process","total":3}}"#;
        let envelope: RequestEnvelope = serde_json::from_str(json).unwrap();
        assert_eq!(serde_json::to_string(&envelope).unwrap(), json);
        let list: RequestEnvelope =
            serde_json::from_str(r#"{"v":1,"request":{"type":"list"}}"#).unwrap();
        assert_eq!(list.request, Request::List);
    }

    #[test]
    fn rejects_unknown_fields_and_types() {
        for json in [
            r#"{"v":1,"request":{"type":"start","title":"x","source":"other","lifetime":"detached","command":"rm"}}"#,
            r#"{"v":1,"request":{"type":"exec"}}"#,
            r#"{"v":1,"extra":1,"request":{"type":"list"}}"#,
            r#"{"v":1,"request":{"type":"update","id":"a","current":-1}}"#,
            r#"{"v":1,"request":{"type":"update","id":"a","percent":1e999}}"#,
        ] {
            assert!(
                serde_json::from_str::<RequestEnvelope>(json).is_err(),
                "{json}"
            );
        }
    }

    #[test]
    fn sanitizes_and_limits_text() {
        let Request::Start(task) = Request::Start(start("Ren\u{202E}der\n x"))
            .validate()
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(task.title, "Render x");
        assert_eq!(
            Request::Start(start("\u{200B} \n")).validate(),
            Err(ValidationError::Empty("title"))
        );
        assert!(Request::Start(start(&"a".repeat(80))).validate().is_ok());
        assert!(Request::Start(start(&"a".repeat(81))).validate().is_err());
    }

    #[test]
    fn checks_number_ranges() {
        for percent in [-0.1, 100.1, f64::NAN, f64::INFINITY] {
            assert!(
                check(UpdateTask {
                    percent: Some(percent),
                    ..update()
                })
                .is_err()
            );
        }
        assert!(
            check(UpdateTask {
                percent: Some(100.0),
                ..update()
            })
            .is_ok()
        );
        assert!(
            check(UpdateTask {
                total: Some(0),
                ..update()
            })
            .is_err()
        );
        assert!(
            check(UpdateTask {
                total: Some(u64::MAX),
                ..update()
            })
            .is_err()
        );
        assert!(
            check(UpdateTask {
                current: Some(4),
                total: Some(3),
                ..update()
            })
            .is_err()
        );
        assert!(
            check(UpdateTask {
                current: Some(3),
                total: Some(3),
                ..update()
            })
            .is_ok()
        );
        assert_eq!(
            check(UpdateTask {
                current: Some(3),
                percent: Some(1.0),
                ..update()
            }),
            Err(ValidationError::MixedProgress)
        );
        let old = StartTask {
            elapsed_ms: u64::MAX,
            ..start("x")
        };
        assert!(Request::Start(old).validate().is_err());
    }

    #[test]
    fn sanitizes_answers() {
        let bad = Response::Started {
            id: "a\u{1b}[2J".into(),
        };
        assert!(bad.sanitize().is_err());
        let error = Response::error(ErrorCode::Invalid, "x\u{1b}]0;y\u{7}\u{202E}z\n1");
        assert_eq!(
            error.sanitize().unwrap(),
            Response::error(ErrorCode::Invalid, "x]0;yz 1")
        );
    }

    #[test]
    fn checks_ids() {
        for id in ["", "../x", "a b", "ı", "12345678901234567"] {
            assert_eq!(
                check(UpdateTask {
                    id: id.into(),
                    ..UpdateTask::default()
                }),
                Err(ValidationError::BadId)
            );
        }
    }
}
