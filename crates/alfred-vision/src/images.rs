//! show_image and show_image_popup.
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use alfred_core::bus::Level;
use alfred_core::net::Req;
use alfred_core::store::atomic_write;
use alfred_core::text::{head, squeeze};
use alfred_core::tool::{Scheduling, plain, string};
use alfred_core::{Args, Event, Registry, Res, Tool, ToolCtx, ToolResult, bail, user};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use url::Url;

const SEARCH_URL: &str = "https://api.openverse.org/v1/images";
const SEARCH_LIMIT: usize = 8;
const SEARCH_TIMEOUT_S: f64 = 6.0;
const FETCH_TIMEOUT_S: f64 = 8.0;
const FETCH_MAX_BYTES: usize = 15 * 1024 * 1024;
const CACHE_FILES: usize = 60;
/// All candidates together: stays under the 30 s tool timeout.
const LOAD_BUDGET_S: f64 = 20.0;
const EXTS: [&str; 6] = [".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif"];

#[derive(Clone)]
struct Found {
    url: String,
    caption: String,
}
/// The pictures of the last search and the one on show.
#[derive(Clone, Default)]
struct Deck {
    found: Vec<Found>,
    at: usize,
    /// Calls so far. In a copy: the number of the call that holds it.
    turn: u64,
    /// The call whose picture or 'close' took effect last: a slow download must not undo a later
    /// one, and a later call that failed changes nothing.
    done: u64,
}
type Shared = Arc<Mutex<Deck>>;

pub fn register(reg: &mut Registry) {
    let deck = Shared::default();
    let popup_deck = deck.clone();
    reg.add(
        Tool::new(
            "show_image",
            "Shows a reference picture on screen, cycles through the other matches, or closes the \
             picture. Use action='search' with a query for 'show me a picture of X', 'next' for \
             another one, 'prev' for the one before, 'close' to close it. A local file path is \
             opened as it is.",
            move |args, ctx| show(&deck, args, ctx),
        )
        .param("action", string("search | next | prev | close"))
        .param("query", string("What to look for, e.g. 'Tesla Cybertruck', or a local path"))
        .param("path", string("Explicit local image file path")),
    );
    reg.add(
        Tool::new(
            "show_image_popup",
            "Shows a local image file on screen. Use when the user names an image file to display.",
            move |args, ctx| {
                let turn = begin(&popup_deck).turn;
                local(&popup_deck, turn, ctx, &args.str("image_path"))
            },
        )
        .param("image_path", string("Path to the image file to display"))
        .required(&["image_path"])
        .scheduling(Scheduling::WhenIdle),
    );
}

/// File extension for image bytes; None when they are not an image we show.
fn kind(data: &[u8]) -> Option<&'static str> {
    Some(match data {
        [0xff, 0xd8, 0xff, ..] => "jpg",
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => "png",
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => "gif",
        [b'B', b'M', ..] => "bmp",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
        _ => return None,
    })
}

/// The cached file for an image URL; None when it cannot be had or is not an image.
fn fetch(ctx: &ToolCtx, url: &str) -> Option<PathBuf> {
    let folder = ctx.core.paths.cache_dir().join("images");
    let hash = Sha256::digest(url.as_bytes());
    let stem: String = hash.iter().take(8).map(|b| format!("{b:02x}")).collect();
    let cached = ["jpg", "png", "gif", "bmp", "webp"].map(|ext| folder.join(format!("{stem}.{ext}")));
    if let Some(old) = cached.into_iter().find(|p| p.is_file()) {
        return Some(old);
    }
    if !matches!(Url::parse(url).ok()?.scheme(), "http" | "https") {
        return None;
    }
    let req = Req::get(url).timeout(FETCH_TIMEOUT_S).max_bytes(FETCH_MAX_BYTES);
    let data = ctx.core.net.bytes(&req).ok()?;
    let target = folder.join(format!("{stem}.{}", kind(&data)?));
    // A full or read-only disk is the same as an image that did not load.
    keep(&folder, &target, &data).inspect_err(|e| log::warn!("image cache: {}", e.say)).ok()?;
    Some(target)
}

/// Writes one picture whole and drops the oldest beyond CACHE_FILES.
fn keep(folder: &Path, target: &Path, data: &[u8]) -> Res<()> {
    fs::create_dir_all(folder)?;
    let mut kept: Vec<_> = fs::read_dir(folder)?
        .flatten()
        .filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f.path())))
        .collect();
    kept.sort();
    let extra = (kept.len() + 1).saturating_sub(CACHE_FILES);
    for (_, stale) in kept.into_iter().take(extra) {
        let _ = fs::remove_file(stale);
    }
    atomic_write(target, data) // its temporary names are never a cache hit
}

fn silent(text: impl Into<String>) -> ToolResult {
    ToolResult { text: text.into(), silent: true, ..Default::default() }
}

/// Counts this call and returns the deck as it is now.
fn begin(deck: &Shared) -> Deck {
    let mut deck = deck.lock();
    deck.turn += 1;
    deck.clone()
}

/// Stores the deck and shows picture `at`, unless a later call has taken over.
fn present(deck: &Shared, new: Deck, ctx: &ToolCtx, path: &Path, caption: &str) -> ToolResult {
    let (index, total) = (new.at, new.found.len().max(1));
    {
        let mut now = deck.lock();
        if now.done > new.turn {
            return silent("A later request replaced that picture.");
        }
        *now = Deck { turn: now.turn, done: new.turn, ..new };
    }
    ctx.core.bus.publish(Event::ShowImage {
        path: path.to_string_lossy().into_owned(),
        caption: caption.into(),
        index,
        total,
    });
    let place = if total > 1 { format!("Image {} of {total}", index + 1) } else { "Image".into() };
    ctx.toast(&format!("{place}: {caption}"), Level::Info);
    silent(format!("Showing {}.", place.to_lowercase()))
}

/// Shows the first candidate that loads, walking from `start`; None when none does.
fn step(deck: &Shared, mut new: Deck, ctx: &ToolCtx, start: usize, forward: bool) -> Option<ToolResult> {
    let total = new.found.len();
    let give_up = ctx.core.clock.mono() + LOAD_BUDGET_S;
    for hop in 0..total {
        if ctx.cancel.is_set() || ctx.core.clock.mono() > give_up {
            break;
        }
        let index = (start + if forward { hop } else { total - hop }) % total;
        let Found { url, caption } = new.found[index].clone();
        if let Some(path) = fetch(ctx, &url) {
            new.at = index;
            return Some(present(deck, new, ctx, &path, &caption));
        }
    }
    None
}

fn local(deck: &Shared, turn: u64, ctx: &ToolCtx, raw: &str) -> Res<ToolResult> {
    let path = ctx.core.guard.check_read(raw)?;
    if !path.is_file() {
        bail!("I could not find that image file.");
    }
    let closed = |_| user!("I could not open that image file.");
    if path.metadata().map_err(closed)?.len() > FETCH_MAX_BYTES as u64 {
        bail!("That image is too large to show.");
    }
    let mut start = vec![];
    fs::File::open(&path).and_then(|f| f.take(16).read_to_end(&mut start)).map_err(closed)?;
    if kind(&start).is_none() {
        bail!("That file is not an image I can show.");
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    Ok(present(deck, Deck { turn, ..Default::default() }, ctx, &path, &name))
}

fn host(url: &str) -> String {
    Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_else(|| "web".into())
}

fn search(deck: &Shared, turn: u64, ctx: &ToolCtx, query: &str) -> Res<ToolResult> {
    let req =
        Req::get(SEARCH_URL).query("q", query).query("page_size", SEARCH_LIMIT).timeout(SEARCH_TIMEOUT_S);
    let data = ctx.core.net.json(&req)?;
    let rows = data["results"].as_array().map(Vec::as_slice).unwrap_or_default();
    let found: Vec<Found> = rows
        .iter()
        .take(SEARCH_LIMIT)
        .filter_map(|row| {
            let url = row["url"].as_str().filter(|u| !u.is_empty())?;
            let creator = squeeze(&plain(&row["creator"]));
            let credit =
                if creator.is_empty() { String::new() } else { format!(" by {}", head(&creator, 60)) };
            Some(Found { url: url.into(), caption: host(url) + &credit })
        })
        .collect();
    if found.is_empty() {
        bail!("I could not find an image of {query}.");
    }
    open_deck(deck, turn, ctx, found, query)
}

fn open_deck(deck: &Shared, turn: u64, ctx: &ToolCtx, found: Vec<Found>, query: &str) -> Res<ToolResult> {
    if let Some(shown) = step(deck, Deck { found, turn, ..Default::default() }, ctx, 0, true) {
        return Ok(shown);
    }
    let mut now = deck.lock();
    if now.done < turn {
        now.found.clear();
    }
    bail!("I could not load an image of {query}.")
}

fn show(shared: &Shared, args: &Args, ctx: &ToolCtx) -> Res<ToolResult> {
    let action = args.str("action").to_lowercase();
    let (path, query) = (args.str("path"), args.str("query"));
    let deck = begin(shared);
    let turn = deck.turn;
    if action == "close" {
        {
            let mut now = shared.lock();
            now.found.clear();
            now.done = now.done.max(turn);
        }
        ctx.core.bus.publish(Event::CloseImage);
        return Ok(silent("Image closed."));
    }
    let (next, prev) =
        (matches!(action.as_str(), "next" | "cycle"), matches!(action.as_str(), "prev" | "previous"));
    // The model often repeats the query with 'next': an open search always cycles.
    if (next || prev) && (!deck.found.is_empty() || (path.is_empty() && query.is_empty())) {
        let total = deck.found.len();
        match total {
            0 => bail!("There is no image search open."),
            1 => bail!("That is the only image I found."),
            _ => {}
        }
        let start = (deck.at + if next { 1 } else { total - 1 }) % total;
        return step(shared, deck, ctx, start, next).ok_or_else(|| user!("I could not load another image."));
    }
    let low = query.to_lowercase();
    if path.is_empty() && (low.starts_with("http://") || low.starts_with("https://")) {
        let caption = host(&query);
        return open_deck(shared, turn, ctx, vec![Found { url: query, caption }], "that");
    }
    let drive = matches!(query.as_bytes(), [d, b':', b'\\' | b'/', ..] if d.is_ascii_alphabetic());
    if !path.is_empty() || query.starts_with(['~', '/']) || drive || EXTS.iter().any(|e| low.ends_with(e)) {
        return local(shared, turn, ctx, if path.is_empty() { &query } else { &path });
    }
    if query.is_empty() {
        bail!("Tell me what picture to look for.");
    }
    search(shared, turn, ctx, &query)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::testkit::TestBed;
    use alfred_core::{EventKind, Value, json};

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n00000000000000000000";
    const JPEG: &[u8] = b"\xff\xd8\xff\xe000000000000000000000";
    const SEARCH: &str = "api.openverse.org/v1/images";

    fn results(names: &[&str]) -> Value {
        let rows: Vec<Value> = names
            .iter()
            .map(|n| json!({"url": format!("https://pics.example/{n}"), "creator": "Ann"}))
            .collect();
        json!({"results": rows})
    }
    /// A bed whose search finds `names`, all of them JPEGs.
    fn bed(names: &[&str]) -> TestBed {
        let bed = TestBed::with(register);
        bed.net.on_json(SEARCH, results(names));
        bed.net.on_bytes("pics.example/", 200, JPEG);
        bed
    }
    fn shown(bed: &TestBed) -> (PathBuf, String, usize, usize) {
        match bed.seen(EventKind::ShowImage).pop() {
            Some(Event::ShowImage { path, caption, index, total }) => (path.into(), caption, index, total),
            other => panic!("nothing shown: {other:?}"),
        }
    }
    fn index(bed: &TestBed) -> usize {
        shown(bed).2
    }
    fn toast(bed: &TestBed) -> String {
        match bed.seen(EventKind::Toast).pop() {
            Some(Event::Toast { text, .. }) => text,
            other => panic!("no toast: {other:?}"),
        }
    }
    fn cache(bed: &TestBed) -> PathBuf {
        bed.core.paths.cache_dir().join("images")
    }

    #[test]
    fn search_shows_the_first_image_silently() {
        let bed = bed(&["a.jpg", "b.jpg", "c.jpg"]);
        let r = bed.run("show_image", json!({"query": "red panda"}));
        assert!(r.silent);
        let (path, caption, index, total) = shown(&bed);
        assert_eq!((index, total, caption.as_str()), (0, 3, "pics.example by Ann"));
        assert_eq!((path.parent().unwrap(), fs::read(&path).unwrap()), (cache(&bed).as_path(), JPEG.into()));
        assert_eq!(toast(&bed), "Image 1 of 3: pics.example by Ann");
        let sent = bed.net.sent.lock();
        assert_eq!(sent[0].query, [("q".into(), "red panda".into()), ("page_size".into(), "8".into())]);
        assert_eq!((sent[0].timeout_s, sent[1].timeout_s, sent[1].max_bytes), (6.0, 8.0, 15 << 20));
    }

    #[test]
    fn next_and_prev_wrap_and_close_ends_the_search() {
        let bed = bed(&["a.jpg", "b.png", "c.jpg"]);
        bed.net.on_bytes("pics.example/b.png", 200, PNG);
        bed.call("show_image", json!({"action": "search", "query": "owl"}));
        for (action, want) in [("next", 1), ("next", 2), ("cycle", 0), ("previous", 2), ("prev", 1)] {
            bed.call("show_image", json!({"action": action}));
            assert_eq!(index(&bed), want, "{action}");
        }
        assert_eq!(shown(&bed).0.extension().unwrap(), "png");
        assert_eq!(bed.net.sent.lock().len(), 4); // every image fetched once, then cached
        let r = bed.run("show_image", json!({"action": "close"}));
        assert!(r.silent && r.text == "Image closed." && bed.seen(EventKind::CloseImage).len() == 1);
        assert_eq!(bed.call("show_image", json!({"action": "next"})), "There is no image search open.");
    }

    #[test]
    fn candidates_that_do_not_load_are_skipped() {
        let bed = bed(&["big.jpg", "page.jpg", "gone.jpg", "ok.png"]);
        bed.net.on_error("pics.example/big.jpg", "The file from pics.example is too large.");
        bed.net.on_text("pics.example/page.jpg", "<html>not an image</html>");
        bed.net.on_bytes("pics.example/gone.jpg", 404, JPEG);
        bed.net.on_bytes("pics.example/ok.png", 200, PNG);
        bed.call("show_image", json!({"query": "owl"}));
        assert_eq!((index(&bed), fs::read_dir(cache(&bed)).unwrap().count()), (3, 1));
    }

    #[test]
    fn failures_are_one_sentence() {
        let bed = bed(&["page.jpg"]);
        bed.net.on_text("pics.example/", "<html></html>");
        let r = bed.run("show_image", json!({"query": "owl"}));
        assert_eq!((r.text.as_str(), r.silent), ("I could not load an image of owl.", false));
        assert_eq!(bed.call("show_image", json!({"action": "next"})), "There is no image search open.");
        bed.net.on_json(SEARCH, json!({"results": []}));
        assert_eq!(bed.call("show_image", json!({"query": "zzz"})), "I could not find an image of zzz.");
        bed.net.on_error(SEARCH, "I could not reach api.openverse.org.");
        assert_eq!(bed.call("show_image", json!({"query": "owl"})), "I could not reach api.openverse.org.");
        assert_eq!(bed.call("show_image", json!({})), "Tell me what picture to look for.");
        assert!(bed.seen(EventKind::ShowImage).is_empty());
    }

    #[test]
    fn a_single_result_has_no_next() {
        let bed = bed(&["a.jpg"]);
        bed.call("show_image", json!({"query": "owl"}));
        assert_eq!(bed.call("show_image", json!({"action": "next"})), "That is the only image I found.");
    }

    #[test]
    fn next_with_the_query_repeated_still_cycles() {
        let bed = bed(&["a.jpg", "b.jpg"]);
        bed.call("show_image", json!({"action": "next", "query": "owl"})); // nothing open: a search
        assert_eq!(index(&bed), 0);
        bed.call("show_image", json!({"action": "next", "query": "owl"}));
        assert_eq!(index(&bed), 1);
        assert_eq!(bed.net.sent.lock().iter().filter(|r| r.url.contains(SEARCH)).count(), 1);
    }

    #[test]
    fn the_cache_is_bounded() {
        let bed = bed(&["a.jpg"]);
        fs::create_dir_all(cache(&bed)).unwrap();
        for i in 0..CACHE_FILES + 5 {
            fs::write(cache(&bed).join(format!("{i}.jpg")), JPEG).unwrap();
        }
        bed.call("show_image", json!({"query": "owl"}));
        assert_eq!(fs::read_dir(cache(&bed)).unwrap().count(), CACHE_FILES);
        assert!(shown(&bed).0.is_file());
    }

    #[test]
    fn a_cache_that_cannot_be_written_is_one_sentence() {
        let bed = bed(&["a.jpg"]);
        fs::create_dir_all(bed.core.paths.cache_dir()).unwrap();
        fs::write(cache(&bed), "a file, not a folder").unwrap();
        assert_eq!(bed.call("show_image", json!({"query": "owl"})), "I could not load an image of owl.");
    }

    #[test]
    fn local_files_stay_local() {
        let bed = TestBed::with(register);
        let desktop = bed.core.paths.user_home().join("Desktop");
        fs::write(desktop.join("cat.png"), PNG).unwrap();
        let calls = [
            ("show_image", json!({"path": "desktop/cat.png"})),
            ("show_image", json!({"query": "~/Desktop/cat.png"})),
            ("show_image_popup", json!({"image_path": "desktop/cat.png"})),
        ];
        for (tool, args) in calls {
            assert!(bed.run(tool, args).silent);
            assert_eq!(shown(&bed), (desktop.join("cat.png"), "cat.png".into(), 0, 1));
            assert_eq!(toast(&bed), "Image: cat.png");
        }
        assert_eq!(bed.seen(EventKind::ShowImage).len(), 3);
        assert_eq!(bed.call("show_image_popup", json!({})), "Missing: image_path.");
    }

    #[test]
    fn local_failures() {
        let bed = TestBed::with(register);
        let desktop = bed.core.paths.user_home().join("Desktop");
        fs::write(desktop.join("notes.png"), "just text").unwrap();
        fs::write(desktop.join("api_keys.json"), PNG).unwrap();
        fs::write(desktop.join("huge.png"), PNG).unwrap();
        let huge = fs::File::options().write(true).open(desktop.join("huge.png")).unwrap();
        huge.set_len(FETCH_MAX_BYTES as u64 + 1).unwrap(); // sparse
        for (file, say) in [
            ("desktop/nope.png", "I could not find that image file."),
            ("desktop/notes.png", "That file is not an image I can show."),
            ("desktop/api_keys.json", "I am not allowed to open that."),
            ("desktop/huge.png", "That image is too large to show."),
        ] {
            assert_eq!(bed.call("show_image", json!({"path": file})), say);
            assert_eq!(bed.call("show_image_popup", json!({"image_path": file})), say);
        }
        let drive = bed.call("show_image", json!({"query": "C:\\Users\\me\\cat"}));
        assert_eq!(drive, "I could not find that image file."); // not a web search
        assert!(bed.seen(EventKind::ShowImage).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_file_is_one_sentence() {
        use std::os::unix::fs::PermissionsExt;
        let bed = TestBed::with(register);
        let file = bed.core.paths.user_home().join("Desktop/locked.png");
        fs::write(&file, PNG).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::File::open(&file).is_err() {
            let say = bed.call("show_image", json!({"path": "desktop/locked.png"}));
            assert_eq!(say, "I could not open that image file.");
        }
    }

    #[test]
    fn a_direct_url_is_fetched_not_searched() {
        let bed = bed(&[]);
        assert!(bed.run("show_image", json!({"query": "https://pics.example/a.jpg"})).silent);
        let (_, caption, _, total) = shown(&bed);
        assert_eq!((caption.as_str(), total, bed.net.sent.lock().len()), ("pics.example", 1, 1));
        bed.net.on_text("pics.example/page", "<html>");
        let say = bed.call("show_image", json!({"query": "https://pics.example/page"}));
        assert_eq!(say, "I could not load an image of that.");
    }

    /// Does something on every request, then lets the bed's fake net answer.
    struct NetHook(Arc<alfred_core::testkit::FakeNet>, Box<dyn Fn(&Req) + Send + Sync>);
    impl alfred_core::net::Net for NetHook {
        fn send(&self, req: &Req) -> Res<alfred_core::net::Resp> {
            (self.1)(req);
            self.0.send(req)
        }
    }
    fn hooked(bed: &TestBed, hook: impl Fn(&Req) + Send + Sync + 'static) -> ToolCtx {
        let c = &bed.core;
        let core = alfred_core::Core {
            paths: c.paths.clone(),
            config: c.config.clone(),
            store: c.store.clone(),
            bus: c.bus.clone(),
            net: Arc::new(NetHook(bed.net.clone(), Box::new(hook))),
            proc: c.proc.clone(),
            clock: c.clock.clone(),
            timers: c.timers.clone(),
            workers: c.workers.clone(),
            cache: alfred_core::cache::Cache::new(c.clock.clone()),
            meter: c.meter.clone(),
            guard: c.guard.clone(),
            tunables: alfred_core::Tunables::default(),
            ask_box: Default::default(),
        };
        ToolCtx { core: Arc::new(core), ..bed.ctx() }
    }

    #[test]
    fn loading_stops_at_the_time_budget() {
        let bed = bed(&["a", "b", "c", "d"]);
        bed.net.on_text("pics.example/", "<html>");
        let time = bed.time.clone();
        let ctx = hooked(&bed, move |r| {
            if r.url.contains("pics") {
                time.advance(15.0)
            }
        });
        let r = bed.registry.call("show_image", json!({"query": "owl"}), &ctx, 4000);
        assert_eq!(r.text, "I could not load an image of owl.");
        assert_eq!(bed.net.sent.lock().len(), 3); // the search and two tries, not all four
    }

    /// Runs `during` in the middle of the search for "owl"; returns the registry both used.
    fn interrupted(bed: &TestBed, during: Value) -> Arc<Registry> {
        let inner = Mutex::new(Some(bed.ctx()));
        let mut reg = Registry::new();
        register(&mut reg);
        let reg = Arc::new(reg);
        let again = reg.clone();
        let ctx = hooked(bed, move |_| {
            let first = inner.lock().take();
            if let Some(ctx) = first {
                again.call("show_image", during.clone(), &ctx, 4000);
            }
        });
        assert!(reg.call("show_image", json!({"query": "owl"}), &ctx, 4000).silent);
        reg
    }

    #[test]
    fn a_close_during_the_download_wins() {
        let bed = bed(&["a", "b"]);
        let reg = interrupted(&bed, json!({"action": "close"}));
        assert!(bed.seen(EventKind::ShowImage).is_empty());
        let next = reg.call("show_image", json!({"action": "next"}), &bed.ctx(), 4000);
        assert_eq!(next.text, "There is no image search open.");
    }

    #[test]
    fn a_failed_call_during_the_download_changes_nothing() {
        for during in [json!({"action": "next"}), json!({"path": "desktop/nope.png"})] {
            let bed = bed(&["a", "b"]);
            let reg = interrupted(&bed, during);
            assert_eq!(index(&bed), 0);
            reg.call("show_image", json!({"action": "next"}), &bed.ctx(), 4000);
            assert_eq!(index(&bed), 1);
        }
    }

    #[test]
    fn a_cancelled_call_fetches_nothing() {
        let bed = bed(&["a.jpg"]);
        let ctx = bed.ctx();
        ctx.cancel.set();
        let r = bed.registry.call("show_image", json!({"query": "owl"}), &ctx, 4000);
        assert_eq!((r.text.as_str(), bed.net.sent.lock().len()), ("I could not load an image of owl.", 1));
    }

    #[test]
    fn a_long_creator_is_trimmed() {
        let bed = bed(&[]);
        let creator = format!("A\n{}", "x".repeat(500));
        bed.net.on_json(SEARCH, json!({"results": [{"url": "https://pics.example/a", "creator": creator}]}));
        bed.call("show_image", json!({"query": "owl"}));
        let caption = shown(&bed).1;
        assert!(!caption.contains('\n') && caption.len() < 90);
    }
}
