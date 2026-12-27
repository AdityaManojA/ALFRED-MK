//! Runs overlays without a window: synthetic input in, accessibility nodes and drawn text out.
use std::time::Duration;

use alfred_core::testkit::TestBed;
use alfred_ui_kit::{Overlay, theme};
use egui::accesskit::{Action, ActionRequest, NodeId, Toggled, TreeId};
use egui::{
    Context, Event, Key, Modifiers, OutputCommand, PointerButton, Pos2, Rect, Role, Shape, Vec2, vec2,
};

pub const OLD_KEY: &str = "AIzaOLD-stored-key-0000000000";
pub const NEW_KEY: &str = "AIzaNEW-typed-key-1111111111";

#[derive(Debug)]
pub struct Node {
    id: NodeId,
    pub role: Role,
    pub label: String,
    pub value: String,
    pub rect: Rect,
    pub on: Option<bool>,
    pub focusable: bool,
    disabled: bool,
}

pub struct Stage {
    pub bed: TestBed,
    pub ctx: Context,
    pub overlays: Vec<Box<dyn Overlay>>,
    pub size: Vec2,
    time: f64,
    focused: bool,
    /// Of the last frame.
    pub nodes: Vec<Node>,
    pub drawn: Vec<String>,
    pub repaint: Duration,
    /// Of every frame.
    pub copied: Vec<String>,
    pub grey: bool,
    history: String,
}
impl Stage {
    /// overlays() as the app builds it.
    pub fn all() -> Self {
        let bed = TestBed::new();
        let platform: std::sync::Arc<dyn alfred_core::platform::Platform> = bed.platform.clone();
        let overlays = crate::overlays(&bed.core, &bed.services, &platform);
        Self::with(bed, overlays)
    }
    pub fn with(bed: TestBed, overlays: Vec<Box<dyn Overlay>>) -> Self {
        let ctx = Context::default();
        theme::install(&ctx, &bed.core.paths);
        ctx.enable_accesskit();
        Self {
            bed,
            ctx,
            overlays,
            size: vec2(920.0, 600.0),
            time: 0.0,
            focused: true,
            nodes: vec![],
            drawn: vec![],
            repaint: Duration::MAX,
            copied: vec![],
            grey: true,
            history: String::new(),
        }
    }
    /// Below a 44 point header and above a 28 point footer.
    pub fn area(&self) -> Rect {
        Rect::from_min_max(Pos2::new(0.0, 44.0), Pos2::new(self.size.x, self.size.y - 28.0))
    }
    pub fn frame(&mut self, events: Vec<Event>) {
        self.time += 0.1;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            focused: self.focused,
            events,
            ..Default::default()
        };
        let area = self.area();
        let mut out = self.ctx.clone().run_ui(input, |ui| {
            for o in &mut self.overlays {
                o.logic(ui.ctx());
            }
            for o in self.overlays.iter_mut().filter(|o| o.visible()) {
                o.show(ui, area);
            }
        });
        out.textures_delta.clear();
        self.repaint = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        for c in &out.platform_output.commands {
            if let OutputCommand::CopyText(t) = c {
                self.copied.push(t.clone());
            }
        }
        self.drawn.clear();
        for s in &out.shapes {
            texts(&s.shape, &mut self.drawn);
        }
        self.history += &self.drawn.join("\n");
        self.history += &format!("{:?}", out.platform_output.accesskit_update);
        self.history += &format!("{:?}", out.platform_output.events);
        for p in self.ctx.tessellate(out.shapes, out.pixels_per_point) {
            if let egui::epaint::Primitive::Mesh(m) = p.primitive {
                self.grey &=
                    m.vertices.iter().all(|v| v.color.r() == v.color.g() && v.color.g() == v.color.b());
            }
        }
        let update = out.platform_output.accesskit_update.expect("accesskit is on");
        let name = |id: &NodeId| {
            let node = &update.nodes.iter().find(|n| n.0 == *id)?.1;
            node.label().or(node.value()).map(str::to_owned)
        };
        self.nodes = update
            .nodes
            .iter()
            .map(|(id, n)| {
                let b = n.bounds().unwrap_or_default();
                let by = n.labelled_by().iter().find_map(name);
                Node {
                    id: *id,
                    role: n.role(),
                    label: n
                        .label()
                        .map(str::to_owned)
                        .or(by)
                        .or(n.placeholder().map(str::to_owned))
                        .unwrap_or_default(),
                    value: n.value().unwrap_or_default().into(),
                    rect: Rect::from_min_max(
                        Pos2::new(b.x0 as f32, b.y0 as f32),
                        Pos2::new(b.x1 as f32, b.y1 as f32),
                    ),
                    on: n.toggled().map(|t| t == Toggled::True),
                    focusable: n.supports_action(Action::Focus),
                    disabled: n.is_disabled(),
                }
            })
            .collect();
    }
    /// Enough frames for sizing, workers and focus.
    pub fn settle(&mut self) {
        for _ in 0..4 {
            self.frame(vec![]);
        }
    }

    /// The user goes to another app, or the window is hidden.
    pub fn leave(&mut self) {
        self.focused = false;
        self.frame(vec![]);
    }
    /// The user goes to another app and comes back.
    pub fn leave_and_return(&mut self) {
        for focused in [false, true] {
            self.focused = focused;
            self.frame(vec![]);
        }
    }

    // ---- looking ----
    /// Drawn, or there but scrolled out of view.
    pub fn sees(&self, text: &str) -> bool {
        self.drawn.iter().any(|t| t == text) || self.nodes.iter().any(|n| n.label == text || n.value == text)
    }
    /// In any frame so far, drawn or told to a screen reader.
    pub fn ever_saw(&self, text: &str) -> bool {
        self.history.contains(text)
    }
    fn control(&self, label: &str) -> &Node {
        let mut found = self.nodes.iter().filter(|n| n.label == label && n.focusable);
        found.next().unwrap_or_else(|| panic!("no control '{label}' in {:#?}", self.nodes))
    }
    pub fn value(&self, label: &str) -> String {
        self.control(label).value.clone()
    }
    pub fn rect(&self, label: &str) -> Rect {
        self.control(label).rect
    }
    pub fn disabled(&self, label: &str) -> bool {
        self.nodes.iter().any(|n| n.label == label && n.role == Role::Button && n.disabled)
    }
    /// The panels on screen, by accessible name.
    pub fn panels(&self) -> Vec<(String, Rect)> {
        let names = [
            "Notices",
            "Status",
            "Details",
            "Picture",
            "Confirmation",
            "Settings",
            "Setup",
            "Permissions",
            "Memory",
            "Guide",
        ];
        let ids = [
            "toasts",
            "pills",
            "content",
            "image",
            "confirm",
            "settings",
            "setup",
            "permissions",
            "memory",
            "guide",
        ];
        let shown = ids.iter().zip(names).zip([0, 1, 2, 3, 5, 6, 7, 8, 9, 10]);
        shown
            .filter(|(_, i)| self.overlays[*i].visible())
            .map(|((id, name), _)| {
                (name.into(), self.ctx.memory(|m| m.area_rect(egui::Id::unique(*id))).unwrap())
            })
            .collect()
    }

    // ---- doing ----
    fn ask(&mut self, label: &str, action: Action) {
        let target_node = self.control(label).id;
        let request = ActionRequest { action, target_tree: TreeId::ROOT, target_node, data: None };
        self.frame(vec![Event::AccessKitActionRequest(request)]);
        self.frame(vec![]);
    }
    /// Activates a control the way a screen reader does, wherever it is scrolled to.
    pub fn press(&mut self, label: &str) {
        self.ask(label, Action::Click);
    }
    pub fn press_focus(&mut self, label: &str) {
        self.ask(label, Action::Focus);
    }
    /// A real click at the control's place on screen.
    pub fn click(&mut self, label: &str) {
        self.click_at(self.control(label).rect.center());
    }
    pub fn click_at(&mut self, pos: Pos2) {
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(pos)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
        self.frame(vec![Event::PointerGone]);
    }
    fn chord(&mut self, key: Key, modifiers: Modifiers) {
        let event = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
        self.frame(vec![event(true)]);
        self.frame(vec![event(false)]);
    }
    pub fn key(&mut self, key: Key) {
        self.chord(key, Modifiers::NONE);
    }
    pub fn undo(&mut self) {
        self.chord(Key::Z, Modifiers::COMMAND);
    }
    /// Empties the focused field.
    pub fn erase(&mut self) {
        self.chord(Key::A, Modifiers::COMMAND);
        self.key(Key::Backspace);
    }
    /// What the window does with Esc: the topmost overlay that wants it gets it.
    pub fn escape(&mut self) {
        if let Some(o) = self.overlays.iter_mut().rev().find(|o| o.wants_escape()) {
            o.on_escape();
        }
        self.key(Key::Escape);
    }
}

fn texts(shape: &Shape, out: &mut Vec<String>) {
    match shape {
        Shape::Text(t) if !t.galley.text().is_empty() => out.push(t.galley.text().to_owned()),
        Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
        _ => {}
    }
}
