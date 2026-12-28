//! The window, the tray and the global hotkey.
mod app;
mod frost;
mod hotkey;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(any(target_os = "macos", test))]
mod marks;
mod orb;
#[cfg(target_os = "macos")]
mod tap;
mod tray;
mod video;
mod window;
#[cfg(target_os = "linux")]
mod x11;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use alfred_core::bus::{Event, EventKind};
use alfred_core::{AlfredError, Res};
use alfred_ui_kit::UiDeps;

/// Blocks on the main thread until ShuttingDown. Publishes QuitRequested when the window
/// loop ends by itself.
pub fn run(deps: UiDeps) -> Res<()> {
    let bus = deps.core.bus.clone();
    // Opened before the window exists, so nothing published meanwhile is lost.
    let events = bus.channel(EventKind::ALL);
    let place = window::Place::load(&deps.core.paths, &screens(&deps));
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(window::title(&deps.core.config.assistant_name()))
        .with_inner_size(place.map_or(window::SIZE, |p| p.size))
        .with_min_inner_size(window::MIN_SIZE)
        .with_transparent(true)
        .with_app_id("alfred");
    if let Some(place) = place {
        viewport = viewport.with_position(place.pos);
    }
    // On macOS the Dock keeps the bundle's own icon: an empty icon stops eframe from putting
    // its default one there, and a window icon would replace it.
    #[cfg(target_os = "macos")]
    {
        viewport = viewport.with_icon(egui::IconData::default());
        // The header names the app. Over a clear title bar macOS draws the title as a glowing smear.
        viewport = viewport.with_title_shown(false);
    }
    #[cfg(not(target_os = "macos"))]
    if let Some(icon) = tray::app_icon(&deps.core, 256) {
        let (width, height) = icon.dimensions();
        viewport = viewport.with_icon(egui::IconData { rgba: icon.into_raw(), width, height });
    }
    let renderer = eframe::Renderer::Glow;
    // A virtual machine, a remote desktop or the basic display driver has no OpenGL 2. The program then
    // starts itself once more with this set (crates/alfred/src/main.rs) and draws with Direct3D.
    #[cfg(windows)]
    let renderer = match std::env::var_os("ALFRED_RENDERER") {
        Some(_) => eframe::Renderer::Wgpu,
        None => renderer,
    };
    #[cfg_attr(not(target_os = "linux"), expect(unused_mut))]
    let mut options =
        eframe::NativeOptions { viewport, centered: place.is_none(), renderer, ..Default::default() };
    // WAYLAND_DISPLAY stays set: the programs Alfred starts inherit it.
    #[cfg(target_os = "linux")]
    if x11::reachable() {
        use winit::platform::x11::EventLoopBuilderExtX11;
        options.event_loop_builder = Some(Box::new(|builder| {
            builder.with_x11();
        }));
    }
    // Set once the shutdown is under way or was asked for: a second request would force the exit.
    let ending = Arc::new(AtomicBool::new(false));
    let flag = ending.clone();
    let make: eframe::AppCreator<'_> =
        Box::new(move |cc| Ok(Box::new(app::App::open(cc, deps, events, flag))));
    let result = eframe::run_native("ALFRED", options, make);
    if !ending.swap(true, Ordering::Relaxed) {
        bus.publish(Event::QuitRequested);
    }
    result.map_err(|e| AlfredError::internal(format!("The window could not be opened: {e}")))
}

/// Shows every on-screen mark once and returns what it found out about focus and clicks. Main thread.
pub fn overlay_demo(core: &Arc<alfred_core::Core>) -> Res<String> {
    #[cfg(target_os = "macos")]
    {
        // ALFRED_DEMO names one part, to have less of the user's screen.
        let part = std::env::var("ALFRED_DEMO").unwrap_or_default();
        let mut said = if part == "helper" { String::new() } else { marks::mac::demo(core)? };
        if part.is_empty() || part == "helper" {
            said += &marks::mac_helper::demo(core)?;
        }
        Ok(said)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = core;
        Err(AlfredError::unsupported())
    }
}

/// Shows the capsule at the notch in each of its states, and returns what it found out. Main thread.
pub fn notch_demo(core: &Arc<alfred_core::Core>) -> Res<String> {
    #[cfg(target_os = "macos")]
    return marks::mac_notch_demo::demo(core);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = core;
        Err(AlfredError::unsupported())
    }
}

/// Shows the marks that `job` makes, without Alfred's window: they stay for `hold` seconds after it. Main
/// thread.
pub fn marks_during(core: &Arc<alfred_core::Core>, hold: f64, job: Box<dyn FnOnce() + Send>) -> Res<()> {
    #[cfg(target_os = "macos")]
    return marks::mac::during(core, hold, job);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (core, hold, job);
        Err(AlfredError::unsupported())
    }
}

/// Screen mode from the shell: draws `line` (points of the desktop), takes the picture, asks a question. The
/// picture as JPEG, and what was checked. Needs the vision service. Main thread.
pub fn screen_mode_demo(core: &Arc<alfred_core::Core>, line: &[(f32, f32)]) -> Res<(Vec<u8>, String)> {
    #[cfg(target_os = "macos")]
    return marks::ask::rehearse(core, line)
        .map(|(crop, said)| (crop.jpeg, format!("{}\n{said}", crop.context)));
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (core, line);
        Err(AlfredError::unsupported())
    }
}

/// How `combo` is understood, one fact a line, and whether the system registers it now. Main thread.
pub fn shortcut_report(core: &Arc<alfred_core::Core>, combo: &str) -> Res<String> {
    use alfred_core::keys::{Shortcut, canonical, clash, shown};
    let Some(name) = canonical(combo) else { alfred_core::bail!("{combo} is not a shortcut.") };
    let mut said = format!("{name}: {}\n", shown(&name));
    for which in Shortcut::ALL {
        let answer = clash(&core.config, which, &name).unwrap_or_else(|| "free".into());
        said += &format!("  {}: {answer}\n", which.label());
    }
    let keys = hotkey::Hotkeys::new(core);
    if let (Some(combo), Some(system)) = (hotkey::parse(&name)?, hotkey::system(core, &keys.shared)) {
        let done = system.register(combo).map(|()| system.unregister(combo));
        said += &format!("  registers: {}\n", done.map_or_else(|e| e.say, |()| "yes".into()));
    }
    Ok(said)
}

/// Where a saved position may be, in points from the top left of the main screen.
fn screens(deps: &UiDeps) -> Vec<egui::Rect> {
    #[cfg(target_os = "macos")]
    let found = {
        let _ = deps;
        mac::screens()
    };
    // shortcut: only the main screen; elsewhere a window left on a second one opens centred.
    // Asked directly on Windows: the platform starts PowerShell for it, and the window would wait for that.
    #[cfg(windows)]
    let found = {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn SetProcessDpiAwarenessContext(context: isize) -> i32;
            fn GetSystemMetrics(index: i32) -> i32;
            fn GetDpiForSystem() -> u32;
        }
        let _ = deps;
        // SAFETY: all take and return plain numbers. 0 and 1 are SM_CXSCREEN and SM_CYSCREEN.
        let (w, h, dpi) = unsafe {
            // Must come before any question about sizes, or the window may be blurry. -4 is per monitor aware
            // V2, what winit sets later; where it is refused (before Windows 10 1703) winit takes V1.
            SetProcessDpiAwarenessContext(-4);
            (GetSystemMetrics(0), GetSystemMetrics(1), GetDpiForSystem())
        };
        // 96 if the process does not know about scaling: the size is in points then already.
        let size = egui::vec2(w as f32, h as f32) * 96.0 / dpi.max(96) as f32;
        vec![egui::Rect::from_min_size(egui::Pos2::ZERO, size)]
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let found = {
        // Unknown without xdotool: any place will do then, and KWin keeps the window on a screen.
        let (w, h) = match deps.platform.screen_size() {
            (0, 0) => (100_000, 100_000),
            size => size,
        };
        vec![egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32, h as f32))]
    };
    found
}
