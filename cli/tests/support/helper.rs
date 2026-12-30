//! Plays the job in the end-to-end tests: `barwren-test-helper <action> [arguments]`.

use std::io::{Read, Write, stderr, stdin, stdout};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio, exit};
use std::thread::sleep;
use std::time::Duration;

use windows_sys::Win32::System::Console::{
    CTRL_BREAK_EVENT, CTRL_C_EVENT, GenerateConsoleCtrlEvent, SetConsoleCtrlHandler,
};
use windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;
use windows_sys::core::BOOL;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let text = |i: usize| args[i].as_str();
    let number = |i: usize| args[i].parse::<i64>().expect("a number");
    match text(0) {
        "exit" => exit(number(1) as i32),
        "raw" => {
            write_out(b"start\r 10%\r 20%\xff\xfe\x00\x1b[31mred\r\nno newline \xc3");
            stderr().write_all(b"\xe9 problem\r\n\n").unwrap();
            exit(7);
        }
        "echo" => {
            write_out(args[2..].join(" ").as_bytes());
            exit(number(1) as i32);
        }
        "stdin" => {
            let mut input = Vec::new();
            stdin().read_to_end(&mut input).unwrap();
            write_out(&input);
        }
        "large" => {
            let line = [b'x'; 1023];
            for _ in 0..number(1) {
                write_out(&line);
                write_out(b"\n");
            }
        }
        "interleave" => {
            for i in 0..number(1) {
                write_out(format!("out {i}\n").as_bytes());
                stderr().write_all(format!("err {i}\n").as_bytes()).unwrap();
            }
        }
        "until-broken" => {
            for _ in 0..500 {
                if stdout().write_all(b"line\n").is_err() {
                    exit(33);
                }
                sleep(Duration::from_millis(10));
            }
        }
        "args" => std::fs::write(text(1), format!("{:?}", &args[2..])).unwrap(),
        "steps" => {
            for i in 1..=number(1) {
                write_out(format!("[{i}/{}] work\n", number(1)).as_bytes());
                sleep(Duration::from_millis(number(2) as u64));
            }
        }
        "sleep" => sleep(Duration::from_secs(number(1) as u64)),
        "chatter" => loop {
            write_out(b"still here\n");
            sleep(Duration::from_millis(100));
        },
        "daemon" => {
            let mut daemon = Command::new(std::env::current_exe().unwrap());
            daemon.args(&args[3..]);
            if text(2) == "detached" {
                daemon
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
            }
            publish(text(1), daemon.spawn().unwrap().id());
            write_out(b"started\n");
        }
        "tree" => {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["sleep", "60"])
                .spawn()
                .unwrap();
            publish(text(1), child.id());
            child.wait().unwrap();
        }
        "stubborn" => {
            ignore_signals();
            publish(text(1), std::process::id());
            sleep(Duration::from_secs(60));
        }
        "console" => console(&args[1..]),
        other => panic!("unknown action {other}"),
    }
}

/// `console <break|interrupt-twice> <ready file> <result file> <program> [arguments]`
///
/// Runs a program on our private console, sends signals to it and stores its exit code.
fn console(args: &[String]) {
    ignore_signals();
    // SAFETY: a null handler only sets a flag: children do receive Ctrl+C.
    unsafe { SetConsoleCtrlHandler(None, 0) };
    let twice = args[0] == "interrupt-twice";
    let mut child = Command::new(&args[3])
        .args(&args[4..])
        .creation_flags(if twice { 0 } else { CREATE_NEW_PROCESS_GROUP })
        .spawn()
        .unwrap();
    while !Path::new(&args[1]).exists() {
        sleep(Duration::from_millis(10));
    }
    // SAFETY: plain values.
    let send = |kind, group| unsafe { GenerateConsoleCtrlEvent(kind, group) };
    if twice {
        assert_ne!(send(CTRL_C_EVENT, 0), 0);
        sleep(Duration::from_millis(500));
        assert!(child.try_wait().unwrap().is_none(), "ended too early");
        assert_ne!(send(CTRL_C_EVENT, 0), 0);
    } else {
        assert_ne!(send(CTRL_BREAK_EVENT, child.id()), 0);
    }
    let code = child.wait().unwrap().code().unwrap();
    publish(&args[2], code);
}

fn ignore_signals() {
    unsafe extern "system" fn ignore(_: u32) -> BOOL {
        1
    }
    // SAFETY: the handler is a plain function without state.
    unsafe { SetConsoleCtrlHandler(Some(ignore), 1) };
}

/// A reader never sees a half-written file.
fn publish(path: &str, value: impl ToString) {
    let temporary = format!("{path}.tmp");
    std::fs::write(&temporary, value.to_string()).unwrap();
    std::fs::rename(temporary, path).unwrap();
}

fn write_out(bytes: &[u8]) {
    let mut out = stdout();
    out.write_all(bytes).unwrap();
    out.flush().unwrap();
}
