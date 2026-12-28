//! Path policy for tools that touch files.
mod areas;

use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::paths::Paths;
use crate::{Res, bail};

pub use areas::{Area, AreaFolder, NEW_NOTES};

/// In the home on Linux: settings, programs, and the files that a sign-in or a new terminal runs as commands.
const LINUX_OWN: [&str; 17] = [
    ".config",
    ".local",
    ".profile",
    ".bashrc",
    ".bash_aliases",
    ".bash_profile",
    ".bash_login",
    ".bash_logout",
    ".xprofile",
    ".xsession",
    ".xsessionrc",
    ".zshrc",
    ".zprofile",
    ".zshenv",
    ".zlogin",
    ".zlogout",
    ".xinitrc",
];

#[derive(Clone)]
pub struct Guard {
    paths: Paths,
}
impl Guard {
    pub fn new(paths: Paths) -> Self {
        Self { paths }
    }
    /// Expands ~ and desktop, downloads, documents, pictures, music, videos, home (also
    /// "desktop/sub/file"). Relative paths resolve against the Desktop. Never the cwd. Symlinks
    /// are resolved for the part of the path that exists. With a notes folder chosen, "notes/..." is in it.
    pub fn resolve(&self, path: &str) -> PathBuf {
        self.among_notes(path).unwrap_or_else(|| self.place(path))
    }
    fn place(&self, path: &str) -> PathBuf {
        let home = self.paths.user_home();
        let text = path.trim().trim_matches(['"', '\'']);
        let slashed = text.replace('\\', "/");
        let (first, rest) = slashed.split_once('/').unwrap_or((&slashed, ""));
        let folder = match first.to_lowercase().as_str() {
            "desktop" => "Desktop",
            "downloads" => "Downloads",
            "documents" => "Documents",
            "pictures" => "Pictures",
            "music" => "Music",
            "videos" if cfg!(target_os = "macos") => "Movies",
            "videos" => "Videos",
            "home" | "~" => "",
            _ => return real(&self.paths.user_folder("Desktop").join(text)),
        };
        let rest = rest.trim_start_matches('/');
        // "~/Desktop/a.txt" means the Desktop the user sees, also when OneDrive holds it
        let below = rest.split('/').next().unwrap_or_default();
        // on Linux "~/music" can be there beside "~/Music", and is another folder
        let other = |name: &str| cfg!(target_os = "linux") && name != below && home.join(below).exists();
        let known = |name: &str| name.eq_ignore_ascii_case(below) && !other(name);
        if folder.is_empty() && self.paths.folders.iter().any(|f| known(f.0)) {
            return self.place(rest);
        }
        let base = if folder.is_empty() { home.to_owned() } else { self.paths.user_folder(folder) };
        real(&base.join(rest))
    }
    /// "I am not allowed to open that." for ~/.ssh, ~/.gnupg, keychains and wallets, ~/.alfred/secrets.env,
    /// ~/.alfred/phone_cert and any file named api_keys.<...>, damaged copies included.
    pub fn check_read(&self, path: &str) -> Res<PathBuf> {
        self.check_open(self.resolve(path))
    }
    fn check_open(&self, found: PathBuf) -> Res<PathBuf> {
        let home = self.paths.user_home();
        let closed = [
            home.join(".ssh"),
            home.join(".gnupg"),
            home.join("Library/Keychains"),
            "/Library/Keychains".into(),
            self.paths.secrets_file(),
            self.paths.home_root().join("phone_cert"),
            self.paths.config_file(),
        ];
        let windows_keys = [
            "AppData/Roaming/Microsoft/Credentials",
            "AppData/Roaming/Microsoft/Protect",
            "AppData/Roaming/Microsoft/Vault",
            "AppData/Local/Microsoft/Credentials",
            "AppData/Local/Microsoft/Vault",
        ];
        let linux_keys = [".local/share/kwalletd", ".local/share/keyrings"];
        let keys = found
            .file_name()
            .is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().starts_with("api_keys."));
        if keys
            || closed.iter().any(|d| inside(&found, d))
            || (cfg!(windows) && windows_keys.iter().any(|d| inside(&found, &home.join(d))))
            || (cfg!(target_os = "linux") && linux_keys.iter().any(|d| inside(&found, &home.join(d))))
        {
            bail!("I am not allowed to open that.");
        }
        Ok(found)
    }
    /// As check_read, and inside the user's home, /Volumes/<x>, a disk that Linux mounted for the user or another
    /// drive of a Windows PC, outside ~/Library, ~/AppData (on Windows), LINUX_OWN (on Linux),
    /// ~/.alfred, the data root's config/ and memory/, the notes folder (but its research area) and the code root.
    /// "I am not allowed to write there."
    pub fn check_write(&self, path: &str) -> Res<PathBuf> {
        let (found, home) = (self.check_read(path)?, self.paths.user_home());
        let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let on_volume = found.strip_prefix("/Volumes").is_ok_and(|p| p.components().count() > 1)
            || (cfg!(target_os = "linux") && below_media(&found).is_some_and(|n| n > 2))
            || (cfg!(windows) && on_other_drive(&found, home, &system));
        let users = inside(&found, home) || self.paths.folders.iter().any(|f| inside(&found, &f.1));
        let data = self.paths.data_root();
        let closed = [
            home.join("Library"),
            self.paths.home_root().to_owned(),
            data.join("config"),
            data.join("memory"),
            self.paths.code_root().to_owned(),
        ];
        // the ~/Library of Windows and of Linux, with the programs that start at sign-in
        let app_data = cfg!(windows) && inside(&found, &home.join("AppData"));
        let linux_own = cfg!(target_os = "linux") && LINUX_OWN.iter().any(|d| inside(&found, &home.join(d)));
        if !(users || on_volume) || app_data || linux_own || closed.iter().any(|d| inside(&found, d)) {
            bail!("I am not allowed to write there.");
        }
        if self.in_notes(&found) && !self.research_folder().is_some_and(|r| inside(&found, &r)) {
            bail!("That is in your notes folder, and I only read there.");
        }
        Ok(found)
    }
    pub fn in_notes(&self, path: &Path) -> bool {
        self.notes().is_some_and(|d| inside(path, &d))
    }
    fn settings(&self) -> Config {
        Config::new(self.paths.config_file(), None)
    }
    /// The notes folder as the settings have it now.
    fn notes(&self) -> Option<PathBuf> {
        self.notes_folder(&self.settings().str("notes_folder"))
    }
    /// The folder in Settings when it exists and may be read; None for "", a file, "/", the whole home, and
    /// Desktop, Documents and Downloads as a whole: Alfred saves there, and writes nothing among the notes.
    pub fn notes_folder(&self, saved: &str) -> Option<PathBuf> {
        // place(), not resolve(): the notes folder is not looked for inside itself
        let found = self.check_open(self.place(Some(saved.trim()).filter(|s| !s.is_empty())?)).ok()?;
        let whole = found.parent().is_none() || self.is_main_folder(&found);
        (found.is_dir() && !whole).then_some(found)
    }
    /// Home, Desktop, Documents or Downloads. With OneDrive both the real one and the one in the home count.
    fn is_main_folder(&self, found: &Path) -> bool {
        ["", "Desktop", "Documents", "Downloads"].iter().any(|d| {
            let (plain, moved) = (self.paths.user_home().join(d), self.paths.user_folder(d));
            same(found, &real(&plain)) || (moved != plain && same(found, &real(&moved)))
        })
    }
    /// What Alfred keeps about the user, also in the folder of another Alfred: never a search result.
    pub fn is_own_data(&self, path: &Path) -> bool {
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        let data = self.paths.data_root();
        ["long_term.", "clipboard_history."].iter().any(|n| name.starts_with(n))
            || ["memory", "config", "data"].iter().any(|d| inside(path, &data.join(d)))
            || inside(path, self.paths.home_root())
    }
    /// Home, Desktop, Documents, Downloads, /, a volume root, and any folder that is or holds
    /// the code root, data root, notes folder, its research area or ~/.alfred: never movable or deletable.
    pub fn is_protected_root(&self, path: &Path) -> bool {
        let found = real(path);
        self.is_main_folder(&found)
            || self.paths.folders.iter().any(|f| inside(&real(&f.1), &found)) // the OneDrive folder
            || found.parent().is_none_or(|p| fold(p) == fold(Path::new("/Volumes")))
            || (cfg!(target_os = "linux") && below_media(&found).is_some_and(|n| n < 3))
            // check_write only refuses what is inside a closed root, not what contains one
            || [self.paths.code_root(), &self.paths.data_root(), self.paths.home_root()]
                .iter()
                .any(|r| inside(&real(r), &found))
            || self.notes().into_iter().chain(self.research_folder()).any(|n| inside(&n, &found))
    }
}

/// Python's os.path.realpath: links resolved and ".." applied, for paths that may not exist.
fn real(path: &Path) -> PathBuf {
    let mut todo: Vec<PathBuf> = path.components().rev().map(|c| c.as_os_str().into()).collect();
    let (mut out, mut hops) = (PathBuf::new(), 0);
    while let Some(part) = todo.pop() {
        if part.as_os_str() == ".." {
            out.pop();
            continue;
        }
        if part.as_os_str() == "." {
            continue;
        }
        out.push(&part); // an absolute part replaces everything before it
        if hops < 40
            && let Ok(target) = out.read_link()
        {
            hops += 1;
            out.pop();
            todo.extend(target.components().rev().map(|c| PathBuf::from(c.as_os_str())));
        }
    }
    out
}
/// macOS and Windows disks ignore case: "~/.SSH" is "~/.ssh" there. Windows also drops dots and spaces
/// at the end of a name: "~/.ssh./x" makes "~/.ssh/x". Only for comparing.
fn fold(path: &Path) -> PathBuf {
    if cfg!(target_os = "linux") {
        return path.to_owned();
    }
    let low = PathBuf::from(path.to_string_lossy().to_uppercase().to_lowercase());
    if !cfg!(windows) {
        return low;
    }
    low.components()
        .map(|c| PathBuf::from(c.as_os_str().to_string_lossy().trim_end_matches(['.', ' '])))
        .collect()
}
fn same(a: &Path, b: &Path) -> bool {
    fold(a) == fold(b) || file_id(a).is_some_and(|id| file_id(b) == Some(id))
}
fn inside(path: &Path, root: &Path) -> bool {
    let root = real(root);
    let text = fold(&root);
    path.ancestors().any(|p| fold(p) == text) || really_inside(path, &root)
}
/// How many names `path` has below the folder where Linux mounts a USB stick: /media/<user>/<label> has 2.
fn below_media(path: &Path) -> Option<usize> {
    ["/run/media", "/media"].iter().find_map(|d| Some(path.strip_prefix(d).ok()?.components().count()))
}
/// Below a drive root like "D:\" that is neither the drive of `home` nor the one Windows is on.
fn on_other_drive(path: &Path, home: &Path, system: &str) -> bool {
    let letter = |text: &str| {
        let text = text.strip_prefix(r"\\?\").unwrap_or(text);
        let (drive, rest) = text.split_once(':').filter(|d| d.0.len() == 1)?;
        Some((drive.to_ascii_lowercase(), rest.to_owned()))
    };
    let Some((drive, rest)) = letter(&path.to_string_lossy()) else { return false };
    let own = |text: &str| letter(text).is_some_and(|d| d.0 == drive);
    // "D:x" without a slash is relative to a folder nobody named
    rest.starts_with(['\\', '/'])
        && !rest.trim_matches(['\\', '/']).is_empty()
        && !own(&home.to_string_lossy())
        && !own(system)
}
/// macOS shows one folder under several names that are not links ("/System/Volumes/Data/Users").
#[cfg(unix)]
fn file_id(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    path.metadata().ok().map(|m| (m.dev(), m.ino()))
}
#[cfg(unix)]
fn really_inside(path: &Path, root: &Path) -> bool {
    file_id(root).is_some_and(|id| path.ancestors().any(|p| file_id(p) == Some(id)))
}
/// Windows opens one folder under several names too: ".ssh.", "PROGRA~1", "\\?\C:\...".
#[cfg(not(unix))]
fn file_id(path: &Path) -> Option<PathBuf> {
    path.canonicalize().ok()
}
/// Asks the disk once for each path and not for every folder above it: a search checks thousands of files.
#[cfg(not(unix))]
fn really_inside(path: &Path, root: &Path) -> bool {
    file_id(root).is_some_and(|r| path.ancestors().find_map(file_id).is_some_and(|p| p.starts_with(r)))
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::testkit::TestBed;

    /// A user home that holds the data and code roots, as on a real machine.
    fn guard() -> (TestBed, Guard, PathBuf) {
        let bed = TestBed::new();
        let user = bed.dir.join("home");
        for d in ["Documents", "Library", ".ssh", ".alfred", "app/config", "repo"] {
            std::fs::create_dir_all(user.join(d)).unwrap();
        }
        let paths = Paths::new(user.join("repo"), user.join("app"), user.join(".alfred"), user.clone());
        (bed, Guard::new(paths), user)
    }

    #[test]
    fn resolves_shortcuts_and_never_the_cwd() {
        let (_bed, g, home) = guard();
        for (said, want) in [
            ("desktop", "Desktop"),
            (" 'Downloads/sub/file.txt' ", "Downloads/sub/file.txt"),
            ("documents\\a.txt", "Documents/a.txt"),
            ("~/x.txt", "x.txt"),
            ("notes.txt", "Desktop/notes.txt"),
            ("./notes.txt", "Desktop/notes.txt"),
            ("desktop/../.ssh/id", ".ssh/id"),
            ("desktop//etc/hosts", "Desktop/etc/hosts"),
        ] {
            assert_eq!(g.resolve(said), home.join(want), "{said}");
        }
        assert_eq!((g.resolve("home"), g.resolve("~")), (home.clone(), home));
        #[cfg(unix)] // Windows puts the drive before it
        assert_eq!(g.resolve("/usr/lib/../x"), Path::new("/usr/x"));
    }

    #[test]
    fn reading_secrets_is_refused() {
        let (_bed, g, home) = guard();
        assert_eq!(g.check_read("documents/r.pdf").unwrap(), home.join("Documents/r.pdf"));
        let mut bad = vec![
            "~/.ssh/id_ed25519",
            "~/.gnupg",
            "~/Library/Keychains/login.keychain-db",
            "~/.alfred/secrets.env",
            "~/.alfred/phone_cert/key.pem",
            "~/app/config/api_keys.json",
            "/elsewhere/api_keys.json",
            "~/app/config/api_keys.damaged-17.json",
            "desktop/../.ssh/config",
        ];
        if !cfg!(target_os = "linux") {
            bad.extend(["~/.SSH/id_rsa", "/x/API_KEYS.json"]);
        }
        for path in bad {
            let e = g.check_read(path).unwrap_err();
            assert_eq!(e.say, "I am not allowed to open that.", "{path}");
        }
        assert_eq!(g.check_read("~/AppData/Roaming/Microsoft/Credentials/x").is_err(), cfg!(windows));
        for wallet in ["~/.local/share/kwalletd/kdewallet.kwl", "~/.local/share/keyrings/login.keyring"] {
            assert_eq!(g.check_read(wallet).is_err(), cfg!(target_os = "linux"), "{wallet}");
        }
    }

    #[test]
    fn write_policy() {
        let (_bed, g, home) = guard();
        assert_eq!(g.check_write("desktop/new.txt").unwrap(), home.join("Desktop/new.txt"));
        assert!(g.check_write("~/app/data/export.csv").is_ok());
        assert_eq!(g.check_write("/Volumes/Backup/x.txt").is_ok(), cfg!(unix));
        for path in [
            "/etc/hosts",
            "/usr/local/bin/tool",
            "/Volumes/Backup",
            "~/Library/Preferences/x.plist",
            "~/.alfred/lists.json",
            "~/app/config/protocols.yaml",
            "~/app/memory/x.json",
            "~/repo/src/main.rs",
        ] {
            let e = g.check_write(path).unwrap_err();
            assert_eq!(e.say, "I am not allowed to write there.", "{path}");
        }
        assert!(g.check_write("~/.ssh/authorized_keys").is_err());
        let startup = "~/AppData/Roaming/Microsoft/Windows/Start Menu/Programs/Startup/x.bat";
        assert_eq!(g.check_write(startup).is_err(), cfg!(windows));
        for startup in
            ["~/.config/autostart/x.desktop", "~/.local/bin/x", "~/.profile", "~/.bashrc", "~/.bash_aliases"]
        {
            assert_eq!(g.check_write(startup).is_err(), cfg!(target_os = "linux"), "{startup}");
        }
    }

    #[test]
    fn a_usb_stick_on_linux() {
        let (_bed, g, _) = guard();
        for (path, names) in [("/media", 0), ("/media/eva/STICK", 2), ("/run/media/eva/STICK/a.txt", 3)] {
            assert_eq!(below_media(Path::new(path)), Some(names), "{path}");
        }
        assert_eq!(below_media(Path::new("/mediathek/a")), None);
        let linux = cfg!(target_os = "linux");
        for stick in ["/media/no-such-user/STICK", "/run/media/no-such-user/STICK"] {
            assert_eq!(g.check_write(&format!("{stick}/a.txt")).is_ok(), linux, "{stick}");
            assert!(g.check_write(stick).is_err() && g.check_write(&format!("{stick}/../x")).is_err());
            assert_eq!(g.is_protected_root(Path::new(stick)), linux);
            assert!(!g.is_protected_root(&Path::new(stick).join("old")));
        }
    }

    #[test]
    fn a_folder_of_linux_that_differs_only_in_case_is_its_own() {
        let (_bed, mut g, home) = guard();
        g.paths.folders = vec![("Music", home.join("Musik"))];
        assert_eq!(g.resolve("~/music/a.mp3"), home.join("Musik/a.mp3"));
        std::fs::create_dir_all(home.join("music")).unwrap();
        let own = if cfg!(target_os = "linux") { "music" } else { "Musik" };
        assert_eq!(g.resolve("~/music/a.mp3"), home.join(own).join("a.mp3"));
        assert_eq!(g.resolve("~/Music/a.mp3"), home.join("Musik/a.mp3"));
    }

    #[test]
    fn folders_that_onedrive_holds() {
        let (bed, mut g, home) = guard();
        let cloud = home.join("OneDrive");
        let docs = bed.dir.join("disk/Docs"); // moved out of the home
        std::fs::create_dir_all(cloud.join("Desktop")).unwrap();
        std::fs::create_dir_all(&docs).unwrap();
        g.paths.folders = vec![("Desktop", cloud.join("Desktop")), ("Documents", docs.clone())];
        for said in ["desktop/a.txt", "a.txt", "~/Desktop/a.txt", "home/desktop/a.txt"] {
            assert_eq!(g.check_write(said).unwrap(), cloud.join("Desktop/a.txt"), "{said}");
        }
        assert_eq!(g.check_write("documents/a.txt").unwrap(), docs.join("a.txt"));
        assert_eq!(g.resolve("downloads/a.txt"), home.join("Downloads/a.txt"), "not moved");
        assert!(g.check_write(&bed.dir.join("disk/a.txt").to_string_lossy()).is_err());
        for whole in [&cloud, &cloud.join("Desktop"), &docs, &home.join("Desktop"), &home] {
            assert!(g.is_protected_root(whole), "{}", whole.display());
            assert!(whole == &cloud || g.notes_folder(&whole.to_string_lossy()).is_none());
        }
        assert!(!g.is_protected_root(&cloud.join("Desktop/old")));
    }

    #[test]
    fn another_drive_is_not_the_one_of_windows_or_the_home() {
        let other = |path: &str, home: &str| on_other_drive(Path::new(path), Path::new(home), "C:");
        let home = r"C:\Users\me";
        for yes in [r"D:\Backup\a.txt", r"e:\a.txt", r"\\?\D:\a.txt"] {
            assert!(other(yes, home), "{yes}");
        }
        for no in [r"D:\", "D:a.txt", r"C:\Windows\x", r"c:\x", r"\\server\share\x", "/etc/hosts"] {
            assert!(!other(no, home), "{no}");
        }
        assert!(!other(r"C:\Windows\x", r"D:\Users\me") && !other(r"D:\x", r"D:\Users\me"));
    }

    #[cfg(windows)]
    #[test]
    fn other_names_of_a_windows_folder_do_not_escape_the_policy() {
        let (_bed, g, home) = guard();
        // the test bed has the "\\?\" spelling, where Windows keeps the dot of ".ssh."
        let home = home.to_string_lossy().trim_start_matches(r"\\?\").to_owned();
        assert!(g.check_write("~/.gnupg./x").is_err(), "a closed folder that does not exist yet");
        assert!(g.check_read(&format!(r"{home}\.ssh.\id_rsa")).is_err());
        assert!(g.check_write(&format!(r"\\?\{home}\repo\x.rs")).is_err());
        assert!(g.is_protected_root(Path::new(&format!(r"\\?\{home}\repo"))));
        assert!(g.check_write(&format!(r"{home}\Documents\x.txt")).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn links_cannot_escape_the_policy() {
        let (_bed, g, home) = guard();
        std::os::unix::fs::symlink(home.join(".ssh"), home.join("Desktop/keys")).unwrap();
        std::os::unix::fs::symlink("loop", home.join("Desktop/loop")).unwrap();
        assert!(g.check_read("desktop/keys/id_rsa").is_err());
        assert!(g.check_write("desktop/keys/new").is_err());
        g.resolve("desktop/loop/x"); // ends
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn other_names_of_the_disk_do_not_escape_the_policy() {
        let (_bed, g, home) = guard();
        let alias = format!("/System/Volumes/Data{}", home.display());
        assert!(Path::new(&alias).is_dir());
        assert!(g.check_read(&format!("{alias}/.ssh/id_rsa")).is_err());
        assert!(g.check_write(&format!("{alias}/Library/x.plist")).is_err());
        assert!(g.check_read(&format!("{alias}/Documents/r.pdf")).is_ok());
        assert!(g.is_protected_root(Path::new(&alias)));
    }

    #[test]
    fn the_notes_folder_and_alfreds_own_data() {
        let (_bed, g, home) = guard();
        std::fs::create_dir_all(home.join("Documents/Vault")).unwrap();
        std::fs::write(home.join("Documents/a.md"), "x").unwrap();
        let at = |p: &str| home.join(p).to_string_lossy().into_owned();
        assert_eq!(g.notes_folder(&at("Documents/Vault")), Some(home.join("Documents/Vault")));
        std::fs::create_dir_all(home.join("Downloads")).unwrap();
        let ours = ["Desktop", "Documents", "Downloads"].map(at);
        for bad in ["", "  ", "/", &at(""), &at("Documents/a.md"), &at("Documents/gone"), &at(".ssh")]
            .into_iter()
            .chain(ours.iter().map(String::as_str))
        {
            assert_eq!(g.notes_folder(bad), None, "{bad}");
        }
        assert!(g.check_write(&at("Documents/Vault/new.md")).is_ok(), "nothing is chosen yet");
        let config = Config::new(g.paths.config_file(), None);
        config.set("notes_folder", at("Documents/Vault").into()).unwrap();
        let refused = g.check_write(&at("Documents/Vault/new.md")).unwrap_err();
        assert!(refused.say.contains("only read there") && g.check_write(&at("Documents/b.md")).is_ok());
        std::fs::create_dir_all(home.join("Documents/Vault/sub")).unwrap();
        assert!(g.is_protected_root(&home.join("Documents/Vault")), "nor moved as a whole");
        assert!(g.check_read(&at("Documents/Vault/new.md")).is_ok());
        for own in
            ["app/memory/x.json", "app/config/a.txt", ".alfred/lists.json", "Desktop/old/long_term.json"]
        {
            assert!(g.is_own_data(&home.join(own)), "{own}");
        }
        assert!(!g.is_own_data(&home.join("Documents/a.md")) && !g.is_own_data(&home.join("app/readme.md")));
    }

    #[test]
    fn protected_roots() {
        let (_bed, g, home) = guard();
        for d in ["", "Desktop", "Documents", "Downloads"] {
            assert!(g.is_protected_root(&home.join(d)), "{d}");
        }
        assert!(g.is_protected_root(Path::new("/")) && g.is_protected_root(Path::new("/Volumes/Backup")));
        assert!(!g.is_protected_root(&home.join("Desktop/old")));
    }

    #[test]
    fn folders_that_hold_alfred_are_protected() {
        let (_bed, _, home) = guard();
        let at = |p: &str| home.join("Desktop").join(p);
        for d in ["code/Alfred", "data/Alfred/data", "state/.alfred", "other"] {
            std::fs::create_dir_all(at(d)).unwrap();
        }
        let g =
            Guard::new(Paths::new(at("code/Alfred"), at("data/Alfred"), at("state/.alfred"), home.clone()));
        for d in ["code", "code/Alfred", "data", "data/Alfred", "state", "state/.alfred"] {
            assert!(g.is_protected_root(&at(d)), "{d}");
        }
        assert!(!g.is_protected_root(&at("data/Alfred/data")) && !g.is_protected_root(&at("other")));
    }
}
