use std::io::BufRead;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use barwren_protocol::client::{Client, ClientError};
use barwren_protocol::frame::{FrameReader, write_frame};
use barwren_protocol::{Request, limits, pipe};
use tokio::io::{BufReader, split};

fn unique(name: &str) -> String {
    format!(r"\\.\pipe\barwren-test-{name}-{}", std::process::id())
}

#[tokio::test]
async fn owner_can_connect_and_exchange_messages() {
    let name = unique("roundtrip");
    let (_listener, server) = pipe::PipeListener::bind(name.clone()).unwrap();
    let client = pipe::open_client(&name).unwrap();
    server.connect().await.unwrap();
    let (reader, _writer) = split(server);
    let (_reader, mut writer) = split(client);
    write_frame(&mut writer, &Request::List).await.unwrap();
    let mut frames = FrameReader::new(BufReader::new(reader), 100);
    assert_eq!(frames.next().await.unwrap().unwrap(), br#"{"type":"list"}"#);
}

/// Lowers its own integrity level for good, so it runs in a child process.
#[test]
fn refuses_a_pipe_of_a_low_integrity_process() {
    use tokio::net::windows::named_pipe::ServerOptions;
    const CHILD: &str = "BARWREN_LOW_INTEGRITY_PIPE";
    if let Ok(name) = std::env::var(CHILD) {
        lower_integrity();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _guard = runtime.enter();
        let _server = ServerOptions::new().create(&name).unwrap();
        println!("ready");
        std::io::stdin().read_line(&mut String::new()).unwrap();
        return;
    }
    let name = unique("low");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "refuses_a_pipe_of_a_low_integrity_process",
            "--exact",
            "--nocapture",
        ])
        .env(CHILD, &name)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // Stays open until the child ends, because the test runner in it still prints.
    let mut lines =
        BufRead::lines(std::io::BufReader::new(child.stdout.take().unwrap())).map_while(Result::ok);
    let ready = lines.any(|line| line.contains("ready"));
    assert!(ready, "the low-integrity pipe was not created");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _guard = runtime.enter();
    let error = pipe::open_client(&name).unwrap_err();
    drop(child.stdin.take());
    child.wait().unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("sandboxed"), "{error}");
}

fn lower_integrity() {
    use std::ptr;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows_sys::Win32::Security::{
        PSID, SID_AND_ATTRIBUTES, SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_MANDATORY_LABEL,
        TOKEN_QUERY, TokenIntegrityLevel,
    };
    use windows_sys::Win32::System::SystemServices::SE_GROUP_INTEGRITY;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let low: Vec<u16> = "S-1-16-4096\0".encode_utf16().collect();
    // SAFETY: all pointers are valid for the calls; the leaked SID ends with the process.
    unsafe {
        let mut sid: PSID = ptr::null_mut();
        assert_ne!(ConvertStringSidToSidW(low.as_ptr(), &mut sid), 0);
        let mut token: HANDLE = ptr::null_mut();
        let access = TOKEN_ADJUST_DEFAULT | TOKEN_QUERY;
        assert_ne!(OpenProcessToken(GetCurrentProcess(), access, &mut token), 0);
        let label = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: sid,
                Attributes: SE_GROUP_INTEGRITY as u32,
            },
        };
        let size = size_of_val(&label) as u32;
        let set = SetTokenInformation(token, TokenIntegrityLevel, (&raw const label).cast(), size);
        assert_ne!(set, 0);
        CloseHandle(token);
    }
}

#[tokio::test]
async fn a_second_server_cannot_take_the_name() {
    let name = unique("squat");
    let _first = pipe::PipeListener::bind(name.clone()).unwrap();
    assert!(pipe::PipeListener::bind(name).is_err());
}

/// One test, because it changes the process environment.
#[tokio::test]
async fn client_never_waits_longer_than_its_budget() {
    let key = format!("budget-{}", std::process::id());
    // SAFETY: no other test in this binary reads or writes the environment.
    unsafe { std::env::set_var(pipe::TEST_PIPE_ENV, &key) };

    let error = Client::connect(limits::CONNECT_BUDGET).await.unwrap_err();
    assert!(matches!(error, ClientError::NotRunning), "{error:?}");

    // A frozen app: the pipe exists, but nobody answers.
    let (_listener, _server) = pipe::PipeListener::bind(pipe::pipe_name().unwrap()).unwrap();
    let started = Instant::now();
    let mut client = Client::connect(limits::CONNECT_BUDGET).await.unwrap();
    let error = client
        .call(Request::List, limits::CONNECT_BUDGET)
        .await
        .unwrap_err();
    assert!(matches!(error, ClientError::Timeout), "{error:?}");

    // All instances are busy.
    let error = Client::connect(limits::CONNECT_BUDGET).await.unwrap_err();
    assert!(matches!(error, ClientError::Timeout), "{error:?}");
    assert!(started.elapsed() < Duration::from_millis(900));
}
