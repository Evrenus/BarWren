//! The desktop side: window, tray icon and notifications.

mod autostart;
mod commands;
mod panel;
mod registry;
mod screen;
mod toast;
mod tray;
mod webview;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use barwren_app::card::{Anchor, Card, Snapshot};
use barwren_app::feed::{self, Frame};
use barwren_app::hub::{Hub, StoreHandle};
use barwren_app::instance::{Claim, Instance};
use barwren_app::server::{self, ServerHandle};
use barwren_app::settings::{Saver, Settings};
use barwren_protocol::pipe;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, RunEvent, WindowEvent};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW};
use windows::core::HSTRING;

/// Without this feature the window would load its content from a local web server.
#[cfg(not(debug_assertions))]
const _: () = assert!(
    !tauri::is_dev(),
    "build releases with `tauri build` or with `--features tauri/custom-protocol`"
);

const PANEL: &str = "panel";
/// Longer than a slow start of the first instance.
const SECOND_START_TIMEOUT: Duration = Duration::from_secs(15);

struct App {
    store: StoreHandle,
    settings: Mutex<Settings>,
    saver: Mutex<Option<Saver>>,
    screen: Mutex<Screen>,
    _server: ServerHandle,
}

/// What the UI shows now.
#[derive(Default)]
struct Screen {
    channel: Option<Channel<Snapshot>>,
    compact: bool,
    anchor: Anchor,
    cards: Vec<Card>,
}

impl Screen {
    fn send(&self) {
        if let Some(channel) = &self.channel {
            // An error means that the page is gone. The next one subscribes again.
            let _ = channel.send(Snapshot {
                compact: self.compact,
                anchor: self.anchor,
                tasks: self.cards.clone(),
            });
        }
    }
}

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
        if let Some(saver) = &*lock(&self.saver) {
            saver.save(*settings);
        }
        *settings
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
    tauri::async_runtime::set(runtime.handle().clone());

    let app = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            commands::subscribe,
            commands::hide_card,
            commands::set_panel_height,
            commands::start_drag,
        ])
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                window.state::<App>().store.change(|s, _| s.hide_panel());
            }
        })
        .setup(move |app| {
            let handle = app.handle();
            let path = settings_path(handle)?;
            let settings = Settings::load(&path);
            app.manage(App {
                store: store.clone(),
                settings: Mutex::new(settings),
                saver: Mutex::new(Saver::new(path).ok()),
                screen: Mutex::new(Screen {
                    compact: settings.compact,
                    ..Screen::default()
                }),
                _server: server,
            });
            tray::create(handle)?;
            panel::create(handle)?;
            let toaster = toast::Toaster::new(handle.clone());
            tauri::async_runtime::spawn(follow_store(handle.clone(), store, toaster));
            instance.on_second_start({
                let handle = handle.clone();
                move |instance| on_second_start(&handle, instance)
            })?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .unwrap_or_else(|e| fail(&format!("BarWren cannot start.\n\n{e}")));

    app.run(|app, event| match event {
        // The app lives in the tray. Only an explicit quit has a code.
        RunEvent::ExitRequested {
            code: None, api, ..
        } => api.prevent_exit(),
        RunEvent::Exit => {
            // Writes a change that still waits.
            drop(lock(&app.state::<App>().saver).take());
            toast::clear();
        }
        _ => {}
    });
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

fn settings_path(app: &AppHandle) -> tauri::Result<PathBuf> {
    Ok(app.path().app_config_dir()?.join("settings.json"))
}

async fn follow_store(app: AppHandle, store: StoreHandle, toaster: toast::Toaster) {
    let on_frame = |frame: &Frame| {
        let state = app.state::<App>();
        let visible = !frame.cards.is_empty();
        {
            let mut screen = lock(&state.screen);
            screen.cards.clone_from(&frame.cards);
            screen.send();
        }
        let (running, any) = (frame.running, frame.any);
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            panel::set_visible(&handle, visible);
            tray::refresh(running, visible, any);
        });
    };
    feed::run(&store, on_frame, |failure| toaster.show(failure)).await;
}

/// Shows every card and gives the panel the keyboard focus. Returns false without any job.
fn show_panel(app: &AppHandle) -> bool {
    let store = &app.state::<App>().store;
    let any = store.change(|store, now| {
        store.expire(now);
        store.show_all();
        !store.is_empty()
    });
    if any {
        panel::focus(app);
    }
    any
}

fn on_second_start(app: &AppHandle, instance: &Arc<Instance>) {
    if !show_panel(app) {
        toast::show_running_info();
    }
    // From the main thread, because only that proves that the window and the tray icon work.
    let instance = instance.clone();
    let _ = app.run_on_main_thread(move || instance.confirm_shown());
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
