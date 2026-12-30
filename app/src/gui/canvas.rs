//! Draws the cards. Windows puts them together: this process draws only the text of a card, and
//! only when the text changes. A bar is an own visual, so a movement draws nothing again.

use std::time::Duration;

use barwren_app::card::Anchor;
use barwren_app::face::{Face, is_right_to_left};
use barwren_app::motion::RUNNER;
use barwren_app::stack::{LINE, SIDE};
use barwren_protocol::TaskState;
use windows::Foundation::TimeSpan;
use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::Graphics::SizeInt32;
use windows::UI::Color;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    CompositionDrawingSurface, CompositionGraphicsDevice, Compositor, ContainerVisual,
    SpriteVisual, Visual,
};
use windows::Win32::Foundation::{HMODULE, HWND, POINT};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES1, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    D2D1CreateFactory, ID2D1DeviceContext, ID2D1Factory1, ID2D1SolidColorBrush, ID2D1StrokeStyle1,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_LINE_SPACING_METHOD_UNIFORM, DWRITE_READING_DIRECTION_RIGHT_TO_LEFT,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_EMERGENCY_BREAK,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Composition::{
    ICompositionDrawingSurfaceInterop, ICompositorDesktopInterop, ICompositorInterop,
};
use windows::core::{Interface, Result, h, w};
use windows_numerics::{Matrix3x2, Vector2, Vector3};

use super::theme::{Argb, Palette, Theme};

/// Between the edge of a card and its content.
const PAD: f32 = 15.0;
const COMPACT_PAD: f32 = 13.0;
const GAP: f32 = 12.0;
const RADIUS: f32 = 8.0;
const BUTTON: (f32, f32) = (42.0, 22.0);
const ENTER: Duration = Duration::from_millis(220);
/// The fade of a leaving card, after which the others close the gap.
const FADE: Duration = Duration::from_millis(90);
const SETTLE: Duration = Duration::from_millis(150);
/// How far a new card slides.
const SLIDE: f32 = 10.0;

/// A rectangle in the logical pixels of its card.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Area {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Area {
    fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y)
    }

    fn grown(&self, by: f32) -> Self {
        Self::new(
            self.left - by,
            self.top - by,
            self.right + by,
            self.bottom + by,
        )
    }

    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.left,
            top: self.top,
            right: self.right,
            bottom: self.bottom,
        }
    }
}

/// What all cards have in common. A change builds the cards again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    pub theme: Theme,
    /// Physical pixels in a logical one.
    pub scale: f32,
    pub compact: bool,
    pub reduced_motion: bool,
    /// Of a card, in logical pixels.
    pub width: f32,
}

impl Style {
    pub fn px(&self, logical: f32) -> f32 {
        (logical * self.scale).round()
    }

    fn pad(&self) -> f32 {
        if self.compact { COMPACT_PAD } else { PAD }
    }

    pub fn message_width(&self) -> f32 {
        self.width - 2.0 * self.pad()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Button {
    /// Shows with the mouse on the card or with the keyboard focus.
    pub visible: bool,
    pub hover: bool,
    pub pressed: bool,
    pub focus: bool,
}

/// Where the parts of a card are that react to the mouse.
#[derive(Debug, Clone, Default)]
pub struct Spots {
    pub button: Area,
    /// Texts that do not fit, with their full length.
    pub cut: Vec<(Area, String)>,
}

/// A card on the screen.
pub struct CardView {
    place: ContainerVisual,
    bar: Option<Bar>,
    surface: CompositionDrawingSurface,
    /// The height in logical pixels.
    height: f32,
    palette: Palette,
    dashed: bool,
    drawn: Option<(Face, Button)>,
    top: Option<f32>,
    pub spots: Spots,
}

struct Bar {
    fill: SpriteVisual,
    /// Of the track in physical pixels.
    width: f32,
    unknown: bool,
    drawn: f32,
}

impl CardView {
    pub fn fits(
        &self,
        height: f32,
        palette: &Palette,
        unknown: Option<bool>,
        dashed: bool,
    ) -> bool {
        self.height == height
            && self.dashed == dashed
            && self.palette == *palette
            && self.bar.as_ref().map(|bar| bar.unknown) == unknown
    }

    /// The length of the bar in physical pixels.
    pub fn bar_pixels(&self) -> Option<f32> {
        self.bar.as_ref().map(|bar| bar.width)
    }

    /// Moves the bar. `left` is the left edge of the moving part as a share of the track.
    pub fn move_bar(&mut self, left: f32) -> Result<()> {
        if let Some(bar) = &mut self.bar {
            let x = left * bar.width;
            // Less is not visible.
            if (x - bar.drawn).abs() >= 0.2 {
                bar.drawn = x;
                bar.fill.SetOffset(at(x, 0.0))?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Font {
    size: f32,
    weight: i32,
    display: bool,
}

const TITLE: Font = Font {
    size: 14.0,
    weight: 600,
    display: false,
};
const SMALL: Font = Font {
    size: 12.0,
    weight: 400,
    display: false,
};

pub struct Canvas {
    compositor: Compositor,
    _target: DesktopWindowTarget,
    /// All cards. It sits at the edge of the window that stays in place, and Windows keeps it
    /// there while the window grows, so the cards do not shake.
    stack: ContainerVisual,
    thumb: SpriteVisual,
    device: CompositionGraphicsDevice,
    dwrite: IDWriteFactory,
    round_ends: ID2D1StrokeStyle1,
}

fn color(argb: Argb) -> Color {
    let [a, r, g, b] = argb.to_be_bytes();
    Color {
        A: a,
        R: r,
        G: g,
        B: b,
    }
}

fn d2d(argb: Argb) -> D2D1_COLOR_F {
    let [a, r, g, b] = argb.to_be_bytes().map(|c| f32::from(c) / 255.0);
    D2D1_COLOR_F { r, g, b, a }
}

fn at(x: f32, y: f32) -> Vector3 {
    Vector3 { X: x, Y: y, Z: 0.0 }
}

fn vector(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

fn span(duration: Duration) -> TimeSpan {
    TimeSpan {
        Duration: (duration.as_nanos() / 100) as i64,
    }
}

impl Canvas {
    /// The thread of `window` must have a dispatcher queue.
    pub fn new(window: HWND) -> Result<Self> {
        let compositor = Compositor::new()?;
        // SAFETY: `window` belongs to this thread. The pointers belong to locals that live during
        // the calls.
        let (target, device, dwrite, round_ends) = unsafe {
            let target = compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(window, true)?;
            // The software renderer is enough for a few words, and it needs neither the memory of
            // a graphics driver nor a graphics card that stays awake.
            let mut d3d = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                None,
            )?;
            let d3d = d3d.ok_or_else(windows::core::Error::empty)?;
            let factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d_device = factory.CreateDevice(&d3d.cast::<IDXGIDevice>()?)?;
            let device = compositor
                .cast::<ICompositorInterop>()?
                .CreateGraphicsDevice(&d2d_device)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let round = D2D1_STROKE_STYLE_PROPERTIES1 {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                miterLimit: 10.0,
                ..Default::default()
            };
            (
                target,
                device,
                dwrite,
                factory.CreateStrokeStyle(&round, None)?,
            )
        };
        let root = compositor.CreateContainerVisual()?;
        root.SetRelativeSizeAdjustment(vector(1.0, 1.0))?;
        target.SetRoot(&root)?;
        let stack = compositor.CreateContainerVisual()?;
        root.Children()?.InsertAtTop(&stack)?;
        let thumb = compositor.CreateSpriteVisual()?;
        thumb.SetBrush(&compositor.CreateColorBrushWithColor(color(0xff7d8588))?)?;
        thumb.SetIsVisible(false)?;
        root.Children()?.InsertAtTop(&thumb)?;
        Ok(Self {
            compositor,
            _target: target,
            stack,
            thumb,
            device,
            dwrite,
            round_ends,
        })
    }

    /// Moves all cards. `scroll` is in physical pixels, for cards that hang at the top.
    pub fn set_anchor(&self, anchor: Anchor, scroll: f32) -> Result<()> {
        let bottom = if anchor == Anchor::Bottom { 1.0 } else { 0.0 };
        self.stack.SetRelativeOffsetAdjustment(at(0.0, bottom))?;
        self.stack.SetOffset(at(0.0, -scroll))
    }

    /// The scroll mark at the right edge, or none. In physical pixels.
    pub fn set_thumb(&self, thumb: Option<(f32, f32, f32, f32)>) -> Result<()> {
        self.thumb.SetIsVisible(thumb.is_some())?;
        if let Some((x, y, width, height)) = thumb {
            self.thumb.SetOffset(at(x, y))?;
            let thumb: ContainerVisual = self.thumb.cast()?;
            self.round(&thumb, vector(width, height), width / 2.0)?;
        }
        Ok(())
    }

    /// Gives `visual` a size and cuts it to a rounded rectangle.
    fn round(&self, visual: &ContainerVisual, size: Vector2, radius: f32) -> Result<()> {
        let shape = self.compositor.CreateRoundedRectangleGeometry()?;
        shape.SetSize(size)?;
        shape.SetCornerRadius(vector(radius, radius))?;
        visual.SetSize(size)?;
        visual.SetClip(&self.compositor.CreateGeometricClipWithGeometry(&shape)?)
    }

    fn sprite(&self, size: Vector2, argb: Argb) -> Result<SpriteVisual> {
        let visual = self.compositor.CreateSpriteVisual()?;
        visual.SetSize(size)?;
        visual.SetBrush(&self.compositor.CreateColorBrushWithColor(color(argb))?)?;
        Ok(visual)
    }

    /// Builds a card. `unknown` is `None` without a bar, else whether its value is unknown.
    pub fn card(
        &self,
        style: &Style,
        height: f32,
        palette: Palette,
        unknown: Option<bool>,
        dashed: bool,
    ) -> Result<CardView> {
        let size = vector(style.px(style.width), style.px(height));
        let place = self.compositor.CreateContainerVisual()?;
        self.round(&place, size, RADIUS * style.scale)?;
        let layers = place.Children()?;
        layers.InsertAtTop(&self.sprite(size, palette.surface)?)?;
        let bar = unknown
            .map(|unknown| self.bar(style, height, &palette, unknown, dashed, &layers))
            .transpose()?;

        let border = self.compositor.CreateShapeVisual()?;
        border.SetSize(size)?;
        let contrast = matches!(style.theme, Theme::Contrast(_));
        let thickness = style.scale * if contrast { 2.0 } else { 1.0 };
        let half = thickness / 2.0;
        let outline = self.compositor.CreateRoundedRectangleGeometry()?;
        outline.SetOffset(vector(half, half))?;
        outline.SetSize(vector(size.X - thickness, size.Y - thickness))?;
        let radius = RADIUS * style.scale - half;
        outline.SetCornerRadius(vector(radius, radius))?;
        let shape = self.compositor.CreateSpriteShapeWithGeometry(&outline)?;
        shape.SetStrokeThickness(thickness)?;
        shape.SetStrokeBrush(
            &self
                .compositor
                .CreateColorBrushWithColor(color(palette.line))?,
        )?;
        if contrast && dashed {
            // The state must not depend on a colour alone.
            shape.StrokeDashArray()?.Append(3.0)?;
        }
        border.Shapes()?.Append(&shape)?;
        layers.InsertAtTop(&border)?;

        let surface = self.device.CreateDrawingSurface2(
            SizeInt32 {
                Width: size.X as i32,
                Height: size.Y as i32,
            },
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            DirectXAlphaMode::Premultiplied,
        )?;
        let words = self.compositor.CreateSpriteVisual()?;
        words.SetSize(size)?;
        words.SetBrush(&self.compositor.CreateSurfaceBrushWithSurface(&surface)?)?;
        layers.InsertAtTop(&words)?;
        Ok(CardView {
            place,
            bar,
            surface,
            height,
            palette,
            dashed,
            drawn: None,
            top: None,
            spots: Spots::default(),
        })
    }

    fn bar(
        &self,
        style: &Style,
        height: f32,
        palette: &Palette,
        unknown: bool,
        stale: bool,
        layers: &windows::UI::Composition::VisualCollection,
    ) -> Result<Bar> {
        let (left, top, thick) = if style.compact {
            // The lower edge of the card.
            (0.0, height - 3.0, 3.0)
        } else {
            (PAD, 61.0, 4.0)
        };
        let size = vector(style.px(style.width - 2.0 * left), style.px(thick));
        let track = self.compositor.CreateContainerVisual()?;
        let radius = if style.compact { 0.0 } else { size.Y / 2.0 };
        self.round(&track, size, radius)?;
        let bottom = style.px(height) - size.Y;
        let top = if style.compact { bottom } else { style.px(top) };
        track.SetOffset(at(style.px(left), top))?;
        let parts = track.Children()?;
        parts.InsertAtTop(&self.sprite(size, palette.track)?)?;
        layers.InsertAtTop(&track)?;

        let length = if unknown { size.X * RUNNER } else { size.X };
        let fill = self.sprite(vector(length, size.Y), palette.accent)?;
        let rounded: ContainerVisual = fill.cast()?;
        self.round(&rounded, vector(length, size.Y), radius)?;
        let mut start = -length;
        if unknown && style.reduced_motion {
            // Dashes along the whole line: clearly not a measured value.
            let (dash, step) = (style.px(10.0), style.px(18.0));
            for i in 0..(size.X / step).ceil() as i32 {
                let part = self.sprite(vector(dash, size.Y), palette.accent)?;
                part.SetOffset(at(i as f32 * step, 0.0))?;
                parts.InsertAtTop(&part)?;
            }
        } else {
            if unknown && stale {
                start = length;
            }
            parts.InsertAtTop(&fill)?;
        }
        fill.SetOffset(at(start, 0.0))?;
        Ok(Bar {
            fill,
            width: size.X,
            unknown,
            drawn: start,
        })
    }

    fn slide(
        &self,
        visual: &Visual,
        from: f32,
        to: f32,
        length: Duration,
        delay: Duration,
    ) -> Result<()> {
        let animation = self.compositor.CreateScalarKeyFrameAnimation()?;
        let ease = self
            .compositor
            .CreateCubicBezierEasingFunction(vector(0.1, 0.9), vector(0.2, 1.0))?;
        animation.InsertKeyFrame(0.0, from)?;
        animation.InsertKeyFrameWithEasingFunction(1.0, to, &ease)?;
        animation.SetDuration(span(length))?;
        animation.SetDelayTime(span(delay))?;
        visual.StartAnimation(h!("Offset.Y"), &animation)
    }

    fn fade(&self, visual: &Visual, to: f32, length: Duration) -> Result<()> {
        let animation = self.compositor.CreateScalarKeyFrameAnimation()?;
        animation.InsertKeyFrame(1.0, to)?;
        animation.SetDuration(span(length))?;
        visual.StartAnimation(h!("Opacity"), &animation)
    }

    /// Puts a card at `top`, in logical pixels from the edge that stays in place. `new` cards
    /// fade in and the others slide there, except when `jump` says that nothing may move.
    pub fn put(
        &self,
        style: &Style,
        view: &mut CardView,
        top: f32,
        new: bool,
        after_fade: bool,
        jump: bool,
    ) -> Result<()> {
        let y = style.px(top);
        let old = view.top.replace(y);
        let visual: Visual = view.place.cast()?;
        if old.is_none() {
            self.stack.Children()?.InsertAtTop(&visual)?;
        }
        let still = jump || style.reduced_motion;
        match old {
            None if new && !still => {
                let from = if top < 0.0 { SLIDE } else { -SLIDE };
                visual.SetOffset(at(style.px(SIDE), y))?;
                visual.SetOpacity(0.0)?;
                self.fade(&visual, 1.0, ENTER)?;
                self.slide(&visual, y + style.px(from), y, ENTER, Duration::ZERO)?;
            }
            Some(old) if old != y && !still => {
                let delay = if after_fade { FADE } else { Duration::ZERO };
                self.slide(&visual, old, y, SETTLE, delay)?;
            }
            Some(old) if old == y => {}
            _ => {
                visual.StopAnimation(h!("Offset.Y"))?;
                visual.SetOffset(at(style.px(SIDE), y))?;
            }
        }
        Ok(())
    }

    pub fn leave(&self, view: &CardView) -> Result<()> {
        self.fade(&view.place.cast()?, 0.0, FADE)
    }

    pub fn come_back(&self, view: &CardView) -> Result<()> {
        self.fade(&view.place.cast()?, 1.0, FADE)
    }

    pub fn remove(&self, view: &CardView) {
        if let Ok(cards) = self.stack.Children() {
            // Fails only for a card that was never put.
            let _ = cards.Remove(&view.place);
        }
    }

    /// Two at most count.
    pub fn message_lines(&self, style: &Style, message: &str) -> Result<u32> {
        if message.is_empty() {
            return Ok(0);
        }
        let layout = self.paragraph(message, style.message_width())?;
        Ok(metrics(&layout)?.lineCount.clamp(1, 2))
    }

    fn layout(&self, text: &str, font: Font, width: f32) -> Result<IDWriteTextLayout> {
        let family = if font.display {
            w!("Segoe UI Variable Display")
        } else {
            w!("Segoe UI Variable Text")
        };
        let text: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: plain COM calls. The strings live during the calls.
        unsafe {
            let format = self.dwrite.CreateTextFormat(
                family,
                None,
                DWRITE_FONT_WEIGHT(font.weight),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                font.size,
                w!("en-us"),
            )?;
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            let layout = self
                .dwrite
                .CreateTextLayout(&text, &format, width.max(0.0), 1_000.0)?;
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                ..Default::default()
            };
            let sign = self.dwrite.CreateEllipsisTrimmingSign(&format)?;
            layout.SetTrimming(&trimming, &sign)?;
            // Digits of equal width, so that a changing number does not shake.
            let typography = self.dwrite.CreateTypography()?;
            typography.AddFontFeature(DWRITE_FONT_FEATURE {
                nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                parameter: 1,
            })?;
            layout.SetTypography(&typography, whole(text.len()))?;
            Ok(layout)
        }
    }

    /// The width that a text needs in one line.
    fn measure(&self, text: &str, font: Font) -> Result<f32> {
        if text.is_empty() {
            return Ok(0.0);
        }
        Ok(metrics(&self.layout(text, font, 10_000.0)?)?
            .widthIncludingTrailingWhitespace
            .ceil())
    }

    fn paragraph(&self, text: &str, width: f32) -> Result<IDWriteTextLayout> {
        let layout = self.layout(text, SMALL, width)?;
        // SAFETY: plain COM calls.
        unsafe {
            layout.SetWordWrapping(DWRITE_WORD_WRAPPING_EMERGENCY_BREAK)?;
            layout.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, LINE, LINE * 0.78)?;
        }
        Ok(layout)
    }

    /// Draws the words of a card, unless they are on the screen already.
    pub fn draw(
        &self,
        style: &Style,
        view: &mut CardView,
        face: &Face,
        button: Button,
    ) -> Result<()> {
        if view
            .drawn
            .as_ref()
            .is_some_and(|(f, b)| f == face && *b == button)
        {
            return Ok(());
        }
        let surface: ICompositionDrawingSurfaceInterop = view.surface.cast()?;
        let mut offset = POINT::default();
        // SAFETY: `offset` is a valid out pointer. `EndDraw` follows in every case, and `context`
        // is not used after it.
        let spots = unsafe {
            let context: ID2D1DeviceContext = surface.BeginDraw(None, &mut offset)?;
            context.SetDpi(96.0 * style.scale, 96.0 * style.scale);
            context.SetTransform(&Matrix3x2::translation(
                offset.x as f32 / style.scale,
                offset.y as f32 / style.scale,
            ));
            context.Clear(Some(&D2D1_COLOR_F::default()));
            context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let mut painter = Painter {
                canvas: self,
                context: &context,
                palette: &view.palette,
                spots: Spots::default(),
            };
            let result = if style.compact {
                painter.compact(style, face, button)
            } else {
                painter.full(style, face, button)
            };
            let spots = painter.spots;
            surface.EndDraw()?;
            result.map(|()| spots)?
        };
        view.spots = spots;
        view.drawn = Some((face.clone(), button));
        Ok(())
    }
}

fn whole(length: usize) -> DWRITE_TEXT_RANGE {
    DWRITE_TEXT_RANGE {
        startPosition: 0,
        length: length as u32,
    }
}

fn metrics(layout: &IDWriteTextLayout) -> Result<DWRITE_TEXT_METRICS> {
    let mut metrics = DWRITE_TEXT_METRICS::default();
    // SAFETY: a valid out pointer.
    unsafe { layout.GetMetrics(&mut metrics) }?;
    Ok(metrics)
}

struct Painter<'a> {
    canvas: &'a Canvas,
    context: &'a ID2D1DeviceContext,
    palette: &'a Palette,
    spots: Spots,
}

impl Painter<'_> {
    fn brush(&self, argb: Argb) -> Result<ID2D1SolidColorBrush> {
        // SAFETY: the colour lives during the call.
        unsafe { self.context.CreateSolidColorBrush(&d2d(argb), None) }
    }

    fn place(&self, layout: &IDWriteTextLayout, area: Area, argb: Argb) -> Result<()> {
        let height = metrics(layout)?.height;
        let top = area.top + (area.bottom - area.top - height) / 2.0;
        let brush = self.brush(argb)?;
        // SAFETY: both objects live during the call.
        unsafe {
            let origin = vector(area.left, top);
            self.context
                .DrawTextLayout(origin, layout, &brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
        Ok(())
    }

    /// One line at the left edge of `area`, cut with an ellipsis.
    fn line(&mut self, text: &str, font: Font, area: Area, argb: Argb) -> Result<()> {
        let width = area.right - area.left;
        if text.is_empty() || width <= 0.0 {
            return Ok(());
        }
        let layout = self.canvas.layout(text, font, width)?;
        left_aligned(&layout, text)?;
        self.place(&layout, area, argb)?;
        if self.canvas.measure(text, font)? > width + 1.0 {
            self.spots.cut.push((area, text.to_owned()));
        }
        Ok(())
    }

    fn trailing(&self, text: &str, font: Font, area: Area, argb: Argb) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let layout = self.canvas.layout(text, font, area.right - area.left)?;
        // SAFETY: a plain COM call.
        unsafe { layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING) }?;
        self.place(&layout, area, argb)
    }

    /// Draws the large text and returns its left edge.
    fn value(&self, face: &Face, compact: bool, right: f32, top: f32, bottom: f32) -> Result<f32> {
        let running = face.state == TaskState::Running;
        let size = match (compact, running, face.value.reserve.len()) {
            (true, ..) => 16.0,
            (_, false, _) => 22.0,
            (.., 0..=5) => 30.0,
            (.., 6..=7) => 24.0,
            _ => 18.0,
        };
        let font = Font {
            size,
            weight: 600,
            display: true,
        };
        let width = self.canvas.measure(&face.value.reserve, font)?;
        let left = right - width;
        let area = Area::new(left, top, right, bottom);
        if !running {
            self.trailing(&face.value.main, font, area, self.palette.accent)?;
            if face.state != TaskState::Succeeded {
                return Ok(left);
            }
            let check = size * 0.9;
            self.check(left - 6.0 - check, (top + bottom - check) / 2.0, check)?;
            return Ok(left - 6.0 - check);
        }
        let text = format!("{}{}", face.value.main, face.value.unit);
        let layout = self.canvas.layout(&text, font, width)?;
        let quiet = self.brush(self.palette.quiet)?;
        let unit = DWRITE_TEXT_RANGE {
            startPosition: face.value.main.encode_utf16().count() as u32,
            length: face.value.unit.encode_utf16().count() as u32,
        };
        // SAFETY: plain COM calls. The layout keeps the brush alive.
        unsafe {
            layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;
            layout.SetFontWeight(DWRITE_FONT_WEIGHT(400), unit)?;
            layout.SetDrawingEffect(&quiet, unit)?;
        }
        self.place(&layout, area, self.palette.ink)?;
        Ok(left)
    }

    fn check(&self, x: f32, y: f32, size: f32) -> Result<()> {
        let brush = self.brush(self.palette.accent)?;
        let point = |px: f32, py: f32| vector(x + px * size / 16.0, y + py * size / 16.0);
        let lines = [
            (point(2.5, 8.5), point(6.5, 12.5)),
            (point(6.5, 12.5), point(13.5, 4.0)),
        ];
        for (from, to) in lines {
            // SAFETY: the brush and the style live during the call.
            unsafe {
                self.context
                    .DrawLine(from, to, &brush, size / 8.0, &self.canvas.round_ends);
            }
        }
        Ok(())
    }

    /// The button with its left edge at `left`, in the middle of the line at `middle`.
    fn button(&mut self, button: Button, left: f32, middle: f32) -> Result<()> {
        let (width, height) = BUTTON;
        let area = Area::new(
            left,
            middle - height / 2.0,
            left + width,
            middle + height / 2.0,
        );
        // A target of at least 24 pixels.
        self.spots.button = area.grown(2.0);
        if !button.visible {
            return Ok(());
        }
        let shape = |area: Area, radius: f32| D2D1_ROUNDED_RECT {
            rect: area.d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        let back = match (button.pressed, button.hover) {
            (true, _) => self.palette.pressed,
            (_, true) => self.palette.hover,
            _ => 0,
        };
        let (back, line) = (self.brush(back)?, self.brush(self.palette.line)?);
        let ink = self.brush(self.palette.ink)?;
        // SAFETY: the shapes and brushes live during the calls.
        unsafe {
            let outline = shape(area.grown(-0.5), 4.0);
            self.context.FillRoundedRectangle(&outline, &back);
            self.context
                .DrawRoundedRectangle(&outline, &line, 1.0, None);
            if button.focus {
                let ring = shape(area.grown(2.0), 6.0);
                self.context.DrawRoundedRectangle(&ring, &ink, 2.0, None);
            }
        }
        let text = self.canvas.measure("Hide", SMALL)?;
        let left = area.left + (width - text) / 2.0;
        self.line(
            "Hide",
            SMALL,
            Area::new(left, area.top, left + text + 1.0, area.bottom),
            self.palette.ink,
        )
    }

    fn full(&mut self, style: &Style, face: &Face, button: Button) -> Result<()> {
        let (left, right) = (PAD, style.width - PAD);
        let edge = self.value(face, false, right, 11.0, 51.0)? - GAP;
        let title = Area::new(left, 11.0, edge, 31.0);
        self.line(&face.title, TITLE, title, self.palette.ink)?;

        let origin = self.canvas.measure(&face.origin, SMALL)?;
        let room = BUTTON.0 + GAP;
        // Without the button the text can use the space.
        let end = if button.visible { edge - room } else { edge };
        let button_left = (left + origin + 8.0).min(edge - BUTTON.0).max(left);
        let area = Area::new(left, 31.0, end.min(left + origin + 1.0), 51.0);
        self.line(&face.origin, SMALL, area, self.palette.quiet)?;
        self.button(button, button_left, 41.0)?;

        if face.state == TaskState::Failed {
            return self.message(face, Area::new(left, 59.0, right, 59.0 + 2.0 * LINE));
        }
        let status = self.canvas.measure(&face.status, SMALL)?;
        let foot = Area::new(left, 73.0, right, 73.0 + LINE);
        self.trailing(&face.status, SMALL, foot, self.palette.quiet)?;
        let step = Area {
            right: right - status - GAP,
            ..foot
        };
        self.line(&face.step, SMALL, step, self.palette.quiet)
    }

    fn message(&mut self, face: &Face, area: Area) -> Result<()> {
        if face.message.is_empty() {
            return Ok(());
        }
        let layout = self
            .canvas
            .paragraph(&face.message, area.right - area.left)?;
        left_aligned(&layout, &face.message)?;
        let lines = metrics(&layout)?.lineCount;
        // SAFETY: a plain COM call. More lines than fit end in an ellipsis.
        unsafe { layout.SetMaxHeight(2.0 * LINE) }?;
        let brush = self.brush(self.palette.ink)?;
        // SAFETY: both objects live during the call.
        unsafe {
            self.context.DrawTextLayout(
                vector(area.left, area.top),
                &layout,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }
        if lines > 2 {
            self.spots.cut.push((area, face.message.clone()));
        }
        Ok(())
    }

    fn compact(&mut self, style: &Style, face: &Face, button: Button) -> Result<()> {
        let (top, bottom) = (7.0, 27.0);
        let edge = self.value(face, true, style.width - COMPACT_PAD, top, bottom)? - 10.0;
        let button_left = edge - BUTTON.0;
        self.button(button, button_left, 17.0)?;
        let right = if button.visible {
            button_left - 10.0
        } else {
            edge
        };
        let left = COMPACT_PAD;
        let room = right - left;
        let title = self.canvas.measure(&face.title, TITLE)?;
        let failed = face.state == TaskState::Failed;
        let detail = if failed { &face.message } else { &face.status };
        let needed = self.canvas.measure(detail, SMALL)?;
        // The reason of a stale or failed card always shows, there the title gives way. A normal
        // status shows only when it fits.
        let title_width = if detail.is_empty() {
            room
        } else if failed {
            title.min(room * 0.6)
        } else if face.stale || title + 8.0 + needed <= room {
            room - needed - 8.0
        } else {
            room
        };
        let area = Area::new(left, top, left + title_width, bottom);
        self.line(&face.title, TITLE, area, self.palette.ink)?;
        let rest = Area::new(area.right + 8.0, top, right, bottom);
        if failed {
            return self.line(detail, SMALL, rest, self.palette.ink);
        }
        if rest.right - rest.left + 0.5 >= needed {
            self.trailing(detail, SMALL, rest, self.palette.quiet)?;
        }
        Ok(())
    }
}

/// Every text starts at the left, but one from right to left keeps its direction.
fn left_aligned(layout: &IDWriteTextLayout, text: &str) -> Result<()> {
    if is_right_to_left(text) {
        // SAFETY: plain COM calls.
        unsafe {
            layout.SetReadingDirection(DWRITE_READING_DIRECTION_RIGHT_TO_LEFT)?;
            layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;
        }
    }
    Ok(())
}
