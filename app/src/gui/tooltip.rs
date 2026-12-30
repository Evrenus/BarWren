//! Shows the full text of something that is cut off.

use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::UI::Controls::{
    TOOLTIPS_CLASSW, TTF_SUBCLASS, TTM_ADDTOOLW, TTM_DELTOOLW, TTM_SETMAXTIPWIDTH, TTS_ALWAYSTIP,
    TTS_NOPREFIX, TTTOOLINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, SendMessageW, WINDOW_STYLE, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PWSTR, Result};

pub struct Tooltip {
    owner: HWND,
    window: HWND,
    shown: Option<(RECT, String)>,
}

impl Tooltip {
    pub fn new(owner: HWND) -> Result<Self> {
        // SAFETY: a system class, and an owner of this thread.
        let window = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST,
                TOOLTIPS_CLASSW,
                None,
                WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX),
                0,
                0,
                0,
                0,
                Some(owner),
                None,
                None,
                None,
            )
        }?;
        Ok(Self {
            owner,
            window,
            shown: None,
        })
    }

    fn send(&self, message: u32, area: RECT, text: &mut [u16]) {
        let info = TTTOOLINFOW {
            cbSize: size_of::<TTTOOLINFOW>() as u32,
            uFlags: TTF_SUBCLASS,
            hwnd: self.owner,
            uId: 1,
            rect: area,
            lpszText: PWSTR(text.as_mut_ptr()),
            ..Default::default()
        };
        // SAFETY: `info` and its null-terminated text live during the call, and the window copies
        // both.
        unsafe {
            SendMessageW(
                self.window,
                message,
                Some(WPARAM(0)),
                Some(LPARAM(&raw const info as isize)),
            )
        };
    }

    /// Offers `text` while the mouse stays in `area`, in physical pixels of the owner.
    pub fn set(&mut self, tip: Option<(RECT, String)>, max_width: i32) {
        if self.shown == tip {
            return;
        }
        if self.shown.is_some() {
            self.send(TTM_DELTOOLW, RECT::default(), &mut [0]);
        }
        if let Some((area, text)) = &tip {
            // SAFETY: the message has no pointers.
            unsafe {
                SendMessageW(
                    self.window,
                    TTM_SETMAXTIPWIDTH,
                    Some(WPARAM(0)),
                    Some(LPARAM(max_width as isize)),
                )
            };
            let mut wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
            self.send(TTM_ADDTOOLW, *area, &mut wide);
        }
        self.shown = tip;
    }
}
