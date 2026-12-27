//! Native panel, tray protocol and sharing tests in the private session from tray.sh.
#![cfg(all(target_os = "linux", feature = "desktop"))]

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Child, Command, Output},
    thread::sleep,
    time::{Duration, Instant},
};

use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::mpsc,
    time::timeout,
};
use zbus::{Connection, Proxy, message::Header};

const DEADLINE: Duration = Duration::from_secs(6);
const FRAME: Duration = Duration::from_millis(250);

struct Watcher {
    registrations: mpsc::UnboundedSender<String>,
    has_host: bool,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    fn register_status_notifier_item(&self, _service: &str, #[zbus(header)] header: Header<'_>) {
        self.registrations
            .send(header.sender().unwrap().to_string())
            .unwrap();
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        self.has_host
    }
}

async fn registered<'a>(
    bus: &'a Connection,
    registrations: &mut mpsc::UnboundedReceiver<String>,
) -> Proxy<'a> {
    let sender = timeout(DEADLINE, registrations.recv())
        .await
        .expect("tray registration timed out")
        .expect("watcher stopped");
    Proxy::new(
        bus,
        sender,
        "/StatusNotifierItem",
        "org.kde.StatusNotifierItem",
    )
    .await
    .unwrap()
}

async fn activate(item: &Proxy<'_>, x: &str, y: &str) {
    // The GNOME activation coordinates and XWayland cursor can disagree.
    xdo(&["mousemove", x, y]);
    timeout(
        Duration::from_secs(2),
        item.call::<_, _, ()>("Activate", &(1032i32, 13i32)),
    )
    .await
    .unwrap()
    .unwrap();
}

// Stop every long-lived child on assertion failures as well as normal exit.
struct Running(Child);

impl Running {
    fn start(program: impl AsRef<Path>, args: &[&str]) -> Self {
        Self(Command::new(program.as_ref()).args(args).spawn().unwrap())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait<T>(label: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + DEADLINE;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {label}");
        sleep(Duration::from_millis(50));
    }
}

fn run(program: impl AsRef<Path>, args: &[&str]) -> Output {
    Command::new("timeout")
        .arg("3")
        .arg(program.as_ref())
        .args(args)
        .output()
        .unwrap()
}

fn checked(output: Output) -> Vec<u8> {
    assert!(output.status.success(), "{output:?}");
    output.stdout
}

fn xdo(args: &[&str]) -> String {
    String::from_utf8(checked(run("xdotool", args)))
        .unwrap()
        .trim()
        .to_owned()
}

fn visible(title: &str) -> Option<String> {
    let output = run("xdotool", &["search", "--onlyvisible", "--name", title]);
    if output.status.code() == Some(1) && output.stderr.is_empty() {
        return None;
    }
    let ids = String::from_utf8(checked(output)).unwrap();
    assert_eq!(ids.lines().count(), 1, "expected one {title} window: {ids}");
    Some(ids.trim().into())
}

fn work_area(height: u32) {
    // Reserve the left Ubuntu dock and the top bar.
    checked(run(
        "xprop",
        &[
            "-root",
            "-f",
            "_NET_WORKAREA",
            "32c",
            "-set",
            "_NET_WORKAREA",
            &format!("64, 44, 1216, {height}"),
        ],
    ));
}

fn top_right(width: u32, height: u32) -> Option<String> {
    let window = visible("^Owls$")?;
    let geometry = xdo(&["getwindowgeometry", "--shell", &window]);
    let matches = [
        ("X", 1280 - 10 - width),
        ("Y", 54),
        ("WIDTH", width),
        ("HEIGHT", height),
    ]
    .iter()
    .all(|(key, value)| {
        geometry
            .lines()
            .any(|line| line == format!("{key}={value}"))
    });
    matches.then_some(window)
}

// The mock laptop has five power presets, split over two rows.
const HOME_HEIGHT: u32 = 332;
const SMALL_HEIGHT: u32 = 280;
const DETAIL_HEIGHT: u32 = 498;

fn compact() -> Option<String> {
    top_right(360, HOME_HEIGHT)
}

fn detail() -> Option<String> {
    top_right(360, DETAIL_HEIGHT)
}

fn wait_for_footer(window: &str, height: u32) {
    use x11rb::protocol::xproto::{ConnectionExt, ImageFormat};

    // A correctly sized X11 window can still have an unpainted bottom strip.
    // Let the connecting screen give way to the mock controls before sampling.
    sleep(FRAME);
    let (conn, _) = x11rb::connect(None).unwrap();
    let id = window.parse().unwrap();
    let format = ImageFormat::Z_PIXMAP;
    wait("painted footer", || {
        let footer = conn
            .get_image(format, id, 12, height as i16 - 32, 120, 12, u32::MAX)
            .ok()?
            .reply()
            .ok()?;
        // The first button must contain both its background and foreground.
        let (pixels, _) = footer.data.as_chunks::<4>();
        let (first, rest) = pixels.split_first()?;
        rest.iter().any(|pixel| pixel != first).then_some(())
    });
}

fn hidden() {
    wait("panel to hide", || {
        visible("^Owls$").is_none().then_some(())
    });
}

fn position_hint(window: &str) {
    // Xvfb has no window manager. Check the position hint Mutter uses when mapping.
    let hints = checked(run("xprop", &["-id", window, "WM_NORMAL_HINTS"]));
    let hints = String::from_utf8(hints).unwrap();
    assert!(
        hints.contains("user specified location: 910, 54"),
        "{hints}"
    );
}

fn click(window: &str, x: u32, y: u32) {
    xdo(&[
        "mousemove",
        "--window",
        window,
        &x.to_string(),
        &y.to_string(),
        "click",
        "1",
    ]);
}

fn mode(binary: &Path) -> Option<String> {
    let status = run(binary, &["--json", "status"]);
    if !status.status.success() {
        return None;
    }
    let state: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(state["simulated"], true);
    Some(state["mode"].as_str().unwrap().to_owned())
}

fn brightness(binary: &Path) -> Option<u64> {
    let output = run(binary, &["--json", "capabilities"]);
    if !output.status.success() {
        return None;
    }
    let state: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(state["simulated"], true);
    state["capabilities"]
        .as_array()?
        .iter()
        .find(|cap| cap["kind"] == "display_brightness")?["current"]
        .as_u64()
}

fn clipboard(target: &str) -> Output {
    run(
        "xclip",
        &["-selection", "clipboard", "-target", target, "-out"],
    )
}

fn export<T>(window: &str, x: u32, label: &str, read: impl Fn() -> Option<T>) -> T {
    wait(label, || {
        // Rendering and export completion both run asynchronously. A click while
        // disabled is ignored, and the previous export may finish between polls.
        let result = read();
        if result.is_none() {
            click(window, x, 456);
        }
        result
    })
}

fn copy_text(window: &str, expected: &str) -> String {
    export(window, 66, expected, || {
        let output = clipboard("UTF8_STRING");
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8(output.stdout).unwrap();
        text.contains(expected).then_some(text)
    })
}

async fn share_specs(window: &str, outside: &str, item: &Proxy<'_>) {
    let tap = |x, y| click(window, x, y);
    tap(296, HOME_HEIGHT - 28); // Share in the footer opens the hardware card.
    sleep(FRAME);
    tap(150, 74); // Memory
    sleep(FRAME);
    let summary = copy_text(window, "5600 MT/s");
    assert!(
        summary.contains("DDR5") && !summary.contains("A-die") && summary.contains("BIOS SIM-1")
    );

    let folder = PathBuf::from(env::var_os("HOME").unwrap()).join("Pictures/Owls");
    let path = export(window, 179, "saved memory PNG", || {
        fs::read_dir(&folder)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("Owls-Memory-")
                    && path.extension().is_some_and(|ext| ext == "png")
            })
    });
    let image = export(window, 290, "image clipboard", || {
        let targets = String::from_utf8(checked(clipboard("TARGETS"))).unwrap();
        targets
            .lines()
            .any(|target| target == "image/png")
            .then(|| checked(clipboard("image/png")))
    });
    let saved = tiny_skia::Pixmap::load_png(path).expect("invalid saved PNG");
    let copied = tiny_skia::Pixmap::decode_png(&image).expect("invalid clipboard PNG");
    assert_eq!((saved.width(), saved.height()), (1200, 1200));
    assert!(saved == copied, "clipboard image differs from saved PNG");

    let saved_path = wait("copy matching PNG path", || {
        let output = clipboard("UTF8_STRING");
        if output.status.success()
            && let Ok(text) = String::from_utf8(output.stdout)
            && Path::new(&text).parent() == Some(folder.as_path())
        {
            return Some(text);
        }
        tap(303, 423);
        None
    });
    assert!(tiny_skia::Pixmap::load_png(saved_path).unwrap() == copied);

    tap(328, 74); // Share options
    tap(316, 119); // Hide BIOS
    tap(95, 247); // User-supplied A-die
    tap(180, 456);
    // Looking up an annotation in another app must not reset the card.
    xdo(&["windowfocus", outside]);
    hidden();
    activate(item, "680", "13").await;
    assert_eq!(wait("sharing draft", detail), window);
    xdo(&["windowfocus", window]);
    assert!(!copy_text(window, "A-die (User note)").contains("BIOS"));
    xdo(&["key", "alt+Left"]);
    assert_eq!(wait("return from card with notes", compact), window);
    sleep(FRAME);
    tap(296, HOME_HEIGHT - 28);
    sleep(FRAME);
    // Returning to the card must not silently disclose the BIOS or forget
    // manual notes. Switch layouts to require a fresh clipboard export.
    tap(71, 74); // System
    let system = copy_text(window, "Simulated NVIDIA GPU");
    assert!(system.contains("A-die") && !system.contains("BIOS"));
    // Switch formats too, so a stale clipboard cannot satisfy the check.
    sleep(FRAME);
    tap(196, 74); // Essentials only
    tap(145, 74); // Memory
    let essentials = copy_text(window, "5600 MT/s");
    assert!(!essentials.contains("A-die") && !essentials.contains("BIOS"));
    assert!(!essentials.contains("Simulated NVIDIA GPU"));
    sleep(FRAME);
    tap(196, 74);
    tap(71, 74);
    assert_eq!(copy_text(window, "Simulated NVIDIA GPU"), system);
    tap(328, 74);
    tap(60, 456); // Clear only the notes.
    tap(235, 158); // Select a different GPU for display only.
    tap(180, 456);
    let other = copy_text(window, "Simulated Intel GPU");
    assert!(!other.contains("BIOS") && !other.contains("A-die"));
    xdo(&["key", "Escape"]);
    sleep(FRAME);
    assert_eq!(compact().as_deref(), Some(window));
}

fn customize_brightness(binary: &Path) {
    let before = brightness(binary).unwrap();
    xdo(&["type", "brightness"]);
    wait("type to search from quick controls", detail);
    for hidden in [true, false] {
        xdo(&["key", "ctrl+d"]);
        wait("saved brightness shortcut", || {
            let config: toml::Table =
                toml::from_str(&fs::read_to_string(config_file()).ok()?).ok()?;
            let item = config.get("shortcuts")?.as_array()?.iter().find(|item| {
                item.get("key")
                    .and_then(toml::Value::as_str)
                    .is_some_and(|key| key.starts_with("display_brightness/"))
            })?;
            (item.get("hidden")?.as_bool()? == hidden).then_some(())
        });
    }
    xdo(&["key", "Escape", "Escape"]);
    sleep(FRAME);
    assert_eq!(brightness(binary), Some(before));
}

fn controls(binary: &Path, window: &str, outside: &str) {
    let tap = |x, y| click(window, x, y);
    tap(333, HOME_HEIGHT - 28); // Pin
    xdo(&["windowfocus", outside]);
    sleep(FRAME);
    assert_eq!(compact().as_deref(), Some(window));
    xdo(&["windowfocus", window]);
    // Changing the work area alone gives the panel no resize or DPI event.
    // It must shrink and recover in place, without a new tray activation.
    work_area(SMALL_HEIGHT + 20);
    xdo(&["key", "F5"]);
    assert_eq!(
        wait("pinned panel on a smaller desktop", || top_right(
            360,
            SMALL_HEIGHT
        )),
        window
    );
    wait_for_footer(window, SMALL_HEIGHT);
    work_area(756);
    assert_eq!(wait("restored pinned panel", compact), window);
    wait_for_footer(window, HOME_HEIGHT);
    tap(333, HOME_HEIGHT - 28);
    // Opening the mode selector never resizes the panel. The first Escape
    // dismisses the choices without closing the window or applying a mode.
    tap(243, 161);
    sleep(FRAME);
    assert_eq!(compact().as_deref(), Some(window));
    xdo(&["key", "Escape"]);
    sleep(FRAME);
    assert_eq!(compact().as_deref(), Some(window));
    // A level gesture in the panel must reach the mock device without
    // opening a second sheet. Undo must issue a fresh, verified change.
    let original = brightness(binary).unwrap();
    // Keep holding the pointer past Escape and move it again. Neither the
    // cancelled release nor an early Enter may submit a hardware request.
    xdo(&[
        "mousemove",
        "--window",
        window,
        "189",
        "117",
        "mousedown",
        "1",
    ]);
    sleep(FRAME);
    xdo(&["key", "Return", "Escape"]);
    xdo(&[
        "mousemove",
        "--window",
        window,
        "219",
        "117",
        "mouseup",
        "1",
    ]);
    sleep(FRAME);
    assert_eq!(compact().as_deref(), Some(window));
    assert_eq!(brightness(binary), Some(original));
    tap(189, 117);
    wait("inline brightness", || {
        brightness(binary).filter(|v| *v < original)
    });
    sleep(FRAME);
    // Inspecting the exact value keeps the panel anchored and Undo available.
    tap(319, 117);
    sleep(FRAME);
    assert_eq!(compact().as_deref(), Some(window));
    // The first Escape cancels only the drag, the second closes the editor.
    xdo(&[
        "mousemove",
        "--window",
        window,
        "96",
        "200",
        "mousedown",
        "1",
    ]);
    xdo(&["key", "Escape"]);
    xdo(&["mouseup", "1"]);
    xdo(&["key", "Escape"]);
    sleep(FRAME);
    assert_eq!(compact().as_deref(), Some(window));
    tap(233, HOME_HEIGHT - 28); // Undo in the footer.
    wait("undo brightness", || {
        brightness(binary).filter(|v| *v == original)
    });
    sleep(FRAME);
    let unchanged = || {
        assert_eq!(compact().as_deref(), Some(window));
        assert_eq!(mode(binary).as_deref(), Some("balanced"));
    };
    tap(65, 37); // Preview Quiet without applying it.
    sleep(FRAME);
    unchanged();
    xdo(&["key", "Escape"]);
    unchanged();
    tap(65, 37);
    sleep(FRAME);
    // Tab must focus Cancel in the review sheet, not the page underneath.
    xdo(&["key", "Tab", "key", "Return"]);
    unchanged();
    tap(65, 37);
    sleep(FRAME);
    tap(246, HOME_HEIGHT - 40);
    wait("quiet mode", || mode(binary).filter(|mode| mode == "quiet"));
    assert_eq!(compact().as_deref(), Some(window));
    directory(window, HOME_HEIGHT, DETAIL_HEIGHT, 594);
    xdo(&["key", "Escape"]);
    hidden();
}

async fn menu_navigation(item: &Proxy<'_>, binary: &Path, window: &str) {
    use std::collections::HashMap;
    use zbus::{OwnedObjectPath, OwnedVariant, Variant};

    let path: OwnedObjectPath = item.get_property("Menu").await.unwrap();
    let menu = Proxy::new(
        item.connection(),
        item.destination().as_str().to_owned(),
        path,
        "com.canonical.dbusmenu",
    )
    .await
    .unwrap();
    type Entry = (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>);
    let original = brightness(binary).unwrap();
    for route in [
        &["Last change"][..],
        &["Panel brightness", "Open controls…"],
        &["Edit quick controls"],
    ] {
        // Menu IDs are assigned by the host and may change between visits.
        let (_, mut entry): (u32, Entry) = menu
            .call("GetLayout", &(0_i32, 2_i32, &["label"][..]))
            .await
            .unwrap();
        for &label in route {
            entry = entry
                .2
                .into_iter()
                .map(|value| Entry::try_from(value).unwrap())
                .find(|(_, props, _)| {
                    props.get("label").and_then(|v| <&str>::try_from(v).ok()) == Some(label)
                })
                .unwrap_or_else(|| panic!("missing {label} on menu route {route:?}"));
        }
        menu.call::<_, _, ()>("Event", &(entry.0, "clicked", Variant::from(0_i32), 0_u32))
            .await
            .unwrap();
        assert_eq!(wait(route.last().unwrap(), detail), window);
        // Escape must lead back to the panel, then hide it. Opening any of
        // these routes must leave the previously applied settings alone.
        xdo(&["windowfocus", window, "key", "Escape"]);
        sleep(FRAME);
        assert_eq!(compact().as_deref(), Some(window), "{route:?}");
        assert_eq!(mode(binary).as_deref(), Some("quiet"));
        assert_eq!(brightness(binary), Some(original));
        xdo(&["key", "Escape"]);
        hidden();
    }
}

fn directory(window: &str, height: u32, directory_height: u32, expanded: u32) {
    click(window, 72, height - 28); // All tools stays in place during feedback.
    assert_eq!(wait("tools", || top_right(360, directory_height)), window);
    click(window, 297, 25); // Expand in place.
    assert_eq!(
        wait("expanded directory", || top_right(520, expanded)),
        window
    );
    assert_eq!(xdo(&["search", "--name", "^Owls$"]), window);
    xdo(&["windowfocus", window, "key", "Escape"]);
    assert_eq!(wait("compact home", || top_right(360, height)), window);
}

fn config_file() -> PathBuf {
    let dir = PathBuf::from(env::var_os("XDG_CONFIG_HOME").unwrap()).join("owls");
    fs::create_dir_all(&dir).unwrap();
    dir.join("config.toml")
}

fn standalone(binary: &Path, outside: &str) {
    // No tray means the panel must be reachable even with start_minimized.
    let mut app = Running::start(binary, &[]);
    let window = wait("standalone panel", compact);
    wait_for_footer(&window, HOME_HEIGHT);
    position_hint(&window);
    xdo(&["windowfocus", &window, "windowfocus", outside]);
    sleep(FRAME);
    assert_eq!(compact(), Some(window.clone()));
    checked(run(binary, &["ui"]));
    assert_eq!(compact(), Some(window.clone()));
    xdo(&["windowfocus", &window, "key", "Escape"]);
    assert!(wait("standalone exit", || app.0.try_wait().unwrap()).success());
}

async fn set_host(bus: &Connection, present: bool) {
    let watcher = bus
        .object_server()
        .interface::<_, Watcher>("/StatusNotifierWatcher")
        .await
        .unwrap();
    watcher.get_mut().await.has_host = present;
    let signal = if present {
        "StatusNotifierHostRegistered"
    } else {
        "StatusNotifierHostUnregistered"
    };
    bus.emit_signal(
        None::<&str>,
        "/StatusNotifierWatcher",
        "org.kde.StatusNotifierWatcher",
        signal,
        &(),
    )
    .await
    .unwrap();
}

async fn hotplug(
    binary: &Path,
    outside: &str,
    bus: &Connection,
    registrations: &mut mpsc::UnboundedReceiver<String>,
) {
    let mut app = Running::start(binary, &[]);
    let window = wait("panel before tray host", compact);
    wait_for_footer(&window, HOME_HEIGHT);
    assert!(registrations.try_recv().is_err());
    xdo(&["windowfocus", &window]);
    click(&window, 72, HOME_HEIGHT - 25); // All tools
    assert_eq!(wait("tools", detail), window);
    click(&window, 272, 25); // Expand
    let expanded = || top_right(520, 594);
    assert_eq!(wait("standalone directory", expanded), window);
    click(&window, 109, 77);
    xdo(&["type", "battery"]);

    // A late login host must not reapply start_minimized or reset the search.
    set_host(bus, true).await;
    let _item = registered(bus, registrations).await;
    assert_eq!(expanded().as_deref(), Some(window.as_str()));
    xdo(&["key", "Escape"]); // Clears only the query.
    sleep(FRAME);
    assert_eq!(expanded().as_deref(), Some(window.as_str()));
    xdo(&["key", "Escape"]);
    assert_eq!(wait("attached tray overview", compact), window);
    xdo(&["windowfocus", outside]);
    hidden();

    // A hidden flyout has to become reachable when its host disappears.
    set_host(bus, false).await;
    assert_eq!(wait("standalone fallback", compact), window);
    xdo(&["windowfocus", &window, "windowfocus", outside]);
    sleep(FRAME);
    assert_eq!(compact().as_deref(), Some(window.as_str()));

    // A shell restart may change the watcher owner without either host signal.
    let watcher = "org.kde.StatusNotifierWatcher";
    assert!(bus.release_name(watcher).await.unwrap());
    set_host(bus, true).await;
    bus.request_name(watcher).await.unwrap();
    let _replacement = registered(bus, registrations).await;
    xdo(&["windowfocus", &window, "windowfocus", outside]);
    hidden();
    assert!(bus.release_name(watcher).await.unwrap());
    assert_eq!(wait("watcher exit", compact), window);
    xdo(&["windowfocus", &window, "key", "Escape"]);
    assert!(wait("fallback exit", || app.0.try_wait().unwrap()).success());
    assert!(registrations.try_recv().is_err());
    bus.request_name(watcher).await.unwrap();
}

async fn minimized(
    binary: &Path,
    bus: &Connection,
    registrations: &mut mpsc::UnboundedReceiver<String>,
) {
    work_area(SMALL_HEIGHT + 20);
    // Stop at CONNECT, before the updater can establish TLS or reach GitHub.
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = proxy.local_addr().unwrap();
    fs::write(config_file(), format!(
        "[ui]\nstart_minimized = true\n[privacy]\ncheck_updates = true\n[network]\nhttp_proxy = \"http://{address}\"\n"
    )).unwrap();
    let _app = Running::start(binary, &[]);
    let item = registered(bus, registrations).await;
    timeout(DEADLINE, async {
        let (mut stream, _) = proxy.accept().await.unwrap();
        let mut line = String::new();
        BufReader::new(&mut stream)
            .read_line(&mut line)
            .await
            .unwrap();
        assert!(line.starts_with("CONNECT api.github.com:443 "), "{line}");
        stream
            .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
    })
    .await
    .expect("no startup check through the local proxy");
    assert!(visible("^Owls$").is_none());
    activate(&item, "680", "13").await;
    let small = wait("minimized activation", || top_right(360, SMALL_HEIGHT));
    wait_for_footer(&small, SMALL_HEIGHT);
    position_hint(&small);
    directory(&small, SMALL_HEIGHT, SMALL_HEIGHT, SMALL_HEIGHT);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run bash tests/integration/tray.sh on Linux"]
async fn native_tray() {
    let binary = env::var_os("OWLS_TRAY_TEST_BIN").expect("use tests/integration/tray.sh");
    let binary = if binary.is_empty() {
        Path::new(env!("CARGO_BIN_EXE_owls"))
    } else {
        Path::new(&binary)
    };
    assert_eq!(env::var("OWLS_SESSION").as_deref(), Ok("1"));
    // Keep one X client alive so Xvfb retains the non-default work area.
    let _outside = Running::start(
        "xmessage",
        &["-title", "Outside", "-geometry", "+15+600", "Outside"],
    );
    let outside = wait("focus target", || visible("^Outside$"));
    work_area(756);
    let _daemon = Running::start(binary, &["daemon", "--mock", "rog"]);
    wait("mock daemon", || mode(binary));

    fs::write(config_file(), "[ui]\nstart_minimized = true\n").unwrap();
    standalone(binary, &outside);

    let (sender, mut registrations) = mpsc::unbounded_channel();
    let watcher = Watcher {
        registrations: sender,
        has_host: false,
    };
    let bus = zbus::connection::Builder::session()
        .name("org.kde.StatusNotifierWatcher")
        .serve_at("/StatusNotifierWatcher", watcher)
        .build()
        .await
        .unwrap();
    standalone(binary, &outside);
    assert!(registrations.try_recv().is_err());
    hotplug(binary, &outside, &bus, &mut registrations).await;
    set_host(&bus, true).await;
    // Exercise the actual startup acknowledgement used by portable updates.
    let ready = tempfile::NamedTempFile::new().unwrap();
    let app = Running(
        Command::new(binary)
            .arg("ui")
            .env("OWLS_UPDATE_CHILD", "1")
            .stdout(ready.reopen().unwrap())
            .spawn()
            .unwrap(),
    );
    let item = registered(&bus, &mut registrations).await;
    let expected = format!("Owls ready {}", app.0.id());
    wait("update acknowledgement", || {
        fs::read_to_string(ready.path())
            .ok()?
            .lines()
            .any(|line| line == expected)
            .then_some(())
    });
    let first = wait("tray panel", compact);
    wait_for_footer(&first, HOME_HEIGHT);
    position_hint(&first);
    xdo(&["windowfocus", &first]);
    share_specs(&first, &outside, &item).await;
    customize_brightness(binary);
    controls(binary, &first, &outside);
    menu_navigation(&item, binary, &first).await;

    // Reopening the executable must reveal this very same hidden panel.
    checked(run(binary, &["ui"]));
    let reopened = wait("single-instance activation", compact);
    assert_eq!(reopened, first);
    assert!(registrations.try_recv().is_err());
    xdo(&["windowfocus", &reopened, "windowfocus", &outside]);
    hidden();

    let icons: Vec<(i32, i32, Vec<u8>)> = item.get_property("IconPixmap").await.unwrap();
    assert!(
        icons.iter().any(|(w, h, argb)| *w == 16
            && *h == 16
            && argb.len() == 1024
            && argb.iter().step_by(4).any(|a| *a != 0)),
        "missing visible 16 × 16 tray icon"
    );
    for (x, y) in [("680", "13"), ("17", "430"), ("1215", "755")] {
        activate(&item, x, y).await;
        let reopened = wait("top-right panel", compact);
        position_hint(&reopened);
        xdo(&["windowfocus", &reopened, "windowfocus", &outside]);
        hidden();
    }
    drop(app);
    minimized(binary, &bus, &mut registrations).await;
}
