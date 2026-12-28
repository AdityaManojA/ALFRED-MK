//! The tray icon and, on macOS, the application menu.
use std::sync::Arc;
#[cfg(any(not(target_os = "macos"), test))]
use std::sync::atomic::{AtomicBool, Ordering};

use alfred_core::keys::Shortcut;
use alfred_core::{AlfredError, Core, Res};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

/// Menu ids; also what the click handler passes on.
pub(crate) const WINDOW: &str = "window";
pub(crate) const MUTE: &str = "mute";
pub(crate) const AWAKE: &str = "awake";
pub(crate) const SCREEN: &str = "screen";
pub(crate) const SETTINGS: &str = "settings";
pub(crate) const QUIT: &str = "quit";

/// The icon the user picked (config app_icon: a name or an old full path, any extension; the
/// PNG of that name in Icons/ is used), else the black and white bat.
pub(crate) fn app_icon(core: &Core, size: u32) -> Option<image::RgbaImage> {
    let (paths, picked) = (&core.paths, core.config.str("app_icon"));
    let stem = std::path::Path::new(&picked).file_stem().map(|s| s.to_string_lossy().into_owned());
    let mut files = vec![paths.icon("Trasparent.png")];
    if let Some(stem) = stem {
        files.insert(0, paths.icon(&format!("{stem}.png")));
    }
    let image = files.iter().find_map(|f| image::open(f).ok());
    if image.is_none() {
        log::warn!("no app icon could be read");
    }
    Some(image?.thumbnail(size, size).to_rgba8())
}

/// Titles of the window, mute and awake items.
pub(crate) fn titles(hidden: bool, muted: bool, asleep: bool) -> [&'static str; 3] {
    [
        if hidden { "Show window" } else { "Hide window" },
        if muted { "Unmute microphone" } else { "Mute microphone" },
        if asleep { "Wake" } else { "Sleep" },
    ]
}

pub(crate) struct Tray {
    /// Dropping it removes the icon.
    _icon: TrayIcon,
    items: [MenuItem; 3],
    shown: [&'static str; 3],
}
impl Tray {
    /// Main thread, with the event loop running.
    pub(crate) fn new(core: &Core, name: &str) -> Res<Self> {
        let fail = |e: &dyn std::fmt::Display| AlfredError::internal(e.to_string());
        let shown = titles(false, false, false);
        let item = |id: &str, text: &str| MenuItem::with_id(id, text, true, None);
        let items = [item(WINDOW, shown[0]), item(MUTE, shown[1]), item(AWAKE, shown[2])];
        let menu = Menu::new();
        let line = PredefinedMenuItem::separator;
        menu.append_items(&[
            &items[0],
            &items[1],
            &items[2],
            &line(),
            &item(SETTINGS, "Settings"),
            &line(),
            &item(QUIT, "Quit"),
        ])
        .map_err(|e| fail(&e))?;
        if Shortcut::Screen.available() {
            menu.insert(&item(SCREEN, Shortcut::Screen.label()), 3).map_err(|e| fail(&e))?;
        }
        let mut icon = TrayIconBuilder::new()
            .with_tooltip(name)
            .with_menu(Box::new(menu))
            // On macOS a click opens the menu; elsewhere it toggles the window.
            .with_menu_on_left_click(cfg!(target_os = "macos"))
            // macOS draws a template from its shape alone, white or black to suit the menu bar.
            .with_icon_as_template(true);
        // The macOS menu bar takes a shape, not a picture: always the transparent bat there.
        // Plasma remembers "always shown" by the id, and shows the black bat as it is: unseen on a dark panel.
        let linux = cfg!(target_os = "linux");
        if linux {
            icon = icon.with_id("alfred");
        }
        let image = if cfg!(target_os = "macos") {
            image::open(core.paths.icon("Trasparent.png")).ok().map(|i| i.thumbnail(64, 64).to_rgba8())
        } else if linux && core.config.str("app_icon").is_empty() {
            image::open(core.paths.icon("baticon_Default.png")).ok().map(|i| i.thumbnail(64, 64).to_rgba8())
        } else {
            app_icon(core, 64)
        };
        if let Some(image) = image {
            let (w, h) = image.dimensions();
            icon = icon.with_icon(Icon::from_rgba(image.into_raw(), w, h).map_err(|e| fail(&e))?);
        }
        Ok(Self { _icon: icon.build().map_err(|e| fail(&e))?, items, shown })
    }
    pub(crate) fn retitle(&mut self, now: [&'static str; 3]) {
        for ((item, old), new) in self.items.iter().zip(&mut self.shown).zip(now) {
            if *old != new {
                item.set_text(new);
                *old = new;
            }
        }
    }
}

/// Whether this is a click that toggles the window. A double click ends in a second Up, which must not
/// toggle it back; `double` remembers that one is under way.
#[cfg(any(not(target_os = "macos"), test))]
fn toggles(event: &tray_icon::TrayIconEvent, double: &AtomicBool) -> bool {
    use tray_icon::{MouseButton::Left, MouseButtonState, TrayIconEvent::*};
    match event {
        DoubleClick { button: Left, .. } => double.store(true, Ordering::Relaxed),
        Click { button: Left, button_state: MouseButtonState::Down, .. } => {
            double.store(false, Ordering::Relaxed)
        }
        Click { button: Left, .. } => return !double.swap(false, Ordering::Relaxed),
        _ => {}
    }
    false
}

/// `f` gets the id of every menu item clicked.
pub(crate) fn on_click(f: impl Fn(&str) + Send + Sync + 'static) {
    let f = Arc::new(f);
    #[cfg(not(target_os = "macos"))]
    {
        let (f, double) = (f.clone(), AtomicBool::new(false));
        tray_icon::TrayIconEvent::set_event_handler(Some(move |e| {
            if toggles(&e, &double) {
                f(WINDOW)
            }
        }));
    }
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| f(e.id().as_ref()))));
}

/// winit's own menu quits on Cmd+Q by ending the process; this one asks, so that Alfred can say
/// goodbye and close its files. Keep the result.
#[cfg(target_os = "macos")]
pub(crate) fn app_menu(name: &str) -> Res<Menu> {
    use tray_icon::menu::{Submenu, accelerator::Accelerator};
    let key = |s: &str| s.parse::<Accelerator>().ok();
    let app = Submenu::with_items(
        name,
        true,
        &[
            &MenuItem::with_id(SETTINGS, "Settings", true, key("super+Comma")),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::hide(None),
            &PredefinedMenuItem::close_window(None),
            &MenuItem::with_id(QUIT, format!("Quit {name}"), true, key("super+KeyQ")),
        ],
    );
    let menu = app.and_then(|app| Menu::with_items(&[&app]));
    let menu = menu.map_err(|e| AlfredError::internal(e.to_string()))?;
    menu.init_for_nsapp();
    Ok(menu)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::testkit::TestBed;
    use serde_json::json;

    #[test]
    fn titles_follow_the_window_the_mic_and_sleep() {
        assert_eq!(titles(true, false, false), ["Show window", "Mute microphone", "Sleep"]);
        assert_eq!(titles(false, true, true), ["Hide window", "Unmute microphone", "Wake"]);
    }

    #[test]
    fn a_double_click_toggles_the_window_once() {
        use tray_icon::{MouseButton, MouseButtonState::*, Rect, TrayIconEvent};
        let (id, position, button) = (tray_icon::TrayIconId::new("t"), Default::default(), MouseButton::Left);
        let rect = Rect::default();
        let click = |button_state| TrayIconEvent::Click {
            id: id.clone(),
            position,
            rect,
            button,
            button_state,
            activation_token: None,
        };
        let double = TrayIconEvent::DoubleClick { id: id.clone(), position, rect, button };
        let flag = AtomicBool::new(false);
        let events = [click(Down), click(Up), double, click(Up), click(Down), click(Up)];
        assert_eq!(events.map(|e| toggles(&e, &flag)), [false, true, false, false, false, true]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_menu_shortcuts_parse() {
        for key in ["super+Comma", "super+KeyQ"] {
            assert!(key.parse::<tray_icon::menu::accelerator::Accelerator>().is_ok(), "{key}");
        }
    }

    #[test]
    fn the_icon_is_the_picked_one_else_the_default() {
        let bed = TestBed::new();
        let default = app_icon(&bed.core, 64).unwrap();
        assert!(default.width().max(default.height()) == 64);
        bed.core.config.set("app_icon", json!("baticon_White.png")).unwrap();
        assert_ne!(app_icon(&bed.core, 64).unwrap(), default);
        // An old setting: a full path to an .ico, which cannot be read; its PNG is used.
        let white = app_icon(&bed.core, 64).unwrap();
        bed.core.config.set("app_icon", json!("/old/Icons/baticon_White.ico")).unwrap();
        assert_eq!(app_icon(&bed.core, 64).unwrap(), white);
        bed.core.config.set("app_icon", json!("gone.png")).unwrap();
        assert_eq!(app_icon(&bed.core, 64).unwrap(), default);
        assert!(Icon::from_rgba(default.clone().into_raw(), default.width(), default.height()).is_ok());
    }
}
