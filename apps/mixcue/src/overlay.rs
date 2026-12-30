use mixcue_core::overlay::{
    clamp_position, Corner, OverlayMode, OverlaySettings, PlayingState, Rect, DEBOUNCE,
};
use mixcue_platform::Overlay;
use resvg::tiny_skia::{Paint, PathBuilder, Pixmap, Stroke, Transform};
use std::cell::RefCell;
use std::time::{Duration, Instant};

const LOGO: &str = include_str!("../ui/assets/logo-tile-ink.svg");
const LIME: &str = "#C7F36B";
const GREY: &str = "#7D8279";
const FADE_STEPS: u8 = 4;
const FADE_TICK: Duration = Duration::from_millis(30);

#[derive(PartialEq, Clone, Copy)]
struct Look {
    size: u32,
    lit: bool,
    border: bool,
}

struct Ctl {
    window: Option<Overlay>,
    settings: OverlaySettings,
    scale: f32,
    state: PlayingState,
    adjusting: bool,
    source: fn() -> bool,
    image: Option<(Look, Vec<u8>)>,
    shown: Option<(Look, (i32, i32), u8)>,
    alpha: u8,
    target: u8,
    step: u8,
}

thread_local! {
    static CTL: RefCell<Option<Ctl>> = const { RefCell::new(None) };
    static CHECK: slint::Timer = slint::Timer::default();
    static FADE: slint::Timer = slint::Timer::default();
}

pub fn available() -> bool {
    mixcue_platform::overlay_available()
}

pub fn init(settings: OverlaySettings, scale: f32, source: fn() -> bool) {
    CTL.with(|c| {
        *c.borrow_mut() = Some(Ctl {
            window: None,
            settings,
            scale,
            state: PlayingState::default(),
            adjusting: false,
            source,
            image: None,
            shown: None,
            alpha: 0,
            target: 0,
            step: 0,
        })
    });
    refresh(false);
}

pub fn set_settings(settings: OverlaySettings) {
    with(|c| c.settings = settings);
    refresh(false);
}

pub fn set_adjusting(on: bool) -> Option<(i32, i32)> {
    let pos = with(|c| {
        let pos = c.window.as_ref().and_then(Overlay::position);
        if let Some(w) = c.window.as_mut() {
            w.set_interactive(on);
        }
        let saved = pos.filter(|_| !on && c.adjusting && c.shown.is_some());
        if saved.is_some() {
            c.settings.position = saved;
        }
        c.adjusting = on;
        saved
    })
    .flatten();
    refresh(false);
    pos
}

pub fn corner_position(corner: i32) -> Option<(i32, i32)> {
    let corner = *Corner::ALL.get(usize::try_from(corner).ok()?)?;
    with(|c| {
        let size = c.side() as i32;
        let areas = c.areas();
        let current = c.position(&areas);
        let center = (current.0 + size / 2, current.1 + size / 2);
        let area = areas
            .iter()
            .find(|a| {
                center.0 >= a.x && center.0 < a.x + a.w && center.1 >= a.y && center.1 < a.y + a.h
            })
            .or(areas.first())
            .copied()?;
        Some(corner.position(size, area))
    })
    .flatten()
}

/// Re-reads whether anything plays; `force_playing` covers a sound the engine has not reported yet.
pub fn poke(force_playing: bool) {
    let deadline = with(|c| {
        let raw = force_playing || (c.source)();
        let deadline = c.state.update(raw, Instant::now());
        deadline.or_else(|| (raw && c.state.playing()).then(|| Instant::now() + DEBOUNCE))
    })
    .flatten();
    if let Some(at) = deadline {
        CHECK.with(|t| {
            t.start(
                slint::TimerMode::SingleShot,
                at.saturating_duration_since(Instant::now()),
                || poke(false),
            )
        });
    }
    refresh(true);
}

fn with<R>(f: impl FnOnce(&mut Ctl) -> R) -> Option<R> {
    CTL.with(|c| c.borrow_mut().as_mut().map(f))
}

impl Ctl {
    fn side(&self) -> u32 {
        (self.settings.size() as f32 * self.scale).round().max(1.0) as u32
    }

    fn areas(&self) -> Vec<Rect> {
        self.window
            .as_ref()
            .map(|w| {
                w.work_areas()
                    .into_iter()
                    .map(|(x, y, w, h)| Rect { x, y, w, h })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn position(&self, areas: &[Rect]) -> (i32, i32) {
        let size = self.side() as i32;
        let pos = self.settings.position.unwrap_or_else(|| {
            areas
                .first()
                .map_or((0, 0), |a| Corner::BottomRight.position(size, *a))
        });
        clamp_position(pos, size, areas)
    }

    fn wanted(&self) -> (u8, bool) {
        let full = (self.settings.opacity() * 255 / 100) as u8;
        let playing = self.state.playing();
        if self.adjusting {
            return (full, true);
        }
        match self.settings.mode {
            OverlayMode::Always if playing => (full, true),
            OverlayMode::Always => ((full as u32 * 45 / 100) as u8, false),
            OverlayMode::WhilePlaying => (if playing { full } else { 0 }, true),
        }
    }

    fn image(&mut self, look: Look) -> Option<&[u8]> {
        if self.image.as_ref().is_none_or(|(l, _)| *l != look) {
            self.image = Some((look, render(look)?));
        }
        self.image.as_ref().map(|(_, px)| px.as_slice())
    }

    fn draw(&mut self, lit: bool) {
        if self.alpha == 0 {
            if self.shown.take().is_some() {
                if let Some(w) = self.window.as_mut() {
                    w.hide();
                }
            }
            return;
        }
        let areas = self.areas();
        let mut pos = self.position(&areas);
        if self.adjusting {
            if let Some(p) = self.window.as_ref().and_then(Overlay::position) {
                if self.shown.is_some() {
                    pos = p;
                }
            }
        }
        let look = Look {
            size: self.side(),
            lit,
            border: self.adjusting,
        };
        let alpha = self.alpha;
        if self.shown == Some((look, pos, alpha)) {
            return;
        }
        let Some(px) = self.image(look).map(<[u8]>::to_vec) else {
            return;
        };
        if let Some(w) = self.window.as_mut() {
            w.update(look.size, &px, pos, alpha);
            self.shown = Some((look, pos, alpha));
        }
    }
}

fn refresh(animate: bool) {
    let fading = with(|c| {
        let on = available() && c.settings.enabled;
        if !on {
            c.window = None;
            c.shown = None;
            c.image = None;
            c.alpha = 0;
            c.adjusting = false;
            return false;
        }
        if c.window.is_none() {
            c.window = Overlay::new();
            c.shown = None;
            c.alpha = 0;
        }
        let (target, lit) = c.wanted();
        let fade = animate
            && !c.adjusting
            && c.settings.mode == OverlayMode::WhilePlaying
            && target != c.alpha;
        c.target = target;
        if fade {
            c.step = c.alpha.abs_diff(target).div_ceil(FADE_STEPS).max(1);
        } else {
            c.alpha = target;
            c.draw(lit);
        }
        fade
    })
    .unwrap_or(false);
    FADE.with(|t| {
        if fading {
            if !t.running() {
                t.start(slint::TimerMode::Repeated, FADE_TICK, fade_tick);
            }
        } else {
            t.stop();
        }
    });
}

fn fade_tick() {
    let done = with(|c| {
        c.alpha = if c.target > c.alpha {
            c.alpha.saturating_add(c.step).min(c.target)
        } else {
            c.alpha.saturating_sub(c.step).max(c.target)
        };
        c.draw(true);
        c.alpha == c.target
    })
    .unwrap_or(true);
    if done {
        FADE.with(slint::Timer::stop);
    }
}

fn render(look: Look) -> Option<Vec<u8>> {
    let svg = if look.lit {
        LOGO.to_string()
    } else {
        LOGO.replace(LIME, GREY)
    };
    let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()).ok()?;
    let mut pm = Pixmap::new(look.size, look.size)?;
    let scale = look.size as f32 / tree.size().width();
    resvg::render(&tree, Transform::from_scale(scale, scale), &mut pm.as_mut());
    if look.border {
        let inset = 1.0;
        let side = look.size as f32 - 2.0 * inset;
        let rect = resvg::tiny_skia::Rect::from_xywh(inset, inset, side, side)?;
        let mut paint = Paint::default();
        paint.set_color_rgba8(0xC7, 0xF3, 0x6B, 0xFF);
        let stroke = Stroke {
            width: 2.0,
            ..Stroke::default()
        };
        pm.stroke_path(
            &PathBuilder::from_rect(rect),
            &paint,
            &stroke,
            Transform::identity(),
            None,
        );
    }
    let mut px = pm.take();
    for p in px.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    Some(px)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_premultiplied_bgra_with_transparent_corners() {
        for lit in [true, false] {
            let px = render(Look {
                size: 48,
                lit,
                border: false,
            })
            .unwrap();
            assert_eq!(px.len(), 48 * 48 * 4);
            assert_eq!(&px[..4], &[0, 0, 0, 0]);
            let center = (24 * 48 + 24) * 4;
            assert_eq!(px[center + 3], 255);
        }
    }
}
