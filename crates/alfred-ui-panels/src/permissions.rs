//! PermissionsPanel: one row for each thing the user has to allow. PermissionNotice: one small card
//! at the start when something important is missing.
use std::sync::{Arc, mpsc};

use alfred_core::bus::{Event, EventKind, Subscription};
use alfred_core::platform::{Grant, Perm, Platform};
use alfred_core::{Core, Res, Value};
use alfred_ui_kit::{Overlay, primary_button, theme};
use egui::{Align, Align2, Button, Context, Label, Layout, Order, Rect, RichText, ScrollArea, Ui, vec2};

use crate::{area, dim, heading, is_open, keep_order, layer, panel, question_open, toasts};

/// While the panel is open and the window active.
pub(crate) const EVERY_S: f64 = 2.0;
const SCROLLS: u8 = 3;
/// Worth a word at the start: common requests need them. Camera and other apps can wait.
pub(crate) const IMPORTANT: [Perm; 4] = [Perm::Accessibility, Perm::Screen, Perm::Microphone, Perm::Browser];
/// Config: the missing permissions the user has seen and waved away, as `state()` writes them.
const DISMISSED: &str = "permission_notice_dismissed";
pub(crate) const NO_ROWS: &str = if cfg!(windows) {
    "Windows asks for nothing here. If Alfred cannot hear you, open Windows Settings, Privacy, Microphone, and let \
     desktop apps use it."
} else {
    "This system asks for no permissions."
};
const REPAIR: &str = "Repair removes the entry macOS holds for Alfred. The switch goes off, and you turn it on \
                      once more.";

fn status(which: Perm, grant: Grant) -> &'static str {
    match (grant, which) {
        (Grant::Granted, _) => "Working.",
        (Grant::NotAsked, _) => "Not asked yet.",
        (Grant::Unknown, _) => "Cannot be checked while that app is closed. Ask opens it.",
        (Grant::NotWorking, _) => "On, but it does not work: the picture is blank. Press Repair.",
        (Grant::Denied, Perm::Accessibility) => {
            "Off. If System Settings shows it on, that entry is for an older build: press Repair."
        }
        (Grant::Denied, Perm::Screen) => {
            "Off. If System Settings shows Alfred on, that switch is for an older build: press \
             Repair. Only if you turned it on a moment ago: quit Alfred and open it again."
        }
        (Grant::Denied, Perm::Browser | Perm::Apps) => {
            "Off. At least one app is not allowed. Turn it on in System Settings, or press Repair: that clears \
             Automation for every app Alfred controls, and macOS asks again for each one."
        }
        (Grant::Denied, _) => "Off. Turn it on in System Settings, or press Repair to be asked again.",
    }
}

fn without(which: Perm) -> &'static str {
    match which {
        Perm::Accessibility => {
            "Without it Alfred cannot point at, click or type in other apps, and shortcuts with the right Command \
             key do nothing."
        }
        Perm::Screen => "Without it Alfred cannot see your screen.",
        Perm::Microphone => "Without it Alfred cannot hear you. Typing still works.",
        Perm::Camera => "Without it Alfred cannot look through the camera.",
        Perm::Browser => "Without it Alfred cannot read or use web pages for you.",
        Perm::Apps => "Without it Alfred cannot control music players, dark mode or restart.",
    }
}

/// Whether there is an Ask and a Repair button.
fn offers(which: Perm, grant: Grant) -> (bool, bool) {
    // These two read as off when nobody has asked yet, too.
    let maybe_new = grant == Grant::Denied && matches!(which, Perm::Accessibility | Perm::Screen);
    (matches!(grant, Grant::NotAsked | Grant::Unknown) || maybe_new, grant.is_missing())
}

fn repaired(which: Perm) -> &'static str {
    match which {
        Perm::Accessibility => {
            "The old entry is gone and System Settings is open. Turn Alfred on there (press + if it is missing)."
        }
        Perm::Screen => {
            "The old entry is gone and System Settings is open. Turn Alfred on in the top list (press + and \
             choose Alfred if it is missing), then quit Alfred and open it again."
        }
        Perm::Browser | Perm::Apps => {
            "The old answers for every app Alfred controls are gone. Choose Allow each time macOS asks: now, and \
             when Alfred next uses each of the others."
        }
        _ => "The old answer is gone. Choose Allow when macOS asks.",
    }
}

pub(crate) type Rows = Vec<(Perm, Grant)>;

/// The last test of every permission.
pub(crate) struct Health {
    core: Arc<Core>,
    platform: Arc<dyn Platform>,
    /// None until the first test is done.
    pub rows: Option<Rows>,
    done: (mpsc::Sender<Rows>, mpsc::Receiver<Rows>),
    testing: bool,
    focused: bool,
}
impl Health {
    pub(crate) fn new(core: &Arc<Core>, platform: &Arc<dyn Platform>) -> Self {
        let (core, platform) = (core.clone(), platform.clone());
        Self { core, platform, rows: None, done: mpsc::channel(), testing: false, focused: false }
    }
    pub(crate) fn is_missing(&self, which: Perm) -> bool {
        self.rows.iter().flatten().any(|r| r.0 == which && r.1.is_missing())
    }
    pub(crate) fn test(&mut self, ctx: &Context) {
        if std::mem::replace(&mut self.testing, true) {
            return;
        }
        let (core, platform) = (self.core.clone(), self.platform.clone());
        let (tx, ctx) = (self.done.0.clone(), ctx.clone());
        let job = move || {
            let rows = platform.permissions();
            core.bus.publish(Event::PermissionsTested { rows: rows.clone() });
            let _ = tx.send(rows);
            ctx.request_repaint();
        };
        self.core.workers.spawn("permissions", Box::new(job));
    }
    /// While a panel shows the results. In the background only the first test (`next` is 0) runs: macOS can
    /// leave a test hanging, as on a locked screen, and nobody is there to see it.
    pub fn keep_testing(&mut self, ctx: &Context, next: &mut f64) {
        if *next > 0.0 && !self.focused {
            return; // logic() tests when the window becomes active
        }
        let now = self.core.clock.mono();
        if now >= *next {
            *next = now + EVERY_S;
            self.test(ctx);
        }
        if self.focused {
            ctx.request_repaint_after_secs((*next - now) as f32);
        }
    }
    /// True when there are new results. `shown`: test again each time the window becomes active.
    pub(crate) fn logic(&mut self, ctx: &Context, shown: bool) -> bool {
        let focused = ctx.input(|i| i.focused);
        let came = !std::mem::replace(&mut self.focused, focused) && focused;
        if came && shown {
            self.test(ctx);
        }
        let new = self.done.1.try_iter().last();
        let is_new = new.is_some();
        if is_new {
            (self.rows, self.testing) = (new, false);
        }
        is_new
    }
}

/// The rows with their buttons, for the panel and the guide.
pub(crate) struct PermissionRows {
    core: Arc<Core>,
    ctx: Context,
    pub health: Health,
    /// What a button did: the sentence to show.
    done: (mpsc::Sender<String>, mpsc::Receiver<String>),
    /// The row something failed for, and the passes left that scroll to it: the first ones do not know
    /// the height of the list yet.
    row: Option<Perm>,
    scroll: u8,
    note: String,
    /// A question of macOS may be waiting for its answer.
    busy: bool,
    next: f64,
}
impl PermissionRows {
    pub(crate) fn new(core: &Arc<Core>, platform: &Arc<dyn Platform>) -> Self {
        Self {
            core: core.clone(),
            ctx: Context::default(),
            health: Health::new(core, platform),
            done: mpsc::channel(),
            row: None,
            scroll: 0,
            note: String::new(),
            busy: false,
            next: 0.0,
        }
    }
    /// They come into view: test at once, and scroll to `row`.
    pub(crate) fn open(&mut self, row: Option<Perm>) {
        (self.row, self.scroll, self.next) = (row, SCROLLS, 0.0);
        self.note.clear();
    }
    pub(crate) fn logic(&mut self, ctx: &Context, shown: bool) {
        self.ctx = ctx.clone();
        if let Some(note) = self.done.1.try_iter().last() {
            (self.note, self.busy, self.next) = (note, false, 0.0);
        }
        self.health.logic(ctx, shown);
        if shown {
            self.health.keep_testing(ctx, &mut self.next);
        }
    }
    /// At most `height` points; infinite: all there is.
    pub(crate) fn list(&mut self, ui: &mut Ui, height: f32) {
        let rows = self.health.rows.clone();
        let note = match &rows {
            None => "Checking.",
            Some(rows) if rows.is_empty() => NO_ROWS,
            Some(rows) if self.note.is_empty() && rows.iter().any(|r| r.1.is_missing()) => REPAIR,
            _ => &self.note,
        };
        if !note.is_empty() {
            ui.add(Label::new(RichText::new(note).color(theme::TEXT)).wrap());
        }
        let list = ScrollArea::vertical().id_salt("permissions").auto_shrink([false, height.is_finite()]);
        list.max_height(height).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            for (which, grant) in rows.iter().flatten() {
                let row = ui.scope(|ui| self.row(ui, *which, *grant)).response;
                if self.scroll > 0 && self.row == Some(*which) {
                    row.scroll_to_me(None);
                }
            }
        });
        if self.scroll > 0 && rows.is_some() && !ui.is_sizing_pass() {
            self.scroll -= 1;
            ui.ctx().request_repaint();
        }
    }
    /// Runs `job` on a worker; afterwards `said` or what went wrong is shown.
    fn act(&mut self, said: &'static str, job: impl FnOnce(&dyn Platform) -> Res<()> + Send + 'static) {
        self.busy = true;
        let (platform, tx, ctx) = (self.health.platform.clone(), self.done.0.clone(), self.ctx.clone());
        let run = move || {
            let _ = tx.send(job(&*platform).err().map_or(said.into(), |e| e.say));
            ctx.request_repaint();
        };
        self.core.workers.spawn("permission", Box::new(run));
    }
    fn row(&mut self, ui: &mut Ui, which: Perm, grant: Grant) {
        let name = which.label();
        let font = if self.row == Some(which) { theme::bold(theme::BODY) } else { theme::font(theme::BODY) };
        ui.label(RichText::new(name).font(font).color(theme::TEXT_BRIGHT));
        ui.add(Label::new(RichText::new(status(which, grant)).color(theme::TEXT)).wrap());
        ui.add(Label::new(dim(without(which))).wrap());
        let (ask, repair) = offers(which, grant);
        ui.horizontal(|ui| {
            let mut button = |text: &str, enabled| {
                let button = ui.add_enabled(enabled, Button::new(text));
                let label = format!("{text}: {name}");
                ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(label));
                button.clicked()
            };
            if ask && button("Ask", !self.busy) {
                self.act("", move |p| p.ask_permission(which));
            }
            if repair && button("Repair", !self.busy) {
                self.act(repaired(which), move |p| p.repair_permission(which));
            }
            if button("Open Settings", true) {
                self.act("", move |p| p.permission_settings(which));
            }
        });
        ui.add_space(8.0);
    }
}

pub struct PermissionsPanel {
    core: Arc<Core>,
    rx: mpsc::Receiver<Event>,
    _sub: Subscription,
    layer: egui::LayerId,
    rows: PermissionRows,
    open: bool,
    /// A question lies over it and gets Esc.
    covered: bool,
    frosted: bool,
}
impl PermissionsPanel {
    pub fn new(core: &Arc<Core>, platform: &Arc<dyn Platform>) -> Self {
        let (rx, _sub) = core.bus.channel(&[EventKind::OpenPermissions]);
        Self {
            core: core.clone(),
            rx,
            _sub,
            layer: layer(Order::Middle, "permissions"),
            rows: PermissionRows::new(core, platform),
            open: false,
            covered: false,
            frosted: true,
        }
    }
}
impl Overlay for PermissionsPanel {
    fn logic(&mut self, ctx: &Context) {
        for event in self.rx.try_iter() {
            if let Event::OpenPermissions { row } = event {
                self.open = true;
                self.rows.open(row);
                self.frosted = self.core.config.flag("ui_frosted");
            }
        }
        self.rows.logic(ctx, self.open);
        keep_order(ctx, self.layer, self.open);
        self.covered = question_open(ctx);
    }
    fn visible(&self) -> bool {
        self.open
    }
    fn show(&mut self, ui: &mut Ui, within: Rect) {
        let width = (within.width() - 40.0).min(560.0);
        let height = (within.height() - 40.0).min(680.0);
        area(self.layer, "Permissions", within)
            .role(egui::Role::Dialog)
            .pivot(Align2::CENTER_CENTER)
            .fixed_pos(within.center())
            .show(ui.ctx(), |ui| {
                panel(ui, self.frosted, width, |ui| {
                    ui.set_height((height - 30.0).max(1.0));
                    ui.horizontal(|ui| {
                        ui.label(heading("Permissions"));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Close").clicked() {
                                self.open = false;
                            }
                        });
                    });
                    self.rows.list(ui, f32::INFINITY);
                });
            });
    }
    fn wants_escape(&self) -> bool {
        self.open && !self.covered
    }
    fn on_escape(&mut self) {
        self.open = false;
    }
}

pub struct PermissionNotice {
    core: Arc<Core>,
    rx: mpsc::Receiver<Event>,
    _sub: Subscription,
    layer: egui::LayerId,
    health: Health,
    started: bool,
    missing: Vec<(Perm, Grant)>,
    shown: bool,
    /// The guide is open and asks for the same.
    aside: bool,
}
impl PermissionNotice {
    pub fn new(core: &Arc<Core>, platform: &Arc<dyn Platform>) -> Self {
        let (rx, _sub) = core.bus.channel(&[EventKind::OpenPermissions]);
        Self {
            core: core.clone(),
            rx,
            _sub,
            layer: layer(Order::Middle, "permission notice"),
            health: Health::new(core, platform),
            started: false,
            missing: vec![],
            shown: false,
            aside: false,
        }
    }
    /// One text for each missing permission and how it is missing.
    fn state(&self) -> Vec<Value> {
        self.missing.iter().map(|(p, g)| format!("{p:?} {g:?}").into()).collect()
    }
    fn dismissed(&self) -> Vec<Value> {
        self.core.config.get(DISMISSED).as_array().cloned().unwrap_or_default()
    }
    fn remember(&self, dismissed: Vec<Value>) {
        let config = self.core.config.clone();
        let job = move || {
            if let Err(e) = config.set(DISMISSED, dismissed.into()) {
                log::warn!("permissions.dismissal_not_saved {e}");
            }
        };
        self.core.workers.spawn("save-settings", Box::new(job));
    }
    fn tested(&mut self, first: bool) {
        let rows = self.health.rows.iter().flatten();
        self.missing = rows.filter(|(p, g)| IMPORTANT.contains(p) && g.is_missing()).copied().collect();
        if !first {
            self.shown &= !self.missing.is_empty();
            return;
        }
        let mut old = self.dismissed();
        self.shown = self.state().iter().any(|s| !old.contains(s));
        // What works again is forgotten, so that losing it once more is news. A closed browser tells nothing.
        let rows = self.health.rows.iter().flatten().filter(|r| r.1 == Grant::Granted);
        let works: Vec<String> = rows.map(|r| format!("{:?} ", r.0)).collect();
        let before = old.len();
        old.retain(|s| !works.iter().any(|w| s.as_str().is_some_and(|s| s.starts_with(w))));
        if old.len() < before {
            self.remember(old);
        }
    }
}
impl Overlay for PermissionNotice {
    fn logic(&mut self, ctx: &Context) {
        if !std::mem::replace(&mut self.started, true) {
            self.health.test(ctx);
        }
        let first = self.health.rows.is_none();
        if self.health.logic(ctx, self.shown) {
            self.tested(first);
        }
        if self.rx.try_iter().count() > 0 {
            self.shown = false; // the panel says it all
        }
        self.aside = is_open(ctx, Order::Middle, "guide");
        keep_order(ctx, self.layer, self.visible());
    }
    fn visible(&self) -> bool {
        self.shown && !self.aside
    }
    fn show(&mut self, ui: &mut Ui, within: Rect) {
        let width = toasts::WIDTH.min(within.width() - 32.0).max(1.0);
        area(self.layer, "Missing permissions", within)
            .pivot(Align2::RIGHT_BOTTOM)
            .fixed_pos(within.right_bottom() + vec2(-16.0, -8.0))
            .show(ui.ctx(), |ui| {
                panel(ui, false, width, |ui| {
                    let names: Vec<_> = self.missing.iter().map(|(p, _)| p.label()).collect();
                    let text = format!("Not allowed yet, or not working: {}.", names.join(", "));
                    ui.add(Label::new(text).wrap());
                    ui.horizontal(|ui| {
                        if primary_button(ui, "Show permissions").clicked() {
                            let row = self.missing.first().map(|m| m.0);
                            self.core.bus.publish(Event::OpenPermissions { row });
                        }
                        if ui.button("Dismiss").clicked() {
                            self.shown = false;
                            let mut all = self.dismissed();
                            all.extend(
                                self.state().into_iter().filter(|s| !all.contains(s)).collect::<Vec<_>>(),
                            );
                            self.remember(all);
                        }
                    });
                });
            });
    }
    fn wants_escape(&self) -> bool {
        false
    }
}

#[cfg(test)]
#[path = "permissions_tests.rs"]
mod tests;
