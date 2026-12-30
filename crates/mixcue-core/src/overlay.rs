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
    pub position: Option<(i32, i32)>,
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: OverlayMode::WhilePlaying,
            size: 48,
            opacity: 85,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

    pub fn position(self, size: i32, area: Rect) -> (i32, i32) {
        let left = area.x + MARGIN;
        let right = area.x + area.w - size - MARGIN;
        let top = area.y + MARGIN;
        let bottom = area.y + area.h - size - MARGIN;
        match self {
            Corner::TopLeft => (left, top),
            Corner::TopRight => (right, top),
            Corner::BottomLeft => (left, bottom),
            Corner::BottomRight => (right, bottom),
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

    #[test]
    fn corners_stay_inside() {
        assert_eq!(Corner::TopLeft.position(48, B), (1936, 16));
        assert_eq!(Corner::BottomRight.position(48, A), (1856, 976));
        for c in Corner::ALL {
            let p = c.position(96, A);
            assert_eq!(clamp_position(p, 96, &[A]), p);
        }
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
