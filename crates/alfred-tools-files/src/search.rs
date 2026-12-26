//! search_documents.
use std::path::Path;

use alfred_core::tool::{Args, Tool, ToolCtx, string};
use alfred_core::{Registry, Res};

use crate::{s, text_of, walk};

const TEXT: &str = "txt md rst log csv tsv json xml html htm rtf tex yaml yml ini toml";
const TEXT_MAX: u64 = 2_000_000;

pub(crate) fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "search_documents",
            "Finds the user's files by the words written INSIDE them ('which document mentions \
             the deposit'). To find a file by name use file_controller; to open a result, pass \
             its path there.",
            run,
        )
        .param("words", string("Words the file must contain, all of them."))
        .param("folder", string("Optional folder. Default: Documents, Desktop and Downloads."))
        .required(&["words"]),
    );
}

fn run(a: &Args, ctx: &ToolCtx) -> Res<String> {
    let words: Vec<String> = a.str("words").to_lowercase().split_whitespace().map(Into::into).collect();
    let (folder, guard) = (a.str("folder"), &ctx.core.guard);
    let roots = if folder.is_empty() {
        ["documents", "desktop", "downloads"].iter().map(|d| guard.resolve(d)).collect()
    } else {
        vec![guard.check_read(&folder)?]
    };
    let (mut cut, mut hits) = (false, Vec::new());
    // shortcut: plain-text formats only, not PDF or Word; add extraction if users miss it.
    for root in &roots {
        cut |= walk(ctx, root, 15.0 / roots.len() as f64, 20_000, |e, name| {
            let ext = Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase());
            if !ext.is_some_and(|x| TEXT.split(' ').any(|t| t == x)) {
                return true;
            }
            let Ok(meta) = e.metadata() else { return true };
            if !meta.is_file() || meta.len() > TEXT_MAX {
                return true;
            }
            let Ok(path) = guard.check_read(&text_of(&e.path())) else { return true };
            let Ok(raw) = std::fs::read(&path) else { return true };
            let text = String::from_utf8_lossy(&raw).to_lowercase();
            if words.iter().all(|w| text.contains(w.as_str())) {
                hits.push((meta.modified().ok(), text_of(&e.path())));
            }
            true
        });
    }
    let early = if cut { " I ran out of time before reading everything." } else { "" };
    let said = words.join(" ");
    if hits.is_empty() {
        return Ok(format!("No text file mentions {said}.{early}"));
    }
    let n = hits.len();
    hits.sort_by(|a, b| b.cmp(a));
    let newest: Vec<String> = hits.into_iter().take(10).map(|h| h.1).collect();
    let text = format!("{n} file{} mention {said}. Newest first:\n{}{early}", s(n), newest.join("\n"));
    ctx.show(&format!("Files containing {said}"), &text);
    Ok(text)
}
