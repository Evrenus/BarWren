//! The only four functions that the page can call.

use barwren_app::card::Snapshot;
use tauri::ipc::Channel;
use tauri::{AppHandle, State};

use super::{App, lock, panel};

#[tauri::command]
pub fn subscribe(app: AppHandle, state: State<'_, App>, channel: Channel<Snapshot>) {
    let old = {
        let mut screen = lock(&state.screen);
        let old = screen.channel.replace(channel);
        screen.send();
        old
    };
    drop(old);
    panel::page_ready(&app);
}

#[tauri::command]
pub fn hide_card(state: State<'_, App>, id: String) {
    state.store.change(|store, _| store.hide_card(&id));
}

#[tauri::command]
pub fn set_panel_height(app: AppHandle, height: f64) -> Result<(), &'static str> {
    if !height.is_finite() {
        return Err("height is not a number");
    }
    panel::set_height(&app, height);
    Ok(())
}

#[tauri::command]
pub fn start_drag() {
    panel::start_drag();
}
