//! Windows notifications.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use barwren_app::clock;
use barwren_app::rate::SlidingWindow;
use barwren_app::store::Failure;
use windows::Foundation::{DateTime, IReference, PropertyValue, TypedEventHandler};
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager, ToastTemplateType};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, SetCurrentProcessExplicitAppUserModelID};
use windows::core::{HSTRING, Interface, Result};

use super::{App, folder, registry, show_panel};

/// The same as the identifier in `tauri.conf.json`, which the installer puts on the shortcut.
pub const APP_ID: &str = "io.github.evrenus.barwren";
const APP_ID_KEY: &str = r"Software\Classes\AppUserModelId\io.github.evrenus.barwren";

const MAX_TOASTS: usize = 5;
const TOAST_WINDOW: Duration = Duration::from_secs(10);
const MAX_LIVE_TOASTS: usize = 20;
/// How long a notification stays in the notification center.
const LIFETIME: Duration = Duration::from_secs(12 * 60 * 60);

/// Shows the failures one after the other on its own thread.
pub struct Toaster {
    failures: Sender<Failure>,
}

impl Toaster {
    pub fn new(app: Arc<App>) -> Self {
        let (failures, received) = channel();
        let _ = std::thread::Builder::new()
            .name("notifications".into())
            .spawn(move || {
                // SAFETY: called once at the start of this thread.
                let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
                register();
                clear();
                show_failures(&app, &received);
            });
        Self { failures }
    }

    pub fn show(&self, failure: Failure) {
        let _ = self.failures.send(failure);
    }
}

/// Lets notifications work without an installer, so without a shortcut in the start menu.
fn register() {
    // SAFETY: the string lives during the call.
    let _ = unsafe { SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(APP_ID)) };
    let _ = registry::write_string(APP_ID_KEY, "DisplayName", "BarWren");
    let _ = registry::write_number(APP_ID_KEY, "ShowInSettings", 1);
    if let Ok(folder) = folder(&FOLDERID_LocalAppData)
        && let Some(icon) = save_icon(&folder)
    {
        let _ = registry::write_string(APP_ID_KEY, "IconUri", &icon);
    }
}

fn save_icon(folder: &Path) -> Option<String> {
    let bytes = include_bytes!("../../icons/128x128.png");
    let path = folder.join("notification.png");
    if std::fs::read(&path).ok().as_deref() != Some(bytes) {
        std::fs::create_dir_all(folder).ok()?;
        std::fs::write(&path, bytes).ok()?;
    }
    path.into_os_string().into_string().ok()
}

/// The first few failures get their own notification. The rest of a burst is one number.
fn show_failures(app: &Arc<App>, failures: &Receiver<Failure>) {
    let mut limit = SlidingWindow::new(MAX_TOASTS, TOAST_WINDOW);
    // A notification reacts to a click only while its object lives.
    let mut shown: VecDeque<ToastNotification> = VecDeque::new();
    let mut missed = 0usize;
    let mut wait = None;
    loop {
        let next = match wait {
            None => failures.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(wait) => failures.recv_timeout(wait),
        };
        let toast = match next {
            Err(RecvTimeoutError::Disconnected) => return,
            Ok(_) if missed > 0 => {
                missed += 1;
                None
            }
            Ok(failure) => Some((
                format!("Failed: {}", failure.title),
                failure.message.unwrap_or_default(),
            )),
            Err(RecvTimeoutError::Timeout) => None,
        };
        match limit.take(clock::now()) {
            Ok(()) => {
                let (title, message) = toast.unwrap_or_else(|| {
                    let jobs = if missed == 1 { "job" } else { "jobs" };
                    (format!("{missed} more {jobs} failed"), String::new())
                });
                missed = 0;
                wait = None;
                if let Ok(toast) = show(Some(app), &title, &message) {
                    shown.push_back(toast);
                    if shown.len() > MAX_LIVE_TOASTS {
                        shown.pop_front();
                    }
                }
            }
            Err(until) => {
                missed += usize::from(toast.is_some());
                wait = Some(until);
            }
        }
    }
}

/// Answers a second start of the app when there is no panel to show.
pub fn show_running_info() {
    // SAFETY: a second call on the same thread only counts up.
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    let _ = show(None, "BarWren is running", "There are no active jobs.");
}

/// XML allows neither of these two, and no control characters. The protocol removes the latter.
fn printable(text: &str) -> HSTRING {
    let clean: String = text
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{fffe}' | '\u{ffff}'))
        .collect();
    HSTRING::from(clean)
}

fn show(app: Option<&Arc<App>>, title: &str, message: &str) -> Result<ToastNotification> {
    let two_lines = !message.is_empty();
    let template = if two_lines {
        ToastTemplateType::ToastText02
    } else {
        ToastTemplateType::ToastText01
    };
    let xml = ToastNotificationManager::GetTemplateContent(template)?;
    let lines = xml.GetElementsByTagName(&HSTRING::from("text"))?;
    // Text nodes: the DOM escapes them, so a title can never become markup.
    lines
        .Item(0)?
        .AppendChild(&xml.CreateTextNode(&printable(title))?)?;
    if two_lines {
        lines
            .Item(1)?
            .AppendChild(&xml.CreateTextNode(&printable(message))?)?;
    }
    let toast = ToastNotification::CreateToastNotification(&xml)?;
    toast.SetExpirationTime(&expiration()?)?;
    toast.SetExpiresOnReboot(true)?;
    if let Some(app) = app.cloned() {
        toast.Activated(&TypedEventHandler::new(move |_, _| {
            show_panel(&app);
            Ok(())
        }))?;
    }
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?.Show(&toast)?;
    Ok(toast)
}

fn expiration() -> Result<IReference<DateTime>> {
    /// From 1601, where `DateTime` starts, to 1970.
    const EPOCH_SECONDS: u64 = 11_644_473_600;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let ticks = (now + LIFETIME + Duration::from_secs(EPOCH_SECONDS)).as_nanos() / 100;
    let time = DateTime {
        UniversalTime: ticks as i64,
    };
    PropertyValue::CreateDateTime(time)?.cast()
}

/// Takes our notifications out of the notification center: nothing about old jobs is kept.
pub fn clear() {
    let _ = ToastNotificationManager::History()
        .and_then(|history| history.ClearWithId(&HSTRING::from(APP_ID)));
}
