//! Cards that the Windows compositor draws and animates.
//!
//! With `--rate 0` the compositor moves the bars at the rate of the screen. This process then has
//! no work, but the compositor has a lot on a fast screen. Otherwise this process moves them, and
//! nothing is drawn while no bar moves.
//!
//! Arguments: `percent`, `unknown`, `both` (default) or `idle`; `--seconds N`; `--rate N`;
//! `--rest MS` between two sweeps; `--backdrop`; `--gpu`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use windows::Foundation::TimeSpan;
use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::Graphics::SizeInt32;
use windows::System::DispatcherQueueController;
use windows::UI::Color;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    AnimationIterationBehavior, CompositionDrawingSurface, CompositionGraphicsDevice, Compositor,
    ContainerVisual, SpriteVisual,
};
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1DeviceContext, ID2D1Factory1,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_RANGE, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWriteCreateFactory, IDWriteFactory,
};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, INFINITE, SetWaitableTimer,
    TIMER_ALL_ACCESS,
};
use windows::Win32::System::WinRT::Composition::{
    ICompositionDrawingSurfaceInterop, ICompositorDesktopInterop, ICompositorInterop,
};
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE,
    PeekMessageW, PostQuitMessage, QS_ALLINPUT, RegisterClassW, SPI_GETWORKAREA, SW_SHOWNOACTIVATE,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetTimer, ShowWindow, SystemParametersInfoW, WM_DESTROY,
    WM_QUIT, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{Interface, Result, h, w};
use windows_numerics::{Vector2, Vector3};

const WIDTH: f32 = 340.0;
const MARGIN: f32 = 12.0;
const CARD: Vector2 = Vector2 {
    X: WIDTH - 2.0 * MARGIN,
    Y: 100.0,
};
const PAD: f32 = 15.0;
const BAR_TOP: f32 = 61.0;
const BAR: Vector2 = Vector2 {
    X: CARD.X - 2.0 * PAD,
    Y: 4.0,
};

struct Theme {
    surface: u32,
    line: u32,
    ink: u32,
    quiet: u32,
    track: u32,
    accent: u32,
}

/// `0xAARRGGBB`
const DARK: Theme = Theme {
    surface: 0xd92b2d2e,
    line: 0x26ffffff,
    ink: 0xfff4f5f5,
    quiet: 0xffb5babc,
    track: 0xff484d4f,
    accent: 0xff58c1d4,
};
const LIGHT: Theme = Theme {
    surface: 0xe0fcfcfc,
    line: 0x24000000,
    ink: 0xff1a1c1d,
    quiet: 0xff5a5f62,
    track: 0xffdce3e4,
    accent: 0xff0a7285,
};

fn color(argb: u32) -> Color {
    let [a, r, g, b] = argb.to_be_bytes();
    Color {
        A: a,
        R: r,
        G: g,
        B: b,
    }
}

fn d2d(argb: u32) -> D2D1_COLOR_F {
    let [a, r, g, b] = argb.to_be_bytes().map(|c| f32::from(c) / 255.0);
    D2D1_COLOR_F { r, g, b, a }
}

fn ms(ms: i64) -> TimeSpan {
    TimeSpan {
        Duration: ms * 10_000,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Percent,
    Unknown,
}

struct Card {
    kind: Kind,
    title: &'static str,
    origin: &'static str,
    text: CompositionDrawingSurface,
    fill: SpriteVisual,
    /// Where the bar is now, and the last movement of a measured value.
    drawn: Cell<f32>,
    from: Cell<f32>,
    to: Cell<f32>,
    moved: Cell<Instant>,
}

struct Panel {
    _target: DesktopWindowTarget,
    _queue: DispatcherQueueController,
    compositor: Compositor,
    dwrite: IDWriteFactory,
    theme: &'static Theme,
    scale: f32,
    cards: Vec<Card>,
    start: Instant,
    seconds: u64,
    rate: u32,
    /// The part of `SWEEP` in which the bar of an unknown job moves.
    rest: Duration,
}

const SWEEP: Duration = Duration::from_millis(1400);

/// Slow at both ends.
fn ease(share: f32) -> f32 {
    (1.0 - (std::f32::consts::PI * share.clamp(0.0, 1.0)).cos()) / 2.0
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

struct Text<'a> {
    text: &'a str,
    size: f32,
    weight: i32,
    argb: u32,
    left: f32,
    top: f32,
    right: f32,
    trailing: bool,
    /// The last characters that are quiet, like a percent sign.
    unit: u32,
}

impl Panel {
    fn draw(&self, dc: &ID2D1DeviceContext, t: &Text) -> Result<()> {
        let family = if t.size > 20.0 {
            w!("Segoe UI Variable Display")
        } else {
            w!("Segoe UI Variable Text")
        };
        let text: Vec<u16> = t.text.encode_utf16().collect();
        // SAFETY: plain COM calls on the thread of the device; all pointers live during the call.
        unsafe {
            let format = self.dwrite.CreateTextFormat(
                family,
                None,
                DWRITE_FONT_WEIGHT(t.weight),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                t.size,
                w!("en-us"),
            )?;
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            if t.trailing {
                format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;
            }
            let layout = self
                .dwrite
                .CreateTextLayout(&text, &format, t.right - t.left, 60.0)?;
            let typography = self.dwrite.CreateTypography()?;
            typography.AddFontFeature(DWRITE_FONT_FEATURE {
                nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                parameter: 1,
            })?;
            let length = text.len() as u32;
            let all = DWRITE_TEXT_RANGE {
                startPosition: 0,
                length,
            };
            layout.SetTypography(&typography, all)?;
            if t.unit > 0 {
                let range = DWRITE_TEXT_RANGE {
                    startPosition: length - t.unit,
                    length: t.unit,
                };
                layout.SetFontWeight(DWRITE_FONT_WEIGHT(400), range)?;
                let quiet = dc.CreateSolidColorBrush(&d2d(self.theme.quiet), None)?;
                layout.SetDrawingEffect(&quiet, range)?;
            }
            let brush = dc.CreateSolidColorBrush(&d2d(t.argb), None)?;
            let origin = Vector2 {
                X: t.left,
                Y: t.top,
            };
            dc.DrawTextLayout(origin, &layout, &brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
        Ok(())
    }

    fn draw_card(&self, card: &Card) -> Result<()> {
        let elapsed = self.start.elapsed().as_secs();
        let clock = format!("{}:{:02}", elapsed / 60, elapsed % 60);
        let percent = self.percent();
        let (value, unit, status) = match card.kind {
            Kind::Percent => {
                let left = self.seconds.saturating_sub(elapsed).max(1);
                (format!("{}%", percent as u32), 1, format!("{left} s left"))
            }
            Kind::Unknown => (clock, 0, "elapsed".to_owned()),
        };
        let (ink, quiet) = (self.theme.ink, self.theme.quiet);
        let right = CARD.X - PAD;
        let surface: ICompositionDrawingSurfaceInterop = card.text.cast()?;
        let mut offset = POINT::default();
        // SAFETY: `offset` is a valid out pointer, and every drawing ends before `EndDraw`.
        unsafe {
            let dc: ID2D1DeviceContext = surface.BeginDraw(None, &mut offset)?;
            let result = (|| {
                dc.SetDpi(96.0 * self.scale, 96.0 * self.scale);
                dc.SetTransform(&windows_numerics::Matrix3x2::translation(
                    offset.x as f32 / self.scale,
                    offset.y as f32 / self.scale,
                ));
                dc.Clear(Some(&D2D1_COLOR_F::default()));
                dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                let base = Text {
                    text: card.title,
                    size: 14.0,
                    weight: 600,
                    argb: ink,
                    left: PAD,
                    top: 10.0,
                    right: right - 95.0,
                    trailing: false,
                    unit: 0,
                };
                self.draw(&dc, &base)?;
                self.draw(
                    &dc,
                    &Text {
                        text: card.origin,
                        size: 12.0,
                        weight: 400,
                        argb: quiet,
                        top: 31.0,
                        ..base
                    },
                )?;
                self.draw(
                    &dc,
                    &Text {
                        text: &value,
                        size: 30.0,
                        weight: 600,
                        left: right - 110.0,
                        top: 8.0,
                        right,
                        trailing: true,
                        unit,
                        ..base
                    },
                )?;
                self.draw(
                    &dc,
                    &Text {
                        text: &status,
                        size: 12.0,
                        weight: 400,
                        argb: quiet,
                        left: right - 110.0,
                        top: 73.0,
                        right,
                        trailing: true,
                        ..base
                    },
                )
            })();
            surface.EndDraw()?;
            result
        }
    }

    fn percent(&self) -> f32 {
        let share = self.start.elapsed().as_secs_f32() / self.seconds as f32;
        (share * 100.0).min(100.0)
    }

    /// Moves the bars that this process drives. Returns how long nothing changes.
    fn frame(&self) -> Result<Duration> {
        let step = Duration::from_secs(1) / self.rate;
        let mut wait = Duration::from_secs(1);
        for card in &self.cards {
            let full = (BAR.X * self.scale).round();
            let x = match card.kind {
                Kind::Unknown => {
                    let period = SWEEP + self.rest;
                    let time = self.start.elapsed().as_secs_f32() % period.as_secs_f32();
                    let time = Duration::from_secs_f32(time);
                    wait = wait.min(if time < SWEEP { step } else { period - time });
                    let width = full / 3.0;
                    ease(time.as_secs_f32() / SWEEP.as_secs_f32()) * (full + width) - width
                }
                Kind::Percent => {
                    let share = (card.moved.get().elapsed().as_secs_f32() / 1.05).min(1.0);
                    if share < 1.0 {
                        // No sooner than the bar has moved by a quarter of a pixel.
                        let speed = (card.to.get() - card.from.get()).abs() / 1.05;
                        let quarter = Duration::from_secs_f32((0.25 / speed.max(0.25)).min(1.0));
                        wait = wait.min(step.max(quarter));
                    }
                    card.from.get() + (card.to.get() - card.from.get()) * share
                }
            };
            if (x - card.drawn.get()).abs() >= 0.2 {
                card.drawn.set(x);
                card.fill.SetOffset(at(x, 0.0))?;
            }
        }
        Ok(wait)
    }

    /// Moves the bar in one second to where it will be then, so it never stops between updates.
    fn move_fill(&self, card: &Card) -> Result<()> {
        let target = (self.percent() / 100.0 - 1.0) * BAR.X * self.scale;
        if self.rate > 0 {
            card.from.set(card.drawn.get());
            card.to.set(target);
            card.moved.set(Instant::now());
            return Ok(());
        }
        let animation = self.compositor.CreateScalarKeyFrameAnimation()?;
        let linear = self.compositor.CreateLinearEasingFunction()?;
        animation.InsertKeyFrameWithEasingFunction(1.0, target, &linear)?;
        animation.SetDuration(ms(1050))?;
        card.fill.StartAnimation(h!("Offset.X"), &animation)
    }

    fn tick(&self) -> Result<()> {
        for card in &self.cards {
            self.draw_card(card)?;
            if card.kind == Kind::Percent {
                self.move_fill(card)?;
            }
        }
        Ok(())
    }
}

/// Clips `visual` to a rounded rectangle of its own size.
fn round(
    compositor: &Compositor,
    visual: &ContainerVisual,
    size: Vector2,
    radius: f32,
) -> Result<()> {
    let shape = compositor.CreateRoundedRectangleGeometry()?;
    shape.SetSize(size)?;
    shape.SetCornerRadius(Vector2 {
        X: radius,
        Y: radius,
    })?;
    visual.SetSize(size)?;
    visual.SetClip(&compositor.CreateGeometricClipWithGeometry(&shape)?)
}

fn sprite(compositor: &Compositor, size: Vector2, argb: u32) -> Result<SpriteVisual> {
    let visual = compositor.CreateSpriteVisual()?;
    visual.SetSize(size)?;
    visual.SetBrush(&compositor.CreateColorBrushWithColor(color(argb))?)?;
    Ok(visual)
}

fn at(x: f32, y: f32) -> Vector3 {
    Vector3 { X: x, Y: y, Z: 0.0 }
}

#[derive(Clone, Copy)]
struct Options {
    /// The compositor animates at the rate of the screen.
    composed: bool,
    backdrop: bool,
}

#[allow(clippy::too_many_arguments)]
fn build_card(
    compositor: &Compositor,
    device: &CompositionGraphicsDevice,
    root: &ContainerVisual,
    theme: &Theme,
    scale: f32,
    index: usize,
    kind: Kind,
    options: Options,
) -> Result<Card> {
    let px = |v: Vector2| Vector2 {
        X: (v.X * scale).round(),
        Y: (v.Y * scale).round(),
    };
    let size = px(CARD);
    let place = compositor.CreateContainerVisual()?;
    let top = MARGIN + index as f32 * (CARD.Y + 8.0);
    place.SetOffset(at((MARGIN * scale).round(), (top * scale).round()))?;
    root.Children()?.InsertAtTop(&place)?;

    let body = compositor.CreateContainerVisual()?;
    round(compositor, &body, size, 8.0 * scale)?;
    place.Children()?.InsertAtTop(&body)?;
    let layers = body.Children()?;
    // What is behind the window, blurred by Windows, and the colour of the card on top.
    if options.backdrop {
        let backdrop = compositor.CreateSpriteVisual()?;
        backdrop.SetSize(size)?;
        backdrop.SetBrush(&compositor.CreateHostBackdropBrush()?)?;
        layers.InsertAtTop(&backdrop)?;
        layers.InsertAtTop(&sprite(compositor, size, theme.surface)?)?;
    } else {
        layers.InsertAtTop(&sprite(compositor, size, theme.surface | 0xff00_0000)?)?;
    }

    let bar = compositor.CreateContainerVisual()?;
    let bar_size = px(BAR);
    round(compositor, &bar, bar_size, bar_size.Y / 2.0)?;
    bar.SetOffset(at((PAD * scale).round(), (BAR_TOP * scale).round()))?;
    layers.InsertAtTop(&bar)?;
    bar.Children()?
        .InsertAtTop(&sprite(compositor, bar_size, theme.track)?)?;
    let width = if kind == Kind::Unknown {
        bar_size.X / 3.0
    } else {
        bar_size.X
    };
    let holder = compositor.CreateContainerVisual()?;
    let fill_size = Vector2 {
        X: width,
        Y: bar_size.Y,
    };
    let fill = sprite(compositor, fill_size, theme.accent)?;
    round(compositor, &fill.cast()?, fill_size, bar_size.Y / 2.0)?;
    fill.SetOffset(at(-width, 0.0))?;
    holder.Children()?.InsertAtTop(&fill)?;
    bar.Children()?.InsertAtTop(&holder)?;
    if kind == Kind::Unknown && options.composed {
        let sweep = compositor.CreateScalarKeyFrameAnimation()?;
        let ease = compositor.CreateCubicBezierEasingFunction(
            Vector2 { X: 0.45, Y: 0.1 },
            Vector2 { X: 0.55, Y: 0.9 },
        )?;
        sweep.InsertKeyFrame(0.0, -width)?;
        sweep.InsertKeyFrameWithEasingFunction(1.0, bar_size.X, &ease)?;
        sweep.SetDuration(ms(2200))?;
        sweep.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
        fill.StartAnimation(h!("Offset.X"), &sweep)?;
    }

    let border = compositor.CreateShapeVisual()?;
    border.SetSize(size)?;
    let outline = compositor.CreateRoundedRectangleGeometry()?;
    let half = scale / 2.0;
    outline.SetOffset(Vector2 { X: half, Y: half })?;
    outline.SetSize(Vector2 {
        X: size.X - scale,
        Y: size.Y - scale,
    })?;
    outline.SetCornerRadius(Vector2 {
        X: 7.5 * scale,
        Y: 7.5 * scale,
    })?;
    let shape = compositor.CreateSpriteShapeWithGeometry(&outline)?;
    shape.SetStrokeThickness(scale)?;
    shape.SetStrokeBrush(&compositor.CreateColorBrushWithColor(color(theme.line))?)?;
    border.Shapes()?.Append(&shape)?;
    layers.InsertAtTop(&border)?;

    let text = device.CreateDrawingSurface2(
        SizeInt32 {
            Width: size.X as i32,
            Height: size.Y as i32,
        },
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        DirectXAlphaMode::Premultiplied,
    )?;
    let words = compositor.CreateSpriteVisual()?;
    words.SetSize(size)?;
    words.SetBrush(&compositor.CreateSurfaceBrushWithSurface(&text)?)?;
    layers.InsertAtTop(&words)?;

    // Slides in, like the cards of the present panel.
    let enter = compositor.CreateScalarKeyFrameAnimation()?;
    enter.InsertKeyFrame(0.0, 0.0)?;
    enter.InsertKeyFrame(1.0, 1.0)?;
    enter.SetDuration(ms(260))?;
    place.StartAnimation(h!("Opacity"), &enter)?;
    let rise = compositor.CreateScalarKeyFrameAnimation()?;
    let out = compositor
        .CreateCubicBezierEasingFunction(Vector2 { X: 0.1, Y: 0.9 }, Vector2 { X: 0.2, Y: 1.0 })?;
    rise.InsertKeyFrame(0.0, (top + 14.0) * scale)?;
    rise.InsertKeyFrameWithEasingFunction(1.0, (top * scale).round(), &out)?;
    rise.SetDuration(ms(320))?;
    place.StartAnimation(h!("Offset.Y"), &rise)?;

    let (title, origin) = match kind {
        Kind::Percent => ("Render sample video", "Claude Code · RunPerch"),
        Kind::Unknown => ("Unknown length job", "Claude Code · RunPerch"),
    };
    Ok(Card {
        kind,
        title,
        origin,
        text,
        fill,
        drawn: Cell::new(-width),
        from: Cell::new(-width),
        to: Cell::new(-width),
        moved: Cell::new(Instant::now()),
    })
}

fn light() -> bool {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: the pointers belong to `value` and `size`, which live during the call.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    result.is_ok() && value != 0
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_TIMER => {
            let done = PANEL.with_borrow(|panel| {
                panel.as_ref().is_some_and(|p| {
                    if let Err(e) = p.tick() {
                        eprintln!("{e}");
                    }
                    p.start.elapsed().as_secs() > p.seconds
                })
            });
            if done {
                // SAFETY: a plain call on the thread of the message loop.
                unsafe { PostQuitMessage(0) };
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: as above.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // SAFETY: passes the message on unchanged.
        _ => unsafe { DefWindowProcW(window, message, w, l) },
    }
}

fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let has = |name: &str| arguments.iter().any(|a| a == name);
    let seconds = arguments
        .iter()
        .position(|a| a == "--seconds")
        .and_then(|i| arguments.get(i + 1)?.parse().ok())
        .unwrap_or(40);
    let number = |name: &str| {
        let index = arguments.iter().position(|a| a == name)?;
        arguments.get(index + 1)?.parse::<u32>().ok()
    };
    // 0: the compositor animates.
    let rate = number("--rate").unwrap_or(60);
    let rest = Duration::from_millis(number("--rest").unwrap_or(1100).into());
    let options = Options {
        composed: rate == 0,
        backdrop: has("--backdrop"),
    };
    let kinds: &[Kind] = if has("percent") {
        &[Kind::Percent]
    } else if has("unknown") {
        &[Kind::Unknown]
    } else if has("idle") {
        &[]
    } else {
        &[Kind::Unknown, Kind::Percent]
    };
    let theme = if light() { &LIGHT } else { &DARK };

    // SAFETY: Win32 and COM calls with pointers to locals that live during each call. All objects
    // stay on this thread.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let queue = CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })?;
        let scale = GetDpiForSystem() as f32 / 96.0;
        let module = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: module.into(),
            lpszClassName: w!("BarWrenPrototype"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let mut area = RECT::default();
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&raw mut area).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )?;
        let width = (WIDTH * scale) as i32;
        let height = ((2.0 * MARGIN + kinds.len() as f32 * (CARD.Y + 8.0)) * scale) as i32;
        let window = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class.lpszClassName,
            w!("BarWren prototype"),
            WS_POPUP,
            area.right - width,
            area.bottom - height,
            width,
            height,
            None,
            None,
            Some(module.into()),
            None,
        )?;
        let enabled = 1i32;
        DwmSetWindowAttribute(
            window,
            DWMWA_USE_HOSTBACKDROPBRUSH,
            (&raw const enabled).cast(),
            size_of::<i32>() as u32,
        )?;

        let compositor = Compositor::new()?;
        let target = compositor
            .cast::<ICompositorDesktopInterop>()?
            .CreateDesktopWindowTarget(window, true)?;
        let root = compositor.CreateContainerVisual()?;
        target.SetRoot(&root)?;

        // The software renderer is enough for a line of text and needs no graphics driver.
        let kind = if has("--gpu") {
            D3D_DRIVER_TYPE_HARDWARE
        } else {
            D3D_DRIVER_TYPE_WARP
        };
        let mut d3d: Option<ID3D11Device> = None;
        D3D11CreateDevice(
            None,
            kind,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut d3d),
            None,
            None,
        )?;
        let dxgi: IDXGIDevice = d3d.expect("a device after success").cast()?;
        let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let d2d_device = factory.CreateDevice(&dxgi)?;
        let device = compositor
            .cast::<ICompositorInterop>()?
            .CreateGraphicsDevice(&d2d_device)?;
        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

        let cards = kinds
            .iter()
            .enumerate()
            .map(|(i, &kind)| {
                build_card(&compositor, &device, &root, theme, scale, i, kind, options)
            })
            .collect::<Result<_>>()?;
        let panel = Panel {
            _target: target,
            _queue: queue,
            compositor,
            dwrite,
            theme,
            scale,
            cards,
            start: Instant::now(),
            seconds,
            rate,
            rest,
        };
        panel.tick()?;
        PANEL.set(Some(panel));
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        SetTimer(Some(window), 1, 1000, None);

        let timer = CreateWaitableTimerExW(
            None,
            None,
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS.0,
        )?;
        let mut due = Instant::now();
        let mut message = MSG::default();
        'app: loop {
            if rate > 0 && Instant::now() >= due {
                let now = Instant::now();
                let wait = PANEL.with_borrow(|p| p.as_ref().map(Panel::frame).transpose())?;
                let wait = wait.unwrap_or(Duration::from_secs(1));
                // Adds to the last time and not to now, so that the frames stay evenly spaced.
                due = if due + wait > now {
                    due + wait
                } else {
                    now + wait
                };
                let left = due.saturating_duration_since(Instant::now());
                let time = -(left.as_nanos() as i64 / 100).max(1);
                SetWaitableTimer(timer, &time, 0, None, None, false)?;
            }
            MsgWaitForMultipleObjects(Some(&[timer]), false, INFINITE, QS_ALLINPUT);
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                if message.message == WM_QUIT {
                    break 'app;
                }
                DispatchMessageW(&message);
            }
        }
        PANEL.set(None);
    }
    Ok(())
}
