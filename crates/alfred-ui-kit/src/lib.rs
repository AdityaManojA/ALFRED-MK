//! Shared by the two UI crates: the palette, the font, the widgets' look and the Overlay trait.
use std::sync::Arc;

use alfred_core::{Core, platform::Platform, ui::MediaSurface};
use egui::{Color32, Context, FontId, Rect, Stroke, Ui, vec2};

pub mod theme {
    use super::*;
    pub const BG: Color32 = Color32::from_gray(0x0b);
    pub const PANEL: Color32 = Color32::from_gray(0x12);
    pub const PANEL2: Color32 = Color32::from_gray(0x18);
    pub const BORDER: Color32 = Color32::from_gray(0x23);
    pub const BORDER_A: Color32 = Color32::from_gray(0x33);
    pub const BORDER_B: Color32 = Color32::from_gray(0x5a);
    pub const PRI: Color32 = Color32::from_gray(0xd6);
    pub const PRI_DIM: Color32 = Color32::from_gray(0x8c);
    pub const PRI_GHO: Color32 = Color32::from_gray(0x1e);
    pub const TEXT: Color32 = Color32::from_gray(0xe8);
    pub const TEXT_MED: Color32 = Color32::from_gray(0xa6);
    pub const TEXT_DIM: Color32 = Color32::from_gray(0x6e);
    pub const TEXT_BRIGHT: Color32 = Color32::WHITE;
    pub const WHITE: Color32 = Color32::from_gray(0xf5);
    pub const DARK: Color32 = Color32::from_gray(0x03);
    pub const BAR_BG: Color32 = Color32::from_gray(0x16);
    pub const ACC2: Color32 = Color32::from_gray(0xb3);
    pub const GREEN_D: Color32 = Color32::from_gray(0x7a);
    pub const MUTED: Color32 = Color32::from_gray(0x66);
    pub const MUTED_C: Color32 = Color32::from_gray(0xbd);

    /// Points on screen: Qt's 8.5 / 10 / 13 pt.
    pub const SMALL: f32 = 11.0;
    pub const BODY: f32 = 13.0;
    pub const LARGE: f32 = 17.0;
    pub fn font(size: f32) -> FontId {
        FontId::proportional(size)
    }
    /// The bundled Plus Jakarta Sans at weight 600 (the file is a variable font).
    pub fn bold(size: f32) -> FontId {
        FontId::new(size, egui::FontFamily::Name("bold".into()))
    }
    /// `c` at `alpha` over the blur when frosted, solid otherwise.
    pub fn tint(c: Color32, alpha: f32, frosted: bool) -> Color32 {
        if frosted { c.gamma_multiply(alpha) } else { c }
    }
    /// Loads the font (system fallback when missing) and sets one dark grey style for both egui
    /// themes: ghost buttons, 10 px radius, 28 px min height, 8 px scroll bars, no hue anywhere.
    pub fn install(ctx: &Context, paths: &alfred_core::paths::Paths) {
        ctx.set_fonts(fonts(paths));
        ctx.set_theme(egui::Theme::Dark);
        ctx.all_styles_mut(restyle);
    }

    fn fonts(paths: &alfred_core::paths::Paths) -> egui::FontDefinitions {
        let mut defs = egui::FontDefinitions::default();
        let mut bold = defs.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default();
        match std::fs::read(paths.font_file()) {
            Ok(bytes) => {
                for (name, weight) in [("jakarta", 400.0), ("jakarta-bold", 600.0)] {
                    let mut font = egui::FontData::from_owned(bytes.clone());
                    font.tweak.coords = egui::epaint::text::VariationCoords::new([(b"wght", weight)]);
                    defs.font_data.insert(name.into(), Arc::new(font));
                }
                defs.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "jakarta".into());
                bold.insert(0, "jakarta-bold".into());
            }
            Err(e) => log::warn!("bundled font missing, using the system font: {e}"),
        }
        // Always there: egui panics on a family it does not know.
        defs.families.insert(egui::FontFamily::Name("bold".into()), bold);
        defs
    }

    fn restyle(style: &mut egui::Style) {
        use egui::TextStyle::{Body, Button, Heading, Monospace, Small};
        let mono = FontId::monospace(BODY);
        style.text_styles = [
            (Small, font(SMALL)),
            (Body, font(BODY)),
            (Button, font(BODY)),
            (Heading, bold(LARGE)),
            (Monospace, mono),
        ]
        .into();
        style.spacing.button_padding = vec2(10.0, 4.0);
        style.spacing.interact_size.y = 28.0;
        style.spacing.scroll = egui::style::ScrollStyle::solid();
        style.spacing.scroll.bar_width = 8.0;

        let v = &mut style.visuals;
        *v = egui::Visuals::dark();
        let look = |fill: Color32, line: Stroke, text: Color32| egui::style::WidgetVisuals {
            bg_fill: if fill == Color32::TRANSPARENT { PRI_GHO } else { fill },
            weak_bg_fill: fill,
            bg_stroke: line,
            corner_radius: 10.into(),
            fg_stroke: Stroke::new(1.0, text),
            expansion: 0.0,
        };
        v.widgets.noninteractive = look(PANEL, Stroke::new(1.0, BORDER), TEXT);
        v.widgets.inactive = look(Color32::TRANSPARENT, Stroke::NONE, TEXT_MED);
        v.widgets.hovered = look(PANEL2, Stroke::NONE, TEXT_BRIGHT);
        // Pressed, and focused from the keyboard: the outline is how focus is seen.
        v.widgets.active = look(PRI_GHO, Stroke::new(1.0, BORDER_B), TEXT_BRIGHT);
        v.widgets.open = look(PRI_GHO, Stroke::NONE, PRI);
        v.selection.bg_fill = BORDER_B;
        v.selection.stroke = Stroke::new(1.0, TEXT_BRIGHT);
        v.text_cursor.stroke.color = PRI;
        v.weak_text_color = Some(TEXT_DIM);
        v.hyperlink_color = TEXT_BRIGHT;
        v.warn_fg_color = PRI;
        v.error_fg_color = MUTED_C;
        v.faint_bg_color = PANEL2;
        v.extreme_bg_color = DARK;
        v.text_edit_bg_color = Some(PANEL2);
        (v.panel_fill, v.window_fill) = (Color32::TRANSPARENT, PANEL);
        v.window_stroke = Stroke::new(1.0, BORDER_A);
        (v.window_corner_radius, v.menu_corner_radius) = (14.into(), 10.into());
    }
}

/// The solid light button (Save, Yes). Ghost buttons are plain ui.button().
pub fn primary_button(ui: &mut Ui, text: &str) -> egui::Response {
    ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        for (look, fill) in
            [(&mut w.inactive, theme::PRI), (&mut w.hovered, theme::WHITE), (&mut w.active, theme::WHITE)]
        {
            look.weak_bg_fill = fill;
            look.fg_stroke.color = theme::DARK;
        }
        ui.button(text)
    })
    .inner
}
/// The 14 px radius panel frame every overlay sits in.
pub fn panel_frame(frosted: bool) -> egui::Frame {
    egui::Frame::new()
        .fill(theme::tint(theme::PANEL, 0.97, frosted))
        .stroke(Stroke::new(1.0, theme::BORDER_A))
        .corner_radius(14)
        .inner_margin(14)
}

/// Something floating over the window. It subscribes to the bus itself (Bus::channel) and
/// drains its events in logic(). It never blocks the UI thread.
pub trait Overlay {
    /// Every pass, also while the window is hidden. Ask for repaints with ctx.request_repaint*.
    fn logic(&mut self, ctx: &Context);
    fn visible(&self) -> bool;
    /// Only when visible. `area` is the window below the header and above the footer.
    fn show(&mut self, ui: &mut Ui, area: Rect);
    /// True while Esc should close this overlay.
    fn wants_escape(&self) -> bool {
        self.visible()
    }
    fn on_escape(&mut self) {}
}

/// Built by the bin crate, given to alfred_ui::run.
pub struct UiDeps {
    pub core: Arc<Core>,
    pub platform: Arc<dyn Platform>,
    /// Created on the main thread. NoMedia where there is no player.
    pub media: Box<dyn MediaSurface>,
    /// In z-order, lowest first (alfred_ui_panels::overlays()).
    pub overlays: Vec<Box<dyn Overlay>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::paths::Paths;
    use alfred_core::testkit::TestBed;

    /// Draws both button kinds and bold text without a window; returns the widest text.
    fn draw(paths: &Paths) -> (Context, f32) {
        let ctx = Context::default();
        theme::install(&ctx, paths);
        let mut width = 0.0;
        for _ in 0..2 {
            let mut out = ctx.run_ui(Default::default(), |ui| {
                panel_frame(true).show(ui, |ui| {
                    assert!(primary_button(ui, "Save").rect.height() >= 28.0);
                    assert!(ui.button("Cancel").rect.height() >= 28.0);
                    width =
                        ui.label(egui::RichText::new("Confirm").font(theme::bold(theme::LARGE))).rect.width();
                });
            });
            out.textures_delta.clear();
        }
        (ctx, width)
    }

    #[test]
    fn the_theme_draws_and_has_no_hue() {
        let bed = TestBed::new();
        let (ctx, bold) = draw(&bed.core.paths);
        assert!(bold > 0.0);
        ctx.all_styles_mut(|s| {
            let v = &s.visuals;
            let w = &v.widgets;
            let mut colours = vec![v.hyperlink_color, v.warn_fg_color, v.error_fg_color, v.selection.bg_fill];
            colours.extend([v.text_cursor.stroke.color, v.extreme_bg_color, v.window_fill]);
            for look in [&w.noninteractive, &w.inactive, &w.hovered, &w.active, &w.open] {
                colours.extend([look.bg_fill, look.weak_bg_fill, look.fg_stroke.color, look.bg_stroke.color]);
            }
            assert!(colours.iter().all(|c| c.r() == c.g() && c.g() == c.b()));
        });
    }

    #[test]
    fn weights_come_from_the_variable_font() {
        let bed = TestBed::new();
        let (ctx, _) = draw(&bed.core.paths);
        let width = |font: FontId| {
            ctx.fonts_mut(|f| f.layout_no_wrap("Alfred minimum".into(), font, theme::TEXT).size().x)
        };
        assert!(width(theme::bold(17.0)) > width(theme::font(17.0)));
    }

    #[test]
    fn tint_only_over_the_blur() {
        assert_eq!(theme::tint(theme::BG, 0.5, false), theme::BG);
        assert!(theme::tint(theme::BG, 0.5, true).a() < 255);
    }
}
