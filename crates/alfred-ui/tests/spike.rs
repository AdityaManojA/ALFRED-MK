//! Proof that the window, blur, tray and hotkey crates build and link. Opens nothing.
use eframe::egui;

#[test]
fn a_transparent_window_can_be_described() {
    struct App;
    impl eframe::App for App {
        fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
            ui.label("Alfred");
        }
        fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
            [0.0; 4]
        }
    }
    let viewport = egui::ViewportBuilder::default().with_transparent(true).with_inner_size([420.0, 560.0]);
    let options = eframe::NativeOptions { viewport, renderer: eframe::Renderer::Glow, ..Default::default() };
    // Type-checks and links the real call without making it.
    let open = move || eframe::run_native("Alfred", options, Box::new(|_| Ok(Box::new(App))));
    let _never_called: Box<dyn FnOnce() -> eframe::Result> = Box::new(open);
}

#[test]
fn hotkeys_parse_and_tray_icons_build() {
    use global_hotkey::hotkey::{Code, HotKey, Modifiers};
    let key: HotKey = "alt+Space".parse().unwrap();
    assert_eq!(key, HotKey::new(Some(Modifiers::ALT), Code::Space));
    assert!(tray_icon::Icon::from_rgba(vec![255; 16 * 16 * 4], 16, 16).is_ok());
}

#[cfg(target_os = "macos")]
#[test]
fn the_private_blur_call_links() {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGSDefaultConnectionForThread() -> *mut std::ffi::c_void;
        fn CGSSetWindowBackgroundBlurRadius(
            connection: *mut std::ffi::c_void,
            window: i32,
            radius: i32,
        ) -> i32;
    }
    assert_ne!(CGSDefaultConnectionForThread as *const () as usize, 0);
    assert_ne!(CGSSetWindowBackgroundBlurRadius as *const () as usize, 0);
}
