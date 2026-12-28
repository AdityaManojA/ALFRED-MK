//! open_app.
use std::sync::LazyLock;

use alfred_core::tool::string;
use alfred_core::{Args, Registry, Res, Tool, ToolCtx};
use regex::Regex;

const DESCRIPTION: &str = if cfg!(target_os = "macos") {
    "Opens an application, or a website whose address the user gave or everyone \
    knows (bbc.com). Never make an address up. 'My shop page' or anything that may be open already: \
    browser_control with switch_tab. Always call a tool; never just say it was opened."
} else {
    // browser_control cannot reach open tabs here
    "Opens an application, or a website whose address the user gave or everyone \
    knows (bbc.com). Never make an address up. Always call a tool; never just say it was opened."
};

static URL: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)^(https?://\S+|(www\.)?[\w-]+(\.[\w-]+)*\.[a-z]{2,}(/\S*)?)$").ok());
const NOT_A_SITE: &[&str] = &[".app", ".exe", ".lnk"];
/// Opened as a website when no app of that name is installed.
const WEB: &[(&str, &str)] = &[
    ("instagram", "instagram.com"),
    ("tiktok", "tiktok.com"),
    ("netflix", "netflix.com"),
    ("youtube", "youtube.com"),
    ("gmail", "mail.google.com"),
    ("twitter", "x.com"),
    ("x", "x.com"),
    ("facebook", "facebook.com"),
    ("linkedin", "linkedin.com"),
    ("reddit", "reddit.com"),
    ("chatgpt", "chatgpt.com"),
    ("claude", "claude.ai"),
];

pub(crate) fn register(reg: &mut Registry) {
    reg.add(
        Tool::new("open_app", DESCRIPTION, open)
            .param("app_name", string("Name of the application (e.g. 'WhatsApp', 'Spotify') or a web address (e.g. 'github.com')"))
            .required(&["app_name"]),
    );
}

fn open(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let name = args.str("app_name");
    if name.is_empty() {
        return Ok("No application name provided.".into());
    }
    let low = name.to_lowercase();
    if URL.as_ref().is_some_and(|r| r.is_match(&name)) && !NOT_A_SITE.iter().any(|e| low.ends_with(e)) {
        let url = if name.contains("://") { name } else { format!("https://{name}") };
        ctx.platform.open_url(&url, "")?;
        let rest = url.split_once("://").map_or(url.as_str(), |(_, r)| r);
        return Ok(format!("Opened {} in the browser.", rest.split('/').next().unwrap_or(rest)));
    }
    if name.contains("://") {
        return Ok("I can only open apps and web addresses.".into());
    }
    match ctx.platform.open_app(&name) {
        Ok(opened) => Ok(format!("Opened {}.", if opened.is_empty() { name } else { opened })),
        Err(e) => {
            if let Some((_, site)) = WEB.iter().find(|w| w.0 == low) {
                ctx.platform.open_url(&format!("https://{site}"), "")?;
                return Ok(format!("There is no {name} app here, so I opened {site} in the browser."));
            }
            Ok(format!("I could not confirm that {name} opened. {e}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::testkit::TestBed;
    use alfred_core::{AlfredError, json};

    fn say(bed: &TestBed, name: &str) -> String {
        bed.call("open_app", json!({"app_name": name}))
    }

    #[test]
    fn addresses_go_to_the_browser_and_names_to_the_platform() {
        let bed = TestBed::with(register);
        assert_eq!(say(&bed, "https://example.com/a?b=1"), "Opened example.com in the browser.");
        say(&bed, "github.com");
        assert_eq!(say(&bed, "file:///etc/passwd"), "I can only open apps and web addresses.");
        assert_eq!(say(&bed, "Spotify"), "Opened Spotify.");
        assert_eq!(say(&bed, "Safari.app"), "Opened Safari.app.");
        assert_eq!(say(&bed, ""), "Missing: app_name.");
        assert_eq!(
            bed.platform.called(),
            [
                "open_url https://example.com/a?b=1",
                "open_url https://github.com",
                "open_app Spotify",
                "open_app Safari.app"
            ]
        );
    }

    #[test]
    fn failure_is_honest_and_known_sites_fall_back_to_the_web() {
        let bed = TestBed::with(register);
        *bed.platform.fail.lock() = Some(AlfredError::user("I could not find an app called Blorp."));
        assert_eq!(
            say(&bed, "Blorp"),
            "I could not confirm that Blorp opened. I could not find an app called Blorp."
        );
        // the fake fails every call, so the fallback's own error is what gets spoken
        say(&bed, "YouTube");
        assert_eq!(bed.platform.called().last().unwrap(), "open_url https://youtube.com");
    }
}
