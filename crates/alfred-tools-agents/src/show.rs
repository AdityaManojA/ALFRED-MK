//! show_on_screen, and how the step loops name and ring what they are about to use.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use alfred_core::bus::{Event, EventKind, Subscription};
use alfred_core::marks::{self, Area, Bit, Mark, MarkOp, Spot, plain_line, rank};
use alfred_core::services::Ask;
use alfred_core::tool::{array, boolean, string, strings};
use alfred_core::{AlfredError, Args, Registry, Res, Tool, ToolCtx, Value, bail, confirm, json, user};

use crate::cards::{self, Drawn};
use crate::meaning::{self, Figure, Found, KIND, Pick, Stand, Want};

const POINT_S: f32 = 8.0;
const ACTIONS: [&str; 12] = [
    "point",
    "card",
    "clear",
    "diagram",
    "step",
    "sources",
    "bar_chart",
    "line_chart",
    "timeline",
    "checklist",
    "molecule",
    "model",
];
const MAX_CHOICES: usize = 6;
/// That many places the model may choose from.
const MAX_ASKED: usize = 12;
/// How often a thing that is marked is looked up again, and how far it may have moved.
const LOOK_S: f64 = 0.3;
const MOVED: f32 = 3.0;

pub(crate) fn no_question(ctx: &ToolCtx) -> Res<()> {
    match ctx.gate.pending_title() {
        Some(title) => Err(AlfredError::needs_user(confirm::busy(&title))),
        None => Ok(()),
    }
}
/// A window can hang over the edge of the desktop: a mark there would not be seen.
fn on_a_display(ctx: &ToolCtx, at: Area) -> bool {
    ctx.platform.on_a_display(at.x + at.w / 2.0, at.y + at.h / 2.0)
}
/// A ring for a control of `app`, but only when that app is in front: otherwise it would lie on
/// another one.
pub(crate) fn ring_on(ctx: &ToolCtx, app: &str, spot: &Spot, hover: bool) -> Option<Mark> {
    let in_front = ctx.platform.frontmost().0.eq_ignore_ascii_case(app);
    if spot.at.is_empty() || !in_front || !on_a_display(ctx, spot.at) {
        return None;
    }
    let (at, tag) = (spot.at, name(spot));
    Some(if hover { Mark::Hover { at, tag } } else { Mark::Ring { at, tag } })
}
/// Rings `target` the way a browser_task step does; for `alfred --point`.
pub fn ring_in_page(ctx: &ToolCtx, app: &str, target: &str) -> Res<Spot> {
    let page = ctx.platform.page().ok_or_else(AlfredError::unsupported)?;
    let spot = page.locate(&page.pick_browser(app)?, target)?;
    if let Some(mark) = ring_on(ctx, app, &spot, false) {
        marks::put(ctx, "show/mark", mark, POINT_S);
    }
    Ok(spot)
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

/// What was read of the front app, and everything in it that carries the words. The first group is the page
/// when `page` is a browser; the last one always comes from Accessibility.
struct Scene {
    page: Option<String>,
    /// The words that were found, as the screen writes them.
    target: String,
    found: Vec<Found>,
    /// Why the page could not be read.
    trouble: Option<AlfredError>,
}
fn no_ax() -> AlfredError {
    AlfredError::user("I can point at things on the Mac only so far.")
}
/// `loose`: also other forms of the words, "Avg." for "average".
fn read(ctx: &ToolCtx, app: &str, target: &str, said: &str, loose: bool) -> Res<Scene> {
    let ax = ctx.platform.ax().ok_or_else(no_ax)?;
    if !ax.trusted() {
        return Err(AlfredError::needs_user(ax.permission_hint())); // nothing can be placed without it
    }
    let find = |groups: &[Vec<Bit>]| {
        let bare = meaning::bare_target(target);
        let other = if loose { meaning::spelled(groups, &bare) } else { None };
        let all = [Some(target.to_owned()), Some(bare), other].into_iter().flatten();
        let mut found = all.map(|t| (meaning::find(groups, &t, said), t));
        found.find(|(f, _)| !f.is_empty()).unwrap_or_default()
    };
    let window = |page| -> Res<Vec<Bit>> {
        let mut bits = ax.bits(app, page)?;
        bits.iter_mut().for_each(|b| b.seen &= on_a_display(ctx, b.at));
        Ok(bits)
    };
    let number = |all: &[Found]| all.iter().any(|f| f.figure.is_some());
    let enough =
        |all: &[Found]| !all.is_empty() && (number(all) || meaning::want(target, said) != Want::Value);
    // the page knows more about its texts than Accessibility does
    let page = ctx.platform.page().and_then(|p| Some((p.pick_browser(app).ok()?, p)));
    let (mut trouble, mut first) = (None, None);
    if let Some((browser, page)) = page {
        match page.bits(&browser) {
            Ok(bits) => {
                let (found, target) = find(&[bits, window(false)?]);
                let scene = Scene { page: Some(browser), target, found, trouble: None };
                if enough(&scene.found) {
                    return Ok(scene);
                }
                first = Some(scene);
            }
            Err(e) => trouble = Some(e),
        }
    }
    // also parts of other sites in the page, which it cannot read itself
    let (found, target) = find(&[window(true)?]);
    match first.filter(|s| !s.found.is_empty() && !number(&found)) {
        // what came from Accessibility has other numbers after this second look
        Some(scene) if scene.found.iter().all(|f| f.group == 0) => Ok(scene),
        _ => Ok(Scene { page: None, target, found, trouble }),
    }
}
/// Everything that fits, for `alfred --point`.
pub fn candidates(ctx: &ToolCtx, app: &str, target: &str, said: &str) -> Vec<Value> {
    let scene = read(ctx, app, target, said, false).ok().filter(|s| !s.found.is_empty());
    let Some(scene) = scene.or_else(|| read(ctx, app, target, said, true).ok()) else { return vec![] };
    let one = |f: &Found| {
        let from = if scene.page.is_some() && f.group == 0 { "page" } else { "accessibility" };
        let value = f.figure.as_ref().map(|v| &v.text);
        json!({"label": f.label, "role": f.kind, "part": f.part, "value": value, "near": f.near, "seen": f.seen, "from": from})
    };
    scene.found.iter().map(one).collect()
}
/// The place of `f` on the screen: of its number when it has one. `at` is empty when that is not certain.
fn place(ctx: &ToolCtx, scene: &Scene, f: &Found, scroll: bool) -> Res<Spot> {
    let (of, words) = match &f.figure {
        Some(v) => (v.of.as_slice(), if v.inside { v.text.as_str() } else { "" }),
        // of a text only the words; a control or a heading as a whole
        None => {
            let all = f.control || f.kind == "heading" || f.fit == 0;
            (std::slice::from_ref(&f.bit), if all { "" } else { scene.target.as_str() })
        }
    };
    let spot = match (&scene.page, ctx.platform.page()) {
        (Some(browser), Some(page)) if f.group == 0 => page.place(browser, of, words, scroll)?,
        _ => ctx.platform.ax().ok_or_else(no_ax)?.place(of)?,
    };
    Ok(Spot { name: f.label.clone(), kind: f.kind.clone(), ..spot })
}

/// Looks for a marked thing once more.
type Look = Box<dyn Fn(&ToolCtx) -> Option<Area> + Send>;
/// Marks that point at a place, until they are replaced or taken away.
struct Watch {
    ctx: ToolCtx,
    was: Area,
    look: Look,
    end: f64,
    over: Arc<AtomicBool>,
    _sub: Subscription,
}
/// Takes the marks of `show/` away once `look` finds the thing somewhere else: the user scrolled, moved the
/// window or went to another tab. Called after the marks were sent.
fn watch(ctx: &ToolCtx, was: Area, look: Look) {
    let over = Arc::new(AtomicBool::new(false));
    let seen = over.clone();
    let changed = move |e: &Event| {
        if let Event::Marks { op: MarkOp::Put { id: group, .. } | MarkOp::Clear { group } } = e
            && (group.is_empty() || group.starts_with("show/"))
        {
            seen.store(true, Relaxed);
        }
    };
    let _sub = ctx.core.bus.subscribe(&[EventKind::Marks], Arc::new(changed));
    let end = ctx.core.clock.mono() + f64::from(POINT_S);
    look_again(Watch { ctx: ctx.clone(), was, look, end, over, _sub });
}
fn look_again(w: Watch) {
    let core = w.ctx.core.clone();
    let job = move || {
        let is = (w.look)(&w.ctx).unwrap_or_default();
        if w.over.load(Relaxed) || w.ctx.core.clock.mono() > w.end {
            return;
        }
        let far = |a: f32, b: f32| (a - b).abs() > MOVED;
        if far(is.x, w.was.x) || far(is.y, w.was.y) || far(is.w, w.was.w) || far(is.h, w.was.h) {
            return marks::clear(&w.ctx, "show/");
        }
        look_again(w);
    };
    let workers = core.workers.clone();
    core.timers.after(LOOK_S, Box::new(move || workers.spawn("show-watch", Box::new(job))));
}

/// The one thing meant.
struct Pointed {
    spot: Spot,
    /// What the user is told about it.
    said: String,
    look: Option<Look>,
}
/// In doubt nothing is ringed, each gets a number, and the error lists them.
fn the_one(ctx: &ToolCtx, app: &str, target: &str, said: &str) -> Res<Pointed> {
    let mut scene = read(ctx, app, target, said, false)?;
    if scene.found.is_empty() {
        if let Some(item) = in_a_menu(ctx, app, target)? {
            return Ok(item);
        }
        scene = read(ctx, app, target, said, true)?;
    }
    if scene.found.is_empty() {
        let none = || user!("I could not find {} in {app}.", plain_line(target, 60));
        return Err(scene.trouble.unwrap_or_else(none));
    }
    let want = meaning::want(target, said);
    let mut best = match meaning::pick(std::mem::take(&mut scene.found), want, target, said) {
        Pick::One(f) => f,
        Pick::Many(mut list) => {
            list.truncate(MAX_ASKED);
            let ask = Ask::fast(meaning::question(&list, target, said)).timeout(10.0);
            let reply = ctx.services.llm.get().and_then(|llm| llm.json(&ask));
            match meaning::chosen(reply.as_ref(), list.len()) {
                Some(i) => list.swap_remove(i),
                None => return Err(which(ctx, scene, app, target, list)),
            }
        }
    };
    let label = plain_line(&best.label, 60);
    let itself = best.control || best.kind == "heading"; // not a count that stands on it
    if want == Want::Section || want != Want::Value && itself {
        best.figure = None;
    }
    if want == Want::Value && best.figure.is_none() && !best.control {
        bail!("I found the words {label} in {app}, but no number that belongs to them, so I marked nothing.");
    }
    let spot = place(ctx, &scene, &best, true)?;
    if spot.at.is_empty() && scene.page.is_some() && best.group == 0 {
        bail!(
            "{label} is on the page, but I cannot tell for certain where on the screen, so I marked nothing."
        );
    }
    if spot.at.is_empty() {
        bail!("{label} is in {app}, but scrolled out of view or covered, so I marked nothing.");
    }
    if !on_a_display(ctx, spot.at) {
        bail!("{label} is in {app}, but off the screen: its window hangs over the edge.");
    }
    if !ctx.platform.frontmost().0.eq_ignore_ascii_case(app) {
        bail!("{app} is no longer in front, so I marked nothing.");
    }
    let mut said = told(&spot, best.figure.as_ref());
    if want == Want::Fact && best.figure.is_none() && !itself && best.fit == 0 {
        said += " Those are only the words: I see nothing beside them that answers it.";
    }
    let look: Look = Box::new(move |ctx| place(ctx, &scene, &best, false).ok().map(|s| s.at));
    Ok(Pointed { spot, said, look: Some(look) })
}
/// What no window shows may be in a menu that is closed.
fn in_a_menu(ctx: &ToolCtx, app: &str, target: &str) -> Res<Option<Pointed>> {
    let ax = ctx.platform.ax().ok_or_else(no_ax)?;
    let mut items = ax.menu_items(app, target)?;
    if items.is_empty() {
        items = ax.menu_items(app, &meaning::bare_target(target))?;
    }
    match items.len() {
        0 => Ok(None),
        1 => {
            let spot = items.remove(0);
            let said = told(&spot, None);
            Ok(Some(Pointed { spot, said, look: None }))
        }
        n => {
            let list = items.iter().take(MAX_CHOICES).enumerate().map(|(i, s)| {
                number(ctx, i, s);
                format!("{}. {} ({})", i + 1, name(s), plain_line(&s.via, 60))
            });
            Err(ask_which(n, app, target, list.collect()))
        }
    }
}
fn number(ctx: &ToolCtx, i: usize, spot: &Spot) {
    marks::put(ctx, &format!("show/{}", i + 1), Mark::Number { at: spot.at, n: i as u8 + 1 }, POINT_S);
}
/// Numbers what is in view, without scrolling the others away.
fn which(ctx: &ToolCtx, scene: Scene, app: &str, target: &str, all: Vec<Found>) -> AlfredError {
    let (mut list, mut first) = (vec![], None);
    for (i, f) in all.iter().take(MAX_CHOICES).enumerate() {
        let spot = if f.seen { place(ctx, &scene, f, false).ok() } else { None };
        let spot = spot.filter(|s| !s.at.is_empty() && on_a_display(ctx, s.at));
        if let Some(spot) = &spot {
            number(ctx, i, spot);
            first = first.or(Some((spot.at, i)));
        }
        let hidden = if spot.is_none() && f.seen { ", without a number on the screen" } else { "" };
        list.push(format!("{}. {}{hidden}", i + 1, f.line()));
    }
    let n = all.len();
    if let Some((at, i)) = first {
        watch(ctx, at, Box::new(move |ctx| place(ctx, &scene, &all[i], false).ok().map(|s| s.at)));
    }
    ask_which(n, app, target, list)
}
fn ask_which(n: usize, app: &str, target: &str, list: Vec<String>) -> AlfredError {
    user!(
        "{n} things in {app} fit {}, so I marked none of them, only numbered those in view: {}. Ask which one is meant.",
        plain_line(target, 60),
        list.join("; ")
    )
}

/// What was marked, with its number, for the reply.
fn told(spot: &Spot, figure: Option<&Figure>) -> String {
    let label = plain_line(&spot.name, 60);
    let Some(v) = figure else {
        let kind = plain_line(&spot.kind, KIND);
        return format!("{} ({kind}) is marked on the screen.", name(spot));
    };
    let text = plain_line(&v.text, 80);
    let what = if meaning::number(&v.text) { "That number" } else { "That" };
    let said = match &v.stand {
        Stand::Beside if text == label => format!("{text} is marked on the screen."),
        Stand::Beside if v.inside && label.contains(&text) => {
            format!("{label}. The {text} in it is marked on the screen.")
        }
        Stand::Beside => format!("{label}: {text}. {what} is marked on the screen."),
        Stand::Row { name, total } if name.is_empty() || !total && *name == spot.name => {
            format!(
                "{label}: {text}. That number is marked, in the {} row.",
                if *total { "total" } else { &label }
            )
        }
        Stand::Row { name, .. } => {
            format!("{label}: {text}. That number is marked, in the row {}.", plain_line(name, 40))
        }
        Stand::Column => {
            format!("{label} has no single number here, so all of these are marked. From the top: {text}.")
        }
        Stand::Line => format!("The row {label} is marked. From the left: {text}."),
    };
    let all = v.of.len();
    if all > 1 && spot.parts < all {
        return format!(
            "{said} Only {} of its {all} parts are in view, so only those are marked.",
            spot.parts
        );
    }
    said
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

fn show(args: &Args, ctx: &ToolCtx, drawn: &Drawn) -> Res<String> {
    let action = args.choice("action", &ACTIONS, "point").or_else(|e| {
        let meant = match args.str("action").to_lowercase().replace([' ', '-'], "_").as_str() {
            "mark" | "show" | "highlight" => "point",
            "hide" | "remove" | "dismiss" | "clear_all" => "clear",
            "show_card" => "card",
            _ => return Err(e),
        };
        Ok(meant.to_owned())
    })?;
    if action == "clear" {
        marks::clear(ctx, "");
        return Ok("The screen is clear.".into());
    }
    if !marks::enabled(ctx) {
        bail!("Showing things on the screen is switched off in Settings.");
    }
    if action == "step" {
        no_question(ctx)?;
        return cards::step(args, ctx, drawn);
    }
    // a look he made up must not cost the mark
    let looks = ["ring", "hover", "underline", "highlight", "spotlight", "frame", "arrow"];
    let style = args.choice("style", &looks, "ring").unwrap_or_else(|_| "ring".into());
    let (target, mut title, lines) = (args.str("target"), args.str("title"), args.list("lines"));
    if title.is_empty() && matches!(action.as_str(), "molecule" | "model") {
        title = args.str("shape");
    }
    if action == "point" && target.is_empty() {
        bail!("Tell me what to point at.");
    }
    if action == "card" && title.is_empty() && lines.is_empty() {
        bail!("Tell me what to write on the card.");
    }
    let card = if action == "point" { None } else { Some(cards::body(&action, args)?) };
    no_question(ctx)?; // a card or a dimmed screen could hide it
    marks::clear(ctx, "show/"); // each step of an explanation replaces the last
    let found = if target.is_empty() {
        None
    } else {
        let app = front(ctx, &args.str("app"))?;
        Some(the_one(ctx, &app, &target, &args.str("request"))?)
    };
    no_question(ctx)?; // one may have opened during the search
    if let Some(body) = card {
        return Ok(cards::put(ctx, drawn, &title, body, found.map(|f| f.spot.at)));
    }
    let Some(Pointed { spot, mut said, look }) = found else { bail!("Tell me what to point at.") };
    let (at, mut tag, mut caption) = (spot.at, name(&spot), args.str("caption"));
    if let Some((menu, item)) = spot.via.split_once(" > ") {
        let menu = plain_line(menu, 32);
        said = format!("{tag} is in the {menu} menu, which is marked on the screen.");
        caption = format!("Open {menu}, then {item}");
        tag = menu;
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
    if let Some(look) = look {
        watch(ctx, at, look);
    }
    Ok(said)
}

pub(crate) fn register(reg: &mut Registry) {
    let drawn = Drawn::default();
    let node = json!({"type": "OBJECT", "properties": {
        "id": string("Short name for edges and step"), "text": string("A few words"),
        "decision": boolean("true for a question; label the arrows that leave it"),
    }, "required": ["id", "text"]});
    let edge = json!({"type": "OBJECT", "properties": {
        "from": string("Node id"), "to": string("Node id"), "label": string("yes, no, on error; often none"),
    }, "required": ["from", "to"]});
    let tool = Tool::new(
        "show_on_screen",
        "Points at things on the screen, or draws an answer there; it never clicks. For 'where is \
         the export button', 'show me how' (one call per step), 'show me the conversion rate' (say the \
         number it answers) and what is easier to see: a card, diagram, chart, timeline, checklist, \
         sources, molecule, 3D model. Only asked a figure: read it with browser_task or screen_process. \
         When several fit, ask which.",
        move |args: &Args, ctx: &ToolCtx| show(args, ctx, &drawn),
    )
    .param("action", string("point = mark one thing | card = a small window with title and lines | \
        diagram = nodes and edges, for how something works or flows | step = highlight one box of the diagram: \
        call it, say that box's sentence, call it for the next | sources = web pages an answer came from | \
        bar_chart = compare amounts | line_chart = change over time | timeline = dated events | checklist = \
        things to do | molecule, model = something in 3D that turns, from shape or points and links | clear = take everything away. Cards stay side by side; the same title replaces its card"))
    .param("target", string("The words that are visible on the thing (Export, Format), exactly. For a number, the words it stands under or beside (Conversion rate): the number itself is marked and told. For card: what to put it beside; omit for none"))
    .param("request", string("What the user asked, in their own words; it tells a number from its label and a button from a heading. After a question which one is meant: the first request and the answer"))
    .param("style", string("Leave out unless the user asks for a look: ring | hover | underline | highlight | spotlight | frame | arrow"))
    .param("caption", string("One short line shown with it, e.g. 'First, open the Format menu.'"))
    .param("title", string("Heading of the card"))
    .param("lines", strings("What is on the card, best at most 8 short ones. card: points. sources: \
        'Title | https://address'. charts: 'Label | 42'. timeline: 'When | What'. checklist: '[x] done' or '[ ] open'"))
    .param("app", string("Only when the user names an app; omit for the one in front"))
    .param("nodes", array(node, "diagram: at most 16 boxes, in reading order"))
    .param("edges", array(edge, "diagram: the arrows"))
    .param("node", string("step: the id of the box; with commas for a few that belong together. At most 10 steps for one diagram"))
    .param("shape", string("molecule: its name or formula (caffeine, CO2); common ones are built in. model: cube | \
        pyramid | sphere | cylinder | cone | torus | tetrahedron | octahedron | dodecahedron | icosahedron. \
        For any other: its name, with points and links"))
    .param("points", strings("model: 'x, y, z' for each corner, y up, at most 200. molecule: the element of each \
        atom, 'C', hydrogens too, at most 60"))
    .param("links", strings("What is joined, by place in points, from 0: '0-1'; a double bond '0-1=2', a triple \
        one '0-1=3'"))
    .required(&["action"])
    .platforms(&["macos"])
    .repeat(3);
    reg.add(tool);
}
