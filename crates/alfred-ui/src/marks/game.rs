//! Game mode: when it is on, and where everything goes meanwhile. Pure.
use alfred_core::config::Config;
use alfred_core::marks::rank;
use egui::{Pos2, Rect, pos2, vec2};

/// The share of a display at each side that a game leaves to ALFRED: what matters is in its middle.
const SIDE: f32 = 0.3;

/// The app in front.
#[derive(Debug, Clone, Default)]
pub(crate) struct Front {
    pub(crate) name: String,
    /// LSApplicationCategoryType of its bundle: "public.app-category.puzzle-games".
    pub(crate) category: String,
    pub(crate) pid: i32,
    pub(crate) windows: Vec<Rect>,
}
impl Front {
    /// `list`: the names the user gave, with commas between them.
    pub(crate) fn is_game(&self, list: &str) -> bool {
        // "games" itself, or a kind of them.
        let kind = self.category.rsplit(['.', '-']).next() == Some("games");
        kind || list.split(',').any(|name| rank(&self.name, name).is_some())
    }
    /// The display it fills. `screens`: each with the height of its notch, which macOS keeps black.
    // shortcut: a zoomed window on a Mac with a notch and a hidden Dock counts too; ask for the Space if that matters.
    pub(crate) fn fills(&self, screens: &[(Rect, f32)]) -> Option<Rect> {
        let full = |(s, notch): &&(Rect, f32)| {
            let least = s.with_min_y(s.min.y + notch).shrink(1.0);
            self.windows.iter().any(|w| w.contains_rect(least))
        };
        screens.iter().find(full).map(|s| s.0)
    }
}

/// Whether a game is in front, and the display it fills. Without the setting nothing is looked at, and only
/// of a game the `windows`.
pub(crate) fn decide(
    config: &Config,
    front: impl FnOnce() -> Option<Front>,
    windows: impl FnOnce(i32) -> Vec<Rect>,
    screens: &[(Rect, f32)],
) -> (bool, Option<Rect>) {
    if !config.flag("game_mode") {
        return (false, None);
    }
    let Some(mut front) = front().filter(|f| f.is_game(&config.str("game_apps"))) else {
        return (false, None);
    };
    front.windows = windows(front.pid);
    (true, front.fills(screens))
}

/// The parts of a display where cards may lie, the better one first.
pub(crate) fn sides(screen: Rect) -> [Rect; 2] {
    let wide = screen.width() * SIDE;
    [screen.with_min_x(screen.max.x - wide), screen.with_max_x(screen.min.x + wide)]
}
/// The orb follows this place instead of the pointer: the middle of the left edge, because games keep their
/// own signs in the corners.
pub(crate) fn park(screen: Rect) -> Pos2 {
    pos2(screen.min.x + 1.0, screen.center().y)
}
/// Where the parked orb and its bubble are; no card goes there.
pub(crate) fn parked(screen: Rect) -> Rect {
    Rect::from_center_size(sides(screen)[1].center(), vec2(screen.width() * SIDE, 200.0))
}
