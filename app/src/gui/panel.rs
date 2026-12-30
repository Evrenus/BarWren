//! The panel window.
//!
//! Tauri creates the window, but after that this module alone shows, moves and sizes it with
//! Win32 calls. The window library would activate the window when it shows it, and it would hide
//! a window again that it did not show itself. So no `WebviewWindow` method that changes the
//! window may be used.
//!
//! Everything here runs on the main thread, except where noted.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use barwren_app::card::Anchor;
use barwren_app::phase::{Effect, Event, Phases};
use barwren_app::placement::{self, Corner, Rect, Size};
use tauri::{AppHandle, Manager, WebviewWindowBuilder};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_TRANSITIONS_FORCEDISABLED,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWINDOWATTRIBUTE, DwmSetWindowAttribute,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, VK_LBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowW, GWL_EXSTYLE, GetCursorPos, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, HTCAPTION, HWND_NOTOPMOST,
    HWND_TOP, HWND_TOPMOST, PostMessageW, SM_SWAPBUTTON, SW_HIDE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_APP, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_NCDESTROY, WM_NCLBUTTONDOWN, WM_SETTINGCHANGE,
    WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};
use windows::core::{HSTRING, PCWSTR};

use super::{App, lock, screen, tray, webview};

const WINDOW_CLASS: &str = "BarWrenPanel";
const SUBCLASS_ID: usize = 1;
/// Posted to ourselves, so the work runs outside of the window procedure of the library.
const RELAYOUT: u32 = WM_APP + 1;
const DROPPED: u32 = WM_APP + 2;

#[derive(Debug, Clone, Copy)]
struct State {
    window: HWND,
    phases: Phases,
    /// Where the present drag has started.
    dragged_from: Option<Rect>,
    relayout_posted: bool,
    compact: bool,
    always_on_top: bool,
    position: Option<Corner>,
}

thread_local! {
    // `Cell`: a Win32 call can enter the window procedure again at any time, so nothing may stay
    // borrowed during one.
    static STATE: Cell<Option<State>> = const { Cell::new(None) };
    static CONTROLLER: RefCell<Option<ICoreWebView2Controller>> = const { RefCell::new(None) };
    static APP: RefCell<Option<AppHandle>> = const { RefCell::new(None) };
}

fn state() -> Option<State> {
    STATE.get()
}

fn change(change: impl FnOnce(&mut State)) {
    if let Some(mut state) = STATE.get() {
        change(&mut state);
        STATE.set(Some(state));
    }
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let settings = app.state::<App>().settings();
    let window = window_builder(webview::builder(app)?)
        .always_on_top(settings.always_on_top)
        .build()?;
    let handle = window.hwnd()?;
    prepare(handle);
    APP.set(Some(app.clone()));
    STATE.set(Some(State {
        window: handle,
        phases: Phases::default(),
        dragged_from: None,
        relayout_posted: false,
        compact: settings.compact,
        always_on_top: settings.always_on_top,
        position: settings.position,
    }));
    // Before the page asks for its first snapshot.
    send_anchor(
        app,
        placement::anchor(settings.position, &screen::monitors()),
    );
    webview::finish(app, &window)
}

fn window_builder<'a>(
    builder: WebviewWindowBuilder<'a, tauri::Wry, AppHandle>,
) -> WebviewWindowBuilder<'a, tauri::Wry, AppHandle> {
    builder
        .title("BarWren")
        .window_classname(WINDOW_CLASS)
        .visible(false)
        .focused(false)
        .decorations(false)
        .shadow(false)
        .transparent(true)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .skip_taskbar(true)
        .inner_size(placement::WIDTH, 100.0)
}

/// Styles that the window library does not offer.
fn prepare(window: HWND) {
    let attribute = |attribute: DWMWINDOWATTRIBUTE, value: u32| {
        // SAFETY: the pointer and the size belong to `value`, which lives during the call.
        let _ = unsafe {
            DwmSetWindowAttribute(
                window,
                attribute,
                (&raw const value).cast(),
                size_of::<u32>() as u32,
            )
        };
    };
    // The cards have their own corners and shadows.
    attribute(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND.0 as u32);
    attribute(DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE);
    attribute(DWMWA_TRANSITIONS_FORCEDISABLED, 1);
    // SAFETY: the window belongs to this thread, and the subclass procedure has no data.
    unsafe {
        // A tool window has no button in the taskbar and in Alt+Tab, also after Explorer restarts.
        let style = GetWindowLongPtrW(window, GWL_EXSTYLE);
        let style = style & !(WS_EX_APPWINDOW.0 as isize) | WS_EX_TOOLWINDOW.0 as isize;
        SetWindowLongPtrW(window, GWL_EXSTYLE, style);
        let _ = SetWindowSubclass(window, Some(window_procedure), SUBCLASS_ID, 0);
    }
}

/// The web view is ready to be controlled.
pub fn attach(app: &AppHandle, controller: ICoreWebView2Controller) {
    set_page_visible(&controller, false);
    CONTROLLER.set(Some(controller));
    // Jobs can start before the window exists.
    let visible = !lock(&app.state::<App>().screen).cards.is_empty();
    set_visible(app, visible);
}

/// Builds a new window after the browser process is gone. Any thread.
pub fn recreate(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // Not faster, in case it crashes again and again.
        tokio::time::sleep(Duration::from_secs(1)).await;
        lock(&app.state::<App>().screen).channel = None;
        if let Some(window) = app.get_webview_window(super::PANEL) {
            let _ = window.destroy();
        }
        while app.get_webview_window(super::PANEL).is_some() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            let _ = create(&handle);
        });
    });
}

/// While the page is not visible, none of its animations and timers runs.
fn set_page_visible(controller: &ICoreWebView2Controller, visible: bool) {
    // SAFETY: a plain COM call on the thread that owns the controller.
    let _ = unsafe { controller.SetIsVisible(visible) };
}

fn page_visible(visible: bool) {
    let controller = CONTROLLER.with_borrow(Clone::clone);
    if let Some(controller) = controller {
        set_page_visible(&controller, visible);
    }
}

/// Reports an event to the state machine and carries out what it wants.
fn handle(app: &AppHandle, event: Event) {
    let mut effects = Vec::new();
    change(|s| effects = s.phases.on(event));
    for effect in effects {
        let Some(state) = state() else { return };
        match effect {
            Effect::Page(visible) => page_visible(visible),
            Effect::Place => place(app),
            Effect::Show => show(&state),
            // SAFETY: the window belongs to this thread.
            Effect::Hide => _ = unsafe { ShowWindow(state.window, SW_HIDE) },
            // SAFETY: as above.
            Effect::Focus => _ = unsafe { SetForegroundWindow(state.window) },
            Effect::Timer(step, wait) => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(wait).await;
                    post_event(&app, Event::Timer(step));
                });
            }
        }
    }
}

/// Any thread.
fn post_event(app: &AppHandle, event: Event) {
    let target = app.clone();
    let _ = app.run_on_main_thread(move || handle(&target, event));
}

/// Follows the store: visible while there is a card.
pub fn set_visible(app: &AppHandle, visible: bool) {
    handle(app, Event::Cards(visible));
}

/// The page listens and has received the cards. Any thread.
pub fn page_ready(app: &AppHandle) {
    post_event(app, Event::PageReady);
}

/// The page has reported the height of its cards, 0 without any. Any thread.
pub fn set_height(app: &AppHandle, height: f64) {
    post_event(app, Event::Height(height));
}

/// Gives the panel the keyboard focus, now or as soon as it is visible. Only when the user has
/// asked for the panel. Any thread.
pub fn focus(app: &AppHandle) {
    post_event(app, Event::FocusWanted);
}

fn show(state: &State) {
    let order = if state.always_on_top {
        HWND_TOPMOST
    } else {
        HWND_TOP
    };
    let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW;
    // SAFETY: the window belongs to this thread.
    let _ = unsafe { SetWindowPos(state.window, Some(order), 0, 0, 0, 0, flags) };
}

pub fn set_compact(app: &AppHandle, compact: bool) {
    change(|s| s.compact = compact);
    handle(app, Event::LayoutChanged);
}

pub fn set_always_on_top(always_on_top: bool) {
    let Some(state) = state() else { return };
    change(|s| s.always_on_top = always_on_top);
    let order = if always_on_top {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER;
    // SAFETY: the window belongs to this thread.
    let _ = unsafe { SetWindowPos(state.window, Some(order), 0, 0, 0, 0, flags) };
}

fn window_rect(window: HWND) -> Option<Rect> {
    let mut rect = RECT::default();
    // SAFETY: `rect` is a valid out pointer.
    unsafe { GetWindowRect(window, &mut rect) }.ok()?;
    Some(screen::rect(rect))
}

/// Tells the page which edge of the window stays in place.
fn send_anchor(app: &AppHandle, anchor: Anchor) {
    let state = app.state::<App>();
    let mut screen = lock(&state.screen);
    if screen.anchor != anchor {
        screen.anchor = anchor;
        screen.send();
    }
}

/// Moves the window to where it belongs.
fn place(app: &AppHandle) {
    let Some(state) = state() else { return };
    let monitors = screen::monitors();
    send_anchor(app, placement::anchor(state.position, &monitors));
    let target = Size::new(state.compact, state.phases.height())
        .and_then(|size| placement::place(state.position, size, &monitors));
    let Some(target) = target else { return };
    // A move to a screen with another scale makes the window library change the size, so the
    // first call may not have the wanted result.
    for _ in 0..3 {
        if window_rect(state.window) == Some(target) {
            return;
        }
        // SAFETY: the window belongs to this thread.
        let _ = unsafe {
            SetWindowPos(
                state.window,
                None,
                target.left,
                target.top,
                target.width(),
                target.height(),
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
            )
        };
    }
}

/// Lets Windows move the panel with the mouse until the button is released.
pub fn start_drag() {
    let Some(state) = state().filter(|s| s.phases.can_drag()) else {
        return;
    };
    // SAFETY: plain queries, and a message to a window of this thread.
    unsafe {
        let swapped = GetSystemMetrics(SM_SWAPBUTTON) != 0;
        let button = if swapped { VK_RBUTTON } else { VK_LBUTTON };
        // Without a pressed button the window would stick to the mouse pointer.
        if GetAsyncKeyState(button.0.into()) >= 0 {
            return;
        }
        let mut cursor = POINT::default();
        if GetCursorPos(&mut cursor).is_err() {
            return;
        }
        let _ = ReleaseCapture();
        let position = (cursor.x as u16 as u32) | ((cursor.y as u16 as u32) << 16);
        let _ = PostMessageW(
            Some(state.window),
            WM_NCLBUTTONDOWN,
            WPARAM(HTCAPTION as usize),
            LPARAM(position as i32 as isize),
        );
    }
}

fn on_dropped(app: &AppHandle) {
    let Some(state) = state() else { return };
    // A click without a movement is not a decision about the place.
    if let (Some(from), Some(rect)) = (state.dragged_from, window_rect(state.window))
        && (rect.left, rect.top) != (from.left, from.top)
        && let Some(corner) = placement::dropped(rect, &screen::monitors())
    {
        change(|s| s.position = Some(corner));
        app.state::<App>()
            .change_settings(|settings| settings.position = Some(corner));
    }
    // Only now, so that nothing moves the panel back before its new place is known.
    handle(app, Event::DragEnded);
}

fn app() -> Option<AppHandle> {
    APP.with_borrow(Clone::clone)
}

/// The user has started this process, so only it may hand the keyboard focus to the first one.
pub fn pass_foreground_right() {
    // SAFETY: the class name lives during the call. A window that closes meanwhile only makes
    // the calls fail.
    unsafe {
        if let Ok(window) = FindWindowW(&HSTRING::from(WINDOW_CLASS), PCWSTR::null()) {
            let mut process = 0;
            GetWindowThreadProcessId(window, Some(&mut process));
            if process != 0 {
                let _ = AllowSetForegroundWindow(process);
            }
        }
    }
}

fn post(window: HWND, message: u32) {
    // SAFETY: the message has no pointers.
    let _ = unsafe { PostMessageW(Some(window), message, WPARAM(0), LPARAM(0)) };
}

unsafe extern "system" fn window_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match message {
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => {
            if state().is_some_and(|s| !s.relayout_posted) {
                change(|s| s.relayout_posted = true);
                post(window, RELAYOUT);
            }
        }
        WM_ENTERSIZEMOVE => {
            change(|s| s.dragged_from = window_rect(window));
            if let Some(app) = app() {
                handle(&app, Event::DragStarted);
            }
        }
        WM_EXITSIZEMOVE => post(window, DROPPED),
        RELAYOUT => {
            change(|s| s.relayout_posted = false);
            if let Some(app) = app() {
                handle(&app, Event::LayoutChanged);
            }
            tray::update_icon();
            return LRESULT(0);
        }
        DROPPED => {
            if let Some(app) = app() {
                on_dropped(&app);
            }
            return LRESULT(0);
        }
        WM_NCDESTROY => {
            STATE.set(None);
            CONTROLLER.set(None);
            // SAFETY: the same procedure and id as in `prepare`.
            let _ = unsafe { RemoveWindowSubclass(window, Some(window_procedure), SUBCLASS_ID) };
        }
        _ => {}
    }
    // SAFETY: passes the message on unchanged.
    unsafe { DefSubclassProc(window, message, wparam, lparam) }
}
