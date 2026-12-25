//! Keep the panel anchored to the tray as its content changes.
//! Geometry uses physical desktop coordinates, including negative monitor origins.
use slint::ComponentHandle;
use slint::winit_030::{WinitWindowAccessor, winit};
use std::cell::Cell;
use winit::{dpi::PhysicalPosition, monitor::MonitorHandle, window::Window};

/// Report whether to wait for a hidden native window so it can be positioned before show().
pub(super) fn setup() -> Result<bool, slint::PlatformError> {
    let selector = slint::BackendSelector::new().backend_name("winit".into());
    #[cfg(windows)]
    let (selector, prepare_hidden) = {
        use winit::platform::windows::WindowAttributesExtWindows;
        // The tray is always present on Windows. Suppress a separate taskbar
        // button from the moment the panel is created.
        let selector = selector.with_winit_window_attributes_hook(|a| a.with_skip_taskbar(true));
        (selector, true)
    };
    #[cfg(target_os = "linux")]
    let (selector, prepare_hidden) = {
        use winit::platform::x11::EventLoopBuilderExtX11;
        // Winit normally picks Wayland even if DISPLAY is present. A stale
        // DISPLAY must not prevent the compositor from showing the flyout.
        let wayland = ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
            .iter()
            .any(|key| std::env::var_os(key).is_some_and(|s| !s.is_empty()));
        let local_x =
            std::env::var("DISPLAY").is_ok_and(|s| s.starts_with(':') || s.starts_with("unix:"));
        if wayland && local_x && x11rb::connect(None).is_ok() {
            let mut builder = winit::event_loop::EventLoop::with_user_event();
            builder.with_x11();
            (
                selector.with_winit_event_loop_builder(builder),
                gnome_session(),
            )
        } else {
            (selector, !wayland && gnome_session())
        }
    };
    selector.select()?;
    Ok(prepare_hidden)
}

type Point = (i64, i64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rect {
    left: i64,
    top: i64,
    right: i64,
    bottom: i64,
}

const GAP: f64 = 10.0;

impl Rect {
    fn new(x: i64, y: i64, width: i64, height: i64) -> Self {
        Self {
            left: x,
            top: y,
            right: x + width,
            bottom: y + height,
        }
    }

    fn monitor(monitor: &MonitorHandle) -> Self {
        let origin = monitor.position();
        let size = monitor.size();
        Self::new(
            origin.x.into(),
            origin.y.into(),
            size.width.into(),
            size.height.into(),
        )
    }

    fn contains(self, (x, y): Point) -> bool {
        (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y)
    }

    fn intersect(self, other: Self) -> Option<Self> {
        let area = Self {
            left: self.left.max(other.left),
            right: self.right.min(other.right),
            top: self.top.max(other.top),
            bottom: self.bottom.min(other.bottom),
        };
        (area.left < area.right && area.top < area.bottom).then_some(area)
    }

    fn size(self) -> Point {
        (self.right - self.left, self.bottom - self.top)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

impl Edge {
    fn distance(self, screen: Rect, (x, y): Point) -> i64 {
        match self {
            Self::Top => y - screen.top,
            Self::Bottom => screen.bottom - 1 - y,
            Self::Left => x - screen.left,
            Self::Right => screen.right - 1 - x,
        }
    }

    fn reserved(self, screen: Rect, work: Rect) -> i64 {
        match self {
            Self::Top => work.top - screen.top,
            Self::Bottom => screen.bottom - work.bottom,
            Self::Left => work.left - screen.left,
            Self::Right => screen.right - work.right,
        }
    }
}

fn tray_edge(screen: Rect, work: Rect, pointer: Option<Point>, scale: f64) -> Edge {
    // The cursor may be in a hidden-icons menu rather than on a panel.
    // Prefer a real reserved edge and use the desktop default to break ties.
    let edges = [Edge::Bottom, Edge::Top, Edge::Left, Edge::Right];
    let reserved = edges.into_iter().filter(|e| e.reserved(screen, work) > 0);
    if let Some(edge) = reserved.min_by_key(|e| pointer.map_or(0, |p| e.distance(screen, p))) {
        return edge;
    }
    if let Some(pos) = pointer {
        let band = (56.0 * scale).round() as i64;
        if let Some(edge) = edges.into_iter().find(|e| e.distance(screen, pos) <= band) {
            return edge;
        }
    }
    Edge::Bottom
}

#[derive(Clone, Copy)]
enum Placement {
    #[cfg(any(target_os = "linux", test))]
    TopRight,
    Tray(Option<Point>),
}

fn layout(screen: Rect, area: Option<Rect>, placement: Placement, size: Point, scale: f64) -> Rect {
    // EWMH publishes one work area for the entire virtual desktop.
    let mut work = area.and_then(|r| screen.intersect(r)).unwrap_or(screen);
    let (edge, pointer) = match placement {
        #[cfg(any(target_os = "linux", test))]
        Placement::TopRight => (Edge::Top, None),
        Placement::Tray(pointer) => {
            let pointer = pointer.filter(|&p| screen.contains(p));
            (tray_edge(screen, work, pointer, scale), pointer)
        }
    };
    if work == screen {
        // No usable strut information, e.g. an auto-hidden panel. Leave
        // room for the likely panel only if the window still fits.
        let (width, height) = work.size();
        let panel = if edge == Edge::Top { 32.0 } else { 48.0 };
        let depth = (panel * scale).round() as i64;
        let vertical = depth.min((height - size.1).max(0));
        let horizontal = depth.min((width - size.0).max(0));
        match edge {
            Edge::Top => work.top += vertical,
            Edge::Bottom => work.bottom -= vertical,
            Edge::Left => work.left += horizontal,
            Edge::Right => work.right -= horizontal,
        }
    }

    let gap = (GAP * scale).round() as i64;
    let (width, height) = work.size();
    let w = size.0.min(width);
    let h = size.1.min(height);
    let dx = gap.min((width - w) / 2);
    let dy = gap.min((height - h) / 2);
    let left = work.left + dx;
    let right = work.right - w - dx;
    let top = work.top + dy;
    let bottom = work.bottom - h - dy;
    let x = match edge {
        Edge::Left => left,
        Edge::Right => right,
        _ => pointer.map_or(right, |(x, _)| (x - w / 2).clamp(left, right)),
    };
    let y = match edge {
        Edge::Top => top,
        Edge::Bottom => bottom,
        _ => pointer.map_or(bottom, |(_, y)| (y - h / 2).clamp(top, bottom)),
    };
    Rect::new(x, y, w, h)
}

fn target(window: &Window, pointer: Option<Point>) -> Option<MonitorHandle> {
    pointer
        .and_then(|p| {
            window
                .available_monitors()
                .find(|m| Rect::monitor(m).contains(p))
        })
        .or_else(|| window.primary_monitor())
        .or_else(|| window.current_monitor())
        .or_else(|| window.available_monitors().next())
}

#[derive(Clone, Copy)]
struct Desktop {
    screen: Rect,
    scale: f64,
    work: Option<Rect>,
    placement: Placement,
}

impl Desktop {
    #[cfg(any(windows, test))]
    fn windows_taskbar(screen: Rect, work: Option<Rect>, scale: f64) -> Self {
        // The pointer selects the monitor only. The tray can be in the
        // overflow menu, far from the notification area at the end of the bar.
        Self {
            screen,
            scale,
            work,
            placement: Placement::Tray(None),
        }
    }

    fn limits(self) -> (f32, f32) {
        let (width, height) = self
            .work
            .and_then(|area| self.screen.intersect(area))
            .unwrap_or(self.screen)
            .size();
        let logical = |n: i64| (n as f64 / self.scale - 2. * GAP).floor().max(1.) as f32;
        (logical(width), logical(height))
    }

    fn position(self, size: Point) -> Rect {
        layout(self.screen, self.work, self.placement, size, self.scale)
    }

    fn constrain(self, panel: &super::Flyout) {
        // Resize the layout too, otherwise the native window crops the footer.
        let (width, height) = self.limits();
        panel.set_available_width(width);
        panel.set_available_height(height);
    }

    fn initial_position(self, panel: &super::Flyout) -> Rect {
        self.constrain(panel);
        let pixels = |n: f32| (f64::from(n) * self.scale).round() as i64;
        self.position((
            pixels(panel.get_panel_width()),
            pixels(panel.get_panel_height()),
        ))
    }
}

#[cfg(windows)]
fn locate(window: &Window, from_tray: bool) -> Option<Desktop> {
    use windows::Win32::{
        Foundation::POINT,
        Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO},
        UI::WindowsAndMessaging::GetCursorPos,
    };
    use winit::platform::windows::MonitorHandleExtWindows;

    let mut point = POINT::default();
    // SAFETY: point is an initialized, writable POINT.
    let pointer = (from_tray && unsafe { GetCursorPos(&mut point) }.is_ok())
        .then_some((i64::from(point.x), i64::from(point.y)));
    let monitor = target(window, pointer)?;
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let handle = HMONITOR(monitor.hmonitor() as *mut _);
    // SAFETY: the monitor handle is borrowed from winit. GetMonitorInfoW
    // validates it, and cbSize matches the initialized output buffer.
    let work = unsafe { GetMonitorInfoW(handle, &mut info) }
        .as_bool()
        .then(|| Rect {
            left: info.rcWork.left.into(),
            top: info.rcWork.top.into(),
            right: info.rcWork.right.into(),
            bottom: info.rcWork.bottom.into(),
        });
    Some(Desktop::windows_taskbar(
        Rect::monitor(&monitor),
        work,
        monitor.scale_factor(),
    ))
}

#[cfg(target_os = "linux")]
fn gnome_session() -> bool {
    ["XDG_CURRENT_DESKTOP", "XDG_SESSION_DESKTOP"]
        .iter()
        .filter_map(|key| std::env::var(key).ok())
        .any(|s| {
            s.split(':')
                .any(|p| p.eq_ignore_ascii_case("GNOME") || p.eq_ignore_ascii_case("ubuntu"))
        })
}

#[cfg(target_os = "linux")]
fn locate(window: &Window, from_tray: bool) -> Option<Desktop> {
    x11_desktop(window, from_tray, None)
}

#[cfg(target_os = "linux")]
fn x11_desktop(
    window: &Window,
    from_tray: bool,
    before_map: Option<&super::Flyout>,
) -> Option<Desktop> {
    use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    use x11rb::{
        connection::Connection,
        protocol::xproto::{AtomEnum, ConnectionExt},
    };

    let gnome = gnome_session();
    if before_map.is_some() && !gnome {
        return None;
    }
    let screen = match window.display_handle().ok()?.as_raw() {
        RawDisplayHandle::Xlib(x) => x.screen,
        RawDisplayHandle::Xcb(x) => x.screen,
        _ => return None, // Wayland compositors own top-level placement.
    };
    let mut pointer = None;
    let mut work = None;
    let connection = x11rb::connect(None).ok();
    if let Some((conn, _)) = &connection
        && let Some(root) = conn.setup().roots.get(screen as usize).map(|s| s.root)
    {
        if from_tray
            && let Ok(cookie) = conn.query_pointer(root)
            && let Ok(reply) = cookie.reply()
            && reply.same_screen
        {
            pointer = Some((i64::from(reply.root_x), i64::from(reply.root_y)));
        }
        let property = |name: &[u8], offset: u32, length: u32| {
            let atom = conn.intern_atom(true, name).ok()?.reply().ok()?.atom;
            if atom == x11rb::NONE {
                return None;
            }
            let data = conn
                .get_property(false, root, atom, AtomEnum::CARDINAL, offset, length)
                .ok()?
                .reply()
                .ok()?;
            Some(data.value32()?.collect::<Vec<_>>())
        };
        let desktop = property(b"_NET_CURRENT_DESKTOP", 0, 1)
            .and_then(|v| v.first().copied())
            .unwrap_or(0);
        if let Some(offset) = desktop.checked_mul(4)
            && let Some(values) = property(b"_NET_WORKAREA", offset, 4)
            && let [x, y, width, height] = values.as_slice()
        {
            work = Some(Rect::new(
                i64::from(*x as i32),
                i64::from(*y as i32),
                i64::from(*width),
                i64::from(*height),
            ));
        }
    }
    // Slint's tray callback omits the activation coordinates. On GNOME the
    // XWayland pointer can be far from the top bar. Only use it to pick a monitor.
    let monitor = target(window, pointer)?;
    let desktop = Desktop {
        screen: Rect::monitor(&monitor),
        scale: monitor.scale_factor(),
        work,
        placement: if gnome {
            Placement::TopRight
        } else {
            Placement::Tray(pointer)
        },
    };
    if let Some(panel) = before_map
        && let Some((conn, _)) = connection
    {
        position_before_map(&conn, window, desktop.initial_position(panel));
    }
    Some(desktop)
}

#[cfg(target_os = "linux")]
fn position_before_map(
    conn: &impl x11rb::connection::Connection,
    native: &Window,
    position: Rect,
) -> Option<()> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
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

/// Capture once per activation. A click on a settings row or the expand button
/// must not become the next tray location.
#[derive(Default)]
pub(super) struct Anchor {
    from_tray: Cell<bool>,
    desktop: Cell<Option<Desktop>>,
}

impl Anchor {
    pub(super) fn reset(&self, from_tray: bool) {
        self.from_tray.set(from_tray);
        self.desktop.set(None);
    }

    fn capture(&self, locate: impl FnOnce(bool) -> Option<Desktop>) -> Option<Desktop> {
        if let Some(desktop) = self.desktop.get() {
            return Some(desktop);
        }
        let desktop = locate(self.from_tray.get())?;
        let (width, height) = desktop.screen.size();
        if width == 0 || height == 0 {
            return None;
        }
        self.desktop.set(Some(desktop));
        Some(desktop)
    }

    pub(super) fn prepare(&self, panel: &super::Flyout) {
        // Slint normally reuses the hidden window between tray activations.
        // If it is not available yet, place() handles the first visible frame.
        panel.window().with_winit_window(|native| {
            #[cfg(windows)]
            if let Some(desktop) = self.capture(|clicked| locate(native, clicked)) {
                let pos = desktop.initial_position(panel);
                native.set_outer_position(PhysicalPosition::new(pos.left as i32, pos.top as i32));
            }
            #[cfg(target_os = "linux")]
            self.capture(|clicked| x11_desktop(native, clicked, Some(panel)));
        });
    }

    /// Return false while the native window is still waiting to be shown.
    pub(super) fn place(&self, panel: &super::Flyout, first: bool) -> bool {
        panel
            .window()
            .with_winit_window(|native| {
                // The hidden window can receive a resize before it is visible
                // and ready for focus.
                if native.is_visible() == Some(false) {
                    return false;
                }
                let outer = native.outer_size();
                if outer.width == 0 || outer.height == 0 {
                    return false;
                }
                let Some(desktop) = self.capture(|clicked| locate(native, clicked)) else {
                    return true; // Native Wayland delegates placement to the compositor.
                };
                if first {
                    desktop.constrain(panel);
                }

                // On the first move to a monitor with a different DPI, the window
                // can still report its previous monitor's scale until the resize.
                let scale = desktop.scale;
                let ratio = scale / native.scale_factor();
                let convert = |n: u32| (f64::from(n) * ratio).round() as i64;
                let size = (convert(outer.width).max(1), convert(outer.height).max(1));
                let position = desktop.position(size);
                let origin = PhysicalPosition::new(position.left as i32, position.top as i32);
                if native.outer_position().ok() != Some(origin) {
                    native.set_outer_position(origin);
                }
                if first {
                    native.focus_window();
                }
                true
            })
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Placement::{TopRight, Tray};

    const PANEL: Point = (360, 392);

    #[test]
    fn windows_keeps_the_notification_corner_across_activations_and_resizes() {
        let anchor = Anchor::default();
        let screen = Rect::new(0, 0, 1920, 1080);
        let work = Rect::new(0, 0, 1920, 1032);
        for from_tray in [false, true, true] {
            anchor.reset(from_tray);
            let desktop = anchor
                .capture(|_| Some(Desktop::windows_taskbar(screen, Some(work), 1.0)))
                .unwrap();
            assert_eq!(desktop.position((360, 498)), Rect::new(1550, 524, 360, 498));
            assert_eq!(desktop.position((520, 594)), Rect::new(1390, 428, 520, 594));
            assert_eq!(desktop.position((360, 280)), Rect::new(1550, 742, 360, 280));
        }
    }

    #[test]
    fn windows_follows_the_taskbar_edge_and_respects_display_scaling() {
        let screen = Rect::new(0, 0, 1920, 1080);
        let at = |work| Desktop::windows_taskbar(screen, Some(work), 1.0).position((360, 498));
        assert_eq!(
            at(Rect::new(0, 48, 1920, 1032)),
            Rect::new(1550, 58, 360, 498)
        );
        assert_eq!(
            at(Rect::new(64, 0, 1856, 1080)),
            Rect::new(74, 572, 360, 498)
        );
        assert_eq!(
            at(Rect::new(0, 0, 1856, 1080)),
            Rect::new(1486, 572, 360, 498)
        );
        // A second reserved edge must not displace the bottom notification area.
        assert_eq!(
            at(Rect::new(0, 32, 1920, 1000)),
            Rect::new(1550, 524, 360, 498)
        );

        let secondary = Desktop::windows_taskbar(
            Rect::new(-2560, -180, 2560, 1440),
            Some(Rect::new(-2560, -180, 2560, 1368)),
            1.5,
        );
        assert_eq!(
            secondary.position((540, 747)),
            Rect::new(-555, 426, 540, 747)
        );
        assert_eq!(
            secondary.position((780, 891)),
            Rect::new(-795, 282, 780, 891)
        );
    }

    #[test]
    fn resize_preserves_pointer_and_edge_until_next_activation() {
        let anchor = Anchor::default();
        let desktop = Desktop {
            screen: Rect::new(0, 0, 1280, 800),
            work: Some(Rect::new(0, 44, 1280, 708)),
            scale: 1.0,
            placement: Tray(Some((680, 13))),
        };
        anchor.reset(true);
        let first = anchor
            .capture(|clicked| clicked.then_some(desktop))
            .unwrap();
        assert_eq!(first.position(PANEL), Rect::new(500, 54, 360, 392));
        let resized = anchor
            .capture(|_| panic!("pointer must stay fixed"))
            .unwrap();
        assert_eq!(resized.position((520, 630)), Rect::new(420, 54, 520, 630));
        assert_eq!(resized.position(PANEL), first.position(PANEL));

        anchor.reset(false);
        let startup = anchor
            .capture(|clicked| {
                assert!(!clicked);
                Some(Desktop {
                    placement: Tray(None),
                    ..desktop
                })
            })
            .unwrap();
        assert_eq!(startup.position(PANEL), Rect::new(910, 350, 360, 392));
        assert_eq!(startup.position((520, 630)), Rect::new(750, 112, 520, 630));
    }

    #[test]
    fn expanding_on_a_scaled_side_dock_clamps_without_losing_the_anchor() {
        let desktop = Desktop {
            screen: Rect::new(-1920, 0, 1920, 1080),
            work: Some(Rect::new(-1848, 0, 1848, 1080)),
            scale: 1.5,
            placement: Tray(Some((-1900, 730))),
        };
        let compact = desktop.position((540, 588));
        assert_eq!(desktop.limits(), (1212., 700.));
        let expanded = desktop.position((780, 945));
        assert_eq!(compact, Rect::new(-1833, 436, 540, 588));
        assert_eq!(expanded, Rect::new(-1833, 120, 780, 945));
    }

    #[test]
    fn respects_both_panels_and_distinguishes_startup_from_clicks() {
        let screen = Rect::new(0, 0, 1920, 1080);
        let work = Some(Rect::new(0, 32, 1920, 1000));
        let at = |placement| layout(screen, work, placement, PANEL, 1.0);
        assert_eq!(at(Tray(None)), Rect::new(1550, 630, 360, 392));
        assert_eq!(at(TopRight), Rect::new(1550, 42, 360, 392));
        assert_eq!(at(Tray(Some((14, 8)))), Rect::new(10, 42, 360, 392));
        assert_eq!(at(Tray(Some((960, 1070)))), Rect::new(780, 630, 360, 392));
    }

    #[test]
    fn gnome_keeps_the_top_right_corner_when_resizing_beside_a_dock() {
        let desktop = Desktop {
            screen: Rect::new(-5120, 0, 5120, 2880),
            work: Some(Rect::new(-4986, 64, 4986, 2816)),
            scale: 2.0,
            placement: TopRight,
        };
        let compact = desktop.position((720, 996));
        let expanded = desktop.position((1040, 1188));
        assert_eq!(compact, Rect::new(-740, 84, 720, 996));
        assert_eq!(expanded, Rect::new(-1060, 84, 1040, 1188));

        // Only the left dock reserves space on this monitor.
        let secondary = Desktop {
            work: Some(Rect::new(-4986, 0, 4986, 2880)),
            ..desktop
        };
        assert_eq!(
            secondary.position((720, 996)),
            Rect::new(-740, 20, 720, 996)
        );
    }

    #[test]
    fn intersects_global_desktop_with_negative_hidpi_monitor() {
        let left = Rect::new(-2560, -160, 2560, 1440);
        let work = Some(Rect::new(-2560, -160, 4480, 1360));
        assert!(left.contains((-1, 1220)));
        assert!(!left.contains((0, 1220)));
        let panel = layout(left, work, Tray(Some((-4, 1220))), (720, 784), 2.0);
        assert_eq!(panel, Rect::new(-740, 396, 720, 784));
    }

    #[test]
    fn side_docks_anchor_vertically_and_clamp_to_the_corner() {
        let screen = Rect::new(0, 0, 1920, 1080);
        let work = Some(Rect::new(54, 0, 1802, 1080));
        let at = |pos| layout(screen, work, Tray(Some(pos)), PANEL, 1.0);
        assert_eq!(at((10, 580)), Rect::new(64, 384, 360, 392));
        assert_eq!(at((1917, 1078)), Rect::new(1486, 678, 360, 392));
    }

    #[test]
    fn absent_or_unrelated_work_area_uses_a_safe_edge() {
        let screen = Rect::new(100, 0, 800, 600);
        let stale = Some(Rect::new(-1920, 0, 1920, 1080));
        assert_eq!(
            layout(screen, stale, TopRight, PANEL, 1.0),
            Rect::new(530, 42, 360, 392)
        );
        assert_eq!(
            layout(screen, None, Tray(Some((102, 250))), PANEL, 1.0),
            Rect::new(158, 54, 360, 392)
        );
        assert_eq!(
            layout(screen, None, Tray(None), PANEL, 1.0),
            Rect::new(530, 150, 360, 392)
        );
    }

    #[test]
    fn tiny_workspace_limits_size_instead_of_inverting_clamp_bounds() {
        let screen = Rect::new(12, 25, 180, 230);
        let work = Rect::new(12, 47, 180, 208);
        assert_eq!(layout(screen, Some(work), TopRight, PANEL, 1.5), work);
        assert_eq!(layout(screen, None, Tray(None), PANEL, 1.5), screen);
    }
}
