//! The tray icon and its menu.

use std::cell::{Cell, RefCell};
use std::error::Error;
use std::sync::Arc;

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use super::{App, autostart, main_thread, panel, registry, show_panel};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const TOGGLE: &str = "toggle";
const COMPACT: &str = "compact";
const ON_TOP: &str = "on-top";
const AUTOSTART: &str = "autostart";
const QUIT: &str = "quit";

const THEME_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

struct Tray {
    icon: TrayIcon,
    toggle: MenuItem,
    compact: CheckMenuItem,
    on_top: CheckMenuItem,
    autostart: CheckMenuItem,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
    static LIGHT: Cell<bool> = const { Cell::new(false) };
    static AFTER_DOUBLE_CLICK: Cell<bool> = const { Cell::new(false) };
}

fn taskbar_is_light() -> bool {
    registry::read_number(THEME_KEY, "SystemUsesLightTheme") == Some(1)
}

fn image(light: bool) -> Result<Icon> {
    let file: &[u8] = if light {
        include_bytes!("../../icons/tray-light.png")
    } else {
        include_bytes!("../../icons/tray-dark.png")
    };
    let mut reader = png::Decoder::new(std::io::Cursor::new(file)).read_info()?;
    let mut pixels = vec![0; reader.output_buffer_size().ok_or("too large")?];
    let info = reader.next_frame(&mut pixels)?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return Err("the icon must have 8 bits for each of red, green, blue and alpha".into());
    }
    Ok(Icon::from_rgba(pixels, info.width, info.height)?)
}

fn tooltip(running: usize) -> String {
    match running {
        0 => "BarWren: no active tasks".into(),
        1 => "BarWren: 1 active task".into(),
        n => format!("BarWren: {n} active tasks"),
    }
}

pub fn create(app: &Arc<App>) -> Result<()> {
    let settings = app.settings();
    let check =
        |id: &str, text: &str, checked| CheckMenuItem::with_id(id, text, true, checked, None);
    let toggle = MenuItem::with_id(TOGGLE, "Show panel", false, None);
    let compact = check(COMPACT, "Compact mode", settings.compact);
    let on_top = check(ON_TOP, "Always on top", settings.always_on_top);
    let autostart = check(AUTOSTART, "Start with Windows", autostart::is_enabled());
    let quit = MenuItem::with_id(QUIT, "Quit", true, None);
    let menu = Menu::with_items(&[
        &toggle,
        &PredefinedMenuItem::separator(),
        &compact,
        &on_top,
        &autostart,
        &PredefinedMenuItem::separator(),
        &quit,
    ])?;
    let light = taskbar_is_light();
    LIGHT.set(light);
    // Not in the handlers themselves: they run while the menu or the icon is in use.
    MenuEvent::set_event_handler(Some({
        let app = app.clone();
        Arc::new(move |event| {
            let app = app.clone();
            main_thread::run(move || on_menu(&app, &event));
        })
    }));
    TrayIconEvent::set_event_handler(Some({
        let app = app.clone();
        move |event| {
            // Before the menu opens: the Task Manager may have changed the state.
            if let TrayIconEvent::Click {
                button: MouseButton::Right,
                button_state: MouseButtonState::Down,
                ..
            } = event
            {
                with_tray(|tray| {
                    tray.autostart.set_checked(autostart::is_enabled());
                    Ok(())
                });
                return;
            }
            let app = app.clone();
            main_thread::run(move || on_icon(&app, &event));
        }
    }));
    let icon = TrayIconBuilder::new()
        .with_icon(image(light)?)
        .with_tooltip(tooltip(0))
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()?;
    TRAY.set(Some(Tray {
        icon,
        toggle,
        compact,
        on_top,
        autostart,
    }));
    Ok(())
}

fn with_tray(action: impl FnOnce(&Tray) -> Result<()>) {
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
            .set_text(if visible { "Hide panel" } else { "Show panel" });
        tray.toggle.set_enabled(visible || any);
        Ok(tray.icon.set_tooltip(Some(tooltip(running)))?)
    });
}

/// Follows the theme of the taskbar. Main thread only.
pub fn update_icon() {
    let light = taskbar_is_light();
    if LIGHT.replace(light) != light {
        with_tray(|tray| Ok(tray.icon.set_icon(Some(image(light)?))?));
    }
}

fn toggle(app: &Arc<App>) {
    if app.is_visible() {
        app.store.change(|store, _| store.hide_panel());
    } else {
        show_panel(app);
    }
}

fn on_icon(app: &Arc<App>, event: &TrayIconEvent) {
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
        _ => {}
    }
}

fn on_menu(app: &Arc<App>, event: &MenuEvent) {
    match event.id().as_ref() {
        TOGGLE => toggle(app),
        COMPACT => {
            let compact = app.change_settings(|s| s.compact = !s.compact).compact;
            panel::set_compact(compact);
            with_tray(|tray| {
                tray.compact.set_checked(compact);
                Ok(())
            });
        }
        ON_TOP => {
            let on_top = app
                .change_settings(|s| s.always_on_top = !s.always_on_top)
                .always_on_top;
            panel::set_always_on_top(on_top);
            with_tray(|tray| {
                tray.on_top.set_checked(on_top);
                Ok(())
            });
        }
        AUTOSTART => {
            let _ = autostart::set_enabled(!autostart::is_enabled());
            // Shows what is really in the registry, also after an error.
            with_tray(|tray| {
                tray.autostart.set_checked(autostart::is_enabled());
                Ok(())
            });
        }
        QUIT => super::quit(),
        _ => {}
    }
}

/// Takes the icon away. Windows would keep it until the mouse moves over it.
pub fn remove() {
    TRAY.set(None);
}
