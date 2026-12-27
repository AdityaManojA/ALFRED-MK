//! search_documents.
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use alfred_core::logging::{looks_private, redact};
use alfred_core::text::squeeze;
use alfred_core::tool::{Args, Tool, ToolCtx, string};
use alfred_core::{Registry, Res, bail};

use crate::{s, text_of, walk};

const TEXT: &str = "txt md rst log csv tsv json xml html htm rtf tex yaml yml ini toml";
const TEXT_MAX: u64 = 2_000_000;
/// Files whose matching lines are shown, and how many lines each.
const QUOTED: usize = 5;
const QUOTES: usize = 2;
const LINE: usize = 200;

pub(crate) fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "search_documents",
            "Finds the user's files by the words written INSIDE them and shows the matching lines \
             ('what does the lease say about the deposit'). To find a file by name use \
             file_controller; to read more of a result, pass its path there.",
            run,
        )
        .param("words", string("Words the file must contain, all of them."))
        .param(
            "folder",
            string(
                "Optional folder, or 'notes' for the user's own notes, or a part of them such as \
                 'notes/context'. Default: their notes, Documents, Desktop and Downloads.",
            ),
        )
        .required(&["words"]),
    );
}

/// `line` on one line, cut to `max` characters around the first of `words`.
fn around(line: &str, words: &[String], max: usize) -> String {
    let line = squeeze(line);
    let low: Vec<char> = line.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect();
    let find = |w: &String| {
        let w: Vec<char> = w.chars().collect();
        low.windows(w.len().max(1)).position(|x| x == w)
    };
    let at = words.iter().filter_map(find).min().unwrap_or(0);
    let from = at.saturating_sub(max / 3).min(low.len().saturating_sub(max));
    let cut: String = line.chars().skip(from).take(max).collect();
    let (a, b) = (if from > 0 { "…" } else { "" }, if from + max < low.len() { "…" } else { "" });
    format!("{a}{cut}{b}")
}

/// (line number, text) of the lines that hold the most of `words`, best first.
fn best_lines(text: &str, words: &[String], secrets: &[String]) -> Vec<(usize, String)> {
    let held = |line: &str| {
        let line = line.to_lowercase();
        words.iter().filter(|w| line.contains(w.as_str())).count()
    };
    let mut found: Vec<_> =
        (1..).zip(text.lines()).map(|(n, l)| (held(l), n, l)).filter(|l| l.0 > 0).collect();
    found.sort_by_key(|(held, n, _)| (std::cmp::Reverse(*held), *n));
    // a redacted line holds ***, which looks private
    let private = |l: &str| looks_private(&redact(l, secrets));
    let shown = |l: &str| if private(l) { "(hidden)".to_owned() } else { around(l, words, LINE) };
    found.into_iter().take(QUOTES).map(|(_, n, l)| (n, shown(l))).collect()
}

fn run(a: &Args, ctx: &ToolCtx) -> Res<String> {
    let words: Vec<String> = a.str("words").to_lowercase().split_whitespace().map(Into::into).collect();
    let (folder, guard) = (a.str("folder"), &ctx.core.guard);
    let notes = guard.notes_folder(&ctx.core.config.str("notes_folder"));
    // (whether they are the user's notes, folder); notes first
    let roots: Vec<(bool, PathBuf)> = if folder.eq_ignore_ascii_case("notes") {
        let Some(notes) = notes else { bail!("No notes folder is chosen. Pick one in Settings.") };
        vec![(true, notes)]
    } else if folder.is_empty() {
        let usual = ["documents", "desktop", "downloads"].map(|d| (false, guard.resolve(d)));
        notes.into_iter().map(|n| (true, n)).chain(usual).collect()
    } else {
        vec![(false, guard.check_read(&folder)?)]
    };
    let secrets = ctx.core.config.secret_values();
    type Hit = (bool, Option<SystemTime>, String, Vec<(usize, String)>);
    let (mut cut, mut hits) = (false, Vec::<Hit>::new());
    // shortcut: plain-text formats only, not PDF or Word; add extraction if users miss it.
    for (in_notes, root) in &roots {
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
            // the notes may lie inside Documents
            if guard.is_own_data(&path) || hits.iter().any(|h| h.2 == text_of(&e.path())) {
                return true;
            }
            let Ok(raw) = std::fs::read(&path) else { return true };
            let text = String::from_utf8_lossy(&raw);
            let low = text.to_lowercase();
            if words.iter().all(|w| low.contains(w.as_str())) {
                let lines = best_lines(&text, &words, &secrets);
                hits.push((*in_notes, meta.modified().ok(), text_of(&e.path()), lines));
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
    let mut listed = vec![];
    for (i, (_, _, path, lines)) in hits.into_iter().take(10).enumerate() {
        listed.push(path);
        if i < QUOTED {
            listed.extend(lines.into_iter().map(|(n, line)| format!("  line {n}: {line}")));
        }
    }
    let text = format!("{n} file{} mention {said}. Newest first:\n{}{early}", s(n), listed.join("\n"));
    ctx.show(&format!("Files containing {said}"), &text);
    Ok(text)
}
