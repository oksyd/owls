//! Tray-only export. The service never receives clipboard data, file names or annotations.
use super::{
    App, Flyout,
    card::{self, Card},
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

#[derive(Default)]
pub(super) struct Session {
    current: RefCell<Option<Arc<Request>>>,
    rendering: Cell<bool>,
    pixels: RefCell<Option<Arc<Pixmap>>>,
    // X11 must keep the clipboard owner alive after the flyout is hidden.
    clipboard: RefCell<Option<Clipboard>>,
}

impl Session {
    pub(super) fn clear(&self, ui: &Flyout) {
        if self.current.take().is_some() {
            self.pixels.take();
            ui.set_share_picture(Default::default());
            ui.set_share_status(Default::default());
            ui.set_share_saved(Default::default());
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
            card: Card::from_ui(ui, snapshot),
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
        if ui.get_exporting() {
            return;
        }
        let Some(request) = self.current.borrow().clone() else {
            return;
        };
        let pixels = self.pixels.borrow().clone();
        if action != "text" && pixels.is_none() {
            return;
        }
        let task = request.clone();
        let mut clipboard = self.clipboard.take();
        let action = action.to_owned();
        let job = app.runtime.spawn_blocking(move || {
            let mut saved = None;
            let status = if action == "save" {
                saved =
                    pictures().and_then(|dir| save(&dir, task.card.memory, pixels.as_ref()?).ok());
                if saved.is_some() {
                    "saved"
                } else {
                    "save-error"
                }
            } else {
                if clipboard.is_none() {
                    clipboard = Clipboard::new().ok();
                }
                match clipboard.as_mut() {
                    Some(c) if action == "text" => {
                        if c.set_text(task.card.text()).is_ok() {
                            "text"
                        } else {
                            "copy-error"
                        }
                    }
                    Some(c) if action == "image" => {
                        let p = pixels.as_ref().unwrap();
                        let image = ImageData {
                            width: p.width() as usize,
                            height: p.height() as usize,
                            bytes: p.data().into(),
                        };
                        if c.set_image(image).is_ok() {
                            "image"
                        } else {
                            "copy-error"
                        }
                    }
                    _ => "copy-error",
                }
            };
            (clipboard, status, saved)
        });
        ui.set_exporting(true);
        let weak = ui.as_weak();
        let state = self.clone();
        if slint::spawn_local(async move {
            let result = job.await;
            let Some(ui) = weak.upgrade() else { return };
            ui.set_exporting(false);
            let Ok((clipboard, status, saved)) = result else {
                if state.matches(&request) {
                    ui.set_share_status("copy-error".into());
                }
                return;
            };
            state.clipboard.replace(clipboard);
            if !state.matches(&request) {
                return;
            }
            if let Some(path) = saved {
                ui.set_share_saved(path.to_string_lossy().as_ref().into());
            }
            ui.set_share_status(status.into());
        })
        .is_err()
        {
            ui.set_exporting(false);
        }
    }
}

fn pictures() -> Option<PathBuf> {
    dirs::picture_dir()
        .or_else(|| dirs::home_dir().map(|p| p.join("Pictures")))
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
        let Some(ui) = app.ui.upgrade().filter(|ui| ui.get_page() == "share") else {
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
        assert!(
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("Owls-Memory-")
        );
        let readback = Pixmap::load_png(path).unwrap();
        assert_eq!(readback.data(), pixels.data());
    }
}
