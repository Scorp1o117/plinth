//! The window's first size, its minimum, and the size it comes back at, all in logical pixels, from the monitor's work
//! area (issue #27).
//!
//! `tauri.conf.json` used to carry `1280x800` with a `1024x700` minimum. Both are logical (CSS) pixels, so Windows display
//! scaling multiplies them: on a 1920x1080 screen at 150% (a 1280x720 desktop in logical pixels) the window is taller than
//! the desktop, and at 200% (960x540) it is wider and taller, minimum included, so it cannot be dragged down to fit either.
//! The bottom of the window and of any dialog's footer then sit off the physical screen.
//!
//! So the first size comes from the work area, a share of it with a sane lower and upper bound, and the minimum is small
//! enough for a 1366x768 laptop at 150% (a 910x512 work area at best, 910x464 with the taskbar). The remembered size is the
//! one the person left, but never larger than the work area in front of it: a new scaling or a smaller screen shrinks it.
//!
//! Nothing here touches a monitor, so the rules are unit-tested (see the tests at the bottom); `real/window.rs` reads the
//! work area from the monitor and applies the result.

use serde_json::{json, Value};

/// A width and a height in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub width: f64,
    pub height: f64,
}

impl Area {
    pub const fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }

    /// A size worth restoring: a number, not a zero or a NaN from a half-written file.
    pub fn is_usable(self) -> bool {
        self.width.is_finite() && self.height.is_finite() && self.width > 0.0 && self.height > 0.0
    }

    /// Whether this window (outer size, so the title bar and frame included) fits this work area.
    pub fn fits_in(self, work: Area) -> bool {
        self.width <= work.width + 0.5 && self.height <= work.height + 0.5
    }
}

/// The smallest window the layout still works in. The side rail is 96 px, so the content column keeps over 620 px; the
/// dialog bounds from #25 (`max-height: 100vh` with a sticky footer) make a shorter window scroll rather than lose its
/// buttons. It fits a 1366x768 laptop at 150%, whose work area is 910x464 logical pixels with the taskbar showing.
pub const MIN: Area = Area::new(720.0, 400.0);

/// The first window takes this share of the work area: a comfortable frame, with the desktop still visible around it.
pub const FIRST_SHARE: f64 = 0.9;

/// The largest first window. The screens were designed at 1280x800 and the content column stops growing at its own max
/// width, so on a large monitor the window does not have to be the whole desktop.
pub const MAX: Area = Area::new(1600.0, 1000.0);

/// What the window's own title bar and resize border take, in logical pixels. The work area is the room the whole window
/// gets, but `set_size` sets the *inner* size, so the usable inner size is the work area minus this. The caption is about
/// 32 logical pixels and the borders a few each side, at every scaling.
pub const CHROME: Area = Area::new(16.0, 40.0);

/// The geometry of the window for one work area: what it opens at, and how small it may be dragged.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    /// The largest inner size that leaves the whole window inside the work area.
    pub fit: Area,
    /// The smallest inner size: `MIN`, or the whole fit on a work area smaller than that.
    pub min: Area,
    /// The inner size the window opens at when nothing was remembered: 90% of the fit, inside `min`..=`MAX`.
    pub first: Area,
}

/// The window geometry for a work area in logical pixels.
///
/// The order matters: the fit comes from the work area, the minimum is clamped to the fit (so it can always be reached),
/// and the first size is clamped between the minimum and `MAX`, itself clamped to the fit. So the first window and the
/// minimum both fit the work area at every scaling and every screen size.
pub fn geometry(work: Area) -> Geometry {
    let fit = Area::new((work.width - CHROME.width).max(1.0), (work.height - CHROME.height).max(1.0));
    let min = Area::new(MIN.width.min(fit.width), MIN.height.min(fit.height));
    let max = Area::new(MAX.width.min(fit.width), MAX.height.min(fit.height));
    let share = Area::new(fit.width * FIRST_SHARE, fit.height * FIRST_SHARE);
    let first = Area::new(share.width.clamp(min.width, max.width), share.height.clamp(min.height, max.height));
    Geometry { fit, min, first }
}

/// The inner size to open a remembered window at. What the person left, moved inside this work area and this minimum: a
/// size from a bigger monitor, a lower scaling or a second screen that is gone comes back as the largest that fits, never
/// as the old size (issue #27, the restart rule). Nothing remembered is a first start: `first`.
pub fn restored(remembered: Option<Area>, g: &Geometry) -> Area {
    match remembered.filter(|a| a.is_usable()) {
        Some(a) => Area::new(a.width.clamp(g.min.width, g.fit.width), a.height.clamp(g.min.height, g.fit.height)),
        None => g.first,
    }
}

/// What `desktop-window.json` remembers: the inner size the person left, and whether the window was maximized (a maximized
/// window reports the work area as its size, so its size is not the one to remember).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Remembered {
    pub size: Option<Area>,
    pub maximized: bool,
}

/// Reads the remembered size. A missing or broken file is a first start, never a failed start: the window still opens.
pub fn parse_state(text: &str) -> Remembered {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(text) else {
        return Remembered::default();
    };
    let number = |k: &str| map.get(k).and_then(Value::as_f64);
    let size = match (number("width"), number("height")) {
        (Some(width), Some(height)) if Area::new(width, height).is_usable() => Some(Area::new(width, height)),
        _ => None,
    };
    Remembered { size, maximized: map.get("maximized").and_then(Value::as_bool).unwrap_or(false) }
}

/// The file's text. Written pretty, like `desktop-ui.json`, so a person can read and fix it.
pub fn state_json(r: Remembered) -> String {
    let mut v = json!({ "maximized": r.maximized });
    if let Some(a) = r.size.filter(|a| a.is_usable()) {
        v["width"] = json!(a.width);
        v["height"] = json!(a.height);
    }
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The logical work area of a screen at a scaling: the panel, minus the taskbar, in logical pixels.
    fn work(width: u32, height: u32, taskbar: u32, scale: f64) -> Area {
        Area::new(width as f64 / scale, (height - taskbar) as f64 / scale)
    }

    /// The whole window: the inner size we set, plus the title bar and frame.
    fn outer(size: Area) -> Area {
        Area::new(size.width + CHROME.width, size.height + CHROME.height)
    }

    /// Sizes computed from a share of the work area end in a long float; compare them as pixels, not as bits.
    #[track_caller]
    fn assert_area(actual: Area, expected: Area) {
        assert!((actual.width - expected.width).abs() < 0.01 && (actual.height - expected.height).abs() < 0.01, "{actual:?} != {expected:?}");
    }

    fn check_fits(name: &str, work: Area) {
        let g = geometry(work);
        assert!(g.min.width <= g.fit.width && g.min.height <= g.fit.height, "{name}: the minimum {g:?} does not fit");
        assert!(g.first.width >= g.min.width && g.first.height >= g.min.height, "{name}: the first size {g:?} is under the minimum");
        assert!(g.first.width <= g.fit.width && g.first.height <= g.fit.height, "{name}: the first size {g:?} is over the fit");
        // a work area no bigger than the title bar is not a screen; there the fit floors at one pixel and is all we can say
        if work.width > CHROME.width && work.height > CHROME.height {
            assert!(outer(g.first).fits_in(work), "{name}: the whole first window {:?} does not fit {work:?}", outer(g.first));
            assert!(outer(g.min).fits_in(work), "{name}: the whole minimum {:?} does not fit {work:?}", outer(g.min));
        }
    }

    #[test]
    fn a_1080p_screen_at_150_percent() {
        // 1920x1080 at 150% with a 72 px taskbar: a 1280x672 logical desktop. The old 1280x800 window was taller than it.
        let work = work(1920, 1080, 72, 1.5);
        let g = geometry(work);
        assert_area(g.first, Area::new(1137.6, 568.8));
        assert_eq!(g.min, MIN);
        check_fits("1080p@150", work);
    }

    #[test]
    fn a_1080p_screen_at_200_percent() {
        // 1920x1080 at 200%: a 960x504 logical desktop. The old window (1280x800) and its 1024x700 minimum both overflowed.
        let work = work(1920, 1080, 72, 2.0);
        let g = geometry(work);
        assert_area(g.first, Area::new(849.6, 417.6));
        assert_eq!(g.min, MIN);
        check_fits("1080p@200", work);
    }

    #[test]
    fn a_1366x768_laptop_at_150_percent() {
        // The screen the issue names: 910x464 logical with the taskbar, 910x512 without it. The minimum has to fit both.
        let with_taskbar = work(1366, 768, 72, 1.5);
        let g = geometry(with_taskbar);
        assert_eq!(g.min, Area::new(720.0, 400.0));
        assert!(outer(g.min).fits_in(with_taskbar), "the minimum {:?} does not fit {with_taskbar:?}", outer(g.min));
        assert!(g.first.width >= 800.0, "the first window {:?} is narrower than the 90% share wants", g.first);
        check_fits("1366x768@150 with the taskbar", with_taskbar);
        // without the taskbar the 90% share is taller than the minimum, so the height follows the share
        let without = Area::new(910.0, 512.0);
        let g = geometry(without);
        assert_area(g.first, Area::new(804.6, 424.8));
        assert_eq!(g.min, MIN);
        check_fits("1366x768@150 without the taskbar", without);
    }

    #[test]
    fn a_4k_screen_at_100_percent_is_capped() {
        let work = work(3840, 2160, 72, 1.0);
        let g = geometry(work);
        // 90% would be 3441x1836; the window stops at MAX so the app is not a whole wall of screen
        assert_eq!(g.first, Area::new(MAX.width, MAX.height));
        assert_eq!(g.min, MIN);
        check_fits("4K@100", work);
    }

    #[test]
    fn a_work_area_smaller_than_the_minimum_still_fits() {
        // A small window on a small screen (or a remote session): the minimum comes down to what is there, so it can
        // still be dragged to see the bottom of a dialog.
        let work = Area::new(800.0, 560.0);
        let g = geometry(work);
        assert_eq!(g.fit, Area::new(784.0, 520.0));
        assert_eq!(g.min, Area::new(720.0, 400.0));
        assert_eq!(g.first, Area::new(720.0, 468.0));
        check_fits("800x560", work);
        // and where even 720x400 is too much, the minimum is the whole fit
        let tiny = Area::new(640.0, 440.0);
        let g = geometry(tiny);
        assert_eq!(g.fit, Area::new(624.0, 400.0));
        assert_eq!(g.min, g.fit);
        assert_eq!(g.first, g.fit);
        check_fits("640x440", tiny);
    }

    #[test]
    fn the_first_size_is_the_share_inside_the_bounds() {
        let g = geometry(Area::new(1280.0, 672.0));
        assert_area(g.first, Area::new(1137.6, 568.8));
        // a width between MIN and MAX comes from the share, not from either bound
        let wide = geometry(Area::new(1920.0, 1040.0));
        assert_area(wide.first, Area::new(MAX.width, 900.0));
        check_fits("1920x1040", Area::new(1920.0, 1040.0));
    }

    #[test]
    fn a_remembered_size_that_fits_is_kept() {
        let g = geometry(Area::new(1280.0, 672.0));
        assert_eq!(restored(Some(Area::new(1000.0, 600.0)), &g), Area::new(1000.0, 600.0));
        // smaller than the minimum is raised to it, larger than MAX (but still fitting) is kept
        assert_eq!(restored(Some(Area::new(500.0, 300.0)), &g), g.min);
        assert_eq!(restored(Some(Area::new(1264.0, 632.0)), &g), g.fit);
    }

    #[test]
    fn a_remembered_size_from_a_bigger_screen_is_shrunk_to_this_work_area() {
        // left at 1920x1040 on a 4K screen, restarted on the 1080p screen at 200%: 960x504 logical, 944x464 of it usable
        let g = geometry(Area::new(960.0, 504.0));
        let size = restored(Some(Area::new(1920.0, 1040.0)), &g);
        assert_eq!(size, g.fit);
        assert!(outer(size).fits_in(Area::new(960.0, 504.0)));
        // the height alone being too large is enough to shrink both, because it comes back as one size
        let g = geometry(Area::new(1280.0, 400.0));
        assert_eq!(restored(Some(Area::new(1000.0, 900.0)), &g), Area::new(1000.0, 360.0));
    }

    #[test]
    fn an_unreadable_size_is_a_first_start() {
        let g = geometry(Area::new(1280.0, 672.0));
        assert_eq!(restored(None, &g), g.first);
        assert_eq!(restored(Some(Area::new(f64::NAN, 600.0)), &g), g.first);
        assert_eq!(restored(Some(Area::new(0.0, 0.0)), &g), g.first);
        assert_eq!(restored(Some(Area::new(-100.0, 600.0)), &g), g.first);
    }

    #[test]
    fn the_remembered_file_is_read_leniently() {
        assert_eq!(parse_state(""), Remembered::default());
        assert_eq!(parse_state("{\"width\": 1000"), Remembered::default());
        assert_eq!(
            parse_state("{\"width\": 1000, \"height\": 620, \"maximized\": true}"),
            Remembered { size: Some(Area::new(1000.0, 620.0)), maximized: true }
        );
        // a maximized window with no usable size remembers the flag only
        assert_eq!(parse_state("{\"maximized\": true}"), Remembered { size: None, maximized: true });
        assert_eq!(parse_state("{\"width\": 0, \"height\": 620}"), Remembered::default());
        assert_eq!(parse_state("[1, 2, 3]"), Remembered::default());
        assert_eq!(parse_state("{\"width\": \"1000\", \"height\": 620}"), Remembered::default());
    }

    #[test]
    fn the_remembered_file_round_trips() {
        let r = Remembered { size: Some(Area::new(1000.0, 620.5)), maximized: false };
        assert_eq!(parse_state(&state_json(r)), r);
        let m = Remembered { size: None, maximized: true };
        assert_eq!(parse_state(&state_json(m)), m);
    }

    #[test]
    fn every_work_area_from_a_phone_to_an_8k_wall_fits_at_every_scaling() {
        // real scaling factors (Windows allows 100..500% in steps, 125/150/175 for laptops) and odd screens, including a
        // work area of a few logical pixels: the bounds hold everywhere, which is the one promise the issue asks for.
        let panels = [(1366, 768), (1920, 1080), (2560, 1440), (3200, 1800), (3840, 2160), (7680, 4320), (800, 600)];
        for (w, h) in panels {
            for (taskbar, scale) in [(0, 1.0), (40, 1.0), (72, 1.25), (72, 1.5), (72, 1.75), (72, 2.0), (96, 2.5), (120, 3.0), (144, 4.0)] {
                let work = work(w, h, taskbar, scale);
                check_fits(&format!("{w}x{h}@{scale} with {taskbar}"), work);
            }
        }
        for side in [40.0, 100.0, 200.0] {
            check_fits(&format!("{side} logical"), Area::new(side, side));
        }
    }
}
