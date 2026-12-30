//! Lets other threads run something on the thread of the window.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

type Job = Box<dyn FnOnce() + Send>;

/// The window calls [`run_all`] for this message.
pub const RUN: u32 = WM_APP + 1;
/// The time for the next picture has come.
pub const FRAME: u32 = WM_APP + 2;

static WINDOW: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static JOBS: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());

pub fn set_window(window: HWND) {
    WINDOW.store(window.0, Ordering::Release);
}

fn post(message: u32) {
    let window = HWND(WINDOW.load(Ordering::Acquire));
    if !window.is_invalid() {
        // SAFETY: the message has no pointers. A window that is gone only makes the call fail.
        let _ = unsafe { PostMessageW(Some(window), message, WPARAM(0), LPARAM(0)) };
    }
}

/// Any thread. Never runs `job` at once, not even on the thread of the window.
pub fn run(job: impl FnOnce() + Send + 'static) {
    JOBS.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push_back(Box::new(job));
    post(RUN);
}

pub fn run_all() {
    loop {
        let job = JOBS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front();
        match job {
            Some(job) => job(),
            None => return,
        }
    }
}

/// Posts [`FRAME`] after a short time. `SetTimer` is too coarse for a smooth movement, and a
/// thread also works while Windows runs an own message loop, for example for a menu.
pub struct FrameTimer(Sender<Duration>);

impl FrameTimer {
    pub fn new() -> std::io::Result<Self> {
        let (sender, waits) = channel::<Duration>();
        std::thread::Builder::new()
            .name("frames".into())
            .stack_size(64 * 1024)
            .spawn(move || {
                while let Ok(wait) = waits.recv() {
                    std::thread::sleep(wait);
                    post(FRAME);
                }
            })?;
        Ok(Self(sender))
    }

    pub fn start(&self, wait: Duration) {
        let _ = self.0.send(wait);
    }
}
