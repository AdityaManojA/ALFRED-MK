//! qr_code.
use std::io::Cursor;
use std::sync::LazyLock;

use alfred_core::bus::Event;
use alfred_core::store::atomic_write;
use alfred_core::tool::{Args, Tool, ToolCtx, plain, string};
use alfred_core::{Registry, Res, bail, text};
use image::{GrayImage, ImageFormat, Luma};
use qrcode::{Color, QrCode};
use regex::Regex;

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "qr_code",
            "Makes a QR code for a link, a text or a Wi-Fi network guests can join, shows it and \
             saves the picture.",
            qr_code,
        )
        .param("text", string("The link or text."))
        .param("label", string("Short name for the picture."))
        .param("wifi_name", string("For Wi-Fi: the network's name, exactly."))
        .param("wifi_password", string("For Wi-Fi: its password, exactly. Leave out for an open network.")),
    );
}

fn wifi(ssid: &str, password: &str) -> String {
    let esc = |s: &str| {
        s.chars().fold(String::new(), |mut out, c| {
            if "\\;,:\"".contains(c) {
                out.push('\\');
            }
            out.push(c);
            out
        })
    };
    let kind = if password.is_empty() { "nopass" } else { "WPA" };
    let secret = if password.is_empty() { String::new() } else { format!("P:{};", esc(password)) };
    format!("WIFI:T:{kind};S:{};{secret};", esc(ssid))
}

/// The file name: the label without its scheme, punctuation as dashes.
fn slug(label: &str) -> String {
    static SCHEME: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new("^https?://").ok());
    static OTHER: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\W+").ok());
    let (Some(scheme), Some(other)) = (SCHEME.as_ref(), OTHER.as_ref()) else { return "code".into() };
    let dashed = other.replace_all(&scheme.replace(label, ""), "-").into_owned();
    let name = text::head(dashed.trim_matches('-'), 40);
    if name.is_empty() { "code".into() } else { name.into() }
}

/// 10 pixels a module and a 4 module border, as the Python library draws it.
fn png(code: &QrCode) -> Option<Vec<u8>> {
    const SCALE: u32 = 10;
    const BORDER: u32 = 4;
    let width = u32::try_from(code.width()).ok()?;
    let colors = code.to_colors();
    let side = (width + 2 * BORDER) * SCALE;
    let picture = GrayImage::from_fn(side, side, |x, y| {
        let at = |v: u32| (v / SCALE).checked_sub(BORDER).filter(|&m| m < width);
        let dark =
            at(x).zip(at(y)).is_some_and(|(x, y)| colors.get((y * width + x) as usize) == Some(&Color::Dark));
        Luma([if dark { 0 } else { 255 }])
    });
    let mut out = Cursor::new(Vec::new());
    picture.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

fn qr_code(a: &Args, ctx: &ToolCtx) -> Res<String> {
    let ssid = a.str("wifi_name");
    // the password is taken unstripped: a space can be part of it
    let password = a
        .raw("wifi_password")
        .map_or_else(String::new, |v| v.as_str().map_or_else(|| plain(v), str::to_owned));
    let content = if ssid.is_empty() { a.str("text") } else { wifi(&ssid, &password) };
    if content.is_empty() {
        bail!("What should the code contain?");
    }
    let label = if !ssid.is_empty() { format!("Wi-Fi {ssid}") } else { a.str_or("label", &content) };
    let label = if label.is_empty() { content.clone() } else { label };
    let name = format!("{}.png", slug(&label));
    let path = ctx.core.guard.check_write(&format!("documents/Alfred QR codes/{name}"))?;
    let Ok(code) = QrCode::new(content.as_bytes()) else {
        bail!("That is too long for a QR code.");
    };
    let Some(bytes) = png(&code) else {
        bail!("I could not draw the code.");
    };
    if let Err(e) = atomic_write(&path, &bytes) {
        bail!("I could not save the code: {}.", e.say.trim_end_matches('.'));
    }
    let caption = text::head(&label, 60).to_owned();
    ctx.core.bus.publish(Event::ShowImage {
        path: path.to_string_lossy().into_owned(),
        caption: caption.clone(),
        index: 0,
        total: 1,
    });
    Ok(format!("The code for {caption} is on screen and saved as {name} in Documents, Alfred QR codes."))
}

#[cfg(test)]
mod tests {
    use alfred_core::bus::{Event, EventKind};
    use alfred_core::testkit::TestBed;
    use serde_json::json;

    #[test]
    fn saves_and_shows() {
        let bed = TestBed::with(super::register);
        let out = bed.call("qr_code", json!({"text": "https://example.com/menu", "label": "Menu"}));
        let path = bed.dir.join("home/Documents/Alfred QR codes/Menu.png");
        assert!(std::fs::read(&path).unwrap().starts_with(b"\x89PNG"));
        assert_eq!(
            out,
            "The code for Menu is on screen and saved as Menu.png in Documents, Alfred QR codes."
        );
        let shown = bed.seen(EventKind::ShowImage);
        assert_eq!(
            shown,
            [Event::ShowImage {
                path: path.to_string_lossy().into_owned(),
                caption: "Menu".into(),
                index: 0,
                total: 1
            }]
        );
    }

    #[test]
    fn wifi_payload_and_guards() {
        assert_eq!(super::wifi("Home;Net", "p:w"), r"WIFI:T:WPA;S:Home\;Net;P:p\:w;;");
        assert_eq!(super::wifi("Cafe", ""), "WIFI:T:nopass;S:Cafe;;");
        assert_eq!(super::slug("https://a.b/../../etc"), "a-b-etc");
        let bed = TestBed::with(super::register);
        let out = bed.call("qr_code", json!({"wifi_name": "Home Net", "wifi_password": "hunter2 secret"}));
        assert!(bed.dir.join("home/Documents/Alfred QR codes/Wi-Fi-Home-Net.png").is_file());
        assert!(!out.contains("hunter2"));
        assert!(!format!("{:?}", bed.events.lock()).contains("hunter2"));
        // a folder that cannot be made is a sentence
        std::fs::remove_dir_all(bed.dir.join("home/Documents")).unwrap();
        std::fs::write(bed.dir.join("home/Documents"), "a file").unwrap();
        let out = bed.call("qr_code", json!({"text": "hello"}));
        assert!(out.starts_with("I could not save the code: "), "{out}");
        assert_eq!(bed.call("qr_code", json!({})), "What should the code contain?");
        assert_eq!(bed.call("qr_code", json!({"text": "x".repeat(9000)})), "That is too long for a QR code.");
    }
}
