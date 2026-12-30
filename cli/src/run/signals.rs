//! Ctrl+C, Ctrl+Break and closing of the console window.

use std::sync::OnceLock;
use std::sync::mpsc::Sender;

use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
use windows_sys::core::BOOL;

use super::Event;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Interrupt,
    /// Windows ends this process after 5 seconds.
    Close,
}

static EVENTS: OnceLock<Sender<Event>> = OnceLock::new();

/// From now on signals no longer end this process; they arrive as events. The job receives them
/// from the console by itself.
pub fn forward_to(events: Sender<Event>) {
    if EVENTS.set(events).is_ok() {
        // SAFETY: the handler is a plain function that lives as long as the process. Without a
        // console the call fails, and then there are no signals either.
        unsafe { SetConsoleCtrlHandler(Some(handle), 1) };
    }
}

unsafe extern "system" fn handle(kind: u32) -> BOOL {
    let signal = match kind {
        CTRL_C_EVENT | CTRL_BREAK_EVENT => Signal::Interrupt,
        _ => Signal::Close,
    };
    if let Some(events) = EVENTS.get() {
        // The receiver only disappears when the process exits.
        let _ = events.send(Event::Signal(signal));
    }
    if signal == Signal::Close {
        // Windows ends the process as soon as this returns.
        loop {
            std::thread::park();
        }
    }
    1
}
