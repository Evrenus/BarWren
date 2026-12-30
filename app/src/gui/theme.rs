//! Colours and the display options of Windows.

use barwren_app::face::Face;
use barwren_protocol::TaskState;
use windows::UI::ViewManagement::UISettings;
use windows::Win32::Foundation::TRUE;
use windows::Win32::Graphics::Gdi::{
    COLOR_HIGHLIGHT, COLOR_WINDOW, COLOR_WINDOWTEXT, GetSysColor, SYS_COLOR_INDEX,
};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_ACTION,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::BOOL;

use super::registry;

/// `0xAARRGGBB`
pub type Argb = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Light,
    Dark,
    /// The colours that the user has chosen for the best contrast, as `window, text, mark`.
    Contrast([Argb; 3]),
}

/// The colours of one card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub surface: Argb,
    pub line: Argb,
    pub ink: Argb,
    pub quiet: Argb,
    pub track: Argb,
    pub accent: Argb,
    pub hover: Argb,
    pub pressed: Argb,
}

/// Lets a developer see every look without a change of the Windows settings, in debug builds only:
/// `BARWREN_TEST_LOOK=light`, `dark`, `contrast`, `still`, `compact` or a text size like `2.0`,
/// also several with commas.
pub fn test_look<T>(read: impl Fn(&str) -> Option<T>) -> Option<T> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let look = std::env::var("BARWREN_TEST_LOOK").ok()?;
    look.split(',').find_map(read)
}

impl Theme {
    pub fn now() -> Self {
        let test = test_look(|look| match look {
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            "contrast" => Some(Self::Contrast([0xff000000, 0xffffffff, 0xff1aebff])),
            _ => None,
        });
        if let Some(theme) = test {
            return theme;
        }
        if high_contrast() {
            let colors = [COLOR_WINDOW, COLOR_WINDOWTEXT, COLOR_HIGHLIGHT];
            return Self::Contrast(colors.map(system_color));
        }
        let key = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
        match registry::read_number(key, "AppsUseLightTheme") {
            Some(0) => Self::Dark,
            _ => Self::Light,
        }
    }

    pub fn palette(self, face: &Face) -> Palette {
        let light = match self {
            Self::Light => true,
            Self::Dark => false,
            Self::Contrast([window, text, mark]) => {
                return Palette {
                    surface: window,
                    line: text,
                    ink: text,
                    quiet: text,
                    // The text colour, but weaker than the bar.
                    track: text & 0x00ff_ffff | 0x5000_0000,
                    accent: mark,
                    hover: 0,
                    pressed: 0,
                };
            }
        };
        let pick = |on_light, on_dark| if light { on_light } else { on_dark };
        let normal = Palette {
            surface: pick(0xfffcfcfc, 0xff2b2d2e),
            line: pick(0x24000000, 0x26ffffff),
            ink: pick(0xff1a1c1d, 0xfff4f5f5),
            quiet: pick(0xff5a5f62, 0xffb5babc),
            track: pick(0xffdce3e4, 0xff484d4f),
            accent: pick(0xff0a7285, 0xff58c1d4),
            hover: pick(0x0d000000, 0x14ffffff),
            pressed: pick(0x17000000, 0x0affffff),
        };
        match face.state {
            TaskState::Running if face.stale => Palette {
                surface: pick(0xfff1f3f3, 0xff232526),
                ink: pick(0xff5c6265, 0xffa6acae),
                quiet: pick(0xff5c6265, 0xffa6acae),
                accent: pick(0xff7c8689, 0xff7f888b),
                ..normal
            },
            TaskState::Running => normal,
            TaskState::Succeeded => Palette {
                accent: pick(0xff1f7a40, 0xff72cc8d),
                ..normal
            },
            TaskState::Failed => Palette {
                surface: pick(0xfffde9e7, 0xff472826),
                line: pick(0x66c4322b, 0x59ff9d96),
                quiet: pick(0xff6d3d3a, 0xffe6c2bf),
                accent: pick(0xffa8201a, 0xffffb1ab),
                ..normal
            },
        }
    }
}

fn system_color(index: SYS_COLOR_INDEX) -> Argb {
    // SAFETY: a plain query. The result is `0x00BBGGRR`.
    let [r, g, b, _] = unsafe { GetSysColor(index) }.to_le_bytes();
    u32::from_be_bytes([0xff, r, g, b])
}

/// `T` must be the type that Windows documents for `action`.
fn parameter<T>(action: SYSTEM_PARAMETERS_INFO_ACTION, mut value: T) -> Option<T> {
    // SAFETY: the pointer and the size belong to `value`, which lives during the call.
    let done = unsafe {
        SystemParametersInfoW(
            action,
            size_of::<T>() as u32,
            Some((&raw mut value).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    done.is_ok().then_some(value)
}

fn high_contrast() -> bool {
    let value = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    parameter(SPI_GETHIGHCONTRAST, value).is_some_and(|v| v.dwFlags.contains(HCF_HIGHCONTRASTON))
}

/// The user has switched off "Animation effects".
pub fn reduced_motion() -> bool {
    if test_look(|look| (look == "still").then_some(())).is_some() {
        return true;
    }
    parameter(SPI_GETCLIENTAREAANIMATION, TRUE) == Some(BOOL(0))
}

/// The text size of the accessibility settings, from 1 to 2.25.
pub fn text_scale() -> f32 {
    if let Some(scale) = test_look(|look| look.parse().ok()) {
        return scale;
    }
    let factor = UISettings::new().and_then(|settings| settings.TextScaleFactor());
    factor.map_or(1.0, |factor| factor.clamp(1.0, 2.25) as f32)
}
