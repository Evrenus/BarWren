//! MCP server over stdio.

use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::pin::Pin;
use std::process::ExitCode;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use barwren_protocol::client::{Client, ClientError};
use barwren_protocol::{
    ErrorCode, FinishTask, Lifetime, Outcome, Request, Response, Source, StartTask, UpdateTask,
    limits, text,
};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorData,
    Implementation, JsonObject, ListToolsResult, PaginatedRequestParams, ServerCapabilities,
    ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::{RoleServer, ServerHandler, ServiceExt};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, ReadBuf, Stdin};
use tokio::sync::{Mutex, Notify};

const INSTRUCTIONS: &str = "Progress cards for jobs over 20 s. Call start_task, then update_task \
    at each step, then finish_task, also on failure. No cards for short jobs. Never put secrets \
    in any text.";

/// Given to the agent when no card exists, so that later calls stay valid and do nothing.
const OFFLINE_ID: &str = "offline";
const CARRY_ON: &str = "Continue the work without a card.";

/// How long running calls may still answer after stdin closed.
const EXIT_GRACE: Duration = Duration::from_millis(150);

/// Serves until stdin closes.
pub async fn serve() -> ExitCode {
    let closed = Arc::new(Notify::new());
    let stdin = WatchedStdin {
        inner: tokio::io::stdin(),
        closed: Arc::clone(&closed),
    };
    let service = match Server::default().serve((stdin, tokio::io::stdout())).await {
        Ok(service) => service,
        // Stdin closed before the handshake.
        Err(rmcp::service::ServerInitializeError::ConnectionClosed(_)) => {
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("barwren mcp: {error}");
            return ExitCode::FAILURE;
        }
    };
    tokio::select! {
        _ = service.waiting() => {}
        () = async {
            closed.notified().await;
            tokio::time::sleep(EXIT_GRACE).await;
        } => {}
    }
    ExitCode::SUCCESS
}

/// Reports the end of stdin, because the SDK waits up to 5 s for running calls after it.
struct WatchedStdin {
    inner: Stdin,
    closed: Arc<Notify>,
}

impl AsyncRead for WatchedStdin {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let result = ready!(Pin::new(&mut self.inner).poll_read(cx, buf));
        if result.is_err() || buf.filled().len() == before {
            self.closed.notify_one();
        }
        Poll::Ready(result)
    }
}

#[derive(Default)]
struct Server {
    /// Calls run one after the other, so an update cannot overtake its start.
    app: Mutex<Option<Client>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartArgs {
    title: String,
    total: Option<u64>,
    step: Option<String>,
    project: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateArgs {
    id: String,
    current: Option<u64>,
    total: Option<u64>,
    percent: Option<f64>,
    step: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FinishArgs {
    id: String,
    success: Option<bool>,
    message: Option<String>,
}

/// `Err` is a mistake of the agent and becomes a tool error.
type ToolText = Result<String, String>;

impl Server {
    async fn start(&self, args: StartArgs, source: Source) -> ToolText {
        let project = args
            .project
            .filter(|p| text::is_visible(&text::sanitize(p)))
            .or_else(detect_project);
        let request = Request::Start(StartTask {
            title: text::shorten(&args.title, limits::MAX_TITLE_CHARS),
            source,
            lifetime: Lifetime::Session,
            project: project.map(|p| text::shorten(&p, limits::MAX_PROJECT_CHARS)),
            step: shorten(args.step, limits::MAX_STEP_CHARS),
            total: args.total,
            elapsed_ms: 0,
        });
        match self.call(request).await? {
            Ok(Response::Started { id }) => Ok(format!("id: {id}")),
            Ok(_) => Ok(format!(
                "id: {OFFLINE_ID}. Unexpected answer from BarWren. {CARRY_ON}"
            )),
            Err(problem) => Ok(format!("id: {OFFLINE_ID}. {problem}")),
        }
    }

    async fn update(&self, args: UpdateArgs) -> ToolText {
        self.change(
            args.id.clone(),
            Request::Update(UpdateTask {
                id: args.id,
                current: args.current,
                total: args.total,
                percent: args.percent,
                step: shorten(args.step, limits::MAX_STEP_CHARS),
            }),
        )
        .await
    }

    async fn finish(&self, args: FinishArgs) -> ToolText {
        self.change(
            args.id.clone(),
            Request::Finish(FinishTask {
                id: args.id,
                outcome: if args.success.unwrap_or(true) {
                    Outcome::Success
                } else {
                    Outcome::Failure
                },
                message: shorten(args.message, limits::MAX_MESSAGE_CHARS),
            }),
        )
        .await
    }

    async fn change(&self, id: String, request: Request) -> ToolText {
        if id == OFFLINE_ID {
            return Ok(format!("This task has no card. {CARRY_ON}"));
        }
        Ok(match self.call(request).await? {
            Ok(_) => "ok".into(),
            Err(problem) => problem,
        })
    }

    /// The outer error is an invalid request. The inner one tells why there is no card.
    async fn call(&self, request: Request) -> Result<Result<Response, String>, String> {
        let request = request.validate().map_err(|e| e.to_string())?;
        let mut app = self.app.lock().await;
        // Taken out during the call: whatever interrupts it also drops the connection.
        let mut kept = app.take();
        loop {
            let reused = kept.is_some();
            let mut client = match kept.take() {
                Some(client) => client,
                None => match Client::connect(limits::CONNECT_BUDGET).await {
                    Ok(client) => client,
                    Err(error) => return Ok(Err(no_card(&error))),
                },
            };
            // A busy app must not cost the session its other cards.
            let budget = if reused {
                limits::CALL_BUDGET
            } else {
                limits::CONNECT_BUDGET
            };
            match client.call(request.clone(), budget).await {
                Ok(response) => {
                    *app = Some(client);
                    return Ok(Ok(response));
                }
                Err(ClientError::Rejected { code, message }) => {
                    if !matches!(code, ErrorCode::Malformed) {
                        *app = Some(client);
                    }
                    return match code {
                        ErrorCode::Invalid => Err(message),
                        ErrorCode::UnknownTask => {
                            Ok(Err(format!("BarWren has no card with this id. {CARRY_ON}")))
                        }
                        _ => Ok(Err(format!("{message}. {CARRY_ON}"))),
                    };
                }
                Err(ClientError::Timeout) => return Ok(Err(no_card(&ClientError::Timeout))),
                // The app was restarted since the last call. Its cards for the old connection are
                // gone, so sending again cannot create a duplicate.
                Err(_) if reused => {}
                Err(error) => return Ok(Err(no_card(&error))),
            }
        }
    }
}

fn no_card(error: &ClientError) -> String {
    format!("{error}. {CARRY_ON}")
}

fn shorten(value: Option<String>, max: usize) -> Option<String> {
    value.map(|v| text::shorten(&v, max))
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("barwren", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let args = request.arguments.unwrap_or_default();
        let result = match request.name.as_ref() {
            "start_task" => match parse(args) {
                Ok(args) => self.start(args, client_source(&context)).await,
                Err(e) => Err(e),
            },
            "update_task" => match parse(args) {
                Ok(args) => self.update(args).await,
                Err(e) => Err(e),
            },
            "finish_task" => match parse(args) {
                Ok(args) => self.finish(args).await,
                Err(e) => Err(e),
            },
            _ => return Err(ErrorData::invalid_params("unknown tool", None)),
        };
        Ok(match result {
            Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
            Err(reason) => CallToolResult::error(vec![ContentBlock::text(text::shorten(
                &format!("Invalid arguments: {reason}"),
                limits::MAX_MESSAGE_CHARS,
            ))]),
        }
        .into())
    }
}

fn parse<T: DeserializeOwned>(args: JsonObject) -> Result<T, String> {
    serde_json::from_value(Value::Object(args)).map_err(|e| e.to_string())
}

fn client_source(context: &RequestContext<RoleServer>) -> Source {
    // Clients of the 2026-07-28 revision name themselves in each request.
    let name = match context.meta.client_info() {
        Some(info) => info.name,
        None => match context.peer.peer_info() {
            Some(info) => info.client_info.name.clone(),
            None => return Source::Other,
        },
    };
    source_from_name(&name)
}

fn source_from_name(name: &str) -> Source {
    let name = name.to_lowercase();
    if name.contains("claude") {
        Source::ClaudeCode
    } else if name.contains("codex") {
        Source::Codex
    } else {
        Source::Other
    }
}

fn tools() -> Vec<Tool> {
    let tool = |name: &'static str, description: &'static str, idempotent, schema: Value| {
        let Value::Object(schema) = schema else {
            unreachable!("schemas are objects")
        };
        // With these hints Codex does not ask before each call.
        let annotations = ToolAnnotations::new()
            .read_only(false)
            .destructive(false)
            .idempotent(idempotent)
            .open_world(false);
        Tool::new(name, description, schema).with_annotations(annotations)
    };
    vec![
        tool(
            "start_task",
            "Show a progress card. Only for jobs over 20 s. Returns the task id.",
            false,
            json!({
                "type": "object",
                "properties": {
                    "title": {"type": "string", "description": "2-5 words, no secrets"},
                    "total": {"type": "integer", "minimum": 1, "description": "Number of steps"},
                    "step": {"type": "string", "description": "Current step"},
                    "project": {"type": "string", "description": "Default: folder name"}
                },
                "required": ["title"]
            }),
        ),
        tool(
            "update_task",
            "Update a card. Use current/total or percent, not both.",
            true,
            json!({
                "type": "object",
                "properties": {
                    "id": {"type": "string"},
                    "current": {"type": "integer", "minimum": 0, "description": "Completed steps"},
                    "total": {"type": "integer", "minimum": 1},
                    "percent": {"type": "number", "minimum": 0, "maximum": 100},
                    "step": {"type": "string", "description": "Current step"}
                },
                "required": ["id"]
            }),
        ),
        tool(
            "finish_task",
            "Close a card, also when the job failed.",
            true,
            json!({
                "type": "object",
                "properties": {
                    "id": {"type": "string"},
                    "success": {"type": "boolean", "default": true},
                    "message": {"type": "string", "description": "Short result"}
                },
                "required": ["id"]
            }),
        ),
    ]
}

fn detect_project() -> Option<String> {
    let home = std::env::home_dir();
    project_name(
        std::env::var_os("CLAUDE_PROJECT_DIR"),
        std::env::current_dir().ok().as_deref(),
        home.as_deref(),
    )
}

fn project_name(
    project_dir: Option<OsString>,
    cwd: Option<&Path>,
    home: Option<&Path>,
) -> Option<String> {
    let root = match project_dir.as_deref().filter(|dir| !dir.is_empty()) {
        Some(dir) => Path::new(dir),
        None => cwd?.ancestors().find(|dir| dir.join(".git").exists())?,
    };
    if home.is_some_and(|home| same_path(home, root)) {
        return None;
    }
    // A drive root has no file name.
    Some(root.file_name()?.to_string_lossy().into_owned())
}

fn same_path(a: &Path, b: &Path) -> bool {
    let normal = |p: &Path| {
        p.components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect::<Vec<_>>()
    };
    normal(a) == normal(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_client_names() {
        assert_eq!(source_from_name("claude-code"), Source::ClaudeCode);
        assert_eq!(source_from_name("Codex-MCP-client"), Source::Codex);
        assert_eq!(source_from_name("inspector"), Source::Other);
    }

    #[test]
    fn finds_the_project() {
        let home = tempfile::tempdir().unwrap();
        let repo = home.path().join("my-repo");
        let deep = repo.join(r"src\deep");
        std::fs::create_dir_all(&deep).unwrap();
        let find = |dir: Option<&str>, cwd: &Path| {
            project_name(dir.map(Into::into), Some(cwd), Some(home.path()))
        };

        // The temporary folder itself is not inside a repository.
        assert_eq!(find(None, &deep), None);
        // In a worktree `.git` is a file.
        std::fs::write(repo.join(".git"), "gitdir: x").unwrap();
        assert_eq!(find(None, &deep).as_deref(), Some("my-repo"));
        assert_eq!(find(Some(""), &deep).as_deref(), Some("my-repo"));
        assert_eq!(find(Some(r"C:\work\Site\"), &deep).as_deref(), Some("Site"));
        assert_eq!(find(Some(r"C:\"), &deep), None);

        let shouting = home.path().to_string_lossy().to_uppercase();
        assert_eq!(find(Some(&shouting), &deep), None);
        std::fs::create_dir(home.path().join(".git")).unwrap();
        assert_eq!(find(None, home.path()), None);
    }
}
