//! Navigation stays inside the flyout. History stores only display state,
//! never commands, approvals or copies of the hardware snapshot.
use super::{App, Flyout, Target, ToolChoice, refresh_login, view};
use slint::SharedString;
use std::rc::Rc;

const MAX_HISTORY: usize = 32;

#[derive(Default)]
pub(super) struct Location {
    page: SharedString,
    target: Target,
    offset: f32,
    query: SharedString,
    choice: ToolChoice,
}

impl Location {
    fn current(ui: &Flyout) -> Self {
        let pending = ui.get_resume_offset();
        Self {
            page: ui.get_page(),
            target: ui.get_target(),
            // A recovery panel is shorter than the controls it replaces.
            // Visiting Settings before reconnecting must keep their position.
            offset: if pending > 0. {
                pending
            } else {
                ui.get_scroll_offset()
            },
            query: ui.get_tool_query(),
            choice: ui.get_tool_choice(),
        }
    }

    fn visit(self, trail: &mut Vec<Self>, page: SharedString, target: Target) -> (Self, bool) {
        let matches = |at: &Self| at.page == page && at.target == target;
        let last_search = trail.iter().rposition(|at| at.page == "all");
        if self.page == "all" {
            // Only fold consecutive repeats. An intervening search may
            // represent a different device even with the same query.
            if let Some(index) = last_search
                && trail[index].query == self.query
                && trail.get(index + 1).is_some_and(matches)
            {
                trail.truncate(index);
            }
        } else if page != "all"
            && let Some(index) = trail.iter().rposition(matches)
            && last_search.is_none_or(|search| search < index)
        {
            // Following a link to an ancestor (Updates → Settings) is a
            // return, not another trip around the same pages.
            let mut previous = trail.remove(index);
            trail.truncate(index);
            if !target.kind.is_empty() {
                previous.offset = 0.;
            }
            return (previous, true);
        }
        if trail.len() >= MAX_HISTORY {
            trail.remove(0);
        }
        trail.push(self);
        (
            Self {
                page,
                target,
                ..Default::default()
            },
            false,
        )
    }
}

impl App {
    // The tray menu explicitly requests the home page. A locked panel
    // instead resumes its current task, including unsaved input.
    pub(super) fn quick_controls(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        if !self.panel_visible() || ui.get_lock_navigation() || self.updater.replacing.get() {
            return;
        }
        ui.invoke_reset_home();
        if ui.get_page() != "overview" {
            self.display_location(
                &ui,
                Location {
                    page: "overview".into(),
                    ..Default::default()
                },
                true,
            );
        }
    }

    pub(super) fn visit(self: &Rc<Self>, page: SharedString, target: Target) {
        let Some(ui) = self.ui.upgrade() else { return };
        if self.dialog()
            || ui.get_busy()
            || (!ui.get_online()
                && page != "all"
                && page != "overview"
                && !super::directory::LOCAL.contains(&page.as_str()))
        {
            return;
        }
        if ui.get_page() == page && ui.get_target() == target {
            if !target.kind.is_empty() {
                ui.set_resume_offset(0.);
                ui.invoke_resume_scroll();
            }
            return;
        }
        let (to, returning) =
            Location::current(&ui).visit(&mut self.trail.borrow_mut(), page, target);
        self.display_location(&ui, to, returning);
    }

    fn display_location(self: &Rc<Self>, ui: &Flyout, to: Location, returning: bool) {
        if to.page == "settings" {
            refresh_login(ui);
        }
        self.feedback.stop();
        ui.set_message("".into());
        ui.set_target(to.target);
        ui.set_tool_query(to.query);
        ui.set_tool_choice(to.choice);
        ui.set_returning(returning);
        let same_page = ui.get_page() == to.page;
        ui.set_resume_offset(to.offset);
        ui.set_page(to.page);
        self.paint();
        // Moving between two batteries does not fire the page change.
        if same_page {
            ui.invoke_resume_scroll();
        }
        self.schedule();
    }

    fn back(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        if self.dialog() || ui.get_cancellable() {
            self.answer(false);
        } else if ui.get_page() == "share" && ui.get_share_editing() {
            ui.set_share_editing(false);
        } else if ui.get_page() == "overview" {
            self.dismiss_panel(false);
        } else if !ui.get_busy() {
            let previous = self.trail.borrow_mut().pop().unwrap_or_else(|| Location {
                page: "overview".into(),
                ..Default::default()
            });
            self.display_location(&ui, previous, true);
        }
    }
}

pub(super) fn bind(app: &Rc<App>, ui: &Flyout) {
    let a = app.clone();
    ui.on_navigate(move |page| a.visit(page, Target::default()));
    let a = app.clone();
    ui.on_locate(move |kind, device| {
        a.visit(view::target_page(&kind).into(), Target { kind, device });
    });
    let a = app.clone();
    ui.on_back(move || a.back());
}

#[test]
fn switching_between_packs_keeps_the_intermediate_search() {
    let mut trail = Vec::new();
    let mut current = Location::default();
    for device in ["BAT0", "BAT1", "BAT0", "BAT0"] {
        let (mut search, _) = current.visit(&mut trail, "all".into(), Target::default());
        search.query = "battery".into();
        let target = Target {
            kind: "battery_charge_limit".into(),
            device: device.into(),
        };
        current = search.visit(&mut trail, "battery".into(), target).0;
    }
    assert_eq!(trail.len(), 6);
    assert_eq!(trail.pop().unwrap().query, "battery");
    assert_eq!(trail.pop().unwrap().target.device, "BAT1");
}

#[test]
fn distinct_searches_to_one_tool_retain_the_recent_return_paths() {
    let mut trail = Vec::new();
    let mut current = Location {
        page: "overview".into(),
        ..Default::default()
    };
    for index in 0..=MAX_HISTORY {
        let (mut search, _) = current.visit(&mut trail, "all".into(), Target::default());
        search.query = format!("display {index}").into();
        current = search
            .visit(&mut trail, "display".into(), Target::default())
            .0;
    }
    assert_eq!(trail.len(), MAX_HISTORY);
    for index in (0..=MAX_HISTORY).rev().take(MAX_HISTORY / 2) {
        let search = trail.pop().unwrap();
        assert_eq!(search.page, "all");
        assert_eq!(search.query.as_str(), format!("display {index}"));
        assert_eq!(trail.pop().unwrap().page, "display");
    }
}
