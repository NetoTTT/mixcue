use mixcue_core::overlay::{
    monitor_at, Anchor, Corner, Monitor, OverlayMode, OverlayScreen, OverlaySettings, PlayingState,
    Rect, DEBOUNCE,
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
    active: Option<String>,
    known: Vec<Monitor>,
    state: PlayingState,
    adjusting: bool,
    source: fn() -> bool,
    image: Option<(Look, Vec<u8>)>,
    shown: Option<(Look, (i32, i32), u8)>,
    alpha: u8,
    target: u8,
    step: u8,
}

type MonitorsListener = Box<dyn Fn(Vec<Monitor>)>;

thread_local! {
    static CTL: RefCell<Option<Ctl>> = const { RefCell::new(None) };
    static CHECK: slint::Timer = slint::Timer::default();
    static FADE: slint::Timer = slint::Timer::default();
    static ON_MONITORS: RefCell<Option<MonitorsListener>> = const { RefCell::new(None) };
}

pub fn available() -> bool {
    mixcue_platform::overlay_available()
}

/// Returns the settings with an old absolute position migrated, when there was one to migrate.
pub fn init(
    mut settings: OverlaySettings,
    scale: f32,
    source: fn() -> bool,
) -> Option<OverlaySettings> {
    let migrated = settings.position.is_some().then(|| {
        let mons = Overlay::new(on_screens)
            .map(|w| to_monitors(&w, scale))
            .unwrap_or_default();
        settings.migrate(&mons);
        settings.clone()
    });
    CTL.with(|c| {
        *c.borrow_mut() = Some(Ctl {
            window: None,
            settings,
            scale,
            active: None,
            known: Vec::new(),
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
    migrated
}

/// `f` gets the monitor list now and whenever it changes.
pub fn on_monitors(f: impl Fn(Vec<Monitor>) + 'static) {
    let mons = with(|c| {
        c.known = c.monitors();
        c.known.clone()
    })
    .unwrap_or_default();
    f(mons);
    ON_MONITORS.with(|m| *m.borrow_mut() = Some(Box::new(f)));
}

pub fn set_settings(settings: OverlaySettings) {
    with(|c| c.settings = settings);
    refresh(false);
}

pub struct Placement {
    pub anchor: Anchor,
    pub screen: OverlayScreen,
}

/// Leaving adjust mode returns where the icon was dragged to, relative to its monitor.
pub fn set_adjusting(on: bool) -> Option<Placement> {
    let placement = with(|c| {
        let pos = c.window.as_ref().and_then(Overlay::position);
        if let Some(w) = c.window.as_mut() {
            w.set_interactive(on);
        }
        let saving = !on && c.adjusting && c.shown.is_some();
        c.adjusting = on;
        let pos = pos.filter(|_| saving)?;
        let mons = c.monitors();
        let size = c
            .shown
            .map_or(c.settings.side(c.scale), |(l, _, _)| l.size as i32);
        let m = &mons[monitor_at(pos, size, &mons)?];
        let anchor = Anchor::from_position(pos, c.settings.side(m.scale), m);
        let screen = match c.settings.screen {
            OverlayScreen::Follow => OverlayScreen::Follow,
            OverlayScreen::Fixed(_) => OverlayScreen::Fixed(m.id.clone()),
        };
        c.active = Some(m.id.clone());
        c.settings.anchor = anchor;
        c.settings.screen = screen.clone();
        Some(Placement { anchor, screen })
    })
    .flatten();
    refresh(false);
    placement
}

pub fn corner_anchor(corner: i32) -> Option<Anchor> {
    Some(Corner::ALL.get(usize::try_from(corner).ok()?)?.anchor())
}

fn on_screens() {
    slint::Timer::single_shot(Duration::ZERO, screens_changed);
}

fn screens_changed() {
    let changed = with(|c| {
        if c.settings.screen == OverlayScreen::Follow && !c.adjusting {
            c.active = c.window.as_ref().and_then(Overlay::active_monitor);
        }
        let mons = c.monitors();
        (mons != c.known).then(|| {
            c.known = mons.clone();
            mons
        })
    })
    .flatten();
    refresh(false);
    if let Some(mons) = changed {
        ON_MONITORS.with(|m| {
            if let Some(f) = m.borrow().as_ref() {
                f(mons)
            }
        });
    }
}

fn to_monitors(w: &Overlay, scale: f32) -> Vec<Monitor> {
    w.monitors()
        .into_iter()
        .map(|m| Monitor {
            id: m.id,
            area: Rect {
                x: m.area.0,
                y: m.area.1,
                w: m.area.2,
                h: m.area.3,
            },
            scale: m.scale.unwrap_or(scale),
            primary: m.primary,
        })
        .collect()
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
    fn monitors(&self) -> Vec<Monitor> {
        self.window
            .as_ref()
            .map(|w| to_monitors(w, self.scale))
            .unwrap_or_default()
    }

    fn placement(&self) -> (i32, (i32, i32)) {
        let mons = self.monitors();
        match self.settings.pick_monitor(&mons, self.active.as_deref()) {
            Some(i) => {
                let side = self.settings.side(mons[i].scale);
                (side, self.settings.anchor.position(side, &mons[i]))
            }
            None => (self.settings.side(self.scale), (0, 0)),
        }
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
        let (mut side, mut pos) = self.placement();
        if self.adjusting {
            if let Some((l, _, _)) = self.shown {
                if let Some(p) = self.window.as_ref().and_then(Overlay::position) {
                    pos = p;
                    side = l.size as i32;
                }
            }
        }
        let look = Look {
            size: side as u32,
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
            c.window = Overlay::new(on_screens);
            c.shown = None;
            c.alpha = 0;
            on_screens();
        }
        let follow = c.settings.screen == OverlayScreen::Follow;
        if let Some(w) = c.window.as_mut() {
            w.watch_foreground(follow);
        }
        let (target, lit) = c.wanted();
        if follow && c.alpha == 0 && target > 0 && !c.adjusting {
            c.active = c.window.as_ref().and_then(Overlay::active_monitor);
        }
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
