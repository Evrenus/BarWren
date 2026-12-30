//! Speaks MCP with the real binary. A fake app answers on a private pipe.

use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use barwren_protocol::frame::{FrameReader, write_frame};
use barwren_protocol::{
    ErrorCode, Lifetime, Outcome, Request, RequestEnvelope, Response, Source, limits, pipe,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines, split};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

const PATIENCE: Duration = Duration::from_secs(10);

fn unique_pipe() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("mcp-{}-{n}", std::process::id())
}

struct Session {
    child: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
    next_id: u64,
}

impl Session {
    async fn spawn(pipe: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_barwren"))
            .arg("mcp")
            .env(pipe::TEST_PIPE_ENV, pipe)
            .env("CLAUDE_PROJECT_DIR", r"C:\work\Demo")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        Self {
            stdin: child.stdin.take().unwrap(),
            stdout: BufReader::new(child.stdout.take().unwrap()).lines(),
            child,
            next_id: 0,
        }
    }

    /// Starts the server and does the handshake.
    async fn start(pipe: &str, client: &str) -> Self {
        let mut session = Self::spawn(pipe).await;
        let hello = session
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": {"name": client, "version": "1"}
                }),
            )
            .await;
        assert_eq!(hello["serverInfo"]["name"], "barwren");
        assert_eq!(hello["protocolVersion"], "2025-06-18");
        assert!(hello["instructions"].as_str().unwrap().len() < 300);
        session
            .send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await;
        session
    }

    async fn send(&mut self, message: Value) {
        let line = format!("{message}\n");
        self.stdin.write_all(line.as_bytes()).await.unwrap();
        self.stdin.flush().await.unwrap();
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        let line = timeout(PATIENCE, self.stdout.next_line()).await.unwrap();
        let answer: Value = serde_json::from_str(&line.unwrap().unwrap()).unwrap();
        assert_eq!(answer["id"], id, "{answer}");
        assert!(answer["error"].is_null(), "{answer}");
        answer["result"].clone()
    }

    /// Returns whether the tool reported an error, and its text.
    async fn tool(&mut self, name: &str, arguments: Value) -> (bool, String) {
        let result = self
            .request("tools/call", json!({"name": name, "arguments": arguments}))
            .await;
        let text = result["content"][0]["text"].as_str().unwrap().to_owned();
        (result["isError"] == true, text)
    }

    async fn ok(&mut self, name: &str, arguments: Value) -> String {
        let (is_error, text) = self.tool(name, arguments).await;
        assert!(!is_error, "{text}");
        text
    }

    /// Closes stdin and returns how long the server needed to exit.
    async fn close(mut self) -> Duration {
        drop(self.stdin);
        let started = Instant::now();
        let status = timeout(PATIENCE, self.child.wait()).await.unwrap().unwrap();
        assert!(status.success());
        started.elapsed()
    }
}

#[derive(Debug, PartialEq)]
enum Event {
    Connected,
    Request(Request),
    Closed,
}

/// The fake app answers an update with this step late.
const SLOW_STEP: &str = "slow";

/// Serves one connection after the other. Ids are `t1`, `t2`, ...; only those are known.
struct FakeApp {
    events: mpsc::UnboundedReceiver<Event>,
    task: JoinHandle<()>,
}

impl FakeApp {
    fn start(pipe: &str) -> Self {
        let (tx, events) = mpsc::unbounded_channel();
        let name = format!(r"\\.\pipe\barwren-test-{pipe}");
        let (listener, mut server) = pipe::PipeListener::bind(name).unwrap();
        let task = tokio::spawn(async move {
            let mut started = 0;
            loop {
                server.connect().await.unwrap();
                let connection = std::mem::replace(&mut server, listener.next_instance().unwrap());
                tx.send(Event::Connected).unwrap();
                let (reader, mut writer) = split(connection);
                let mut frames =
                    FrameReader::new(BufReader::new(reader), limits::MAX_REQUEST_BYTES);
                while let Ok(Some(frame)) = frames.next().await {
                    let envelope: RequestEnvelope = serde_json::from_slice(&frame).unwrap();
                    let request = envelope.request.validate().unwrap();
                    let known = |id: &str| id.starts_with('t');
                    let response = match &request {
                        Request::Start(_) => {
                            started += 1;
                            let id = format!("t{started}");
                            Response::Started { id }
                        }
                        Request::Update(task) if known(&task.id) => Response::Ok,
                        Request::Finish(task) if known(&task.id) => Response::Ok,
                        _ => Response::error(ErrorCode::UnknownTask, "unknown task"),
                    };
                    let busy = matches!(&request,
                        Request::Update(u) if u.step.as_deref() == Some(SLOW_STEP));
                    tx.send(Event::Request(request)).unwrap();
                    if busy {
                        tokio::time::sleep(Duration::from_millis(900)).await;
                    }
                    write_frame(&mut writer, &response).await.unwrap();
                }
                tx.send(Event::Closed).unwrap();
            }
        });
        Self { events, task }
    }

    async fn next(&mut self) -> Event {
        timeout(PATIENCE, self.events.recv())
            .await
            .unwrap()
            .unwrap()
    }

    async fn next_start(&mut self) -> barwren_protocol::StartTask {
        match self.next().await {
            Event::Request(Request::Start(task)) => task,
            other => panic!("{other:?}"),
        }
    }

    async fn stop(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

#[tokio::test]
async fn lists_three_small_tools() {
    let mut session = Session::start(&unique_pipe(), "inspector").await;
    let result = session.request("tools/list", json!({})).await;
    let tools = result["tools"].as_array().unwrap();
    let names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["start_task", "update_task", "finish_task"]);
    for tool in tools {
        let hints = &tool["annotations"];
        assert_eq!(hints["readOnlyHint"], false);
        assert_eq!(hints["destructiveHint"], false);
        assert_eq!(hints["openWorldHint"], false);
        assert_eq!(hints["idempotentHint"], tool["name"] != "start_task");
        assert_eq!(tool["inputSchema"]["type"], "object");
    }
    let size = result.to_string().len();
    assert!(size < 2_000, "tools/list has {size} bytes");
}

#[tokio::test]
async fn full_lifecycle_on_one_connection() {
    let pipe = unique_pipe();
    let mut app = FakeApp::start(&pipe);
    let mut session = Session::start(&pipe, "claude-code").await;

    let args = json!({"title": format!("Render\n{}", "x".repeat(200)), "total": 3, "step": "one"});
    assert_eq!(session.ok("start_task", args).await, "id: t1");
    assert_eq!(app.next().await, Event::Connected);
    let task = app.next_start().await;
    assert_eq!(task.title.chars().count(), limits::MAX_TITLE_CHARS);
    assert!(task.title.starts_with("Render x") && task.title.ends_with('…'));
    assert_eq!(task.source, Source::ClaudeCode);
    assert_eq!(task.lifetime, Lifetime::Session);
    assert_eq!(task.project.as_deref(), Some("Demo"));
    assert_eq!((task.total, task.step.as_deref()), (Some(3), Some("one")));

    let args = json!({"id": "t1", "current": 1, "step": "two"});
    assert_eq!(session.ok("update_task", args).await, "ok");
    match app.next().await {
        Event::Request(Request::Update(update)) => {
            assert_eq!((update.current, update.total), (Some(1), None));
            assert_eq!(update.step.as_deref(), Some("two"));
        }
        other => panic!("{other:?}"),
    }
    let args = json!({"id": "t1", "percent": 12.5});
    assert_eq!(session.ok("update_task", args).await, "ok");
    assert!(matches!(
        app.next().await,
        Event::Request(Request::Update(update)) if update.percent == Some(12.5)
    ));

    let args = json!({"id": "t1", "success": false, "message": "no disk space"});
    assert_eq!(session.ok("finish_task", args).await, "ok");
    assert!(matches!(
        app.next().await,
        Event::Request(Request::Finish(finish)) if finish.outcome == Outcome::Failure
    ));
    assert_eq!(session.ok("finish_task", json!({"id": "t1"})).await, "ok");
    assert!(matches!(
        app.next().await,
        Event::Request(Request::Finish(finish)) if finish.outcome == Outcome::Success
    ));

    let text = session.ok("update_task", json!({"id": "gone"})).await;
    assert!(text.contains("Continue the work"), "{text}");
    assert!(matches!(app.next().await, Event::Request(_)));

    // The connection was the same one all the time, and it ends with the server.
    assert!(session.close().await < Duration::from_secs(1));
    assert_eq!(app.next().await, Event::Closed);
}

#[tokio::test]
async fn project_argument_and_codex_source() {
    let pipe = unique_pipe();
    let mut app = FakeApp::start(&pipe);
    let mut session = Session::start(&pipe, "codex-mcp-client").await;
    let args = json!({"title": "Build", "project": "Site", "total": null});
    session.ok("start_task", args).await;
    app.next().await;
    let task = app.next_start().await;
    assert_eq!(task.source, Source::Codex);
    assert_eq!(task.project.as_deref(), Some("Site"));
}

#[tokio::test]
async fn invalid_arguments_are_tool_errors() {
    let mut session = Session::start(&unique_pipe(), "x").await;
    for (tool, args) in [
        ("start_task", json!({})),
        ("start_task", json!({"title": " \n"})),
        ("start_task", json!({"title": "a", "total": 0})),
        ("start_task", json!({"title": "a", "command": "rm"})),
        ("update_task", json!({"id": "a", "percent": 101})),
        (
            "update_task",
            json!({"id": "a", "percent": 1, "current": 1}),
        ),
        ("update_task", json!({"id": "a", "current": -1})),
        ("finish_task", json!({"id": "../a"})),
        (
            "finish_task",
            json!({"id": "a", "success": "x".repeat(900)}),
        ),
    ] {
        let (is_error, text) = session.tool(tool, args.clone()).await;
        assert!(is_error, "{tool} {args}: {text}");
        assert!(text.chars().count() <= 200, "{text}");
    }
}

#[tokio::test]
async fn app_closed() {
    let pipe = unique_pipe();
    let mut session = Session::start(&pipe, "claude-code").await;
    let text = session.ok("start_task", json!({"title": "Build"})).await;
    assert_eq!(
        text,
        "id: offline. BarWren is not running. Continue the work without a card."
    );
    let text = session.ok("update_task", json!({"id": "t9"})).await;
    assert!(text.starts_with("BarWren is not running."), "{text}");

    // The next start finds an app that was opened later. The offline task stays silent.
    let mut app = FakeApp::start(&pipe);
    session.ok("update_task", json!({"id": "offline"})).await;
    session.ok("finish_task", json!({"id": "offline"})).await;
    let text = session.ok("start_task", json!({"title": "Test"})).await;
    assert_eq!(text, "id: t1");
    assert_eq!(app.next().await, Event::Connected);
    assert_eq!(app.next_start().await.title, "Test");
}

#[tokio::test]
async fn app_frozen() {
    let pipe = unique_pipe();
    let name = format!(r"\\.\pipe\barwren-test-{pipe}");
    let (_listener, _server) = pipe::PipeListener::bind(name).unwrap();
    let mut session = Session::start(&pipe, "claude-code").await;
    let started = Instant::now();
    let text = session.ok("start_task", json!({"title": "Build"})).await;
    assert!(
        text.starts_with("id: offline. BarWren did not answer"),
        "{text}"
    );
    assert!(started.elapsed() < Duration::from_millis(1500));

    // A call in progress does not delay the exit.
    session
        .send(json!({
            "jsonrpc": "2.0", "id": 99, "method": "tools/call",
            "params": {"name": "start_task", "arguments": {"title": "Build"}}
        }))
        .await;
    assert!(session.close().await < Duration::from_secs(1));
}

/// Dropping the connection would remove every card of the session.
#[tokio::test]
async fn a_busy_app_does_not_cost_the_session_its_cards() {
    let pipe = unique_pipe();
    let mut app = FakeApp::start(&pipe);
    let mut session = Session::start(&pipe, "claude-code").await;
    session.ok("start_task", json!({"title": "One"})).await;
    let slow = json!({"id": "t1", "step": SLOW_STEP});
    assert_eq!(session.ok("update_task", slow).await, "ok");
    assert_eq!(session.ok("finish_task", json!({"id": "t1"})).await, "ok");
    assert_eq!(app.next().await, Event::Connected);
    for _ in 0..3 {
        assert!(matches!(app.next().await, Event::Request(_)));
    }
    app.stop().await;
}

#[tokio::test]
async fn reconnects_after_the_app_restarted() {
    let pipe = unique_pipe();
    let mut app = FakeApp::start(&pipe);
    let mut session = Session::start(&pipe, "claude-code").await;
    session.ok("start_task", json!({"title": "One"})).await;
    app.next().await;
    app.stop().await;

    let text = session.ok("update_task", json!({"id": "t1"})).await;
    assert!(text.starts_with("BarWren is not running."), "{text}");

    let app = FakeApp::start(&pipe);
    let text = session.ok("start_task", json!({"title": "Two"})).await;
    assert_eq!(text, "id: t1");
    app.stop().await;

    // This time no call notices the restart.
    let mut app = FakeApp::start(&pipe);
    let text = session.ok("start_task", json!({"title": "Three"})).await;
    assert_eq!(text, "id: t1");
    app.next().await;
    assert_eq!(app.next_start().await.title, "Three");
}

#[tokio::test]
async fn exits_when_stdin_closes() {
    let session = Session::spawn(&unique_pipe()).await;
    assert!(session.close().await < Duration::from_secs(1));
    let session = Session::start(&unique_pipe(), "claude-code").await;
    assert!(session.close().await < Duration::from_secs(1));
}
