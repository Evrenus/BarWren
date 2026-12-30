//! The compiled binary against a fake app on a private pipe. Release builds have no private pipes.
#![cfg(debug_assertions)]

mod common;

use std::io::{Read, Write};
use std::os::windows::io::AsHandle;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use barwren_protocol::{Lifetime, Outcome, Source};
use common::{Behavior, Space, helper, is_running, kill, read_number, timed, wait_until};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

const INTERRUPTED: i64 = -1_073_741_510;
/// Generous, because test machines are busy. The real limit is 300 ms.
const MAX_OVERHEAD: Duration = Duration::from_millis(1500);

#[test]
fn keeps_the_exit_code() {
    let space = Space::new();
    let app = space.app();
    let codes = [0, 1, 3, 255, 256, -1_073_741_819, -1];
    for code in codes {
        let status = space
            .run(&[], &["exit", &code.to_string()])
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(code));
    }
    let finishes = app.finishes();
    let messages: Vec<_> = finishes.iter().map(|f| f.message.as_deref()).collect();
    assert_eq!(
        messages,
        [
            None,
            Some("Exit code 1"),
            Some("Exit code 3"),
            Some("Exit code 255"),
            Some("Exit code 256"),
            Some("Exit code 0xC0000005"),
            Some("Exit code 0xFFFFFFFF"),
        ]
    );
    assert_eq!(finishes[0].outcome, Outcome::Success);
    assert!(
        finishes[1..]
            .iter()
            .all(|f| f.outcome == Outcome::Failure && f.id == "card1")
    );
    assert_eq!(app.starts().len(), codes.len());
}

#[test]
fn an_interrupted_job_just_disappears() {
    let space = Space::new();
    let app = space.app();
    let code = INTERRUPTED.to_string();
    let status = space.run(&[], &["exit", &code]).status().unwrap();
    assert_eq!(status.code(), Some(INTERRUPTED as i32));
    assert!(app.finishes().is_empty());
}

/// Output, exit code and speed with a closed, a frozen and a working app.
#[test]
fn never_changes_the_job() {
    let direct = || {
        let mut command = Command::new(helper());
        command.arg("raw").stdin(Stdio::null());
        timed(&mut command)
    };
    direct();
    let (expected, direct_time) = direct();
    for behavior in [None, Some(Behavior::Frozen), Some(Behavior::Normal)] {
        let space = Space::new();
        let _app = behavior.map(|b| space.app_that(b));
        let (output, time) = timed(&mut space.run(&[], &["raw"]));
        assert_eq!(output.stdout, expected.stdout, "{behavior:?}");
        assert_eq!(output.stderr, expected.stderr, "{behavior:?}");
        assert_eq!(output.status.code(), Some(7), "{behavior:?}");
        assert!(
            time < direct_time + MAX_OVERHEAD,
            "{behavior:?}: {time:?} instead of {direct_time:?}"
        );
    }
}

#[test]
fn passes_large_output_and_input() {
    let space = Space::new();
    let output = space.run(&[], &["large", "20000"]).output().unwrap();
    assert_eq!(output.stdout.len(), 20_000 * 1024);

    let mut child = space
        .run(&[], &["stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"in\r\n\xff")
        .unwrap();
    assert_eq!(child.wait_with_output().unwrap().stdout, b"in\r\n\xff");
}

/// `2>&1`: both streams lead to one pipe, and their order must stay.
#[test]
fn keeps_the_order_of_merged_output() {
    let space = Space::new();
    let (mut reader, writer) = std::io::pipe().unwrap();
    // The same kernel object twice, as a shell does it.
    let same = writer.as_handle().try_clone_to_owned().unwrap();
    let mut command = space.run(&[], &["interleave", "2000"]);
    command.stdout(writer).stderr(same);
    let mut child = command.spawn().unwrap();
    drop(command);
    let mut text = String::new();
    reader.read_to_string(&mut text).unwrap();
    child.wait().unwrap();
    let expected: String = (0..2000).map(|i| format!("out {i}\nerr {i}\n")).collect();
    assert!(text == expected, "the order changed");
}

#[test]
fn the_job_notices_a_closed_reader() {
    let space = Space::new();
    let mut child = space
        .run(&[], &["until-broken"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut first = [0; 5];
    child.stdout.take().unwrap().read_exact(&mut first).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(33));
}

#[test]
fn reports_programs_that_cannot_run() {
    let space = Space::new();
    let app = space.app();
    let output = space
        .command()
        .args(["run", "--", "barwren-no-such-program", "secret"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(127));
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(message.contains("cmd /c"), "{message}");
    assert!(!message.contains("secret"), "{message}");

    let batch = space.file("tool.cmd");
    std::fs::write(&batch, "@echo ran\r\n").unwrap();
    let output = space
        .command()
        .args(["run", "--", &batch, "a\r\nb"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(126));
    assert!(output.stdout.is_empty());

    let fake = space.file("fake.exe");
    std::fs::write(&fake, "not a program").unwrap();
    let status = space.command().args(["run", "--", &fake]).output().unwrap();
    assert_eq!(status.status.code(), Some(126));

    let usage = space
        .command()
        .args(["run", "--pattern", "(", "--", &batch])
        .output()
        .unwrap();
    assert_eq!(usage.status.code(), Some(2));
    assert!(usage.stdout.is_empty());
    assert!(app.requests().is_empty());
}

#[test]
fn batch_files_receive_arguments_intact() {
    let space = Space::new();
    let bin = space.dir.join("bin");
    std::fs::create_dir(&bin).unwrap();
    // A shell script with the same name, as npm installs it.
    std::fs::write(bin.join("tool"), "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::write(
        bin.join("tool.cmd"),
        format!(
            "@\"{}\" args \"%~dp0out.txt\" %*\r\n@exit /b 5\r\n",
            helper().display()
        ),
    )
    .unwrap();
    let nasty = [
        "a b",
        "",
        "say \"hi\"",
        "x&echo hacked>hacked.txt",
        "\"&echo hacked>hacked.txt&\"",
        "\" & echo hacked>hacked.txt",
        "100%",
        "%PATH%",
        "%%PATH%%",
        "^caret^",
        "a|b",
        "<in>",
        "!bang!",
        "(x)",
        "trail\\",
        "tr ail\\",
        "ğ 日本",
        "--flag=1,2;3",
    ];
    let path = format!("{};{}", bin.display(), std::env::var("PATH").unwrap());
    let output = space
        .command()
        .current_dir(&space.dir)
        .env("PATH", path)
        .args(["run", "--", "tool"])
        .args(nasty)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(5), "{output:?}");
    let received = std::fs::read_to_string(bin.join("out.txt")).unwrap();
    assert_eq!(received, format!("{nasty:?}"));
    assert!(!space.dir.join("hacked.txt").exists());
}

#[test]
fn a_background_process_survives_and_does_not_hold_us() {
    let space = Space::new();
    let app = space.app();
    let pid_file = space.file("pid");
    let action = ["daemon", &pid_file, "detached", "sleep", "60"];
    // `output` returns only when nobody holds our pipes any more.
    let (output, time) = timed(&mut space.run(&[], &action));
    let pid = read_number(&pid_file);
    assert_eq!(output.stdout, b"started\n");
    assert_eq!(output.status.code(), Some(0));
    assert!(time < Duration::from_secs(10), "{time:?}");
    sleep(Duration::from_millis(300));
    assert!(is_running(pid));
    kill(pid);
    assert_eq!(app.finishes().len(), 1);
}

#[test]
fn survivors_that_hold_the_output_delay_us_only_shortly() {
    for (action, limit) in [(&["sleep", "60"][..], 8), (&["chatter"][..], 18)] {
        let space = Space::new();
        let pid_file = space.file("pid");
        let action = [&["daemon", &pid_file, "attached"], action].concat();
        let (output, time) = timed(&mut space.run(&[], &action));
        let pid = read_number(&pid_file);
        assert_eq!(output.status.code(), Some(0));
        assert!(output.stdout.starts_with(b"started\n") || output.stdout.ends_with(b"here\n"));
        assert!(time < Duration::from_secs(limit), "{time:?}");
        // Without us it would also have to live with a closed pipe.
        kill(pid);
    }
}

#[test]
fn killing_barwren_kills_the_tree() {
    let space = Space::new();
    let app = space.app();
    let pid_file = space.file("pid");
    let mut child = space.run(&[], &["tree", &pid_file]).spawn().unwrap();
    let pid = read_number(&pid_file);
    wait_until("card", || (!app.starts().is_empty()).then_some(()));
    assert!(is_running(pid));
    child.kill().unwrap();
    child.wait().unwrap();
    wait_until("end of the grandchild", || (!is_running(pid)).then_some(()));
    wait_until("disconnect", || {
        (app.closed_connections() == 1).then_some(())
    });
    assert!(app.finishes().is_empty());
}

/// Runs `barwren run -- helper <action>` on a console of its own and sends signals to it.
fn signal(space: &Space, signals: &str, action: &str) -> (i64, i64, Duration) {
    let (pid_file, result) = (space.file("pid"), space.file("result"));
    let started = Instant::now();
    let output = Command::new(helper())
        .args(["console", signals, &pid_file, &result])
        .arg(env!("CARGO_BIN_EXE_barwren"))
        .args(["run", "--"])
        .arg(helper())
        .args([action, &pid_file])
        .env("BARWREN_TEST_PIPE", &space.key)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    (
        read_number(&result),
        read_number(&pid_file),
        started.elapsed(),
    )
}

#[test]
fn ctrl_break_ends_the_tree() {
    let space = Space::new();
    let app = space.app();
    let (code, pid, time) = signal(&space, "break", "tree");
    assert_eq!(code, INTERRUPTED);
    assert!(time < Duration::from_secs(5), "{time:?}");
    wait_until("end of the grandchild", || (!is_running(pid)).then_some(()));
    assert!(app.finishes().is_empty());
}

#[test]
fn a_stubborn_job_gets_five_seconds() {
    let space = Space::new();
    let (code, pid, time) = signal(&space, "break", "stubborn");
    assert_eq!(code, INTERRUPTED);
    assert!(time >= Duration::from_secs(5), "{time:?}");
    assert!(time < Duration::from_secs(15), "{time:?}");
    assert!(!is_running(pid));
}

#[test]
fn a_second_ctrl_c_ends_a_stubborn_job_at_once() {
    let space = Space::new();
    let (code, pid, time) = signal(&space, "interrupt-twice", "stubborn");
    assert_eq!(code, INTERRUPTED);
    assert!(time < Duration::from_secs(5), "{time:?}");
    assert!(!is_running(pid));
}

#[test]
fn nothing_private_reaches_the_app() {
    const SECRET: &str = "MARKER-7f3a";
    let space = Space::new();
    let app = space.app();
    let output = space
        .run(&[], &["echo", "9", "Step 3/15", SECRET, "\n"])
        .env("API_KEY", SECRET)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(9));
    assert!(String::from_utf8_lossy(&output.stdout).contains(SECRET));
    let raw = String::from_utf8(app.raw()).unwrap();
    assert!(!raw.contains(SECRET), "{raw}");
    assert!(!raw.contains("echo"), "{raw}");

    let starts = app.starts();
    assert_eq!(starts[0].title, "barwren-test-helper");
    assert_eq!(starts[0].lifetime, Lifetime::Process);
    assert_eq!(starts[0].step, None);
    let last = app.updates().pop().unwrap();
    assert_eq!((last.current, last.total), (Some(3), Some(15)));
    assert_eq!(last.step, None);
}

#[test]
fn shows_title_source_and_project() {
    let space = Space::new();
    let app = space.app();
    let project = space.dir.join("my shop");
    std::fs::create_dir_all(project.join(".git")).unwrap();
    std::fs::create_dir_all(project.join("src")).unwrap();
    let start = |options: &[&str], agent: &str| {
        let status = space
            .run(options, &["exit", "0"])
            .current_dir(project.join("src"))
            .env(agent, "1")
            .status()
            .unwrap();
        assert!(status.success());
        app.starts().pop().unwrap()
    };
    let long = "t".repeat(200);
    let card = start(&["--title", &long], "CLAUDECODE");
    assert_eq!(card.title.chars().count(), 80);
    assert_eq!(card.source, Source::ClaudeCode);
    assert_eq!(card.project.as_deref(), Some("my shop"));
    assert_eq!(start(&[], "CODEX_CI").source, Source::Codex);
    let card = start(&["--source", "other"], "CODEX_CI");
    assert_eq!(card.source, Source::Other);
}

#[test]
fn updates_are_coalesced() {
    let space = Space::new();
    let app = space.app();
    let status = space
        .run(&[], &["steps", "400", "5"])
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    let requests = app.requests();
    let updates = app.updates();
    let (first, last) = (requests[0].0, requests[requests.len() - 1].0);
    let seconds = last.duration_since(first).as_secs_f64();
    assert!(updates.len() >= 5, "{}", updates.len());
    // One more at the start and one at the end.
    assert!(
        updates.len() as f64 <= seconds * 5.0 + 2.0,
        "{} in {seconds} s",
        updates.len()
    );
    let values: Vec<_> = updates.iter().filter_map(|u| u.current).collect();
    assert!(values.is_sorted(), "{values:?}");
    assert_eq!(values.last(), Some(&400));
    assert_eq!(app.finishes().len(), 1);
}

#[test]
fn a_pattern_replaces_detection() {
    let space = Space::new();
    let app = space.app();
    let text = "Step 9/10 but 7 von 12 ok\n";
    let status = space
        .run(&["--pattern", r"(\d+) von (\d+)"], &["echo", "0", text])
        .status()
        .unwrap();
    assert!(status.success());
    let updates = app.updates();
    assert_eq!(updates.len(), 1);
    assert_eq!((updates[0].current, updates[0].total), (Some(7), Some(12)));
}

#[test]
fn connects_to_an_app_that_starts_later_or_again() {
    let space = Space::new();
    let mut child = space
        .run(&[], &["steps", "150", "100"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    sleep(Duration::from_secs(1));
    let app = space.app();
    let start = wait_until("card", || app.starts().pop());
    assert!(start.elapsed_ms >= 1000, "{}", start.elapsed_ms);
    wait_until("progress", || app.updates().pop());
    drop(app);

    let app = wait_until("free name", || {
        std::panic::catch_unwind(|| space.app()).ok()
    });
    let again = wait_until("card", || app.starts().pop());
    assert!(again.elapsed_ms > start.elapsed_ms);
    assert!(child.wait().unwrap().success());
    assert_eq!(app.updates().pop().unwrap().current, Some(150));
    assert_eq!(app.finishes().len(), 1);
}

#[test]
fn a_dismissed_card_stays_away() {
    let space = Space::new();
    let app = space.app_that(Behavior::Dismisses);
    let status = space
        .run(&[], &["steps", "70", "100"])
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(app.starts().len(), 1);
    assert_eq!(app.updates().len(), 1);
}

#[test]
fn manual_commands_never_fail_a_script() {
    let space = Space::new();
    let run = |args: &[&str]| {
        let output = space.command().args(args).output().unwrap();
        (
            output.status.code().unwrap(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let (code, out, err) = run(&["start", "--title", "x"]);
    assert_eq!((code, out.as_str()), (0, "offline\n"));
    assert_eq!(err.lines().count(), 1, "{err}");
    let silent = (0, String::new(), String::new());
    assert_eq!(run(&["update", "offline", "--percent", "5"]), silent);
    assert_eq!(run(&["done", "offline"]), silent);
    assert_eq!(run(&["fail", "offline", "--message", "x"]), silent);
    let (code, _, err) = run(&["done", "card1"]);
    assert_eq!((code, err.lines().count()), (0, 1));
    let (code, out, err) = run(&["list"]);
    assert_eq!((code, out.as_str(), err.lines().count()), (1, "", 1));
    assert_eq!(run(&["demo"]).0, 1);

    let app = space.app();
    let title = "t".repeat(100);
    let (code, out, err) = run(&["start", "--title", &title, "--total", "9", "--step", "a"]);
    assert_eq!((code, out.as_str(), err.as_str()), (0, "card1\n", ""));
    assert_eq!(app.starts()[0].lifetime, Lifetime::Detached);
    assert_eq!(run(&["update", "card1", "--current", "4"]), silent);
    let message = "m".repeat(300);
    assert_eq!(run(&["fail", "card1", "--message", &message]), silent);
    assert_eq!(app.finishes()[0].outcome, Outcome::Failure);
    for args in [
        &["done", "other"][..],
        &["done", "../x"],
        &["update", "nope"],
    ] {
        let (code, out, err) = run(args);
        assert_eq!((code, out.as_str(), err.lines().count()), (0, "", 1));
    }
    let (code, out, _) = run(&["list"]);
    assert_eq!(code, 0);
    assert!(out.contains("3/15"), "{out}");
}

#[test]
fn a_frozen_app_does_not_block_manual_commands() {
    let space = Space::new();
    let _app = space.app_that(Behavior::Frozen);
    let (output, time) = timed(space.command().args(["start", "--title", "x"]));
    assert_eq!(output.stdout, b"offline\n");
    assert!(output.status.success());
    assert!(time < Duration::from_secs(2), "{time:?}");
}

#[test]
fn demo_cards_end_by_themselves() {
    let space = Space::new();
    let app = space.app();
    let status = space
        .command()
        .args(["demo", "--hold", "1"])
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(app.starts().len(), 4);
    let finishes = app.finishes();
    assert_eq!(finishes.len(), 4);
    let failed: Vec<_> = finishes
        .iter()
        .filter(|f| f.outcome == Outcome::Failure)
        .collect();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].message.as_deref(), Some("Disk full"));
}
