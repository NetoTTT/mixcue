use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

pub const MIN_SIZE: u32 = 24;
pub const MAX_SIZE: u32 = 96;
pub const MIN_OPACITY: u32 = 20;
pub const MAX_OPACITY: u32 = 100;
pub const DEBOUNCE: Duration = Duration::from_millis(150);
pub const MARGIN: i32 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OverlayMode {
    Always,
    #[default]
    WhilePlaying,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlaySettings {
    pub enabled: bool,
    pub mode: OverlayMode,
    pub size: u32,
    pub opacity: u32,
    pub screen: OverlayScreen,
    pub anchor: Anchor,
    #[serde(skip_serializing)]
    pub position: Option<(i32, i32)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OverlayScreen {
    #[default]
    Follow,
    Fixed(String),
}

/// Distance in logical pixels from `corner` of a monitor's work area, measured inward.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchor {
    pub corner: Corner,
    pub dx: i32,
    pub dy: i32,
}

impl Default for Anchor {
    fn default() -> Self {
        Corner::BottomRight.anchor()
    }
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: OverlayMode::WhilePlaying,
            size: 48,
            opacity: 85,
            screen: OverlayScreen::Follow,
            anchor: Anchor::default(),
            position: None,
        }
    }
}

impl OverlaySettings {
    pub fn size(&self) -> u32 {
        self.size.clamp(MIN_SIZE, MAX_SIZE)
    }

    pub fn opacity(&self) -> u32 {
        self.opacity.clamp(MIN_OPACITY, MAX_OPACITY)
    }

    pub fn side(&self, scale: f32) -> i32 {
        (self.size() as f32 * scale).round().max(1.0) as i32
    }

    /// Turns a position saved by older versions (absolute desktop coordinates) into an anchor.
    /// Returns true when something changed.
    pub fn migrate(&mut self, monitors: &[Monitor]) -> bool {
        let Some(pos) = self.position.take() else {
            return false;
        };
        if let Some(m) = monitor_at(pos, self.side(1.0), monitors).map(|i| &monitors[i]) {
            self.anchor = Anchor::from_position(pos, self.side(m.scale), m);
        }
        true
    }

    /// Index of the monitor to show on. `active` is the monitor of the foreground window.
    pub fn pick_monitor(&self, monitors: &[Monitor], active: Option<&str>) -> Option<usize> {
        let by_id = |id: &str| monitors.iter().position(|m| m.id == id);
        let fallback = || {
            active
                .and_then(by_id)
                .or_else(|| monitors.iter().position(|m| m.primary))
                .or((!monitors.is_empty()).then_some(0))
        };
        match &self.screen {
            OverlayScreen::Fixed(id) => by_id(id).or_else(fallback),
            OverlayScreen::Follow => fallback(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Monitor {
    pub id: String,
    pub area: Rect,
    pub scale: f32,
    pub primary: bool,
}

/// Monitor holding (or nearest to) the center of a `size` square at `pos`.
pub fn monitor_at(pos: (i32, i32), size: i32, monitors: &[Monitor]) -> Option<usize> {
    let (cx, cy) = (pos.0 + size / 2, pos.1 + size / 2);
    monitors
        .iter()
        .position(|m| m.area.contains(cx, cy))
        .or_else(|| (0..monitors.len()).min_by_key(|&i| monitors[i].area.distance2(cx, cy)))
}

impl Anchor {
    /// Top-left corner of a `size` square on `m`, kept fully inside its work area.
    pub fn position(self, size: i32, m: &Monitor) -> (i32, i32) {
        let a = m.area;
        let px = |v: i32| (v as f32 * m.scale).round() as i32;
        let (dx, dy) = (px(self.dx), px(self.dy));
        let (x, y) = match self.corner {
            Corner::TopLeft => (a.x + dx, a.y + dy),
            Corner::TopRight => (a.x + a.w - size - dx, a.y + dy),
            Corner::BottomLeft => (a.x + dx, a.y + a.h - size - dy),
            Corner::BottomRight => (a.x + a.w - size - dx, a.y + a.h - size - dy),
        };
        clamp_position((x, y), size, &[a])
    }

    /// Anchor to the corner of `m` nearest to the square at `pos`.
    pub fn from_position(pos: (i32, i32), size: i32, m: &Monitor) -> Anchor {
        let a = m.area;
        let (x, y) = clamp_position(pos, size, &[a]);
        let right = x + size / 2 >= a.x + a.w / 2;
        let bottom = y + size / 2 >= a.y + a.h / 2;
        let corner = match (right, bottom) {
            (false, false) => Corner::TopLeft,
            (true, false) => Corner::TopRight,
            (false, true) => Corner::BottomLeft,
            (true, true) => Corner::BottomRight,
        };
        let dx = if right { a.x + a.w - size - x } else { x - a.x };
        let dy = if bottom {
            a.y + a.h - size - y
        } else {
            y - a.y
        };
        let logical = |v: i32| (v.max(0) as f32 / m.scale.max(0.1)).round() as i32;
        Anchor {
            corner,
            dx: logical(dx),
            dy: logical(dy),
        }
    }
}

#[derive(Debug, Default)]
pub struct PlayingState {
    shown: bool,
    off_since: Option<Instant>,
}

impl PlayingState {
    pub fn playing(&self) -> bool {
        self.shown
    }

    /// Turns on at once and off only after `raw` stayed false for `DEBOUNCE`.
    /// Returns when to call again while a change is pending.
    pub fn update(&mut self, raw: bool, now: Instant) -> Option<Instant> {
        if raw {
            self.shown = true;
            self.off_since = None;
            return None;
        }
        if !self.shown {
            return None;
        }
        let since = *self.off_since.get_or_insert(now);
        if now.duration_since(since) >= DEBOUNCE {
            self.shown = false;
            self.off_since = None;
            None
        } else {
            Some(since + DEBOUNCE)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    fn distance2(&self, x: i32, y: i32) -> i64 {
        let dx = (self.x - x).max(x - (self.x + self.w)).max(0) as i64;
        let dy = (self.y - y).max(y - (self.y + self.h)).max(0) as i64;
        dx * dx + dy * dy
    }
}

/// Moves a `size` square at `pos` fully inside the monitor area holding (or nearest to) its center.
pub fn clamp_position(pos: (i32, i32), size: i32, areas: &[Rect]) -> (i32, i32) {
    let (cx, cy) = (pos.0 + size / 2, pos.1 + size / 2);
    let Some(a) = areas
        .iter()
        .find(|a| a.contains(cx, cy))
        .or_else(|| areas.iter().min_by_key(|a| a.distance2(cx, cy)))
    else {
        return pos;
    };
    let fit = |p: i32, start: i32, len: i32| p.min(start + len - size).max(start);
    (fit(pos.0, a.x, a.w), fit(pos.1, a.y, a.h))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub const ALL: [Corner; 4] = [
        Corner::TopLeft,
        Corner::TopRight,
        Corner::BottomLeft,
        Corner::BottomRight,
    ];

    pub fn anchor(self) -> Anchor {
        Anchor {
            corner: self,
            dx: MARGIN,
            dy: MARGIN,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Rect = Rect {
        x: 0,
        y: 0,
        w: 1920,
        h: 1040,
    };
    const B: Rect = Rect {
        x: 1920,
        y: 0,
        w: 1280,
        h: 1024,
    };

    #[test]
    fn turns_on_at_once_and_off_after_debounce() {
        let t = Instant::now();
        let mut s = PlayingState::default();
        assert_eq!(s.update(false, t), None);
        assert!(!s.playing());
        assert_eq!(s.update(true, t), None);
        assert!(s.playing());
        let ms = |n| t + Duration::from_millis(n);
        assert_eq!(s.update(false, ms(10)), Some(ms(160)));
        assert_eq!(s.update(false, ms(100)), Some(ms(160)));
        assert!(s.playing());
        assert_eq!(s.update(false, ms(160)), None);
        assert!(!s.playing());
    }

    #[test]
    fn short_gap_does_not_flicker() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut s = PlayingState::default();
        s.update(true, t);
        s.update(false, ms(50));
        s.update(true, ms(120));
        assert!(s.playing());
        assert_eq!(s.update(false, ms(200)), Some(ms(350)));
        assert!(s.playing());
    }

    #[test]
    fn clamps_into_the_right_monitor() {
        let areas = [A, B];
        assert_eq!(clamp_position((100, 100), 48, &areas), (100, 100));
        assert_eq!(clamp_position((1900, 500), 48, &areas), (1920, 500));
        assert_eq!(clamp_position((3190, 1100), 48, &areas), (3152, 976));
        assert_eq!(clamp_position((-500, -500), 48, &areas), (0, 0));
        assert_eq!(clamp_position((5000, 200), 48, &areas), (3152, 200));
        assert_eq!(clamp_position((7, 9), 48, &[]), (7, 9));
    }

    fn mon(id: &str, area: Rect, scale: f32, primary: bool) -> Monitor {
        Monitor {
            id: id.into(),
            area,
            scale,
            primary,
        }
    }

    #[test]
    fn corners_stay_inside() {
        let a = mon("a", A, 1.0, true);
        let b = mon("b", B, 1.0, false);
        assert_eq!(Corner::TopLeft.anchor().position(48, &b), (1936, 16));
        assert_eq!(Corner::BottomRight.anchor().position(48, &a), (1856, 976));
        for c in Corner::ALL {
            let p = c.anchor().position(96, &a);
            assert_eq!(clamp_position(p, 96, &[A]), p);
        }
    }

    #[test]
    fn anchor_scales_with_monitor_dpi() {
        let hi = mon("hi", B, 1.5, false);
        let anchor = Anchor {
            corner: Corner::BottomRight,
            dx: 20,
            dy: 10,
        };
        assert_eq!(
            anchor.position(72, &hi),
            (1920 + 1280 - 72 - 30, 1024 - 72 - 15)
        );
        assert_eq!(
            Anchor::from_position(anchor.position(72, &hi), 72, &hi),
            anchor
        );
    }

    #[test]
    fn anchor_round_trips_through_every_corner() {
        let a = mon("a", A, 1.0, true);
        for corner in Corner::ALL {
            let anchor = Anchor {
                corner,
                dx: 100,
                dy: 40,
            };
            assert_eq!(
                Anchor::from_position(anchor.position(48, &a), 48, &a),
                anchor
            );
        }
    }

    #[test]
    fn anchor_follows_the_monitor() {
        let a = mon("a", A, 1.0, true);
        let b = mon("b", B, 1.0, false);
        let anchor = Corner::TopRight.anchor();
        assert_eq!(anchor.position(48, &a), (1856, 16));
        assert_eq!(anchor.position(48, &b), (3136, 16));
    }

    #[test]
    fn huge_offsets_are_clamped() {
        let a = mon("a", A, 1.0, true);
        let anchor = Anchor {
            corner: Corner::TopLeft,
            dx: 99999,
            dy: -50,
        };
        assert_eq!(anchor.position(48, &a), (1872, 0));
        let off = Anchor::from_position((-300, 5000), 48, &a);
        assert_eq!(
            off,
            Anchor {
                corner: Corner::BottomLeft,
                dx: 0,
                dy: 0
            }
        );
    }

    #[test]
    fn picks_fixed_then_active_then_primary() {
        let mons = [mon("a", A, 1.0, false), mon("b", B, 1.0, true)];
        let mut s = OverlaySettings::default();
        assert_eq!(s.pick_monitor(&mons, Some("a")), Some(0));
        assert_eq!(s.pick_monitor(&mons, None), Some(1));
        assert_eq!(s.pick_monitor(&mons, Some("gone")), Some(1));
        s.screen = OverlayScreen::Fixed("b".into());
        assert_eq!(s.pick_monitor(&mons, Some("a")), Some(1));
        s.screen = OverlayScreen::Fixed("unplugged".into());
        assert_eq!(s.pick_monitor(&mons, Some("a")), Some(0));
        assert_eq!(s.pick_monitor(&[], Some("a")), None);
    }

    #[test]
    fn migrates_absolute_position() {
        let mons = [mon("a", A, 1.0, true), mon("b", B, 1.0, false)];
        let mut s = OverlaySettings {
            position: Some((3000, 900)),
            ..Default::default()
        };
        assert!(s.migrate(&mons));
        assert_eq!(s.position, None);
        assert_eq!(
            s.anchor,
            Anchor {
                corner: Corner::BottomRight,
                dx: 1920 + 1280 - 48 - 3000,
                dy: 1024 - 48 - 900
            }
        );
        assert_eq!(s.screen, OverlayScreen::Follow);
        assert!(!s.migrate(&mons));
        let text = serde_json::to_string(&s).unwrap();
        assert!(!text.contains("position"));
        let old: OverlaySettings =
            serde_json::from_str(r#"{"position":[10,20],"size":48}"#).unwrap();
        assert_eq!(old.position, Some((10, 20)));
        assert_eq!(old.anchor, Anchor::default());
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        let s = OverlaySettings {
            size: 500,
            opacity: 1,
            ..Default::default()
        };
        assert_eq!((s.size(), s.opacity()), (96, 20));
    }
}
