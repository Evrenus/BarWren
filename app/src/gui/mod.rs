//! The desktop side: window, tray icon and notifications.

mod access;
mod autostart;
mod canvas;
mod main_thread;
mod panel;
mod registry;
mod screen;
mod theme;
mod toast;
mod tooltip;
mod tray;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use barwren_app::feed::{self, Frame};
use barwren_app::hub::{Hub, StoreHandle};
use barwren_app::instance::{Claim, Instance};
use barwren_app::server::{self, ServerHandle};
use barwren_app::settings::{Saver, Settings};
use barwren_protocol::pipe;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Shell::{FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MSG, MessageBoxW,
    PostQuitMessage, TranslateMessage,
};
use windows::core::{GUID, HSTRING};

/// Longer than a slow start of the first instance.
const SECOND_START_TIMEOUT: Duration = Duration::from_secs(15);

struct App {
    store: StoreHandle,
    settings: Mutex<Settings>,
    /// The panel shows a card.
    visible: AtomicBool,
}

/// Writes the settings. Not in [`App`], because other threads keep that alive until the end.
static SAVER: Mutex<Option<Saver>> = Mutex::new(None);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl App {
    fn settings(&self) -> Settings {
        *lock(&self.settings)
    }

    fn change_settings(&self, change: impl FnOnce(&mut Settings)) -> Settings {
        let mut settings = lock(&self.settings);
        change(&mut settings);
        if let Some(saver) = &*lock(&SAVER) {
            saver.save(*settings);
        }
        *settings
    }

    fn is_visible(&self) -> bool {
        self.visible.load(Ordering::Relaxed)
    }
}

pub fn run() {
    let name = pipe::pipe_name()
        .unwrap_or_else(|e| fail(&format!("BarWren cannot identify the current user.\n\n{e}")));
    let instance = match Instance::claim(&name, SECOND_START_TIMEOUT, panel::pass_foreground_right)
    {
        Ok(Claim::First(instance)) => instance,
        Ok(Claim::Shown) => return,
        Ok(Claim::NoAnswer) => fail(
            "BarWren already runs, but it does not answer. End \"barwren-app\" in the Task \
             Manager, then start BarWren again.",
        ),
        Ok(Claim::Blocked) => fail(
            "BarWren cannot start, because another program uses its name. Close that program or \
             sign out, then start BarWren again.",
        ),
        Err(e) => fail(&format!("BarWren cannot start.\n\n{e}")),
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap_or_else(|e| fail(&format!("BarWren cannot start.\n\n{e}")));
    let store = Hub::new();
    let server = runtime
        .block_on(start_server(&store, &name))
        .unwrap_or_else(|e| {
            fail(&format!(
                "BarWren cannot receive jobs, because another program uses its connection. \
                 Close that program or sign out, then start BarWren again.\n\n{e}"
            ))
        });

    // SAFETY: called at the start of the thread that owns all windows. The manifest already asks
    // for the same awareness, so an error does not matter.
    let queue = unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })
    };
    let _queue = queue.unwrap_or_else(|e| fail(&format!("BarWren cannot start.\n\n{e}")));
    let path = folder(&FOLDERID_RoamingAppData)
        .unwrap_or_else(|e| fail(&format!("BarWren cannot start.\n\n{e}")))
        .join("settings.json");
    let app = Arc::new(App {
        store: store.clone(),
        settings: Mutex::new(Settings::load(&path)),
        visible: AtomicBool::new(false),
    });
    *lock(&SAVER) = Saver::new(path).ok();
    tray::create(&app).unwrap_or_else(|e| fail(&format!("BarWren cannot start.\n\n{e}")));
    panel::create(&app).unwrap_or_else(|e| fail(&format!("BarWren cannot start.\n\n{e}")));
    let toaster = toast::Toaster::new(app.clone());
    runtime.spawn(follow_store(app.clone(), store, toaster));
    let second = instance.on_second_start(move |instance| on_second_start(&app, instance));
    second.unwrap_or_else(|e| fail(&format!("BarWren cannot start.\n\n{e}")));

    let mut message = MSG::default();
    // SAFETY: a normal message loop with a valid out pointer. An error (-1) also ends it.
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    drop(server);
    shut_down();
    runtime.shutdown_timeout(Duration::from_millis(500));
    // Everything is written. A normal exit would destroy the window and the compositor while Windows
    // unloads their DLLs, and that crashes.
    // SAFETY: a plain call with the handle of this process.
    unsafe {
        let _ = TerminateProcess(GetCurrentProcess(), 0);
    }
}

/// Leaves the message loop. Main thread only.
fn quit() {
    // SAFETY: a plain call.
    unsafe { PostQuitMessage(0) };
}

/// Everything that has to happen before the process ends. A second call does nothing.
fn shut_down() {
    // Writes a change that still waits.
    drop(lock(&SAVER).take());
    // On another thread: Windows refuses such calls while it waits for the answer to a message, as
    // at the end of the session.
    let _ = std::thread::spawn(toast::clear).join();
    tray::remove();
}

/// After a restart the pipe of the old process can live a little longer.
async fn start_server(store: &StoreHandle, name: &str) -> std::io::Result<ServerHandle> {
    let mut attempts = 0;
    loop {
        match server::spawn(store.clone(), name.to_owned()) {
            Err(_) if attempts < 20 => {
                attempts += 1;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            result => return result,
        }
    }
}

/// The folder of the app in a folder of the user.
fn folder(parent: &GUID) -> windows::core::Result<PathBuf> {
    // SAFETY: the API returns a null-terminated string that is released once.
    let path = unsafe {
        let path = SHGetKnownFolderPath(parent, KF_FLAG_DEFAULT, None)?;
        let text = path.to_hstring();
        CoTaskMemFree(Some(path.0.cast()));
        text
    };
    Ok(PathBuf::from(path.to_os_string()).join(toast::APP_ID))
}

async fn follow_store(app: Arc<App>, store: StoreHandle, toaster: toast::Toaster) {
    let on_frame = |frame: &Frame| {
        let visible = !frame.cards.is_empty();
        app.visible.store(visible, Ordering::Relaxed);
        let frame = frame.clone();
        main_thread::run(move || {
            panel::set_cards(&frame.cards);
            tray::refresh(frame.running, visible, frame.any);
        });
    };
    feed::run(&store, on_frame, |failure| toaster.show(failure)).await;
}

/// Shows every card and gives the panel the keyboard focus. Returns false without any job. Any
/// thread.
fn show_panel(app: &Arc<App>) -> bool {
    let (any, cards) = app.store.change(|store, now| {
        store.expire(now);
        store.show_all();
        (!store.is_empty(), store.cards(now))
    });
    if any {
        // Not later with the next frame: a hidden window cannot get the focus.
        main_thread::run(move || {
            panel::set_cards(&cards);
            panel::focus();
        });
    }
    any
}

fn on_second_start(app: &Arc<App>, instance: &Arc<Instance>) {
    if !show_panel(app) {
        toast::show_running_info();
    }
    // From the main thread, because only that proves that the window and the tray icon work.
    let instance = instance.clone();
    main_thread::run(move || instance.confirm_shown());
}

fn fail(message: &str) -> ! {
    // SAFETY: both strings live during the call.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(message),
            &HSTRING::from("BarWren"),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        )
    };
    std::process::exit(1)
}
