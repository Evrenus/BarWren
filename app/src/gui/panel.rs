//! The window with the cards. Everything here runs on the main thread, except where noted.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use accesskit::{Action, ActionRequest, TreeUpdate};
use accesskit_windows::{QueuedEvents, SubclassingAdapter};
use barwren_app::card::{Anchor, Card};
use barwren_app::face::{Announcer, Face, is_stale};
use barwren_app::motion::{self, Fill};
use barwren_app::placement::{self, Corner, Rect, Size};
use barwren_app::stack::{self, Entry, SIDE};
use barwren_protocol::TaskState;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_TRANSITIONS_FORCEDISABLED,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWINDOWATTRIBUTE, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
    VIRTUAL_KEY, VK_DOWN, VK_END, VK_HOME, VK_RETURN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, FindWindowW, GetWindowRect,
    GetWindowThreadProcessId, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, IDC_ARROW, KillTimer,
    LoadCursorW, MA_NOACTIVATE, PostMessageW, RegisterClassW, SW_HIDE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetForegroundWindow, SetTimer,
    SetWindowPos, ShowWindow, WM_APP, WM_CAPTURECHANGED, WM_CLOSE, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_ENDSESSION, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_SETFOCUS, WM_SETTINGCHANGE, WM_SYSCOLORCHANGE, WM_TIMER,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};
use windows::core::{PCWSTR, Result, w};

use super::access::{self, Item as AccessItem};
use super::canvas::{Area, Button, Canvas, CardView, Style};
use super::main_thread::{self, FrameTimer};
use super::theme::{self, Theme};
use super::tooltip::Tooltip;
use super::{App, screen, tray};

const WINDOW_CLASS: PCWSTR = w!("BarWrenPanel");
/// Posted to ourselves, so that a burst of changes leads to one new layout.
const RELAYOUT: u32 = WM_APP + 10;
/// A leaving card is gone for good.
const EXIT_TIMER: usize = 1;
/// The next picture, when it is not soon.
const FRAME_TIMER: usize = 2;
const RETRY_TIMER: usize = 3;
const EXIT: Duration = Duration::from_millis(250);
/// Longer waits do not need the precise timer.
const COARSE: Duration = Duration::from_millis(60);
/// Pixels that the mouse has to move before a click becomes a drag.
const DRAG_START: i32 = 4;

struct Shown {
    entry: Entry,
    number: u64,
    face: Face,
    fill: Option<Fill>,
    view: Option<CardView>,
    /// In logical pixels.
    height: f32,
    top: f32,
    left_at: Option<Instant>,
}

impl Shown {
    fn id(&self) -> &str {
        &self.entry.card.id
    }
}

struct Drag {
    mouse: POINT,
    window: Rect,
    moving: bool,
}

struct Panel {
    app: Arc<App>,
    window: HWND,
    canvas: Option<Canvas>,
    style: Style,
    shown: Vec<Shown>,
    next_number: u64,
    compact: bool,
    always_on_top: bool,
    position: Option<Corner>,
    anchor: Anchor,
    visible: bool,
    /// Of the window, in physical pixels.
    size: (i32, i32),
    /// Of all cards, in logical pixels.
    content: f32,
    /// In physical pixels. Only when there are more cards than space.
    scroll: f32,
    mouse: Option<(f32, f32)>,
    pressed: Option<u64>,
    has_focus: bool,
    focus: Option<u64>,
    drag: Option<Drag>,
    relayout_posted: bool,
    start: Instant,
    frames: FrameTimer,
    /// The precise timer runs. It cannot be cancelled.
    frame_due: bool,
    tooltip: Option<Tooltip>,
    announcer: Announcer,
    news: String,
    adapter: SubclassingAdapter,
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

/// Runs `action` and then tells the screen reader about the result. Windows can call the window
/// procedure during nearly every call, so a nested call does nothing.
fn with<T>(action: impl FnOnce(&mut Panel) -> T) -> Option<T> {
    let (result, events) = PANEL.with(|panel| {
        let mut panel = panel.try_borrow_mut().ok()?;
        let panel = panel.as_mut()?;
        let result = action(panel);
        Some((result, panel.tell_screen_reader()))
    })?;
    // Only now, because it can call the window procedure.
    if let Some(events) = events {
        events.raise();
    }
    Some(result)
}

pub fn create(app: &Arc<App>) -> Result<()> {
    let mut settings = app.settings();
    settings.compact |= theme::test_look(|look| (look == "compact").then_some(())).is_some();
    // SAFETY: the class and its strings live during the calls, and the window belongs to this
    // thread.
    let window = unsafe {
        let module = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_procedure),
            hInstance: module.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: WINDOW_CLASS,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(windows::core::Error::from_thread());
        }
        let mut extended = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if settings.always_on_top {
            extended |= WS_EX_TOPMOST;
        }
        CreateWindowExW(
            extended,
            WINDOW_CLASS,
            w!("BarWren"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(module.into()),
            None,
        )?
    };
    prepare(window);
    let adapter = SubclassingAdapter::new(window, access::Activation, access::Actions);
    let panel = Panel {
        app: app.clone(),
        window,
        canvas: Some(Canvas::new(window)?),
        style: Style {
            theme: Theme::now(),
            scale: 0.0,
            compact: settings.compact,
            reduced_motion: theme::reduced_motion(),
            width: 0.0,
        },
        shown: Vec::new(),
        next_number: 0,
        compact: settings.compact,
        always_on_top: settings.always_on_top,
        position: settings.position,
        anchor: Anchor::default(),
        visible: false,
        size: (1, 1),
        content: 0.0,
        scroll: 0.0,
        mouse: None,
        pressed: None,
        has_focus: false,
        focus: None,
        drag: None,
        relayout_posted: false,
        start: Instant::now(),
        frames: FrameTimer::new()?,
        frame_due: false,
        tooltip: Tooltip::new(window).ok(),
        announcer: Announcer::default(),
        news: String::new(),
        adapter,
    };
    PANEL.set(Some(panel));
    main_thread::set_window(window);
    // For what came before the window existed.
    main_thread::run(|| {});
    Ok(())
}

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
    // The cards have their own corners.
    attribute(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND.0 as u32);
    attribute(DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE);
    attribute(DWMWA_TRANSITIONS_FORCEDISABLED, 1);
}

/// Shows these cards, newest first. The panel is visible while there is one.
pub fn set_cards(cards: &[Card]) {
    with(|panel| panel.set_cards(cards));
}

pub fn set_compact(compact: bool) {
    with(|panel| {
        panel.compact = compact;
        panel.refresh();
    });
}

pub fn set_always_on_top(always_on_top: bool) {
    with(|panel| {
        panel.always_on_top = always_on_top;
        let order = if always_on_top {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER;
        // SAFETY: the window belongs to this thread.
        let _ = unsafe { SetWindowPos(panel.window, Some(order), 0, 0, 0, 0, flags) };
    });
}

/// Gives the panel the keyboard focus. Only when the user has asked for the panel.
pub fn focus() {
    if let Some(Some(window)) = with(|panel| panel.visible.then_some(panel.window)) {
        // SAFETY: the window belongs to this thread. Not inside of `with`, because the window
        // gets messages during the call.
        let _ = unsafe { SetForegroundWindow(window) };
    }
}

pub fn access_tree() -> Option<TreeUpdate> {
    PANEL.with(|panel| Some(panel.try_borrow().ok()?.as_ref()?.access_tree()))
}

pub fn on_access_action(request: &ActionRequest) {
    let Some(number) = access::button_number(request.target_node) else {
        return;
    };
    match request.action {
        Action::Click => {
            with(|panel| panel.hide(number, false));
        }
        Action::Focus => {
            with(|panel| panel.focus_on(number));
            focus();
        }
        _ => {}
    }
}

fn point(lparam: LPARAM) -> (f32, f32) {
    let [x, y] = [lparam.0, lparam.0 >> 16].map(|v| f32::from(v as i16));
    (x, y)
}

/// Where the mouse was at the message, on the screen.
fn on_screen(window: HWND, (x, y): (f32, f32)) -> Option<POINT> {
    let mut point = POINT {
        x: x as i32,
        y: y as i32,
    };
    // SAFETY: a valid pointer.
    unsafe { ClientToScreen(window, &mut point) }
        .as_bool()
        .then_some(point)
}

fn window_rect(window: HWND) -> Option<Rect> {
    let mut rect = RECT::default();
    // SAFETY: a valid out pointer.
    unsafe { GetWindowRect(window, &mut rect) }.ok()?;
    Some(screen::rect(rect))
}

impl Panel {
    fn set_cards(&mut self, cards: &[Card]) {
        let news = self.announcer.changes(cards);
        if !news.is_empty() {
            self.news = news.join(". ");
        }
        let entries: Vec<Entry> = self.shown.iter().map(|s| s.entry.clone()).collect();
        let mut old = std::mem::take(&mut self.shown);
        let now = Instant::now();
        let time = self.start.elapsed();
        for entry in stack::merge(&entries, cards) {
            let face = Face::new(&entry.card, self.compact);
            let share = entry.card.progress.fraction().map(|f| f as f32);
            let share = match entry.card.state {
                TaskState::Succeeded => Some(1.0),
                _ => share,
            };
            let known = old.iter().position(|s| s.id() == entry.card.id);
            let mut shown = match known {
                Some(index) => old.swap_remove(index),
                None => {
                    self.next_number += 1;
                    Shown {
                        entry: entry.clone(),
                        number: self.next_number,
                        face: face.clone(),
                        fill: None,
                        view: None,
                        height: 0.0,
                        top: 0.0,
                        left_at: None,
                    }
                }
            };
            shown.fill = match (shown.fill, share) {
                (_, None) => None,
                (Some(mut fill), Some(share)) => {
                    fill.move_to(share, time);
                    Some(fill)
                }
                (None, Some(share)) => {
                    let mut fill = Fill::at(0.0);
                    fill.move_to(share, time);
                    Some(fill)
                }
            };
            if entry.leaving != shown.entry.leaving {
                shown.left_at = entry.leaving.then_some(now);
                if let (Some(canvas), Some(view)) = (&self.canvas, &shown.view) {
                    let _ = if entry.leaving {
                        canvas.leave(view)
                    } else {
                        canvas.come_back(view)
                    };
                }
            }
            shown.face = face;
            shown.entry = entry;
            self.shown.push(shown);
        }
        self.plan_exit();
        self.refresh();
    }

    fn timer(&self, id: usize, wait: Duration) {
        // SAFETY: the window belongs to this thread and gets `WM_TIMER`.
        unsafe { SetTimer(Some(self.window), id, wait.as_millis().max(1) as u32, None) };
    }

    /// A second `SetTimer` starts the wait again, so it gets the time that is left. Otherwise the
    /// updates of another job could put the end off for ever.
    fn plan_exit(&self) {
        let left = self.shown.iter().filter_map(|s| s.left_at);
        if let Some(first) = left.min() {
            self.timer(EXIT_TIMER, EXIT.saturating_sub(first.elapsed()));
        }
    }

    /// Takes the cards out that have faded away.
    fn drop_left(&mut self) {
        // It repeats itself. `plan_exit` starts it again when a card is left.
        // SAFETY: the window belongs to this thread.
        let _ = unsafe { KillTimer(Some(self.window), EXIT_TIMER) };
        let canvas = &self.canvas;
        self.shown.retain(|shown| {
            let Some(left_at) = shown.left_at else {
                return true;
            };
            // `SetTimer` can be a little early.
            if left_at.elapsed() + Duration::from_millis(20) < EXIT {
                return true;
            }
            if let (Some(canvas), Some(view)) = (canvas, &shown.view) {
                canvas.remove(view);
            }
            false
        });
        self.plan_exit();
        self.refresh();
    }

    /// Brings the screen in line with the state.
    fn refresh(&mut self) {
        if self.update().is_ok() {
            return;
        }
        // The device or the compositor is gone, for example after a driver update.
        for shown in &mut self.shown {
            shown.view = None;
        }
        self.canvas = None;
        self.canvas = Canvas::new(self.window).ok();
        if self.canvas.is_none() || self.update().is_err() {
            self.timer(RETRY_TIMER, Duration::from_secs(2));
        }
    }

    fn update(&mut self) -> Result<()> {
        if self.shown.is_empty() {
            self.close();
            return Ok(());
        }
        let monitors = screen::monitors();
        let Some(monitor) = placement::monitor(self.position, &monitors) else {
            return Ok(());
        };
        let (dpi, text) = (monitor.dpi as f32 / 96.0, theme::text_scale());
        let dragging = self.drag.as_ref().is_some_and(|drag| drag.moving);
        let logical = |compact| Size::new(compact, 1.0).map_or(0.0, |size| size.width as f32);
        // Larger text makes the whole panel larger, so that a line keeps its words. The width is
        // that of the real window, because a small screen can cut it.
        let measure = |height: f32| {
            let size = Size {
                width: f64::from(logical(self.compact) * text),
                height: f64::from(height * text),
            };
            placement::place(self.position, size, &monitors)
        };
        let Some(target) = measure(1.0) else {
            return Ok(());
        };
        let style = Style {
            theme: Theme::now(),
            scale: if dragging {
                self.style.scale
            } else {
                dpi * text
            },
            compact: self.compact,
            reduced_motion: theme::reduced_motion(),
            width: if dragging {
                self.style.width
            } else {
                target.width() as f32 / (dpi * text) - 2.0 * SIDE
            },
        };
        let rebuilt = style != self.style;
        let Some(canvas) = &self.canvas else {
            return Err(windows::core::Error::empty());
        };
        if rebuilt {
            self.style = style;
            for shown in &mut self.shown {
                shown.face = Face::new(&shown.entry.card, self.compact);
                if let Some(view) = shown.view.take() {
                    canvas.remove(&view);
                }
            }
        }

        for shown in &mut self.shown {
            let lines = canvas.message_lines(&style, &shown.face.message)?;
            shown.height = stack::card_height(&shown.face, self.compact, lines);
        }
        let staying = |s: &Shown| (!s.entry.leaving).then_some(s.height);
        let heights: Vec<Option<f32>> = self.shown.iter().map(staying).collect();
        let leaving = heights.iter().any(Option::is_none);
        let mut content = stack::total(heights.iter().flatten().copied(), self.compact);
        if leaving {
            // The window shrinks only after the last card has moved.
            content = content.max(self.content);
        }
        self.content = content;
        let Some(target) = measure(content) else {
            return Ok(());
        };
        let height = target.height() as f32;
        let hidden = (style.px(content) - height).max(0.0);
        let overflows = hidden > 1.0;
        self.scroll = if overflows {
            self.scroll.clamp(0.0, hidden)
        } else {
            0.0
        };
        let old_anchor = self.anchor;
        self.anchor = if overflows {
            Anchor::Top
        } else {
            placement::anchor(self.position, &monitors)
        };
        canvas.set_anchor(self.anchor, self.scroll)?;
        self.size = (target.width(), target.height());
        let thumb = overflows.then(|| {
            let width = style.px(3.0);
            let length = (height * height / style.px(content)).max(style.px(24.0));
            let y = (height - length) * self.scroll / hidden;
            (
                target.width() as f32 - width - style.px(3.0),
                y,
                width,
                length,
            )
        });
        canvas.set_thumb(thumb)?;

        let jump = rebuilt || !self.visible || old_anchor != self.anchor;
        let first = !self.visible;
        let tops = stack::tops(&heights, self.compact, self.anchor);
        for (shown, top) in self.shown.iter_mut().zip(tops) {
            if shown.entry.leaving {
                // It fades at its old place. Without a view, after a change of the look, it is gone.
                continue;
            }
            let state = shown.entry.card.state;
            let bar = (state != TaskState::Failed).then_some(shown.fill.is_none());
            let palette = style.theme.palette(&shown.face);
            let stale = shown.face.stale;
            let mut new = shown.view.is_none();
            if let Some(view) = &shown.view
                && !view.fits(shown.height, &palette, bar, stale)
            {
                canvas.remove(view);
                shown.view = None;
            }
            // A card that only changes its kind must not fade in again.
            new &= !rebuilt;
            let view = match &mut shown.view {
                Some(view) => view,
                None => {
                    let view = canvas.card(&style, shown.height, palette, bar, stale)?;
                    shown.view.insert(view)
                }
            };
            shown.top = top;
            canvas.put(&style, view, top, new, leaving, jump && !(first && new))?;
        }
        self.draw_words()?;
        self.show(target);
        self.move_bars();
        Ok(())
    }

    fn draw_words(&mut self) -> Result<()> {
        let hovered = self.hovered();
        let on_button = self.on_button();
        let Some(canvas) = &self.canvas else {
            return Ok(());
        };
        for shown in &mut self.shown {
            let number = Some(shown.number);
            let focus = self.has_focus && self.focus == number;
            let button = Button {
                visible: !shown.entry.leaving && (hovered == number || focus),
                hover: on_button == number,
                pressed: on_button == number && self.pressed == number,
                focus,
            };
            if let Some(view) = &mut shown.view {
                canvas.draw(&self.style, view, &shown.face, button)?;
            }
        }
        Ok(())
    }

    fn show(&mut self, target: Rect) {
        let dragging = self.drag.as_ref().is_some_and(|drag| drag.moving);
        let mut flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER;
        if dragging {
            // Its place belongs to the mouse until the end of the drag.
            flags |= SWP_NOMOVE;
        }
        let order = if self.visible {
            flags |= SWP_NOZORDER;
            None
        } else {
            flags |= SWP_SHOWWINDOW;
            Some(if self.always_on_top {
                HWND_TOPMOST
            } else {
                HWND_TOP
            })
        };
        if self.visible && window_rect(self.window) == Some(target) {
            return;
        }
        self.visible = true;
        // SAFETY: the window belongs to this thread.
        let _ = unsafe {
            SetWindowPos(
                self.window,
                order,
                target.left,
                target.top,
                target.width(),
                target.height(),
                flags,
            )
        };
    }

    fn close(&mut self) {
        if !std::mem::take(&mut self.visible) {
            return;
        }
        self.content = 0.0;
        self.scroll = 0.0;
        self.mouse = None;
        self.pressed = None;
        self.drag = None;
        self.set_tip(None);
        // SAFETY: the window belongs to this thread.
        let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
    }

    /// Moves the bars and plans the next time. Without a moving bar there is none.
    fn move_bars(&mut self) {
        if !self.visible {
            return;
        }
        let time = self.start.elapsed();
        let mut next: Option<Duration> = None;
        for shown in &mut self.shown {
            let Some(view) = &mut shown.view else {
                continue;
            };
            let Some(pixels) = view.bar_pixels() else {
                continue;
            };
            let (left, wait) = match &shown.fill {
                None if self.style.reduced_motion || is_stale(&shown.entry.card) => continue,
                None => {
                    let (left, wait) = motion::runner(time);
                    (left, Some(wait))
                }
                Some(fill) if self.style.reduced_motion => (fill.value(Duration::MAX) - 1.0, None),
                Some(fill) => (fill.value(time) - 1.0, fill.next(time, pixels)),
            };
            // An error shows up again at the next text.
            let _ = view.move_bar(left);
            next = [next, wait].into_iter().flatten().min();
        }
        let Some(wait) = next else { return };
        if self.frame_due {
            return;
        }
        if wait <= COARSE {
            self.frame_due = true;
            self.frames.start(wait);
        } else {
            self.timer(FRAME_TIMER, wait);
        }
    }

    /// The top left corner of a card in physical pixels of the window.
    fn corner(&self, shown: &Shown) -> (f32, f32) {
        let edge = if self.anchor == Anchor::Bottom {
            self.size.1 as f32
        } else {
            -self.scroll
        };
        (self.style.px(SIDE), edge + self.style.px(shown.top))
    }

    /// The card under the mouse and the place in it, in its logical pixels.
    fn under_mouse(&self) -> Option<(&Shown, f32, f32)> {
        let (x, y) = self.mouse?;
        self.shown
            .iter()
            .filter(|s| !s.entry.leaving)
            .find_map(|shown| {
                let (left, top) = self.corner(shown);
                let (x, y) = ((x - left) / self.style.scale, (y - top) / self.style.scale);
                let card = Area {
                    left: 0.0,
                    top: 0.0,
                    right: self.style.width,
                    bottom: shown.height,
                };
                card.contains(x, y).then_some((shown, x, y))
            })
    }

    fn hovered(&self) -> Option<u64> {
        if self.drag.as_ref().is_some_and(|drag| drag.moving) {
            return None;
        }
        self.under_mouse().map(|(shown, ..)| shown.number)
    }

    fn on_button(&self) -> Option<u64> {
        let (shown, x, y) = self.under_mouse()?;
        let button = shown.view.as_ref()?.spots.button;
        button.contains(x, y).then_some(shown.number)
    }

    fn physical(&self, shown: &Shown, area: Area) -> [f32; 4] {
        let (left, top) = self.corner(shown);
        let scale = self.style.scale;
        [
            left + area.left * scale,
            top + area.top * scale,
            left + area.right * scale,
            top + area.bottom * scale,
        ]
    }

    fn set_tip(&mut self, tip: Option<(RECT, String)>) {
        let width = self.size.0;
        if let Some(tooltip) = &mut self.tooltip {
            tooltip.set(tip, width);
        }
    }

    fn redraw(&mut self) {
        if self.draw_words().is_err() {
            self.refresh();
        }
    }

    fn mouse_moved(&mut self, place: (f32, f32)) {
        if self.mouse.is_none() {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.window,
                dwHoverTime: 0,
            };
            // SAFETY: a valid pointer, and a window of this thread.
            let _ = unsafe { TrackMouseEvent(&mut track) };
        }
        self.mouse = Some(place);
        if self.drag.is_some() {
            self.drag_moved(place);
            return;
        }
        let tip = self.under_mouse().and_then(|(shown, x, y)| {
            let cut = &shown.view.as_ref()?.spots.cut;
            let (area, text) = cut.iter().find(|(area, _)| area.contains(x, y))?;
            let [left, top, right, bottom] = self.physical(shown, *area).map(|v| v as i32);
            let area = RECT {
                left,
                top,
                right,
                bottom,
            };
            Some((area, text.clone()))
        });
        self.set_tip(tip);
        self.redraw();
    }

    fn mouse_down(&mut self, place: (f32, f32)) {
        self.mouse = Some(place);
        if let Some(number) = self.on_button() {
            self.pressed = Some(number);
        } else if let (Some(mouse), Some(window)) =
            (on_screen(self.window, place), window_rect(self.window))
        {
            self.drag = Some(Drag {
                mouse,
                window,
                moving: false,
            });
        }
        // SAFETY: the window belongs to this thread.
        unsafe { SetCapture(self.window) };
        self.redraw();
    }

    fn mouse_up(&mut self, place: (f32, f32)) {
        self.mouse = Some(place);
        let pressed = self.pressed.take();
        self.drag_ended();
        // SAFETY: a plain call. Its message arrives while the panel is in use and is ignored.
        let _ = unsafe { ReleaseCapture() };
        match pressed {
            Some(number) if self.on_button() == Some(number) => self.hide(number, false),
            _ => self.redraw(),
        }
    }

    fn drag_moved(&mut self, place: (f32, f32)) {
        let (Some(drag), Some(mouse)) = (&mut self.drag, on_screen(self.window, place)) else {
            return;
        };
        let (x, y) = (mouse.x - drag.mouse.x, mouse.y - drag.mouse.y);
        let started = !drag.moving;
        if started && x.abs() < DRAG_START && y.abs() < DRAG_START {
            return;
        }
        drag.moving = true;
        let flags = SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER;
        let (left, top) = (drag.window.left + x, drag.window.top + y);
        // SAFETY: the window belongs to this thread.
        let _ = unsafe { SetWindowPos(self.window, None, left, top, 0, 0, flags) };
        if started {
            self.set_tip(None);
            self.redraw();
        }
    }

    fn drag_ended(&mut self) {
        // A click without a movement is not a decision about the place.
        if !self.drag.take().is_some_and(|drag| drag.moving) {
            return;
        }
        if let Some(rect) = window_rect(self.window)
            && let Some(corner) = placement::dropped(rect, &screen::monitors())
        {
            self.position = Some(corner);
            self.app
                .change_settings(|settings| settings.position = Some(corner));
        }
        self.refresh();
    }

    /// Hides a card. The next one gets the keyboard focus, so that the user stays in the list.
    fn hide(&mut self, number: u64, by_keyboard: bool) {
        let Some(index) = self.shown.iter().position(|s| s.number == number) else {
            return;
        };
        if by_keyboard || self.focus == Some(number) {
            self.focus = self.neighbour(index);
            if let Some(next) = self.focus {
                self.scroll_to(next);
            }
        }
        let id = self.shown[index].id().to_owned();
        self.app.store.change(|store, _| store.hide_card(&id));
    }

    fn neighbour(&self, index: usize) -> Option<u64> {
        let stays = |s: &&Shown| !s.entry.leaving;
        let after = self.shown[index + 1..].iter().find(stays);
        let before = self.shown[..index].iter().rev().find(stays);
        after.or(before).map(|s| s.number)
    }

    fn key(&mut self, key: VIRTUAL_KEY) -> bool {
        let numbers: Vec<u64> = self
            .shown
            .iter()
            .filter(|s| !s.entry.leaving)
            .map(|s| s.number)
            .collect();
        if numbers.is_empty() {
            return false;
        }
        let last = numbers.len() - 1;
        let present = self
            .focus
            .and_then(|focus| numbers.iter().position(|n| *n == focus));
        // SAFETY: a plain query.
        let shift = unsafe { GetKeyState(VK_SHIFT.0.into()) } < 0;
        let back = key == VK_UP || key == VK_TAB && shift;
        let next = match (key, present) {
            (VK_HOME, _) => 0,
            (VK_END, _) => last,
            (VK_TAB | VK_UP | VK_DOWN, None) => 0,
            (VK_TAB | VK_UP | VK_DOWN, Some(0)) if back => last,
            (VK_TAB | VK_UP | VK_DOWN, Some(index)) if back => index - 1,
            (VK_TAB | VK_UP | VK_DOWN, Some(index)) => (index + 1) % numbers.len(),
            (VK_RETURN | VK_SPACE, Some(index)) => {
                self.hide(numbers[index], true);
                return true;
            }
            _ => return false,
        };
        self.focus_on(numbers[next]);
        true
    }

    fn focus_on(&mut self, number: u64) {
        self.focus = Some(number);
        self.scroll_to(number);
        self.redraw();
    }

    fn scroll_to(&mut self, number: u64) {
        let Some(shown) = self.shown.iter().find(|s| s.number == number) else {
            return;
        };
        let (_, top) = self.corner(shown);
        let margin = self.style.px(SIDE);
        let bottom = top + self.style.px(shown.height);
        let (above, below) = (top - margin, bottom + margin - self.size.1 as f32);
        if above < 0.0 {
            self.scroll_by(above);
        } else if below > 0.0 {
            self.scroll_by(below);
        }
    }

    fn scroll_by(&mut self, pixels: f32) {
        if self.style.px(self.content) > self.size.1 as f32 {
            self.scroll += pixels;
            self.refresh();
        }
    }

    fn focus_changed(&mut self, has_focus: bool) {
        self.has_focus = has_focus;
        let known = |focus| self.shown.iter().any(|s| s.number == focus);
        if has_focus && !self.focus.is_some_and(known) {
            self.focus = self
                .shown
                .iter()
                .find(|s| !s.entry.leaving)
                .map(|s| s.number);
        }
        self.redraw();
    }

    fn access_tree(&self) -> TreeUpdate {
        let items: Vec<AccessItem> = self
            .shown
            .iter()
            .filter(|s| !s.entry.leaving)
            .map(|shown| {
                let card = Area {
                    left: 0.0,
                    top: 0.0,
                    right: self.style.width,
                    bottom: shown.height,
                };
                let button = shown.view.as_ref().map_or(card, |view| view.spots.button);
                AccessItem {
                    number: shown.number,
                    face: &shown.face,
                    progress: match shown.entry.card.state {
                        TaskState::Succeeded => Some(1.0),
                        _ => shown.entry.card.progress.fraction(),
                    },
                    area: self.physical(shown, card),
                    button: self.physical(shown, button),
                }
            })
            .collect();
        let focus = self
            .focus
            .filter(|focus| items.iter().any(|item| item.number == *focus));
        access::tree(&items, focus, &self.news)
    }

    fn tell_screen_reader(&mut self) -> Option<QueuedEvents> {
        let tree = self.access_tree();
        self.adapter.update_if_active(|| tree)
    }
}

/// The user has started this process, so only it may hand the keyboard focus to the first one.
pub fn pass_foreground_right() {
    // SAFETY: a window that closes meanwhile only makes the calls fail.
    unsafe {
        if let Ok(window) = FindWindowW(WINDOW_CLASS, PCWSTR::null()) {
            let mut process = 0;
            GetWindowThreadProcessId(window, Some(&mut process));
            if process != 0 {
                let _ = AllowSetForegroundWindow(process);
            }
        }
    }
}

unsafe extern "system" fn window_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        main_thread::RUN => main_thread::run_all(),
        main_thread::FRAME => {
            with_quietly(|panel| {
                panel.frame_due = false;
                panel.move_bars();
            });
        }
        RELAYOUT => {
            with(|panel| {
                panel.relayout_posted = false;
                panel.refresh();
            });
            tray::update_icon();
        }
        WM_TIMER => match wparam.0 {
            EXIT_TIMER => _ = with(Panel::drop_left),
            id => {
                // SAFETY: the window belongs to this thread.
                let _ = unsafe { KillTimer(Some(window), id) };
                if id == FRAME_TIMER {
                    with_quietly(Panel::move_bars);
                } else {
                    with(Panel::refresh);
                }
            }
        },
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE | WM_SYSCOLORCHANGE => {
            with_quietly(|panel| {
                if !std::mem::replace(&mut panel.relayout_posted, true) {
                    // SAFETY: the message has no pointers.
                    let _ = unsafe { PostMessageW(Some(window), RELAYOUT, WPARAM(0), LPARAM(0)) };
                }
            });
        }
        // A click must not take the keyboard from the program in use.
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => _ = with(|panel| panel.mouse_moved(point(lparam))),
        WM_MOUSELEAVE => {
            with(|panel| {
                panel.mouse = None;
                panel.set_tip(None);
                panel.redraw();
            });
        }
        WM_LBUTTONDOWN => _ = with(|panel| panel.mouse_down(point(lparam))),
        WM_LBUTTONUP => _ = with(|panel| panel.mouse_up(point(lparam))),
        WM_CAPTURECHANGED => {
            with(|panel| {
                panel.pressed = None;
                panel.drag_ended();
            });
        }
        WM_MOUSEWHEEL => {
            let notches = f32::from((wparam.0 >> 16) as i16) / 120.0;
            with(|panel| panel.scroll_by(-notches * panel.style.px(60.0)));
        }
        WM_SETFOCUS => _ = with(|panel| panel.focus_changed(true)),
        WM_KILLFOCUS => _ = with(|panel| panel.focus_changed(false)),
        WM_KEYDOWN => {
            let key = VIRTUAL_KEY(wparam.0 as u16);
            if with(|panel| panel.key(key)) != Some(true) {
                // SAFETY: passes the message on unchanged.
                return unsafe { DefWindowProcW(window, message, wparam, lparam) };
            }
        }
        WM_CLOSE => {
            with(|panel| panel.app.store.change(|store, _| store.hide_panel()));
        }
        WM_ENDSESSION if wparam.0 != 0 => {
            super::shut_down();
            // An installer that asks the app to close does not end the process itself.
            super::quit();
        }
        // SAFETY: passes the message on unchanged.
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

/// For what changes nothing that a screen reader has to know.
fn with_quietly(action: impl FnOnce(&mut Panel)) {
    PANEL.with(|panel| {
        if let Ok(mut panel) = panel.try_borrow_mut()
            && let Some(panel) = panel.as_mut()
        {
            action(panel);
        }
    });
}
