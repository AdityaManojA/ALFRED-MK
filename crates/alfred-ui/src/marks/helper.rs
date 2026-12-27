//! The card beside System Settings while the user allows something there: when it is up, where it goes and
//! what is on it. Pure.
use alfred_core::platform::{Grant, Perm};
use alfred_ui_kit::theme;
use egui::{Pos2, Rect, Vec2, pos2, vec2};

use super::draw::{CELL, Prim, cell, inside, line};
use super::scene::Ink;
use super::sheets::Measure;

/// Between two tests of the permission; a picture of the screen, to see whether that works, costs more.
const TEST_S: f64 = 1.0;
const PICTURE_S: f64 = 5.0;
/// The window has to be in view at least this often, else the user is somewhere else.
const LOST_S: f64 = 60.0;
/// "All set!" stays for this long; its tick draws itself first.
const DONE_S: f64 = 2.5;
const TICK_S: f64 = 0.45;
/// While the card is up, how often its place is looked at; and while it is out of view.
const LOOK_S: f64 = 0.25;
const WAIT_S: f64 = 0.5;
const HIGH: f32 = 75.0;
const GAP: f32 = 9.0;
const BUTTON: f32 = 24.0;
const TEXT_X: f32 = 75.0;
const DONE: &str = "All set!";

/// The window of System Settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Page {
    /// The app does not run.
    Closed,
    /// It runs, but shows no window here, or the user is at another app.
    Away,
    At(Rect),
}
impl Page {
    /// `front`: the user is at System Settings or at Alfred. A window behind another app is still listed.
    pub(crate) fn of(window: Option<Rect>, front: bool) -> Self {
        window.filter(|_| front).map_or(Page::Away, Page::At)
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Step {
    Over,
    Hidden,
    /// Beside this window.
    Beside(Rect),
}

pub(crate) struct Helper {
    pub(crate) which: Perm,
    /// The app to drag; "" when Alfred does not run from an app bundle.
    app: String,
    opened: bool,
    seen_at: f64,
    /// None until the first test.
    grant: Option<Grant>,
    done: Option<f64>,
    over: bool,
    /// "Reduce motion".
    pub(crate) still: bool,
}
impl Helper {
    pub(crate) fn new(which: Perm, app: &str, now: f64) -> Self {
        let app = app.to_owned();
        Self { which, app, opened: false, seen_at: now, grant: None, done: None, over: false, still: false }
    }
    /// What the test of the permission says.
    pub(crate) fn told(&mut self, grant: Grant, now: f64) {
        if grant == Grant::Unknown && self.grant.is_some() {
            return; // the other app was closed: no news
        }
        match (self.grant.replace(grant), grant) {
            // It was allowed all the time.
            (None | Some(Grant::Unknown), Grant::Granted) => self.over = true,
            (_, Grant::Granted) if self.done.is_none() => self.done = Some(now),
            _ => {}
        }
    }
    /// The user is done with it.
    pub(crate) fn close(&mut self) {
        self.over = true;
    }
    pub(crate) fn step(&mut self, page: Page, now: f64) -> Step {
        if let Page::At(_) = page {
            self.seen_at = now;
        }
        let closed = page == Page::Closed && self.opened;
        self.opened |= page != Page::Closed;
        let done = self.done.is_some_and(|at| now >= at + DONE_S);
        if self.over || done || closed || now >= self.seen_at + LOST_S {
            return Step::Over;
        }
        match page {
            Page::At(window) if self.grant.is_some() => Step::Beside(window),
            _ => Step::Hidden,
        }
    }
    /// Whether the permission still has to be watched.
    pub(crate) fn waits(&self) -> bool {
        self.done.is_none() && !self.over
    }
    /// Seconds until the next test.
    pub(crate) fn test_in(&self) -> f64 {
        if self.grant == Some(Grant::NotWorking) { PICTURE_S } else { TEST_S }
    }
    /// Seconds until the next look.
    pub(crate) fn next(&self, step: Step, now: f64) -> f64 {
        match self.done {
            Some(at) if !self.still && now < at + TICK_S => 1.0 / 30.0,
            _ if step == Step::Hidden => WAIT_S,
            _ => LOOK_S,
        }
    }
    /// macOS takes an app from outside only in these two lists.
    pub(crate) fn drags(&self) -> bool {
        self.waits() && !self.app.is_empty() && matches!(self.which, Perm::Accessibility | Perm::Screen)
    }
    fn words(&self) -> (String, String) {
        if self.done.is_some() {
            return (DONE.into(), format!("{} is allowed.", self.which.label()));
        }
        let app = if self.app.is_empty() { "ALFRED" } else { &self.app };
        let what = match self.which {
            // Before the first question of macOS the list has no line for it.
            _ if self.grant == Some(Grant::NotAsked) => {
                format!("There is no switch for this yet. Press Ask in {app} first.")
            }
            // Its switch works from the next start on.
            Perm::Screen if self.drags() => {
                format!("Drag this icon onto the list, turn {app} on and let macOS reopen it.")
            }
            Perm::Screen => format!("Turn on the switch beside {app} and let macOS reopen it."),
            _ if self.drags() => format!("Drag this icon onto the list and turn {app} on."),
            Perm::Browser => format!("Under {app}, turn on your browser."),
            Perm::Apps => format!("Under {app}, turn on every app in the list."),
            _ => format!("Turn on the switch beside {app}."),
        };
        (self.which.label().into(), what)
    }
    /// What it says, for a screen reader.
    pub(crate) fn spoken(&self) -> String {
        let (title, what) = self.words();
        format!("{title}. {what}")
    }
    pub(crate) fn size(&self, measure: Measure) -> Vec2 {
        let (title, what) = self.words();
        let text = measure(&title, theme::BODY, true).max(measure(&what, theme::BODY, false));
        vec2(TEXT_X + text + BUTTON + 3.0 * CELL, HIGH)
    }
    pub(crate) fn icon(at: Rect) -> Rect {
        Rect::from_min_size(at.min + vec2(15.0, 13.0), Vec2::splat(48.0))
    }
    pub(crate) fn shut(at: Rect) -> Rect {
        Rect::from_min_size(pos2(at.max.x - BUTTON - 2.0 * CELL, at.min.y + 2.0 * CELL), Vec2::splat(BUTTON))
    }
    /// All but the icon.
    pub(crate) fn paint(&self, at: Rect, now: f64) -> Vec<Prim> {
        let mut ink = Ink { out: vec![], left: 1.0 };
        ink.slab(at.shrink(CELL), 1.0, false);
        for prim in &mut ink.out {
            if let Prim::Cells { glow, .. } = prim {
                *glow = false;
            }
        }
        let (title, what) = self.words();
        ink.text(at.min + vec2(TEXT_X, 19.0), title, theme::BODY, theme::TEXT_BRIGHT, true);
        ink.text(at.min + vec2(TEXT_X, 39.0), what, theme::BODY, theme::TEXT, false);
        let (x, y) = cell(Self::shut(at).center());
        let cross = (-2..=2).flat_map(|i| [(x + i, y + i), (x + i, y - i)]).collect();
        ink.cells(cross, 2.0, theme::TEXT_MED, false);
        if let Some(since) = self.done {
            let (x, y) = cell(Self::icon(at).center());
            let mut tick = line((x - 5, y), (x - 2, y + 3));
            tick.extend(line((x - 1, y + 2), (x + 5, y - 4)));
            let share = if self.still { 1.0 } else { ((now - since) / TICK_S).clamp(0.0, 1.0) };
            tick.truncate((share * tick.len() as f64).ceil() as usize);
            // Three cells high, so that it reads from afar.
            let thick = tick.into_iter().flat_map(|(x, y)| (0..3).map(move |i| (x, y + i))).collect();
            ink.cells(thick, 2.0, theme::WHITE, false);
        }
        ink.out
    }
}

/// Under the window, right or left of it, else over its lower edge. `room`: the display without menu bar
/// and Dock.
pub(crate) fn place(size: Vec2, window: Rect, room: Rect) -> Rect {
    let c = window.center();
    let low = window.max.y - size.y;
    let wants: [Pos2; 3] = [
        pos2(c.x - size.x / 2.0, window.max.y + GAP),
        pos2(window.max.x + GAP, low),
        pos2(window.min.x - GAP - size.x, low),
    ];
    let free = wants.map(|want| inside(size, want, room)).into_iter().find(|r| !r.intersects(window));
    free.unwrap_or_else(|| inside(size, pos2(c.x - size.x / 2.0, low - GAP), room))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Rect = Rect { min: Pos2::new(300.0, 100.0), max: Pos2::new(1015.0, 700.0) };
    const ROOM: Rect = Rect { min: Pos2::new(0.0, 30.0), max: Pos2::new(1440.0, 830.0) };
    fn measure(text: &str, size: f32, _: bool) -> f32 {
        text.len() as f32 * size * 0.6
    }
    fn up(which: Perm) -> Helper {
        let mut h = Helper::new(which, "ALFRED", 0.0);
        h.told(Grant::Denied, 0.5);
        assert_eq!(h.step(Page::At(WINDOW), 1.0), Step::Beside(WINDOW));
        h
    }

    #[test]
    fn it_waits_for_the_window_says_all_set_and_goes() {
        let mut h = Helper::new(Perm::Screen, "ALFRED", 0.0);
        assert_eq!(h.step(Page::Closed, 0.0), Step::Hidden, "System Settings is still starting");
        assert_eq!(h.step(Page::At(WINDOW), 1.0), Step::Hidden, "not tested yet");
        h.told(Grant::Denied, 1.1);
        assert_eq!(h.step(Page::At(WINDOW), 1.2), Step::Beside(WINDOW));
        assert!(h.drags() && h.waits() && h.next(Step::Beside(WINDOW), 1.2) == LOOK_S);
        h.told(Grant::Denied, 2.0);
        h.told(Grant::Granted, 3.0);
        assert!(!h.waits() && !h.drags() && h.spoken().starts_with(DONE));
        assert!(h.next(Step::Beside(WINDOW), 3.1) < 0.05 && h.next(Step::Beside(WINDOW), 3.6) == LOOK_S);
        h.told(Grant::Granted, 4.0);
        assert_eq!(h.step(Page::At(WINDOW), 5.4), Step::Beside(WINDOW));
        assert_eq!(h.step(Page::At(WINDOW), 5.5), Step::Over);
    }

    #[test]
    fn it_goes_with_system_settings_and_never_stays_behind() {
        assert_eq!(up(Perm::Camera).step(Page::Closed, 2.0), Step::Over);
        let mut h = up(Perm::Camera);
        assert_eq!(h.step(Page::Away, 30.0), Step::Hidden, "on another Space");
        assert_eq!(h.step(Page::At(WINDOW), 59.0), Step::Beside(WINDOW));
        assert_eq!(h.step(Page::Away, 118.0), Step::Hidden);
        assert_eq!(h.step(Page::Away, 119.0), Step::Over);
        assert_eq!(
            Helper::new(Perm::Camera, "", 0.0).step(Page::Closed, LOST_S),
            Step::Over,
            "it never came"
        );
        let mut h = up(Perm::Camera);
        h.close();
        assert_eq!(h.step(Page::At(WINDOW), 2.0), Step::Over);
        // It works already: nothing to help with.
        let mut h = Helper::new(Perm::Camera, "ALFRED", 0.0);
        h.told(Grant::Granted, 0.1);
        assert!(!h.waits() && h.step(Page::At(WINDOW), 0.2) == Step::Over);
    }

    #[test]
    fn it_leaves_with_the_user_and_comes_back() {
        assert_eq!(Page::of(Some(WINDOW), true), Page::At(WINDOW));
        assert_eq!((Page::of(Some(WINDOW), false), Page::of(None, true)), (Page::Away, Page::Away));
        // System Settings stays open behind the other app.
        let mut h = up(Perm::Camera);
        assert_eq!(h.step(Page::of(Some(WINDOW), false), 2.0), Step::Hidden);
        assert_eq!(h.step(Page::of(Some(WINDOW), true), 40.0), Step::Beside(WINDOW));
        assert_eq!(h.step(Page::of(Some(WINDOW), false), 40.0 + LOST_S), Step::Over);
    }

    #[test]
    fn a_closed_app_is_no_news_and_what_was_allowed_before_is_no_success() {
        let mut h = up(Perm::Browser);
        h.told(Grant::Unknown, 2.0);
        assert!(h.waits() && h.grant == Some(Grant::Denied));
        h.told(Grant::Granted, 3.0);
        assert!(h.spoken().starts_with(DONE));
        let mut h = Helper::new(Perm::Browser, "ALFRED", 0.0);
        h.told(Grant::Unknown, 0.1);
        h.told(Grant::Granted, 1.0);
        assert!(h.over && h.done.is_none());
    }

    #[test]
    fn it_says_what_can_be_done_now() {
        let mut h = up(Perm::Screen);
        assert!(h.spoken().contains("reopen") && h.test_in() == TEST_S);
        h.told(Grant::NotWorking, 1.0);
        assert_eq!(h.test_in(), PICTURE_S);
        for which in [Perm::Microphone, Perm::Camera, Perm::Browser, Perm::Apps] {
            let mut h = Helper::new(which, "ALFRED", 0.0);
            h.told(Grant::NotAsked, 0.1);
            assert!(h.spoken().contains("Press Ask") && !h.spoken().contains("urn on"), "{which:?}");
            h.told(Grant::Denied, 1.0);
            assert!(!h.spoken().contains("Press Ask") && h.spoken().contains("urn on"), "{which:?}");
        }
    }

    #[test]
    fn only_two_lists_take_the_icon_and_only_from_an_app() {
        let drags: Vec<Perm> = Perm::ALL.into_iter().filter(|p| up(*p).drags()).collect();
        assert_eq!(drags, [Perm::Accessibility, Perm::Screen]);
        for which in Perm::ALL {
            assert_eq!(up(which).spoken().contains("Drag"), up(which).drags());
            assert!(!Helper::new(which, "", 0.0).drags(), "a bare program is no app");
        }
    }

    #[test]
    fn it_is_beside_the_window_and_on_the_display() {
        let size = up(Perm::Screen).size(&measure);
        let at = |x: f32, y: f32| {
            let window = Rect::from_min_size(pos2(x, y), WINDOW.size());
            let card = place(size, window, ROOM);
            assert!(ROOM.contains_rect(card), "{card:?}");
            (card, window)
        };
        let (card, window) = at(300.0, 100.0);
        assert!(card.min.y >= window.max.y && (card.center().x - window.center().x).abs() < CELL);
        let (card, window) = at(0.0, 225.0);
        assert!(card.min.x >= window.max.x, "no room below: at the right");
        let (card, window) = at(724.0, 225.0);
        assert!(card.max.x <= window.min.x, "then at the left");
        let (card, window) = at(360.0, 225.0);
        assert!(window.contains_rect(card), "no room at all: over its lower edge");
    }

    #[test]
    fn the_tick_draws_itself_but_not_with_reduce_motion() {
        let mut h = up(Perm::Screen);
        let at = Rect::from_min_size(Pos2::ZERO, h.size(&measure));
        assert!(Helper::icon(at).max.x < TEXT_X && at.contains_rect(Helper::shut(at)));
        h.told(Grant::Granted, 3.0);
        let (early, end) = (h.paint(at, 3.1), h.paint(at, 3.0 + TICK_S));
        assert!(early != end && end == h.paint(at, 5.0));
        h.still = true;
        assert_eq!(h.paint(at, 3.1), end);
        assert_eq!(h.next(Step::Beside(WINDOW), 3.1), LOOK_S);
        for prim in &end {
            if let Prim::Cells { colour, .. } | Prim::Text { colour, .. } | Prim::Fill { colour, .. } = prim {
                assert!(colour.r() == colour.g() && colour.g() == colour.b());
            }
        }
    }
}
