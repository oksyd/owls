//! Tray-only export. The service never receives clipboard data, file names or annotations.
use super::{
    App, Flyout, ProfileField, Snapshot,
    card::{self, Card, Specs},
};
use arboard::{Clipboard, ImageData};
use slint::{ComponentHandle, ModelRc, Timer, TimerMode};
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

enum CardExport {
    Saving,
    Copying,
    Finished(Result<Receipt, &'static str>),
}

enum Origin {
    Card(Arc<Request>),
    Profile {
        fields: ModelRc<ProfileField>,
        revision: i32,
    },
}

impl Origin {
    fn profile(ui: &Flyout) -> Self {
        Self::Profile {
            fields: ui.get_profile_fields(),
            revision: ui.get_edit_revision(),
        }
    }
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
    profile_feedback: Timer,
    // Back may release the preview before the worker finishes. Only the
    // originating card can consume the result, even after a resize.
    transfer: RefCell<Option<(Arc<Request>, CardExport)>>,
    // A copied path must identify a PNG with exactly the visible content.
    // Never send the user's home directory into the presentation.
    saved: RefCell<Option<(Arc<Request>, PathBuf)>>,
}

impl Session {
    pub(super) fn has_draft(&self, ui: &Flyout) -> bool {
        let options = ui.get_share_options();
        !options.die.is_empty() || !options.vendor.is_empty()
    }

    // Freeze specs during routine polls. An explicit rescan or a new
    // connection refreshes the source without resetting card options.
    pub(super) fn recapture(&self, snapshot: &Snapshot) {
        if let Some(specs) = self.specs.borrow_mut().as_mut() {
            *specs = Specs::capture(snapshot);
        }
    }

    // Keep the user's options in memory, but recapture hardware and render
    // a fresh card on return. No previous preview can be exported meanwhile.
    pub(super) fn leave(&self, ui: &Flyout) {
        ui.set_share_editing(false);
        ui.set_share_text_mode(false);
        if self.specs.take().is_some() {
            self.current.take();
            self.pixels.take();
            ui.set_share_picture(Default::default());
            ui.set_share_text(Default::default());
            ui.set_share_has_board(false);
            ui.set_share_has_bios(false);
            ui.set_share_saved(Default::default());
            ui.set_share_status(Default::default());
            ui.set_share_failed(false);
            ui.set_share_adapter(Default::default());
            ui.set_share_next_adapter(Default::default());
        }
    }

    pub(super) fn clear(&self, ui: &Flyout) {
        self.leave(ui);
        self.transfer.take();
        self.saved.take();
        ui.set_share_options(Default::default());
    }

    pub(super) fn export_in_progress(&self) -> bool {
        matches!(
            self.transfer.borrow().as_ref(),
            Some((_, CardExport::Saving | CardExport::Copying))
        )
    }

    fn saved_for(&self, card: &Card) -> Option<PathBuf> {
        self.saved
            .borrow()
            .as_ref()
            .filter(|(request, _)| &request.card == card)
            .map(|(_, path)| path.clone())
    }

    fn begin_card(&self, ui: &Flyout, request: &Arc<Request>, saving: bool) {
        let progress = if saving {
            CardExport::Saving
        } else {
            CardExport::Copying
        };
        self.transfer.replace(Some((request.clone(), progress)));
        self.show_transfer(ui);
    }

    fn show_transfer(&self, ui: &Flyout) {
        let current = self.current.borrow();
        let mut transfer = self.transfer.borrow_mut();
        let Some((request, progress)) = transfer.as_ref() else {
            return;
        };
        if current.as_ref().is_none_or(|r| r.card != request.card) {
            return;
        }
        let status = match progress {
            CardExport::Saving => "saving",
            CardExport::Copying => "copying",
            CardExport::Finished(result) => {
                let status = match result {
                    Ok(Receipt::Saved(path)) => {
                        ui.set_share_saved(file_name(path).into());
                        self.saved.replace(Some((request.clone(), path.clone())));
                        "saved"
                    }
                    Ok(Receipt::Copied(kind)) => *kind,
                    Err("missing") => {
                        self.saved.take();
                        ui.set_share_saved(Default::default());
                        "missing"
                    }
                    Err(error) => *error,
                };
                transfer.take();
                status
            }
        };
        ui.set_share_status(status.into());
    }

    fn matches(&self, request: &Arc<Request>) -> bool {
        self.current
            .borrow()
            .as_ref()
            .is_some_and(|r| Arc::ptr_eq(r, request))
    }

    fn update_preview(&self, ui: &Flyout, request: Request) -> bool {
        let empty = request.card.is_empty();
        let same_card = match self.current.borrow().as_deref() {
            Some(previous) if previous == &request => return false,
            Some(previous) => previous.card == request.card,
            None if empty => return false,
            None => false,
        };
        // Changing the panel size alone never changes the exported pixels.
        // Retain them during a resize, but clear them before any content edit.
        if !same_card {
            self.pixels.take();
            ui.set_share_text(request.card.text().into());
            ui.set_share_saved(
                self.saved_for(&request.card)
                    .as_deref()
                    .map(file_name)
                    .unwrap_or_default()
                    .into(),
            );
            ui.set_share_picture(Default::default());
            ui.set_share_status(Default::default());
        }
        // Clearing the last visible field must also retire any pending
        // render and leave no source for clipboard or file actions.
        self.current.replace((!empty).then(|| Arc::new(request)));
        self.show_transfer(ui);
        ui.set_share_failed(false);
        !empty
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
        if !self.update_preview(ui, request) || self.rendering.replace(true) {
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
                    _ => ui.set_share_failed(state.pixels.borrow().is_none()),
                }
                break;
            }
            state.rendering.set(false);
        })
        .is_err()
        {
            self.rendering.set(false);
            ui.set_share_failed(self.pixels.borrow().is_none());
        }
    }

    fn visible_card(&self, ui: &Flyout) -> Option<Arc<Request>> {
        let request = self.current.borrow().clone()?;
        // An option can change before the deferred render callback. Only
        // authorize the exact card the user is currently previewing.
        let specs = self.specs.borrow();
        (specs.as_ref()?.compose_for(ui) == request.card
            && ui.get_share_text() == request.card.text())
        .then_some(request)
    }

    fn export(self: &Rc<Self>, app: &App, ui: &Flyout, action: &str) {
        if !app.panel_visible()
            || ui.get_modal()
            || ui.get_share_editing()
            || ui.get_busy()
            || ui.get_exporting()
        {
            return;
        }
        let Some(request) = self.visible_card(ui) else {
            self.refresh(app, ui);
            return;
        };
        let export = match (action, self.pixels.borrow().clone()) {
            ("text", _) => Export::Text(request.card.text()),
            ("image", Some(pixels)) => Export::Image(pixels),
            ("folder" | "path", _) => {
                let Some(path) = self.saved_for(&request.card) else {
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
        self.publish(app, ui, Origin::Card(request), export);
    }

    pub(super) fn copy_profile(self: &Rc<Self>, app: &App, ui: &Flyout, text: String) {
        self.publish(app, ui, Origin::profile(ui), Export::Text(text));
    }

    // Both pages share the X11 clipboard owner. Never create a second owner
    // when switching pages, even if the first export is still in progress.
    fn publish(self: &Rc<Self>, app: &App, ui: &Flyout, origin: Origin, export: Export) {
        if ui.get_exporting() {
            return;
        }
        let saving = matches!(export, Export::Save { .. });
        let card = matches!(origin, Origin::Card(_));
        if let Origin::Card(request) = &origin {
            self.begin_card(ui, request, saving);
        } else {
            self.profile_feedback.stop();
            ui.set_profile_copied(false);
            ui.set_validation_error("".into());
        }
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
            state.finish(&ui, origin, result);
        })
        .is_err()
        {
            ui.set_exporting(false);
            if card {
                self.transfer.take();
                ui.set_share_status(if saving { "save-error" } else { "copy-error" }.into());
            } else {
                ui.set_validation_error("clipboard_unavailable".into());
            }
        }
    }

    fn finish(&self, ui: &Flyout, origin: Origin, result: Result<Receipt, &'static str>) {
        match origin {
            Origin::Card(request) => {
                // Switching machines clears the in-flight request. Even an
                // identical public card must not inherit the previous receipt.
                if let Some((pending, state)) = self.transfer.borrow_mut().as_mut()
                    && Arc::ptr_eq(pending, &request)
                {
                    *state = CardExport::Finished(result);
                }
                self.show_transfer(ui);
            }
            Origin::Profile { fields, revision } => {
                // Each editor owns a fresh fields model. Its rows can change
                // in place while the clipboard is busy.
                if ui.get_editor() != "profile"
                    || fields != ui.get_profile_fields()
                    || revision != ui.get_edit_revision()
                {
                    return;
                }
                if !matches!(result, Ok(Receipt::Copied("text"))) {
                    ui.set_validation_error("clipboard_unavailable".into());
                    return;
                }
                ui.set_profile_copied(true);
                let weak = ui.as_weak();
                self.profile_feedback.start(
                    TimerMode::SingleShot,
                    std::time::Duration::from_millis(1600),
                    move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.set_profile_copied(false);
                        }
                    },
                );
            }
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
pub(super) fn check_export_state(ui: &Flyout) {
    let session = Session::default();
    let mut machine = crate::core::Snapshot::default();
    machine.cpu.model = "Example CPU".into();
    machine.motherboard.model = "Private board".into();
    machine.motherboard.bios = "Private-BIOS".into();
    let specs = Specs::capture(&machine);
    let preview = |side| Request {
        card: specs.card(ui),
        side,
    };
    let saved = |request: &Arc<Request>, name: &str| {
        session.finish(
            ui,
            Origin::Card(request.clone()),
            Ok(Receipt::Saved(name.into())),
        );
    };
    assert!(session.update_preview(ui, preview(312)));
    let original = session.current.borrow().clone().unwrap();
    assert!(ui.get_share_text().contains("Private-BIOS"));
    session.specs.replace(Some(Specs::capture(&machine)));
    assert!(session.visible_card(ui).is_some());
    session.begin_card(ui, &original, true);
    assert!(session.update_preview(ui, preview(216)));
    assert_eq!(ui.get_share_status(), "saving");
    saved(&original, "one.png");
    assert_eq!(ui.get_share_saved(), "one.png");
    session.begin_card(ui, &original, false);
    ui.set_share_options(super::ShareOptions {
        essentials: true,
        ..Default::default()
    });
    assert!(session.visible_card(ui).is_none());
    session
        .pixels
        .replace(Some(Arc::new(Pixmap::new(1, 1).unwrap())));
    assert!(session.update_preview(ui, preview(216)));
    assert!(session.pixels.borrow().is_none() && ui.get_share_saved().is_empty());
    assert!(!ui.get_share_text().contains("Private"));
    session.finish(
        ui,
        Origin::Card(original.clone()),
        Ok(Receipt::Copied("image")),
    );
    assert!(ui.get_share_status().is_empty());
    ui.set_share_options(Default::default());
    assert!(session.update_preview(ui, preview(216)));
    assert_eq!(ui.get_share_saved(), "one.png");
    session.begin_card(ui, &original, true);
    ui.set_share_options(super::ShareOptions {
        hide_board: true,
        ..Default::default()
    });
    assert!(session.update_preview(ui, preview(216)));
    assert!(!ui.get_share_text().contains("Private board"));
    assert!(ui.get_share_text().contains("Private-BIOS"));
    saved(&original, "late-board.png");
    assert!(ui.get_share_saved().is_empty());
    ui.set_share_options(super::ShareOptions {
        hide_bios: true,
        ..ui.get_share_options()
    });
    assert!(!session.has_draft(ui));
    assert!(session.update_preview(ui, preview(216)));
    let private = session.current.borrow().clone().unwrap();
    assert_eq!(ui.get_share_text().as_str(), private.card.text());
    assert!(!ui.get_share_text().contains("Private-BIOS"));
    assert!(session.saved_for(&private.card).is_none());
    let mut attached = machine.clone();
    attached.gpu.push(crate::core::Gpu {
        model: "External GPU".into(),
        ..Default::default()
    });
    let recaptured = || Request {
        card: session.specs.borrow().as_ref().unwrap().card(ui),
        side: 216,
    };
    session.recapture(&machine);
    assert!(!session.update_preview(ui, recaptured()));
    session.recapture(&attached);
    assert!(session.visible_card(ui).is_none());
    assert!(session.update_preview(ui, recaptured()));
    assert!(ui.get_share_text().contains("External GPU"));
    assert!(!ui.get_share_text().contains("Private"));
    session.recapture(&machine);
    assert!(session.update_preview(ui, recaptured()));
    assert_eq!(ui.get_share_text().as_str(), private.card.text());
    // Explicit Back releases the image while the worker owns the export.
    // Resume only on a matching card and expose just the base file name.
    session.begin_card(ui, &private, true);
    ui.set_share_text_mode(true);
    session.leave(ui);
    assert!(!ui.get_share_text_mode());
    session.recapture(&attached);
    assert!(session.specs.borrow().is_none());
    assert!(session.export_in_progress());
    saved(&private, "pictures/two.png");
    assert!(!session.export_in_progress());
    assert!(ui.get_share_status().is_empty() && ui.get_share_saved().is_empty());
    assert!(session.update_preview(ui, preview(312)));
    assert_eq!(ui.get_share_saved(), "two.png");
    assert_eq!(ui.get_share_status(), "saved");
    session.specs.replace(Some(Specs::capture(&machine)));
    session.begin_card(ui, &private, false);
    session.leave(ui);
    session.finish(ui, Origin::Card(private.clone()), Err("copy-error"));
    assert!(session.update_preview(ui, preview(216)));
    assert_eq!(ui.get_share_saved(), "two.png");
    assert_eq!(ui.get_share_status(), "copy-error");
    session.begin_card(ui, &private, false);
    session.finish(ui, Origin::Card(private), Err("missing"));
    assert!(ui.get_share_saved().is_empty() && session.saved.borrow().is_none());
    let blank = Request {
        card: Specs::capture(&Default::default()).card(ui),
        side: 216,
    };
    assert!(!session.update_preview(ui, blank));
    assert!(ui.get_share_text().is_empty() && session.current.borrow().is_none());
    assert!(session.update_preview(ui, preview(216)));
    ui.set_share_options(super::ShareOptions {
        die: "A".into(),
        ..ui.get_share_options()
    });
    session.specs.replace(Some(specs));
    session.leave(ui);
    assert!(session.has_draft(ui));
    assert!(session.specs.borrow().is_none());
    let text = Specs::capture(&machine).card(ui).text();
    assert!(text.contains("A-die") && !text.contains("Private-BIOS"));
    session.clear(ui);
    assert_eq!(ui.get_share_options(), super::ShareOptions::default());

    // A new machine can produce the exact same public card.
    let same_card = || Request {
        card: Specs::capture(&machine).card(ui),
        side: 216,
    };
    session.specs.replace(Some(Specs::capture(&machine)));
    assert!(session.update_preview(ui, same_card()));
    session.begin_card(ui, &original, true);
    session.clear(ui);
    session.specs.replace(Some(Specs::capture(&machine)));
    assert!(session.update_preview(ui, same_card()));
    saved(&original, "other-machine.png");
    assert!(!session.export_in_progress());
    assert!(ui.get_share_saved().is_empty() && ui.get_share_status().is_empty());
    session.clear(ui);

    ui.set_editor("profile".into());
    ui.set_profile_fields(super::model([ProfileField::default()]));
    let stale = Origin::Profile {
        fields: ui.get_profile_fields(),
        revision: ui.get_edit_revision() - 1,
    };
    session.finish(ui, stale, Ok(Receipt::Copied("text")));
    assert!(!ui.get_profile_copied());
    let closed = Origin::profile(ui);
    ui.set_profile_fields(super::model([ProfileField::default()]));
    session.finish(ui, closed, Err("copy-error"));
    assert!(ui.get_validation_error().is_empty());
    session.finish(ui, Origin::profile(ui), Ok(Receipt::Copied("text")));
    assert!(ui.get_profile_copied());
    ui.set_profile_copied(false);
    ui.set_profile_fields(Default::default());
    ui.set_editor(Default::default());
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
