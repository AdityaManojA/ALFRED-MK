//! The orb beside the pointer, its bubble and the pills of tools at work. Pure. It is drawn in points
//! from the middle of the orb, so the picture stays the same while only its panel moves.
use alfred_core::bus::{Event, Role, State};
use alfred_core::job::{JobEnd, Part};
use alfred_ui_kit::theme;
use egui::{Pos2, Rect, Vec2, pos2, vec2};

use super::draw::{self, CELL, Cell, LIT, Prim};
use super::scene::{FADE_S, Ink, part, wrap};
use super::sheets::Measure;

const FRAME_S: f64 = 1.0 / 60.0;
/// While it is up: how often the pointer is looked at and the picture may change.
const LOOK_S: f64 = 1.0 / 30.0;
/// How far behind the pointer it is.
const LAG_S: f64 = 0.07;
/// The user's words go so long after the last of them: the end of a sentence may never come.
const WORDS_S: f64 = 20.0;
/// It stays this long after the last sign of life.
const IDLE_S: f64 = 1.5;
const PREVIEW_S: f64 = 2.0;
const SIZE: f32 = 13.0;
const LINE: f32 = 17.0;
const WIDE: f32 = 300.0;
const PAD: Vec2 = vec2(12.0, 9.0);
/// Lines of the reply, and of the user's words, that are seen at once.
const REPLY_LINES: usize = 7;
const WORDS_LINES: usize = 4;
/// From the pointer to the orb, and from the orb to its bubble.
const AWAY: Vec2 = vec2(18.0, 16.0);
const GAP: f32 = 12.0;
/// Room for the meter, the dots or the hint under the words.
const ROW: f32 = 15.0;
/// Characters a second: with the voice, when the text is far ahead of it, and when nobody speaks.
const VOICE: f64 = 17.0;
const HURRY: f64 = 30.0;
const FAST: f64 = 90.0;
/// A pointer slower than this, on its way to the bubble, wants to reach it.
const SLOW: f32 = 250.0;
const PILL_H: f32 = 8.0 * CELL;
/// Quicker tools get no pill; a job with a panel shows it only at its start and at its end.
const PILL_WAIT_S: f64 = 0.25;
const PILL_START_S: f64 = 3.0;
const PILL_HOLD_S: f64 = 1.4;
const MOST_PILLS: usize = 3;

/// The radius for a value of the setting `pointer_orb`; None is off.
pub(crate) fn radius(setting: &str) -> Option<f32> {
    match setting {
        "off" => None,
        "small" => Some(4.5),
        "large" => Some(12.0),
        _ => Some(7.5),
    }
}
/// What a pill says of a tool, a dim and a bright part; None: it speaks for itself.
pub(super) fn doing(tool: &str) -> Option<(String, String)> {
    let (verb, thing) = match tool {
        "show_on_screen" | "go_to_sleep" | "shutdown_alfred" | "clear_chat" | "random_pick" => return None,
        "browser_task" => ("Working in", "the browser"),
        "app_task" => ("Working in", "an app"),
        "delegate_task" => ("Working on", "several parts"),
        "web_search" => ("Searching", "the web"),
        "screen_process" | "screen_find" => ("Reading", "the screen"),
        "browser_control" => ("Using", "the browser"),
        "open_app" => ("Opening", "an app"),
        "ask_claude" => ("Asking", "Claude"),
        "save_memory" => ("Remembering", "this"),
        "recall_memory" => ("Looking in", "memory"),
        "weather_report" => ("Checking", "the weather"),
        "news_brief" => ("Reading", "the news"),
        "search_documents" => ("Searching", "your files"),
        "gmail_manager" => ("Checking", "your mail"),
        "calendar_sync" => ("Checking", "the calendar"),
        "send_message" => ("Preparing", "a message"),
        "spotify_control" => ("Asking", "Spotify"),
        _ => return Some(("Using".into(), tool.replace('_', " "))),
    };
    Some((verb.into(), thing.into()))
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Words,
    Dots,
    Reply,
}
struct Bubble {
    kind: Kind,
    text: String,
    lines: Vec<String>,
    count: usize,
    /// The widest line.
    wide: f32,
    /// So many characters were there `at` that time.
    typed: f64,
    at: f64,
    /// When the text last changed.
    changed: f64,
    born: f64,
    until: f64,
}
struct Pill {
    id: u64,
    label: (String, String),
    /// The job has a panel too.
    steps: bool,
    born: f64,
    end: Option<(JobEnd, f64)>,
}
impl Pill {
    fn seen(&self, now: f64) -> bool {
        now >= self.born + PILL_WAIT_S
            && (!self.steps || self.end.is_some() || now < self.born + PILL_START_S)
    }
    /// When it changes by itself, while nothing else looks.
    fn turns(&self) -> f64 {
        self.end.map_or(self.born + PILL_WAIT_S, |e| e.1 + PILL_HOLD_S + FADE_S)
    }
}
/// What the panel shows besides the state of the companion.
pub(crate) struct Look<'a> {
    /// The last microphone levels, oldest first, and the level of ALFRED's voice.
    pub(crate) levels: &'a [f32],
    pub(crate) voice: f32,
    /// How to end the conversation.
    pub(crate) hint: &'a str,
    /// The orb is on its way as the crosshair.
    pub(crate) away: bool,
    pub(crate) measure: Measure<'a>,
}
pub(crate) struct Companion {
    /// None: off, only the pills show, at the bottom centre.
    pub(crate) radius: Option<f32>,
    /// Reduce Motion.
    pub(crate) still: bool,
    /// The middle of the orb.
    pub(crate) at: Pos2,
    pub(crate) left: bool,
    pub(crate) up: bool,
    /// The box to type in: the orb and its bubble keep off it.
    pub(crate) avoid: Option<Rect>,
    /// How much further from the pointer it is, to get past that box.
    past: f32,
    /// It waits for the pointer, which is on its way to the bubble or on it.
    held: bool,
    pointer: Pos2,
    looked: f64,
    /// Where the pointer was at the last look its speed was taken from.
    pace: (Pos2, f64),
    pub(crate) state: State,
    /// Until then it shows although nothing goes on.
    stays: f64,
    preview: f64,
    /// (it shows, since when)
    shows: (bool, f64),
    bubble: Option<Bubble>,
    pills: Vec<Pill>,
}
impl Default for Companion {
    fn default() -> Self {
        Self {
            radius: radius(""),
            still: false,
            at: Pos2::ZERO,
            left: false,
            up: false,
            avoid: None,
            past: 0.0,
            held: false,
            pointer: Pos2::ZERO,
            looked: 0.0,
            pace: (Pos2::ZERO, 0.0),
            state: State::Idle,
            stays: f64::NEG_INFINITY,
            preview: f64::NEG_INFINITY,
            shows: (false, f64::NEG_INFINITY),
            bubble: None,
            pills: vec![],
        }
    }
}

impl Companion {
    pub(crate) fn event(&mut self, event: &Event, now: f64, measure: Measure) {
        match event {
            Event::StateChanged { state } => self.state_is(*state, now),
            // What was still on its way when he stopped listening opens nothing.
            Event::Transcript { role: Role::User, text, is_final: false } => {
                if !matches!(self.state, State::Muted | State::Sleeping | State::Offline) {
                    self.say(Kind::Words, text, now, measure);
                }
            }
            // Of a typed line there is no bubble yet, and it opens none.
            Event::Transcript { role: Role::User, text, .. } if self.kind(now) == Some(Kind::Words) => {
                self.say(Kind::Words, text, now, measure);
                self.ends(now + 0.8);
            }
            // The complete text comes once more after the end; that must not open it again.
            Event::Transcript { role: Role::Alfred, text, is_final }
                if !is_final || self.kind(now) == Some(Kind::Reply) =>
            {
                self.say(Kind::Reply, text, now, measure);
                if !self.answering() {
                    self.linger(now);
                }
            }
            Event::Interrupt => self.ends(now),
            Event::Job { id, name, step, end, .. } => self.job(*id, name, step.is_some(), *end, now),
            _ => {}
        }
    }
    pub(crate) fn preview(&mut self, now: f64) {
        self.preview = now + PREVIEW_S;
    }
    /// Everything goes.
    pub(crate) fn clear(&mut self) {
        (self.bubble, self.stays) = (None, f64::NEG_INFINITY);
        self.pills.clear();
    }
    /// None also for a bubble that has ended and only fades: nothing brings it back.
    fn kind(&self, now: f64) -> Option<Kind> {
        self.bubble.as_ref().filter(|b| b.until > now).map(|b| b.kind)
    }
    fn answering(&self) -> bool {
        matches!(self.state, State::Speaking | State::Thinking)
    }
    fn ends(&mut self, at: f64) {
        if let Some(b) = &mut self.bubble {
            b.until = b.until.min(at);
        }
    }
    fn state_is(&mut self, state: State, now: f64) {
        self.state = state;
        match (state, self.kind(now)) {
            (State::Thinking, None | Some(Kind::Words)) => self.open(Kind::Dots, now),
            (State::Thinking | State::Speaking, Some(Kind::Reply)) => {
                if let Some(b) = &mut self.bubble {
                    b.until = f64::INFINITY; // it goes on
                }
            }
            (State::Thinking | State::Speaking, _) => {} // the reply takes the place of what is there
            (State::Listening, _) => {}                  // the next words replace what is there
            (_, Some(Kind::Reply)) => self.linger(now),
            _ => self.ends(now),
        }
    }
    /// The bubble changes what it is for; it does not pop up again.
    fn open(&mut self, kind: Kind, now: f64) {
        let born = self.bubble.as_ref().filter(|b| b.until > now).map_or(now, |b| b.born);
        self.bubble = Some(Bubble {
            kind,
            text: String::new(),
            lines: vec![],
            count: 0,
            wide: 0.0,
            typed: 0.0,
            at: now,
            changed: now,
            born,
            until: f64::INFINITY,
        });
    }
    fn say(&mut self, kind: Kind, text: &str, now: f64, measure: Measure) {
        let goes_on = |b: &Bubble| {
            // The user's words are corrected as they come; a reply only grows, anything else is a new one.
            kind == Kind::Words || text.starts_with(&b.text) || b.text.starts_with(text)
        };
        if !self.bubble.as_ref().is_some_and(|b| b.kind == kind && b.until > now && goes_on(b)) {
            self.open(kind, now);
        }
        let Some(b) = &mut self.bubble else { return };
        if kind == Kind::Words {
            b.until = now + WORDS_S;
        }
        if b.text == text {
            return;
        }
        b.lines = wrap(text, WIDE, &|t| measure(t, SIZE, false));
        b.count = b.lines.iter().map(|l| l.chars().count()).sum();
        b.wide = b.lines.iter().map(|l| measure(l, SIZE, false)).fold(0.0, f32::max);
        (b.text, b.changed) = (text.into(), now);
    }
    /// The reply is over: it stays as long as it takes to read, longer for a longer one.
    fn linger(&mut self, now: f64) {
        if let Some(b) = &mut self.bubble {
            let rest = (b.count as f64 - b.typed).max(0.0) / FAST;
            b.until = now + rest + (b.count as f64 * 0.045).clamp(2.5, 12.0);
        }
    }
    fn job(&mut self, id: u64, name: &str, steps: bool, end: Option<JobEnd>, now: f64) {
        if let Some(end) = end {
            // One that nobody saw yet needs no tick, but that it failed must be seen.
            self.pills.retain(|p| p.id != id || end != JobEnd::Done || now >= p.born + PILL_WAIT_S);
            if let Some(p) = self.pills.iter_mut().find(|p| p.id == id) {
                p.born = p.born.min(now - PILL_WAIT_S);
                p.end = Some((end, now));
            }
            if self.state == State::Thinking && self.kind(now).is_none() {
                self.open(Kind::Dots, now);
            }
            return;
        }
        // Of these the steps tell more than the tool: they know how it ended.
        let twice = !steps && matches!(name, "browser_task" | "app_task" | "delegate_task");
        if twice || self.pills.iter().any(|p| p.id == id) {
            return;
        }
        if let Some(label) = doing(name) {
            self.pills.push(Pill { id, label, steps, born: now, end: None });
        }
    }

    /// Goes on to `now`; seconds until the next look, None while nothing is up. `allowed`: ALFRED's own
    /// window is not in front.
    pub(crate) fn step(&mut self, now: f64, pointer: Pos2, screens: &[Rect], allowed: bool) -> Option<f64> {
        let speaking = self.state == State::Speaking;
        let on_it = self.held && self.bubble_box().is_some_and(|r| r.expand(9.0).contains(pointer));
        if let Some(b) = &mut self.bubble {
            let rate = match b.kind {
                Kind::Reply if speaking && b.count as f64 - b.typed > 150.0 => HURRY,
                Kind::Reply if speaking => VOICE,
                _ => FAST,
            };
            b.typed = if self.still { f64::MAX } else { b.typed + (now - b.at) * rate };
            (b.typed, b.at) = (b.typed.min(b.count as f64), now);
            if on_it && b.until > now {
                b.until = b.until.max(now + 1.0);
            }
        }
        self.bubble.take_if(|b| now >= b.until + FADE_S);
        self.pills.retain(|p| p.end.is_none_or(|e| now < e.1 + PILL_HOLD_S + FADE_S));

        // The session thinks for as long as a job runs; its panel tells more than three dots.
        let works = self.pills.iter().any(|p| p.steps && p.end.is_none());
        if works && self.kind(now) == Some(Kind::Dots) {
            self.ends(now);
        }
        let pills = self.pills.iter().any(|p| p.seen(now));
        let lively = (self.answering() && !(works && self.state == State::Thinking))
            || self.state == State::Listening
            || self.bubble.is_some();
        if pills || lively {
            self.stays = now + IDLE_S;
        }
        let orb = self.radius.is_some();
        let on = (allowed && (pills || (orb && now < self.stays))) || (orb && now < self.preview);
        let first = on && !self.shows.0 && now >= self.shows.1 + FADE_S;
        if on != self.shows.0 {
            self.shows = (on, now);
        }
        self.follow(now, pointer, screens, first);
        if self.is_up(now) {
            let changes = now < self.shows.1 + FADE_S || self.at.distance(self.target(screens)) > 0.5;
            return Some(if changes && !self.still { FRAME_S } else { LOOK_S });
        }
        let ends = self.bubble.iter().map(|b| b.until + FADE_S);
        let next = ends.chain(self.pills.iter().map(Pill::turns)).filter(|t| t.is_finite() && *t > now);
        next.min_by(f64::total_cmp).map(|t| t - now)
    }
    pub(crate) fn is_up(&self, now: f64) -> bool {
        self.shows.0 || (now < self.shows.1 + FADE_S && !self.still)
    }

    fn follow(&mut self, now: f64, pointer: Pos2, screens: &[Rect], first: bool) {
        let dt = (now - self.looked).clamp(0.001, 0.05);
        self.held &= self.bubble.is_some();
        // Two looks can be close together: a speed needs some time between them.
        let (from, since) = self.pace;
        if first || now - since > 0.025 {
            let way = pointer - from;
            if let Some(r) = self.bubble_box().filter(|_| way != Vec2::ZERO && !first) {
                let towards = way.dot(r.center() - from) > 0.0;
                let slow = way.length() / ((now - since).min(0.1) as f32) < SLOW;
                self.held = r.expand(9.0).contains(pointer) || (slow && towards);
            }
            self.pace = (pointer, now);
        }
        (self.pointer, self.looked) = (pointer, now);
        self.choose_side(screens);
        let to = self.target(screens);
        let near = self.at.distance(to) <= 0.5;
        self.at = if first || near || self.still {
            to
        } else {
            self.at + (to - self.at) * (1.0 - (-dt / LAG_S).exp()) as f32
        };
    }
    fn screen(&self, screens: &[Rect]) -> Rect {
        let on = screens.iter().find(|s| s.contains(self.pointer)).or(screens.first());
        on.copied().unwrap_or(Rect::EVERYTHING)
    }
    /// It stays on the side it has until the screen runs out there.
    fn choose_side(&mut self, screens: &[Rect]) {
        let Some(r) = self.radius else {
            (self.left, self.up, self.past) = (false, true, 0.0);
            return;
        };
        let (s, p) = (self.screen(screens), self.pointer);
        let wide = AWAY.x + 2.0 * r + GAP + if self.bubble.is_some() { WIDE + 2.0 * PAD.x } else { 180.0 };
        let fits = |left: bool| if left { p.x - wide >= s.min.x } else { p.x + wide <= s.max.x };
        self.left ^= !fits(self.left) && fits(!self.left);
        // Room for the whole bubble at once: it must not turn over while it grows.
        let bubble = if self.bubble.is_some() { REPLY_LINES as f32 * LINE + 2.0 * PAD.y } else { PILL_H };
        let tall = AWAY.y + 2.0 * r + bubble + MOST_PILLS as f32 * (PILL_H + CELL);
        // The way past the box on that side; 0 when it does not lie there.
        let past = |up: bool| {
            let far = p + vec2(if self.left { -wide } else { wide }, if up { -tall } else { tall });
            let there = self.avoid.filter(|b| b.intersects(Rect::from_two_pos(p, far)));
            there.map_or(0.0, |b| if up { p.y - b.min.y } else { b.max.y - p.y })
        };
        let fits = |up: bool| {
            let far = tall + past(up);
            if up { p.y - far >= s.min.y } else { p.y + far <= s.max.y }
        };
        let sides = [self.up, !self.up];
        let free = sides.into_iter().find(|up| fits(*up) && past(*up) == 0.0);
        let up = free.or_else(|| sides.into_iter().find(|up| fits(*up))).unwrap_or(self.up);
        (self.up, self.past) = (up, past(up));
    }
    /// Where the orb wants to be.
    fn target(&self, screens: &[Rect]) -> Pos2 {
        if self.held {
            return self.at;
        }
        let Some(r) = self.radius else {
            let s = self.screen(screens);
            return pos2(s.center().x - 80.0, s.max.y - 24.0); // under the caption
        };
        let away = AWAY + Vec2::splat(r) + vec2(0.0, self.past);
        let side = |back: bool| if back { -1.0 } else { 1.0 };
        self.pointer + vec2(away.x * side(self.left), away.y * side(self.up))
    }

    /// Of `size`, the next one in the column beside the orb; `used` is what lies there already.
    fn beside(&self, size: Vec2, used: f32) -> Rect {
        let off = self.radius.map_or(0.0, |r| r + GAP);
        let size = (size / CELL).ceil() * CELL;
        let x = if self.left { -off - size.x } else { off };
        let y = if self.up { PILL_H / 2.0 - used - size.y } else { used - PILL_H / 2.0 };
        draw::snap(Rect::from_min_size(pos2(x, y) + Vec2::splat(0.1), size - Vec2::splat(0.2)))
    }
    /// Which lines are seen: the last ones that are typed.
    fn lines(b: &Bubble) -> std::ops::Range<usize> {
        let (mut left, mut end) = (b.typed.ceil() as usize, 0usize);
        for line in &b.lines {
            if left == 0 && end > 0 {
                break;
            }
            left = left.saturating_sub(line.chars().count());
            end += 1;
        }
        let most = if b.kind == Kind::Words { WORDS_LINES } else { REPLY_LINES };
        end.saturating_sub(most)..end
    }
    fn bubble_rect(&self, b: &Bubble) -> Rect {
        let size = match b.kind {
            Kind::Dots => vec2(42.0, PILL_H),
            Kind::Words => vec2(WIDE, Self::lines(b).len().max(1) as f32 * LINE + ROW) + 2.0 * PAD,
            // As soon as there is a second line the width stands still.
            Kind::Reply => {
                let wide = if b.lines.len() > 1 { WIDE } else { b.wide.clamp(30.0, WIDE) };
                vec2(wide, Self::lines(b).len().max(1) as f32 * LINE) + 2.0 * PAD
            }
        };
        self.beside(size, 0.0)
    }
    /// The bubble, on the desktop.
    pub(crate) fn bubble_box(&self) -> Option<Rect> {
        self.bubble.as_ref().filter(|_| self.radius.is_some()).map(|b| {
            let r = self.bubble_rect(b);
            r.translate(self.at.to_vec2())
        })
    }

    /// The picture and the box it needs, both from the middle of the orb.
    pub(crate) fn paint(&self, now: f64, look: &Look) -> (Vec<Prim>, Rect) {
        let since = part(now - self.shows.1, FADE_S);
        let share = match (self.still, self.shows.0) {
            (true, on) => f32::from(u8::from(on)),
            (_, true) => since,
            (_, false) => 1.0 - since,
        };
        let mut ink = Ink { out: vec![], left: share };
        let mut all = Rect::from_center_size(Pos2::ZERO, Vec2::ZERO);
        if let Some(r) = self.radius {
            all = all.expand(r + GAP);
            if !look.away {
                self.orb(&mut ink, r, now, look);
            }
        }
        let mut used = 0.0;
        if let Some(b) = self.bubble.as_ref().filter(|_| self.radius.is_some()) {
            let r = self.bubble_rect(b);
            let left = if now < b.until || self.still { 1.0 } else { 1.0 - part(now - b.until, FADE_S) };
            let pop = if self.still { 1.0 } else { part(now - b.born, 0.15) };
            ink.left = share.min(left).min(pop);
            self.bubble(&mut ink, b, r, now, look);
            all = all.union(r);
            used = r.height() + CELL;
        }
        let seen = self.pills.iter().filter(|p| p.seen(now));
        for p in seen.rev().take(MOST_PILLS) {
            let wide = (look.measure)(&format!("{} {}", p.label.0, p.label.1), 12.0, false);
            let r = self.beside(vec2(wide + 42.0, PILL_H), used);
            let gone = p.end.map_or(0.0, |e| part(now - e.1 - PILL_HOLD_S, FADE_S));
            ink.left = share.min(1.0 - gone);
            self.pill(&mut ink, p, r, now, look);
            all = all.union(r);
            used += r.height() + CELL;
        }
        (ink.out, draw::snap(all).expand(2.0 * CELL))
    }
    fn orb(&self, ink: &mut Ink, r: f32, now: f64, look: &Look) {
        let mic = look.levels.last().copied().unwrap_or_default();
        let level = match self.state {
            State::Speaking => look.voice,
            State::Listening => mic,
            _ => 0.0,
        };
        let level = if self.still || !level.is_finite() { 0.0 } else { level.clamp(0.0, 1.0) };
        let around =
            |far: f32| draw::cells_in(Rect::from_center_size(Pos2::ZERO, Vec2::splat(2.0 * far + 9.0)));
        let from_mid = |k: &Cell| draw::centre(*k).distance(draw::centre((0, 0)));
        let wide = r * (1.0 + 0.4 * level);
        let mut cells: Vec<Cell> = around(wide).filter(|k| from_mid(k) <= wide).collect();
        if level == 0.0 && !self.still && now.rem_euclid(4.7) < 0.13 {
            cells.retain(|k| k.1.abs() <= (r / CELL / 3.0) as i32); // a blink
        }
        if level > 0.12 && self.state == State::Speaking {
            let far = r * 1.4 + (now * 14.0).rem_euclid(f64::from(GAP) - 3.0) as f32; // a ripple
            let on = |k: &Cell| (from_mid(k) - far).abs() < CELL / 2.0;
            cells.extend(around(far).filter(|k| on(k) && draw::keep(*k, 0.6)));
        }
        dots(ink, cells, theme::WHITE);
    }
    fn bubble(&self, ink: &mut Ink, b: &Bubble, r: Rect, now: f64, look: &Look) {
        let runs = (b.kind != Kind::Reply && !self.still).then_some(now);
        plate(ink, r, runs);
        // The tail, towards the orb.
        let x = if self.left { r.max.x } else { r.min.x - 2.0 * CELL };
        let tail = Rect::from_min_size(pos2(x, 0.0), vec2(2.0 * CELL, CELL)).translate(vec2(0.1, 0.1));
        ink.cells(draw::cells_in(tail).collect(), LIT, theme::PRI_DIM, false);
        if b.kind == Kind::Dots {
            return self.thinking(ink, r.center(), now);
        }
        let (seen, mut at) = (Self::lines(b), r.min + PAD);
        let before: usize = b.lines[..seen.start].iter().map(|l| l.chars().count()).sum();
        let mut left = (b.typed.ceil() as usize).saturating_sub(before);
        for (i, line) in b.lines[seen.clone()].iter().enumerate() {
            let typed: String = line.chars().take(left).collect();
            left -= typed.chars().count();
            let fades = i == 0 && seen.start > 0;
            let colour = if fades { theme::TEXT_DIM } else { theme::TEXT_BRIGHT };
            ink.text(at, typed, SIZE, colour, false);
            at.y += LINE;
        }
        if seen.start > 0 {
            let (top, tall) = (r.min.y + PAD.y, seen.len() as f32 * LINE);
            let thumb = (tall * seen.len() as f32 / seen.end as f32).max(2.0 * CELL);
            let low = Rect::from_min_size(pos2(r.max.x - 2.0 * CELL, top + tall - thumb), vec2(CELL, thumb));
            ink.cells(draw::cells_in(low).collect(), LIT, theme::PRI_DIM, false);
            if b.typed < b.count as f64 {
                let (x, y) = draw::cell(pos2(r.max.x - 2.5 * CELL, top + tall + 0.1)); // more is coming
                ink.cells(vec![(x - 1, y), (x + 1, y), (x, y + 1)], LIT, theme::WHITE, false);
            }
        }
        if b.kind == Kind::Words {
            at.y = r.max.y - PAD.y - ROW + 4.0;
            let quiet = look.levels.iter().rev().take(12).all(|l| *l < 0.06);
            if quiet && now - b.changed > 1.0 {
                self.thinking(ink, at + vec2(12.0, 6.0), now); // the answer is on its way
            } else {
                meter(ink, at, look.levels);
            }
            let wide = (look.measure)(look.hint, 10.0, false);
            let to = pos2(r.max.x - PAD.x - wide, at.y);
            ink.text(to, look.hint.into(), 10.0, theme::TEXT_MED, false);
        }
    }
    fn thinking(&self, ink: &mut Ink, at: Pos2, now: f64) {
        three(ink, at, if self.still { 1 } else { (now * 3.0).rem_euclid(3.0) as i32 });
    }
    fn pill(&self, ink: &mut Ink, p: &Pill, r: Rect, now: f64, look: &Look) {
        plate(ink, r, None);
        sign(ink, r.left_center() + vec2(15.0, 0.0), p.end.map(|e| e.0), if self.still { 0.0 } else { now });
        // The dim word, then the bright one, typed.
        let typed = if self.still { 99 } else { ((now - p.born - PILL_WAIT_S) * 60.0) as usize };
        let (verb, thing) = &p.label;
        let at = r.min + vec2(27.0, 4.5);
        ink.text(at, verb.chars().take(typed).collect(), 12.0, theme::TEXT_MED, false);
        let next = at + vec2((look.measure)(&format!("{verb} "), 12.0, false), 0.0);
        let left = typed.saturating_sub(verb.chars().count());
        ink.text(next, thing.chars().take(left).collect(), 12.0, theme::TEXT_BRIGHT, false);
    }
}

/// Three dots; the one that is `on` is bright and a little higher.
pub(super) fn three(ink: &mut Ink, at: Pos2, on: i32) {
    let (x, y) = draw::cell(at);
    for i in 0..3 {
        let (left, top) = (x - 4 + 3 * i, y - i32::from(i == on));
        let dot = vec![(left, top), (left + 1, top), (left, top + 1), (left + 1, top + 1)];
        ink.cells(dot, LIT, if i == on { theme::WHITE } else { theme::PRI_DIM }, false);
    }
}
/// Squares on a dark bed, without the light around them that the marks have.
fn dots(ink: &mut Ink, cells: Vec<Cell>, colour: egui::Color32) {
    ink.cells(draw::bed(&cells), CELL, theme::DARK.gamma_multiply(0.8), false);
    ink.cells(cells, LIT, colour, false);
}
/// A dark box with a dim border; `runs`: a bright piece runs along it.
pub(super) fn plate(ink: &mut Ink, r: Rect, runs: Option<f64>) {
    let (edge, inner) = (draw::outline(r, false), r.shrink(CELL));
    let mut bed = draw::bed(&edge);
    bed.retain(|k| !inner.contains(draw::centre(*k)));
    let dark = theme::BG.gamma_multiply(0.94);
    ink.surface(inner, dark);
    ink.cells(bed, CELL, dark, false);
    let lit = runs.map(|now| {
        let start = (now * 70.0) as usize;
        (0..8).map(|i| edge[(start + i) % edge.len()]).collect::<Vec<_>>()
    });
    ink.cells(edge, LIT, theme::PRI_DIM, false);
    ink.cells(lit.unwrap_or_default(), LIT, theme::WHITE, false);
}
/// A spinner; once it is over a tick, a cross, a square (stopped) or an exclamation mark (it asks).
pub(super) fn sign(ink: &mut Ink, at: Pos2, end: Option<JobEnd>, now: f64) {
    const ROUND: [Cell; 8] = [(0, -2), (1, -1), (2, 0), (1, 1), (0, 2), (-1, 1), (-2, 0), (-1, -1)];
    let (x, y) = draw::cell(at);
    let mut put = |cells: &[Cell], colour| {
        ink.cells(cells.iter().map(|k| (x + k.0, y + k.1)).collect(), LIT, colour, false);
    };
    match end {
        None => {
            let head = (now * 8.0).rem_euclid(8.0) as usize;
            for (i, k) in ROUND.iter().enumerate() {
                let colour = match (head + 8 - i) % 8 {
                    0 => theme::WHITE,
                    1 | 2 => theme::PRI_DIM,
                    _ => theme::BORDER_B,
                };
                put(&[*k], colour);
            }
        }
        Some(JobEnd::Done) => put(&[(-2, 0), (-1, 1), (0, 0), (1, -1), (2, -2)], theme::WHITE),
        Some(JobEnd::Failed) => put(
            &[(-2, -2), (-1, -1), (0, 0), (1, 1), (2, 2), (2, -2), (1, -1), (-1, 1), (-2, 2)],
            theme::WHITE,
        ),
        Some(JobEnd::Asks) => put(&[(0, -2), (0, -1), (0, 0), (0, 2)], theme::WHITE),
        Some(JobEnd::Stopped) => {
            let all: Vec<Cell> = (-1..=1).flat_map(|i| (-1..=1).map(move |j| (i, j))).collect();
            put(&all, theme::PRI_DIM);
        }
    }
}
/// The sign of one part of a divided job, once the job is `over` too: a dot while it waits.
pub(super) fn part_sign(ink: &mut Ink, at: Pos2, part: Part, over: bool, now: f64) {
    match part {
        Part::Works if !over => sign(ink, at, None, now),
        Part::Works => sign(ink, at, Some(JobEnd::Stopped), now),
        Part::Ended(end) => sign(ink, at, Some(end), now),
        Part::Waits => {
            let (x, y) = draw::cell(at);
            ink.cells(vec![(x, y)], LIT, theme::PRI_DIM, false);
        }
    }
}
/// A small row of bars that follows the microphone.
pub(super) fn meter(ink: &mut Ink, at: Pos2, levels: &[f32]) {
    let ((x, y), mut lit, mut dim) = (draw::cell(at), vec![], vec![]);
    for (i, level) in levels.iter().rev().take(12).rev().enumerate() {
        for row in 0..4 {
            let on = row <= (level * 4.0).round() as i32;
            if on { &mut lit } else { &mut dim }.push((x + 2 * i as i32, y + 3 - row));
        }
    }
    ink.cells(dim, LIT, theme::BORDER_B, false);
    ink.cells(lit, LIT, theme::WHITE, false);
}
