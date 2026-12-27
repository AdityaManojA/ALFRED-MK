//! file_processor.
use std::io::Cursor;
use std::path::{Path, PathBuf};

use alfred_core::proc::{Cmd, Proc};
use alfred_core::services::{Ask, llm_failed};
use alfred_core::tool::{Args, Tool, ToolCtx, boolean, integer, number, string};
use alfred_core::{Registry, Res, bail, store};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat, ImageReader};
use regex::Regex;

use crate::{name_of, office, text_of};

const KINDS: [(&str, &str); 7] = [
    ("image", "jpg jpeg png gif webp bmp tiff"),
    ("video", "mp4 avi mov mkv wmv flv webm m4v 3gp"),
    ("audio", "mp3 wav ogg m4a aac flac wma opus"),
    ("pdf", "pdf"),
    ("docx", "docx"),
    ("pptx", "pptx"),
    ("excel", "xlsx"),
];
const TEXT_KIND: &str = "txt md rst log csv tsv json xml py js ts jsx tsx html css java c cpp cs \
                         go rs rb php swift kt sh bash ps1 lua r m sql yaml yml toml";
const PROMPTS: [(&str, &str); 11] = [
    ("summarize", "Summarise this in a few clear sentences, then list the key points."),
    ("describe", "Describe this image: what it shows, any text in it, and anything notable."),
    ("ocr", "Read out all the text in this image exactly as written. Text only."),
    ("transcribe", "Transcribe this recording word for word. Text only."),
    ("analyze", "Analyse this and give the main findings."),
    ("explain", "Explain what this does, in plain language."),
    ("review", "Review this and list the problems, most serious first."),
    ("fix", "Correct the mistakes in this and return the corrected version only."),
    ("reformat", "Reformat this cleanly and return the result only."),
    ("to_bullet", "Turn this into short bullet points."),
    ("translate_hint", "Translate this as the instruction says and return the translation only."),
];
const MEDIA: [&str; 9] = ["mp3", "wav", "m4a", "flac", "ogg", "mp4", "mov", "mkv", "webm"];
const TEXT_CAP: usize = 40_000;
const PART_CAP: u64 = 20_000_000; // inline request limit of the model
const SAY_CAP: usize = 500;
const PIXEL_CAP: u64 = 100_000_000;

pub(crate) fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "file_processor",
            "Acts on a file the user dropped on the window or named: summarise, explain or fix \
             documents (PDF, Word, slides, sheets, text, code), describe or read pictures, \
             resize, compress or convert them, transcribe audio, trim or convert audio and \
             video. Call it whenever a file was just uploaded and the user asks something about \
             it. It never runs code.",
            run,
        )
        .param("file_path", string("Full path. Leave empty for the file just dropped on the window."))
        .param(
            "action",
            string(
                "image: describe | ocr | resize | compress | convert | info. document: summarize \
                 | extract_text | word_count | analyze | explain | review | fix | reformat | \
                 to_bullet | translate_hint | info. audio: transcribe | trim | convert | info. \
                 video: trim | extract_audio | convert | info.",
            ),
        )
        .param("instruction", string("What the user asked for, in their words."))
        .param("format", string("Target format for convert: mp3, png, jpg, webp, mp4."))
        .param("width", integer("Picture width in pixels for resize."))
        .param("height", integer("Picture height in pixels for resize."))
        .param("scale", number("Resize factor, e.g. 0.5."))
        .param("quality", integer("Picture quality 1-100 for compress."))
        .param("start", string("Trim start: seconds or HH:MM:SS."))
        .param("end", string("Trim end: seconds or HH:MM:SS."))
        .param("timestamp", string("Unused."))
        .param("column", string("Unused."))
        .param("value", string("Unused."))
        .param("condition", string("Unused."))
        .param("ascending", boolean("Unused."))
        .param("save", boolean("Save a long result beside the file. Default true."))
        .param("destination", string("Unused."))
        .non_blocking()
        .timeout(660.0),
    );
}

fn extension(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn kind_of(p: &Path) -> &'static str {
    let ext = extension(p);
    let has = |list: &str| list.split_whitespace().any(|x| x == ext);
    match KINDS.iter().find(|k| has(k.1)) {
        Some(k) => k.0,
        None if has(TEXT_KIND) => "text",
        None => "",
    }
}

fn run(a: &Args, ctx: &ToolCtx) -> Res<String> {
    let mut raw = a.str("file_path");
    if raw.is_empty() {
        raw = ctx.attached_file.as_deref().map(text_of).unwrap_or_default();
    }
    if raw.is_empty() {
        bail!("Which file? Drop one on the window or give me its path.");
    }
    let src = ctx.core.guard.check_read(&raw)?;
    let name = name_of(&src);
    if !src.is_file() {
        bail!("I cannot find the file {name}.");
    }
    let kind = kind_of(&src);
    if kind.is_empty() {
        let ext = src.extension().map(|e| format!(".{}", e.to_string_lossy()));
        bail!("I cannot work with {} files.", ext.as_deref().unwrap_or("that kind of"));
    }
    let instruction = a.str("instruction");
    let mut action = a.str("action").to_lowercase().replace(' ', "_");
    if action.is_empty() && instruction.is_empty() {
        action = match kind {
            "image" => "describe",
            "audio" => "transcribe",
            "video" => "info",
            _ => "summarize",
        }
        .into();
    }
    let action = action.as_str();
    if action == "run" {
        bail!("I do not run code files. I can explain, review or fix one.");
    }
    let document = !matches!(kind, "image" | "audio" | "video");
    if action == "info" && kind != "image" {
        let mb = std::fs::metadata(&src)?.len() as f64 / 1e6;
        return Ok(format!("{name} is a {kind} file of {mb:.1} MB."));
    }
    if kind == "image" && matches!(action, "resize" | "compress" | "convert" | "info") {
        return picture(ctx, &src, action, a);
    }
    if matches!(kind, "audio" | "video") && matches!(action, "trim" | "extract_audio" | "convert") {
        return media(ctx, &src, kind, action, a);
    }
    if document && matches!(action, "extract_text" | "word_count") {
        let text = office::text(&ctx.core, &src, kind, 5_000_000).or_else(|e| bail!("{}", e.say(&name)))?;
        if action == "word_count" {
            return Ok(format!("{name} has {} words.", text.split_whitespace().count()));
        }
        let out = beside(ctx, &src, "text", ".txt")?;
        store::atomic_write(&out, format!("{text}\n").as_bytes())?;
        return Ok(format!("Saved the text of {name} as {}.", saved(&src, &out)));
    }
    let known = PROMPTS.iter().any(|p| p.0 == action);
    let allowed = match kind {
        "image" => matches!(action, "describe" | "ocr" | "analyze"),
        "audio" => action == "transcribe",
        "video" => false,
        _ => known,
    };
    if allowed || (action.is_empty() && kind != "video") {
        return ask(ctx, &src, kind, action, &instruction, a.bool("save", true));
    }
    let said = if action.is_empty() { "that" } else { action };
    bail!("I cannot do '{said}' with a {kind} file.")
}

/// A free "<stem>_<suffix><ext>" beside the source, checked against the path policy. Of a file in the notes
/// folder, where nothing is written, on the Desktop.
fn beside(ctx: &ToolCtx, src: &Path, suffix: &str, ext: &str) -> Res<PathBuf> {
    let guard = &ctx.core.guard;
    let notes = guard.in_notes(src);
    let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    for n in 1..100 {
        let tail = if n == 1 { String::new() } else { format!("_{n}") };
        let file = format!("{stem}_{suffix}{tail}{ext}");
        let p = if notes { guard.resolve("desktop").join(file) } else { src.with_file_name(file) };
        if p.symlink_metadata().is_err() {
            return guard.check_write(&text_of(&p));
        }
    }
    bail!("There are too many earlier results beside that file.")
}

/// The name of a result, and where it is when that is not beside the source.
fn saved(src: &Path, out: &Path) -> String {
    let there = if out.parent() == src.parent() { "" } else { " on the Desktop" };
    name_of(out) + there
}

/// The source's extension with its dot, as written.
fn suffix(src: &Path) -> String {
    src.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default()
}

fn mime(ext: &str, kind: &str) -> String {
    match ext {
        "jpg" | "jpeg" => "image/jpeg".into(),
        "mp3" => "audio/mpeg".into(),
        "m4a" => "audio/mp4".into(),
        "opus" => "audio/ogg".into(),
        "pdf" => "application/pdf".into(),
        _ => format!("{kind}/{ext}"),
    }
}

/// Builds the prompt, calls the model with the file's text or bytes, maybe saves.
fn ask(ctx: &ToolCtx, src: &Path, kind: &str, action: &str, instruction: &str, save: bool) -> Res<String> {
    let name = name_of(src);
    let lead = PROMPTS.iter().find(|p| p.0 == action).map_or("", |p| p.1);
    let mut prompt = format!("{lead} {instruction}").trim().to_owned();
    let body = if matches!(kind, "image" | "audio") {
        String::new()
    } else {
        match office::text(&ctx.core, src, kind, TEXT_CAP) {
            Ok(text) => text,
            // the model reads pages itself when the extractor cannot
            Err(office::Fail::Unreadable) if kind == "pdf" => String::new(),
            Err(e) => bail!("{}", e.say(&name)),
        }
    };
    let mut ask;
    if !body.is_empty() {
        prompt = format!("{prompt}\n\nFile: {name}\n\n{body}");
        ask = Ask::smart(prompt);
    } else if matches!(kind, "image" | "audio" | "pdf") {
        if std::fs::metadata(src)?.len() > PART_CAP {
            bail!("{name} is too large for me to read in one go.");
        }
        ask = Ask::smart(prompt);
        ask.parts = vec![(std::fs::read(src)?, mime(&extension(src), kind))];
    } else {
        bail!("{name} has no text in it.");
    }
    ask.timeout_s = 120.0;
    let llm = ctx.services.llm.need()?;
    let answer = llm.text(&ask).unwrap_or_default();
    let answer = answer.trim();
    if answer.is_empty() {
        return Err(llm_failed(&*llm, format!("I could not get an answer about {name} just now.")));
    }
    if ctx.cancel.is_set() {
        bail!("I stopped before saving anything.");
    }
    let whole = matches!(action, "fix" | "reformat" | "translate_hint" | "ocr" | "transcribe");
    let short = answer.chars().count() <= SAY_CAP;
    if !save || (short && !whole) {
        return Ok(answer.to_owned());
    }
    let ext = if whole && kind == "text" { suffix(src) } else { ".txt".into() };
    let out = beside(ctx, src, if action.is_empty() { "result" } else { action }, &ext)?;
    store::atomic_write(&out, format!("{answer}\n").as_bytes())?;
    let saved = saved(src, &out);
    if short {
        return Ok(format!("{answer}\nSaved as {saved}."));
    }
    let head: String = answer.chars().take(SAY_CAP).collect();
    let head = head.rsplit_once(' ').map_or(head.as_str(), |h| h.0);
    Ok(format!("{head} ... The full text is saved as {saved}."))
}

fn picture(ctx: &ToolCtx, src: &Path, action: &str, a: &Args) -> Res<String> {
    let name = name_of(src);
    let opened = ImageReader::open(src).and_then(ImageReader::with_guessed_format).ok().and_then(|r| {
        let format = r.format()?;
        Some((format, r.decode().ok()?))
    });
    let Some((source_format, mut img)) = opened else { bail!("I could not open {name} as a picture.") };
    if action == "info" {
        let kind = format!("{source_format:?}").to_uppercase();
        return Ok(format!("{name} is a {kind} picture, {} by {} pixels.", img.width(), img.height()));
    }
    let wanted = a.str("format").to_lowercase().trim_start_matches('.').to_owned();
    let (format, out) = match action {
        "resize" => {
            let (scale, mut w, mut h) = (a.num("scale", 0.0)?, a.int("width", 0)?, a.int("height", 0)?);
            let (iw, ih) = (f64::from(img.width()), f64::from(img.height()));
            if scale > 0.0 {
                w = (iw * scale).round() as i64;
                h = (ih * scale).round() as i64;
            } else if w > 0 || h > 0 {
                // one side given: keep the proportions
                if w == 0 {
                    w = (iw * h as f64 / ih).round() as i64;
                }
                if h == 0 {
                    h = (ih * w as f64 / iw).round() as i64;
                }
            }
            let side = 1..=20_000;
            if !side.contains(&w) || !side.contains(&h) || (w * h) as u64 > PIXEL_CAP {
                bail!("What size should it be? Give a width, a height or a scale.");
            }
            img = img.resize_exact(w as u32, h as u32, FilterType::Lanczos3);
            let format = ImageFormat::from_extension(extension(src)).unwrap_or(ImageFormat::Png);
            (format, beside(ctx, src, "resized", &suffix(src))?)
        }
        "compress" => (ImageFormat::Jpeg, beside(ctx, src, "compressed", ".jpg")?),
        _ => {
            let format = match wanted.as_str() {
                "jpg" | "jpeg" => ImageFormat::Jpeg,
                "png" => ImageFormat::Png,
                "webp" => ImageFormat::WebP, // lossless only: the encoder has no lossy mode
                "bmp" => ImageFormat::Bmp,
                "tiff" => ImageFormat::Tiff,
                _ => bail!("I can convert pictures to bmp, jpeg, jpg, png, tiff, webp."),
            };
            (format, beside(ctx, src, "converted", &format!(".{wanted}"))?)
        }
    };
    let quality = a.int("quality", if action == "compress" { 70 } else { 90 })?.clamp(1, 100);
    let mut bytes = Cursor::new(Vec::new());
    let done = if format == ImageFormat::Jpeg {
        // JPEG has no transparency
        JpegEncoder::new_with_quality(&mut bytes, quality as u8).encode_image(&img.to_rgb8())
    } else {
        let plain = if img.color().has_alpha() {
            DynamicImage::ImageRgba8(img.to_rgba8())
        } else {
            DynamicImage::ImageRgb8(img.to_rgb8())
        };
        plain.write_to(&mut bytes, format)
    };
    if done.is_err() {
        bail!("I could not save that picture.");
    }
    store::atomic_write(&out, bytes.get_ref())?;
    Ok(format!("Saved {}, {} by {} pixels.", saved(src, &out), img.width(), img.height()))
}

fn media(ctx: &ToolCtx, src: &Path, kind: &str, action: &str, a: &Args) -> Res<String> {
    let Some(ffmpeg) = ctx.core.proc.which("ffmpeg") else {
        bail!("That needs ffmpeg, which is not installed on this computer.");
    };
    let name = name_of(src);
    let input = text_of(src);
    let mut argv = vec![ffmpeg, "-n".into(), "-i".into(), input];
    let out = match action {
        "trim" => {
            let (start, end) = (a.str_or("start", "0"), a.str("end"));
            let start = if start.is_empty() { "0".into() } else { start };
            let time = Regex::new(r"^\d+(\.\d+)?$|^\d{1,2}:\d{2}(:\d{2})?(\.\d+)?$");
            let ok = time.is_ok_and(|t| t.is_match(&start) && t.is_match(&end));
            if !ok {
                bail!("Give the start and end as seconds or as HH:MM:SS.");
            }
            argv.extend(["-ss".into(), start, "-to".into(), end, "-c".into(), "copy".into()]);
            beside(ctx, src, "trimmed", &suffix(src))?
        }
        "extract_audio" => {
            if kind != "video" {
                bail!("{name} is already an audio file.");
            }
            argv.extend(["-vn".into(), "-q:a".into(), "2".into()]);
            beside(ctx, src, "audio", ".mp3")?
        }
        _ => {
            let fmt = a.str("format").to_lowercase().trim_start_matches('.').to_owned();
            if !MEDIA.contains(&fmt.as_str()) {
                bail!("I can convert to {}.", MEDIA.join(", "));
            }
            beside(ctx, src, "converted", &format!(".{fmt}"))?
        }
    };
    argv.push(text_of(&out));
    ffmpeg_run(ctx.core.proc.as_ref(), argv, src, &out)
}

pub(crate) fn ffmpeg_run(proc: &dyn Proc, argv: Vec<String>, src: &Path, out: &Path) -> Res<String> {
    let result = proc.run(&Cmd::new(argv).timeout(600.0));
    if !result.ok() || !out.exists() {
        if result.code == 124 {
            bail!("ffmpeg timed out on that file.");
        }
        bail!("ffmpeg could not process {}.", name_of(src));
    }
    let place = if out.parent() == src.parent() { " beside the original" } else { "" };
    Ok(format!("Saved {}{place}.", saved(src, out)))
}
