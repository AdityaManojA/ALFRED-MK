//! browser_control.
use alfred_core::platform::{PageDriver, PageSnap, TabInfo};
use alfred_core::text::{elide, plural};
use alfred_core::tool::{boolean, integer, plain, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, Value, bail};

const ENGINES: [(&str, &str); 4] = [
    ("google", "https://www.google.com/search?q="),
    ("bing", "https://www.bing.com/search?q="),
    ("duckduckgo", "https://duckduckgo.com/?q="),
    ("yandex", "https://yandex.com/search/?text="),
];
const MAC_ONLY: &str = "That browser action works on the Mac only so far. For back, forward, reload and tabs use \
     computer_settings.";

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

/// An address for comparing: without scheme, www, the last slash and what a sentence puts around it.
pub(crate) fn address(url: &str) -> String {
    let low = url.trim_matches(|c| "()[]{},.;:!?'“”‘’*".contains(c)).to_lowercase();
    let rest = match low.split_once("://") {
        Some((scheme, rest)) if scheme.chars().all(char::is_alphanumeric) => rest,
        _ => &low,
    };
    rest.strip_prefix("www.").unwrap_or(rest).trim_end_matches('/').to_owned()
}
/// The results page of a search engine.
pub(crate) fn is_search(url: &str) -> bool {
    ENGINES.iter().any(|e| address(url).starts_with(&address(e.1)))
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

/// The browser that was named, else the one in front, else the default one.
pub(crate) fn pick(page: &dyn PageDriver, ctx: &ToolCtx, named: &str) -> Res<String> {
    let front = if named.is_empty() { ctx.platform.frontmost().0 } else { String::new() };
    if !front.is_empty()
        && let Ok(app) = page.pick_browser(&front)
    {
        return Ok(app);
    }
    page.pick_browser(named)
}

/// One line for each open tab.
pub(crate) fn tab_lines(tabs: &[TabInfo]) -> String {
    let line = |t: &TabInfo| {
        let now = if t.active { " [current tab]" } else { "" };
        format!("- {} ({}){now}", elide(&t.title, 60), elide(&t.url, 60))
    };
    tabs.iter().map(line).collect::<Vec<_>>().join("\n")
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

    if matches!(action.as_str(), "click" | "type" | "fill_form" | "press") {
        ctx.may_act()?;
    }
    let Some(page) = ctx.platform.page() else { return Ok(MAC_ONLY.into()) };
    let app = pick(page.as_ref(), ctx, named)?;
    let target = first(args, &["selector", "text", "description"]);
    let tab_name = first(args, &["query", "target", "title", "url", "text"]);
    let done = match action.as_str() {
        "new_tab" => page.new_tab(&app)?,
        "close_tab" => page.close_tab(&app, &tab_name)?,
        "list_tabs" => {
            let tabs = page.list_tabs(&app)?;
            let count = plural(tabs.len() as i64, "open tab");
            return Ok(format!("{count} in {app}, titles read from the web:\n{}", tab_lines(&tabs)));
        }
        "switch_tab" if !tab_name.is_empty() => page.focus_tab(&app, &tab_name)?,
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
            let add = !args.bool("clear_first", true);
            page.type_text(&app, &field, &text, args.bool("submit", false), add)?
        }
        "hover" => {
            if target.is_empty() {
                bail!("Tell me what to point at.");
            }
            page.hover(&app, &target)?
        }
        "find" => {
            let words = first(args, &["text", "query", "description"]);
            if words.is_empty() {
                bail!("Tell me which words to find.");
            }
            page.find(&app, &words)?
        }
        "fill_form" => {
            let fields = args.raw("fields").and_then(Value::as_object).filter(|f| !f.is_empty());
            let Some(fields) = fields else { bail!("Tell me which fields to fill.") };
            let filled: Res<Vec<String>> =
                fields.iter().map(|(k, v)| page.type_text(&app, k, &plain(v), false, false)).collect();
            filled?.join(", ")
        }
        "scroll" => page.scroll(&app, if direction.is_empty() { "down" } else { &direction })?,
        "get_url" => {
            let url = page.snapshot(&app)?.url;
            return Ok(if url.is_empty() { "The tab is empty.".into() } else { url });
        }
        "get_text" => {
            let part = args.int("part", 1)?.max(1) as usize;
            if part > 1 {
                let text = page.read_text(&app, part)?;
                return Ok(format!("Part {part} of the page text, read from the web: {text}"));
            }
            let PageSnap { text, parts, .. } = page.snapshot(&app)?;
            let text = if text.is_empty() { "(empty)" } else { &text };
            let of = if parts > 1 { format!(" (part 1 of {parts})") } else { String::new() };
            return Ok(format!("Text of the page{of}, read from the web: {text}"));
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
    let mac = cfg!(target_os = "macos");
    let about = if mac {
        "One action in the user's own web browser, in the current tab. go_to and search \
         open a new tab: for one already open ('my shop page') use switch_tab with its name. A menu, \
         section or 'tab' inside the page, and any job of several steps: browser_task."
    } else {
        "Opens a web address or a web search in the user's browser: go_to, search, or new_tab with url. It \
         cannot read or click a page. Back, forward, reload and tabs: computer_settings."
    };
    let actions = if mac {
        "go_to | search | click | type | hover | find | scroll | fill_form | get_text | get_url | press | list_tabs | switch_tab | new_tab | close_tab | reopen_closed_tab | close_window | back | forward | reload"
    } else {
        "go_to | search | new_tab"
    };
    let tool = Tool::new("browser_control", about, control)
    .param("action", string(actions))
    .param("browser", string("chrome | edge | firefox | opera | operagx | brave | vivaldi | safari. Only when the user names one"))
    .param("url", string("go_to / new_tab: an address or site name the user gave or everyone knows, never made up"))
    .param("query", string("Search words; for switch_tab and close_tab, words from the title or site of the open tab, never a menu inside the page"))
    .param("engine", string("google (default) | bing | duckduckgo | yandex"))
    .param("selector", string("CSS selector for click / type"))
    .param("text", string("Visible text to click, point at or find; or the text to type (in a list: the option)"))
    .param("description", string("What the element says, for click / type / hover. When several say the same, add a word from next to it: 'Edit Smith'"))
    .param("direction", string("scroll: up | down | top | bottom; switch_tab without a name: next | prev"))
    .param("amount", integer("Unused"))
    .param("key", string("For press, e.g. Enter, Escape, Tab"))
    .param("path", string("Unused"))
    .param("incognito", boolean("Unused"))
    .param("clear_first", boolean("type: false adds to what the field has (default true)"))
    .param("part", integer("get_text on a long page: which part, from 1"))
    .required(&["action"])
    .repeat(10);
    reg.add(tool);
}
