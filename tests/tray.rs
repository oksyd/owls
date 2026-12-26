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

struct Watcher(mpsc::UnboundedSender<String>);

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    fn register_status_notifier_item(&self, _service: &str, #[zbus(header)] header: Header<'_>) {
        self.0.send(header.sender().unwrap().to_string()).unwrap();
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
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

fn compact() -> Option<String> {
    top_right(360, 498)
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
    tap(253, 470); // Share in the footer opens the hardware card.
    sleep(FRAME);
    tap(193, 74); // Memory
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

    tap(328, 74); // Share options
    tap(316, 119); // Hide BIOS
    tap(95, 247); // User-supplied A-die
    tap(180, 456);
    // Looking up an annotation in another app must not reset the card.
    xdo(&["windowfocus", outside]);
    hidden();
    activate(item, "680", "13").await;
    assert_eq!(wait("sharing draft", compact), window);
    xdo(&["windowfocus", window]);
    let saved_path = wait("copy last PNG path", || {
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
    assert!(!copy_text(window, "A-die (User note)").contains("BIOS"));
    xdo(&["key", "Escape"]);
    sleep(FRAME);
    tap(253, 470);
    sleep(FRAME);
    let fresh = copy_text(window, "BIOS SIM-1");
    assert!(!fresh.contains("A-die") && fresh.contains("Simulated NVIDIA GPU"));
    tap(328, 74);
    tap(235, 158); // Select a different GPU for display only.
    tap(180, 456);
    copy_text(window, "Simulated Intel GPU");
    xdo(&["key", "Escape"]);
    sleep(FRAME);
    assert_eq!(compact().as_deref(), Some(window));
}

fn controls(binary: &Path, window: &str, outside: &str) {
    let tap = |x, y| click(window, x, y);
    tap(303, 27); // Pin
    xdo(&["windowfocus", outside]);
    sleep(FRAME);
    assert_eq!(compact().as_deref(), Some(window));
    xdo(&["windowfocus", window]);
    tap(303, 27);
    // A level gesture in the panel must reach the mock device without
    // opening a second sheet. Undo must issue a fresh, verified change.
    let original = brightness(binary).unwrap();
    tap(189, 278);
    wait("inline brightness", || {
        brightness(binary).filter(|v| *v < original)
    });
    sleep(FRAME);
    tap(305, 424); // Undo in the temporary feedback row.
    wait("undo brightness", || {
        brightness(binary).filter(|v| *v == original)
    });
    sleep(FRAME);
    let unchanged = || {
        assert_eq!(compact().as_deref(), Some(window));
        assert_eq!(mode(binary).as_deref(), Some("balanced"));
    };
    tap(65, 77); // Preview Quiet without applying it.
    sleep(FRAME);
    unchanged();
    xdo(&["key", "Escape"]);
    unchanged();
    tap(65, 77);
    sleep(FRAME);
    // Tab must focus Cancel in the review sheet, not the page underneath.
    xdo(&["key", "Tab", "key", "Return"]);
    unchanged();
    tap(65, 77);
    sleep(FRAME);
    tap(246, 498 - 40);
    wait("quiet mode", || mode(binary).filter(|mode| mode == "quiet"));
    assert_eq!(compact().as_deref(), Some(window));
    directory(window, 498, 594);
    xdo(&["key", "Escape"]);
    hidden();
}

fn directory(window: &str, height: u32, expanded: u32) {
    click(window, 180, height - 25); // All tools
    assert_eq!(top_right(360, height).as_deref(), Some(window));
    click(window, 272, 25); // Expand in place.
    assert_eq!(
        wait("expanded directory", || top_right(520, expanded)),
        window
    );
    assert_eq!(xdo(&["search", "--name", "^Owls$"]), window);
    xdo(&["windowfocus", window, "key", "Escape"]);
    assert_eq!(wait("compact home", || top_right(360, height)), window);
}

async fn minimized(
    binary: &Path,
    bus: &Connection,
    registrations: &mut mpsc::UnboundedReceiver<String>,
) {
    let config = PathBuf::from(env::var_os("XDG_CONFIG_HOME").unwrap()).join("owls");
    fs::create_dir_all(&config).unwrap();
    work_area(407);
    // Stop at CONNECT, before the updater can establish TLS or reach GitHub.
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = proxy.local_addr().unwrap();
    fs::write(config.join("config.toml"), format!(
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
    let small = wait("minimized activation", || top_right(360, 387));
    position_hint(&small);
    directory(&small, 387, 387);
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

    // Without a tray, losing focus must leave the panel accessible.
    let mut standalone = Running::start(binary, &["ui"]);
    let window = wait("standalone panel", compact);
    position_hint(&window);
    xdo(&["windowfocus", &window, "windowfocus", &outside]);
    sleep(FRAME);
    assert_eq!(compact(), Some(window.clone()));
    xdo(&["windowfocus", &window, "key", "Escape"]);
    assert!(wait("standalone exit", || standalone.0.try_wait().unwrap()).success());

    let (sender, mut registrations) = mpsc::unbounded_channel();
    let bus = zbus::connection::Builder::session()
        .unwrap()
        .name("org.kde.StatusNotifierWatcher")
        .unwrap()
        .serve_at("/StatusNotifierWatcher", Watcher(sender))
        .unwrap()
        .build()
        .await
        .unwrap();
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
    position_hint(&first);
    xdo(&["windowfocus", &first]);
    share_specs(&first, &outside, &item).await;
    controls(binary, &first, &outside);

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
