//! app_task.
use alfred_core::job::JobEnd;
use alfred_core::marks::Pointing;
use alfred_core::platform::AxDriver;
use alfred_core::tool::string;
use alfred_core::{AlfredError, Args, Registry, Res, Tool, ToolCtx, Value, bail};

use crate::browser_task::{Brief, Job, TIMEOUT_S, needed, run_loop, text_of};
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
const APP_STEPS: &str = r#"{"do":"press","ref":12}        press or click element 12
{"do":"type","ref":7,"text":"...","submit":false}   put text in field 7; submit presses Return.
                               A text area that has text gets it at the cursor, which may be
                               at the start: move there first (cmd+down is the end). To
                               replace everything, press cmd+a first
{"do":"key","keys":"cmd+n"}    a key or shortcut: cmd, shift, option, ctrl + a key; return,
                               escape, tab, delete, up, down
{"do":"menu","path":"File > New Note"}   choose a menu-bar item; often quicker than buttons
{"do":"open","app":"Finder"}   switch to (or start) another app"#;

struct App<'a> {
    ctx: &'a ToolCtx,
    ax: &'a dyn AxDriver,
    app: String,
    point: &'a Pointing<'a>,
}
impl App<'_> {
    /// A sent click or key could press Yes. Asked at every step: a question can open mid-job.
    fn no_question(&self) -> Res<()> {
        no_question(self.ctx)
    }
    /// Shows what the step will do and where, before it is done.
    fn announce(&self, verb: &str, step: &Value) -> Res<()> {
        if !self.point.on() {
            return Ok(());
        }
        let mut mark = None;
        let words = match verb {
            "press" | "type" => {
                let doing = if verb == "press" { "Pressing" } else { "Typing in" };
                match self.ax.spot(number(step)?) {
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
fn refuse_shell(want: &str, current: &str) -> Res<()> {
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

    fn observe(&mut self) -> Res<String> {
        let s = self.ax.snapshot(&self.app)?;
        let elements = if s.elements.is_empty() { "(none)".into() } else { s.elements.join("\n") };
        Ok(format!(
            "Front window of {}: {}\nElements in it (number, role, \"label | value\"):\n{elements}",
            self.app, s.window
        ))
    }

    fn act(&mut self, verb: &str, step: &Value) -> Res<String> {
        self.no_question()?;
        if verb == "open" {
            refuse_shell(needed(step, "app")?.trim(), &self.app)?;
        }
        self.announce(verb, step)?;
        match verb {
            "press" => self.ax.press(number(step)?),
            "type" => {
                let submit = step.get("submit").is_some_and(|v| v == true || v == "true");
                self.ax.set_text(number(step)?, &text_of(step, "text", ""), submit)
            }
            "key" => {
                self.ax.open_app(&self.app)?; // keys go to the front app: make sure it is this one
                self.ax.key(&keys(step))
            }
            "menu" => self.ax.menu(&self.app, &needed(step, "path")?),
            "open" => {
                let want = needed(step, "app")?.trim().to_owned();
                let opened = self.ax.open_app(&want)?;
                refuse_shell(&opened, &self.app)?; // a loose name can still resolve to one
                self.app = opened;
                Ok(format!("now in {}", self.app))
            }
            _ => bail!("unknown step '{verb}'"),
        }
    }
}

fn app_task(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let Some(ax) = ctx.platform.ax() else {
        return Ok("Multi-step app tasks work on the Mac only so far.".into());
    };
    let goal = args.str("goal");
    // From here on it shows: opening an app can be slow, or fail.
    let point = Pointing::job(ctx, "app_task", &goal);
    let said = in_app(args, ctx, ax.as_ref(), &goal, &point);
    point.told(&said);
    said
}
fn in_app(args: &Args, ctx: &ToolCtx, ax: &dyn AxDriver, goal: &str, point: &Pointing) -> Res<String> {
    if !ax.trusted() {
        point.ends(JobEnd::Asks);
        return Ok(ax.permission_hint().into());
    }
    let app = ax.open_app(&args.str("app"))?; // reuses and brings forward a running app
    let brief = Brief {
        goal,
        intro: "You are operating a Mac app for the user to reach a goal.",
        source: "app window",
        steps: APP_STEPS,
        rules: "",
    };
    run_loop(ctx, &brief, &mut App { ctx, ax, app, point }, vec![])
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
