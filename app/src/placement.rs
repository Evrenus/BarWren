//! Where the panel goes. Pure geometry in physical pixels of the virtual screen.

use serde::{Deserialize, Serialize};

use crate::card::Anchor;

pub const WIDTH: f64 = 340.0;
pub const COMPACT_WIDTH: f64 = 300.0;
const MARGIN: f64 = 12.0;
const BASE_DPI: f64 = 96.0;
/// More than any screen. Keeps the arithmetic far away from an overflow.
const MAX_HEIGHT: f64 = 100_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn width(&self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    pub fn height(&self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    fn contains(&self, x: i32, y: i32) -> bool {
        (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y)
    }

    fn overlap(&self, other: &Self) -> i64 {
        let width = self.right.min(other.right) - self.left.max(other.left);
        let height = self.bottom.min(other.bottom) - self.top.max(other.top);
        i64::from(width.max(0)) * i64::from(height.max(0))
    }

    /// Moves the rectangle by the shortest way into `area`. It must not be larger than `area`.
    fn moved_into(&self, area: &Self) -> Self {
        let left = self.left.min(area.right - self.width()).max(area.left);
        let top = self.top.min(area.bottom - self.height()).max(area.top);
        Self {
            left,
            top,
            right: left + self.width(),
            bottom: top + self.height(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Monitor {
    /// The screen without the taskbar.
    pub work: Rect,
    pub dpi: u32,
    pub primary: bool,
}

impl Monitor {
    fn pixels(&self, logical: f64) -> i32 {
        (logical * f64::from(self.dpi) / BASE_DPI).round() as i32
    }
}

/// The corner of the panel that stays in place when its size changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Corner {
    pub x: i32,
    pub y: i32,
    /// `x` is the right edge of the panel, not the left one.
    pub right: bool,
    /// `y` is the bottom edge of the panel, not the top one.
    pub bottom: bool,
}

impl Corner {
    fn is_inside(&self, area: &Rect) -> bool {
        // The right and the bottom edge are exclusive.
        let x = self.x.saturating_sub(self.right.into());
        let y = self.y.saturating_sub(self.bottom.into());
        area.contains(x, y)
    }

    fn rect(&self, width: i32, height: i32) -> Rect {
        let left = if self.right { self.x - width } else { self.x };
        let top = if self.bottom { self.y - height } else { self.y };
        Rect {
            left,
            top,
            right: left + width,
            bottom: top + height,
        }
    }
}

/// The size of the panel in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

impl Size {
    /// `None` for a height that is not a number.
    pub fn new(compact: bool, height: f64) -> Option<Self> {
        height.is_finite().then(|| Self {
            width: if compact { COMPACT_WIDTH } else { WIDTH },
            height: height.clamp(1.0, MAX_HEIGHT),
        })
    }
}

/// The saved corner, if it is on a screen.
fn on_screen(saved: Option<Corner>, monitors: &[Monitor]) -> Option<(Corner, &Monitor)> {
    let corner = saved?;
    let monitor = monitors.iter().find(|m| corner.is_inside(&m.work))?;
    Some((corner, monitor))
}

/// The edge that stays in place where [`place`] puts the panel.
pub fn anchor(saved: Option<Corner>, monitors: &[Monitor]) -> Anchor {
    match on_screen(saved, monitors) {
        Some((corner, _)) if !corner.bottom => Anchor::Top,
        _ => Anchor::Bottom,
    }
}

/// The screen on which [`place`] puts the panel.
pub fn monitor(saved: Option<Corner>, monitors: &[Monitor]) -> Option<&Monitor> {
    match on_screen(saved, monitors) {
        Some((_, monitor)) => Some(monitor),
        None => monitors
            .iter()
            .find(|m| m.primary)
            .or_else(|| monitors.first()),
    }
}

/// The rectangle of the panel: at the saved corner if that is on a screen, else at the bottom
/// right of the primary screen. `None` when there is no screen.
pub fn place(saved: Option<Corner>, size: Size, monitors: &[Monitor]) -> Option<Rect> {
    let (corner, monitor) = match on_screen(saved, monitors) {
        Some(found) => found,
        None => {
            let primary = self::monitor(None, monitors)?;
            let margin = primary.pixels(MARGIN);
            let corner = Corner {
                x: primary.work.right - margin,
                y: primary.work.bottom - margin,
                right: true,
                bottom: true,
            };
            (corner, primary)
        }
    };
    let width = monitor
        .pixels(size.width)
        .clamp(1, monitor.work.width().max(1));
    let height = monitor
        .pixels(size.height)
        .clamp(1, monitor.work.height().max(1));
    Some(corner.rect(width, height).moved_into(&monitor.work))
}

/// The corner to save after the user has dropped the panel at `rect`. The panel stays completely
/// on the screen that shows most of it, and grows away from the nearer edges.
pub fn dropped(rect: Rect, monitors: &[Monitor]) -> Option<Corner> {
    let center = |r: &Rect| {
        (
            i64::from(r.left) + i64::from(r.right),
            i64::from(r.top) + i64::from(r.bottom),
        )
    };
    let (x, y) = center(&rect);
    let work = monitors.iter().map(|m| m.work).max_by_key(|work| {
        let (work_x, work_y) = center(work);
        let distance = (x - work_x).pow(2) + (y - work_y).pow(2);
        (rect.overlap(work), -distance)
    })?;
    let size_fits = Rect {
        right: rect.left + rect.width().min(work.width()),
        bottom: rect.top + rect.height().min(work.height()),
        ..rect
    };
    let rect = size_fits.moved_into(&work);
    let ((x, y), (work_x, work_y)) = (center(&rect), center(&work));
    let (right, bottom) = (x >= work_x, y >= work_y);
    Some(Corner {
        x: if right { rect.right } else { rect.left },
        y: if bottom { rect.bottom } else { rect.top },
        right,
        bottom,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    const fn monitor(work: Rect, dpi: u32, primary: bool) -> Monitor {
        Monitor { work, dpi, primary }
    }

    const MAIN: Monitor = monitor(rect(0, 0, 1920, 1032), 96, true);
    /// 4K at 200 %, left of the main screen.
    const LEFT: Monitor = monitor(rect(-3840, -300, 0, 1764), 192, false);

    fn size(height: f64) -> Size {
        Size::new(false, height).unwrap()
    }

    #[test]
    fn the_anchor_follows_the_half_of_the_drop() {
        assert_eq!(anchor(None, &[MAIN]), Anchor::Bottom);
        let top = dropped(rect(100, 50, 440, 250), &[MAIN]);
        assert_eq!(anchor(top, &[MAIN]), Anchor::Top);
        let bottom = dropped(rect(100, 750, 440, 950), &[MAIN]);
        assert_eq!(anchor(bottom, &[MAIN]), Anchor::Bottom);
        // Without its screen the panel goes back to the bottom right corner.
        let gone = dropped(rect(-3000, -200, -2320, 0), &[MAIN, LEFT]);
        assert_eq!(anchor(gone, &[MAIN, LEFT]), Anchor::Top);
        assert_eq!(anchor(gone, &[MAIN]), Anchor::Bottom);
    }

    #[test]
    fn default_place_is_the_bottom_right_corner_at_every_scale() {
        for (dpi, width, height, margin) in [
            (96, 340, 100, 12),
            (120, 425, 125, 15),
            (144, 510, 150, 18),
            (168, 595, 175, 21),
            (192, 680, 200, 24),
        ] {
            let work = rect(0, 0, 2560, 1528);
            let placed = place(None, size(100.0), &[monitor(work, dpi, true)]).unwrap();
            assert_eq!((placed.width(), placed.height()), (width, height));
            assert_eq!(placed.right, 2560 - margin);
            assert_eq!(placed.bottom, 1528 - margin);
        }
    }

    #[test]
    fn default_place_is_on_the_primary_screen() {
        let placed = place(None, size(100.0), &[LEFT, MAIN]).unwrap();
        assert_eq!(placed, rect(1568, 920, 1908, 1020));
        assert_eq!(place(None, size(100.0), &[]), None);
    }

    #[test]
    fn compact_is_narrower_and_keeps_the_right_edge() {
        let compact = Size::new(true, 50.0).unwrap();
        let placed = place(None, compact, &[MAIN]).unwrap();
        assert_eq!(placed, rect(1608, 970, 1908, 1020));
    }

    #[test]
    fn grows_away_from_the_anchored_edge() {
        let low = dropped(rect(100, 700, 440, 800), &[MAIN]).unwrap();
        assert_eq!(
            low,
            Corner {
                x: 100,
                y: 800,
                right: false,
                bottom: true
            }
        );
        let placed = place(Some(low), size(300.0), &[MAIN]).unwrap();
        assert_eq!(placed, rect(100, 500, 440, 800));

        let high = dropped(rect(1500, 50, 1840, 150), &[MAIN]).unwrap();
        assert_eq!(
            high,
            Corner {
                x: 1840,
                y: 50,
                right: true,
                bottom: false
            }
        );
        let placed = place(Some(high), size(300.0), &[MAIN]).unwrap();
        assert_eq!(placed, rect(1500, 50, 1840, 350));
    }

    #[test]
    fn never_leaves_the_work_area() {
        let corner = dropped(rect(100, 700, 440, 800), &[MAIN]);
        let placed = place(corner, size(1_000.0), &[MAIN]).unwrap();
        assert_eq!(placed, rect(100, 0, 440, 1000));
        let placed = place(corner, size(1e9), &[MAIN]).unwrap();
        assert_eq!(placed, rect(100, 0, 440, 1032));
    }

    #[test]
    fn a_panel_dropped_over_an_edge_comes_back() {
        for (at, expected) in [
            (rect(1800, 1000, 2140, 1100), rect(1580, 932, 1920, 1032)),
            (rect(300, -80, 640, 20), rect(300, 0, 640, 100)),
            (rect(5000, 5000, 5340, 5100), rect(1580, 932, 1920, 1032)),
        ] {
            let corner = dropped(at, &[MAIN]);
            assert_eq!(place(corner, size(100.0), &[MAIN]), Some(expected));
        }
    }

    #[test]
    fn mixed_scales_use_the_scale_of_the_target_screen() {
        // Dropped with the size of the main screen, mostly on the left one.
        let corner = dropped(rect(-300, 1500, 40, 1600), &[MAIN, LEFT]).unwrap();
        assert_eq!((corner.x, corner.y), (0, 1600));
        assert!(corner.right && corner.bottom);
        // The shared edge belongs to the left screen, because the panel is on its left side.
        let placed = place(Some(corner), size(100.0), &[MAIN, LEFT]).unwrap();
        assert_eq!(placed, rect(-680, 1400, 0, 1600));

        let corner = dropped(rect(0, 500, 340, 600), &[LEFT, MAIN]).unwrap();
        let placed = place(Some(corner), size(100.0), &[LEFT, MAIN]).unwrap();
        assert_eq!(placed.left, 0);
        assert_eq!(placed.width(), 340);
    }

    #[test]
    fn a_lost_place_gives_the_default_until_it_is_back() {
        let corner = dropped(rect(-3000, 0, -2320, 200), &[MAIN, LEFT]);
        let default = place(None, size(100.0), &[MAIN]);
        assert_eq!(place(corner, size(100.0), &[MAIN]), default);
        let back = place(corner, size(100.0), &[MAIN, LEFT]).unwrap();
        assert_eq!((back.left, back.top), (-3000, 0));

        // The taskbar now covers the place.
        let corner = dropped(rect(100, 932, 440, 1032), &[MAIN]);
        let smaller = monitor(rect(0, 0, 1920, 900), 96, true);
        let default = place(None, size(100.0), &[smaller]);
        assert_eq!(place(corner, size(100.0), &[smaller]), default);
    }

    #[test]
    fn dropping_is_stable() {
        for (left, top) in [(0, 0), (37, 411), (1580, 932), (790, 466)] {
            let first = rect(left, top, left + 340, top + 100);
            let corner = dropped(first, &[MAIN]);
            assert_eq!(place(corner, size(100.0), &[MAIN]), Some(first));
        }
    }

    #[test]
    fn hostile_numbers_do_not_crash() {
        for height in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(Size::new(false, height), None);
        }
        assert_eq!(Size::new(false, -5.0).unwrap().height, 1.0);
        for value in [i32::MIN, i32::MAX] {
            for (right, bottom) in [(true, true), (false, false)] {
                let corner = Corner {
                    x: value,
                    y: value,
                    right,
                    bottom,
                };
                let default = place(None, size(100.0), &[MAIN]);
                assert_eq!(place(Some(corner), size(100.0), &[MAIN]), default);
            }
        }
    }
}
