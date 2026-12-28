//! file_controller.
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use alfred_core::tool::{Args, Tool, ToolCtx, integer, plain, string};
use alfred_core::{Registry, Res, bail, store};

use crate::desktop::{copy, listing, move_all, move_path, organize};
use crate::{TRASH, existing, name_of, size, storage, text_of, walk};

const READ_CAP: usize = 3900; // the registry cuts a reply at 4,000; leave room for the note
const ACTIONS: [&str; 17] = [
    "open",
    "explore",
    "list",
    "create_file",
    "create_folder",
    "delete",
    "move",
    "copy",
    "rename",
    "read",
    "write",
    "append",
    "find",
    "largest",
    "disk_usage",
    "organize_desktop",
    "info",
];

pub(crate) fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "file_controller",
            if cfg!(windows) {
                "Works with the user's files and folders by name. write replaces the whole file; append \
                 adds lines at its end. Delete moves to the Recycle Bin. To search inside documents use \
                 search_documents."
            } else {
                "Works with the user's files and folders by name. write replaces the whole file; append \
                 adds lines at its end. Delete moves to the Trash. To search inside documents use \
                 search_documents."
            },
            run,
        )
        .param(
            "action",
            string(
                "open | explore (file manager) | list | create_file | create_folder | delete | move | copy | \
                 rename | read | write | append | find | largest | disk_usage | organize_desktop | info",
            ),
        )
        .param(
            "path",
            string(
                "A path, or a shortcut: desktop (default), downloads, documents, pictures, \
                 music, videos, home, also 'documents/sub/file.txt', or notes for the user's own notes, \
                 also 'notes/projects/<name>'.",
            ),
        )
        .param("destination", string("Target folder or path for move and copy."))
        .param("new_name", string("For rename."))
        .param("content", string("Text for create_file, write and append."))
        .param("name", string("File name inside path; for find, a part of it."))
        .param("extension", string("For find, e.g. .pdf"))
        .param("count", integer("For find and largest."))
        .required(&["action"]),
    );
}

fn run(a: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = a.choice("action", &ACTIONS, "")?;
    let action = action.as_str();
    let guard = &ctx.core.guard;
    let name = a.str("name");
    let path = a.str("path");
    let base = guard.resolve(if path.is_empty() { "desktop" } else { &path });
    match action {
        "organize_desktop" => return organize(ctx, "by_type"),
        "disk_usage" => return Ok(storage::disk(ctx, &base)),
        "find" | "largest" => {
            let root = guard.check_read(&text_of(&base))?;
            return search(a, ctx, &root, action);
        }
        _ => {}
    }
    let p = if name.is_empty() { base } else { base.join(&name) };
    let p = text_of(&p);
    match action {
        "open" | "explore" | "list" | "read" | "info" => look(ctx, action, &name, &p),
        "create_file" | "write" | "append" => {
            let content = match a.raw("content") {
                Some(serde_json::Value::String(s)) => s.clone(),
                Some(v) => plain(v),
                None => String::new(),
            };
            write(ctx, &guard.check_write(&p)?, &content, action == "append")
        }
        "create_folder" => create_folder(ctx, guard.check_write(&p)?),
        "delete" => {
            let p = mutable(ctx, &p)?;
            ctx.platform.trash(&text_of(&p))?;
            let n = name_of(&p);
            // shortcut: no OS-neutral "put back"; restoring from the Trash stays manual.
            let said = format!("{n} is in the {TRASH}. Put it back from there.");
            ctx.core.store.push_undo(&format!("delete {n}"), Box::new(move || said));
            Ok(format!("Moved {n} to the {TRASH}."))
        }
        "rename" => {
            let new = a.str("new_name");
            if new.is_empty() || new.contains(['/', '\\']) || new == "." || new == ".." {
                bail!("What should the new name be?");
            }
            let p = mutable(ctx, &p)?;
            let target = free(guard.check_write(&text_of(&p.with_file_name(&new)))?)?;
            move_all(ctx, vec![(p.clone(), target)], &format!("rename {}", name_of(&p)))?;
            Ok(format!("Renamed {} to {new}.", name_of(&p)))
        }
        _ => transfer(a, ctx, action, &p),
    }
}

/// move and copy; both ends are checked.
fn transfer(a: &Args, ctx: &ToolCtx, action: &str, p: &str) -> Res<String> {
    let guard = &ctx.core.guard;
    let destination = a.str("destination");
    if destination.is_empty() {
        bail!("Where should it go?");
    }
    let mut dst = guard.check_write(&destination)?;
    if dst.is_dir() {
        let leaf = name_of(&guard.resolve(p));
        dst = guard.check_write(&text_of(&dst.join(leaf)))?;
    }
    let dst = free(dst)?;
    let p = if action == "move" { mutable(ctx, p)? } else { existing(guard.check_read(p)?)? };
    if within(&dst, &p) {
        bail!("I cannot put a folder inside itself.");
    }
    let n = name_of(&p);
    let into = dst.parent().map(name_of).unwrap_or_default();
    if action == "move" {
        move_all(ctx, vec![(p, dst)], &format!("move {n}"))?;
        return Ok(format!("Moved {n} to {into}."));
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let copied = copy(Some(ctx), &p, &dst);
    // a copy that stopped half way must still be undoable
    if dst.exists() {
        trash_undo(ctx, dst, &format!("copy {n}"));
    }
    copied?;
    Ok(format!("Copied {n} to {into}."))
}

/// By file identity, not spelling: "Documents/PROJ" is "Documents/proj" on macOS.
fn within(path: &Path, folder: &Path) -> bool {
    #[cfg(unix)]
    let id = |p: &Path| {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()))
    };
    #[cfg(not(unix))]
    let id = |p: &Path| std::fs::canonicalize(p).ok();
    let wanted = id(folder);
    path.starts_with(folder) || wanted.is_some() && path.ancestors().any(|a| id(a) == wanted)
}

fn look(ctx: &ToolCtx, action: &str, name: &str, p: &str) -> Res<String> {
    let guard = &ctx.core.guard;
    let mut p = guard.check_read(p)?;
    if action == "open" && !name.is_empty() && !p.exists() {
        // a bare name: the usual places
        let found = ["downloads", "desktop", "documents"]
            .iter()
            .map(|d| guard.resolve(&format!("{d}/{name}")))
            .find(|c| c.exists());
        if let Some(c) = found {
            p = guard.check_read(&text_of(&c))?;
        }
    }
    let p = existing(p)?;
    let n = name_of(&p);
    match action {
        "open" => {
            ctx.platform.open_path(&text_of(&p))?;
            return Ok(format!("Opened {n}."));
        }
        "explore" => {
            ctx.platform.reveal(&text_of(&p))?;
            return Ok(format!("Showing {n} in the file manager."));
        }
        "list" => return listing(ctx, &p),
        _ => {}
    }
    let meta = std::fs::metadata(&p)?;
    if action == "info" {
        let when = chrono::DateTime::<chrono::Local>::from(meta.modified()?).format("%d %B %Y, %H:%M");
        let what = if meta.is_dir() {
            "a folder".to_owned()
        } else {
            let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy()));
            format!("a {} file, {}", ext.as_deref().unwrap_or("plain"), size(meta.len()))
        };
        let parent = p.parent().map(text_of).unwrap_or_default();
        return Ok(format!("{n} is {what}, in {parent}, last changed {when}."));
    }
    if meta.is_dir() {
        bail!("{n} is a folder. I can list it instead.");
    }
    if !meta.is_file() {
        bail!("{n} is not a text file."); // a pipe or a device would block
    }
    let mut raw = Vec::new();
    std::fs::File::open(&p)?.take(READ_CAP as u64 * 4).read_to_end(&mut raw)?;
    if raw.contains(&0) {
        bail!("{n} is not a text file.");
    }
    let mut text = String::from_utf8_lossy(&raw).replace('\u{fffd}', "");
    let mut cut = meta.len() > raw.len() as u64;
    if let Some((at, _)) = text.char_indices().nth(READ_CAP) {
        text.truncate(at);
        cut = true;
    }
    if cut {
        text.push_str("\n(The file continues.)");
    }
    Ok(if text.is_empty() { format!("{n} is empty.") } else { text })
}

/// A path that may be moved, renamed or sent to the Trash.
fn mutable(ctx: &ToolCtx, p: &str) -> Res<PathBuf> {
    let p = existing(ctx.core.guard.check_write(p)?)?;
    if ctx.core.guard.is_protected_root(&p) {
        bail!("{} is a protected folder. I will not move or delete it.", name_of(&p));
    }
    Ok(p)
}

fn free(p: PathBuf) -> Res<PathBuf> {
    if p.exists() {
        bail!("{} already exists there.", name_of(&p));
    }
    Ok(p)
}

/// Undo for something this tool made: it goes to the Trash, never a hard delete.
fn trash_undo(ctx: &ToolCtx, p: PathBuf, label: &str) {
    let platform = ctx.platform.clone();
    ctx.core.store.push_undo(
        label,
        Box::new(move || {
            let n = name_of(&p);
            if p.exists()
                && let Err(e) = platform.trash(&text_of(&p))
            {
                return e.say;
            }
            format!("Moved {n} to the {TRASH}.")
        }),
    );
}

fn write(ctx: &ToolCtx, p: &Path, content: &str, append: bool) -> Res<String> {
    static N: AtomicU64 = AtomicU64::new(0);
    if p.is_dir() {
        bail!("What should the file be called?");
    }
    let n = name_of(p);
    if p.exists() && !p.is_file() {
        bail!("{n} is not a text file."); // a pipe would block
    }
    if !p.exists() {
        store::atomic_write(p, content.as_bytes())?;
        trash_undo(ctx, p.to_path_buf(), &format!("create {n}"));
        let folder = p.parent().map(name_of).unwrap_or_default();
        return Ok(format!("Created {n} in {folder}."));
    }
    let mut bytes = Vec::new();
    if append {
        let Ok(old) = String::from_utf8(std::fs::read(p)?) else { bail!("{n} is not a text file.") };
        bytes = old.into_bytes();
        // "add milk" must not turn a last line "eggs" into "eggsmilk"
        if !bytes.is_empty() && !bytes.ends_with(b"\n") && !content.starts_with('\n') {
            bytes.push(b'\n');
        }
    }
    bytes.extend_from_slice(content.as_bytes());
    let dir = ctx.core.paths.cache_dir().join("undo");
    std::fs::create_dir_all(&dir)?;
    let stamp = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
    let backup = dir.join(format!("{stamp}-{}-{n}", N.fetch_add(1, Ordering::Relaxed)));
    std::fs::copy(p, &backup)?;
    store::atomic_write(p, &bytes)?;
    let (platform, target, said) = (ctx.platform.clone(), p.to_path_buf(), n.clone());
    ctx.core.store.push_undo(
        &format!("write {n}"),
        Box::new(move || match move_path(platform.as_ref(), &backup, &target) {
            Ok(()) => format!("Restored the previous {said}."),
            Err(_) => format!("I could not restore {said}."),
        }),
    );
    let did = if append { "Added to" } else { "Replaced" };
    Ok(format!("{did} {n}. The old version can be undone."))
}

fn create_folder(ctx: &ToolCtx, p: PathBuf) -> Res<String> {
    let n = name_of(&p);
    if p.exists() {
        return Ok(format!("{n} already exists."));
    }
    let made: Vec<PathBuf> = p.ancestors().take_while(|d| !d.exists()).map(Path::to_path_buf).collect();
    std::fs::create_dir_all(&p)?;
    let said = n.clone();
    ctx.core.store.push_undo(
        &format!("create folder {n}"),
        Box::new(move || {
            // remove_dir only removes empty folders
            if std::fs::remove_dir(&p).is_err() {
                return format!("{said} is no longer empty, so I left it.");
            }
            for d in made.iter().skip(1) {
                if std::fs::remove_dir(d).is_err() {
                    break;
                }
            }
            format!("Removed the folder {said}.")
        }),
    );
    Ok(format!("Created the folder {n}."))
}

fn search(a: &Args, ctx: &ToolCtx, root: &Path, action: &str) -> Res<String> {
    let folder = name_of(root);
    if !root.is_dir() {
        bail!("{folder} is not a folder.");
    }
    const EARLY: &str = " I stopped early; the folder is very large.";
    let count = a.int("count", 0)?;
    if action == "largest" {
        let mut all: Vec<(u64, PathBuf)> = Vec::new();
        let cut = walk(ctx, root, 10.0, 50_000, |e, _| {
            all.extend(e.metadata().map(|m| (m.len(), e.path())));
            true
        });
        all.sort_by(|a, b| b.cmp(a));
        all.truncate(if count == 0 { 10 } else { count.clamp(1, 50) as usize });
        if all.is_empty() {
            return Ok(format!("There are no files in {folder}."));
        }
        let lines: Vec<String> = all
            .iter()
            .map(|(n, p)| {
                let parent = p.parent().map(name_of).unwrap_or_default();
                format!("{} ({}) in {parent}", name_of(p), size(*n))
            })
            .collect();
        let early = if cut { EARLY } else { "" };
        let text = format!("Largest files in {folder}:\n{}{early}", lines.join("\n"));
        ctx.show("Largest files", &text);
        return Ok(text);
    }
    let want = a.str("name").to_lowercase();
    let mut ext = a.str("extension").to_lowercase();
    if !ext.is_empty() {
        ext = format!(".{}", ext.trim_start_matches('.'));
    }
    if want.is_empty() && ext.is_empty() {
        bail!("What file should I look for?");
    }
    let limit = if count == 0 { 20 } else { count.clamp(1, 50) as usize };
    let mut found = Vec::new();
    let cut = walk(ctx, root, 10.0, 50_000, |e, n| {
        let n = n.to_lowercase();
        if n.contains(&want) && n.ends_with(&ext) {
            found.push(text_of(&e.path()));
        }
        found.len() < limit
    });
    let early = if cut { EARLY } else { "" };
    if found.is_empty() {
        return Ok(format!("I found no matching file in {folder}.{early}"));
    }
    let text = format!("Found {} in {folder}:\n{}{early}", found.len(), found.join("\n"));
    ctx.show("Files found", &text);
    Ok(text)
}
