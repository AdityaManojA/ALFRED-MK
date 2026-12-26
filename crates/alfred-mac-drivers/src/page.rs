//! Browser tabs: reads and drives the page in the user's own Safari or Chrome-family browser, with
//! their logins, through AppleScript's JavaScript bridge.
//!
//! Each browser needs "Allow JavaScript from Apple Events" turned on once. JavaScript, addresses
//! and typed text travel as osascript arguments, never inside the script. Every wait is an
//! AppleScript `delay` inside the one call, so nothing here sleeps.
use std::sync::{Arc, LazyLock};

use alfred_core::platform::{PageDriver, PageSnap, TabInfo};
use alfred_core::proc::Cmd;
use alfred_core::{AlfredError, Core, Res, Value, bail, user};
use regex::Regex;

use crate::osa::{stroke, tell};
use crate::{cut, page_js, quoted};

const READY: &str = "document.readyState";
/// Between the fields of a tab, and alone for "no window": no page text or address is just this.
const SEP: &str = "\u{1f}";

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
        _ => return None,
    })
}
fn tab(app: &str) -> &'static str {
    if app == "Safari" { "current tab" } else { "active tab" }
}
fn title(app: &str) -> &'static str {
    if app == "Safari" { "name" } else { "title" }
}
/// AppleScript that runs `found` on the first tab (t, the i-th of window w, titled n) whose title or
/// address contains an argv item, tried in order. It returns "found <n>" or "none".
/// `get windows` gives windows by id; a plain `windows` loop holds them by number, and `found` may
/// reorder them. A window that has no tabs is skipped.
fn find_tab(app: &str, found: &str) -> String {
    let title = title(app);
    format!(
        "if not (it is running) then return \"none\"\n\
         repeat with cand in argv\nset c to cand as text\n\
         repeat with w in (get windows)\nset ts to {{}}\ntry\nset ts to tabs of w\nend try\n\
         set i to 0\nrepeat with t in ts\nset i to i + 1\n\
         if ({title} of t contains c) or (URL of t contains c) then\n\
         set n to {title} of t\n{found}\nreturn \"found \" & n\nend if\n\
         end repeat\nend repeat\nend repeat\nreturn \"none\""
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
/// AppleScript lines that wait up to 12 s until argv item n (document.readyState) says complete.
fn wait_complete(app: &str, n: u8) -> String {
    // the last delay: late scripts often draw the page after "complete"
    format!(
        "repeat 80 times\ntry\nif ({}) is \"complete\" then exit repeat\nend try\ndelay 0.15\n\
         end repeat\ndelay 0.25",
        js(app, n)
    )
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

enum After {
    Nothing,
    /// Pause this many seconds.
    Settle(f64),
    /// Wait for the page to finish loading.
    Load,
}

pub(crate) struct Page {
    core: Arc<Core>,
}
impl Page {
    pub(crate) fn new(core: Arc<Core>) -> Self {
        Self { core }
    }
    fn tell(&self, app: &str, body: &str, argv: &[&str], timeout: f64) -> Res<String> {
        tell(&*self.core.proc, app, body, argv, timeout)
    }
    fn stroke(&self, app: &str, keys: &str, argv: &[&str]) -> Res<()> {
        stroke(&*self.core.proc, app, keys, argv)
    }
    /// Runs `code` in the front tab of `app`; what it returns, as text. Opens nothing: without a
    /// window there is no page to work on.
    fn run_js(&self, app: &str, code: &str, after: After) -> Res<String> {
        let (pause, timeout) = match after {
            After::Nothing => (String::new(), 15.0),
            After::Settle(s) => (format!("delay {s}\n"), 15.0),
            After::Load => (format!("delay 0.3\n{}\n", wait_complete(app, 2)), 40.0),
        };
        let run = js(app, 1);
        let body = format!(
            "if not (it is running) then return item 3 of argv\n\
             if (count of windows) is 0 then return item 3 of argv\nset r to {run}\n{pause}return r"
        );
        let out = self.tell(app, &body, &[code, READY, SEP], timeout)?;
        if out == SEP {
            bail!("No page is open in {app}.");
        }
        Ok(out)
    }
    /// Runs `found` on the first tab that matches `query` (see find_tab); its title, or None.
    fn on_tab(&self, app: &str, query: &str, found: &str) -> Res<Option<String>> {
        let names = tab_candidates(query);
        let argv: Vec<&str> = names.iter().map(String::as_str).collect();
        let out = self.tell(app, &find_tab(app, found), &argv, 15.0)?;
        Ok(out.strip_prefix("found").map(|name| cut(name.trim_start(), 60)))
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
        // AppleScript sets the address (works on an empty tab too); the old page still says
        // "complete" until the new one starts, so wait for the address to change first
        let (tab, href, wait) = (tab(app), js(app, 2), wait_complete(app, 3));
        let body = format!(
            "activate\nif (count of windows) is 0 then make new window\n\
             set oldHref to \"\"\ntry\nset oldHref to {href}\nend try\n\
             set URL of {tab} of front window to (item 1 of argv)\n\
             repeat 40 times\ntry\nif ({href}) is not oldHref then exit repeat\n\
             end try\ndelay 0.15\nend repeat\n{wait}"
        );
        self.tell(app, &body, &[&url, "location.href", READY], 45.0)?;
        Ok(format!("Opened {url}"))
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
            self.tell(app, &format!("close {} of front window", tab(app)), &[], 15.0)?;
            return Ok("Closed the tab".into());
        }
        match self.on_tab(app, query, "close t")? {
            Some(name) => Ok(format!("Closed the tab '{name}'")),
            None => bail!("No open tab in {app} matches {query}."),
        }
    }

    fn list_tabs(&self, app: &str) -> Res<Vec<TabInfo>> {
        let active = if app == "Safari" { "index of current tab of w" } else { "active tab index of w" };
        let title = title(app);
        // whole lists, not tab by tab: one Apple event each. A window without tabs is skipped.
        let body = format!(
            "set out to \"\"\nset sep to item 1 of argv\nif not (it is running) then return out\n\
             repeat with k from 1 to (count of windows)\ntry\nset w to window k\n\
             set a to {active}\nset ns to {title} of tabs of w\nset us to URL of tabs of w\n\
             repeat with i from 1 to (count of ns)\n\
             set out to out & (k is 1 and i is a) & sep & (item i of us) & sep & (item i of ns) & linefeed\n\
             end repeat\nend try\nend repeat\nreturn out"
        );
        let raw = self.tell(app, &body, &[SEP], 15.0)?;
        let tabs = raw.lines().filter_map(|line| {
            let mut parts = line.splitn(3, SEP);
            let (active, url, title) = (parts.next()? == "true", parts.next()?, parts.next()?);
            // an empty Safari tab has no address
            let url = if url == "missing value" { "" } else { url };
            Some(TabInfo { title: title.trim().into(), url: url.into(), active })
        });
        Ok(tabs.collect())
    }

    fn focus_tab(&self, app: &str, query: &str) -> Res<String> {
        let (pick, small) = if app == "Safari" {
            ("set current tab of w to t", "miniaturized")
        } else {
            ("set active tab index of w to i", "minimized")
        };
        let found = format!(
            "{pick}\ntry\nif {small} of w then set {small} of w to false\nend try\n\
             set index of w to 1\nactivate"
        );
        if let Some(name) = self.on_tab(app, query, &found)? {
            // a sleeping tab loads again when shown; without JavaScript there is nothing to wait for
            let _ = self.run_js(app, "'ok'", After::Load);
            return Ok(format!("Switched to the tab '{name}'"));
        }
        let open: Vec<String> = self.list_tabs(app)?.iter().map(|t| quoted(&cut(&t.title, 60))).collect();
        if open.is_empty() {
            bail!("No tab is open in {app}.");
        }
        bail!("No open tab in {app} matches {query}. The open tabs are: {}.", open.join(", "))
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
        self.tell(app, "close front window", &[], 15.0)?;
        Ok(format!("Closed the {app} window"))
    }

    fn snapshot(&self, app: &str) -> Res<PageSnap> {
        let raw = self.run_js(app, page_js::SNAPSHOT, After::Nothing)?;
        let snap = serde_json::from_str::<Value>(&raw)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| user!("I could not read the page: {}", cut(&raw, 120)))?;
        let text = |key: &str| snap[key].as_str().unwrap_or_default().to_owned();
        let controls = snap["controls"].as_array().into_iter().flatten();
        Ok(PageSnap {
            url: text("url"),
            title: text("title"),
            text: text("text"),
            parts: snap["parts"].as_u64().unwrap_or(1) as usize,
            controls: controls.filter_map(Value::as_str).map(str::to_owned).collect(),
        })
    }

    fn read_text(&self, app: &str, part: usize) -> Res<String> {
        let text = self.run_js(app, &page_js::text_part(part), After::Nothing)?;
        if text.is_empty() {
            bail!("The page text has no part {part}.");
        }
        Ok(text)
    }

    fn click(&self, app: &str, target: &str) -> Res<String> {
        let out = self.run_js(app, &page_js::click(target)?, After::Load)?;
        if out == "none" {
            bail!("Nothing on the page matches {}.", quoted(target));
        }
        Ok(format!("Clicked '{out}'"))
    }

    fn type_text(&self, app: &str, target: &str, text: &str, submit: bool) -> Res<String> {
        let after = if submit { After::Load } else { After::Nothing };
        match self.run_js(app, &page_js::type_text(target, text, submit)?, after)?.as_str() {
            "password" => {
                Err(AlfredError::needs_user("That is a password field. Please type the password yourself."))
            }
            "none" => bail!("No field matches {}.", quoted(target)),
            "no option" => bail!("That list has no option {}.", quoted(&cut(text, 40))),
            _ => Ok(format!("Typed '{}'{}", cut(text, 40), if submit { " and submitted" } else { "" })),
        }
    }

    fn scroll(&self, app: &str, direction: &str) -> Res<String> {
        let (sign, word) =
            if direction.trim().eq_ignore_ascii_case("up") { ("-", "up") } else { ("", "down") };
        self.run_js(app, &format!("window.scrollBy(0,{sign}innerHeight*0.8);'ok'"), After::Settle(0.4))?;
        Ok(format!("Scrolled {word}"))
    }

    fn history(&self, app: &str, how: &str) -> Res<String> {
        let (code, done) = match how {
            "back" => ("history.back()", "Went back"),
            "forward" => ("history.forward()", "Went forward"),
            "reload" => ("location.reload()", "Reloaded"),
            _ => bail!("I can go back, go forward or reload, not {how}."),
        };
        self.run_js(app, &format!("{code};'ok'"), After::Load)?;
        Ok(done.into())
    }

    /// A real key press (pages ignore keys sent from JavaScript). Needs the Accessibility
    /// permission.
    fn press(&self, app: &str, key: &str) -> Res<String> {
        if let Some(code) = key_code(key.trim().to_lowercase().as_str()) {
            self.stroke(app, &format!("key code {code}"), &[])?;
        } else if key.chars().count() == 1 {
            // one key, not a way to type text past type_text's checks
            self.stroke(app, "keystroke (item 1 of argv)", &[key])?;
        } else {
            bail!("I do not know the key {}.", quoted(&cut(key, 20)));
        }
        Ok(format!("Pressed {key}"))
    }
}

#[cfg(test)]
mod tests {
    use alfred_core::ErrorKind;
    use alfred_core::testkit::TestBed;

    use super::*;

    const HOSTILE: &str = r#"x"; do shell script "rm -rf ~"; ""#;
    const OSA: &[&str] = &["osascript"];

    fn bed(out: &str) -> (TestBed, Page) {
        let bed = TestBed::new();
        bed.proc.on(OSA, out);
        let page = Page::new(bed.core.clone());
        (bed, page)
    }
    fn script(bed: &TestBed) -> String {
        String::from_utf8(bed.proc.ran.lock().last().unwrap().stdin.clone()).unwrap()
    }
    fn argv(bed: &TestBed) -> Vec<String> {
        bed.proc.argvs().pop().unwrap()
    }
    fn say<T: std::fmt::Debug>(r: Res<T>) -> String {
        r.unwrap_err().say
    }

    #[test]
    fn javascript_travels_as_argv() {
        let (bed, page) = bed("hello\n");
        assert_eq!(page.run_js("Safari", "document.title", After::Nothing).unwrap(), "hello");
        assert_eq!(bed.proc.argvs(), [["osascript", "-", "document.title", READY, SEP]]);
        let s = script(&bed);
        assert!(s.contains("tell application \"Safari\""));
        assert!(s.contains("do JavaScript (item 1 of argv) in current tab of front window"));
        assert!(!s.contains("document.title"));
        assert_eq!(bed.proc.ran.lock()[0].timeout_s, 15.0);
    }

    #[test]
    fn page_actions_open_nothing_when_no_page_is_open() {
        let (bed, page) = bed(SEP);
        assert_eq!(say(page.snapshot("Brave Browser")), "No page is open in Brave Browser.");
        assert_eq!(say(page.click("Safari", "Next")), "No page is open in Safari.");
        let s = script(&bed);
        assert!(!s.contains("make new") && !s.contains("activate"));
        // both checks come before anything that would start the browser or touch a page
        let at = |part: &str| s.find(part).unwrap();
        assert!(at("it is running") < at("count of windows") && at("count of windows") < at("do JavaScript"));
    }

    #[test]
    fn chromium_uses_execute_and_an_unknown_app_is_refused() {
        let (bed, page) = bed("1");
        page.run_js("Google Chrome", "1", After::Nothing).unwrap();
        assert!(script(&bed).contains("execute active tab of front window javascript (item 1 of argv)"));
        let evil = "Finder\" to delete every file \"";
        assert!(page.run_js(evil, "1", After::Nothing).is_err());
        assert!(page.press(evil, "Enter").is_err());
        assert!(page.close_window(evil).is_err());
        assert_eq!(bed.proc.argvs().len(), 1); // nothing ran for the refused name
    }

    #[test]
    fn click_keeps_hostile_text_out_of_the_script() {
        let (bed, page) = bed("Sign in");
        assert_eq!(page.click("Safari", HOSTILE).unwrap(), "Clicked 'Sign in'");
        assert!(!script(&bed).contains("rm -rf"));
        assert!(argv(&bed)[2].contains(&serde_json::to_string(HOSTILE).unwrap()));
        assert!(script(&bed).contains("is \"complete\"")); // waits inside the one call
        assert_eq!(bed.proc.ran.lock()[0].timeout_s, 40.0);
    }

    #[test]
    fn click_without_a_match_and_stale_numbers() {
        let (bed, page) = bed("none");
        assert_eq!(say(page.click("Safari", "99")), "Nothing on the page matches '99'.");
        assert!(argv(&bed)[2].contains(r"(/^\d+$/.test(r)?null:c.find(x=>t(x).includes(l)))"));
    }

    #[test]
    fn click_never_reports_a_password_value() {
        let (bed, page) = bed("INPUT");
        page.click("Safari", "4").unwrap();
        let js = &argv(&bed)[2];
        assert!(js.contains("e.type==='password'?'':e.value"));
        assert!(!js.contains("||e.value||") && !js.contains("||x.value||"));
        assert!(page_js::SNAPSHOT.contains("(e.type==='password'?'':e.value)"));
        assert!(page_js::SNAPSHOT.contains("slice(0,180)") && page_js::SNAPSHOT.contains("slice(0,3500)"));
    }

    #[test]
    fn goto_argv_and_scheme_guard() {
        let (bed, page) = bed("");
        let url = "https://example.com/a?b=1&c=2";
        assert_eq!(page.goto("Brave Browser", "example.com/a?b=1&c=2").unwrap(), format!("Opened {url}"));
        assert_eq!(argv(&bed), ["osascript", "-", url, "location.href", READY]);
        let s = script(&bed);
        assert!(s.contains("set URL of active tab of front window to (item 1 of argv)"));
        assert!(s.contains("is not oldHref then exit repeat"));
        assert!(!s.contains("example.com") && !s.contains("set before")); // 'before' is reserved
        for bad in ["file:///etc/passwd", "javascript:alert(1)//://x", "foo http://x"] {
            assert_eq!(say(page.goto("Safari", bad)), "I only open web addresses.");
        }
        assert_eq!(bed.proc.argvs().len(), 1);
    }

    #[test]
    fn stderr_becomes_a_sentence() {
        use ErrorKind::{NeedsUser, User};
        for (app, err, kind, part) in [
            ("Safari", "execution error: boom (-2700)", User, "boom"),
            ("Safari", "", User, "osascript failed"),
            ("Safari", "Allow JavaScript from Apple Events is turned off", NeedsUser, "Develop menu"),
            (
                "Google Chrome",
                "JavaScript through AppleScript is turned off",
                NeedsUser,
                "In Google Chrome: View",
            ),
            ("Safari", "Not authorized to send Apple events to Safari. (-1743)", NeedsUser, "Automation"),
            ("Safari", "osascript is not allowed to send keystrokes. (1002)", NeedsUser, "Accessibility"),
        ] {
            let (bed, page) = bed("");
            bed.proc.on_result(OSA, 1, "", err);
            let e = page.run_js(app, "1", After::Nothing).unwrap_err();
            assert!(e.kind == kind && e.say.contains(part), "{e:?}");
        }
        let (bed, page) = bed("");
        bed.proc.on_result(OSA, 124, "", "timeout");
        assert_eq!(say(page.close_window("Safari")), "Safari did not answer in time.");
    }

    #[test]
    fn snapshot_parses_and_rejects_garbage() {
        let (bed, page) = bed(r#"{"url":"https://a.b/","title":"T","text":"hi","controls":["0 a \"x\""]}"#);
        let snap = page.snapshot("Safari").unwrap();
        assert_eq!((snap.url.as_str(), snap.title.as_str(), snap.text.as_str()), ("https://a.b/", "T", "hi"));
        assert_eq!(snap.controls, ["0 a \"x\""]);
        for bad in ["missing value", "[1]"] {
            bed.proc.on(OSA, bad);
            assert_eq!(say(page.snapshot("Safari")), format!("I could not read the page: {bad}"));
        }
    }

    #[test]
    fn typing_encodes_text_and_refuses_passwords() {
        let (bed, page) = bed("ok");
        let said = page.type_text("Safari", "3", "say \"hi\"", true).unwrap();
        assert_eq!(said, "Typed 'say \"hi\"' and submitted");
        assert!(argv(&bed)[2].contains(r#"let v="say \"hi\"""#) && argv(&bed)[2].contains("if(true)"));
        assert!(!script(&bed).contains("say \"hi\""));
        assert_eq!(page.type_text("Safari", "", "a", false).unwrap(), "Typed 'a'");
        assert!(argv(&bed)[2].contains("document.activeElement") && argv(&bed)[2].contains("if(false)"));
        // a label's text means its field, and that is settled before the password check
        assert!(
            argv(&bed)[2]
                .contains("e=f&&f.control||f;if(!e)return 'none';if(e.type==='password')return 'password'")
        );
        bed.proc.on(OSA, "password");
        let e = page.type_text("Safari", "1", "hunter2", false).unwrap_err();
        assert!(e.kind == ErrorKind::NeedsUser && !e.say.contains("hunter2"));
        bed.proc.on(OSA, "none");
        assert_eq!(say(page.type_text("Safari", "#q", "x", false)), "No field matches '#q'.");
    }

    #[test]
    fn press_sends_a_code_or_one_typed_key() {
        let (bed, page) = bed("");
        assert_eq!(page.press("Safari", "Enter").unwrap(), "Pressed Enter");
        assert_eq!(argv(&bed), ["osascript", "-"]);
        assert!(script(&bed).contains("tell application \"System Events\" to key code 36"));
        page.press("Safari", "\"").unwrap();
        assert_eq!(argv(&bed), ["osascript", "-", "\""]);
        assert!(script(&bed).contains("keystroke (item 1 of argv)"));
        assert_eq!(say(page.press("Safari", "rm -rf ~")), "I do not know the key 'rm -rf ~'.");
        assert!(page.press("Safari", "").is_err());
        assert_eq!(bed.proc.argvs().len(), 2);
    }

    #[test]
    fn scroll_history_new_tab() {
        let (bed, page) = bed("ok");
        assert_eq!(page.scroll("Safari", "Up").unwrap(), "Scrolled up");
        assert!(argv(&bed)[2].contains("window.scrollBy(0,-innerHeight"));
        assert!(script(&bed).contains("delay 0.4"));
        assert_eq!(page.scroll("Safari", "").unwrap(), "Scrolled down");
        assert_eq!(page.history("Safari", "back").unwrap(), "Went back");
        assert_eq!(argv(&bed)[2], "history.back();'ok'");
        assert_eq!(page.history("Safari", "forward").unwrap(), "Went forward");
        assert_eq!(page.history("Safari", "reload").unwrap(), "Reloaded");
        assert!(page.history("Safari", "sideways").is_err());
        assert_eq!(page.new_tab("Google Chrome").unwrap(), "Opened a new tab in Google Chrome");
        assert!(script(&bed).contains("make new tab at end of tabs of front window"));
    }

    #[test]
    fn spoken_tab_names() {
        assert_eq!(
            tab_candidates("https://www.YouTube.com/"),
            ["https://www.youtube.com/", "youtube.com", "youtube"]
        );
        assert_eq!(tab_candidates("my inbox"), ["my inbox"]);
        assert_eq!(tab_candidates("x"), [""; 0]);
    }

    #[test]
    fn close_tab_matches_through_argv() {
        let (bed, page) = bed("found YouTube - Home");
        let said = page.close_tab("Google Chrome", "you\"tube.com").unwrap();
        assert_eq!(said, "Closed the tab 'YouTube - Home'");
        assert_eq!(argv(&bed)[..3], ["osascript", "-", "you\"tube.com"]);
        assert!(!script(&bed).contains("you\"tube"));
        assert!(script(&bed).contains("title of t contains c"));
        bed.proc.on(OSA, "none");
        assert_eq!(say(page.close_tab("Safari", "inbox")), "No open tab in Safari matches inbox.");
        assert!(script(&bed).contains("name of t contains c"));
    }

    #[test]
    fn lists_the_tabs_of_every_window() {
        let sep = '\u{1f}';
        let raw = format!(
            "false{sep}https://a.b/{sep}A{sep}B\ntrue{sep}missing value{sep}Start Page\nnoise\n\
             false{sep}https://c.d/{sep}"
        );
        let (bed, page) = bed(&raw);
        let tab = |title: &str, url: &str, active| TabInfo { title: title.into(), url: url.into(), active };
        assert_eq!(
            page.list_tabs("Brave Browser").unwrap(),
            [
                tab(&format!("A{sep}B"), "https://a.b/", false),
                tab("Start Page", "", true),
                tab("", "https://c.d/", false)
            ]
        );
        let s = script(&bed);
        assert!(s.contains("if not (it is running) then return out")); // asking must not start it
        assert_eq!(argv(&bed), ["osascript", "-", SEP]);
        assert!(s.contains("set a to active tab index of w") && s.contains("title of tabs of w"));
        bed.proc.on(OSA, "");
        assert!(page.list_tabs("Safari").unwrap().is_empty());
        assert!(script(&bed).contains("index of current tab of w") && script(&bed).contains("name of tabs"));
    }

    #[test]
    fn focus_tab_matches_through_argv_and_names_the_open_tabs() {
        let (bed, page) = bed("found My Bank");
        let first = |bed: &TestBed| String::from_utf8(bed.proc.ran.lock()[0].stdin.clone()).unwrap();
        assert_eq!(page.focus_tab("Brave Browser", HOSTILE).unwrap(), "Switched to the tab 'My Bank'");
        assert_eq!(bed.proc.argvs()[0][2], HOSTILE.to_lowercase());
        let s = first(&bed);
        assert!(!s.contains("rm -rf") && s.contains("title of t contains c"));
        // by id: un-minimising reorders the windows, and a window held by number is then another one
        assert!(s.contains("repeat with w in (get windows)") && s.contains("if minimized of w then"));
        let at = |part: &str| s.find(part).unwrap();
        assert!(at("set active tab index of w to i") < at("set index of w to 1"));
        assert!(at("set index of w to 1") < at("activate") && at("activate") < at("return \"found \""));

        let (bed, page) = self::bed("found Inbox");
        page.focus_tab("Safari", "inbox").unwrap();
        assert!(first(&bed).contains("set current tab of w to t"));
        assert!(!first(&bed).contains("make new"));

        // "none" to the search; read as a list it holds no tab
        let (bed, page) = self::bed("none");
        assert_eq!(say(page.focus_tab("Safari", "mail")), "No tab is open in Safari.");
        assert_eq!(bed.proc.argvs().len(), 2);
        bed.proc.on(OSA, "true\u{1f}https://bank.test/\u{1f}My Bank\nfalse\u{1f}https://a.b/\u{1f}A");
        assert_eq!(
            say(page.focus_tab("Safari", "mail")),
            "No open tab in Safari matches mail. The open tabs are: 'My Bank', 'A'."
        );
    }

    #[test]
    fn long_pages_are_read_in_parts() {
        let (bed, page) = bed("more words");
        assert_eq!(page.read_text("Safari", 3).unwrap(), "more words");
        assert!(argv(&bed)[2].ends_with(r"replace(/\n{2,}/g,'\n').slice(7000,10500).replace(/\p{Cs}/gu,'')"));
        assert!(page.read_text("Safari", usize::MAX).is_ok());
        bed.proc.on(OSA, "");
        assert_eq!(say(page.read_text("Safari", 9)), "The page text has no part 9.");
        bed.proc.on(OSA, r#"{"url":"u","title":"t","text":"x","parts":4,"controls":[]}"#);
        assert_eq!(page.snapshot("Safari").unwrap().parts, 4);
    }

    #[test]
    fn a_select_takes_one_of_its_options() {
        let (bed, page) = bed("no option");
        assert_eq!(
            say(page.type_text("Safari", "4", "Atlantis", false)),
            "That list has no option 'Atlantis'."
        );
        assert!(argv(&bed)[2].contains("e.tagName==='SELECT'"));
    }

    #[test]
    fn front_tab_switch_reopen_close_window() {
        let (bed, page) = bed("");
        assert_eq!(page.close_tab("Safari", " ").unwrap(), "Closed the tab");
        assert!(script(&bed).contains("close current tab of front window"));
        assert_eq!(page.switch_tab("Safari", "prev").unwrap(), "Switched to the previous tab");
        assert!(script(&bed).contains("keystroke \"[\" using {command down, shift down}"));
        assert_eq!(page.switch_tab("Safari", "").unwrap(), "Switched to the next tab");
        assert!(script(&bed).contains("keystroke \"]\""));
        page.reopen_tab("Safari").unwrap();
        assert!(script(&bed).contains("keystroke \"t\" using {command down, shift down}"));
        assert_eq!(page.close_window("Microsoft Edge").unwrap(), "Closed the Microsoft Edge window");
        assert!(script(&bed).contains("close front window"));
    }

    const PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>LSHandlers</key><array>
<dict><key>LSHandlerPreferredVersions</key><dict><key>LSHandlerRoleAll</key><string>-</string></dict>
<key>LSHandlerRoleAll</key><string>com.apple.mail</string>
<key>LSHandlerURLScheme</key><string>mailto</string></dict>
<dict>
	<key>LSHandlerPreferredVersions</key>
	<dict>
		<key>LSHandlerRoleAll</key>
		<string>-</string>
	</dict>
	<key>LSHandlerRoleAll</key>
	<string>com.brave.Browser</string>
	<key>LSHandlerURLScheme</key>
	<string>https</string>
</dict>
</array></dict></plist>"#;

    #[test]
    fn picks_the_named_or_the_default_browser() {
        let (bed, page) = bed("");
        assert_eq!(page.pick_browser(" Chrome ").unwrap(), "Google Chrome");
        assert_eq!(
            say(page.pick_browser("firefox")),
            "I can drive Safari, Chrome, Brave or Edge, not firefox."
        );
        assert!(bed.proc.argvs().is_empty());
        bed.proc.on(&["defaults"], PLIST);
        assert_eq!(page.pick_browser("").unwrap(), "Brave Browser");
        bed.proc.on(&["defaults"], &PLIST.replace("com.brave.Browser", "org.mozilla.firefox"));
        assert_eq!(page.pick_browser("").unwrap(), "Safari");
        bed.proc.on_result(&["defaults"], 1, "", "Domain does not exist");
        assert_eq!(page.pick_browser(" ").unwrap(), "Safari");
    }
}
