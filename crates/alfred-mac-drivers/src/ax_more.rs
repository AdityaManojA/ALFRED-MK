//! Finding an element by its words, typing with a look at the result, and waking Electron apps.
use super::*;

/// A window with fewer elements than this may not have built them all yet.
const FEW: usize = 8;

/// Lower case and single spaces, so that a field that tidies up what it gets still counts.
fn even(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}
/// The same without punctuation: "1,200" and "+1 (555) 010" are what fields make of plain numbers.
fn bare(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}
/// "$1,200.50" as "1200.5", however its digits are set. None for other text, and for "007": that is a code.
fn number(s: &str) -> Option<String> {
    let mut s: String = s.chars().filter(|c| !c.is_whitespace() && !"$€£¥₹+".contains(*c)).collect();
    s = s.replace('−', "-");
    if let Some((_, last)) = s.rsplit_once(',') {
        // "1,200" and "1,20,000" are groups, "12,50" is a decimal
        let groups = last.split('.').next().is_some_and(|g| g.len() == 3);
        s = s.replace(',', if groups { "" } else { "." });
    }
    let (sign, s) = s.strip_prefix('-').map_or(("", s.as_str()), |rest| ("-", rest));
    let (whole, part) = s.split_once('.').unwrap_or((s, ""));
    let digits = |d: &str| d.bytes().all(|b| b.is_ascii_digit());
    let code = whole.len() > 1 && whole.starts_with('0');
    if whole.is_empty() && part.is_empty() || code || !digits(whole) || !digits(part) {
        return None;
    }
    let whole = if whole.is_empty() { "0" } else { whole };
    Some(format!("{sign}{whole}.{}", part.trim_end_matches('0')))
}
/// Whether a field that had `was` and has `now` took `text`. It may set its own punctuation and add a unit;
/// `longer`: it may complete the text, as an address bar does.
pub(super) fn took(was: Option<&str>, now: &str, text: &str, longer: bool) -> bool {
    if text.is_empty() || even(now) == even(text) {
        return now.is_empty() || !text.is_empty();
    }
    if longer && number(now).is_none() && was != Some(now) && even(now).starts_with(&even(text)) {
        return true;
    }
    if let Some(want) = number(text) {
        let digits: String = now.chars().filter(|c| c.is_ascii_digit() || ".,-−".contains(*c)).collect();
        if let Some(has) = number(&digits) {
            return has == want;
        }
    }
    !bare(text).is_empty() && bare(now) == bare(text)
}
/// Whether a document got `text` at the cursor, in place of `picked`: it has it once more than before.
pub(super) fn inserted(was: Option<&str>, picked: &str, now: &str, text: &str) -> bool {
    let what = even(text);
    if what.is_empty() {
        return was != Some(now); // a new line
    }
    let times = |s: &str| even(s).matches(&what).count();
    times(now) + times(picked) > was.map_or(0, times)
}

impl<N: Native> Ax<N> {
    /// Electron apps build their Accessibility elements only when this switch is on. Once for each app.
    /// The answer to it is no use: older versions refuse it and still obey.
    pub(super) fn wake(&self, pid: i32, root: &N::El) {
        if !self.native.trusted() || !self.woken.lock().insert(pid) {
            return;
        }
        self.native.set(root, "AXManualAccessibility", &Val::Bool(true));
        let count = || {
            let mut n = 0;
            if let Some(win) = self.front_window(root) {
                self.walk(win, |_, _| {
                    n += 1;
                    n < FEW
                });
            }
            n
        };
        let before = count();
        for _ in 0..5 {
            if before >= FEW || count() > before {
                break;
            }
            self.pause(0.3);
        }
    }

    /// The items one level inside the menus that fit, each at the title of its menu.
    pub(super) fn in_menus(&self, titles: &[N::El], words: &str) -> Vec<(u8, Spot)> {
        let mut found = vec![];
        for title in titles {
            let (menu, at) = (self.text(title, "AXTitle"), self.in_view(title));
            let items =
                self.elements(title, "AXChildren").into_iter().flat_map(|m| self.elements(&m, "AXChildren"));
            for item in items {
                let name = self.text(&item, "AXTitle");
                if let (Some(rank), Some(at)) = (rank(&name, words), at) {
                    let via = format!("{menu} > {name}");
                    found.push((rank, Spot { name, kind: "menu item".into(), at, via, from: AX, parts: 1 }));
                }
            }
        }
        found
    }

    pub(super) fn numbered(&self, n: usize) -> Res<(N::El, Owner<N>)> {
        let refs = self.refs.lock();
        let found = n.checked_sub(1).and_then(|i| refs.get(i).cloned());
        let el = found.ok_or_else(|| user!("There is no element {n} in the last snapshot."))?;
        Ok((el, self.owner.lock().clone()))
    }

    /// The one control of the last snapshot that is called `words`. One that only has the words in it is named
    /// in the error, with its number: "Don't Save" is not "Save".
    pub(super) fn by_words(&self, words: &str) -> Res<usize> {
        let refs = self.refs.lock().clone();
        let mut found: Vec<(u8, usize, String)> = vec![];
        for (i, el) in refs.iter().enumerate() {
            let role = self.text(el, "AXRole");
            if !ACTIONABLE.contains(&role.as_str()) && !["AXLink", "AXMenuItem"].contains(&role.as_str()) {
                continue;
            }
            let best = self.names(el, &role).into_iter().filter_map(|n| Some((rank(&n, words)?, n))).min();
            found.extend(best.map(|(rank, name)| (rank, i + 1, name)));
        }
        let list = |of: Vec<&(u8, usize, String)>| -> String {
            let line = |f: &&(u8, usize, String)| format!("[{}] {}", f.1, quoted(&cut(&f.2, 40)));
            of.iter().take(6).map(line).collect::<Vec<_>>().join(", ")
        };
        let (exact, loose): (Vec<_>, Vec<_>) = found.iter().partition(|f| f.0 == 0);
        match &exact[..] {
            [one] => Ok(one.1),
            [] if loose.is_empty() => bail!("No control in the window says {}.", quoted(words)),
            [] => bail!(
                "No control is called just {}. There is: {}. Use the number if you mean that.",
                quoted(words),
                list(loose)
            ),
            _ => bail!("Several controls say {}: {}. Use the number.", quoted(words), list(exact)),
        }
    }

    /// Brings the app forward. Keys and clicks go to what is in front: an error when that stays another app.
    pub(super) fn forward(&self, owner: &Owner<N>) -> Res<()> {
        let Some((pid, root)) = owner else { bail!("I do not know which app that is in.") };
        for tries in 0..10 {
            if matches!(self.native.attr(root, "AXFrontmost"), Some(Val::Bool(true))) {
                return Ok(());
            }
            if tries == 0 {
                self.native.activate(*pid);
            }
            self.pause(0.1);
        }
        bail!("Another app is in front, so I sent it nothing.")
    }

    /// Puts `text` in the field and reads it back.
    pub(super) fn put_text(&self, el: &N::El, owner: &Owner<N>, text: &str) -> Res<String> {
        let focused = self.native.set(el, "AXFocused", &Val::Bool(true))
            || matches!(self.native.attr(el, "AXFocused"), Some(Val::Bool(true)));
        let role = self.text(el, "AXRole");
        let was = match self.native.attr(el, "AXValue") {
            Some(Val::Text(s)) => Some(s),
            _ => None,
        };
        // AXValue of a text area is the whole document; one that cannot be read may not be empty
        let insert = role == "AXTextArea" && was.as_deref() != Some("");
        let picked = if insert { self.text(el, "AXSelectedText") } else { String::new() };
        let address = text.contains('.') && !text.contains([' ', '@']);
        let longer = address
            || ["AXComboBox", "AXSearchField"].contains(&role.as_str())
            || self.text(el, "AXSubrole") == "AXSearchField";
        let name = if insert { "AXSelectedText" } else { "AXValue" };
        if !self.native.set(el, name, &Val::Text(text.into())) {
            if !focused {
                bail!("I could not put the cursor in that field."); // keys would land somewhere else
            }
            self.forward(owner)?;
            self.core.may_send_input()?;
            // the field refuses it: type it (argv, never part of the script)
            let script =
                "on run argv\ntell application \"System Events\" to keystroke (item 1 of argv)\nend run";
            let res = self.core.proc.osascript(script, &[text], 20.0);
            if !res.ok() {
                let why = res.err.trim();
                bail!("{}", if why.is_empty() { "Typing failed." } else { why });
            }
        }
        for tries in 0..10 {
            let Some(Val::Text(now)) = self.native.attr(el, "AXValue") else { break };
            let was = was.as_deref();
            let ok = match insert && !text.is_empty() {
                true => inserted(was, &picked, &now, text),
                false => took(was, &now, text, longer),
            };
            if ok {
                return Ok(match insert {
                    true => "typed, and it is in the text now".into(),
                    false => format!("typed, and the field now has {}", quoted(&cut(&now, 100))),
                });
            }
            if tries == 9 {
                let has = if insert && !text.is_empty() {
                    "the text does not have it".into()
                } else {
                    format!("the field has {}", quoted(&cut(&now, 100)))
                };
                bail!("I typed it, but {has}.");
            }
            self.pause(0.1); // the app takes keys in its own time
        }
        Ok("typed, but the field does not tell what it has: look".into())
    }
}
