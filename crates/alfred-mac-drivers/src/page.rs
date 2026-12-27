//! Browser tabs: reads and drives the page in the user's own Safari or Chrome-family browser, with
//! their logins, through AppleScript's JavaScript bridge.
//!
//! Each browser needs "Allow JavaScript from Apple Events" turned on once. JavaScript, addresses
//! and typed text travel as osascript arguments, never inside the script. Every wait is an
//! AppleScript `delay` inside the one call, so nothing here sleeps. The page's side is page.js.
use std::sync::{Arc, LazyLock};
use std::time::{SystemTime, UNIX_EPOCH};

use alfred_core::marks::{Area, Bit, Spot};
use alfred_core::platform::{PageDriver, PageSnap, TabInfo};
use alfred_core::proc::Cmd;
use alfred_core::{AlfredError, Core, Res, Value, bail, json, user};
use regex::Regex;

use crate::osa::{stroke, tell};
use crate::{cut, page_js, quoted};

/// Between the fields of a tab, and alone for "no window": no page text or address is just this.
const SEP: &str = "\u{1f}";
/// Alone: the page did not answer. A message box (alert, confirm) stops all scripts of its page.
const STUCK: &str = "\u{1e}";
/// Alone: no page script can run in this tab.
const DEAD: &str = "\u{1d}";
const GONE: &str = "That tab is no longer open.";
/// What AppleScript says for the address of an empty Safari tab.
const NO_URL: &str = "missing value";
const STUCK_SAYS: &str = "The page does not answer: a message box of the page is probably open. Read it \
                          to the user, or press Enter for OK or Escape for Cancel";

fn browser_named(name: &str) -> Option<&'static str> {
    Some(match name {
        "safari" => "Safari",
        "chrome" | "google chrome" => "Google Chrome",
        "brave" | "brave browser" => "Brave Browser",
        "edge" | "microsoft edge" => "Microsoft Edge",
        _ => return None,
    })
}
fn browser_with_bundle(id: &str) -> Option<&'static str> {
    Some(match id {
        "com.apple.safari" => "Safari",
        "com.google.chrome" => "Google Chrome",
        "com.brave.browser" => "Brave Browser",
        "com.microsoft.edgemac" => "Microsoft Edge",
        _ => return None,
    })
}
fn key_code(key: &str) -> Option<u8> {
    Some(match key {
        "enter" | "return" => 36,
        "tab" => 48,
        "escape" | "esc" => 53,
        "space" => 49,
        "down" => 125,
        "up" => 126,
        "left" => 123,
        "right" => 124,
        "pagedown" => 121,
        "pageup" => 116,
        "home" => 115,
        "end" => 119,
        "backspace" | "delete" => 51,
        _ => return None,
    })
}
fn tab(app: &str) -> &'static str {
    if app == "Safari" { "current tab" } else { "active tab" }
}
fn title(app: &str) -> &'static str {
    if app == "Safari" { "name" } else { "title" }
}
/// AppleScript that runs `found` on the tab (t, the i-th of window w, titled n) whose id, SEP and address are
/// argv item 1. It returns "found <n>" or "none".
/// `get windows` gives windows by id; a plain `windows` loop holds them by number, and `found` may
/// reorder them. A window that has no tabs is skipped.
fn find_tab(app: &str, found: &str) -> String {
    let title = title(app);
    format!(
        "if not (it is running) then return \"none\"\nconsidering case\n\
         set c to item 1 of argv\nrepeat with w in (get windows)\nset ts to {{}}\ntry\nset ts to tabs of w\nend try\n\
         set i to 0\nrepeat with t in ts\nset i to i + 1\nset n to ({title} of t) as text\n\
         if ({id} & (character id 31) & ((URL of t) as text)) is c then\n\
         {found}\nreturn \"found \" & n\nend if\n\
         end repeat\nend repeat\nend considering\nreturn \"none\"",
        id = if app == "Safari" { "((id of w) as text) & \":\" & i" } else { "((id of t) as text)" }
    )
}
/// AppleScript that brings the tab found by find_tab to the front.
fn bring(app: &str) -> String {
    let (pick, small) = if app == "Safari" {
        ("set current tab of w to t", "miniaturized")
    } else {
        ("set active tab index of w to i", "minimized")
    };
    format!(
        "{pick}\ntry\nif {small} of w then set {small} of w to false\nend try\n\
         set index of w to 1\nactivate"
    )
}
/// AppleScript expression that runs argv item n as JavaScript in the front tab.
fn js(app: &str, n: u8) -> String {
    if app == "Safari" {
        format!("do JavaScript (item {n} of argv) in current tab of front window")
    } else {
        format!("execute active tab of front window javascript (item {n} of argv)")
    }
}
/// AppleScript lines that run argv item 2 (page_js::check) until it says more than "wait", at most
/// `tries` times 0.1 s; the answer is in s.
fn settle(app: &str, tries: u32) -> String {
    let run = js(app, 2);
    // Safari has no such property; there an unreadable page runs out of tries
    let dead = if app == "Safari" { "false" } else { "not (loading of active tab of front window)" };
    format!(
        "set s to \"wait\"\nset misses to 0\nrepeat {tries} times\ndelay 0.1\nset s to missing value\ntry\n\
         with timeout of 5 seconds\nset s to {run}\nend timeout\non error m number e\n\
         if e is -1712 then\nset s to item 4 of argv\nexit repeat\nend if\nend try\n\
         if s is missing value then\nset s to \"wait\"\nset misses to misses + 1\n\
         if misses > 20 and {dead} then\nset s to item 5 of argv\nexit repeat\nend if\n\
         else if s is not \"wait\" then\nexit repeat\nend if\nend repeat"
    )
}
/// A number no earlier action had, also in a page that the Back button brings back.
fn action_id() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |d| d.as_millis() as u64)
}

/// The app that `defaults export` names for web links, if it is one this module can drive.
fn default_from_plist(xml: &str) -> Option<&'static str> {
    // this nested dict repeats the LSHandlerRole keys with "-" as the value
    static NESTED: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"(?s)<key>LSHandlerPreferredVersions</key>\s*<dict>.*?</dict>").ok());
    static PAIR: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"<key>(LSHandler\w+)</key>\s*<string>([^<]*)</string>").ok());
    let flat = NESTED.as_ref()?.replace_all(xml, "");
    for handler in flat.split("</dict>") {
        let get = |key: &str| {
            let found = PAIR.as_ref()?.captures_iter(handler).find(|c| &c[1] == key)?;
            Some(found[2].trim().to_lowercase())
        };
        if matches!(get("LSHandlerURLScheme").as_deref(), Some("https" | "http")) {
            return browser_with_bundle(&get("LSHandlerRoleAll")?);
        }
    }
    None
}

/// What a spoken tab name may match: as said, its host, and both without the ending.
fn tab_candidates(query: &str) -> Vec<String> {
    static TLD: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"\.(com|org|net|io|co|ai|app|edu|gov|in|me|dev|xyz|so)$").ok());
    let without_ending = |s: &str| match TLD.as_ref() {
        Some(r) => r.replace(s, "").into_owned(),
        None => s.to_owned(),
    };
    let raw = query.trim().to_lowercase();
    let rest = raw.split_once("://").map_or(raw.as_str(), |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.strip_prefix("www.").unwrap_or(host);
    let bare = match raw.strip_prefix("https://").or_else(|| raw.strip_prefix("http://")) {
        Some(r) => r.strip_prefix("www.").unwrap_or(r),
        None => &raw,
    }
    .trim_end_matches('/');
    let mut out: Vec<String> = vec![];
    for cand in [raw.clone(), host.into(), without_ending(host), bare.into(), without_ending(bare)] {
        if cand.chars().count() >= 2 && !out.contains(&cand) {
            out.push(cand);
        }
    }
    out
}

/// The tabs that fit a spoken name: those with this very title, else with it in the title or site, else
/// in the rest of the address. Of several, the one in front is meant; the same page twice counts once.
fn matching<'a>(tabs: &'a [TabInfo], query: &str) -> Vec<&'a TabInfo> {
    let whole = query.trim().to_lowercase();
    let mut names = tab_candidates(query);
    if whole.contains("://") {
        names.retain(|n| n.contains('.')); // a full address means that site, not any with its name
    }
    let host = |t: &TabInfo| {
        let rest = t.url.split_once("://").map_or(t.url.as_str(), |u| u.1);
        rest.split(['/', '?', '#']).next().unwrap_or_default().to_lowercase()
    };
    let exact = |t: &TabInfo| t.title.trim().to_lowercase() == whole;
    let mut found: Vec<&TabInfo> = tabs.iter().filter(|t| exact(t)).collect();
    for c in &names {
        for all in [false, true] {
            if found.is_empty() {
                let has = |t: &&TabInfo| {
                    let place = if all { t.url.to_lowercase() } else { host(t) };
                    t.title.to_lowercase().contains(c) || place.contains(c)
                };
                found = tabs.iter().filter(has).collect();
            }
        }
    }
    if let Some(front) = found.iter().find(|t| t.active) {
        return vec![front];
    }
    let mut one: Vec<&TabInfo> = vec![];
    for t in found {
        if !one.iter().any(|o| o.url == t.url && o.title == t.title) {
            one.push(t);
        }
    }
    one
}

/// A page script's refusal as a sentence.
fn refusal(out: &Value, target: &str) -> AlfredError {
    let text = |key: &str| cut(out[key].as_str().unwrap_or_default(), 400);
    let (what, say, target) = (text("what"), text("say"), quoted(target));
    match out["err"].as_str().unwrap_or_default() {
        "none" => user!("Nothing on the page matches {target}."),
        "notext" => user!("The words {target} are not on this page, as far as it is loaded."),
        "moved" => user!("That number is no longer {}: the page has changed. Look again.", quoted(&say)),
        "many" => {
            user!(
                "Several things match {target}: {say}. Say which one with a word from next to it, as in 'Add milk'."
            )
        }
        "covered" => {
            user!("{} is covered by: \"{say}\". Close that first, or work in it.", quoted(&what))
        }
        "hidden" => user!("{} is there, but not visible.", quoted(&what)),
        "select" => user!("{} is a list: choose one of its options instead of clicking.", quoted(&say)),
        "nooption" => user!("That list has no option {target}. It has: {say}."),
        "nofield" => user!("{} is not a text field.", quoted(&say)),
        "disabled" => user!("{} cannot be used now: the page has it disabled.", quoted(&say)),
        "frame" => user!("That part belongs to another site, and I cannot work inside it."),
        "end" => user!("Nothing moved: this is the {say} of the page."),
        "file" => AlfredError::needs_user("That picks a file from the Mac. Please choose the file yourself."),
        "password" => AlfredError::needs_user("That is a password field. Please type the password yourself."),
        _ => user!("The page did not do that."),
    }
}

/// What an action did.
struct Did {
    what: String,
    /// What it changed on the page.
    say: String,
    failed: bool,
    /// The page has not taken the Enter that a script sent: only a real key will do.
    enter: bool,
    /// The field does not have what was typed.
    wrong: bool,
}
impl Did {
    fn sentence(&self) -> String {
        let parts = [self.what.as_str(), self.say.as_str()];
        parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(". ")
    }
}

/// A part of the page that a tab shows, in the page's own pixels from the top left of what is shown.
pub(crate) struct Part {
    pub title: String,
    /// Width and height of what is shown.
    pub shown: (f64, f64),
    pub at: Area,
}
/// The place of a part of the page in the front window of an app; None when it is not certain.
pub(crate) type OnScreen = Box<dyn Fn(&str, &Part) -> Option<Area> + Send + Sync>;

pub(crate) struct Page {
    core: Arc<Core>,
    on_screen: OnScreen,
}
impl Page {
    pub(crate) fn new(core: Arc<Core>, on_screen: OnScreen) -> Self {
        Self { core, on_screen }
    }
    fn tell(&self, app: &str, body: &str, argv: &[&str], timeout: f64) -> Res<String> {
        tell(&*self.core.proc, app, body, argv, timeout)
    }
    fn stroke(&self, app: &str, keys: &str, argv: &[&str]) -> Res<()> {
        self.core.may_send_input()?;
        stroke(&*self.core.proc, app, keys, argv)
    }
    /// Runs `code` in the front tab of `app`; what it returns, as text. Opens nothing: without a
    /// window there is no page to work on.
    fn run_js(&self, app: &str, code: &str) -> Res<String> {
        self.script(app, code, "", "", 20.0)
    }
    /// Runs `code`, and `more` (AppleScript that sets s) when it has started an action.
    fn script(&self, app: &str, code: &str, more: &str, check: &str, timeout: f64) -> Res<String> {
        let run = js(app, 1);
        let more = if more.is_empty() {
            String::new()
        } else {
            format!("if r does not start with \"{{\\\"go\\\"\" then return r\n{more}\nreturn s\n")
        };
        let body = format!(
            "if not (it is running) then return item 3 of argv\n\
             if (count of windows) is 0 then return item 3 of argv\nset r to missing value\ntry\n\
             with timeout of 10 seconds\nset r to {run}\nend timeout\non error m number e\n\
             if e is -1712 then return item 4 of argv\nerror m number e\nend try\n\
             if r is missing value then return item 5 of argv\n{more}return r"
        );
        let out = self.tell(app, &body, &[code, check, SEP, STUCK, DEAD], timeout)?;
        match out.as_str() {
            SEP => bail!("No page is open in {app}."),
            STUCK => bail!("{STUCK_SAYS}."),
            DEAD => bail!("This tab is empty or shows a page of the browser itself, which I cannot read."),
            _ => Ok(out),
        }
    }
    /// Runs `code`, which finds a place in the page, and turns that into one on the screen.
    fn placed(&self, app: &str, code: &str, target: &str) -> Res<Spot> {
        // a page that had to scroll is asked again until it rests
        let again = format!(
            "repeat 4 times\ndelay 0.2\nset s to {}\nif s does not start with \"{{\\\"go\\\"\" then exit repeat\nend repeat",
            js(app, 1)
        );
        let raw = self.script(app, code, &again, "", 20.0)?;
        let out: Value = serde_json::from_str(&raw).unwrap_or_default();
        if out["name"].is_null() {
            return Err(refusal(&out, target));
        }
        let text = |key: &str| cut(out[key].as_str().unwrap_or_default(), 120);
        let side = |key: &str| out[key].as_f64().unwrap_or_default();
        let part = Part {
            title: out["title"].as_str().unwrap_or_default().to_owned(),
            shown: (side("wide"), side("high")),
            at: Area { x: side("x") as f32, y: side("y") as f32, w: side("w") as f32, h: side("h") as f32 },
        };
        let parts = out["n"].as_u64().unwrap_or_default() as usize;
        let rests = out["go"].is_null() && out["pinched"] != true;
        let at = if rests { (self.on_screen)(app, &part) } else { None }.unwrap_or_default();
        Ok(Spot { name: text("name"), kind: text("kind"), at, via: String::new(), from: "page", parts })
    }
    /// Starts an action in the page, waits until the page has settled, and says what was done and
    /// what it changed.
    fn act(&self, app: &str, code: &str, id: u64, target: &str, secs: f64) -> Res<Did> {
        let more = format!("{}\nset s to r & linefeed & s", settle(app, (secs * 10.0) as u32));
        let out = self.script(app, code, &more, &page_js::check(id), secs * 2.0 + 15.0)?;
        let (first, last) = out.split_once('\n').unwrap_or((&out, ""));
        let first: Value = serde_json::from_str(first).unwrap_or_default();
        if first["go"].is_null() {
            return Err(refusal(&first, target));
        }
        let after = match last.trim() {
            STUCK => json!({"say": STUCK_SAYS}),
            DEAD => json!({"say": "The page did not open", "failed": true}),
            "wait" | "" => json!({"say": "The page is still loading"}),
            s => serde_json::from_str(s).unwrap_or_default(),
        };
        let say = after["say"].as_str().unwrap_or_default().to_owned();
        Ok(Did {
            what: first["say"].as_str().unwrap_or_default().to_owned(),
            say,
            failed: after["failed"] == true,
            enter: after["enter"] == true,
            wrong: after["wrong"] == true,
        })
    }
    /// Runs `found` on this tab (see find_tab); its title, or None when it is gone.
    fn on_tab(&self, app: &str, tab: &TabInfo, found: &str) -> Res<Option<String>> {
        let url = if tab.url.is_empty() { NO_URL } else { &tab.url };
        let out = self.tell(app, &find_tab(app, found), &[&format!("{}{SEP}{url}", tab.id)], 15.0)?;
        Ok(out.strip_prefix("found").map(|name| name.trim_start().to_owned()))
    }
    /// The open tab that `query` means. No guess: browser_task would click and type in the wrong site or
    /// account, and close_tab would close it.
    fn find_open(&self, app: &str, query: &str) -> Res<TabInfo> {
        let tabs = self.list_tabs(app)?;
        if tabs.is_empty() {
            bail!("No tab is open in {app}.");
        }
        let names =
            |of: &[&TabInfo]| of.iter().map(|t| quoted(&cut(&t.title, 60))).collect::<Vec<_>>().join(", ");
        match &matching(&tabs, query)[..] {
            [] => bail!(
                "No open tab in {app} matches {query}. The open tabs are: {}. For a menu or section inside the \
                 page in front, use browser_task with tab=current.",
                names(&tabs.iter().collect::<Vec<_>>())
            ),
            [one] => Ok((*one).clone()),
            many => bail!(
                "Several open tabs in {app} match {query}: {}. Say which one with a word that only its title has.",
                names(many)
            ),
        }
    }
    /// Presses Cmd+W, or Cmd+Shift+W for the window, like a person. AppleScript's own `close` runs
    /// other code, which crashed Brave and lost the user's tabs. `url`: only when the front tab still
    /// has this address.
    fn close(&self, app: &str, url: Option<&str>, keys: &str) -> Res<()> {
        let same = if url.is_some() {
            format!(
                "if (URL of {} of front window) as text is not (item 1 of argv) then return \"moved\"\n",
                tab(app)
            )
        } else {
            String::new()
        };
        let count = |to: &str| {
            format!(
                "set {to} to 0\nrepeat with w in (get windows)\ntry\nset {to} to {to} + (count of tabs of w)\nend try\nend repeat"
            )
        };
        let body = format!(
            "if not (it is running) then return \"none\"\nif (count of windows) is 0 then return \"none\"\n\
             {}\nactivate\ndelay 0.3\n{same}\
             tell application \"System Events\"\n\
             if name of first application process whose frontmost is true is not \"{app}\" then return \"moved\"\n\
             keystroke \"w\" using {keys}\nend tell\n\
             repeat 10 times\ndelay 0.2\n{}\nif has < had then return \"closed\"\nend repeat\nreturn \"open\"",
            count("had"),
            count("has")
        );
        let argv: Vec<&str> = url.into_iter().collect();
        self.core.may_send_input()?;
        match self.tell(app, &body, &argv, 15.0)?.as_str() {
            "none" => bail!("No window is open in {app}."),
            "moved" => bail!("Something else came to the front, so I closed nothing."),
            "open" => bail!("It is still open: the page may be asking whether to leave it."),
            _ => Ok(()),
        }
    }
    /// The app macOS opens web links with, if it is one this module can drive.
    fn default_browser(&self) -> Option<&'static str> {
        let domain = "com.apple.LaunchServices/com.apple.launchservices.secure";
        let res = self.core.proc.run(&Cmd::new(["defaults", "export", domain, "-"]).timeout(5.0));
        default_from_plist(&res.text())
    }
}

impl PageDriver for Page {
    /// The browser the user named, else their default one (Safari when none is set).
    fn pick_browser(&self, name: &str) -> Res<String> {
        let want = name.trim().to_lowercase();
        let app = if want.is_empty() {
            self.default_browser().unwrap_or("Safari")
        } else {
            browser_named(&want)
                .ok_or_else(|| user!("I can drive Safari, Chrome, Brave or Edge, not {name}."))?
        };
        Ok(app.into())
    }

    fn goto(&self, app: &str, url: &str) -> Res<String> {
        let mut url = url.trim().to_owned();
        if !url.contains("://") {
            url.insert_str(0, "https://");
        }
        let scheme = url.split("://").next().unwrap_or_default().to_lowercase();
        if !matches!(scheme.as_str(), "http" | "https") {
            bail!("I only open web addresses.");
        }
        // AppleScript sets the address (works on an empty tab too). The mark tells the old page from
        // the new one: the old one still says "complete" until the new one starts.
        let (id, tab, mark, wait) = (action_id(), tab(app), js(app, 1), settle(app, 250));
        let body = format!(
            "activate\nif (count of windows) is 0 then make new window\n\
             try\nwith timeout of 5 seconds\n{mark}\nend timeout\nend try\n\
             set URL of {tab} of front window to (item 3 of argv)\n{wait}\nreturn s"
        );
        let argv = [&page_js::mark(6000, true, "", id), &page_js::check(id), url.as_str(), STUCK, DEAD];
        let out = self.tell(app, &body, &argv, 60.0)?;
        let after = serde_json::from_str::<Value>(&out).unwrap_or_default();
        match (out.as_str(), after["say"].as_str()) {
            (DEAD, _) => bail!("{url} did not open."),
            (STUCK, _) => bail!("{STUCK_SAYS}."),
            (_, Some(say)) => Ok(format!("Opened {url}. {say}")),
            _ => Ok(format!("Opened {url}. It is still loading")),
        }
    }

    /// A fresh tab, so a job never takes over the tab the user was using.
    fn new_tab(&self, app: &str) -> Res<String> {
        let make = if app == "Safari" {
            "set current tab of front window to (make new tab at end of tabs of front window)"
        } else {
            "make new tab at end of tabs of front window"
        };
        let body = format!(
            "activate\nif (count of windows) is 0 then\nmake new window\nelse\n{make}\nend if\ndelay 0.2"
        );
        self.tell(app, &body, &[], 15.0)?;
        Ok(format!("Opened a new tab in {app}"))
    }

    /// Closes the front tab, or the first tab whose title or address contains `query`. Never
    /// closes some other tab when nothing matches.
    fn close_tab(&self, app: &str, query: &str) -> Res<String> {
        if query.trim().is_empty() {
            self.close(app, None, "command down")?;
            return Ok("Closed the tab".into());
        }
        let bring = format!("{}\nreturn \"found \" & (URL of t) & (character id 31) & n", bring(app));
        match self.on_tab(app, &self.find_open(app, query)?, &bring)? {
            Some(found) => {
                let (url, name) = found.split_once(SEP).unwrap_or((&found, ""));
                self.close(app, Some(url), "command down")?;
                Ok(format!("Closed the tab '{}'", cut(name, 60)))
            }
            None => bail!("{GONE}"),
        }
    }

    fn list_tabs(&self, app: &str) -> Res<Vec<TabInfo>> {
        let active = if app == "Safari" { "index of current tab of w" } else { "active tab index of w" };
        let title = title(app);
        let (ids, id) = if app == "Safari" {
            ("(id of w) as text", "ds & \":\" & i")
        } else {
            ("id of tabs of w", "(item i of ds)")
        };
        // whole lists, not tab by tab: one Apple event each. A window without tabs is skipped.
        let body = format!(
            "set out to \"\"\nset sep to item 1 of argv\nif not (it is running) then return out\n\
             repeat with k from 1 to (count of windows)\ntry\nset w to window k\n\
             set a to {active}\nset ds to {ids}\nset ns to {title} of tabs of w\nset us to URL of tabs of w\n\
             repeat with i from 1 to (count of ns)\n\
             set out to out & (k is 1 and i is a) & sep & {id} & sep & (item i of us) & sep & (item i of ns) & linefeed\n\
             end repeat\nend try\nend repeat\nreturn out"
        );
        let raw = self.tell(app, &body, &[SEP], 15.0)?;
        let tabs = raw.lines().filter_map(|line| {
            let mut parts = line.splitn(4, SEP);
            let (active, id) = (parts.next()? == "true", parts.next()?.to_owned());
            let (url, title) = (parts.next()?, parts.next()?);
            // an empty Safari tab has no address
            let url = if url == NO_URL { "" } else { url };
            Some(TabInfo { id, title: title.trim().into(), url: url.into(), active })
        });
        Ok(tabs.collect())
    }

    fn focus_tab(&self, app: &str, query: &str) -> Res<String> {
        self.show_tab(app, &self.find_open(app, query)?)
    }

    fn show_tab(&self, app: &str, tab: &TabInfo) -> Res<String> {
        let name = self.on_tab(app, tab, &bring(app))?.ok_or_else(|| user!("{GONE}"))?;
        // a sleeping tab loads again when shown; without JavaScript there is nothing to wait for
        let id = action_id();
        let _ = self.act(app, &page_js::mark(150, false, "", id), id, "", 12.0);
        Ok(format!("Switched to the tab '{}'", cut(&name, 60)))
    }

    fn switch_tab(&self, app: &str, direction: &str) -> Res<String> {
        let back = matches!(direction.trim().to_lowercase().as_str(), "prev" | "previous" | "back" | "left");
        let (key, word) = if back { ("[", "previous") } else { ("]", "next") };
        self.stroke(app, &format!("keystroke \"{key}\" using {{command down, shift down}}"), &[])?;
        Ok(format!("Switched to the {word} tab"))
    }

    fn reopen_tab(&self, app: &str) -> Res<String> {
        self.stroke(app, "keystroke \"t\" using {command down, shift down}", &[])?;
        Ok("Reopened the last closed tab".into())
    }

    fn close_window(&self, app: &str) -> Res<String> {
        self.close(app, None, "{command down, shift down}")?;
        Ok(format!("Closed the {app} window"))
    }

    fn snapshot(&self, app: &str) -> Res<PageSnap> {
        let raw = self.run_js(app, &page_js::snapshot())?;
        let snap = serde_json::from_str::<Value>(&raw)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| user!("I could not read the page: {}", cut(&raw, 120)))?;
        let text = |key: &str| snap[key].as_str().unwrap_or_default().to_owned();
        let count = |key: &str, or: u64| snap[key].as_u64().unwrap_or(or) as usize;
        let controls = snap["controls"].as_array().into_iter().flatten();
        Ok(PageSnap {
            url: text("url"),
            title: text("title"),
            text: text("text"),
            parts: count("parts", 1),
            screen: text("screen"),
            below: text("below"),
            at: text("at"),
            front: text("front"),
            cursor: text("cursor"),
            controls: controls.filter_map(Value::as_str).map(str::to_owned).collect(),
            seen: count("seen", 0),
            rest: count("rest", 0),
        })
    }

    fn read_text(&self, app: &str, part: usize) -> Res<String> {
        let text = self.run_js(app, &page_js::text_part(part))?;
        if text.is_empty() {
            bail!("The page text has no part {part}.");
        }
        Ok(text)
    }

    fn click(&self, app: &str, target: &str) -> Res<String> {
        let id = action_id();
        Ok(self.act(app, &page_js::click(target, id)?, id, target, 15.0)?.sentence())
    }

    fn hover(&self, app: &str, target: &str) -> Res<String> {
        let id = action_id();
        Ok(self.act(app, &page_js::hover(target, id)?, id, target, 8.0)?.sentence())
    }

    fn type_text(&self, app: &str, target: &str, text: &str, submit: bool, add: bool) -> Res<String> {
        let id = action_id();
        let code = page_js::type_text(target, text, submit, add, id)?;
        let did = self.act(app, &code, id, target, 15.0).map_err(|e| {
            match e.say.strip_prefix("Nothing on the page") {
                Some(rest) => user!("No field{rest}"),
                None if e.say.starts_with("That list has no option") => {
                    user!("{}", e.say.replacen(&quoted(target), &quoted(&cut(text, 40)), 1))
                }
                None => e,
            }
        })?;
        let said = did.sentence();
        if did.wrong {
            bail!("{said}. That is not what was to be put in: the field changed or refused it.");
        }
        if !did.enter {
            return Ok(if submit { format!("{said}. Submitted with Enter") } else { said });
        }
        // the page ignores keys that a script sends
        Ok(format!("{said}. {}", self.press(app, "Enter")?))
    }

    fn scroll(&self, app: &str, direction: &str) -> Res<String> {
        let (id, want) = (action_id(), direction.trim().to_lowercase());
        let want = if matches!(want.as_str(), "up" | "top" | "bottom") { &want } else { "down" };
        Ok(self.act(app, &page_js::scroll(want, id)?, id, "", 5.0)?.sentence())
    }

    fn find(&self, app: &str, text: &str) -> Res<String> {
        let id = action_id();
        Ok(self.act(app, &page_js::find(text, id)?, id, text, 5.0)?.sentence())
    }

    fn wait(&self, app: &str, text: &str, gone: bool, secs: f64) -> Res<String> {
        let (id, secs) = (action_id(), secs.clamp(1.0, 20.0));
        let did = self.act(app, &page_js::wait(text, gone, secs, id)?, id, text, secs + 5.0)?;
        if did.failed {
            bail!("I waited {secs:.0} seconds. {}.", did.say);
        }
        Ok(did.sentence())
    }

    fn history(&self, app: &str, how: &str) -> Res<String> {
        let (code, done) = match how {
            "back" => ("history.back()", "Went back"),
            "forward" => ("history.forward()", "Went forward"),
            "reload" => ("location.reload()", "Reloaded"),
            _ => bail!("I can go back, go forward or reload, not {how}."),
        };
        let id = action_id();
        let did = self.act(app, &page_js::mark(2500, true, code, id), id, "", 25.0)?;
        Ok(format!("{done}. {}", did.say))
    }

    /// A real key press (pages ignore keys sent from JavaScript). Needs the Accessibility
    /// permission.
    fn press(&self, app: &str, key: &str) -> Res<String> {
        let low = key.trim().to_lowercase();
        let (name, shift) =
            low.strip_prefix("shift+").map_or((low.as_str(), ""), |k| (k, " using shift down"));
        let one = key.chars().count() == 1;
        let code = key_code(name);
        if code.is_none() && !one {
            // one key, not a way to type text past type_text's checks
            bail!("I do not know the key {}.", quoted(&cut(key, 20)));
        }
        // best effort: a message box stops page scripts, and a key is what closes it
        let id = action_id();
        let marked = self.run_js(app, &page_js::mark(500, false, "", id)).is_ok();
        match code {
            Some(code) => self.stroke(app, &format!("key code {code}{shift}"), &[])?,
            None => self.stroke(app, "keystroke (item 1 of argv)", &[key])?,
        }
        if !marked {
            return Ok(format!("Pressed {key}"));
        }
        // after a mark, a script that only waits: the start is already done
        let out = self.script(app, "'{\"go\"'", &settle(app, 120), &page_js::check(id), 40.0)?;
        let after = serde_json::from_str::<Value>(&out).unwrap_or_default();
        Ok(format!(
            "Pressed {key}. {}",
            after["say"].as_str().unwrap_or(if out == STUCK { STUCK_SAYS } else { "" })
        ))
    }

    fn locate(&self, app: &str, target: &str) -> Res<Spot> {
        self.placed(app, &page_js::locate(target)?, target)
    }

    fn bits(&self, app: &str) -> Res<Vec<Bit>> {
        let raw = self.run_js(app, &page_js::bits())?;
        let out: Value = serde_json::from_str(&raw).unwrap_or_default();
        let all =
            out["bits"].as_array().ok_or_else(|| user!("I could not read the page: {}", cut(&raw, 120)))?;
        let area = |v: &Value| {
            let side = |i: usize| v[i].as_f64().unwrap_or_default() as f32;
            Area { x: side(0), y: side(1), w: side(2), h: side(3) }
        };
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        let bit = |b: &Value| Bit {
            text: text(&b["t"]),
            kind: text(&b["k"]),
            part: text(&b["p"]),
            control: b["c"] == true,
            seen: b["s"] == true,
            at: area(&b["a"]),
            cell: area(&b["q"]),
        };
        Ok(all.iter().map(bit).collect())
    }

    fn place(&self, app: &str, of: &[usize], words: &str, scroll: bool) -> Res<Spot> {
        self.placed(app, &page_js::place(of, words, scroll)?, words)
    }
}

#[cfg(test)]
mod tests;
