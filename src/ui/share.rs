//! Tray-only export. The service never receives clipboard data, file names or annotations.
use super::{
    App, Flyout,
    card::{self, Card, Specs},
};
use arboard::{Clipboard, ImageData};
use slint::ComponentHandle;
use std::{
    cell::{Cell, RefCell},
    io::{self, Write},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
use tiny_skia::Pixmap;

#[derive(PartialEq, Eq)]
struct Request {
    card: Card,
    side: u32,
}

enum Export {
    Text(String),
    Image(Arc<Pixmap>),
    Path(PathBuf),
    Save { memory: bool, pixels: Arc<Pixmap> },
}

enum Receipt {
    Saved(PathBuf),
    Copied(&'static str),
}

impl Export {
    fn run(self, owner: &mut Option<Clipboard>) -> Result<Receipt, &'static str> {
        let (result, kind) = match self {
            Self::Save { memory, pixels } => {
                let dir = pictures().ok_or("save-error")?;
                return save(&dir, memory, &pixels).map(Receipt::Saved).map_err(
                    |error| match error.kind() {
                        io::ErrorKind::StorageFull => "save-full",
                        io::ErrorKind::PermissionDenied => "save-denied",
                        _ => "save-error",
                    },
                );
            }
            Self::Text(text) => (clipboard(owner)?.set_text(text), "text"),
            Self::Path(path) => {
                if !path.is_file() {
                    return Err("missing");
                }
                let text = path.to_str().ok_or("path-error")?;
                (clipboard(owner)?.set_text(text), "path")
            }
            Self::Image(p) => (
                clipboard(owner)?.set_image(ImageData {
                    width: p.width() as usize,
                    height: p.height() as usize,
                    bytes: p.data().into(),
                }),
                "image",
            ),
        };
        result
            .map(|()| Receipt::Copied(kind))
            .map_err(|_| "copy-error")
    }
}

fn clipboard(owner: &mut Option<Clipboard>) -> Result<&mut Clipboard, &'static str> {
    if owner.is_none() {
        *owner = Clipboard::new().ok();
    }
    owner.as_mut().ok_or("copy-error")
}

#[derive(Default)]
pub(super) struct Session {
    specs: RefCell<Option<Specs>>,
    current: RefCell<Option<Arc<Request>>>,
    rendering: Cell<bool>,
    pixels: RefCell<Option<Arc<Pixmap>>>,
    // X11 must keep the clipboard owner alive after the flyout is hidden.
    clipboard: RefCell<Option<Clipboard>>,
    // This receipt belongs to the running application, not to a specific
    // preview. Never send the user's home directory into the presentation.
    saved: RefCell<Option<PathBuf>>,
}

impl Session {
    pub(super) fn has_draft(&self, ui: &Flyout) -> bool {
        if ui.get_page() != "share" {
            return false;
        }
        let options = ui.get_share_options();
        options.hide_bios
            || !options.gpu.is_empty()
            || !options.die.is_empty()
            || !options.vendor.is_empty()
    }

    pub(super) fn clear(&self, ui: &Flyout) {
        ui.set_share_editing(false);
        if self.specs.take().is_some() {
            self.current.take();
            self.pixels.take();
            ui.set_share_picture(Default::default());
            ui.set_share_status(Default::default());
            ui.set_share_failed(false);
            ui.set_share_adapter(Default::default());
            ui.set_share_next_adapter(Default::default());
            ui.set_share_options(Default::default());
        }
    }

    fn matches(&self, request: &Arc<Request>) -> bool {
        self.current
            .borrow()
            .as_ref()
            .is_some_and(|r| Arc::ptr_eq(r, request))
    }

    pub(super) fn refresh(self: &Rc<Self>, app: &App, ui: &Flyout) {
        let snapshot = app.snapshot.borrow();
        let Some(snapshot) = snapshot.as_ref() else {
            return;
        };
        let request = Request {
            card: self
                .specs
                .borrow_mut()
                .get_or_insert_with(|| Specs::capture(snapshot))
                .card(ui),
            side: (ui.get_share_size() * ui.window().scale_factor()).round() as u32,
        };
        if self.current.borrow().as_deref() == Some(&request) {
            return;
        }
        self.current.replace(Some(Arc::new(request)));
        self.pixels.take();
        ui.set_share_picture(Default::default());
        ui.set_share_status(Default::default());
        ui.set_share_failed(false);
        if self.rendering.replace(true) {
            return;
        }
        let state = self.clone();
        let handle = app.runtime.clone();
        let weak = ui.as_weak();
        // Coalesce changes while rasterizing. An old result must never replace
        // a new selection, especially after hiding the BIOS version.
        if slint::spawn_local(async move {
            loop {
                let Some(request) = state.current.borrow().clone() else {
                    break;
                };
                let task = request.clone();
                let result = handle
                    .spawn_blocking(move || task.card.render(task.side))
                    .await;
                if !state.matches(&request) {
                    continue;
                }
                let Some(ui) = weak.upgrade() else { break };
                match result {
                    Ok(Ok((full, preview))) => {
                        state.pixels.replace(Some(Arc::new(full)));
                        ui.set_share_picture(card::preview(&preview));
                    }
                    _ => ui.set_share_failed(true),
                }
                break;
            }
            state.rendering.set(false);
        })
        .is_err()
        {
            self.rendering.set(false);
            ui.set_share_failed(true);
        }
    }

    fn export(self: &Rc<Self>, app: &App, ui: &Flyout, action: &str) {
        let Some(request) = self.current.borrow().clone() else {
            return;
        };
        let export = match (action, self.pixels.borrow().clone()) {
            ("text", _) => Export::Text(request.card.text()),
            ("image", Some(pixels)) => Export::Image(pixels),
            ("folder" | "path", _) => {
                let Some(path) = self.saved.borrow().clone() else {
                    return;
                };
                if action == "folder" {
                    open_folder(ui, path);
                    return;
                }
                Export::Path(path)
            }
            ("save", Some(pixels)) => Export::Save {
                memory: request.card.memory,
                pixels,
            },
            _ => return,
        };
        self.publish(app, ui, Some(request), export);
    }

    pub(super) fn copy_profile(self: &Rc<Self>, app: &App, ui: &Flyout, text: String) {
        ui.set_validation_error("".into());
        self.publish(app, ui, None, Export::Text(text));
    }

    // Both pages share the X11 clipboard owner. Never create a second owner
    // when switching pages, even if the first export is still in progress.
    fn publish(
        self: &Rc<Self>,
        app: &App,
        ui: &Flyout,
        request: Option<Arc<Request>>,
        export: Export,
    ) {
        if ui.get_exporting() {
            return;
        }
        let saving = matches!(export, Export::Save { .. });
        let mut clipboard = if saving { None } else { self.clipboard.take() };
        let job = app.runtime.spawn_blocking(move || {
            let result = export.run(&mut clipboard);
            (clipboard, result)
        });
        ui.set_exporting(true);
        let weak = ui.as_weak();
        let state = self.clone();
        if slint::spawn_local(async move {
            let error = if saving { "save-error" } else { "copy-error" };
            let (clipboard, result) = job.await.unwrap_or((None, Err(error)));
            if !saving {
                state.clipboard.replace(clipboard);
            }
            let Some(ui) = weak.upgrade() else { return };
            ui.set_exporting(false);
            let status = match result {
                Ok(Receipt::Saved(path)) => {
                    ui.set_share_saved(file_name(&path).into());
                    state.saved.replace(Some(path));
                    "saved"
                }
                Ok(Receipt::Copied(kind)) => kind,
                Err(error) => error,
            };
            let Some(request) = request else {
                if ui.get_editor() == "profile" {
                    if status == "text" {
                        ui.set_profile_copied(true);
                        slint::Timer::single_shot(
                            std::time::Duration::from_millis(1600),
                            move || {
                                if let Some(ui) = weak.upgrade() {
                                    ui.set_profile_copied(false);
                                }
                            },
                        );
                    } else {
                        ui.set_validation_error("clipboard_unavailable".into());
                    }
                }
                return;
            };
            if state.matches(&request) {
                ui.set_share_status(status.into());
            }
        })
        .is_err()
        {
            ui.set_exporting(false);
            ui.set_share_status(if saving { "save-error" } else { "copy-error" }.into());
        }
    }
}

fn file_name(path: &Path) -> &str {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
}

fn open_folder(ui: &Flyout, path: PathBuf) {
    let weak = ui.as_weak();
    // xdg-open can wait for the file manager to exit. Keep it independent
    // of both the clipboard worker and the runtime's shutdown.
    std::thread::spawn(move || {
        if path
            .parent()
            .is_some_and(|dir| dir.is_dir() && launch_folder(dir))
        {
            return;
        }
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if ui.get_page() == "share" && ui.get_share_saved() == file_name(&path) {
                ui.set_share_status("folder-error".into());
            }
        });
    });
}

#[cfg(target_os = "linux")]
fn launch_folder(dir: &Path) -> bool {
    use std::process::{Command, Stdio};

    Command::new("/usr/bin/xdg-open")
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(windows)]
fn launch_folder(dir: &Path) -> bool {
    use windows::{
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
        core::{HSTRING, w},
    };
    // SAFETY: the directory is provided directly to the shell. No command
    // string is parsed and both wide strings live for the entire call.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("explore"),
            &HSTRING::from(dir),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    result.0 as isize > 32
}

fn pictures() -> Option<PathBuf> {
    dirs::picture_dir()
        .or_else(|| dirs::home_dir().map(|p| p.join("Pictures")))
        .filter(|dir| dir.is_absolute())
        .map(|p| p.join("Owls"))
}

fn save(dir: &Path, memory: bool, pixels: &Pixmap) -> io::Result<PathBuf> {
    let png = pixels.encode_png().map_err(io::Error::other)?;
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&png)?;
    file.flush()?;
    let kind = if memory { "Memory" } else { "System" };
    let path = dir.join(format!("Owls-{kind}-{}.png", crate::core::now_ms()));
    file.persist_noclobber(&path)?;
    Ok(path)
}

pub(super) fn bind(app: &Rc<App>, ui: &Flyout) {
    let app = app.clone();
    ui.on_share_action(move |action| {
        let Some(ui) = app
            .ui
            .upgrade()
            .filter(|ui| ui.get_page() == "share" && ui.get_online())
        else {
            return;
        };
        if action == "retry" && ui.get_share_failed() {
            app.share.current.take();
            app.share.refresh(&app, &ui);
        } else if action == "refresh" {
            app.share.refresh(&app, &ui);
        } else {
            app.share.export(&app, &ui, &action);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_png_roundtrips_inside_the_selected_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("Owls");
        let mut pixels = Pixmap::new(1200, 1200).unwrap();
        pixels.fill(tiny_skia::Color::WHITE);
        let path = save(&dir, true, &pixels).unwrap();
        assert_eq!(path.parent(), Some(dir.as_path()));
        assert!(file_name(&path).starts_with("Owls-Memory-"));
        assert_eq!(dir.join(file_name(&path)), path);
        let readback = Pixmap::load_png(path).unwrap();
        assert_eq!(readback.data(), pixels.data());
    }

    #[test]
    fn copying_a_deleted_file_path_leaves_the_clipboard_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut clipboard = None;
        let export = Export::Path(dir.path().join("gone.png"));
        assert!(matches!(export.run(&mut clipboard), Err("missing")));
        assert!(clipboard.is_none());
    }
}
