//! game_updater (Steam only).
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use alfred_core::net::quote;
use alfred_core::tool::{boolean, integer, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx};
use regex::Regex;

use crate::processes::parse_action;

const STEAM_HOMES: &[&str] = &["Library/Application Support/Steam", ".steam/steam", ".local/share/Steam"];
const NO_GAMES: &str = "Only Steam is supported, and scheduled updates and auto-shutdown are not.";
const ACTIONS: &[(&str, &str)] = &[
    ("update", "update"),
    ("install", "install"),
    ("download", "install"),
    ("list", "list"),
    ("list_games", "list"),
    ("download_status", "status"),
    ("status", "status"),
    ("open", "open"),
    ("launch", "open"),
    ("play", "open"),
    ("schedule", "no"),
    ("cancel_schedule", "no"),
    ("schedule_status", "no"),
];

struct Game {
    id: String,
    name: String,
    state: &'static str,
    percent: Option<u64>,
}

/// Every match of a two-group pattern.
fn pairs(pattern: &str, text: &str) -> Vec<(String, String)> {
    let Ok(re) = Regex::new(pattern) else { return vec![] };
    re.captures_iter(text).map(|c| (c[1].to_owned(), c[2].to_owned())).collect()
}

/// Flat "key" "value" pairs of a Steam manifest; the first occurrence of a key wins.
fn parse_acf(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (key, value) in pairs(r#""([^"]+)"[ \t]+"([^"]*)""#, text) {
        out.entry(key.to_lowercase()).or_insert(value);
    }
    out
}

fn read(path: &Path) -> String {
    std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

/// Where Steam keeps its files, whether it is installed or not.
fn steam_roots(home: &Path) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = STEAM_HOMES.iter().map(|h| home.join(h)).collect();
    if cfg!(target_os = "windows") {
        for var in ["ProgramFiles(x86)", "ProgramFiles"] {
            roots.extend(std::env::var_os(var).map(|v| PathBuf::from(v).join("Steam")));
        }
    }
    roots
}

/// Installed games from every local library, or None when Steam is not installed.
fn steam_games(home: &Path) -> Option<Vec<Game>> {
    let mut roots = steam_roots(home);
    roots.retain(|r| r.join("steamapps").is_dir());
    if roots.is_empty() {
        return None;
    }
    let real = |p: PathBuf| p.canonicalize().unwrap_or(p);
    let mut libs: BTreeSet<PathBuf> = roots.iter().cloned().map(real).collect();
    for root in &roots {
        let vdf = read(&root.join("steamapps/libraryfolders.vdf"));
        for (_, extra) in pairs(r#""(path)"\s+"([^"]+)""#, &vdf) {
            libs.insert(real(extra.replace("\\\\", "\\").into()));
        }
    }
    let mut games = BTreeMap::new();
    for lib in libs {
        let Ok(entries) = std::fs::read_dir(lib.join("steamapps")) else { continue };
        let mut manifests: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.starts_with("appmanifest_") && n.ends_with(".acf")
            })
            .map(|e| e.path())
            .collect();
        manifests.sort();
        for manifest in manifests {
            let m = parse_acf(&read(&manifest));
            let (Some(id), Some(name)) = (m.get("appid"), m.get("name")) else { continue };
            if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) || name.is_empty() {
                continue;
            }
            let num = |k: &str| m.get(k).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let (flags, todo, done) = (num("stateflags"), num("bytestodownload"), num("bytesdownloaded"));
            // StateFlags bits: 4 installed, 2 update required, 1024 update started,
            // 1048576 downloading
            let state = if flags & (1024 | 1_048_576) != 0 {
                "downloading"
            } else if flags == 4 {
                "ready"
            } else {
                "pending"
            };
            let percent = (todo != 0).then(|| (100.0 * done as f64 / todo as f64).round() as u64);
            games.insert(id.clone(), Game { id: id.clone(), name: name.clone(), state, percent });
        }
    }
    let mut games: Vec<Game> = games.into_values().collect();
    games.sort_by_key(|g| g.name.to_lowercase());
    Some(games)
}

fn names<'a>(games: impl IntoIterator<Item = &'a Game>) -> String {
    games.into_iter().map(|g| g.name.as_str()).collect::<Vec<_>>().join(", ")
}

fn game_updater(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = parse_action(args, ACTIONS, "update")?;
    if action == "no" || args.str("platform").to_lowercase() == "epic" {
        return Ok(NO_GAMES.into());
    }
    let open = |url: String| ctx.platform.open_url(&url, "");
    let (wanted, app_id) = (args.str("game_name"), args.str("app_id"));
    if action == "install" && !app_id.is_empty() {
        if !app_id.bytes().all(|b| b.is_ascii_digit()) {
            return Ok("A Steam app id is a number.".into());
        }
        open(format!("steam://install/{app_id}"))?;
        return Ok(format!("Steam is opening the install window for app {app_id}."));
    }
    let games = steam_games(ctx.core.paths.user_home());
    if games.is_none() && !(action == "install" && !wanted.is_empty()) {
        return Ok("I could not find a Steam library on this computer.".into());
    }
    let games = games.unwrap_or_default();
    let needle = wanted.to_lowercase();
    let matches: Vec<&Game> =
        games.iter().filter(|g| !needle.is_empty() && g.name.to_lowercase().contains(&needle)).collect();
    let game = matches.iter().find(|g| g.name.to_lowercase() == needle).or_else(|| matches.first()).copied();
    if action == "list" {
        return Ok(if games.is_empty() {
            "No Steam games are installed.".into()
        } else {
            format!("{} Steam games installed: {}.", games.len(), names(&games))
        });
    }
    if action == "status" {
        let busy: Vec<String> = games
            .iter()
            .filter(|g| g.state == "downloading")
            .map(|g| match g.percent {
                Some(p) => format!("{} at {p} percent", g.name),
                None => g.name.clone(),
            })
            .collect();
        let waiting = names(games.iter().filter(|g| g.state == "pending"));
        let ready = games.iter().filter(|g| g.state == "ready").count();
        let mut out = if busy.is_empty() {
            "Nothing is downloading.".to_owned()
        } else {
            format!("Downloading: {}.", busy.join(", "))
        };
        if !waiting.is_empty() {
            out += &format!(" Update waiting: {waiting}.");
        }
        return Ok(format!("{out} {ready} of {} games are up to date.", games.len()));
    }
    if !wanted.is_empty() && game.is_none() {
        if action != "install" {
            return Ok(format!("{wanted} is not in the Steam library."));
        }
        let term = quote(&wanted);
        open(format!("steam://openurl/https://store.steampowered.com/search/?term={term}"))?;
        return Ok(format!("I do not know the Steam id of {wanted}, so I opened the store search for it."));
    }
    let note = if args.bool("shutdown_when_done", false) {
        " Auto-shutdown is not supported, so the computer stays on."
    } else {
        ""
    };
    let Some(game) = game else {
        if action != "update" {
            return Ok("Which game do you mean?".into());
        }
        let todo: Vec<&Game> = games.iter().filter(|g| g.state == "pending").collect();
        for g in &todo {
            open(format!("steam://update/{}", g.id))?;
        }
        return Ok(if todo.is_empty() {
            format!("All {} Steam games are up to date or already downloading.{note}", games.len())
        } else {
            format!("Asked Steam to update {}.{note}", names(todo))
        });
    };
    let (verb, said) = match action {
        "update" => ("update", "Asked Steam to update"),
        "install" => ("install", "Steam is opening the install window for"),
        _ => ("rungameid", "Starting"),
    };
    open(format!("steam://{verb}/{}", game.id))?;
    Ok(format!("{said} {}.{note}", game.name))
}

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "game_updater",
            "Steam games: list installed games, install, update or open one, and report download \
             status. Use for any Steam request instead of the browser. Epic Games, scheduled \
             updates and auto-shutdown are not supported.",
            game_updater,
        )
        .param(
            "action",
            string(
                "update | install | list | download_status | open | schedule | cancel_schedule | \
                 schedule_status",
            ),
        )
        .param("platform", string("steam (epic is not supported)"))
        .param("game_name", string("Game name; a partial name is enough"))
        .param("app_id", string("Steam app id, for install"))
        .param("hour", integer("Unused; scheduling is not supported"))
        .param("minute", integer("Unused; scheduling is not supported"))
        .param("shutdown_when_done", boolean("Unused; auto-shutdown is not supported"))
        .needs("Steam", |core, _| {
            // on a Mac also one that was never opened
            let app = cfg!(target_os = "macos") && Path::new("/Applications/Steam.app").exists();
            app || steam_roots(core.paths.user_home()).iter().any(|r| r.is_dir())
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::testkit::TestBed;
    use alfred_core::{AlfredError, Value, json};

    fn manifest(dir: &Path, id: u32, name: &str, flags: u32, todo: u32, done: u32) {
        let text = format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\t\"{id}\"\n\t\"name\"\t\t\"{name}\"\n\t\"StateFlags\"\t\t\"{flags}\"\n\
             \t\"BytesToDownload\"\t\t\"{todo}\"\n\t\"BytesDownloaded\"\t\t\"{done}\"\n\t\"UserConfig\"\n\t{{\n\
             \t\t\"name\"\t\t\"shadowed\"\n\t}}\n}}\n"
        );
        std::fs::write(dir.join(format!("appmanifest_{id}.acf")), text).unwrap();
    }

    fn steam() -> TestBed {
        let bed = TestBed::with(register);
        let main = bed.core.paths.user_home().join("Library/Application Support/Steam/steamapps");
        let extra = bed.dir.join("disk2/steamapps");
        std::fs::create_dir_all(&main).unwrap();
        std::fs::create_dir_all(&extra).unwrap();
        // Steam escapes the backslashes of a Windows path
        let disk2 = bed.dir.join("disk2").to_string_lossy().replace('\\', "\\\\");
        let vdf = format!("\"libraryfolders\"\n{{\n\t\"path\"\t\t\"{disk2}\"\n}}\n");
        std::fs::write(main.join("libraryfolders.vdf"), vdf).unwrap();
        manifest(&main, 570, "Dota 2", 4, 0, 0);
        manifest(&main, 730, "Counter-Strike 2", 1026, 200, 50);
        manifest(&extra, 1145360, "Hades", 6, 0, 0);
        bed
    }

    fn call(bed: &TestBed, args: Value) -> String {
        bed.call("game_updater", args)
    }

    #[test]
    fn lists_and_reports() {
        let bed = steam();
        assert_eq!(
            call(&bed, json!({"action": "list"})),
            "3 Steam games installed: Counter-Strike 2, Dota 2, Hades."
        );
        assert_eq!(
            call(&bed, json!({"action": "download_status"})),
            "Downloading: Counter-Strike 2 at 25 percent. Update waiting: Hades. 1 of 3 games are up to date."
        );
    }

    #[test]
    fn opens_steam_addresses() {
        let bed = steam();
        let last = || bed.platform.called().pop().unwrap();
        assert_eq!(call(&bed, json!({"game_name": "hades"})), "Asked Steam to update Hades.");
        assert_eq!(last(), "open_url steam://update/1145360");
        assert_eq!(call(&bed, json!({"action": "open", "game_name": "dota"})), "Starting Dota 2.");
        assert_eq!(last(), "open_url steam://rungameid/570");
        call(&bed, json!({"action": "install", "app_id": "440"}));
        assert_eq!(last(), "open_url steam://install/440");
        call(&bed, json!({"action": "install", "game_name": "Dota 2"}));
        assert_eq!(last(), "open_url steam://install/570");
        assert!(call(&bed, json!({"action": "install", "game_name": "Half Life"})).contains("store search"));
        assert_eq!(
            last(),
            "open_url steam://openurl/https://store.steampowered.com/search/?term=Half%20Life"
        );
        assert_eq!(
            call(&bed, json!({"action": "update", "shutdown_when_done": true})),
            "Asked Steam to update Hades. Auto-shutdown is not supported, so the computer stays on."
        );
        assert_eq!(
            call(&bed, json!({"action": "open", "game_name": "Portal"})),
            "Portal is not in the Steam library."
        );
        assert_eq!(call(&bed, json!({"action": "install", "app_id": "4;rm"})), "A Steam app id is a number.");
    }

    #[test]
    fn no_steam_epic_and_scheduling() {
        let bed = TestBed::with(register);
        assert_eq!(
            call(&bed, json!({"action": "list"})),
            "I could not find a Steam library on this computer."
        );
        for args in [
            json!({"platform": "epic"}),
            json!({"action": "schedule", "hour": 3}),
            json!({"action": "cancel_schedule"}),
            json!({"action": "schedule_status"}),
        ] {
            assert_eq!(call(&bed, args), NO_GAMES);
        }
        *bed.platform.fail.lock() = Some(AlfredError::user("I could not open the browser."));
        assert_eq!(
            call(&bed, json!({"action": "install", "app_id": "440"})),
            "I could not open the browser."
        );
    }
}
