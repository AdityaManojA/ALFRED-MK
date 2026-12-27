//! What the window shows: the text that comes from the events, and where everything goes.
use alfred_core::bus::{Event, Link, Role, State};
use alfred_core::paths::Paths;
use alfred_core::store::{atomic_write_json, read_json};
use alfred_ui_kit::theme;
use egui::{Color32, Pos2, Rect, Vec2, pos2, vec2};
use serde_json::json;

pub(crate) const SIZE: Vec2 = vec2(1120.0, 720.0);
pub(crate) const MIN_SIZE: Vec2 = vec2(920.0, 600.0);
pub(crate) const HEADER: f32 = 44.0;
pub(crate) const FOOTER: f32 = 26.0;
pub(crate) const CAPTION_CHARS: usize = 220;
pub(crate) const YOU_CHARS: usize = 140;
pub(crate) const FOOTER_HINT: &str = "F4 mute  ·  F11 fullscreen  ·  Esc stop";
const STANDING_BY: &str = "Standing by.";

pub(crate) fn title(name: &str) -> String {
    name.to_uppercase()
}
/// One line of at most `limit` characters, ending in an ellipsis when cut.
pub(crate) fn elide(text: &str, limit: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= limit {
        return text;
    }
    let cut: String = text.chars().take(limit.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}
pub(crate) fn status_word(state: State, muted: bool) -> &'static str {
    match state {
        _ if muted => "Muted",
        State::Offline => "Offline",
        State::Initialising => "Connecting",
        State::Idle => "Ready",
        State::Listening => "Listening",
        State::Thinking => "Thinking",
        State::Speaking => "Speaking",
        State::Sleeping => "Sleeping",
        State::Muted => "Muted",
    }
}

/// The text on the window, kept up to date from the bus events.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct View {
    pub name: String,
    pub state: State,
    pub muted: bool,
    pub caption: String,
    pub you: String,
    pub link: String,
    pub retry: bool,
    pub audio: String,
    pub audio_tip: String,
    pub file: String,
    /// How many things of the setup are left.
    pub setup: usize,
}
impl View {
    pub fn new(name: String) -> Self {
        Self {
            name,
            state: State::Initialising,
            muted: false,
            caption: STANDING_BY.into(),
            you: String::new(),
            link: String::new(),
            retry: false,
            audio: String::new(),
            audio_tip: String::new(),
            file: String::new(),
            setup: 0,
        }
    }
    /// The quiet line about the setup; None when nothing is left.
    pub fn setup_line(&self) -> Option<String> {
        let things = if self.setup == 1 { "thing" } else { "things" };
        (self.setup > 0).then(|| format!("Setup: {} {things} left", self.setup))
    }
    pub fn is_muted(&self) -> bool {
        self.muted || self.state == State::Muted
    }
    pub fn status(&self) -> (&'static str, Color32) {
        let word = status_word(self.state, self.muted);
        let colour = match word {
            "Listening" => theme::TEXT,
            "Speaking" | "Thinking" => theme::PRI,
            "Muted" => theme::MUTED_C,
            _ => theme::TEXT_DIM,
        };
        (word, colour)
    }
    pub fn apply(&mut self, event: &Event) {
        match event {
            Event::StateChanged { state } => self.state = *state,
            // SetMuted too: the word changes at once when the tray or the hotkey asks for it.
            Event::MicMuted { muted } | Event::SetMuted { muted } => self.muted = *muted,
            Event::LinkStatus { link, detail, retry_in_s } => {
                self.retry = *link == Link::Offline;
                let mut text = match link {
                    Link::Online => String::new(),
                    _ if !detail.is_empty() => detail.clone(),
                    Link::Offline => "Offline".into(),
                    Link::Connecting => "Connecting".into(),
                };
                if self.retry && *retry_in_s > 0.0 {
                    text += &format!(" · retry in {} s", retry_in_s.round());
                }
                self.link = elide(&text, 80);
            }
            Event::Transcript { role: Role::User, text, .. } => {
                self.you = format!("You said: {}", elide(text, YOU_CHARS))
            }
            Event::Transcript { role: Role::Alfred, text, .. } => self.caption = elide(text, CAPTION_CHARS),
            Event::AudioStatus { input, output, ok, detail } => {
                let or = |s: &str, other: &str| if s.is_empty() { other.to_owned() } else { s.to_owned() };
                self.audio = if *ok {
                    "Audio ready".into()
                } else {
                    elide(&format!("Audio: {}", or(detail, "unavailable")), 80)
                };
                self.audio_tip = format!("In: {}\nOut: {}", or(input, "default"), or(output, "default"));
            }
            Event::ChatCleared => {
                self.caption = STANDING_BY.into();
                self.you.clear();
                self.file.clear();
            }
            _ => {}
        }
    }
}

/// Where the fixed parts go.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Areas {
    pub header: Rect,
    pub footer: Rect,
    /// Between the two; what the overlays get.
    pub middle: Rect,
    pub orb: Rect,
    pub caption: Rect,
    pub you: Rect,
    pub input: Rect,
    /// The row of buttons under it.
    pub quick: Rect,
    pub file: Rect,
}
impl Areas {
    pub fn new(window: Rect) -> Self {
        let (header, rest) = window.split_top_bottom_at_y(window.min.y + HEADER);
        let (middle, footer) = rest.split_top_bottom_at_y(window.max.y - FOOTER);
        let mut bottom = middle.max.y - 16.0;
        // From the bottom up, 6 px apart.
        let mut row = |width: f32, height: f32| {
            let top = bottom - height;
            bottom = top - 6.0;
            Rect::from_min_size(pos2(middle.center().x - width / 2.0, top), vec2(width, height))
        };
        let wide = middle.width() - 48.0;
        let (file, quick, input) = (row(wide, 16.0), row(600.0, 28.0), row(600.0, 42.0));
        let (you, caption) = (row(wide, 18.0), row(640.0, 88.0)); // four lines of 22
        let orb = Rect::from_min_max(
            pos2(middle.min.x + 24.0, middle.min.y),
            pos2(middle.max.x - 24.0, (caption.min.y - 6.0).max(middle.min.y)),
        );
        Self { header, footer, middle, orb, caption, you, input, quick, file }
    }
    /// For the video: one can go on typing while it plays.
    pub fn above_you(&self) -> Rect {
        self.middle.with_max_y(self.you.min.y)
    }
}

const STATE_FILE: &str = "ui_state.json";

/// Where the window was, from data/ui_state.json: {"x", "y", "width", "height"} in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Place {
    pub pos: Pos2,
    pub size: Vec2,
}
impl Place {
    /// None (centre it) without a saved place, or when its title bar would be on no screen.
    pub fn load(paths: &Paths, screens: &[Rect]) -> Option<Self> {
        let saved = read_json(&paths.data_file(STATE_FILE), json!({}), false)
            .map_err(|e| log::warn!("the window position was not read: {e}"))
            .ok()?;
        let n = |k: &str| saved[k].as_f64().map(|v| v as f32).filter(|v| v.abs() < 1e5);
        let size = vec2(n("width").unwrap_or(SIZE.x), n("height").unwrap_or(SIZE.y)).max(MIN_SIZE);
        let pos = pos2(n("x")?, n("y")?);
        screens.iter().find_map(|screen| {
            // It may have been saved on a bigger screen.
            let size = size.min(screen.size()).max(MIN_SIZE);
            let grip = Rect::from_min_size(pos, vec2(size.x, 28.0)).shrink2(vec2(60.0, 0.0));
            screen.intersects(grip).then_some(Self { pos, size })
        })
    }
    /// Other keys in the file stay.
    pub fn save(&self, paths: &Paths) -> alfred_core::Res<()> {
        let file = paths.data_file(STATE_FILE);
        let mut data = read_json(&file, json!({}), true)?;
        let numbers = [("x", self.pos.x), ("y", self.pos.y), ("width", self.size.x), ("height", self.size.y)];
        for (key, value) in numbers {
            data[key] = json!(value.round() as i64);
        }
        atomic_write_json(&file, &data, 2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::testkit::TestBed;

    fn view(events: &[Event]) -> View {
        let mut v = View::new("Alfred".into());
        events.iter().for_each(|e| v.apply(e));
        v
    }
    fn says(role: Role, text: &str) -> Event {
        Event::Transcript { role, text: text.into(), is_final: true }
    }

    #[test]
    fn every_state_has_its_word() {
        use State::*;
        let words = [
            (Offline, "Offline"),
            (Initialising, "Connecting"),
            (Idle, "Ready"),
            (Listening, "Listening"),
            (Thinking, "Thinking"),
            (Speaking, "Speaking"),
            (Sleeping, "Sleeping"),
            (Muted, "Muted"),
        ];
        for (state, word) in words {
            assert_eq!(view(&[Event::StateChanged { state }]).status().0, word);
            assert_eq!(status_word(state, true), "Muted");
        }
        assert_eq!(view(&[]).status().0, "Connecting");
    }

    #[test]
    fn mute_follows_the_request_and_the_hardware() {
        assert!(view(&[Event::SetMuted { muted: true }]).is_muted());
        assert!(!view(&[Event::MicMuted { muted: true }, Event::SetMuted { muted: false }]).is_muted());
        assert!(view(&[Event::StateChanged { state: State::Muted }]).is_muted());
    }

    #[test]
    fn captions_are_cut() {
        let mut v = view(&[
            says(Role::Alfred, &"word ".repeat(100)),
            says(Role::User, &"é".repeat(500)),
            says(Role::System, "ignored"),
        ]);
        // 219 characters end after a space here, and that space goes.
        assert!(v.caption.ends_with("word…") || v.caption.chars().count() == CAPTION_CHARS);
        assert!(v.caption.chars().count() <= CAPTION_CHARS);
        assert_eq!(v.you, format!("You said: {}…", "é".repeat(YOU_CHARS - 1)));
        assert_eq!(elide("short \n text", 140), "short text");
        assert_eq!(elide("abcdef", 6), "abcdef");
        assert_eq!(elide("abcdefg", 6), "abcde…");
        v.apply(&Event::ChatCleared);
        assert_eq!((v.caption.as_str(), v.you.as_str()), ("Standing by.", ""));
    }

    #[test]
    fn link_and_retry() {
        let link = |link, detail: &str, retry_in_s| {
            let v = view(&[Event::LinkStatus { link, detail: detail.into(), retry_in_s }]);
            (v.link, v.retry)
        };
        let s = |t: &str, r| (t.to_owned(), r);
        assert_eq!(link(Link::Offline, "No internet", 8.0), s("No internet · retry in 8 s", true));
        assert_eq!(link(Link::Offline, "", 0.0), s("Offline", true));
        assert_eq!(link(Link::Connecting, "", 3.0), s("Connecting", false));
        assert_eq!(link(Link::Online, "anything", 0.0), s("", false));
    }

    #[test]
    fn audio_line() {
        let audio = |ok, detail: &str| {
            let (input, output) = ("Mic".into(), String::new());
            view(&[Event::AudioStatus { input, output, ok, detail: detail.into() }])
        };
        assert_eq!(audio(true, "").audio, "Audio ready");
        assert_eq!(audio(true, "").audio_tip, "In: Mic\nOut: default");
        assert_eq!(audio(false, "").audio, "Audio: unavailable");
        assert_eq!(audio(false, "no permission").audio, "Audio: no permission");
    }

    #[test]
    fn the_parts_fit_without_touching() {
        for size in [MIN_SIZE, SIZE, vec2(2560.0, 1440.0)] {
            let window = Rect::from_min_size(Pos2::ZERO, size);
            let a = Areas::new(window);
            assert_eq!((a.header.height(), a.footer.height()), (44.0, 26.0));
            assert_eq!((a.input.width(), a.input.height()), (600.0, 42.0));
            let rows = [a.header, a.orb, a.caption, a.you, a.input, a.quick, a.file, a.footer];
            assert!(rows.windows(2).all(|r| r[0].max.y <= r[1].min.y));
            assert!(rows.iter().all(|r| window.contains_rect(*r)));
            assert!(crate::orb::globe_radius(a.orb.width(), a.orb.height()) * 2.5 < a.orb.height());
        }
    }

    #[test]
    fn the_place_is_kept_when_a_screen_shows_it() {
        let bed = TestBed::new();
        let paths = &bed.core.paths;
        let main = Rect::from_min_size(Pos2::ZERO, vec2(1512.0, 982.0));
        let left = Rect::from_min_size(pos2(-1920.0, 0.0), vec2(1920.0, 1080.0));
        assert_eq!(Place::load(paths, &[main]), None);
        let place = Place { pos: pos2(-1500.0, 80.0), size: vec2(1000.0, 700.0) };
        place.save(paths).unwrap();
        assert_eq!(Place::load(paths, &[main, left]), Some(place));
        assert_eq!(Place::load(paths, &[main]), None); // that screen was unplugged
        Place { pos: pos2(0.0, 25.0), size: vec2(3000.0, 1800.0) }.save(paths).unwrap(); // a bigger one
        assert_eq!(Place::load(paths, &[main]).unwrap().size, main.size());
        let file = paths.data_file(STATE_FILE);
        std::fs::write(&file, r#"{"x": 5, "y": 6, "width": 10, "note": "kept"}"#).unwrap();
        let small = Place::load(paths, &[main]).unwrap();
        assert_eq!((small.pos, small.size), (pos2(5.0, 6.0), vec2(920.0, 720.0)));
        small.save(paths).unwrap();
        assert!(std::fs::read_to_string(&file).unwrap().contains("kept"));
        std::fs::write(&file, "not json").unwrap();
        assert_eq!(Place::load(paths, &[main]), None);
        small.save(paths).unwrap();
        assert_eq!(Place::load(paths, &[main]), Some(small));
    }
}
