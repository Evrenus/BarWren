//! A fake app, and helpers to run the real binary against it.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use barwren_protocol::frame::{FrameReader, write_frame};
use barwren_protocol::pipe::PipeListener;
use barwren_protocol::{
    ErrorCode, FinishTask, Progress, Request, RequestEnvelope, Response, Source, StartTask,
    TaskState, TaskSummary, UpdateTask, limits,
};
use tokio::io::{BufReader, split};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::runtime::Runtime;
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// A private pipe name and folder for one test.
pub struct Space {
    pub key: String,
    pub dir: PathBuf,
}

impl Space {
    pub fn new() -> Self {
        let key = format!(
            "e2e-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let dir = std::env::temp_dir().join(format!("barwren {key}"));
        std::fs::create_dir_all(&dir).unwrap();
        Self { key, dir }
    }

    pub fn file(&self, name: &str) -> String {
        self.dir.join(name).to_str().unwrap().to_owned()
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_barwren"));
        command.env("BARWREN_TEST_PIPE", &self.key);
        for agent in [
            "CODEX_THREAD_ID",
            "CODEX_CI",
            "CLAUDECODE",
            "CLAUDE_CODE_CHILD_SESSION",
        ] {
            command.env_remove(agent);
        }
        command.stdin(Stdio::null());
        command
    }

    /// `barwren run <options> -- <helper> <action>`
    pub fn run(&self, options: &[&str], action: &[&str]) -> Command {
        let mut command = self.command();
        command
            .arg("run")
            .args(options)
            .arg("--")
            .arg(helper())
            .args(action);
        command
    }

    pub fn app(&self) -> FakeApp {
        FakeApp::start(&self.key, Behavior::Normal)
    }

    pub fn app_that(&self, behavior: Behavior) -> FakeApp {
        FakeApp::start(&self.key, behavior)
    }
}

impl Drop for Space {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub fn helper() -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_barwren"))
        .with_file_name("examples")
        .join("barwren-test-helper.exe");
    assert!(
        path.exists(),
        "build the helper first: cargo build -p barwren-cli --examples"
    );
    path
}

pub fn timed(command: &mut Command) -> (Output, Duration) {
    let started = Instant::now();
    let output = command.output().unwrap();
    (output, started.elapsed())
}

#[track_caller]
pub fn wait_until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "no {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[track_caller]
pub fn read_number(path: &str) -> i64 {
    wait_until(path, || std::fs::read_to_string(path).ok())
        .parse()
        .unwrap()
}

pub fn is_running(pid: i64) -> bool {
    // SAFETY: plain values; the handle is checked and closed.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid as u32);
        if handle.is_null() {
            return false;
        }
        let running = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
        CloseHandle(handle);
        running
    }
}

pub fn kill(pid: i64) {
    // SAFETY: plain values; the handle is checked and closed.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid as u32);
        if !handle.is_null() {
            TerminateProcess(handle, 1);
            CloseHandle(handle);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Behavior {
    Normal,
    /// Accepts connections and reads, but never answers.
    Frozen,
    /// The user closes every card at once.
    Dismisses,
}

#[derive(Default)]
struct Log {
    frames: Vec<(Instant, Vec<u8>)>,
    closed: u32,
}

pub struct FakeApp {
    log: Arc<Mutex<Log>>,
    _runtime: Runtime,
}

impl FakeApp {
    fn start(key: &str, behavior: Behavior) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let log = Arc::new(Mutex::new(Log::default()));
        let name = format!(r"\\.\pipe\barwren-test-{key}");
        let _guard = runtime.enter();
        let (listener, mut server) = PipeListener::bind(name).unwrap();
        let shared = Arc::clone(&log);
        runtime.spawn(async move {
            loop {
                server.connect().await.unwrap();
                let connected = std::mem::replace(&mut server, listener.next_instance().unwrap());
                tokio::spawn(serve(connected, Arc::clone(&shared), behavior));
            }
        });
        drop(_guard);
        Self {
            log,
            _runtime: runtime,
        }
    }

    pub fn raw(&self) -> Vec<u8> {
        let log = self.log.lock().unwrap();
        log.frames.iter().flat_map(|(_, f)| f.clone()).collect()
    }

    /// Every request with its arrival time. All of them must pass the app's own validation.
    pub fn requests(&self) -> Vec<(Instant, Request)> {
        let log = self.log.lock().unwrap();
        log.frames
            .iter()
            .map(|(at, frame)| {
                assert!(frame.len() <= limits::MAX_REQUEST_BYTES);
                let envelope: RequestEnvelope = serde_json::from_slice(frame).unwrap();
                (*at, envelope.request.validate().unwrap())
            })
            .collect()
    }

    pub fn starts(&self) -> Vec<StartTask> {
        self.pick(|r| match r {
            Request::Start(start) => Some(start),
            _ => None,
        })
    }

    pub fn updates(&self) -> Vec<UpdateTask> {
        self.pick(|r| match r {
            Request::Update(update) => Some(update),
            _ => None,
        })
    }

    pub fn finishes(&self) -> Vec<FinishTask> {
        self.pick(|r| match r {
            Request::Finish(finish) => Some(finish),
            _ => None,
        })
    }

    pub fn closed_connections(&self) -> u32 {
        self.log.lock().unwrap().closed
    }

    fn pick<T>(&self, choose: impl Fn(Request) -> Option<T>) -> Vec<T> {
        self.requests()
            .into_iter()
            .filter_map(|(_, r)| choose(r))
            .collect()
    }
}

async fn serve(server: NamedPipeServer, log: Arc<Mutex<Log>>, behavior: Behavior) {
    let (reader, mut writer) = split(server);
    let mut frames = FrameReader::new(BufReader::new(reader), limits::MAX_REQUEST_BYTES);
    while let Ok(Some(frame)) = frames.next().await {
        log.lock()
            .unwrap()
            .frames
            .push((Instant::now(), frame.clone()));
        if behavior == Behavior::Frozen {
            continue;
        }
        let envelope: RequestEnvelope = serde_json::from_slice(&frame).unwrap();
        let response = match envelope.request {
            Request::Start(_) => Response::Started { id: "card1".into() },
            Request::List => Response::Tasks {
                tasks: vec![TaskSummary {
                    id: "card1".into(),
                    title: "Build".into(),
                    source: Source::Other,
                    project: None,
                    step: None,
                    state: TaskState::Running,
                    progress: Progress::Steps {
                        current: 3,
                        total: 15,
                    },
                    elapsed_ms: 1000,
                }],
            },
            Request::Update(UpdateTask { id, .. }) | Request::Finish(FinishTask { id, .. })
                if behavior == Behavior::Dismisses || id != "card1" =>
            {
                Response::error(ErrorCode::UnknownTask, "no such card")
            }
            _ => Response::Ok,
        };
        if write_frame(&mut writer, &response).await.is_err() {
            break;
        }
    }
    log.lock().unwrap().closed += 1;
}
