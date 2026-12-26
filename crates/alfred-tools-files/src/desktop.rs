//! desktop_control.
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use alfred_core::net::Req;
use alfred_core::platform::Platform;
use alfred_core::tool::{Args, Tool, ToolCtx, string};
use alfred_core::{Registry, Res, bail, store};
use sha2::{Digest, Sha256};

use crate::{existing, name_of, s, size, text_of};

const TYPES: [(&str, &str); 6] = [
    ("Images", "jpg jpeg png gif webp bmp tiff svg heic"),
    ("Documents", "pdf doc docx txt md rtf xls xlsx csv ppt pptx pages numbers key"),
    ("Videos", "mp4 mov mkv avi webm m4v"),
    ("Music", "mp3 wav flac m4a aac ogg"),
    ("Archives", "zip rar tar gz 7z bz2 xz dmg"),
    ("Code", "py js ts html css json sh java c cpp go rs swift yaml yml toml sql"),
];
const LINKS: [&str; 4] = ["lnk", "url", "webloc", "desktop"];
const PICTURES: [&str; 5] = ["jpg", "jpeg", "png", "bmp", "webp"];

pub(crate) fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "desktop_control",
            "The Desktop itself: set the wallpaper from a picture file or a link, list what is \
             on the Desktop, sort loose files into folders, or sweep them into one dated archive \
             folder. Sorting and sweeping can be undone.",
            run,
        )
        .param("action", string("wallpaper | wallpaper_url | organize | clean | list | stats"))
        .param("path", string("Picture file for wallpaper."))
        .param("url", string("Picture link for wallpaper_url."))
        .param("mode", string("by_type or by_date for organize."))
        .param("task", string("Unused."))
        .required(&["action"]),
    );
}

fn run(a: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = a.str("action").to_lowercase().replace(' ', "_");
    let desk = ctx.core.guard.resolve("desktop");
    match action.as_str() {
        "wallpaper" | "wallpaper_url" => wallpaper(a, ctx),
        "organize" => organize(ctx, &a.choice("mode", &["by_type", "by_date"], "by_type")?),
        "clean" => organize(ctx, "clean"),
        "list" => listing(ctx, &desk),
        "stats" => {
            let loose = loose(&desk);
            let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
            for p in &loose {
                *kinds.entry(kind(p)).or_default() += 1;
            }
            let folders =
                std::fs::read_dir(&desk).map_or(0, |r| r.flatten().filter(|e| e.path().is_dir()).count());
            let detail: Vec<String> =
                kinds.iter().map(|(k, n)| format!("{n} {}", k.to_lowercase())).collect();
            let tail = if detail.is_empty() { ".".to_owned() } else { format!(": {}.", detail.join(", ")) };
            Ok(format!("The Desktop has {} loose files and {folders} folders{tail}", loose.len()))
        }
        _ => Ok(format!(
            "I cannot do '{action}' on the Desktop. I can set the wallpaper, list it, organize \
             it or clean it."
        )),
    }
}

fn wallpaper(a: &Args, ctx: &ToolCtx) -> Res<String> {
    let url = a.str("url");
    let picture = if !url.is_empty() {
        download(ctx, &url)?
    } else {
        let path = a.str("path");
        if path.is_empty() {
            bail!("Which picture should I use?");
        }
        let p = existing(ctx.core.guard.check_read(&path)?)?;
        let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if !PICTURES.contains(&ext.as_str()) {
            bail!("The wallpaper has to be a JPEG, PNG, BMP or WebP picture.");
        }
        p
    };
    ctx.platform.set_wallpaper(&text_of(&picture))?;
    Ok("The wallpaper is set.".into())
}

fn download(ctx: &ToolCtx, url: &str) -> Res<PathBuf> {
    let lower = url.to_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        bail!("That is not a web address.");
    }
    let data = ctx.core.net.ok(&Req::get(url).timeout(15.0))?.body;
    let magic: [(&[u8], &str); 4] =
        [(b"\xff\xd8", "jpg"), (b"\x89PNG", "png"), (b"BM", "bmp"), (b"RIFF", "webp")];
    let Some((_, ext)) = magic.iter().find(|(m, _)| data.starts_with(m)) else {
        bail!("That link is not a picture I can use.");
    };
    // kept for good: the OS points at this file for as long as it is the wallpaper
    let hash: String = Sha256::digest(url.as_bytes()).iter().take(6).map(|b| format!("{b:02x}")).collect();
    let target = ctx.core.paths.home_root().join("wallpapers").join(format!("{hash}.{ext}"));
    store::atomic_write(&target, &data)?;
    Ok(target)
}

/// Loose files of the Desktop: no folders, hidden files or shortcuts.
fn loose(desk: &Path) -> Vec<PathBuf> {
    let Ok(read) = std::fs::read_dir(desk) else { return vec![] };
    let mut found: Vec<PathBuf> = read
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase());
            p.is_file() && !name_of(p).starts_with('.') && !ext.is_some_and(|e| LINKS.contains(&e.as_str()))
        })
        .collect();
    found.sort();
    found
}

fn kind(p: &Path) -> &'static str {
    let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    TYPES.iter().find(|(_, x)| x.split(' ').any(|x| x == ext)).map_or("Others", |t| t.0)
}

pub(crate) fn organize(ctx: &ToolCtx, mode: &str) -> Res<String> {
    let guard = &ctx.core.guard;
    let desk = guard.check_write("desktop")?;
    let archive = format!("Desktop Archive {}", ctx.core.clock.now().format("%Y-%m-%d"));
    let mut pairs = Vec::new();
    for p in loose(&desk) {
        let folder = match mode {
            "clean" => archive.clone(),
            "by_type" => kind(&p).to_owned(),
            _ => {
                let Ok(at) = std::fs::metadata(&p).and_then(|m| m.modified()) else { continue };
                chrono::DateTime::<chrono::Local>::from(at).format("%Y-%m").to_string()
            }
        };
        // a folder on the Desktop may be a link to somewhere closed
        let target = desk.join(folder).join(name_of(&p));
        if guard.check_write(&text_of(&target)).is_ok() {
            pairs.push((p, target));
        }
    }
    let label = if mode == "clean" { "clean the Desktop" } else { "organize the Desktop" };
    let n = move_all(ctx, pairs, label)?;
    if n == 0 {
        return Ok("There are no loose files on the Desktop to move.".into());
    }
    let into = if mode == "clean" { format!("into {archive}") } else { "into folders".into() };
    Ok(format!("Moved {n} file{} on the Desktop {into}. It can be undone.", s(n)))
}

/// Moves every pair whose target is free; ONE undo entry for the batch. Err only when
/// nothing could be moved.
pub(crate) fn move_all(ctx: &ToolCtx, pairs: Vec<(PathBuf, PathBuf)>, label: &str) -> Res<usize> {
    let (mut done, mut made, mut failed) = (Vec::new(), Vec::new(), None);
    for (src, dst) in pairs {
        if dst.exists() {
            continue;
        }
        let parent = dst.parent().unwrap_or(Path::new("/"));
        let new: Vec<PathBuf> =
            parent.ancestors().take_while(|d| !d.exists()).map(Path::to_path_buf).collect();
        let moved = std::fs::create_dir_all(parent)
            .map_err(Into::into)
            .and_then(|()| move_path(ctx.platform.as_ref(), &src, &dst));
        made.extend(new);
        match moved {
            Ok(()) => done.push((src, dst)),
            Err(e) => {
                log::warn!("files.move_failed: {e}");
                failed = Some(e);
            }
        }
    }
    let n = done.len();
    if n == 0 {
        return failed.map_or(Ok(0), Err);
    }
    let platform = ctx.platform.clone();
    ctx.core.store.push_undo(
        label,
        Box::new(move || {
            let mut back = 0;
            for (src, dst) in done.iter().rev() {
                if dst.exists() && !src.exists() && move_path(platform.as_ref(), dst, src).is_ok() {
                    back += 1;
                }
            }
            for folder in made {
                let _ = std::fs::remove_dir(folder); // only removes empty ones
            }
            format!("Moved {back} item{} back.", s(back))
        }),
    );
    Ok(n)
}

/// Rename; across volumes a copy, then the original goes to the Trash.
pub(crate) fn move_path(platform: &dyn Platform, src: &Path, dst: &Path) -> Res<()> {
    match std::fs::rename(src, dst) {
        Err(e) if e.kind() == ErrorKind::CrossesDevices => {
            copy(None, src, dst)?;
            platform.trash(&text_of(src))
        }
        other => Ok(other?),
    }
}

/// Links stay links. With a ctx, what the guard closes is left out (a copy must not make a
/// secret readable under another name) and a cancel stops the copy.
pub(crate) fn copy(ctx: Option<&ToolCtx>, src: &Path, dst: &Path) -> Res<()> {
    let meta = std::fs::symlink_metadata(src)?;
    #[cfg(unix)]
    if meta.is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(src)?, dst)?;
        return Ok(());
    }
    if !meta.is_dir() {
        if !meta.is_file() {
            return Ok(()); // a pipe or socket would block
        }
        std::fs::copy(src, dst)?;
        return Ok(());
    }
    std::fs::create_dir(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        if let Some(ctx) = ctx {
            if ctx.cancel.is_set() {
                bail!("I stopped copying.");
            }
            if !e.file_type()?.is_symlink() && ctx.core.guard.check_read(&text_of(&e.path())).is_err() {
                continue;
            }
        }
        copy(ctx, &e.path(), &dst.join(e.file_name()))?;
    }
    Ok(())
}

pub(crate) fn listing(ctx: &ToolCtx, p: &Path) -> Res<String> {
    let folder = name_of(p);
    if !p.is_dir() {
        bail!("{folder} is not a folder.");
    }
    let mut items: Vec<(bool, String, String)> = Vec::new();
    for e in std::fs::read_dir(p)?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let meta = std::fs::metadata(e.path()).ok();
        let line = match &meta {
            Some(m) if m.is_dir() => format!("{name}/"),
            Some(m) => format!("{name} ({})", size(m.len())),
            None => name.clone(), // a broken link
        };
        items.push((!meta.is_some_and(|m| m.is_dir()), name.to_lowercase(), line));
    }
    items.sort();
    if items.is_empty() {
        return Ok(format!("{folder} is empty."));
    }
    let n = items.len();
    let lines: Vec<String> = items.into_iter().take(50).map(|i| i.2).collect();
    let more = if n > 50 { format!("\nand {} more", n - 50) } else { String::new() };
    let text = format!("{folder} has {n} items:\n{}{more}", lines.join("\n"));
    ctx.show(&folder, &text);
    Ok(text)
}
