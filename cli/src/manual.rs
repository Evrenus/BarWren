//! `start`, `update`, `done`, `fail` and `list`.
//!
//! Scripts must not fail because the app is closed, so problems are only a warning.

use std::io::{self, Write};
use std::process::ExitCode;

use barwren_protocol::client::{Client, ClientError};
use barwren_protocol::{
    FinishTask, Lifetime, Outcome, Progress, Request, Response, Source, StartTask, TaskState,
    TaskSummary, UpdateTask, limits, text,
};

use crate::args::{StartArgs, UpdateArgs};
use crate::context;

/// The id of a card that could not be shown.
const OFFLINE: &str = "offline";

pub async fn start(args: StartArgs) -> ExitCode {
    let request = Request::Start(StartTask {
        title: text::shorten(&args.title, limits::MAX_TITLE_CHARS),
        source: args.source.resolve(),
        lifetime: Lifetime::Detached,
        project: context::detect_project(),
        step: shorten(args.step, limits::MAX_STEP_CHARS),
        total: args.total,
        elapsed_ms: 0,
    });
    let id = match send(request).await {
        Ok(Response::Started { id }) => id,
        Ok(_) => {
            warn("BarWren gave an unexpected answer");
            OFFLINE.into()
        }
        Err(error) => {
            warn(error);
            OFFLINE.into()
        }
    };
    print(&format!("{id}\n"));
    ExitCode::SUCCESS
}

pub async fn update(args: UpdateArgs) -> ExitCode {
    change(
        &args.id,
        Request::Update(UpdateTask {
            id: args.id.clone(),
            current: args.current,
            total: args.total,
            percent: args.percent,
            step: shorten(args.step, limits::MAX_STEP_CHARS),
        }),
    )
    .await
}

pub async fn finish(id: String, outcome: Outcome, message: Option<String>) -> ExitCode {
    change(
        &id,
        Request::Finish(FinishTask {
            id: id.clone(),
            outcome,
            message: shorten(message, limits::MAX_MESSAGE_CHARS),
        }),
    )
    .await
}

pub async fn list() -> ExitCode {
    match send(Request::List).await {
        Ok(Response::Tasks { tasks }) => {
            print(&table(&tasks));
            ExitCode::SUCCESS
        }
        Ok(_) => {
            warn("BarWren gave an unexpected answer");
            ExitCode::FAILURE
        }
        Err(error) => {
            warn(&error);
            // The sandbox of Codex can run commands as another Windows user, who has another pipe.
            if matches!(error, ClientError::NotRunning) && context::detect_source() == Source::Codex
            {
                warn("a command in the Codex sandbox cannot see the app; use the MCP tools there");
            }
            ExitCode::FAILURE
        }
    }
}

async fn change(id: &str, request: Request) -> ExitCode {
    if id != OFFLINE {
        // The same check as in the app, without a round trip.
        let result = match request.validate() {
            Ok(request) => send(request).await.map(drop).map_err(|e| e.to_string()),
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = result {
            warn(error);
        }
    }
    ExitCode::SUCCESS
}

async fn send(request: Request) -> Result<Response, ClientError> {
    let mut client = Client::connect(limits::CONNECT_BUDGET).await?;
    client.call(request, limits::CONNECT_BUDGET).await
}

fn shorten(value: Option<String>, max: usize) -> Option<String> {
    value.map(|value| text::shorten(&value, max))
}

/// Unlike `println!`, a closed output is not a panic.
fn print(value: &str) {
    let _ = io::stdout().write_all(value.as_bytes());
}

fn warn(problem: impl std::fmt::Display) {
    let _ = writeln!(io::stderr(), "barwren: {problem}");
}

fn table(tasks: &[TaskSummary]) -> String {
    if tasks.is_empty() {
        return "No cards.\n".into();
    }
    let header = [
        "ID", "STATE", "PROGRESS", "ELAPSED", "SOURCE", "PROJECT", "TITLE", "STEP",
    ]
    .map(str::to_owned);
    let rows: Vec<[String; 8]> = std::iter::once(header)
        .chain(tasks.iter().map(|task| {
            [
                text::sanitize(&task.id),
                match task.state {
                    TaskState::Running => "running",
                    TaskState::Succeeded => "done",
                    TaskState::Failed => "failed",
                }
                .into(),
                match task.progress {
                    Progress::Unknown => "-".into(),
                    Progress::Percent { value } => format!("{}%", value.floor()),
                    Progress::Steps { current, total } => format!("{current}/{total}"),
                },
                elapsed(task.elapsed_ms),
                match task.source {
                    Source::ClaudeCode => "claude-code",
                    Source::Codex => "codex",
                    Source::Other => "other",
                }
                .into(),
                text::sanitize(task.project.as_deref().unwrap_or("-")),
                text::sanitize(&task.title),
                text::sanitize(task.step.as_deref().unwrap_or("-")),
            ]
        }))
        .collect();
    let widths: [usize; 8] = std::array::from_fn(|column| {
        rows.iter()
            .map(|row| row[column].chars().count())
            .max()
            .unwrap_or(0)
    });
    let mut out = String::new();
    for row in &rows {
        let line: String = row
            .iter()
            .zip(widths)
            .map(|(cell, width)| format!("{cell:<width$}  "))
            .collect();
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

fn elapsed(milliseconds: u64) -> String {
    let seconds = milliseconds / 1000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligns_the_table() {
        let task = |id: &str, title: &str, progress, elapsed_ms| TaskSummary {
            id: id.into(),
            title: title.into(),
            source: Source::Codex,
            project: Some("çok".into()),
            step: None,
            state: TaskState::Running,
            progress,
            elapsed_ms,
        };
        let tasks = [
            task("a1", "Build", Progress::Unknown, 61_000),
            task(
                "b22",
                "Test\n\x1b[31m",
                Progress::Percent { value: 42.9 },
                3_725_000,
            ),
        ];
        assert_eq!(
            table(&tasks),
            "ID   STATE    PROGRESS  ELAPSED  SOURCE  PROJECT  TITLE      STEP\n\
             a1   running  -         1:01     codex   çok      Build      -\n\
             b22  running  42%       1:02:05  codex   çok      Test [31m  -\n"
        );
        assert_eq!(table(&[]), "No cards.\n");
    }
}
