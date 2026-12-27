//! A page driver and an accessibility driver that record what they were asked to do.
use std::collections::HashMap;

use alfred_core::marks::{Bit, Spot};
use alfred_core::platform::{AxDriver, AxSnap, PageDriver, PageSnap, TabInfo, WinState, WindowInfo};
use alfred_core::tool::Cancel;
use alfred_core::{AlfredError, Res, Value};
use parking_lot::Mutex;

/// The step; a "done" without proof gets one that the fake page and the fake window both show.
pub fn proven(step: &Value) -> Value {
    let mut step = step.clone();
    if step["do"] == "done" && step["proof"].is_null() {
        step["proof"] = "a".into();
    }
    step
}

#[derive(Default)]
pub struct Log {
    pub calls: Mutex<Vec<String>>,
    pub fail: Mutex<HashMap<&'static str, AlfredError>>,
    pub cancel_on: Mutex<Option<(&'static str, Cancel)>>,
}
impl Log {
    pub fn did(&self, name: &'static str, args: String) -> Res<String> {
        self.calls.lock().push(format!("{name} {args}").trim_end().to_owned());
        if let Some((at, cancel)) = &*self.cancel_on.lock()
            && *at == name
        {
            cancel.set();
        }
        self.fail.lock().get(name).cloned().map_or_else(|| Ok(format!("{name} ok")), Err)
    }
    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().clone()
    }
}

#[derive(Default)]
pub struct FakePage {
    pub log: Log,
    pub text: Mutex<String>,
    /// Parts 2 and on of the page text.
    pub more: Mutex<Vec<String>>,
    pub tabs: Mutex<Vec<TabInfo>>,
    /// What `locate` finds; None: it cannot tell.
    pub place: Mutex<Option<Spot>>,
    /// What `bits` reads; `place` finds each where it is.
    pub bits: Mutex<Vec<Bit>>,
    /// The page has a clock: no two looks at it are alike.
    pub clock: Mutex<bool>,
    /// A click opens one more tab.
    pub pops_up: Mutex<bool>,
    /// So many of several bits are out of view.
    pub hidden: Mutex<usize>,
}
impl PageDriver for FakePage {
    fn pick_browser(&self, name: &str) -> Res<String> {
        self.log.did("pick_browser", name.into())?;
        match name {
            "Firefox" | "Finder" => {
                Err(AlfredError::user(format!("I can drive Safari, Chrome, Brave or Edge, not {name}.")))
            }
            "Brave Browser" => Ok(name.into()),
            _ => Ok("Safari".into()),
        }
    }
    fn goto(&self, _: &str, url: &str) -> Res<String> {
        self.tabs.lock().iter_mut().filter(|t| t.active).for_each(|t| t.url = url.into());
        self.log.did("goto", url.into())
    }
    fn new_tab(&self, _: &str) -> Res<String> {
        let mut tabs = self.tabs.lock();
        tabs.iter_mut().for_each(|t| t.active = false);
        let id = format!("new{}", tabs.len());
        tabs.push(TabInfo { id, active: true, ..TabInfo::default() });
        self.log.did("new_tab", String::new())
    }
    fn close_tab(&self, _: &str, q: &str) -> Res<String> {
        self.log.did("close_tab", q.into())
    }
    fn switch_tab(&self, _: &str, d: &str) -> Res<String> {
        self.log.did("switch_tab", d.into())
    }
    fn list_tabs(&self, app: &str) -> Res<Vec<TabInfo>> {
        self.log.did("list_tabs", app.into())?;
        Ok(self.tabs.lock().clone())
    }
    fn focus_tab(&self, _: &str, q: &str) -> Res<String> {
        let mut tabs = self.tabs.lock();
        if let Some(at) = tabs.iter().position(|t| t.title.to_lowercase().contains(q)) {
            tabs.iter_mut().enumerate().for_each(|(i, t)| t.active = i == at);
        }
        self.log.did("focus_tab", q.into())
    }
    fn show_tab(&self, _: &str, tab: &TabInfo) -> Res<String> {
        self.tabs.lock().iter_mut().for_each(|t| t.active = t.id == tab.id);
        self.log.did("show_tab", tab.id.clone())
    }
    fn reopen_tab(&self, _: &str) -> Res<String> {
        self.log.did("reopen_tab", String::new())
    }
    fn close_window(&self, _: &str) -> Res<String> {
        self.log.did("close_window", String::new())
    }
    fn snapshot(&self, _: &str) -> Res<PageSnap> {
        self.log.did("snapshot", String::new())?;
        let mut text = self.text.lock().clone();
        if *self.clock.lock() {
            text += &format!(" {} seconds", self.log.calls().len());
        }
        let front = self.tabs.lock().iter().find(|t| t.active).map(|t| t.url.clone());
        Ok(PageSnap {
            url: front.filter(|u| !u.is_empty()).unwrap_or("https://a.test/".into()),
            title: "A".into(),
            text: text.clone(),
            parts: self.more.lock().len() + 1,
            screen: text,
            at: "1 of 1".into(),
            controls: vec!["[0] a \"Home\" -> https://a.test/".into(), "[1] button \"Below\"".into()],
            seen: 1,
            ..PageSnap::default()
        })
    }
    fn read_text(&self, _: &str, part: usize) -> Res<String> {
        self.log.did("read_text", part.to_string())?;
        let all = [vec![self.text.lock().clone()], self.more.lock().clone()].concat();
        all.get(part - 1).cloned().ok_or_else(|| AlfredError::user(format!("no part {part}")))
    }
    fn click(&self, _: &str, t: &str) -> Res<String> {
        if *self.pops_up.lock() {
            self.new_tab("")?;
        }
        self.log.did("click", t.into())
    }
    fn hover(&self, _: &str, t: &str) -> Res<String> {
        self.log.did("hover", t.into())
    }
    fn type_text(&self, _: &str, t: &str, text: &str, submit: bool, add: bool) -> Res<String> {
        self.log.did("type_text", format!("{t}|{text}|{submit}{}", if add { "|add" } else { "" }))
    }
    fn scroll(&self, _: &str, d: &str) -> Res<String> {
        self.log.did("scroll", d.into())
    }
    fn find(&self, _: &str, text: &str) -> Res<String> {
        self.log.did("find", text.into())
    }
    fn wait(&self, _: &str, text: &str, gone: bool, secs: f64) -> Res<String> {
        self.log.did("wait", format!("{text}|{gone}|{secs}"))
    }
    fn history(&self, _: &str, how: &str) -> Res<String> {
        self.log.did("history", how.into())
    }
    fn press(&self, _: &str, key: &str) -> Res<String> {
        self.log.did("press", key.into())
    }
    fn locate(&self, _: &str, t: &str) -> Res<Spot> {
        let found = self.place.lock().clone().ok_or_else(AlfredError::unsupported)?;
        self.log.did("locate", t.into())?;
        Ok(found)
    }
    fn bits(&self, _: &str) -> Res<Vec<Bit>> {
        self.log.did("bits", String::new())?;
        Ok(self.bits.lock().clone())
    }
    fn place(&self, _: &str, of: &[usize], words: &str, scroll: bool) -> Res<Spot> {
        self.log.did("place", format!("{of:?} {words}|{scroll}"))?;
        let at = self.bits.lock().get(of[0]).map(|b| b.at).ok_or_else(AlfredError::unsupported)?;
        Ok(Spot { at, parts: of.len().saturating_sub(*self.hidden.lock()), ..Spot::default() })
    }
}

#[derive(Default)]
pub struct FakeAx {
    pub log: Log,
    pub untrusted: Mutex<bool>,
    /// What is in the window, or in a menu when it has a `via`; element n is spots[n - 1].
    pub spots: Mutex<Vec<Spot>>,
    /// What the window shows once something was pressed.
    pub after: Mutex<Vec<String>>,
    /// Every text typed stays in the window, after those before it.
    pub grows: Mutex<bool>,
    /// The looks at any window, those of other tools too.
    pub looks: Mutex<u64>,
}
impl AxDriver for FakeAx {
    fn trusted(&self) -> bool {
        !*self.untrusted.lock()
    }
    fn permission_hint(&self) -> &'static str {
        "Allow Accessibility."
    }
    fn open_app(&self, name: &str) -> Res<String> {
        self.log.did("open_app", name.into())?;
        let mut c = name.chars();
        Ok(c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default())
    }
    fn snapshot(&self, app: &str) -> Res<AxSnap> {
        let mut elements = vec!["[1] Button \"A\"".to_owned()];
        if self.log.calls().iter().any(|c| c.starts_with("press")) {
            elements.extend(self.after.lock().clone());
        }
        if *self.grows.lock() {
            let typed = self.log.calls().iter().filter(|c| c.starts_with("set_text")).count();
            elements.push(format!("[2] TextArea \"{}\"", "milk".repeat(typed)));
        }
        *self.looks.lock() += 1;
        Ok(AxSnap { id: *self.looks.lock(), app: app.into(), window: "All Notes".into(), elements })
    }
    fn current(&self, id: u64) -> bool {
        *self.looks.lock() == id
    }
    fn press(&self, n: usize) -> Res<String> {
        self.log.did("press", n.to_string())
    }
    fn named(&self, words: &str) -> Res<usize> {
        self.log.did("named", words.into()).map(|_| 7)
    }
    fn set_text(&self, n: usize, text: &str, submit: bool) -> Res<String> {
        self.log.did("set_text", format!("{n}|{text}|{submit}"))
    }
    fn key(&self, combo: &str) -> Res<String> {
        self.log.did("key", combo.into())
    }
    fn menu(&self, app: &str, path: &str) -> Res<String> {
        self.log.did("menu", format!("{app}|{path}"))
    }
    fn list_windows(&self) -> Res<Vec<WindowInfo>> {
        Ok(vec![])
    }
    fn move_window(&self, _: &str, _: i32, _: i32, _: i32, _: i32) -> Res<()> {
        Ok(())
    }
    fn set_window_state(&self, _: &str, _: WinState) -> Res<()> {
        Ok(())
    }
    fn spot(&self, n: usize) -> Option<Spot> {
        let found = self.spots.lock().get(n - 1).cloned()?;
        self.log.did("spot", n.to_string()).ok()?;
        Some(found)
    }
    fn bits(&self, app: &str, page: bool) -> Res<Vec<Bit>> {
        self.log.did("bits", format!("{app}|{page}"))?;
        let bit = |s: &Spot| Bit {
            text: if s.via.is_empty() { s.name.clone() } else { String::new() },
            kind: s.kind.clone(),
            control: true,
            seen: !s.at.is_empty(),
            at: s.at,
            ..Bit::default()
        };
        Ok(self.spots.lock().iter().map(bit).collect())
    }
    fn place(&self, of: &[usize]) -> Res<Spot> {
        self.log.did("place", format!("{of:?}"))?;
        Ok(self.spots.lock()[of[0]].clone())
    }
    fn menu_items(&self, _: &str, _: &str) -> Res<Vec<Spot>> {
        Ok(self.spots.lock().iter().filter(|s| !s.via.is_empty()).cloned().collect())
    }
}
