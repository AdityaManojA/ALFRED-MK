//! Skills: how-to notes, one folder each with a SKILL.md, under ~/.alfred/skills. Text only: nothing
//! here runs anything, and a note changes nothing about what has to be confirmed on screen.
use std::io::Read;
use std::path::PathBuf;

use crate::marks::plain_line;
use crate::paths::Paths;
use crate::store::atomic_write;
use crate::{AlfredError, Res, bail};

const FILE: &str = "SKILL.md";
/// Longer files are read up to here.
const MAX_BYTES: u64 = 64 * 1024;
/// What a tool answer has room for.
pub const MAX_STEPS: usize = 3500;
const MAX_ABOUT: usize = 200;
/// Of the system prompt.
const MAX_BLOCK: usize = 1200;

#[derive(Debug, Clone, PartialEq)]
pub struct Skill {
    pub name: String,
    /// What it is for, in one line.
    pub about: String,
    pub steps: String,
    pub file: PathBuf,
}

pub fn folder(paths: &Paths) -> PathBuf {
    paths.home_root().join("skills")
}

/// "Weekly report!" -> "weekly-report". Also the folder name, so it never holds a path.
fn slug(name: &str) -> String {
    let words = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
    words.collect::<Vec<_>>().join("-").to_lowercase().chars().take(60).collect()
}

/// The head between two "---" lines gives name and description; the rest is the how-to.
fn parse(text: &str, folder: &str) -> (String, String, String) {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let head = text.strip_prefix("---\n").and_then(|t| t.split_once("\n---"));
    let (head, body) = head.unwrap_or(("", &text));
    let body = if head.is_empty() { body } else { body.split_once('\n').map_or("", |b| b.1) };
    let (mut name, mut about, mut last) = (String::new(), String::new(), "");
    for line in head.lines() {
        let value = if line.starts_with([' ', '\t']) {
            line // goes on with the key above
        } else {
            let (key, value) = line.split_once(':').unwrap_or(("", ""));
            last = key.trim();
            value
        };
        let value = value.trim().trim_matches(['"', '\'']);
        let to = match last {
            "name" => &mut name,
            "description" => &mut about,
            _ => continue,
        };
        if !matches!(value, "" | ">" | "|" | ">-" | "|-") {
            *to = format!("{to} {value}");
        }
    }
    if name.trim().is_empty() {
        name = folder.replace(['-', '_'], " ");
    }
    if about.is_empty() {
        about = body.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim_start_matches('#').into();
    }
    (plain_line(&name, 60), plain_line(&about, MAX_ABOUT), body.trim().to_owned())
}

/// Every readable skill, by name.
pub fn list(paths: &Paths) -> Vec<Skill> {
    let Ok(folders) = std::fs::read_dir(folder(paths)) else { return vec![] };
    let read = |dir: std::fs::DirEntry| {
        let file = dir.path().join(FILE);
        let mut raw = vec![];
        std::fs::File::open(&file).ok()?.take(MAX_BYTES).read_to_end(&mut raw).ok()?;
        let (name, about, steps) = parse(&String::from_utf8_lossy(&raw), &dir.file_name().to_string_lossy());
        Some(Skill { name, about, steps, file })
    };
    let mut all: Vec<Skill> = folders.flatten().filter_map(read).collect();
    all.sort_by_key(|s| s.name.to_lowercase());
    all
}

/// By its name or the name of its folder.
pub fn find(paths: &Paths, name: &str) -> Option<Skill> {
    let want = slug(name);
    let folder = |s: &Skill| s.file.parent().and_then(|p| p.file_name()).map(|n| slug(&n.to_string_lossy()));
    list(paths).into_iter().find(|s| slug(&s.name) == want || folder(s).as_deref() == Some(&*want))
}

/// Writes a new skill, or a new text for the one with this name.
pub fn save(paths: &Paths, name: &str, about: &str, steps: &str) -> Res<()> {
    let (name, about, key) = (plain_line(name, 60), plain_line(about, MAX_ABOUT), slug(name));
    if key.is_empty() {
        bail!("What should the skill be called?");
    }
    let file = find(paths, &name).map_or_else(|| folder(paths).join(key).join(FILE), |s| s.file);
    let text = format!("---\nname: {name}\ndescription: {about}\n---\n\n{}\n", steps.trim());
    atomic_write(&file, text.as_bytes()).map_err(|e| {
        log::warn!("skills.not_saved {e}");
        AlfredError::user("I could not write to the skills folder.")
    })
}

/// Names and purposes for the system prompt; empty without skills.
pub fn prompt_block(paths: &Paths) -> String {
    let (all, mut lines) = (list(paths), String::new());
    for s in &all {
        let line = format!("- {}: {}\n", s.name, s.about);
        if lines.chars().count() + line.chars().count() > MAX_BLOCK {
            lines += "- There are more: list them.\n";
            break;
        }
        lines += &line;
    }
    if lines.is_empty() {
        return lines;
    }
    format!(
        "\n[SKILLS — the user's own how-to notes. Before a job that one of them fits, load it and follow it]\n{lines}"
    )
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::testkit::TestBed;

    #[test]
    fn a_saved_skill_is_listed_found_and_replaced() {
        let bed = TestBed::new();
        let paths = &bed.core.paths;
        assert!(list(paths).is_empty() && prompt_block(paths).is_empty());
        save(paths, "../Weekly Report!", "The numbers\nof the week", "1. Open the sheet.").unwrap();
        let file = folder(paths).join("weekly-report/SKILL.md");
        let skill = find(paths, "weekly report").unwrap();
        assert_eq!((&skill.file, &*skill.about), (&file, "The numbers of the week"));
        save(paths, "weekly-report", "New", "2. Close it.").unwrap();
        let all = list(paths);
        assert_eq!((all.len(), &*all[0].steps, &*all[0].about), (1, "2. Close it.", "New"));
        assert!(save(paths, "../..", "x", "y").is_err());
    }

    #[test]
    fn files_of_other_people_are_read() {
        let head =
            "---\nname: \"PDF forms\"\ndescription: >-\n  Fills in\n  a form.\nlicense: MIT\n---\n# Do it\n";
        let own = |n: &str, a: &str, s: &str| (n.to_owned(), a.to_owned(), s.to_owned());
        assert_eq!(parse(head, "x"), own("PDF forms", "Fills in a form.", "# Do it"));
        assert_eq!(parse("# Make tea\nBoil.", "make-tea"), own("make tea", "Make tea", "# Make tea\nBoil."));
        assert_eq!(parse("", "empty"), own("empty", "", ""));
    }

    #[test]
    fn many_skills_do_not_flood_the_prompt() {
        let bed = TestBed::new();
        for i in 0..40 {
            save(&bed.core.paths, &format!("skill {i}"), &"word ".repeat(100), "x").unwrap();
        }
        let block = prompt_block(&bed.core.paths);
        assert!(block.chars().count() < MAX_BLOCK + 200 && block.contains("There are more"), "{block}");
    }
}
