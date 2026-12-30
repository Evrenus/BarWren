//! The server without a window, on a private pipe, against well-behaved and hostile clients.

use std::io;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use barwren_app::hub::{Hub, StoreHandle};
use barwren_app::server::{self, ServerHandle, Timeouts};
use barwren_protocol::frame::{FrameReader, write_frame};
use barwren_protocol::{
    ErrorCode, FinishTask, Lifetime, Outcome, Request, RequestEnvelope, Response, Source,
    StartTask, TaskSummary, UpdateTask, limits, pipe,
};
use tokio::io::{AsyncWriteExt, BufReader, ReadHalf, WriteHalf, split};
use tokio::net::windows::named_pipe::NamedPipeClient;
use tokio::time::{Instant, sleep, timeout};

const PATIENCE: Duration = Duration::from_secs(5);

struct App {
    store: StoreHandle,
    name: String,
    _server: ServerHandle,
}

impl App {
    fn new() -> Self {
        Self::with(Timeouts::default())
    }

    fn with(timeouts: Timeouts) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let process = std::process::id();
        let name = format!(r"\\.\pipe\barwren-test-app-{process}-{number}");
        let store = Hub::new();
        let server = server::spawn_with(store.clone(), name.clone(), timeouts).unwrap();
        Self {
            store,
            name,
            _server: server,
        }
    }

    async fn connect(&self) -> Client {
        Client::new(open(&self.name).await)
    }

    fn cards(&self) -> usize {
        self.store.access(|store, now| store.cards(now).len())
    }

    async fn wait_for_cards(&self, count: usize) {
        let begin = Instant::now();
        while self.cards() != count {
            assert!(begin.elapsed() < PATIENCE, "still {} cards", self.cards());
            sleep(Duration::from_millis(5)).await;
        }
    }
}

async fn open(name: &str) -> NamedPipeClient {
    let begin = Instant::now();
    loop {
        match pipe::open_client(name) {
            Ok(client) => return client,
            // All instances are busy for a moment.
            Err(e) if e.raw_os_error() == Some(231) && begin.elapsed() < PATIENCE => {
                sleep(Duration::from_millis(1)).await;
            }
            Err(e) => panic!("{e}"),
        }
    }
}

struct Client {
    reader: FrameReader<BufReader<ReadHalf<NamedPipeClient>>>,
    writer: WriteHalf<NamedPipeClient>,
}

impl Client {
    fn new(stream: NamedPipeClient) -> Self {
        let (reader, writer) = split(stream);
        Self {
            reader: FrameReader::new(BufReader::new(reader), limits::MAX_RESPONSE_BYTES),
            writer,
        }
    }

    async fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.writer.write_all(bytes).await
    }

    /// `None` when the server has closed the connection.
    async fn receive(&mut self) -> Option<Response> {
        let frame = timeout(PATIENCE, self.reader.next())
            .await
            .expect("no answer and not closed");
        let frame = frame.ok().flatten()?;
        Some(serde_json::from_slice(&frame).unwrap())
    }

    async fn call(&mut self, request: Request) -> Response {
        write_frame(&mut self.writer, &RequestEnvelope::new(request))
            .await
            .unwrap();
        self.receive().await.expect("closed")
    }

    async fn start(&mut self, lifetime: Lifetime) -> String {
        match self.call(start(lifetime)).await {
            Response::Started { id } => id,
            other => panic!("{other:?}"),
        }
    }

    async fn list(&mut self) -> Vec<TaskSummary> {
        match self.call(Request::List).await {
            Response::Tasks { tasks } => tasks,
            other => panic!("{other:?}"),
        }
    }
}

fn start(lifetime: Lifetime) -> Request {
    Request::Start(StartTask {
        title: "Job".into(),
        source: Source::Codex,
        lifetime,
        project: None,
        step: None,
        total: None,
        elapsed_ms: 0,
    })
}

fn percent(id: &str, value: f64) -> Request {
    Request::Update(UpdateTask {
        id: id.into(),
        percent: Some(value),
        ..UpdateTask::default()
    })
}

fn finish(id: &str, outcome: Outcome) -> Request {
    Request::Finish(FinishTask {
        id: id.into(),
        outcome,
        message: None,
    })
}

fn code(response: Option<Response>) -> ErrorCode {
    match response {
        Some(Response::Error { code, .. }) => code,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn malformed_requests_close_only_their_connection() {
    let app = App::new();
    let mut good = app.connect().await;
    let id = good.start(Lifetime::Process).await;
    for bytes in [
        &b"hello\n"[..],
        b"\n",
        b"\x00\xff\xfe\n",
        b"{\"v\":1,\"request\":{\"type\":\"exec\"}}\n",
        b"{\"v\":1,\"request\":{\"type\":\"list\"},\"x\":1}\n",
        b"GET / HTTP/1.1\r\n\r\n",
    ] {
        let mut bad = app.connect().await;
        bad.send(bytes).await.unwrap();
        assert_eq!(code(bad.receive().await), ErrorCode::Malformed);
        assert_eq!(bad.receive().await, None);
    }
    assert_eq!(good.call(percent(&id, 5.0)).await, Response::Ok);
}

#[tokio::test]
async fn oversized_requests_are_refused_without_a_newline() {
    let app = App::new();
    let mut client = app.connect().await;
    client
        .send(&vec![b' '; limits::MAX_REQUEST_BYTES + 1])
        .await
        .unwrap();
    assert_eq!(code(client.receive().await), ErrorCode::Malformed);
    assert_eq!(client.receive().await, None);

    // A client that never stops writing gets a broken pipe.
    let mut client = app.connect().await;
    let chunk = vec![b'a'; 64 * 1024];
    let endless = async { while client.send(&chunk).await.is_ok() {} };
    timeout(PATIENCE, endless).await.unwrap();
    assert!(app.connect().await.list().await.is_empty());
}

#[tokio::test]
async fn a_wrong_version_has_its_own_answer() {
    let app = App::new();
    let mut client = app.connect().await;
    client
        .send(b"{\"v\":2,\"request\":{\"type\":\"new\"}}\n")
        .await
        .unwrap();
    assert_eq!(code(client.receive().await), ErrorCode::UnsupportedVersion);
    assert!(client.list().await.is_empty());
}

#[tokio::test]
async fn a_flood_is_limited_and_then_closed() {
    let app = App::new();
    let mut flood = app.connect().await;
    let mut other = app.connect().await;
    let (mut accepted, mut limited) = (0, 0);
    let begin = Instant::now();
    loop {
        let list = RequestEnvelope::new(Request::List);
        if write_frame(&mut flood.writer, &list).await.is_err() {
            break;
        }
        match flood.receive().await {
            Some(Response::Tasks { .. }) => accepted += 1,
            Some(Response::Error {
                code: ErrorCode::RateLimited,
                ..
            }) => limited += 1,
            Some(other) => panic!("{other:?}"),
            None => break,
        }
        assert!(begin.elapsed() < PATIENCE, "the flood was not stopped");
    }
    let seconds = begin.elapsed().as_secs_f64();
    let allowed = f64::from(limits::RATE_BURST) + seconds * f64::from(limits::RATE_PER_SECOND);
    assert!(f64::from(accepted) <= allowed + 1.0, "{accepted}");
    assert!(accepted >= limits::RATE_BURST, "{accepted}");
    assert!(limited >= 50, "{limited}");
    assert!(other.list().await.is_empty());
}

#[tokio::test]
async fn at_most_64_tasks() {
    let app = App::new();
    let mut client = app.connect().await;
    for _ in 0..limits::MAX_ACTIVE_TASKS {
        client.start(Lifetime::Detached).await;
    }
    let response = client.call(start(Lifetime::Detached)).await;
    assert_eq!(code(Some(response)), ErrorCode::TooManyTasks);
    let mut other = app.connect().await;
    let tasks = other.list().await;
    assert_eq!(tasks.len(), limits::MAX_ACTIVE_TASKS);
    let response = other.call(start(Lifetime::Process)).await;
    assert_eq!(code(Some(response)), ErrorCode::TooManyTasks);
    let done = other.call(finish(&tasks[0].id, Outcome::Success)).await;
    assert_eq!(done, Response::Ok);
    other.start(Lifetime::Process).await;
}

#[tokio::test]
async fn other_connections_cannot_touch_an_attached_task() {
    let app = App::new();
    let mut owner = app.connect().await;
    let mut other = app.connect().await;
    for lifetime in [Lifetime::Process, Lifetime::Session] {
        let id = owner.start(lifetime).await;
        for request in [
            percent(&id, 50.0),
            finish(&id, Outcome::Success),
            finish(&id, Outcome::Failure),
        ] {
            let response = other.call(request).await;
            assert_eq!(code(Some(response)), ErrorCode::UnknownTask);
        }
        assert_eq!(owner.call(percent(&id, 60.0)).await, Response::Ok);
    }
}

#[tokio::test]
async fn a_closed_connection_removes_its_cards_but_not_detached_ones() {
    let app = App::new();
    let mut client = app.connect().await;
    client.start(Lifetime::Process).await;
    client.start(Lifetime::Session).await;
    let detached = client.start(Lifetime::Detached).await;
    assert_eq!(app.cards(), 3);
    drop(client);
    app.wait_for_cards(1).await;

    let mut other = app.connect().await;
    assert_eq!(other.list().await[0].id, detached);
    assert_eq!(other.call(percent(&detached, 5.0)).await, Response::Ok);
    assert!(app.store.access(|s, _| s.take_failures()).is_empty());
}

#[tokio::test]
async fn a_finished_card_outlives_its_connection() {
    let app = App::new();
    let mut client = app.connect().await;
    let id = client.start(Lifetime::Process).await;
    // Leaves without waiting for the answer.
    let envelope = RequestEnvelope::new(finish(&id, Outcome::Failure));
    write_frame(&mut client.writer, &envelope).await.unwrap();
    drop(client);
    let failed = |app: &App| app.store.access(|s, _| s.take_failures().len());
    let begin = Instant::now();
    while failed(&app) == 0 {
        assert!(begin.elapsed() < PATIENCE);
        sleep(Duration::from_millis(5)).await;
    }
    sleep(Duration::from_millis(300)).await;
    assert_eq!(app.cards(), 1);
}

#[tokio::test]
async fn too_many_connections_are_refused_and_recover() {
    let app = App::new();
    let mut clients = Vec::new();
    for _ in 0..limits::MAX_CONNECTIONS {
        let mut client = app.connect().await;
        assert!(client.list().await.is_empty());
        clients.push(client);
    }
    for _ in 0..3 {
        let mut refused = app.connect().await;
        assert_eq!(code(refused.receive().await), ErrorCode::RateLimited);
        assert_eq!(refused.receive().await, None);
    }
    assert!(clients[0].list().await.is_empty());
    clients.truncate(10);
    let begin = Instant::now();
    loop {
        let mut client = app.connect().await;
        let list = RequestEnvelope::new(Request::List);
        let _ = write_frame(&mut client.writer, &list).await;
        if let Some(Response::Tasks { .. }) = client.receive().await {
            break;
        }
        assert!(begin.elapsed() < PATIENCE);
        sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_client_that_never_reads_is_disconnected() {
    let app = App::with(Timeouts {
        write: Duration::from_millis(300),
        ..Timeouts::default()
    });
    let mut other = app.connect().await;
    for _ in 0..40 {
        other.start(Lifetime::Detached).await;
    }
    let mut slow = app.connect().await;
    slow.start(Lifetime::Process).await;
    app.wait_for_cards(41).await;
    // The answers do not fit into the pipe.
    let list = serde_json::to_vec(&RequestEnvelope::new(Request::List)).unwrap();
    let mut lists = [list.as_slice(), b"\n"].concat();
    lists = lists.repeat(90);
    let _ = slow.send(&lists).await;
    // Its card goes although the client still holds its end of the pipe.
    app.wait_for_cards(40).await;
    assert_eq!(other.list().await.len(), 40);
    drop(slow);
}

#[tokio::test]
async fn idle_connections_are_closed_unless_they_own_a_running_task() {
    let app = App::with(Timeouts {
        idle: Duration::from_millis(400),
        ..Timeouts::default()
    });
    let mut idle = app.connect().await;
    let mut owner = app.connect().await;
    let id = owner.start(Lifetime::Process).await;
    let mut slow_writer = app.connect().await;
    let begin = Instant::now();
    // Single bytes do not count as a request.
    while slow_writer.send(b" ").await.is_ok() {
        assert!(begin.elapsed() < PATIENCE);
        sleep(Duration::from_millis(50)).await;
    }
    assert!(begin.elapsed() >= Duration::from_millis(350));
    assert_eq!(idle.receive().await, None);
    assert_eq!(app.cards(), 1);
    let done = owner.call(finish(&id, Outcome::Success)).await;
    assert_eq!(done, Response::Ok);
    assert_eq!(owner.receive().await, None);
}

#[tokio::test]
async fn the_pipe_name_can_be_taken_only_once() {
    let app = App::new();
    assert!(server::spawn(Hub::new(), app.name.clone()).is_err());
    assert!(app.connect().await.list().await.is_empty());
}

#[tokio::test]
async fn clients_that_leave_at_once_do_no_harm() {
    let app = App::new();
    for _ in 0..300 {
        drop(open(&app.name).await);
    }
    assert!(app.connect().await.list().await.is_empty());
}
