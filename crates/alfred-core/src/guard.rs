//! Path policy for tools that touch files.
use std::path::{Path, PathBuf};

use crate::paths::Paths;
use crate::{Res, bail};

#[derive(Clone)]
pub struct Guard {
    paths: Paths,
}
impl Guard {
    pub fn new(paths: Paths) -> Self {
        Self { paths }
    }
    /// Expands ~ and desktop, downloads, documents, pictures, music, videos, home (also
    /// "desktop/sub/file"). Relative paths resolve against ~/Desktop. Never the cwd. Symlinks
    /// are resolved for the part of the path that exists.
    pub fn resolve(&self, path: &str) -> PathBuf {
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
            _ => return real(&home.join("Desktop").join(text)),
        };
        real(&home.join(folder).join(rest.trim_start_matches('/')))
    }
    /// "I am not allowed to open that." for ~/.ssh, ~/.gnupg, keychains, ~/.alfred/secrets.env,
    /// ~/.alfred/phone_cert and any file named api_keys.<...>, damaged copies included.
    pub fn check_read(&self, path: &str) -> Res<PathBuf> {
        let (found, home) = (self.resolve(path), self.paths.user_home());
        let closed = [
            home.join(".ssh"),
            home.join(".gnupg"),
            home.join("Library/Keychains"),
            "/Library/Keychains".into(),
            self.paths.secrets_file(),
            self.paths.home_root().join("phone_cert"),
            self.paths.config_file(),
        ];
        let keys = found
            .file_name()
            .is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().starts_with("api_keys."));
        if keys || closed.iter().any(|d| inside(&found, d)) {
            bail!("I am not allowed to open that.");
        }
        Ok(found)
    }
    /// As check_read, and inside the user's home or /Volumes/<x>, outside ~/Library, ~/.alfred,
    /// the data root's config/ and memory/, and the code root. "I am not allowed to write there."
    pub fn check_write(&self, path: &str) -> Res<PathBuf> {
        let (found, home) = (self.check_read(path)?, self.paths.user_home());
        let on_volume = found.strip_prefix("/Volumes").is_ok_and(|p| p.components().count() > 1);
        let data = self.paths.data_root();
        let closed = [
            home.join("Library"),
            self.paths.home_root().to_owned(),
            data.join("config"),
            data.join("memory"),
            self.paths.code_root().to_owned(),
        ];
        if !(inside(&found, home) || on_volume) || closed.iter().any(|d| inside(&found, d)) {
            bail!("I am not allowed to write there.");
        }
        Ok(found)
    }
    /// Home, Desktop, Documents, Downloads, /, a volume root, and any folder that is or holds
    /// the code root, data root or ~/.alfred: never movable or deletable.
    pub fn is_protected_root(&self, path: &Path) -> bool {
        let (found, home) = (real(path), self.paths.user_home());
        ["", "Desktop", "Documents", "Downloads"].iter().any(|d| same(&found, &real(&home.join(d))))
            || found.parent().is_none_or(|p| fold(p) == fold(Path::new("/Volumes")))
            // check_write only refuses what is inside a closed root, not what contains one
            || [self.paths.code_root(), &self.paths.data_root(), self.paths.home_root()]
                .iter()
                .any(|r| inside(&real(r), &found))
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
/// macOS and Windows disks ignore case: "~/.SSH" is "~/.ssh" there.
fn fold(path: &Path) -> PathBuf {
    if cfg!(target_os = "linux") {
        return path.to_owned();
    }
    path.to_string_lossy().to_uppercase().to_lowercase().into()
}
fn same(a: &Path, b: &Path) -> bool {
    fold(a) == fold(b) || file_id(a).is_some_and(|id| file_id(b) == Some(id))
}
fn inside(path: &Path, root: &Path) -> bool {
    let root = real(root);
    path.ancestors().any(|p| same(p, &root))
}
/// macOS shows one folder under several names that are not links ("/System/Volumes/Data/Users").
#[cfg(unix)]
fn file_id(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    path.metadata().ok().map(|m| (m.dev(), m.ino()))
}
#[cfg(not(unix))]
fn file_id(_path: &Path) -> Option<(u64, u64)> {
    None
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
    }

    #[test]
    fn write_policy() {
        let (_bed, g, home) = guard();
        assert_eq!(g.check_write("desktop/new.txt").unwrap(), home.join("Desktop/new.txt"));
        assert!(g.check_write("~/app/data/export.csv").is_ok());
        assert!(g.check_write("/Volumes/Backup/x.txt").is_ok());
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
