//! Accessibility snapshot, press, type, menus and windows.
//!
//! `snapshot` numbers the window's elements; `press` and `set_text` act on a number from the last
//! snapshot. The C calls are behind `Native`, so everything here is tested without a real app.
use std::collections::HashMap;
use std::sync::Arc;

use alfred_core::marks::{Area, Spot, rank};
use alfred_core::platform::{AxDriver, AxSnap, WinState, WindowInfo};
use alfred_core::proc::Cmd;
use alfred_core::tool::Cancel;
use alfred_core::{AlfredError, Core, Res, bail, user};
use parking_lot::Mutex;

use crate::{cut, quoted};

const MAX_ELEMENTS: usize = 200; // keeps the prompt small
const MAX_DEPTH: usize = 25; // Finder and Mail nest deep
const MAX_VISITED: usize = 2000; // stop walking huge lists after this many nodes

const PERMISSION_HINT: &str = "macOS has not given Alfred Accessibility access, so I cannot read or press \
                               anything in other apps. Allow it in System Settings > Privacy & Security > \
                               Accessibility (turn on Alfred, or the terminal running it), then ask again.";

/// Roles worth a number even without a label.
const ACTIONABLE: [&str; 11] = [
    "AXButton",
    "AXCheckBox",
    "AXRadioButton",
    "AXPopUpButton",
    "AXMenuButton",
    "AXTextField",
    "AXTextArea",
    "AXComboBox",
    "AXSearchField",
    "AXSlider",
    "AXTab",
];
/// Their text shows anyway.
const SKIP: [&str; 6] = ["AXImage", "AXRow", "AXCell", "AXColumn", "AXSplitter", "AXScrollBar"];
const MENUS: [&str; 2] = ["AXMenuBar", "AXMenu"];

// CGEventFlags bits
const SHIFT: u64 = 1 << 17;
const CONTROL: u64 = 1 << 18;
const OPTION: u64 = 1 << 19;
const COMMAND: u64 = 1 << 20;

/// An attribute value, as far as this module reads or writes them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Val<E> {
    Text(String),
    Bool(bool),
    El(E),
    Els(Vec<E>),
    Point(f64, f64),
    Size(f64, f64),
}
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct App {
    pub pid: i32,
    pub name: String,
}

/// The operating system calls.
pub(crate) trait Native: Send + Sync {
    type El: Clone + Send + Sync;
    fn trusted(&self) -> bool;
    /// The running app called `name` (case-insensitive).
    fn running(&self, name: &str) -> Option<App>;
    /// Regular apps only: no agents, no helpers.
    fn regular_apps(&self) -> Vec<App>;
    fn activate(&self, pid: i32);
    fn app_element(&self, pid: i32) -> Self::El;
    fn attr(&self, el: &Self::El, name: &str) -> Option<Val<Self::El>>;
    fn set(&self, el: &Self::El, name: &str, value: &Val<Self::El>) -> bool;
    fn act(&self, el: &Self::El, action: &str) -> bool;
    fn post_key(&self, code: u16, flags: u64, down: bool) -> bool;
    fn click(&self, x: f64, y: f64) -> bool;
    /// Usable area of the main screen (x, y, w, h), y counted from the top.
    fn visible_frame(&self) -> Option<(f64, f64, f64, f64)>;
}

/// macOS virtual key codes (US layout).
fn key_code(key: &str) -> Option<u16> {
    // the position in this string is the code
    const LETTERS: &str = "asdfhgzxcv\0bqweryt123465=97-80]ou[ip\0lj'k;\\,/nm.";
    Some(match key {
        "return" | "enter" => 36,
        "tab" => 48,
        "space" => 49,
        "`" => 50,
        "backspace" | "delete" => 51,
        "escape" | "esc" => 53,
        "del" => 117,
        "home" => 115,
        "end" => 119,
        "pageup" => 116,
        "pagedown" => 121,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        "f1" => 122,
        "f2" => 120,
        "f3" => 99,
        "f4" => 118,
        "f5" => 96,
        "f6" => 97,
        "f7" => 98,
        "f8" => 100,
        "f9" => 101,
        "f10" => 109,
        "f11" => 103,
        "f12" => 111,
        _ => {
            let mut chars = key.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else { return None };
            return LETTERS.chars().position(|l| l == c && c != '\0').and_then(|i| u16::try_from(i).ok());
        }
    })
}

/// "cmd+shift+n" as a key code and modifier flags.
fn parse_combo(combo: &str) -> Res<(u16, u64)> {
    let lower = combo.to_lowercase();
    let mut parts: Vec<&str> = lower.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
    let code = parts.pop().and_then(key_code).ok_or_else(|| user!("Unknown key {}.", quoted(combo)))?;
    let mut flags = 0;
    for part in parts {
        flags |= match part {
            "cmd" | "command" => COMMAND,
            "opt" | "option" | "alt" => OPTION,
            "ctrl" | "control" => CONTROL,
            "shift" => SHIFT,
            _ => bail!("Unknown modifier {}.", quoted(part)),
        };
    }
    Ok((code, flags))
}

/// Accessibility calls on Alfred itself run AppKit on the calling worker thread, which traps.
fn is_self(pid: i32) -> bool {
    pid.unsigned_abs() == std::process::id()
}

/// "File > New Window" as its names.
fn menu_names(path: &str) -> Vec<&str> {
    path.split('>').map(str::trim).filter(|p| !p.is_empty()).collect()
}
/// A menu title for comparing: menus say "Open…" where people say "open".
fn plain_title(s: &str) -> String {
    s.replace('…', "").replace("...", "").trim().to_lowercase()
}

/// "AXPopUpButton" -> "pop up button".
fn role_words(role: &str) -> String {
    let mut out = String::new();
    for c in role.strip_prefix("AX").unwrap_or(role).chars() {
        if c.is_uppercase() && !out.is_empty() {
            out.push(' ');
        }
        out.extend(c.to_lowercase());
    }
    out
}

pub(crate) struct Ax<N: Native> {
    core: Arc<Core>,
    native: N,
    /// Elements of the last snapshot; element n is refs[n - 1].
    refs: Mutex<Vec<N::El>>,
    /// Window id of the last list_windows -> its element.
    wins: Mutex<HashMap<String, N::El>>,
}

impl<N: Native> Ax<N> {
    pub(crate) fn new(core: Arc<Core>, native: N) -> Self {
        Self { core, native, refs: Mutex::default(), wins: Mutex::default() }
    }
    fn pause(&self, secs: f64) {
        self.core.clock.wait(secs, &Cancel::default());
    }
    fn need_trust(&self) -> Res<()> {
        if self.native.trusted() { Ok(()) } else { Err(AlfredError::needs_user(PERMISSION_HINT)) }
    }
    /// The text of an attribute; "" when it has none.
    fn text(&self, el: &N::El, name: &str) -> String {
        match self.native.attr(el, name) {
            Some(Val::Text(s)) => s,
            _ => String::new(),
        }
    }
    fn element(&self, el: &N::El, name: &str) -> Option<N::El> {
        match self.native.attr(el, name) {
            Some(Val::El(e)) => Some(e),
            _ => None,
        }
    }
    fn elements(&self, el: &N::El, name: &str) -> Vec<N::El> {
        match self.native.attr(el, name) {
            Some(Val::Els(v)) => v,
            _ => vec![],
        }
    }
    /// AXPosition and AXSize as (x, y, w, h).
    fn frame(&self, el: &N::El) -> Option<(f64, f64, f64, f64)> {
        match (self.native.attr(el, "AXPosition"), self.native.attr(el, "AXSize")) {
            (Some(Val::Point(x, y)), Some(Val::Size(w, h))) => Some((x, y, w, h)),
            _ => None,
        }
    }
    fn is_secure(&self, el: &N::El) -> bool {
        self.text(el, "AXSubrole") == "AXSecureTextField"
    }
    fn app_root(&self, name: &str) -> Res<N::El> {
        let app = self.native.running(name).ok_or_else(|| user!("{name} is not running."))?;
        if is_self(app.pid) {
            bail!("I cannot work in my own window.");
        }
        Ok(self.native.app_element(app.pid))
    }

    fn label(&self, el: &N::El) -> String {
        let title = self.text(el, "AXTitle");
        let value = self.text(el, "AXValue");
        let value = if value == title { String::new() } else { cut(&value, 200) };
        let mut parts = vec![title, self.text(el, "AXDescription"), value];
        if parts.iter().all(String::is_empty) {
            let spare = ["AXHelp", "AXPlaceholderValue", "AXIdentifier"];
            parts.extend(spare.iter().map(|name| self.text(el, name)).find(|s| !s.is_empty()));
        }
        let parts: Vec<&str> = parts
            .iter()
            .filter(|p| !p.starts_with("_NS:"))
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .collect();
        cut(&parts.join(" | ").split_whitespace().collect::<Vec<_>>().join(" "), 80)
    }

    fn front_window(&self, root: &N::El) -> Option<N::El> {
        self.element(root, "AXFocusedWindow")
            .or_else(|| self.element(root, "AXMainWindow"))
            .or_else(|| self.elements(root, "AXWindows").into_iter().next())
    }
    /// The elements of a window with their roles, from the top, until `visit` answers false. Menus and
    /// what only holds others are left out.
    fn walk(&self, win: N::El, mut visit: impl FnMut(N::El, &str) -> bool) {
        let mut stack = vec![(win, 0)];
        for _ in 0..MAX_VISITED {
            let Some((el, depth)) = stack.pop() else { break };
            let role = self.text(&el, "AXRole");
            if MENUS.contains(&role.as_str()) {
                continue;
            }
            if depth < MAX_DEPTH {
                let children = self.elements(&el, "AXChildren");
                stack.extend(children.into_iter().rev().map(|c| (c, depth + 1)));
            }
            if depth > 0 && !SKIP.contains(&role.as_str()) && !visit(el, &role) {
                break;
            }
        }
    }
    /// What an element is called on the screen, best first. Never the value of a field: it holds what
    /// the user typed.
    fn names(&self, el: &N::El, role: &str) -> Vec<String> {
        let value = if role == "AXStaticText" { "AXValue" } else { "AXPlaceholderValue" };
        let all = ["AXTitle", "AXDescription", value].map(|name| self.text(el, name));
        all.into_iter().filter(|s| !s.trim().is_empty()).collect()
    }
    /// The frame of an element, when its middle is not scrolled out of view.
    fn in_view(&self, el: &N::El) -> Option<Area> {
        let (x, y, w, h) = self.frame(el).filter(|f| f.2 > 1.0 && f.3 > 1.0)?;
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let ups = std::iter::successors(self.element(el, "AXParent"), |e| self.element(e, "AXParent"));
        for up in ups.take(MAX_DEPTH) {
            if ["AXScrollArea", "AXWindow"].contains(&self.text(&up, "AXRole").as_str())
                && let Some((x, y, w, h)) = self.frame(&up)
                && !((x..=x + w).contains(&cx) && (y..=y + h).contains(&cy))
            {
                return None;
            }
        }
        Some(Area { x: x as f32, y: y as f32, w: w as f32, h: h as f32 })
    }
    /// The items one level inside the menus that fit best, each at the title of its menu.
    fn in_menus(&self, titles: &[N::El], words: &str) -> Vec<(u8, Spot)> {
        let mut found = vec![];
        for title in titles {
            let (menu, at) = (self.text(title, "AXTitle"), self.in_view(title));
            let items =
                self.elements(title, "AXChildren").into_iter().flat_map(|m| self.elements(&m, "AXChildren"));
            for item in items {
                let name = self.text(&item, "AXTitle");
                if let (Some(rank), Some(at)) = (rank(&name, words), at) {
                    let via = format!("{menu} > {name}");
                    found.push((rank, Spot { name, kind: "menu item".into(), at, via }));
                }
            }
        }
        found
    }

    fn numbered(&self, n: usize) -> Res<N::El> {
        let found = n.checked_sub(1).and_then(|i| self.refs.lock().get(i).cloned());
        found.ok_or_else(|| user!("There is no element {n} in the last snapshot."))
    }

    fn window(&self, id: &str) -> Res<N::El> {
        self.need_trust()?;
        let known = || self.wins.lock().get(id).cloned();
        if let Some(win) = known() {
            return Ok(win);
        }
        self.list_windows()?;
        known().ok_or_else(|| user!("That window is no longer open."))
    }
}

impl<N: Native> AxDriver for Ax<N> {
    fn trusted(&self) -> bool {
        self.native.trusted()
    }
    fn permission_hint(&self) -> &'static str {
        PERMISSION_HINT
    }

    /// Starts or brings forward `name`; returns its real name.
    fn open_app(&self, name: &str) -> Res<String> {
        let name = name.trim();
        // a dash would be read by `open` as an option, a slash as a path to any bundle on disk
        if name.is_empty() || name.starts_with('-') || name.contains('/') {
            bail!("I could not find an app called {name}.");
        }
        let mut app = self.native.running(name);
        if app.is_none() {
            if !self.core.proc.run(&Cmd::new(["open", "-a", name]).timeout(10.0)).ok() {
                bail!("I could not find an app called {name}.");
            }
            // shortcut: looks 33 times in 10 s, use an NSWorkspace launch notification if this ever
            // runs outside a worker thread
            for _ in 0..33 {
                app = self.native.running(name);
                if app.is_some() {
                    break;
                }
                self.pause(0.3);
            }
        }
        let app = app.ok_or_else(|| user!("{name} did not start."))?;
        self.native.activate(app.pid);
        self.pause(0.4); // the window needs a moment to come forward
        Ok(app.name)
    }

    /// The front window of `app` as numbered lines: [N] Role "label" (disabled).
    fn snapshot(&self, app: &str) -> Res<AxSnap> {
        self.need_trust()?;
        let root = self.app_root(app)?;
        let win = self.front_window(&root);
        self.refs.lock().clear();
        let Some(win) = win else {
            return Ok(AxSnap { app: app.into(), window: "(no window open)".into(), elements: vec![] });
        };
        let (mut refs, mut lines) = (vec![], vec![]);
        self.walk(win.clone(), |el, role| {
            // a secure field's value is never read into the prompt
            let label = if self.is_secure(&el) { String::new() } else { self.label(&el) };
            if !label.is_empty() || ACTIONABLE.contains(&role) {
                let off = if matches!(self.native.attr(&el, "AXEnabled"), Some(Val::Bool(false))) {
                    " (disabled)"
                } else {
                    ""
                };
                refs.push(el);
                let role = role.strip_prefix("AX").unwrap_or(role);
                lines.push(format!("[{}] {role} \"{label}\"{off}", refs.len()));
            }
            refs.len() < MAX_ELEMENTS
        });
        *self.refs.lock() = refs;
        let mut window = self.text(&win, "AXTitle");
        if window.is_empty() {
            window = "(untitled)".into();
        }
        Ok(AxSnap { app: app.into(), window, elements: lines })
    }

    fn press(&self, n: usize) -> Res<String> {
        let el = self.numbered(n)?;
        if self.native.act(&el, "AXPress") {
            return Ok("pressed".into());
        }
        let (x, y, w, h) = self.frame(&el).ok_or_else(|| user!("That element has no position on screen."))?;
        let (x, y) = (x + w / 2.0, y + h / 2.0);
        if !self.native.click(x, y) {
            bail!("I could not click that element.");
        }
        Ok(format!("clicked at {},{}", x as i32, y as i32))
    }

    /// Fills a one-line field; in a text area that is not empty, inserts at the cursor.
    /// Secure (password) fields are refused: only the user types those.
    fn set_text(&self, n: usize, text: &str, submit: bool) -> Res<String> {
        let el = self.numbered(n)?;
        if self.is_secure(&el) {
            return Err(AlfredError::needs_user(
                "That is a password field. Please type the password yourself.",
            ));
        }
        let focused = self.native.set(&el, "AXFocused", &Val::Bool(true))
            || matches!(self.native.attr(&el, "AXFocused"), Some(Val::Bool(true)));
        // AXValue of a text area is the whole document; one that cannot be read may not be empty
        let insert = self.text(&el, "AXRole") == "AXTextArea"
            && !matches!(self.native.attr(&el, "AXValue"), Some(Val::Text(s)) if s.is_empty());
        let name = if insert { "AXSelectedText" } else { "AXValue" };
        if !self.native.set(&el, name, &Val::Text(text.into())) {
            if !focused {
                bail!("I could not put the cursor in that field."); // keys would land somewhere else
            }
            // the field refuses it: type it (argv, never part of the script)
            let script =
                "on run argv\ntell application \"System Events\" to keystroke (item 1 of argv)\nend run";
            let res = self.core.proc.osascript(script, &[text], 20.0);
            if !res.ok() {
                let why = res.err.trim();
                bail!("{}", if why.is_empty() { "Typing failed." } else { why });
            }
        }
        if submit {
            self.key("return")?;
        }
        Ok("typed".into())
    }

    fn key(&self, combo: &str) -> Res<String> {
        let (code, flags) = parse_combo(combo)?;
        self.need_trust()?; // macOS drops the key in silence without it
        for down in [true, false] {
            if !self.native.post_key(code, flags, down) {
                bail!("I could not press {combo}.");
            }
            self.pause(0.03);
        }
        Ok(format!("pressed {combo}"))
    }

    fn menu(&self, app: &str, path: &str) -> Res<String> {
        self.need_trust()?;
        let names = menu_names(path);
        let mut level = self.element(&self.app_root(app)?, "AXMenuBar");
        for (i, name) in names.iter().enumerate() {
            let items = level.map(|l| self.elements(&l, "AXChildren")).unwrap_or_default();
            let titles: Vec<String> = items.iter().map(|it| self.text(it, "AXTitle")).collect();
            let hit = titles.iter().position(|t| plain_title(t) == plain_title(name));
            let Some(hit) = hit.and_then(|h| items.get(h)) else {
                let have: Vec<String> = titles.into_iter().filter(|t| !t.is_empty()).collect();
                bail!("There is no menu item {}; there is: {}", quoted(name), cut(&have.join(", "), 300));
            };
            if i + 1 == names.len() {
                if !self.native.act(hit, "AXPress") {
                    bail!("{} could not be chosen. It may be disabled.", quoted(name));
                }
                return Ok(format!("chose {path}"));
            }
            level = self.elements(hit, "AXChildren").into_iter().next(); // its AXMenu
        }
        bail!("The menu path is empty.")
    }

    /// Every window of every regular app but Alfred; empty without the Accessibility permission. The
    /// ids are good until the next call.
    fn list_windows(&self) -> Res<Vec<WindowInfo>> {
        if !self.native.trusted() {
            return Ok(vec![]);
        }
        let (mut wins, mut out) = (HashMap::new(), vec![]);
        for app in self.native.regular_apps().into_iter().filter(|a| !is_self(a.pid)) {
            let root = self.native.app_element(app.pid);
            for (i, win) in self.elements(&root, "AXWindows").into_iter().enumerate() {
                let Some((x, y, w, h)) = self.frame(&win) else { continue };
                let id = format!("{}:{i}", app.pid);
                out.push(WindowInfo {
                    id: id.clone(),
                    app: app.name.clone(),
                    title: self.text(&win, "AXTitle"),
                    x: x as i32,
                    y: y as i32,
                    w: w as i32,
                    h: h as i32,
                });
                wins.insert(id, win);
            }
        }
        *self.wins.lock() = wins;
        Ok(out)
    }

    fn move_window(&self, id: &str, x: i32, y: i32, w: i32, h: i32) -> Res<()> {
        let win = self.window(id)?;
        let moved = self.native.set(&win, "AXPosition", &Val::Point(x.into(), y.into()));
        let sized = self.native.set(&win, "AXSize", &Val::Size(w.into(), h.into()));
        if !(moved || sized) {
            bail!("That window cannot be moved.");
        }
        Ok(())
    }

    fn set_window_state(&self, id: &str, state: WinState) -> Res<()> {
        let win = self.window(id)?;
        let set = |name: &str, on: bool| self.native.set(&win, name, &Val::Bool(on));
        let (ok, word) = match state {
            WinState::Maximize => {
                let (x, y, w, h) =
                    self.native.visible_frame().ok_or_else(|| user!("I could not find a screen."))?;
                return self.move_window(id, x as i32, y as i32, w as i32, h as i32);
            }
            WinState::Minimize => (set("AXMinimized", true), "minimize"),
            WinState::Restore => {
                let (full, small) = (set("AXFullScreen", false), set("AXMinimized", false));
                (full || small, "restore")
            }
            WinState::Fullscreen => (set("AXFullScreen", true), "fullscreen"),
            WinState::Close => {
                let button = self.element(&win, "AXCloseButton");
                (button.is_some_and(|b| self.native.act(&b, "AXPress")), "close")
            }
        };
        if !ok {
            bail!("That window would not {word}.");
        }
        Ok(())
    }

    fn spot(&self, n: usize) -> Option<Spot> {
        let el = self.numbered(n).ok()?;
        let role = self.text(&el, "AXRole");
        let kind = role_words(&role);
        let name = self.names(&el, &role).into_iter().next();
        let name = name.or_else(|| Some(self.text(&el, "AXHelp")).filter(|s| !s.is_empty()));
        Some(Spot {
            name: name.unwrap_or_else(|| kind.clone()),
            kind,
            at: self.in_view(&el)?,
            via: String::new(),
        })
    }

    fn find(&self, app: &str, words: &str) -> Res<Vec<Spot>> {
        self.need_trust()?;
        let root = self.app_root(app)?;
        // (rank, plain text comes after controls), what
        let mut hits: Vec<((u8, bool), Spot)> = vec![];
        let mut look = |el: N::El, role: &str| {
            let best = self.names(&el, role).into_iter().filter_map(|n| Some((rank(&n, words)?, n))).min();
            if let Some((rank, name)) = best
                && let Some(at) = self.in_view(&el)
            {
                let control = ACTIONABLE.contains(&role) || ["AXLink", "AXMenuBarItem"].contains(&role);
                hits.push(((rank, !control), Spot { name, kind: role_words(role), at, via: String::new() }));
            }
            true
        };
        if let Some(win) = self.front_window(&root) {
            self.walk(win, &mut look);
        }
        let bar = self.element(&root, "AXMenuBar");
        let titles = bar.map(|b| self.elements(&b, "AXChildren")).unwrap_or_default();
        for title in &titles {
            look(title.clone(), "AXMenuBarItem");
        }
        if hits.is_empty() {
            hits = self.in_menus(&titles, words).into_iter().map(|(rank, s)| ((rank, false), s)).collect();
        }
        let best = hits.iter().map(|h| h.0).min();
        let hits: Vec<Spot> = hits.into_iter().filter(|h| Some(h.0) == best).map(|h| h.1).collect();
        // a button and the group around it with the same name are one thing: the inner one
        let holds =
            |a: &Area, b: &Area| a.x <= b.x && a.y <= b.y && a.x + a.w >= b.x + b.w && a.y + a.h >= b.y + b.h;
        let outer = |i: usize| {
            hits.iter().enumerate().any(|(j, b)| {
                let a = &hits[i];
                i != j && a.via == b.via && holds(&a.at, &b.at) && (a.at != b.at || j < i)
            })
        };
        Ok((0..hits.len()).filter(|i| !outer(*i)).map(|i| hits[i].clone()).collect())
    }
}

#[cfg(test)]
#[path = "ax_tests.rs"]
mod tests;
