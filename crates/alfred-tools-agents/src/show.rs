//! show_on_screen, and how the step loops name and ring what they are about to use.
use alfred_core::marks::{self, Mark, Spot, plain_line, rank};
use alfred_core::tool::{string, strings};
use alfred_core::{AlfredError, Args, ErrorKind, Registry, Res, Tool, ToolCtx, bail, confirm, user};

const POINT_S: f32 = 8.0;
const CARD_S: f32 = 60.0;
const MAX_CHOICES: usize = 6;

pub(crate) fn no_question(ctx: &ToolCtx) -> Res<()> {
    match ctx.gate.pending_title() {
        Some(title) => Err(AlfredError::needs_user(confirm::busy(&title))),
        None => Ok(()),
    }
}
/// A window can hang over the edge of the desktop: a mark there would not be seen.
fn on_a_display(ctx: &ToolCtx, spot: &Spot) -> bool {
    ctx.platform.on_a_display(spot.at.x + spot.at.w / 2.0, spot.at.y + spot.at.h / 2.0)
}
/// A ring for a control of `app`, but only when that app is in front: otherwise it would lie on
/// another one.
pub(crate) fn ring_on(ctx: &ToolCtx, app: &str, spot: &Spot, hover: bool) -> Option<Mark> {
    let in_front = ctx.platform.frontmost().0.eq_ignore_ascii_case(app);
    if spot.at.is_empty() || !in_front || !on_a_display(ctx, spot) {
        return None;
    }
    let (at, tag) = (spot.at, name(spot));
    Some(if hover { Mark::Hover { at, tag } } else { Mark::Ring { at, tag } })
}
fn name(spot: &Spot) -> String {
    plain_line(&spot.name, 32)
}
/// A key that only types a character is not named: it may be part of something private.
pub(crate) fn key_words(key: &str) -> String {
    let (mods, last) = key.trim().rsplit_once('+').unwrap_or(("", key.trim()));
    let types = last.chars().count() < 2 && matches!(mods.trim().to_lowercase().as_str(), "" | "shift");
    if types { "Pressing a key".into() } else { format!("Pressing {key}") }
}

/// Everything in the front app that `target` can mean; never empty.
fn look(ctx: &ToolCtx, app: &str, target: &str) -> Res<Vec<Spot>> {
    let Some(ax) = ctx.platform.ax() else { bail!("I can point at things on the Mac only so far.") };
    let found = ax.find(app, target)?;
    if !found.is_empty() {
        return Ok(found);
    }
    let none = || user!("I could not find {} in {app}.", plain_line(target, 60));
    let Some(page) = ctx.platform.page() else { return Err(none()) };
    let Ok(browser) = page.pick_browser(app) else { return Err(none()) };
    let spot = match page.locate(&browser, target) {
        Err(e) if e.kind != ErrorKind::NeedsUser && e.say.starts_with("Nothing on the page") => {
            return Err(none());
        }
        found => found?,
    };
    if rank(&spot.name, target).is_none() {
        return Err(none()); // the page driver also takes parts of words and selectors
    }
    if spot.at.is_empty() {
        bail!(
            "{} is on the page, but I cannot tell where in the window: the page is zoomed or has a panel beside it.",
            name(&spot)
        );
    }
    Ok(vec![spot])
}

/// The one thing meant. Several: nothing is ringed, each gets a number, and the error lists them.
fn the_one(ctx: &ToolCtx, app: &str, target: &str) -> Res<Spot> {
    let mut found = look(ctx, app, target)?;
    let first = name(&found[0]);
    found.retain(|s| on_a_display(ctx, s));
    if found.is_empty() {
        bail!("{first} is in {app}, but off the screen: its window hangs over the edge.");
    }
    if found.len() == 1 {
        return Ok(found.remove(0));
    }
    let mut list = vec![];
    for (i, s) in found.iter().take(MAX_CHOICES).enumerate() {
        marks::put(ctx, &format!("show/{}", i + 1), Mark::Number { at: s.at, n: i as u8 + 1 }, POINT_S);
        let place = if s.via.is_empty() { &s.kind } else { &s.via };
        list.push(format!("{}. {} ({})", i + 1, name(s), plain_line(place, 60)));
    }
    bail!(
        "{} things in {app} fit {}, so I marked none of them, only numbered them on the screen: {}. Ask which one is meant.",
        found.len(),
        plain_line(target, 60),
        list.join("; ")
    )
}

/// The app in front, which must be `named` when the user names one: this tool only points, so it
/// neither starts an app nor takes the focus.
fn front(ctx: &ToolCtx, named: &str) -> Res<String> {
    let front = ctx.platform.frontmost().0;
    if front.is_empty() {
        bail!("I could not tell which app is in front.");
    }
    // "Photoshop" for "Adobe Photoshop", and "VS Code" for "Code"
    if !named.is_empty() && rank(&front, named).or_else(|| rank(named, &front)).is_none() {
        bail!("Bring {} to the front and ask me again.", plain_line(named, 60));
    }
    Ok(front)
}

fn show(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = args.choice("action", &["point", "card", "clear"], "point")?;
    if action == "clear" {
        marks::clear(ctx, "");
        return Ok("The screen is clear.".into());
    }
    if !marks::enabled(ctx) {
        bail!("Showing things on the screen is switched off in Settings.");
    }
    let style = args.choice(
        "style",
        &["ring", "hover", "underline", "highlight", "spotlight", "frame", "arrow"],
        "ring",
    )?;
    let (target, title, lines) = (args.str("target"), args.str("title"), args.list("lines"));
    if action == "point" && target.is_empty() {
        bail!("Tell me what to point at.");
    }
    if action == "card" && title.is_empty() && lines.is_empty() {
        bail!("Tell me what to write on the card.");
    }
    no_question(ctx)?; // a card or a dimmed screen could hide it
    marks::clear(ctx, "show/"); // each step of an explanation replaces the last
    let found = if target.is_empty() {
        None
    } else {
        let app = front(ctx, &args.str("app"))?;
        Some(the_one(ctx, &app, &target)?)
    };
    no_question(ctx)?; // one may have opened during the search
    if action == "card" {
        let lines = lines.iter().take(8).map(|l| plain_line(l, 90)).collect();
        let card = Mark::Card { title: plain_line(&title, 48), lines, beside: found.map(|s| s.at) };
        marks::put(ctx, "show/card", card, CARD_S);
        return Ok("The card is on the screen.".into());
    }
    let Some(spot) = found else { bail!("Tell me what to point at.") };
    let (at, mut tag, mut caption) = (spot.at, name(&spot), args.str("caption"));
    let mut said = format!("{tag} ({}) is marked on the screen.", spot.kind);
    if let Some((menu, item)) = spot.via.split_once(" > ") {
        said = format!("{tag} is in the {menu} menu, which is marked on the screen.");
        caption = format!("Open {menu}, then {item}");
        tag = plain_line(menu, 32);
    }
    let mark = match style.as_str() {
        "hover" => Mark::Hover { at, tag },
        "underline" => Mark::Underline { at },
        "highlight" => Mark::Highlight { at },
        // the menu bar lies over the dimmed screen
        "spotlight" if spot.via.is_empty() && spot.kind != "menu bar item" => Mark::Spotlight { at },
        "frame" => Mark::Frame { at, tag },
        "arrow" => Mark::Arrow { at },
        _ => Mark::Ring { at, tag },
    };
    marks::put(ctx, "show/mark", mark, POINT_S);
    if !caption.is_empty() {
        marks::put(ctx, "show/caption", marks::caption(&caption), POINT_S);
    }
    Ok(said)
}

pub(crate) fn register(reg: &mut Registry) {
    let tool = Tool::new(
        "show_on_screen",
        "Points at things on the user's screen, or draws an answer on it; it never clicks. For 'where \
         is the export button', 'show me how' (one call for each step) and answers that are easier to \
         read than to hear. When several things fit, it lists them: ask which one is meant.",
        show,
    )
    .param("action", string("point = mark one thing | card = a small window with title and lines | clear = take all marks away"))
    .param("target", string("The words that are visible on the thing (Export, Format), exactly. For card: what to put it beside; omit for none"))
    .param("style", string("ring (default) | hover | underline | highlight | spotlight | frame | arrow"))
    .param("caption", string("One short line shown with it, e.g. 'First, open the Format menu.'"))
    .param("title", string("Heading of the card"))
    .param("lines", strings("The points on the card, at most 8 short ones"))
    .param("app", string("Only when the user names an app; omit for the one in front"))
    .required(&["action"])
    .platforms(&["macos"])
    .repeat(3);
    reg.add(tool);
}
