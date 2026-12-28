use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use alfred_core::bus::{Event, EventKind};
use alfred_core::proc::{Cmd, Proc, ProcResult};
use alfred_core::services::{Ask, Llm, Services};
use alfred_core::testkit::{TestBed, assert_matches_legacy, rt};
use alfred_core::tool::ToolCtx;
use parking_lot::Mutex;
use serde_json::{Value, json};

use crate::TRASH;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n000000000000";

struct Env {
    bed: TestBed,
    home: PathBuf,
}
fn env() -> Env {
    let bed = TestBed::with(super::register);
    let home = bed.dir.join("home");
    for d in ["Desktop", "Documents", "Downloads"] {
        std::fs::create_dir_all(home.join(d)).unwrap();
    }
    Env { bed, home }
}
impl Env {
    fn files(&self, args: Value) -> String {
        self.bed.call("file_controller", args)
    }
    fn desk_tool(&self, args: Value) -> String {
        self.bed.call("desktop_control", args)
    }
    fn process(&self, args: Value) -> String {
        self.bed.call("file_processor", args)
    }
    fn undo(&self) -> String {
        self.bed.core.store.undo()
    }
    fn desk(&self, name: &str) -> PathBuf {
        self.home.join("Desktop").join(name)
    }
    fn put(&self, rel: &str, body: impl AsRef<[u8]>) -> PathBuf {
        let p = self.home.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
        p
    }
    fn called(&self, what: &str, p: &Path) -> bool {
        self.bed.platform.called().contains(&format!("{what} {}", p.display()))
    }
    fn shown(&self) -> String {
        match self.bed.seen(EventKind::ShowContent).pop() {
            Some(Event::ShowContent { title, .. }) => title,
            _ => String::new(),
        }
    }
}

#[test]
fn install_registers_every_tool_with_its_legacy_schema() {
    let mut bed = TestBed::new();
    bed.install(rt(), super::install).unwrap();
    assert_eq!(
        bed.registry.names(),
        ["desktop_control", "file_controller", "file_processor", "search_documents", "storage_report"]
    );
    assert_matches_legacy(&bed.registry, &bed.registry.names());
    assert!(bed.registry.get("storage_report").unwrap().once_per_request);
}

#[test]
fn open_reveal_list_info_read() {
    let e = env();
    let note = e.put("Downloads/note.txt", "hello there");
    std::fs::create_dir(e.desk("sub")).unwrap();
    assert_eq!(e.files(json!({"action": "open", "name": "note.txt"})), "Opened note.txt.");
    assert!(e.called("open_path", &note));
    e.files(json!({"action": "explore", "path": "downloads/note.txt"}));
    assert!(e.called("reveal", &note));
    let listing = e.files(json!({"action": "list", "path": "downloads"}));
    assert!(listing.contains("note.txt (11 bytes)") && e.shown() == "Downloads");
    assert!(e.files(json!({"action": "info", "path": note})).contains("a .txt file, 11 bytes"));
    let read = json!({"action": "read", "path": "downloads", "name": "note.txt"});
    assert_eq!(e.files(read), "hello there");
    std::fs::write(&note, "x".repeat(9000)).unwrap();
    let capped = e.files(json!({"action": "read", "path": note}));
    assert!(capped.ends_with("(The file continues.)") && capped.len() < 4000);
    assert_eq!(e.files(json!({"action": "open", "name": "nope.txt"})), "I cannot find nope.txt.");
}

#[test]
fn delete_goes_to_the_trash_and_never_unlinks() {
    let e = env();
    let doomed = e.put("Desktop/old.txt", "x");
    let out = e.files(json!({"action": "delete", "name": "old.txt"}));
    assert_eq!(out, format!("Moved old.txt to the {TRASH}."));
    assert!(e.called("trash", &doomed) && doomed.exists());
    assert!(e.undo().contains(TRASH));
    *e.bed.platform.fail.lock() = Some(alfred_core::AlfredError::user("I could not move that to the Trash."));
    let out = e.files(json!({"action": "delete", "name": "old.txt"}));
    assert_eq!(out, "I could not move that to the Trash.");
    assert!(e.bed.core.store.undo_labels().is_empty());
}

#[test]
fn protected_roots_secrets_and_escapes_are_refused() {
    let e = env();
    for path in ["desktop", "home", "documents", "downloads"] {
        for args in [
            json!({"action": "delete", "path": path}),
            json!({"action": "move", "path": path, "destination": "documents/x"}),
            json!({"action": "rename", "path": path, "new_name": "x"}),
        ] {
            let out = e.files(args);
            assert!(out.contains("protected folder") || out.contains("inside itself"), "{out}");
        }
    }
    let no_write = "I am not allowed to write there.";
    let outside = e.bed.dir.join("elsewhere.txt");
    e.put("Desktop/a.txt", "a");
    for args in [
        json!({"action": "write", "path": outside, "content": "x"}),
        json!({"action": "create_file", "name": "../../elsewhere.txt", "content": "x"}),
        json!({"action": "create_folder", "path": "/tmp/alfred-nope"}),
        json!({"action": "copy", "name": "a.txt", "destination": "desktop/../../out.txt"}),
        json!({"action": "move", "name": "a.txt", "destination": "/tmp/alfred-out.txt"}),
    ] {
        assert_eq!(e.files(args), no_write);
    }
    assert!(!outside.exists() && e.desk("a.txt").exists());

    let keys = e.put("Documents/api_keys.json", "{}");
    let ssh = e.put(".ssh/id", "KEY");
    let secrets = e.put(".alfred/secrets.env", "KEY=1");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&ssh, e.desk("link")).unwrap();
    for target in [keys, ssh, secrets].into_iter().chain(cfg!(unix).then(|| e.desk("link"))) {
        for action in ["read", "open", "copy", "delete"] {
            let args = json!({"action": action, "path": target, "destination": "desktop"});
            assert_eq!(e.files(args), "I am not allowed to open that.", "{action} {target:?}");
        }
    }
    assert_eq!(e.process(json!({"file_path": "~/.ssh/id"})), "I am not allowed to open that.");
    // a link out of the home folder is not a way out
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&e.bed.dir, e.desk("out")).unwrap();
        let args = json!({"action": "write", "path": "desktop/out/x.txt", "content": "x"});
        assert_eq!(e.files(args), no_write);
    }
    assert!(e.bed.platform.called().is_empty());
}

#[cfg(unix)]
#[test]
fn a_folder_copy_leaves_secrets_behind() {
    let e = env();
    e.put("Documents/proj/a.txt", "a");
    e.put("Documents/proj/api_keys.json", "{}");
    std::os::unix::fs::symlink("/etc", e.home.join("Documents/proj/etc")).unwrap();
    let args = json!({"action": "copy", "path": "documents/proj", "destination": "desktop"});
    assert_eq!(e.files(args), "Copied proj to Desktop.");
    assert!(e.desk("proj/a.txt").exists() && !e.desk("proj/api_keys.json").exists());
    assert!(e.desk("proj/etc").is_symlink());
}

#[cfg(target_os = "macos")]
#[test]
fn a_folder_never_goes_inside_itself_however_it_is_spelled() {
    let e = env();
    e.put("Documents/proj/a.txt", "a");
    for action in ["copy", "move"] {
        let args = json!({"action": action, "path": "documents/proj", "destination": "documents/PROJ/in"});
        assert_eq!(e.files(args), "I cannot put a folder inside itself.", "{action}");
    }
    assert!(!e.home.join("Documents/proj/in").exists());
}

#[cfg(unix)]
#[test]
fn a_copy_that_fails_half_way_can_be_undone_and_a_pipe_is_not_written() {
    use std::os::unix::fs::PermissionsExt;
    let e = env();
    let locked = e.put("Documents/proj/z.txt", "z");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    // root, as in a CI container, reads it all the same
    if std::fs::read(&locked).is_err() {
        let args = json!({"action": "copy", "path": "documents/proj", "destination": "desktop"});
        assert!(e.files(args).starts_with("Tool 'file_controller' failed"));
        assert_eq!(e.undo(), format!("Moved proj to the {TRASH}."));
    }
    let socket = e.desk("s");
    let _held = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let args = json!({"action": "write", "path": socket, "content": "x"});
    assert_eq!(e.files(args), "s is not a text file.");
}

#[test]
fn create_write_append_and_undo() {
    let e = env();
    let f = e.desk("todo.txt");
    let make = json!({"action": "create_file", "name": "todo.txt", "content": "one"});
    assert_eq!(e.files(make), "Created todo.txt in Desktop.");
    let replaced = e.files(json!({"action": "write", "name": "todo.txt", "content": "two"}));
    assert!(replaced.starts_with("Replaced todo.txt"));
    let added = e.files(json!({"action": "append", "name": "todo.txt", "content": "milk"}));
    assert!(added.starts_with("Added to todo.txt"));
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "two\nmilk");
    assert_eq!(e.undo(), "Restored the previous todo.txt.");
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "two");
    e.undo();
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "one");
    assert_eq!(e.undo(), format!("Moved todo.txt to the {TRASH}."));
    assert!(e.called("trash", &f));
}

#[test]
fn folder_move_copy_rename_each_undo() {
    let e = env();
    e.put("Desktop/a.txt", "a");
    let docs = e.home.join("Documents");
    let out = e.files(json!({"action": "create_folder", "name": "box/inner"}));
    assert_eq!(out, "Created the folder inner.");
    assert_eq!(e.undo(), "Removed the folder inner.");
    assert!(!e.desk("box").exists());

    let mv = json!({"action": "move", "name": "a.txt", "destination": "documents"});
    assert_eq!(e.files(mv.clone()), "Moved a.txt to Documents.");
    assert!(docs.join("a.txt").exists() && !e.desk("a.txt").exists());
    assert_eq!(e.undo(), "Moved 1 item back.");
    assert!(e.desk("a.txt").exists());

    let rename = json!({"action": "rename", "name": "a.txt", "new_name": "b.txt"});
    assert_eq!(e.files(rename), "Renamed a.txt to b.txt.");
    e.undo();
    assert!(e.desk("a.txt").exists() && !e.desk("b.txt").exists());

    let copy = json!({"action": "copy", "name": "a.txt", "destination": "documents/copy.txt"});
    assert_eq!(e.files(copy), "Copied a.txt to Documents.");
    e.undo();
    assert!(e.called("trash", &docs.join("copy.txt")));
    assert!(e.bed.core.store.undo_labels().is_empty());

    e.put("Documents/a.txt", "other");
    assert_eq!(e.files(mv), "a.txt already exists there.");
    assert_eq!(e.files(json!({"action": "move", "name": "a.txt"})), "Where should it go?");
}

#[test]
fn find_largest_and_disk_usage() {
    let e = env();
    e.put("Documents/deep/Report Final.pdf", vec![b'x'; 5000]);
    e.put("Documents/report.txt", "xxxxxxxxxx");
    e.put("Documents/node_modules/report.js", "x");
    let found = e.files(json!({"action": "find", "path": "documents", "name": "report"}));
    assert!(found.starts_with("Found 2 in Documents") && !found.contains("node_modules"));
    let pdf = json!({"action": "find", "path": "documents", "name": "report", "extension": "pdf"});
    assert_eq!(e.files(pdf).matches('\n').count(), 1);
    let none = json!({"action": "find", "path": "documents", "name": "zzz"});
    assert!(e.files(none).contains("no matching"));
    let big = e.files(json!({"action": "largest", "path": "documents", "count": 1}));
    assert!(big.contains("Report Final.pdf (5.0 KB) in deep") && !big.contains("report.txt"));
    let disk = e.files(json!({"action": "disk_usage"}));
    assert!(disk.contains(" free of "), "{disk}");
    assert!(e.files(json!({"action": "launch"})).starts_with("Unknown action"));
}

fn fill_desktop(e: &Env) {
    for name in ["a.png", "b.pdf", "c.xyz", ".hidden", "link.webloc"] {
        e.put(&format!("Desktop/{name}"), name);
    }
    std::fs::create_dir(e.desk("Keep")).unwrap();
}

/// Every Windows Desktop has a hidden desktop.ini.
#[test]
fn hidden_files_stay_on_the_desktop() {
    let e = env();
    e.put("Desktop/.hidden", "x");
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let mut ini = std::fs::OpenOptions::new();
        let mut ini = ini.write(true).create_new(true).attributes(0x2).open(e.desk("desktop.ini")).unwrap();
        ini.write_all(b"x").unwrap();
    }
    assert_eq!(e.files(json!({"action": "list"})), "Desktop is empty.");
    let said = e.files(json!({"action": "organize_desktop"}));
    assert_eq!(said, "There are no loose files on the Desktop to move.");
}

#[test]
fn organize_clean_list_stats() {
    let e = env();
    fill_desktop(&e);
    assert!(e.desk_tool(json!({"action": "stats"})).contains("3 loose files and 1 folders"));
    assert!(e.desk_tool(json!({"action": "list"})).contains("a.png"));
    assert!(e.files(json!({"action": "organize_desktop"})).starts_with("Moved 3 files"));
    assert!(e.desk("Images/a.png").exists() && e.desk("Documents/b.pdf").exists());
    assert!(e.desk("Others/c.xyz").exists() && e.desk("link.webloc").exists());
    assert_eq!(e.bed.core.store.undo_labels(), ["organize the Desktop"]);
    assert_eq!(e.undo(), "Moved 3 items back.");
    assert!(e.desk("a.png").exists() && !e.desk("Images").exists());

    let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    std::fs::File::options().write(true).open(e.desk("a.png")).unwrap().set_modified(at).unwrap();
    e.desk_tool(json!({"action": "organize", "mode": "by_date"}));
    assert!(e.desk("2023-11/a.png").exists());
    e.undo();

    assert!(e.desk_tool(json!({"action": "clean"})).contains("Desktop Archive 2026-03-10"));
    assert!(e.desk("Desktop Archive 2026-03-10/b.pdf").exists());
    e.undo();
    assert!(e.desk("b.pdf").exists() && !e.desk("Desktop Archive 2026-03-10").exists());
    let bad = e.desk_tool(json!({"action": "organize", "mode": "sideways"}));
    assert!(bad.starts_with("Unknown"));
    let task = e.desk_tool(json!({"action": "task", "task": "delete everything"}));
    assert!(task.starts_with("I cannot do 'task'"));
}

#[test]
fn wallpaper_from_file_and_url() {
    let e = env();
    let pic = e.put("Desktop/bg.png", PNG);
    let set = json!({"action": "wallpaper", "path": "desktop/bg.png"});
    assert_eq!(e.desk_tool(set.clone()), "The wallpaper is set.");
    assert!(e.called("set_wallpaper", &pic));
    e.bed.net.on_bytes("example.com/pic", 200, PNG);
    let url = json!({"action": "wallpaper_url", "url": "https://example.com/pic"});
    assert_eq!(e.desk_tool(url), "The wallpaper is set.");
    let saved: Vec<_> =
        std::fs::read_dir(e.home.join(".alfred/wallpapers")).unwrap().map(|f| f.unwrap().path()).collect();
    assert_eq!(saved.len(), 1);
    assert_eq!(std::fs::read(&saved[0]).unwrap(), PNG);
    assert!(e.called("set_wallpaper", &saved[0]));

    e.bed.net.on_text("example.com/page", "<html>");
    e.bed.net.on_error("down.example", "I could not reach down.example.");
    let fetch = |u: &str| e.desk_tool(json!({"action": "wallpaper_url", "url": u}));
    assert_eq!(fetch("https://example.com/page"), "That link is not a picture I can use.");
    assert!(fetch("https://down.example/a.png").contains("down.example"));
    assert_eq!(fetch("file:///etc/passwd"), "That is not a web address.");
    e.put("Desktop/notes.txt", "x");
    let txt = json!({"action": "wallpaper", "path": "desktop/notes.txt"});
    assert!(e.desk_tool(txt).contains("JPEG"));
    *e.bed.platform.fail.lock() = Some(alfred_core::AlfredError::unsupported());
    assert_eq!(e.desk_tool(set), alfred_core::AlfredError::unsupported().say);
}

#[test]
fn search_documents_reads_text_only() {
    let e = env();
    e.put("Documents/lease.txt", "The Deposit is due in March.");
    e.put("Downloads/other.md", "deposit only");
    e.put("Desktop/api_keys.json", r#"{"deposit": "march"}"#);
    e.put("Desktop/photo.png", "deposit march");
    e.put("Documents/big.txt", format!("deposit march{}", " ".repeat(2_000_001)));
    let search = |args: Value| e.bed.call("search_documents", args);
    let out = search(json!({"words": "deposit MARCH"}));
    assert!(out.starts_with("1 file mention deposit march") && out.contains("lease.txt\n"), "{out}");
    assert!(out.ends_with("\n  line 1: The Deposit is due in March."), "{out}");
    assert_eq!(e.shown(), "Files containing deposit march");
    assert!(
        search(json!({"words": "deposit", "folder": "downloads"}))
            .ends_with("other.md\n  line 1: deposit only")
    );
    assert_eq!(search(json!({"words": "unicorn"})), "No text file mentions unicorn.");
}

#[test]
fn search_documents_quotes_lines_and_hides_what_is_private() {
    let e = env();
    let search = |args: Value| e.bed.call("search_documents", args);
    let long = format!("{} é the lease {}", "a ".repeat(300), "b ".repeat(300));
    e.put("Documents/long.txt", format!("nothing\nthe rent\n{long}\nlease and rent"));
    let out = search(json!({"words": "lease rent"}));
    assert!(out.ends_with("\n  line 4: lease and rent\n  line 2: the rent"), "{out}");
    let out = search(json!({"words": "é"}));
    assert!(out.contains("  line 3: …") && out.contains("é the lease") && out.ends_with('…'), "{out}");
    assert!(out.lines().last().unwrap().chars().count() < 220);
    e.put("Documents/wifi.txt", "the router password is hunter2");
    let out = search(json!({"words": "router"}));
    assert!(out.ends_with("\n  line 1: (hidden)"), "{out}");
    e.bed.core.config.set("gemini_api_key", "stored-secret-1".into()).unwrap();
    e.put("Documents/notes.yaml", "gecko_password: hunter2\ngecko: stored-secret-1");
    let out = search(json!({"words": "gecko"}));
    assert!(out.ends_with("\n  line 1: (hidden)\n  line 2: (hidden)"), "{out}");
    e.put("Desktop/old/long_term.json", r#"{"notes": "zebra"}"#);
    assert_eq!(search(json!({"words": "zebra"})), "No text file mentions zebra.");
    for i in 0..7 {
        e.put(&format!("Downloads/n{i}.txt"), "walrus");
    }
    let out = search(json!({"words": "walrus"}));
    assert_eq!((out.matches("  line 1: walrus").count(), out.matches(".txt").count()), (5, 7));
}

#[test]
fn search_documents_looks_in_the_notes_first() {
    let e = env();
    let search = |args: Value| e.bed.call("search_documents", args);
    let notes = json!({"words": "plan", "folder": "Notes"});
    assert_eq!(search(notes.clone()), "No notes folder is chosen. Pick one in Settings.");
    let note = e.put("Documents/Vault/a.md", "the plan");
    std::thread::sleep(std::time::Duration::from_millis(20));
    e.put("Documents/newer.md", "another plan");
    let vault = std::path::Path::new(&note).parent().unwrap().to_string_lossy().into_owned();
    e.bed.core.config.set("notes_folder", vault.into()).unwrap();
    let all = search(json!({"words": "plan"}));
    assert!(all.starts_with("2 files") && all.find("a.md") < all.find("newer.md"), "{all}");
    assert!(search(notes).starts_with("1 file mention plan"));
}

#[test]
fn storage_report_names_the_biggest() {
    let e = env();
    e.put("Downloads/games/big.bin", vec![b'x'; 3000]);
    e.put("Downloads/small.txt", "xxxxxxxxxx");
    let out = e.bed.call("storage_report", json!({}));
    assert!(out.starts_with("Disk: ") && out.contains("Downloads holds 3.0 KB in 2 files."), "{out}");
    assert!(out.contains("Biggest folders: games (3.0 KB)."));
    let big = Path::new("games").join("big.bin");
    assert!(out.contains(&format!("{} (3.0 KB)", big.display())) && e.shown() == "Storage", "{out}");
    let missing = e.bed.call("storage_report", json!({"folder": "downloads/missing"}));
    assert_eq!(missing, "I cannot find missing.");
}

// ---- file_processor ----
#[derive(Default)]
struct Recorder {
    asked: Mutex<Vec<Ask>>,
    answer: Mutex<String>,
}
impl Llm for Recorder {
    fn text(&self, a: &Ask) -> Option<String> {
        self.asked.lock().push(a.clone());
        Some(self.answer.lock().clone()).filter(|s| !s.is_empty())
    }
    fn json(&self, _: &Ask) -> Option<Value> {
        None
    }
    fn search(&self, _: &str, _: f64) -> Option<String> {
        None
    }
}
/// file_processor with a model that remembers what it was sent.
struct Model {
    llm: Arc<Recorder>,
    ctx: ToolCtx,
}
fn model(e: &Env, answer: &str) -> Model {
    let llm = Arc::new(Recorder::default());
    *llm.answer.lock() = answer.into();
    let services = Services::default();
    services.llm.set(llm.clone());
    Model { llm, ctx: ToolCtx { services: Arc::new(services), ..e.bed.ctx() } }
}
impl Model {
    fn call(&self, e: &Env, args: Value) -> String {
        e.bed.registry.call("file_processor", args, &self.ctx, 4000).text
    }
    fn last(&self) -> Ask {
        self.llm.asked.lock().last().cloned().unwrap()
    }
}

#[test]
fn attached_file_long_results_and_refusals() {
    let e = env();
    let src = e.put("Desktop/notes.md", "Buy milk. Call the bank.");
    let mut m = model(&e, "Two errands.");
    assert!(m.call(&e, json!({})).starts_with("Which file?"));
    m.ctx.attached_file = Some(src.clone());
    assert_eq!(m.call(&e, json!({})), "Two errands.");
    assert!(m.last().prompt.starts_with("Summarise") && m.last().prompt.contains("Buy milk."));
    assert!(m.last().parts.is_empty());
    m.call(&e, json!({"instruction": "Who do I call?"}));
    assert!(m.last().prompt.starts_with("Who do I call?"));

    *m.llm.answer.lock() = "word ".repeat(300);
    let out = m.call(&e, json!({"action": "summarize"}));
    assert!(out.ends_with("The full text is saved as notes_summarize.txt.") && out.len() < 600);
    m.call(&e, json!({"action": "summarize"}));
    assert!(e.desk("notes_summarize_2.txt").exists());
    assert_eq!(m.call(&e, json!({"action": "summarize", "save": false})).len(), 1499);
    *m.llm.answer.lock() = "fixed".into();
    assert_eq!(m.call(&e, json!({"action": "fix"})), "fixed\nSaved as notes_fix.md.");

    *m.llm.answer.lock() = String::new();
    assert_eq!(m.call(&e, json!({})), "I could not get an answer about notes.md just now.");
    let gone = m.call(&e, json!({"file_path": "desktop/gone.txt"}));
    assert_eq!(gone, "I cannot find the file gone.txt.");

    let outside = e.bed.dir.join("b.txt");
    std::fs::write(&outside, "content").unwrap();
    *m.llm.answer.lock() = "word ".repeat(300);
    let out = m.call(&e, json!({"file_path": outside}));
    assert_eq!(out, "I am not allowed to write there.");
}

#[test]
fn results_about_a_note_are_saved_on_the_desktop() {
    let e = env();
    let src = e.put("Documents/Vault/long.md", "Buy milk.");
    let shot = e.home.join("Documents/Vault/shot.png");
    image::RgbImage::new(4, 2).save(&shot).unwrap();
    let vault = src.parent().unwrap().to_owned();
    e.bed.core.config.set("notes_folder", vault.to_string_lossy().into()).unwrap();
    let m = model(&e, &"word ".repeat(300));
    let out = m.call(&e, json!({"file_path": src, "action": "summarize"}));
    assert!(out.starts_with("word word"), "{out}");
    assert!(out.ends_with("The full text is saved as long_summarize.txt on the Desktop."), "{out}");
    assert_eq!(std::fs::read_to_string(e.desk("long_summarize.txt")).unwrap().trim().len(), 1499);
    *m.llm.answer.lock() = "fixed".into();
    let fix = json!({"file_path": src, "action": "fix"});
    assert_eq!(m.call(&e, fix), "fixed\nSaved as long_fix.md on the Desktop.");
    let resized = m.call(&e, json!({"file_path": shot, "action": "resize", "scale": 0.5}));
    assert_eq!(resized, "Saved shot_resized.png on the Desktop, 2 by 1 pixels.");
    assert_eq!(std::fs::read_dir(vault).unwrap().count(), 2, "nothing is written among the notes");
}

#[test]
fn pictures_and_audio_go_to_the_model_as_bytes() {
    let e = env();
    let pic = e.put("Desktop/shot.png", PNG);
    let clip = e.put("Desktop/memo.mp3", "ID3audio");
    let m = model(&e, "hello world");
    assert_eq!(m.call(&e, json!({"file_path": pic})), "hello world");
    assert_eq!(m.last().parts, [(PNG.to_vec(), "image/png".to_owned())]);
    let out = m.call(&e, json!({"file_path": clip}));
    assert_eq!(out, "hello world\nSaved as memo_transcribe.txt.");
    assert_eq!(m.last().parts, [(b"ID3audio".to_vec(), "audio/mpeg".to_owned())]);
    assert!(m.last().prompt.starts_with("Transcribe"));
}

fn zip_of(path: &Path, parts: &[(&str, &str)]) {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let deflate =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, body) in parts {
        zip.start_file(*name, deflate).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn documents_are_read_locally() {
    let e = env();
    zip_of(
        &e.desk("lease.docx"),
        &[(
            "word/document.xml",
            "<w:document><w:body><w:p><w:r><w:t>The lease starts in </w:t></w:r><w:r>\
            <w:t>March.</w:t></w:r></w:p></w:body></w:document>",
        )],
    );
    zip_of(
        &e.desk("deck.pptx"),
        &[(
            "ppt/slides/slide1.xml",
            "<p:sld><p:sp><p:txBody><a:p><a:r><a:t>Q3 &amp; Q4 plan</a:t></a:r></a:p></p:txBody>\
            </p:sp></p:sld>",
        )],
    );
    let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    zip_of(
        &e.desk("costs.xlsx"),
        &[
            (
                "_rels/.rels",
                &format!(
                    "<Relationships><Relationship Id=\"r0\" Type=\"{rel}/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>"
                ),
            ),
            (
                "xl/workbook.xml",
                &format!(
                    "<workbook xmlns:r=\"{rel}\"><sheets><sheet name=\"Sheet\" sheetId=\"1\" \
                 r:id=\"r1\"/></sheets></workbook>"
                ),
            ),
            (
                "xl/_rels/workbook.xml.rels",
                &format!(
                    "<Relationships><Relationship Id=\"r1\" Type=\"{rel}/worksheet\" \
                 Target=\"worksheets/sheet1.xml\"/></Relationships>"
                ),
            ),
            (
                "xl/styles.xml",
                "<styleSheet><cellXfs><xf numFmtId=\"0\"/><xf numFmtId=\"14\"/></cellXfs></styleSheet>",
            ),
            (
                "xl/worksheets/sheet1.xml",
                "<worksheet><sheetData><row r=\"1\"><c r=\"A1\" t=\"inlineStr\"><is><t>rent</t>\
              </is></c><c r=\"B1\"><v>4200</v></c><c r=\"C1\" s=\"1\"><v>46027</v></c></row><row r=\"1048576\"><c r=\"XFD1048576\">\
              <v>1</v></c></row></sheetData></worksheet>",
            ),
        ],
    );
    let m = model(&e, "ok");
    for (name, needle) in [
        ("lease.docx", "The lease starts in March."),
        ("costs.xlsx", "[Sheet]\nrent, 4200, 2026-01-05 00:00:00"),
        ("deck.pptx", "Slide 1: Q3 & Q4 plan"),
    ] {
        assert_eq!(m.call(&e, json!({"file_path": e.desk(name)})), "ok", "{name}");
        assert!(m.last().prompt.contains(needle), "{}", m.last().prompt);
    }
    let lease = |action: &str| e.process(json!({"file_path": "desktop/lease.docx", "action": action}));
    assert_eq!(lease("word_count"), "lease.docx has 5 words.");
    assert_eq!(lease("extract_text"), "Saved the text of lease.docx as lease_text.txt.");
    let saved = std::fs::read_to_string(e.desk("lease_text.txt")).unwrap();
    assert_eq!(saved, "The lease starts in March.\n");

    let say = |name: &str| e.process(json!({"file_path": e.desk(name)}));
    e.put("Desktop/broken.docx", "not a zip");
    assert_eq!(say("broken.docx"), "I could not read broken.docx.");
    e.put("Desktop/locked.docx", [0xd0, 0xcf, 0x11, 0xe0, 0, 0]);
    assert!(say("locked.docx").contains("password protected"));
    let huge = "x".repeat(50_000_001);
    zip_of(&e.desk("bomb.docx"), &[("word/document.xml", &huge)]);
    assert_eq!(say("bomb.docx"), "bomb.docx is too large when unpacked.");
}

/// A one-page PDF with no text layer.
fn blank_pdf() -> Vec<u8> {
    let objects = [
        "<</Type/Catalog/Pages 2 0 R>>",
        "<</Type/Pages/Kids[3 0 R]/Count 1>>",
        "<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]>>",
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut xref = "xref\n0 4\n0000000000 65535 f \n".to_owned();
    for (i, body) in objects.iter().enumerate() {
        xref += &format!("{:010} 00000 n \n", pdf.len());
        pdf.extend(format!("{} 0 obj\n{body}\nendobj\n", i + 1).into_bytes());
    }
    let at = pdf.len();
    pdf.extend(format!("{xref}trailer\n<</Size 4/Root 1 0 R>>\nstartxref\n{at}\n%%EOF").into_bytes());
    pdf
}

#[test]
fn a_pdf_without_text_goes_to_the_model_as_pages() {
    let e = env();
    let m = model(&e, "A blank page.");
    for (name, body) in [("scan.pdf", blank_pdf()), ("torn.pdf", b"%PDF-1.4 torn".to_vec())] {
        let src = e.put(&format!("Desktop/{name}"), &body);
        assert_eq!(m.call(&e, json!({"file_path": src})), "A blank page.");
        assert_eq!(m.last().parts, [(body, "application/pdf".to_owned())]);
    }
}

#[test]
fn image_resize_convert_compress_info() {
    let e = env();
    let pic = e.desk("shot.png");
    image::RgbaImage::from_pixel(40, 20, image::Rgba([255, 0, 0, 255])).save(&pic).unwrap();
    let go = |mut args: Value| {
        args["file_path"] = json!(pic);
        e.process(args)
    };
    assert_eq!(go(json!({"action": "info"})), "shot.png is a PNG picture, 40 by 20 pixels.");
    let resized = go(json!({"action": "resize", "width": 20}));
    assert_eq!(resized, "Saved shot_resized.png, 20 by 10 pixels.");
    go(json!({"action": "resize", "scale": "0.5"}));
    assert_eq!(image::image_dimensions(e.desk("shot_resized_2.png")).unwrap(), (20, 10));
    assert!(go(json!({"action": "resize"})).contains("What size"));
    let jpeg = go(json!({"action": "convert", "format": "JPEG"}));
    assert!(jpeg.starts_with("Saved shot_converted.jpeg"), "{jpeg}");
    go(json!({"action": "compress", "quality": 30}));
    for name in ["shot_converted.jpeg", "shot_compressed.jpg"] {
        let data = std::fs::read(e.desk(name)).unwrap();
        assert_eq!(image::guess_format(&data).unwrap(), image::ImageFormat::Jpeg);
    }
    assert!(go(json!({"action": "convert", "format": "webp"})).starts_with("Saved"));
    assert!(go(json!({"action": "convert", "format": "exe"})).contains("I can convert pictures to"));
    e.put("Desktop/bad.png", "nope");
    let bad = e.process(json!({"file_path": "desktop/bad.png", "action": "info"}));
    assert_eq!(bad, "I could not open bad.png as a picture.");
    assert_eq!(image::image_dimensions(&pic).unwrap(), (40, 20));
}

/// "Runs" ffmpeg by creating the output file, the last argument.
struct Ffmpeg;
impl Proc for Ffmpeg {
    fn run(&self, cmd: &Cmd) -> ProcResult {
        std::fs::write(cmd.argv.last().unwrap(), "out").unwrap();
        ProcResult { code: 0, out: vec![], err: String::new() }
    }
    fn spawn(&self, _: &Cmd) -> u32 {
        0
    }
    fn which(&self, name: &str) -> Option<String> {
        Some(name.into())
    }
    fn launches(&self) -> u64 {
        0
    }
}

#[test]
fn ffmpeg_argv_failures_and_missing() {
    let e = env();
    let clip = e.put("Desktop/talk.mp4", "video");
    let out = e.desk("talk_trimmed.mp4");
    let said =
        super::process::ffmpeg_run(&Ffmpeg, vec!["ffmpeg".into(), out.display().to_string()], &clip, &out);
    assert_eq!(said.unwrap(), "Saved talk_trimmed.mp4 beside the original.");
    std::fs::remove_file(&out).unwrap();

    let go = |mut args: Value| {
        args["file_path"] = json!(clip);
        e.process(args)
    };
    e.bed.proc.on_result(&["ffmpeg"], 1, "", "bad");
    let trim = json!({"action": "trim", "start": "5", "end": "00:01:30"});
    assert_eq!(go(trim.clone()), "ffmpeg could not process talk.mp4.");
    go(json!({"action": "extract_audio"}));
    go(json!({"action": "convert", "format": "webm"}));
    let (src, desk) = (clip.display().to_string(), |n: &str| e.desk(n).display().to_string());
    let head = ["ffmpeg", "-n", "-i", src.as_str()].map(String::from).to_vec();
    let with = |tail: &[&str]| [head.clone(), tail.iter().map(|s| s.to_string()).collect()].concat();
    assert_eq!(
        e.bed.proc.argvs(),
        [
            with(&["-ss", "5", "-to", "00:01:30", "-c", "copy", &desk("talk_trimmed.mp4")]),
            with(&["-vn", "-q:a", "2", &desk("talk_audio.mp3")]),
            with(&[&desk("talk_converted.webm")]),
        ]
    );
    assert_eq!(e.bed.proc.ran.lock()[0].timeout_s, 600.0);
    let evil = go(json!({"action": "trim", "start": "-i /etc/passwd", "end": "9"}));
    assert!(evil.contains("seconds or as HH:MM:SS"));
    assert!(go(json!({"action": "convert", "format": "exe"})).contains("I can convert to"));
    assert_eq!(e.bed.proc.argvs().len(), 3);
    assert_eq!(go(json!({})), "talk.mp4 is a video file of 0.0 MB.");
    assert_eq!(go(json!({"action": "transcribe"})), "I cannot do 'transcribe' with a video file.");
    e.bed.proc.on_result(&["ffmpeg"], 124, "", "timeout");
    assert_eq!(go(trim.clone()), "ffmpeg timed out on that file.");
    e.bed.proc.missing.lock().push("ffmpeg".into());
    assert_eq!(go(trim), "That needs ffmpeg, which is not installed on this computer.");
}

#[test]
fn run_is_refused_and_unsupported_things_are_sentences() {
    let e = env();
    e.put("Desktop/tool.py", "print('hi')");
    let go = |file: &str, action: &str| {
        e.process(json!({"file_path": format!("desktop/{file}"), "action": action}))
    };
    assert_eq!(go("tool.py", "run"), "I do not run code files. I can explain, review or fix one.");
    for name in ["data.xyz", "noext"] {
        e.put(&format!("Desktop/{name}"), "x");
    }
    assert_eq!(go("data.xyz", ""), "I cannot work with .xyz files.");
    assert_eq!(go("noext", ""), "I cannot work with that kind of files.");
    assert_eq!(go("tool.py", "sort"), "I cannot do 'sort' with a text file.");
    assert!(e.bed.proc.argvs().is_empty() && e.bed.llm.asked.lock().is_empty());
}

#[test]
fn a_pdf_with_a_text_layer_is_read_locally() {
    let stream = "BT /F1 12 Tf 20 100 Td (Deposit due March) Tj ET";
    let objects = [
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_owned(),
        "<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]/Contents 4 0 R\
         /Resources<</Font<</F1 5 0 R>>>>>>"
            .to_owned(),
        format!("<</Length {}>>\nstream\n{stream}\nendstream", stream.len()),
        "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".to_owned(),
    ];
    let mut pdf = "%PDF-1.4\n".to_owned();
    let mut xref = "xref\n0 6\n0000000000 65535 f \n".to_owned();
    for (i, body) in objects.iter().enumerate() {
        xref += &format!("{:010} 00000 n \n", pdf.len());
        pdf += &format!("{} 0 obj\n{body}\nendobj\n", i + 1);
    }
    let at = pdf.len();
    pdf += &format!("{xref}trailer\n<</Size 6/Root 1 0 R>>\nstartxref\n{at}\n%%EOF");

    let e = env();
    let src = e.put("Desktop/lease.pdf", pdf);
    let m = model(&e, "ok");
    assert_eq!(m.call(&e, json!({"file_path": src})), "ok");
    assert!(m.last().prompt.contains("Deposit due March"), "{}", m.last().prompt);
    assert!(m.last().parts.is_empty());
}
