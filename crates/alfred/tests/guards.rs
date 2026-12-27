//! Rules of RUST_CONTRACTS.md section 1.2 that only the source text can show.
use std::path::{Path, PathBuf};

/// (path from crates/, text without the test module at its end)
fn sources() -> Vec<(String, String)> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize().unwrap();
    let (mut todo, mut found): (Vec<PathBuf>, _) = (vec![crates.clone()], vec![]);
    while let Some(dir) = todo.pop() {
        for path in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
            let name = path.strip_prefix(&crates).unwrap().to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                todo.push(path);
            } else if name.ends_with(".rs") {
                // A checkout with core.autocrlf has CRLF, and the end of the code is looked for with \n.
                found.push((name, std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n")));
            }
        }
    }
    assert!(found.len() > 100);
    found
}
fn shipped() -> impl Iterator<Item = (String, String)> {
    let tests = ["/tests/", "tests.rs", "tests_", "/testkit.rs", "/testing.rs", "/fakes.rs", "/stage.rs"];
    let all = sources()
        .into_iter()
        .filter(move |(name, _)| name.contains("/src/") && !tests.iter().any(|t| name.contains(t)));
    all.map(|(name, text)| {
        let end = ["#[cfg(test)]\nmod ", "#[cfg(all(test"].iter().filter_map(|m| text.find(m)).min();
        let code = text[..end.unwrap_or(text.len())].lines();
        let code = code.filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
        (name, code)
    })
}
/// Files other than `allowed` whose code has one of `words`.
fn using(words: &[&str], allowed: &[&str]) -> Vec<String> {
    shipped()
        .filter(|(name, _)| !allowed.contains(&name.as_str()))
        .flat_map(|(name, code)| {
            let hits = words.iter().filter(move |w| code.contains(**w));
            hits.map(move |w| format!("{name}: {w}")).collect::<Vec<_>>()
        })
        .collect()
}
const NONE: Vec<String> = vec![];

#[test]
fn one_seam_for_processes_http_and_threads() {
    assert_eq!(using(&["Command::new("], &["alfred-core/src/proc.rs"]), NONE);
    assert_eq!(using(&["reqwest::"], &["alfred-core/src/net.rs"]), NONE);
    let own_threads = [
        "alfred-audio/src/engine.rs",
        "alfred-core/src/logging.rs",
        "alfred-core/src/net.rs",
        "alfred-core/src/proc.rs",
        "alfred-core/src/time.rs",
        "alfred-music/src/oauth.rs",
        "alfred-tools-comms/src/meeting.rs",
        "alfred-vision/src/camera.rs", // the child process
        "alfred-wake/src/detector.rs",
    ];
    assert_eq!(using(&["thread::spawn(", "thread::Builder"], &own_threads), NONE);
}

#[test]
fn nothing_unfinished_and_nothing_printed() {
    assert_eq!(using(&["todo!(", "unimplemented!(", "dbg!("], &[]), NONE);
    let before_the_log = ["alfred/src/main.rs", "alfred/src/wiring.rs"]; // stderr only
    assert_eq!(using(&["println!("], &before_the_log), NONE);
}

#[test]
fn no_file_over_800_lines() {
    let long = sources().into_iter().filter(|(_, t)| t.lines().count() > 800);
    assert_eq!(long.map(|(name, _)| name).collect::<Vec<_>>(), NONE);
}

#[test]
fn tool_texts_have_no_persona_and_no_loop_phrases() {
    let mut bad = vec![];
    for (name, code) in shipped().filter(|(n, _)| n.contains("tools")) {
        let low = code.to_lowercase();
        let words: Vec<&str> = low.split(|c: char| !c.is_alphanumeric() && c != '_').collect();
        let persona = words.iter().any(|w| ["sir", "madam"].contains(w)) || low.contains("master wayne");
        let looping = ["been delivered", "briefing delivered", "call this tool again", "call the tool again"];
        if persona || looping.iter().any(|p| low.contains(p)) {
            bad.push(name);
        }
    }
    assert_eq!(bad, NONE);
}
