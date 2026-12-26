//! browser_control.
use alfred_core::tool::{boolean, integer, plain, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, Value, bail};

const ENGINES: [(&str, &str); 4] = [
    ("google", "https://www.google.com/search?q="),
    ("bing", "https://www.bing.com/search?q="),
    ("duckduckgo", "https://duckduckgo.com/?q="),
    ("yandex", "https://yandex.com/search/?text="),
];
const MAC_ONLY: &str = "That browser action works on the Mac only so far.";

fn app_name(browser: &str) -> &str {
    match browser {
        "chrome" | "google chrome" => "Google Chrome",
        "edge" | "microsoft edge" | "msedge" => "Microsoft Edge",
        "brave" => "Brave Browser",
        "firefox" | "mozilla firefox" => "Firefox",
        "safari" => "Safari",
        "opera" => "Opera",
        "operagx" | "opera gx" => "Opera GX",
        "vivaldi" => "Vivaldi",
        "arc" => "Arc",
        other => other,
    }
}

/// Python's urllib.parse.quote_plus.
fn quote_plus(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b' ' => "+".to_owned(),
            b'_' | b'.' | b'-' | b'~' => char::from(b).to_string(),
            b if b.is_ascii_alphanumeric() => char::from(b).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect()
}

/// A full web address: a bare word becomes https://word.com, several words a search.
pub(crate) fn web_url(raw: &str) -> Res<String> {
    let mut url = raw.trim().to_owned();
    if url.is_empty() {
        return Ok(url);
    }
    if !url.contains("://") {
        if url.contains(' ') {
            return Ok(format!("{}{}", ENGINES[0].1, quote_plus(&url)));
        }
        let whole = url.contains('.') || url.contains(':') || url == "localhost";
        url = format!("https://{url}{}", if whole { "" } else { ".com" });
    }
    let scheme = url.split_once(':').map_or("", |s| s.0);
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        bail!("I only open web addresses.");
    }
    Ok(url)
}

fn first(args: &Args, keys: &[&str]) -> String {
    keys.iter().map(|k| args.str(k)).find(|v| !v.is_empty()).unwrap_or_default()
}

fn sentence(text: impl AsRef<str>) -> String {
    let text = text.as_ref().trim();
    let dot = if text.ends_with(['.', '!', '?']) { "" } else { "." };
    format!("{text}{dot}")
}

fn control(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let mut action = args.str("action").to_lowercase().replace([' ', '-'], "_");
    let mut direction = args.str("direction").to_lowercase();
    if action == "prev_tab" || action == "previous_tab" {
        direction = "prev".into();
    }
    action = match action.as_str() {
        "open" | "goto" | "navigate" => "go_to",
        "next_tab" | "prev_tab" | "previous_tab" => "switch_tab",
        "reopen_tab" => "reopen_closed_tab",
        "smart_click" => "click",
        "smart_type" => "type",
        other => other,
    }
    .to_owned();
    let browser = args.str("browser").to_lowercase();
    let named = app_name(&browser);

    if matches!(action.as_str(), "go_to" | "search" | "new_tab") {
        if action == "search" {
            let query = first(args, &["query", "text"]);
            if query.is_empty() {
                bail!("Tell me what to search for.");
            }
            let asked = args.str("engine").to_lowercase();
            let (engine, base) = ENGINES.iter().find(|e| e.0 == asked).unwrap_or(&ENGINES[0]);
            ctx.platform.open_url(&format!("{base}{}", quote_plus(&query)), named)?;
            return Ok(format!("Searched {engine} for {query}."));
        }
        let url = web_url(&args.str("url"))?;
        if !url.is_empty() {
            ctx.platform.open_url(&url, named)?;
            let place = if named.is_empty() { String::new() } else { format!(" in {named}") };
            return Ok(format!("Opened {url}{place}."));
        }
        if action == "go_to" {
            if named.is_empty() {
                bail!("Tell me which address to open.");
            }
            let opened = ctx.platform.open_app(named)?;
            return Ok(format!("Opened {}.", if opened.is_empty() { named } else { &opened }));
        }
    }
    if matches!(action.as_str(), "switch" | "list_browsers" | "close" | "close_all") {
        return Ok("There is no separate automation browser any more. I work in your own browser.".into());
    }
    if action == "screenshot" {
        return Ok("Browser screenshots are not available. A screenshot of the screen is.".into());
    }

    let Some(page) = ctx.platform.page() else { return Ok(MAC_ONLY.into()) };
    let app = page.pick_browser(named)?;
    let target = first(args, &["selector", "text", "description"]);
    let done = match action.as_str() {
        "new_tab" => page.new_tab(&app)?,
        "close_tab" => page.close_tab(&app, &first(args, &["query", "target", "title", "url", "text"]))?,
        "switch_tab" => page.switch_tab(&app, if direction.is_empty() { "next" } else { &direction })?,
        "reopen_closed_tab" => page.reopen_tab(&app)?,
        "close_window" => page.close_window(&app)?,
        "click" => {
            if target.is_empty() {
                bail!("Tell me what to click.");
            }
            page.click(&app, &target)?
        }
        "type" => {
            let text = args.str("text");
            if text.is_empty() {
                bail!("Tell me what to type.");
            }
            let field = first(args, &["selector", "description"]);
            page.type_text(&app, &field, &text, args.bool("submit", false))?
        }
        "fill_form" => {
            let fields = args.raw("fields").and_then(Value::as_object).filter(|f| !f.is_empty());
            let Some(fields) = fields else { bail!("Tell me which fields to fill.") };
            let filled: Res<Vec<String>> =
                fields.iter().map(|(k, v)| page.type_text(&app, k, &plain(v), false)).collect();
            filled?.join(", ")
        }
        "scroll" => page.scroll(&app, if direction.is_empty() { "down" } else { &direction })?,
        "get_url" => {
            let url = page.snapshot(&app)?.url;
            return Ok(if url.is_empty() { "The tab is empty.".into() } else { url });
        }
        "get_text" => {
            let text = page.snapshot(&app)?.text;
            let text = if text.is_empty() { "(empty)" } else { &text };
            return Ok(format!("Text of the page, read from the web: {text}"));
        }
        "press" => {
            let key = args.str("key");
            page.press(&app, if key.is_empty() { "Enter" } else { &key })?
        }
        "back" | "forward" | "reload" => page.history(&app, &action)?,
        _ => bail!("Unknown browser action '{action}'."),
    };
    Ok(sentence(done))
}

pub(crate) fn register(reg: &mut Registry) {
    let tool = Tool::new(
        "browser_control",
        "One action in the user's own web browser: open a site, search the web, open, close or \
         switch tabs, or click, type, scroll and read on the page in front. Pass 'browser' only \
         when the user names one. For a job that needs several steps (search, then open, then \
         click) use browser_task instead.",
        control,
    )
    .param("action", string("go_to | search | click | type | scroll | fill_form | get_text | get_url | press | new_tab | close_tab | switch_tab | reopen_closed_tab | close_window | back | forward | reload"))
    .param("browser", string("Target browser: chrome | edge | firefox | opera | operagx | brave | vivaldi | safari. Only when the user names one; omit to use their default browser."))
    .param("url", string("Address or site name for go_to / new_tab"))
    .param("query", string("Search words for search; for close_tab, the title or site of the tab"))
    .param("engine", string("Search engine: google | bing | duckduckgo | yandex (default: google)"))
    .param("selector", string("CSS selector for click / type"))
    .param("text", string("Visible text to click, or the text to type"))
    .param("description", string("What the element says, for click / type"))
    .param("direction", string("up | down for scroll; next | prev for switch_tab"))
    .param("amount", integer("Unused; scroll moves most of one screen"))
    .param("key", string("Key name for press (e.g. Enter, Escape, Tab)"))
    .param("path", string("Unused"))
    .param("incognito", boolean("Unused"))
    .param("clear_first", boolean("Unused; type always replaces what is in the field"))
    .required(&["action"])
    .repeat(10);
    reg.add(tool);
}
