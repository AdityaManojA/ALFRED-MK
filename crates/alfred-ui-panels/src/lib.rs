//! Everything that floats over the window.
mod confirm;
mod content;
mod folders;
mod guide;
mod guide_art;
mod image_view;
mod memory;
mod permissions;
mod pills;
mod settings;
mod setup;
mod shortcuts;
#[cfg(test)]
mod stage;
mod toasts;

use std::rc::Rc;
use std::sync::Arc;

use alfred_core::platform::Platform;
use alfred_core::{Core, Services};
use alfred_ui_kit::{Overlay, panel_frame, theme};
use egui::{AreaState, Color32, Context, Id, LayerId, Order, Rect, RichText, Stroke, Ui};

/// ToastStrip, StatusPills, ContentPanel, ImageView, PermissionNotice, ConfirmBanner, SettingsSheet,
/// SetupPanel, PermissionsPanel, MemoryPanel, Guide, in this z-order.
pub fn overlays(
    core: &Arc<Core>,
    services: &Arc<Services>,
    platform: &Arc<dyn Platform>,
) -> Vec<Box<dyn Overlay>> {
    let pick: folders::PickFolder = Rc::new(folders::pick_folder);
    vec![
        Box::new(toasts::ToastStrip::new(core)),
        Box::new(pills::StatusPills::new(core)),
        Box::new(content::ContentPanel::new(core)),
        Box::new(image_view::ImageView::new(core)),
        Box::new(permissions::PermissionNotice::new(core, platform)),
        Box::new(confirm::ConfirmBanner::new(core)),
        Box::new(settings::SettingsSheet::new(core, services, platform, pick.clone())),
        Box::new(setup::SetupPanel::new(core)),
        Box::new(permissions::PermissionsPanel::new(core, platform)),
        Box::new(memory::MemoryPanel::new(core, services)),
        Box::new(guide::Guide::new(core, services, platform, pick)),
    ]
}

/// Space between the header and what hangs from it.
const TOP: f32 = 8.0;

fn layer(order: Order, name: &str) -> LayerId {
    LayerId::new(order, Id::unique(name))
}

/// Ends every logic(). egui raises the area shown or clicked last, which would put a new toast over
/// a panel; layers that all ask for the top on every pass keep the order they were first seen in.
fn keep_order(ctx: &Context, layer: LayerId, visible: bool) {
    ctx.memory_mut(|m| {
        let areas = m.areas_mut();
        areas.move_to_top(layer);
        if !visible {
            // Without this a panel that just closed would still swallow clicks.
            areas.set_state(layer, AreaState { interactable: false, ..AreaState::default() });
        }
    });
}

/// A question lies above the sheet, the setup panel and the permissions, so Esc is for it first. For logic().
fn question_open(ctx: &Context) -> bool {
    is_open(ctx, Order::Foreground, "confirm")
}
fn is_open(ctx: &Context, order: Order, name: &str) -> bool {
    let layer = layer(order, name);
    // Visible alone is not enough: keep_order() asks for the top for closed panels too.
    ctx.memory(|m| m.areas().is_visible(&layer))
        && AreaState::load(ctx, layer.id).is_some_and(|a| a.interactable)
}

fn area(layer: LayerId, name: &str, within: Rect) -> egui::Area {
    egui::Area::new(layer.id).order(layer.order).constrain_to(within).fade_in(false).accessible_name(name)
}

/// The shared panel frame, `width` points wide on the outside, with outlined controls.
fn panel<R>(ui: &mut Ui, frosted: bool, width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let frame = panel_frame(frosted);
    let inner = width - frame.total_margin().sum().x;
    frame
        .show(ui, |ui| {
            ui.set_width(inner.max(1.0));
            let w = &mut ui.visuals_mut().widgets;
            w.inactive.bg_fill = theme::BORDER_A; // boxes and scroll handles
            w.inactive.bg_stroke = Stroke::new(1.0, theme::BORDER_A);
            w.hovered.bg_stroke = Stroke::new(1.0, theme::BORDER_B);
            add(ui)
        })
        .inner
}

fn heading(text: &str) -> RichText {
    RichText::new(text).font(theme::bold(theme::LARGE)).color(theme::TEXT)
}

fn dim(text: impl Into<String>) -> RichText {
    const DIM: Color32 = theme::PRI_DIM; // TEXT_DIM is too faint for a sentence on a panel
    RichText::new(text).color(DIM)
}

/// Waits on this thread for one future.
fn wait_for<T>(future: impl Future<Output = T>) -> T {
    struct Unpark(std::thread::Thread);
    impl std::task::Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let mut future = std::pin::pin!(future);
    let waker = Arc::new(Unpark(std::thread::current())).into();
    loop {
        if let std::task::Poll::Ready(v) = future.as_mut().poll(&mut std::task::Context::from_waker(&waker)) {
            return v;
        }
        std::thread::park();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::bus::{Event, Level};
    use alfred_core::platform::{Grant, Perm};
    use stage::Stage;

    fn everything(s: &mut Stage) {
        let bus = s.bed.core.bus.clone();
        *s.bed.platform.grants.lock() = Perm::ALL.map(|p| (p, Grant::Denied)).into();
        s.frame(vec![]);
        for e in [
            Event::NeedsSetup { reason: "missing_key".into() }, // the guide
            Event::NeedsSetup { reason: "invalid_key".into() }, // the key panel
            Event::OpenSettings,
            Event::OpenPermissions { row: None },
            Event::OpenMemory,
            Event::ConfirmRequested {
                key: "k".into(),
                title: "Delete the notes".into(),
                detail: "word ".repeat(2000),
                timeout_s: 90.0,
            },
            Event::ShowContent { title: "Long".into(), text: "line\n".repeat(500) },
            Event::RemindersChanged { count: 2, next_text: "Call the bank at 5 about the loan".into() },
            Event::WatchChanged { count: 3, summary: "a build log that takes for ever".into() },
            Event::MusicState { playing: true, track: "A song with a long name ".repeat(3), volume: 4 },
            Event::PhoneLinked { linked: true },
        ] {
            bus.publish(e);
        }
        bus.toast("A toast that arrives last. ".repeat(12), Level::Error);
        s.settle();
    }

    #[test]
    fn everything_fits_a_small_window_in_grey() {
        for size in [egui::vec2(920.0, 600.0), egui::vec2(480.0, 360.0)] {
            let mut s = Stage::all();
            s.size = size;
            everything(&mut s);
            assert_eq!(s.panels().len(), 8);
            for (name, rect) in s.panels() {
                assert!(s.area().expand(0.5).contains_rect(rect), "{name} {rect:?} in {:?}", s.area());
            }
            assert!(s.grey, "a colour with a hue was drawn");
        }
    }

    #[test]
    fn a_late_toast_or_a_click_never_changes_the_order() {
        let mut s = Stage::all();
        everything(&mut s);
        let content = s.panels().iter().find(|p| p.0 == "Details").unwrap().1;
        s.click_at(content.left_bottom() + egui::vec2(6.0, -6.0));
        s.bed.core.bus.toast("another", Level::Info);
        s.settle();
        let order: Vec<_> = s.ctx.memory(|m| m.layer_ids().map(|l| l.id).collect());
        let at = |n: &str| order.iter().position(|id| *id == Id::unique(n)).unwrap();
        let names = [
            "toasts",
            "pills",
            "content",
            "image",
            "settings",
            "setup",
            "permissions",
            "memory",
            "guide",
            "confirm",
        ]
        .map(|n| (at(n), n));
        assert!(names.is_sorted(), "{names:?}");
    }

    #[test]
    fn escape_goes_to_panels_only() {
        let mut s = Stage::all();
        everything(&mut s);
        let wants: Vec<bool> = s.overlays.iter().map(|o| o.wants_escape()).collect();
        assert_eq!(
            wants,
            [false, false, true, false, false, true, false, false, false, false, false],
            "the question is on top"
        );
        s.escape();
        let answers = s.bed.seen(alfred_core::bus::EventKind::ConfirmAnswered);
        assert_eq!(answers, [Event::ConfirmAnswered { key: "k".into(), accepted: false }]);
        for i in [9, 8, 7, 6, 10, 2] {
            assert!(s.overlays[i].wants_escape(), "{i}");
            s.escape();
            assert!(!s.overlays[i].visible(), "{i}");
        }
        assert!(s.overlays.iter().all(|o| !o.wants_escape()));
        // The panels are gone, so what is behind them gets the pointer again.
        s.settle();
        assert_eq!(s.ctx.layer_id_at(s.area().center()).unwrap().order, Order::Background);
    }
}
