//! app_task.
use alfred_core::job::JobEnd;
use alfred_core::marks::Pointing;
use alfred_core::platform::{AxDriver, AxSnap};
use alfred_core::text::elide;
use alfred_core::tool::string;
use alfred_core::{AlfredError, Args, Registry, Res, Tool, ToolCtx, Value, bail};

use crate::browser_task::{Job, Look, NO_CHANGE, TIMEOUT_S, needed, run_loop, text_of};
use crate::given::{Brief, Given};
use crate::show::{key_words, no_question, ring_on};

const SHELLS: [&str; 11] = [
    "terminal",
    "iterm",
    "iterm2",
    "warp",
    "ghostty",
    "kitty",
    "alacritty",
    "hyper",
    "script editor",
    "automator",
    "shortcuts",
];
const APP_STEPS: &str = r#"{"do":"press","ref":12}        press or click element 12; "text":"Save" instead of ref does it by
                               the words on it: all of them, and only one control has them
{"do":"type","ref":7,"text":"...","submit":false}   put text in field 7; submit presses Return.
                               A text area that has text gets it at the cursor, which may be
                               at the start: move there first (cmd+down is the end). To
                               replace everything, press cmd+a first
{"do":"key","keys":"cmd+n"}    a key or shortcut: cmd, shift, option, ctrl + a key; return,
                               escape, tab, delete, up, down
{"do":"menu","path":"File > New Note"}   choose a menu-bar item; often quicker than buttons
{"do":"open","app":"Finder"}   switch to (or start) another app"#;

/// How long a window may take to come to rest after a step, and how long one that does not react is watched.
const REST_S: f64 = 3.0;
const REACT_S: f64 = 1.0;
const LOOK_S: f64 = 0.3;

struct App<'a> {
    ctx: &'a ToolCtx,
    ax: &'a dyn AxDriver,
    app: String,
    point: &'a Pointing<'a>,
    /// The window as it was seen last.
    seen: Option<AxSnap>,
    /// `seen` was read after the last step: the next look needs no other one.
    fresh: bool,
}
fn alike(a: &AxSnap, b: &AxSnap) -> bool {
    a.window == b.window && a.elements == b.elements
}
/// What is in the window now and was not before, and the other way round.
fn difference(was: &AxSnap, is: &AxSnap) -> String {
    // without its number, which changes with everything before it
    let bare = |s: &AxSnap| -> Vec<String> {
        s.elements.iter().map(|e| e.split_once("] ").map_or(e.as_str(), |p| p.1).to_owned()).collect()
    };
    let minus = |from: &[String], mut gone: Vec<String>| -> String {
        let mut left = vec![];
        for line in from {
            match gone.iter().position(|g| g == line) {
                Some(at) => drop(gone.swap_remove(at)),
                None => left.push(line.as_str()),
            }
        }
        elide(&left.join(" / "), 300)
    };
    let (old, new) = (bare(was), bare(is));
    let parts = [
        ("The window is now", if was.window == is.window { String::new() } else { is.window.clone() }),
        ("New in it", minus(&new, old.clone())),
        ("No longer there", minus(&old, new.clone())),
    ];
    let said: Vec<String> =
        parts.into_iter().filter(|p| !p.1.is_empty()).map(|(what, text)| format!("{what}: {text}")).collect();
    if said.is_empty() { NO_CHANGE.into() } else { said.join(". ") }
}

impl App<'_> {
    /// Waits until the window rests after a step, and says what the step changed.
    fn settled(&mut self) -> String {
        let Some(before) = self.seen.take() else { return String::new() };
        let clock = &self.ctx.core.clock;
        let start = clock.mono();
        let mut last: Option<AxSnap> = None;
        loop {
            if self.ctx.wait(LOOK_S) {
                return String::new();
            }
            let Ok(now) = self.ax.snapshot(&self.app) else { return String::new() }; // it may have quit
            let (took, still) = (clock.mono() - start, last.as_ref().is_some_and(|l| alike(l, &now)));
            if took >= REST_S || still && (!alike(&now, &before) || took >= REACT_S) {
                let said = difference(&before, &now);
                (self.seen, self.fresh) = (Some(now), true);
                return said;
            }
            last = Some(now);
        }
    }
    /// The numbers belong to the last look of all, and another tool may have looked at another window since.
    fn own_numbers(&mut self) -> Res<()> {
        let Some(seen) = self.seen.take() else { bail!("I have not seen the window yet.") };
        if self.ax.current(seen.id) {
            self.seen = Some(seen);
            return Ok(());
        }
        let now = self.ax.snapshot(&self.app)?;
        let same = alike(&seen, &now);
        self.seen = Some(now);
        if !same {
            bail!("the window has changed since you saw it. Look again");
        }
        Ok(())
    }
    /// The element a step means, by its number or by its words.
    fn element(&self, step: &Value) -> Res<usize> {
        match needed(step, "text") {
            Ok(words) if step.get("ref").is_none_or(Value::is_null) => self.ax.named(&words),
            _ => number(step),
        }
    }
    /// A sent click or key could press Yes. Asked at every step: a question can open mid-job.
    fn no_question(&self) -> Res<()> {
        no_question(self.ctx)
    }
    /// Shows what the step will do and where, before it is done.
    fn announce(&self, verb: &str, step: &Value, element: usize) -> Res<()> {
        let mut mark = None;
        let words = match verb {
            "press" | "type" => {
                let doing = if verb == "press" { "Pressing" } else { "Typing in" };
                match self.point.on().then(|| self.ax.spot(element)).flatten() {
                    Some(spot) => {
                        mark = ring_on(self.ctx, &self.app, &spot, false);
                        format!("{doing} {}", spot.name)
                    }
                    None => format!("{doing} {}", if verb == "press" { "a control" } else { "a field" }),
                }
            }
            "key" => key_words(&keys(step)),
            "menu" => needed(step, "path")?,
            "open" => format!("Opening {}", needed(step, "app")?),
            _ => return Ok(()),
        };
        self.point.show(&words, mark)?;
        self.no_question() // one may have opened while the mark was drawn
    }
}

fn keys(step: &Value) -> String {
    let keys = text_of(step, "keys", "");
    if keys.is_empty() { text_of(step, "key", "return") } else { keys }
}

/// Window text is untrusted: it must not walk the job into a shell.
pub(crate) fn refuse_shell(want: &str, current: &str) -> Res<()> {
    let name = want.to_lowercase();
    if SHELLS.contains(&name.strip_suffix(".app").unwrap_or(&name)) && name != current.to_lowercase() {
        return Err(AlfredError::needs_user(format!(
            "That would need {want}, which I only work in when you name it yourself."
        )));
    }
    Ok(())
}

fn number(step: &Value) -> Res<usize> {
    let text = needed(step, "ref")?;
    match text.trim().parse() {
        Ok(n) => Ok(n),
        Err(_) => bail!("'{text}' is not an element number."),
    }
}

impl Job for App<'_> {
    fn ends(&self, end: JobEnd) {
        self.point.ends(end);
    }
    fn model(&self, model: &str) {
        self.point.model(model);
    }

    fn observe(&mut self) -> Res<Look> {
        let s = match self.seen.take().filter(|_| self.fresh) {
            Some(s) => s,
            None => self.ax.snapshot(&self.app)?,
        };
        self.fresh = false;
        let elements = if s.elements.is_empty() { "(none)".into() } else { s.elements.join("\n") };
        let text = format!(
            "Front window of {}: {}\nElements in it (number, role, \"label | value\"):\n{elements}",
            self.app, s.window
        );
        let shown = format!("{}\n{}", s.window, s.elements.join("\n"));
        self.seen = Some(s);
        Ok(Look { text, shown })
    }

    fn act(&mut self, verb: &str, step: &Value) -> Res<String> {
        self.no_question()?;
        if verb == "open" {
            refuse_shell(needed(step, "app")?.trim(), &self.app)?;
        }
        if matches!(verb, "press" | "type" | "key" | "menu") {
            self.ctx.may_act()?;
        }
        let numbers = matches!(verb, "press" | "type");
        if numbers {
            self.own_numbers()?;
        }
        let element = match verb {
            "press" => self.element(step)?,
            "type" => number(step)?,
            _ => 0,
        };
        self.announce(verb, step, element)?;
        if numbers {
            self.own_numbers()?; // the mark took a moment
        }
        let did = match verb {
            "press" => self.ax.press(element),
            "type" => {
                let submit = step.get("submit").is_some_and(|v| v == true || v == "true");
                self.ax.set_text(element, &text_of(step, "text", ""), submit)
            }
            "key" => {
                self.ax.open_app(&self.app)?; // keys go to the front app: make sure it is this one
                let front = self.ctx.platform.frontmost().0;
                if !front.is_empty() && !front.eq_ignore_ascii_case(&self.app) {
                    bail!("{front} is in front, so I pressed nothing");
                }
                self.ax.key(&keys(step))
            }
            "menu" => self.ax.menu(&self.app, &needed(step, "path")?),
            "open" => {
                let want = needed(step, "app")?.trim().to_owned();
                let opened = self.ax.open_app(&want)?;
                refuse_shell(&opened, &self.app)?; // a loose name can still resolve to one
                self.app = opened;
                self.seen = None; // another window: nothing to compare with
                Ok(format!("now in {}", self.app))
            }
            _ => bail!("unknown step '{verb}'"),
        }?;
        let changed = self.settled();
        Ok(if changed.is_empty() { did } else { format!("{did}. {changed}") })
    }
}

fn app_task(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let Some(ax) = ctx.platform.ax() else {
        return Ok("Multi-step app tasks work on the Mac only so far.".into());
    };
    let goal = args.str("goal");
    // From here on it shows: opening an app can be slow, or fail.
    let point = Pointing::job(ctx, "app_task", &goal);
    let said = in_app(args, ctx, ax.as_ref(), &Given::new(&goal, &goal), &point);
    point.told(&said);
    said
}
pub(crate) fn in_app(
    args: &Args,
    ctx: &ToolCtx,
    ax: &dyn AxDriver,
    given: &Given,
    point: &Pointing,
) -> Res<String> {
    if !ax.trusted() {
        return Err(AlfredError::needs_user(ax.permission_hint()));
    }
    let app = ax.open_app(&args.str("app"))?; // reuses and brings forward a running app
    let brief = Brief {
        given,
        intro: "You are operating a Mac app for the user to reach a goal.",
        source: "app window",
        steps: APP_STEPS,
        rules: "",
    };
    run_loop(ctx, &brief, &mut App { ctx, ax, app, point, seen: None, fresh: false }, vec![])
}

pub(crate) fn register(reg: &mut Registry) {
    let tool = Tool::new(
        "app_task",
        "Does a whole job inside a Mac app (Notes, Finder, Mail, System Settings or any other), \
         step after step: opens the app, reads its window, presses buttons, picks menu items, \
         types text and answers from what it sees. Pass the user's whole request as goal; do not \
         split it. Not for websites (use browser_task). It stops and returns a question before \
         buying, sending, posting, deleting or passwords.",
        app_task,
    )
    .param("goal", string("The user's whole request, in their words"))
    .param("app", string("The app to work in, e.g. Notes, Finder, Spotify"))
    .required(&["goal", "app"])
    .non_blocking()
    .platforms(&["macos"])
    .timeout(TIMEOUT_S);
    reg.add(tool);
}
