//! storage_report.
use std::collections::BTreeMap;
use std::path::Path;

use alfred_core::tool::{Args, Tool, ToolCtx, string};
use alfred_core::{Registry, Res, bail};

use crate::{existing, name_of, s, size, walk};

pub(crate) fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "storage_report",
            "Shows free disk space and the biggest folders and files in a folder: 'what is \
             filling my disk', 'what is big in Downloads'. Deletes nothing; never delete from its \
             list without the user naming the files.",
            run,
        )
        .param("folder", string("downloads (default), desktop, documents, pictures, videos, home or a path."))
        .once_per_request(),
    );
}

pub(crate) fn disk(ctx: &ToolCtx, p: &Path) -> String {
    let p = if p.exists() { p } else { ctx.core.paths.user_home() };
    // Windows may write C:\ as \\?\C:\, which does not start with the mount point C:\
    let text = p.to_string_lossy();
    let p = Path::new(text.strip_prefix(r"\\?\").unwrap_or(&text));
    let disks = sysinfo::Disks::new_with_refreshed_list().ok();
    let found = disks
        .iter()
        .flat_map(|d| d.iter())
        .filter(|d| p.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len());
    match found {
        Some(d) if d.total_space() > 0 => {
            let (total, free) = (d.total_space(), d.available_space());
            let used = total.saturating_sub(free) as f64 / total as f64 * 100.0;
            format!("{} free of {}, {used:.0}% used.", size(free), size(total))
        }
        _ => "I could not read the free space.".into(),
    }
}

fn run(a: &Args, ctx: &ToolCtx) -> Res<String> {
    let said = a.str("folder");
    let asked = if said.is_empty() { "downloads" } else { &said };
    let root = existing(ctx.core.guard.check_read(asked)?)?;
    let folder = name_of(&root);
    if !root.is_dir() {
        bail!("{folder} is not a folder.");
    }
    let (mut total, mut count) = (0u64, 0usize);
    let mut folders: BTreeMap<String, u64> = BTreeMap::new();
    let mut files: Vec<(u64, String)> = Vec::new();
    let cut = walk(ctx, &root, 20.0, 200_000, |e, _| {
        let Ok(meta) = e.metadata() else { return true };
        total += meta.len();
        count += 1;
        let path = e.path();
        let rel = path.strip_prefix(&root).unwrap_or(&path);
        let mut parts = rel.components();
        if let (Some(top), Some(_)) = (parts.next(), parts.next()) {
            *folders.entry(top.as_os_str().to_string_lossy().into_owned()).or_default() += meta.len();
        }
        files.push((meta.len(), rel.to_string_lossy().into_owned()));
        true
    });
    let mut lines = vec![
        format!("Disk: {}", disk(ctx, &root)),
        format!("{folder} holds {} in {count} file{}.", size(total), s(count)),
    ];
    let top = |all: Vec<(u64, String)>| {
        let mut all = all;
        all.sort_by(|a, b| b.cmp(a));
        let five: Vec<String> =
            all.iter().take(5).map(|(n, name)| format!("{name} ({})", size(*n))).collect();
        five.join(", ")
    };
    if !folders.is_empty() {
        let big = folders.into_iter().map(|(name, n)| (n, name)).collect();
        lines.push(format!("Biggest folders: {}.", top(big)));
    }
    if !files.is_empty() {
        lines.push(format!("Biggest files: {}.", top(files)));
    }
    if cut {
        lines.push("I stopped early, so the real totals are higher.".into());
    }
    let text = lines.join("\n");
    ctx.show("Storage", &text);
    Ok(text)
}
