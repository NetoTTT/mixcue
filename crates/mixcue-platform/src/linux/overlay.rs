use crate::MonitorInfo;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::shape::{self, ConnectionExt as _, SK, SO};
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ClipOrdering, ColormapAlloc, ConfigureWindowAux,
    ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask, ImageFormat, StackMode,
    VisualClass, Window, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::NONE;

fn env_set(key: &str) -> bool {
    std::env::var_os(key).is_some_and(|v| !v.is_empty())
}

pub fn available() -> bool {
    let wayland = env_set("WAYLAND_DISPLAY")
        || std::env::var("XDG_SESSION_TYPE").is_ok_and(|v| v.eq_ignore_ascii_case("wayland"));
    env_set("DISPLAY") && !wayland
}

struct Shared {
    pos: Mutex<(i32, i32)>,
    interactive: AtomicBool,
}

pub struct Overlay {
    conn: Arc<RustConnection>,
    win: Window,
    gc: u32,
    root: Window,
    screen: (i32, i32),
    shared: Arc<Shared>,
    events: Option<std::thread::JoinHandle<()>>,
}

impl Overlay {
    pub fn new(_on_screens: fn()) -> Option<Overlay> {
        if !available() {
            return None;
        }
        let (conn, n) = x11rb::connect(None).ok()?;
        conn.extension_information(shape::X11_EXTENSION_NAME)
            .ok()??;
        let screen = conn.setup().roots.get(n)?.clone();
        let visual = screen
            .allowed_depths
            .iter()
            .filter(|d| d.depth == 32)
            .flat_map(|d| &d.visuals)
            .find(|v| v.class == VisualClass::TRUE_COLOR)?
            .visual_id;
        let cmap = conn.generate_id().ok()?;
        conn.create_colormap(ColormapAlloc::NONE, cmap, screen.root, visual)
            .ok()?;
        let win = conn.generate_id().ok()?;
        conn.create_window(
            32,
            win,
            screen.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            visual,
            &CreateWindowAux::new()
                .background_pixel(0)
                .border_pixel(0)
                .override_redirect(1)
                .colormap(cmap)
                .event_mask(
                    EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::BUTTON_MOTION,
                ),
        )
        .ok()?;
        let gc = conn.generate_id().ok()?;
        conn.create_gc(gc, win, &CreateGCAux::new()).ok()?;
        conn.shape_rectangles(SO::SET, SK::INPUT, ClipOrdering::UNSORTED, win, 0, 0, &[])
            .ok()?;
        conn.flush().ok()?;
        let conn = Arc::new(conn);
        let shared = Arc::new(Shared {
            pos: Mutex::new((0, 0)),
            interactive: AtomicBool::new(false),
        });
        let events = {
            let conn = conn.clone();
            let shared = shared.clone();
            std::thread::spawn(move || drag_loop(&conn, win, &shared))
        };
        Some(Overlay {
            conn,
            win,
            gc,
            root: screen.root,
            screen: (
                screen.width_in_pixels as i32,
                screen.height_in_pixels as i32,
            ),
            shared,
            events: Some(events),
        })
    }

    pub fn update(&mut self, size: u32, bgra: &[u8], pos: (i32, i32), alpha: u8) {
        if bgra.len() != (size * size * 4) as usize {
            return;
        }
        let data: Vec<u8> = if alpha == 255 {
            bgra.to_vec()
        } else {
            bgra.iter()
                .map(|&c| ((c as u32 * alpha as u32 + 127) / 255) as u8)
                .collect()
        };
        let side = size as u16;
        let _ = (|| -> Option<()> {
            let c = &self.conn;
            let pixmap = c.generate_id().ok()?;
            c.create_pixmap(32, pixmap, self.win, side, side).ok()?;
            c.put_image(
                ImageFormat::Z_PIXMAP,
                pixmap,
                self.gc,
                side,
                side,
                0,
                0,
                0,
                32,
                &data,
            )
            .ok()?;
            c.change_window_attributes(
                self.win,
                &x11rb::protocol::xproto::ChangeWindowAttributesAux::new()
                    .background_pixmap(pixmap),
            )
            .ok()?;
            c.free_pixmap(pixmap).ok()?;
            let dragging = self.shared.interactive.load(Ordering::Acquire);
            let mut aux = ConfigureWindowAux::new()
                .width(size)
                .height(size)
                .stack_mode(StackMode::ABOVE);
            if !dragging {
                aux = aux.x(pos.0).y(pos.1);
                *self.shared.pos.lock().ok()? = pos;
            }
            c.configure_window(self.win, &aux).ok()?;
            c.map_window(self.win).ok()?;
            c.clear_area(false, self.win, 0, 0, 0, 0).ok()?;
            c.flush().ok()
        })();
    }

    pub fn hide(&mut self) {
        let _ = self.conn.unmap_window(self.win);
        let _ = self.conn.flush();
    }

    pub fn set_interactive(&mut self, on: bool) {
        self.shared.interactive.store(on, Ordering::Release);
        let _ = if on {
            self.conn
                .shape_mask(SO::SET, SK::INPUT, self.win, 0, 0, NONE)
                .map(|_| ())
        } else {
            self.conn
                .shape_rectangles(
                    SO::SET,
                    SK::INPUT,
                    ClipOrdering::UNSORTED,
                    self.win,
                    0,
                    0,
                    &[],
                )
                .map(|_| ())
        };
        let _ = self.conn.flush();
    }

    pub fn position(&self) -> Option<(i32, i32)> {
        self.shared.pos.lock().ok().map(|p| *p)
    }

    pub fn monitors(&self) -> Vec<MonitorInfo> {
        let c = &self.conn;
        let listed = c
            .randr_get_monitors(self.root, true)
            .ok()
            .and_then(|r| r.reply().ok())
            .map(|r| r.monitors)
            .unwrap_or_default();
        let out: Vec<MonitorInfo> = listed
            .iter()
            .map(|m| MonitorInfo {
                id: c
                    .get_atom_name(m.name)
                    .ok()
                    .and_then(|r| r.reply().ok())
                    .map(|r| String::from_utf8_lossy(&r.name).into_owned())
                    .unwrap_or_else(|| m.name.to_string()),
                area: (m.x as i32, m.y as i32, m.width as i32, m.height as i32),
                scale: None,
                primary: m.primary,
            })
            .collect();
        if out.is_empty() {
            return vec![MonitorInfo {
                id: "screen".into(),
                area: (0, 0, self.screen.0, self.screen.1),
                scale: None,
                primary: true,
            }];
        }
        out
    }

    pub fn active_monitor(&self) -> Option<String> {
        let c = &self.conn;
        let atom = c
            .intern_atom(true, b"_NET_ACTIVE_WINDOW")
            .ok()?
            .reply()
            .ok()?
            .atom;
        let active = c
            .get_property(false, self.root, atom, AtomEnum::WINDOW, 0, 1)
            .ok()?
            .reply()
            .ok()?
            .value32()?
            .next()
            .filter(|&w| w != NONE)?;
        let g = c.get_geometry(active).ok()?.reply().ok()?;
        let t = c
            .translate_coordinates(active, self.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        let cx = t.dst_x as i32 + g.width as i32 / 2;
        let cy = t.dst_y as i32 + g.height as i32 / 2;
        self.monitors()
            .into_iter()
            .find(|m| {
                let (x, y, w, h) = m.area;
                cx >= x && cx < x + w && cy >= y && cy < y + h
            })
            .map(|m| m.id)
    }

    pub fn watch_foreground(&mut self, _on: bool) {}
}

fn drag_loop(conn: &RustConnection, win: Window, shared: &Shared) {
    let mut grab: Option<(i32, i32)> = None;
    while let Ok(event) = conn.wait_for_event() {
        match event {
            Event::ClientMessage(_) => return,
            Event::ButtonPress(e) if shared.interactive.load(Ordering::Acquire) => {
                grab = Some((e.event_x as i32, e.event_y as i32));
            }
            Event::ButtonRelease(_) => grab = None,
            Event::MotionNotify(e) => {
                let Some((ox, oy)) = grab else { continue };
                let p = (e.root_x as i32 - ox, e.root_y as i32 - oy);
                if let Ok(mut pos) = shared.pos.lock() {
                    *pos = p;
                }
                let _ = conn.configure_window(win, &ConfigureWindowAux::new().x(p.0).y(p.1));
                let _ = conn.flush();
            }
            _ => {}
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        let wake = ClientMessageEvent::new(32, self.win, AtomEnum::NONE, [0u32; 5]);
        let _ = self
            .conn
            .send_event(false, self.win, EventMask::NO_EVENT, wake);
        let _ = self.conn.flush();
        if let Some(t) = self.events.take() {
            let _ = t.join();
        }
        let _ = self.conn.destroy_window(self.win);
        let _ = self.conn.flush();
    }
}
