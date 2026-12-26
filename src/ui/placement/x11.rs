//! X11 and XWayland placement. Reuse one connection across tray activations
//! and pinned-panel updates. Native Wayland clients leave placement to the compositor.
use super::super::Flyout;
use super::{Anchor, Desktop, Placement, Point, Rect, Target, gnome_session, target};
use slint::winit_030::winit::{
    dpi::PhysicalPosition,
    raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle},
    window::Window,
};
use x11rb::{
    connection::Connection,
    protocol::{
        randr::ConnectionExt as _,
        xproto::{Atom, AtomEnum, ConnectionExt},
    },
    rust_connection::RustConnection,
};

pub(super) struct Display {
    conn: RustConnection,
    root: u32,
    desktop: Atom,
    area: Atom,
}

impl Display {
    fn connect(screen: usize) -> Option<Self> {
        let (conn, _) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots.get(screen)?.root;
        let atom = |name| Some(conn.intern_atom(false, name).ok()?.reply().ok()?.atom);
        Some(Self {
            root,
            desktop: atom(b"_NET_CURRENT_DESKTOP")?,
            area: atom(b"_NET_WORKAREA")?,
            conn,
        })
    }

    fn pointer(&self) -> Option<Point> {
        let reply = self.conn.query_pointer(self.root).ok()?.reply().ok()?;
        reply
            .same_screen
            .then_some((reply.root_x.into(), reply.root_y.into()))
    }

    fn work_area(&self) -> Option<Rect> {
        let property = |atom, offset, count| {
            self.conn
                .get_property(false, self.root, atom, AtomEnum::CARDINAL, offset, count)
                .ok()?
                .reply()
                .ok()
        };
        let current = property(self.desktop, 0, 1)
            .and_then(|v| v.value32()?.next())
            .unwrap_or(0);
        let area = property(self.area, current.checked_mul(4)?, 4)?;
        let mut values = area.value32()?;
        Some(Rect::new(
            i64::from(values.next()? as i32),
            i64::from(values.next()? as i32),
            values.next()?.into(),
            values.next()?.into(),
        ))
    }

    // Winit can retain the old monitor list after a resolution change at the same DPI.
    // Prefer the actual RandR outputs and fall back to winit on older X servers.
    fn screen(&self, preferred: Rect, pointer: Option<Point>) -> Option<Rect> {
        let reply = self
            .conn
            .randr_get_monitors(self.root, true)
            .ok()?
            .reply()
            .ok()?;
        reply
            .monitors
            .into_iter()
            .filter(|m| m.width > 0 && m.height > 0)
            .map(|m| {
                (
                    Rect::new(m.x.into(), m.y.into(), m.width.into(), m.height.into()),
                    m.primary,
                )
            })
            .min_by_key(|&(rect, primary)| {
                (
                    pointer.is_some_and(|p| !rect.contains(p)),
                    rect != preferred,
                    rect.intersect(preferred).is_none(),
                    !primary,
                )
            })
            .map(|(rect, _)| rect)
    }
}

impl Anchor {
    pub(super) fn locate(&self, window: &Window, source: Target) -> Option<Desktop> {
        self.x11_desktop(window, source, None)
    }

    pub(super) fn x11_desktop(
        &self,
        window: &Window,
        source: Target,
        before_map: Option<&Flyout>,
    ) -> Option<Desktop> {
        let gnome = gnome_session();
        if before_map.is_some() && !gnome {
            return None;
        }
        let screen = match window.display_handle().ok()?.as_raw() {
            RawDisplayHandle::Xlib(x) => x.screen,
            RawDisplayHandle::Xcb(x) => x.screen,
            _ => return None,
        };
        let display = self
            .x11
            .get_or_init(|| Display::connect(screen as usize))
            .as_ref();
        // XWayland can report a cursor far from GNOME's top bar. Use it only
        // to choose the monitor on activation, never to track the open panel.
        let pointer = match source {
            Target::Activation(true) => display.and_then(Display::pointer),
            _ => None,
        };
        let monitor = target(window, source, pointer)?;
        let preferred = Rect::monitor(&monitor);
        let desktop = Desktop {
            screen: display
                .and_then(|d| d.screen(preferred, pointer))
                .unwrap_or(preferred),
            scale: monitor.scale_factor(),
            work: display.and_then(Display::work_area),
            placement: if gnome {
                Placement::TopRight
            } else {
                Placement::Tray(pointer)
            },
        };
        if let (Some(panel), Some(display)) = (before_map, display) {
            position_before_map(&display.conn, window, desktop.initial_position(panel));
        }
        Some(desktop)
    }
}

fn position_before_map(conn: &impl Connection, native: &Window, position: Rect) -> Option<()> {
    use x11rb::properties::{WmSizeHints, WmSizeHintsSpecification};

    let id = match native.window_handle().ok()?.as_raw() {
        RawWindowHandle::Xlib(handle) => handle.window as u32,
        RawWindowHandle::Xcb(handle) => handle.window.get(),
        _ => return None,
    };
    let x = position.left as i32;
    let y = position.top as i32;
    // Mutter can center a newly mapped window without USPosition. Preserve
    // winit's size constraints and synchronize the hint before it maps the window.
    let mut hints = WmSizeHints::get_normal_hints(conn, id)
        .ok()?
        .reply()
        .ok()??;
    hints.position = Some((WmSizeHintsSpecification::UserSpecified, x, y));
    hints.set_normal_hints(conn, id).ok()?.check().ok()?;
    native.set_outer_position(PhysicalPosition::new(x, y));
    Some(())
}
