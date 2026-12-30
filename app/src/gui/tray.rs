//! The tray icon and its menu.

use std::cell::{Cell, RefCell};

use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

use super::{App, autostart, lock, panel, registry, show_panel};

const TOGGLE: &str = "toggle";
const COMPACT: &str = "compact";
const ON_TOP: &str = "on-top";
const AUTOSTART: &str = "autostart";
const QUIT: &str = "quit";

const THEME_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

struct Tray {
    icon: TrayIcon,
    toggle: MenuItem<Wry>,
    compact: CheckMenuItem<Wry>,
    on_top: CheckMenuItem<Wry>,
    autostart: CheckMenuItem<Wry>,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
    static LIGHT: Cell<bool> = const { Cell::new(false) };
    static AFTER_DOUBLE_CLICK: Cell<bool> = const { Cell::new(false) };
}

fn taskbar_is_light() -> bool {
    registry::read_number(THEME_KEY, "SystemUsesLightTheme") == Some(1)
}

fn image(light: bool) -> tauri::Result<Image<'static>> {
    Image::from_bytes(if light {
        include_bytes!("../../icons/tray-light.png")
    } else {
        include_bytes!("../../icons/tray-dark.png")
    })
}

fn tooltip(running: usize) -> String {
    match running {
        0 => "BarWren: no active tasks".into(),
        1 => "BarWren: 1 active task".into(),
        n => format!("BarWren: {n} active tasks"),
    }
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let settings = app.state::<App>().settings();
    let check =
        |id, text, checked| CheckMenuItem::with_id(app, id, text, true, checked, None::<&str>);
    let toggle = MenuItem::with_id(app, TOGGLE, "Show panel", false, None::<&str>)?;
    let compact = check(COMPACT, "Compact mode", settings.compact)?;
    let on_top = check(ON_TOP, "Always on top", settings.always_on_top)?;
    let autostart = check(AUTOSTART, "Start with Windows", autostart::is_enabled())?;
    let quit = MenuItem::with_id(app, QUIT, "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &toggle,
            &PredefinedMenuItem::separator(app)?,
            &compact,
            &on_top,
            &autostart,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;
    let light = taskbar_is_light();
    LIGHT.set(light);
    let icon = TrayIconBuilder::new()
        .icon(image(light)?)
        .tooltip(tooltip(0))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(on_menu)
        .on_tray_icon_event(|icon, event| on_icon(icon.app_handle(), &event))
        .build(app)?;
    TRAY.set(Some(Tray {
        icon,
        toggle,
        compact,
        on_top,
        autostart,
    }));
    Ok(())
}

fn with_tray(action: impl FnOnce(&Tray) -> tauri::Result<()>) {
    TRAY.with_borrow(|tray| {
        if let Some(tray) = tray {
            // A menu or icon that does not change is not worth an interruption.
            let _ = action(tray);
        }
    });
}

/// Main thread only.
pub fn refresh(running: usize, visible: bool, any: bool) {
    with_tray(|tray| {
        thread_local! {
            static LAST: Cell<Option<(usize, bool, bool)>> = const { Cell::new(None) };
        }
        let now = Some((running, visible, any));
        if LAST.replace(now) == now {
            return Ok(());
        }
        tray.toggle
            .set_text(if visible { "Hide panel" } else { "Show panel" })?;
        tray.toggle.set_enabled(visible || any)?;
        tray.icon.set_tooltip(Some(tooltip(running)))
    });
}

/// Follows the theme of the taskbar. Main thread only.
pub fn update_icon() {
    let light = taskbar_is_light();
    if LIGHT.replace(light) != light {
        with_tray(|tray| tray.icon.set_icon(Some(image(light)?)));
    }
}

fn toggle(app: &AppHandle) {
    let state = app.state::<App>();
    let visible = !lock(&state.screen).cards.is_empty();
    if visible {
        state.store.change(|store, _| store.hide_panel());
    } else {
        show_panel(app);
    }
}

fn on_icon(app: &AppHandle, event: &TrayIconEvent) {
    match event {
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } if !AFTER_DOUBLE_CLICK.take() => toggle(app),
        // The second click of a double click must not undo the first one.
        TrayIconEvent::DoubleClick {
            button: MouseButton::Left,
            ..
        } => AFTER_DOUBLE_CLICK.set(true),
        // Before the menu opens: the Task Manager may have changed the state.
        TrayIconEvent::Click {
            button: MouseButton::Right,
            button_state: MouseButtonState::Down,
            ..
        } => with_tray(|tray| tray.autostart.set_checked(autostart::is_enabled())),
        _ => {}
    }
}

fn on_menu(app: &AppHandle, event: MenuEvent) {
    let state = app.state::<App>();
    match event.id().as_ref() {
        TOGGLE => toggle(app),
        COMPACT => {
            let compact = state.change_settings(|s| s.compact = !s.compact).compact;
            {
                let mut screen = lock(&state.screen);
                screen.compact = compact;
                screen.send();
            }
            panel::set_compact(app, compact);
            with_tray(|tray| tray.compact.set_checked(compact));
        }
        ON_TOP => {
            let on_top = state
                .change_settings(|s| s.always_on_top = !s.always_on_top)
                .always_on_top;
            panel::set_always_on_top(on_top);
            with_tray(|tray| tray.on_top.set_checked(on_top));
        }
        AUTOSTART => {
            let _ = autostart::set_enabled(!autostart::is_enabled());
            // Shows what is really in the registry, also after an error.
            with_tray(|tray| tray.autostart.set_checked(autostart::is_enabled()));
        }
        QUIT => app.exit(0),
        _ => {}
    }
}
