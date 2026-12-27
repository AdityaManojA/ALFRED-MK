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
/// Whether a field that has `now` took `text`. It may add to it, as an address bar does.
pub(super) fn took(now: &str, text: &str, insert: bool) -> bool {
    if insert {
        return even(now).contains(&even(text));
    }
    even(now).starts_with(&even(text)) || !bare(text).is_empty() && bare(now).starts_with(&bare(text))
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

    /// The one control of the last snapshot that carries `words`.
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
        let best = found.iter().map(|f| f.0).min();
        found.retain(|f| Some(f.0) == best);
        match &found[..] {
            [] => bail!("No control in the window says {}.", quoted(words)),
            [one] => Ok(one.1),
            many => {
                let all: Vec<String> =
                    many.iter().take(6).map(|f| format!("[{}] {}", f.1, quoted(&cut(&f.2, 40)))).collect();
                bail!("Several controls say {}: {}. Use the number.", quoted(words), all.join(", "))
            }
        }
    }

    /// Puts `text` in the field and reads it back.
    pub(super) fn put_text(&self, el: &N::El, text: &str) -> Res<String> {
        let focused = self.native.set(el, "AXFocused", &Val::Bool(true))
            || matches!(self.native.attr(el, "AXFocused"), Some(Val::Bool(true)));
        // AXValue of a text area is the whole document; one that cannot be read may not be empty
        let insert = self.text(el, "AXRole") == "AXTextArea"
            && !matches!(self.native.attr(el, "AXValue"), Some(Val::Text(s)) if s.is_empty());
        let name = if insert { "AXSelectedText" } else { "AXValue" };
        if !self.native.set(el, name, &Val::Text(text.into())) {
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
        for tries in 0..10 {
            let Some(Val::Text(now)) = self.native.attr(el, "AXValue") else { break };
            if took(&now, text, insert) {
                return Ok(match insert {
                    true => "typed, and it is in the text now".into(),
                    false => format!("typed, and the field now has {}", quoted(&cut(&now, 100))),
                });
            }
            if tries == 9 {
                let has = if insert {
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
