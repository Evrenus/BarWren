//! `barwren run`: runs a command unchanged and shows it as a card.
//!
//! BarWren being closed, crashed or frozen never changes the output, the exit code or the start of
//! the job.

mod job;
mod output;
mod reporter;
mod resolve;
mod signals;

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, OwnedHandle};
use std::path::Path;
use std::process::{Child, Command};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use barwren_protocol::{Outcome, Source, limits, text};
use windows_sys::Win32::System::Threading::TerminateProcess;

use crate::progress::{Parser, Pattern};
use job::Job;
use output::{Outputs, Pump, PumpState, Tap};
use reporter::{Card, Reporter};
use signals::Signal;

/// `STATUS_CONTROL_C_EXIT`
const INTERRUPTED: i32 = 0xC000_013A_u32 as i32;
const EXIT_CANNOT_RUN: i32 = 126;
const EXIT_NOT_FOUND: i32 = 127;

/// Time to stop after Ctrl+C.
const INTERRUPT_GRACE: Duration = Duration::from_secs(5);
/// Windows ends us 5 seconds after the console window closes.
const CLOSE_GRACE: Duration = Duration::from_secs(3);

/// How long the pipes must be silent after the job ended while a surviving child holds them.
const SILENCE: Duration = Duration::from_secs(1);
/// A child that never falls silent must not keep us. After this time a short pause is enough.
const PATIENCE: Duration = Duration::from_secs(10);
const SHORT_SILENCE: Duration = Duration::from_millis(20);
/// After Ctrl+C the survivors are ended anyway.
const INTERRUPTED_SILENCE: Duration = Duration::from_millis(100);

pub struct Options {
    pub title: Option<String>,
    pub pattern: Option<Pattern>,
    pub source: Source,
    pub program: OsString,
    pub arguments: Vec<OsString>,
}

pub(crate) enum Event {
    Exited(i32),
    OutputClosed,
    Signal(Signal),
}

/// Returns the exit code of the job, or 126 and 127 like a shell when it cannot start.
pub fn run(options: Options) -> i32 {
    let search_path = std::env::var_os("PATH");
    let Some(path) = resolve::resolve(&options.program, search_path.as_deref()) else {
        eprintln!(
            "barwren: command not found: {}\n\
             Shell built-ins need a shell: `barwren run -- cmd /c <command>` or \
             `barwren run -- powershell -Command <command>`.",
            options.program.display()
        );
        return EXIT_NOT_FOUND;
    };
    let card = Card {
        title: title(options.title.as_deref(), &options.program),
        source: options.source,
        started: Instant::now(),
    };
    // Without a job object everything still works; only the cleanup after a crash is missing.
    let job = Job::contain_this_process().ok();
    let mut command = Command::new(&path);
    command.args(&options.arguments);
    let code = match Outputs::prepare().spawn(command) {
        Ok((child, sources)) => {
            Supervisor::new(child, sources, options.pattern, card, job.as_ref()).run()
        }
        Err(error) => {
            explain_spawn_error(&path, &error);
            match error.kind() {
                io::ErrorKind::NotFound => EXIT_NOT_FOUND,
                _ => EXIT_CANNOT_RUN,
            }
        }
    };
    if let Some(job) = job {
        // Closing the handle of an unreleased job would end us with the wrong exit code.
        let _ = job.release();
        std::mem::forget(job);
    }
    code
}

/// Only the name of the program. Arguments can hold secrets.
fn title(given: Option<&str>, program: &OsStr) -> String {
    let stem = Path::new(program)
        .file_stem()
        .unwrap_or(program)
        .to_string_lossy();
    [given.unwrap_or_default(), &stem, "Job"]
        .into_iter()
        .map(|candidate| text::shorten(candidate, limits::MAX_TITLE_CHARS))
        .find(|candidate| text::is_visible(candidate))
        .unwrap_or_default()
}

fn explain_spawn_error(path: &Path, error: &io::Error) {
    let batch = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    if batch && error.kind() == io::ErrorKind::InvalidInput {
        eprintln!(
            "barwren: cannot run {}: an argument contains characters that cannot be passed \
             safely to a batch file",
            path.display()
        );
    } else {
        eprintln!("barwren: cannot run {}: {error}", path.display());
    }
}

/// `Exit code 1`. Crash codes are only readable in hexadecimal.
fn failure_message(code: i32) -> String {
    if code < 0 {
        format!("Exit code 0x{code:08X}")
    } else {
        format!("Exit code {code}")
    }
}

struct Supervisor<'a> {
    job: Option<&'a Job>,
    /// Ends the child when there is no job object.
    process: Option<OwnedHandle>,
    events: Receiver<Event>,
    pumps: Vec<Pump>,
    tap: Option<Tap>,
    reporter: Option<Reporter>,
    interrupted: bool,
    kill_at: Option<Instant>,
}

impl<'a> Supervisor<'a> {
    fn new(
        child: Child,
        sources: Vec<output::Source>,
        pattern: Option<Pattern>,
        card: Card,
        job: Option<&'a Job>,
    ) -> Self {
        let (sender, events) = mpsc::channel();
        signals::forward_to(sender.clone());
        let process = child.as_handle().try_clone_to_owned().ok();
        wait_for(child, sender.clone());

        // The output comes first: the card may fail, the copying may not.
        let (tap, progress) = Tap::start(Parser::new(pattern)).expect("cannot start a thread");
        let activity = tap.activity();
        let pumps = sources
            .into_iter()
            .map(|source| {
                Pump::start(source, tap.clone(), sender.clone()).expect("cannot start a thread")
            })
            .collect();
        Self {
            job,
            process,
            events,
            pumps,
            tap: Some(tap),
            reporter: Reporter::start(card, progress, activity).ok(),
            interrupted: false,
            kill_at: None,
        }
    }

    fn run(mut self) -> i32 {
        let code = self.wait_for_exit();
        self.drain(code);
        while let Ok(event) = self.events.try_recv() {
            if let Event::Signal(signal) = event {
                self.on_signal(signal, code);
            }
        }
        if let Some(tap) = self.tap.take() {
            tap.close();
        }
        if self.interrupted {
            self.end_tree(code);
        }
        // The job can stop before we are told about the signal that stopped it.
        if code == INTERRUPTED {
            return code;
        }
        if let Some(reporter) = self.reporter.take() {
            if code == 0 {
                reporter.finish(Outcome::Success, None);
            } else {
                reporter.finish(Outcome::Failure, Some(failure_message(code)));
            }
        }
        code
    }

    fn wait_for_exit(&mut self) -> i32 {
        loop {
            match self.next_event(None) {
                Some(Event::Exited(code)) => return code,
                Some(Event::Signal(signal)) => self.on_signal(signal, INTERRUPTED),
                Some(Event::OutputClosed) => {}
                None => self.end_tree(INTERRUPTED),
            }
        }
    }

    /// Passes on what is still in the pipes.
    fn drain(&mut self, code: i32) {
        let exited = Instant::now();
        loop {
            let now = Instant::now();
            if self.kill_at.is_some_and(|at| now >= at) {
                return;
            }
            let states: Vec<_> = self.pumps.iter().map(Pump::state).collect();
            if states.iter().all(|s| *s == PumpState::Closed) {
                return;
            }
            let silence = if self.interrupted {
                INTERRUPTED_SILENCE
            } else if now.duration_since(exited) >= PATIENCE {
                SHORT_SILENCE
            } else {
                SILENCE
            };
            let last_activity = states
                .iter()
                .filter_map(|state| match state {
                    PumpState::Reading(since) => Some(*since),
                    PumpState::Writing => Some(now),
                    PumpState::Closed => None,
                })
                .fold(exited, Instant::max);
            let deadline = last_activity + silence;
            if now >= deadline {
                return;
            }
            if let Some(Event::Signal(signal)) = self.next_event(Some(deadline)) {
                self.on_signal(signal, code);
            }
        }
    }

    /// `None` when `until` or the time to kill has come.
    fn next_event(&self, until: Option<Instant>) -> Option<Event> {
        let deadline = match (until, self.kill_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        match deadline {
            // The signal handler holds a sender for ever, so this cannot fail.
            None => self.events.recv().ok(),
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(Instant::now());
                self.events.recv_timeout(wait).ok()
            }
        }
    }

    fn on_signal(&mut self, signal: Signal, code: i32) {
        let grace = match signal {
            Signal::Interrupt if self.interrupted => self.end_tree(code),
            Signal::Interrupt => INTERRUPT_GRACE,
            Signal::Close => CLOSE_GRACE,
        };
        let at = Instant::now() + grace;
        self.interrupted = true;
        self.kill_at = Some(self.kill_at.map_or(at, |earlier| earlier.min(at)));
    }

    /// Ends every process of the job and this one.
    fn end_tree(&self, code: i32) -> ! {
        if let Some(job) = self.job {
            job.terminate(code as u32);
        }
        if let Some(process) = &self.process {
            // SAFETY: the handle is open and has all rights. If the child is already gone, the call
            // fails without an effect.
            unsafe { TerminateProcess(process.as_raw_handle() as _, code as u32) };
        }
        std::process::exit(code)
    }
}

fn wait_for(mut child: Child, events: Sender<Event>) {
    thread::Builder::new()
        .name("wait".into())
        .spawn(move || {
            let code = match child.wait() {
                Ok(status) => status.code().unwrap_or(EXIT_CANNOT_RUN),
                Err(_) => EXIT_CANNOT_RUN,
            };
            let _ = events.send(Event::Exited(code));
        })
        .expect("cannot start a thread");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_show_only_the_program() {
        let of = |given, program: &str| title(given, program.as_ref());
        assert_eq!(of(None, "npx"), "npx");
        assert_eq!(of(None, r"C:\Users\me\tools\build.cmd"), "build");
        assert_eq!(of(Some("Render"), "npx"), "Render");
        assert_eq!(of(Some(" \u{200B}"), "npx"), "npx");
        assert_eq!(of(None, "\u{200B}"), "Job");
        assert_eq!(of(Some(&"a".repeat(200)), "npx").chars().count(), 80);
    }

    #[test]
    fn failure_messages_are_readable() {
        assert_eq!(failure_message(1), "Exit code 1");
        assert_eq!(failure_message(-1_073_741_819), "Exit code 0xC0000005");
    }
}
