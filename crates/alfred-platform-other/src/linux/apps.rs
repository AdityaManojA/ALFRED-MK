//! The apps of the start menu: names, and the ids that gtk-launch starts them by.
use std::collections::HashSet;
use std::path::PathBuf;

pub struct App {
    pub id: String,
    pub name: String,
    /// Name in other languages, GenericName ("Web Browser") and the id.
    others: Vec<String>,
}

/// None: not an app, or one that the menu does not show.
fn parse(id: &str, text: &str) -> Option<App> {
    let mut app = App { id: id.to_owned(), name: String::new(), others: vec![id.to_owned()] };
    let entry = text.lines().map(str::trim).skip_while(|l| *l != "[Desktop Entry]").skip(1);
    for (key, value) in entry.take_while(|l| !l.starts_with('[')).filter_map(|l| l.split_once('=')) {
        let (key, value) = (key.trim(), value.trim());
        match key {
            "Name" => app.name = value.to_owned(),
            "Type" if value != "Application" => return None,
            "NoDisplay" | "Hidden" if value == "true" => return None,
            _ if key == "GenericName" || key.starts_with("Name[") || key.starts_with("GenericName[") => {
                app.others.push(value.to_owned())
            }
            _ => {}
        }
    }
    (!app.name.is_empty()).then_some(app)
}
/// 0 is the best; None: another app.
fn rank(app: &App, want: &str) -> Option<u8> {
    let low = |t: &str| t.to_lowercase();
    if low(&app.name) == want {
        return Some(0);
    }
    if app.others.iter().any(|o| low(o) == want) {
        return Some(1);
    }
    let name = low(&app.name);
    let has = |word: &str| name.split(|c: char| !c.is_alphanumeric()).any(|w| w == word);
    let mut words = want.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).peekable();
    (words.peek().is_some() && words.all(has)).then_some(2)
}

/// The app the user means by `want`. `dirs` as in XDG_DATA_DIRS: the first one that has an id counts.
pub fn find(dirs: &[PathBuf], want: &str) -> Option<App> {
    let want = want.to_lowercase();
    let (mut seen, mut best) = (HashSet::new(), None);
    // shortcut: folders inside applications/ are not looked in, do that when an app is missed for it
    for file in dirs.iter().filter_map(|d| d.join("applications").read_dir().ok()).flatten().flatten() {
        let name = file.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".desktop").filter(|id| seen.insert(id.to_string())) else {
            continue;
        };
        let Some(app) = std::fs::read_to_string(file.path()).ok().and_then(|t| parse(id, &t)) else {
            continue;
        };
        let Some(rank) = rank(&app, &want) else { continue };
        let order = (rank, app.name.len());
        if best.as_ref().is_none_or(|(o, _)| order < *o) {
            best = Some((order, app));
        }
    }
    best.map(|(_, app)| app)
}
/// "org.kde.dolphin", as a window names its app, is "Dolphin"; without a place in the menu, as the panel, it is the
/// last part of the id.
pub fn label(dirs: &[PathBuf], id: &str) -> String {
    let file =
        |d: &PathBuf| std::fs::read_to_string(d.join("applications").join(format!("{id}.desktop"))).ok();
    let known = dirs.iter().filter(|_| !id.contains('/')).find_map(file).and_then(|t| parse(id, &t));
    known.map_or_else(|| id.rsplit('.').next().unwrap_or(id).to_owned(), |app| app.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_are_named_as_in_the_menu() {
        let tmp = std::env::temp_dir().join(format!("alfred-apps-{}", std::process::id()));
        let dir = tmp.join("applications");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("google-chrome.desktop"), "[Desktop Entry]\nName=Google Chrome\n").unwrap();
        std::fs::write(
            dir.join("org.kde.krunner.desktop"),
            "[Desktop Entry]\nName=KRunner\nNoDisplay=true\n",
        )
        .unwrap();
        let names = ["google-chrome", "org.kde.krunner", "org.kde.dolphin", "../x"]
            .map(|id| label(&[tmp.clone()], id));
        std::fs::remove_dir_all(&tmp).unwrap();
        assert_eq!(names, ["Google Chrome", "krunner", "dolphin", "/x"]);
    }
}
