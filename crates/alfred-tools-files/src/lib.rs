//! File tools.
mod control;
mod desktop;
mod office;
mod process;
mod search;
mod storage;

use std::path::{Path, PathBuf};

use alfred_core::tool::ToolCtx;
use alfred_core::{Boot, Registry, Res, bail};

/// Adds this crate's tools; called by install() and by the schema test.
pub fn register(reg: &mut Registry) {
    control::register(reg);
    desktop::register(reg);
    process::register(reg);
    search::register(reg);
    storage::register(reg);
}

pub fn install(boot: &mut Boot) -> Res<()> {
    register(&mut boot.registry);
    Ok(())
}

/// What the user finds deleted files in.
pub(crate) const TRASH: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };

/// Starts with a dot or, on Windows, has the hidden attribute, as every desktop.ini has.
pub(crate) fn hidden(e: &std::fs::DirEntry) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        if e.metadata().is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0) {
            return true;
        }
    }
    e.file_name().to_string_lossy().starts_with('.')
}

pub(crate) fn name_of(p: &Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
}

pub(crate) fn text_of(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

pub(crate) fn s(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

pub(crate) fn size(bytes: u64) -> String {
    if bytes < 1000 {
        return format!("{bytes} bytes");
    }
    let mut n = bytes as f64;
    for unit in ["KB", "MB"] {
        n /= 1000.0;
        if n < 1000.0 {
            return format!("{n:.1} {unit}");
        }
    }
    format!("{:.1} GB", n / 1000.0)
}

pub(crate) fn existing(p: PathBuf) -> Res<PathBuf> {
    if !p.exists() {
        bail!("I cannot find {}.", name_of(&p));
    }
    Ok(p)
}

/// Files under root, without hidden and dependency folders and without following links.
/// `f` returns false to stop. True when the time or file budget (or a cancel) ended the walk.
pub(crate) fn walk(
    ctx: &ToolCtx,
    root: &Path,
    budget_s: f64,
    max_files: usize,
    mut f: impl FnMut(&std::fs::DirEntry, &str) -> bool,
) -> bool {
    const SKIP: [&str; 6] = ["node_modules", "__pycache__", "venv", "site-packages", "Library", "AppData"];
    let deadline = ctx.core.clock.mono() + budget_s;
    let (mut seen, mut todo) = (0, vec![root.to_path_buf()]);
    while let Some(dir) = todo.pop() {
        if ctx.cancel.is_set() || ctx.core.clock.mono() > deadline {
            return true;
        }
        let Ok(read) = std::fs::read_dir(dir) else { continue };
        let mut entries: Vec<_> = read.flatten().collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(kind) = e.file_type() else { continue };
            if hidden(&e) || kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                if !SKIP.contains(&name.as_str()) {
                    todo.push(e.path());
                }
                continue;
            }
            seen += 1;
            if seen > max_files || ctx.cancel.is_set() || ctx.core.clock.mono() > deadline {
                return true;
            }
            if !f(&e, &name) {
                return false;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests;
