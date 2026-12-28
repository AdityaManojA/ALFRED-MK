//! Every path the app uses. Never the cwd.
use std::path::{Path, PathBuf};

use crate::Res;
use crate::store::{JsonExt, atomic_write_json, read_json};

#[derive(Clone, Debug)]
pub struct Paths {
    code: PathBuf,
    data: PathBuf,
    home: PathBuf,
    user: PathBuf,
    /// Where Windows and Linux have the user's folders: OneDrive or another disk may hold them, and Linux
    /// names them in the user's language.
    pub(crate) folders: Vec<(&'static str, PathBuf)>,
}

impl Paths {
    /// code: assets/, Icons/, models/, config/*.png, spec/prompt.txt. data: the user's config/,
    /// memory/, data/. home: ~/.alfred. user: the OS home directory.
    pub fn new(code: PathBuf, data: PathBuf, home: PathBuf, user: PathBuf) -> Self {
        Self { code, data, home, user, folders: vec![] }
    }
    /// Real roots, in the search order of RUST_ARCHITECTURE.md section 5.
    pub fn discover() -> Self {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let user = std::env::home_dir().unwrap_or_else(std::env::temp_dir);
        // Not on Windows: canonicalize gives \\?\C:\..., which no path of the user looks like.
        let exe = std::env::current_exe().and_then(|p| if cfg!(windows) { Ok(p) } else { p.canonicalize() });
        let exe = exe.unwrap_or_default();
        let (code, bundled) = find_code(var("ALFRED_CODE").as_deref(), &exe, &user);
        let home = user.join(".alfred");
        let data = find_data(var("ALFRED_ROOT").as_deref(), &code, bundled, &home, &user);
        Self { folders: known_folders(), ..Self::new(code, data, home, user) }
    }

    pub fn code_root(&self) -> &Path {
        &self.code
    }
    pub fn data_root(&self) -> PathBuf {
        self.data.clone()
    }
    pub fn home_root(&self) -> &Path {
        &self.home
    }
    pub fn user_home(&self) -> &Path {
        &self.user
    }
    /// The user's real "Desktop", "Documents", "Downloads", "Pictures", "Music" or "Videos". Any other name,
    /// and every name on macOS, is that folder in the home directory.
    pub fn user_folder(&self, name: &str) -> PathBuf {
        let known = self.folders.iter().find(|f| f.0 == name);
        known.map_or_else(|| self.user.join(name), |f| f.1.clone())
    }
    /// Writes ~/.alfred/root.json {"root": ...} atomically. It counts from the next start: Config is
    /// bound to the old folder, and switching the rest now would split the user's data over two.
    pub fn remember_data_root(&self, path: &Path) -> Res<()> {
        let root = serde_json::json!({"root": path.to_string_lossy()});
        atomic_write_json(&self.home.join("root.json"), &root, 2)
    }

    // under data_root()
    pub fn config_file(&self) -> PathBuf {
        self.data_root().join("config/api_keys.json")
    }
    pub fn memory_file(&self) -> PathBuf {
        self.data_root().join("memory/long_term.json")
    }
    pub fn clipboard_file(&self) -> PathBuf {
        self.data_root().join("memory/clipboard_history.json")
    }
    pub fn playlist_file(&self) -> PathBuf {
        self.data_root().join("config/music_playlist.json")
    }
    pub fn intel_notes_file(&self) -> PathBuf {
        self.data_root().join("config/intel_notes.json")
    }
    pub fn data_file(&self, name: &str) -> PathBuf {
        self.data_root().join("data").join(name)
    }
    /// Existing files, lowest priority first: code config/, data config/, then
    /// data config/users/<safe user>/protocols.yaml.
    pub fn protocols_files(&self, user_name: &str) -> Vec<PathBuf> {
        let safe: String =
            user_name.chars().filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_')).collect();
        let user = match safe.trim_end().replace(' ', "_") {
            u if u.is_empty() => "default_user".to_owned(), // directory naming of the first Alfred
            u => u,
        };
        let conf = self.data_root().join("config");
        let mut files = vec![
            self.code.join("config/protocols.yaml"),
            conf.join("protocols.yaml"),
            conf.join("users").join(user).join("protocols.yaml"),
        ];
        files.dedup();
        files.retain(|p| p.is_file());
        files
    }

    // under home_root()
    pub fn store_file(&self, name: &str) -> PathBuf {
        self.home.join(format!("{name}.json"))
    }
    pub fn log_dir(&self) -> PathBuf {
        self.home.join("logs")
    }
    pub fn crash_log(&self) -> PathBuf {
        self.home.join("crashes.log")
    }
    pub fn voice_profiles_dir(&self) -> PathBuf {
        self.home.join("voice_profiles")
    }
    pub fn secrets_file(&self) -> PathBuf {
        self.home.join("secrets.env")
    }
    pub fn cache_dir(&self) -> PathBuf {
        self.home.join("cache")
    }

    // under code_root()
    pub fn icon(&self, name: &str) -> PathBuf {
        self.code.join("Icons").join(name)
    }
    pub fn model(&self, name: &str) -> PathBuf {
        self.code.join("models").join(name)
    }
    pub fn font_file(&self) -> PathBuf {
        self.code.join("assets/fonts/PlusJakartaSans[wght].ttf")
    }
    /// config/batman_logo.png, else config/alfred_bg.png.
    pub fn emblem_file(&self) -> PathBuf {
        let logo = self.code.join("config/batman_logo.png");
        if logo.is_file() { logo } else { self.code.join("config/alfred_bg.png") }
    }
}

#[cfg(not(windows))]
fn known_folders() -> Vec<(&'static str, PathBuf)> {
    if !cfg!(target_os = "linux") {
        return vec![];
    }
    let user = std::env::home_dir().unwrap_or_default();
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let file = config.unwrap_or_else(|| user.join(".config")).join("user-dirs.dirs");
    user_dirs(&std::fs::read_to_string(file).unwrap_or_default(), &user)
}
/// The folders in the text of user-dirs.dirs: XDG_DESKTOP_DIR="$HOME/Schreibtisch". The home itself there means
/// "switched off"; neither it nor a folder that holds it may count as a folder to save in.
#[cfg(not(windows))]
fn user_dirs(text: &str, user: &Path) -> Vec<(&'static str, PathBuf)> {
    let keys = [
        ("Desktop", "XDG_DESKTOP_DIR"),
        ("Documents", "XDG_DOCUMENTS_DIR"),
        ("Downloads", "XDG_DOWNLOAD_DIR"),
        ("Pictures", "XDG_PICTURES_DIR"),
        ("Music", "XDG_MUSIC_DIR"),
        ("Videos", "XDG_VIDEOS_DIR"),
    ];
    let place = |line: &str, key: &str| {
        let value = line.trim().strip_prefix(key)?.trim_start().strip_prefix('=')?.trim();
        let value = value.strip_prefix('"')?.strip_suffix('"')?;
        let (base, rest) = value.strip_prefix("$HOME/").map_or((Path::new(""), value), |rest| (user, rest));
        let (mut plain, mut chars) = (String::new(), rest.chars());
        while let Some(c) = chars.next() {
            plain.extend(if c == '\\' { chars.next() } else { Some(c) }); // the file escapes " $ ` and \
        }
        Some(base.join(plain)).filter(|p| p.is_absolute() && !user.starts_with(p))
    };
    // the last line counts, as in xdg-user-dir
    keys.iter()
        .filter_map(|(name, key)| Some((*name, text.lines().rev().find_map(|l| place(l, key))?)))
        .collect()
}
#[cfg(windows)]
fn known_folders() -> Vec<(&'static str, PathBuf)> {
    use std::ffi::{OsString, c_void};
    use std::os::windows::ffi::OsStringExt;
    #[repr(C)]
    struct Guid(u32, u16, u16, [u8; 8]);
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetKnownFolderPath(id: *const Guid, flags: u32, token: *mut c_void, path: *mut *mut u16) -> i32;
    }
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(memory: *const c_void);
    }
    const DONT_VERIFY: u32 = 0x4000; // a folder on a disk that is not connected is still the right one
    let ids = [
        ("Desktop", Guid(0xb4bfcc3a, 0xdb2c, 0x424c, 0xb029_7fe9_9a87_c641_u64.to_be_bytes())),
        ("Documents", Guid(0xfdd39ad0, 0x238f, 0x46af, 0xadb4_6c85_4803_69c7_u64.to_be_bytes())),
        ("Downloads", Guid(0x374de290, 0x123f, 0x4565, 0x9164_39c4_925e_467b_u64.to_be_bytes())),
        ("Pictures", Guid(0x33e28130, 0x4e1e, 0x4676, 0x835a_9839_5c3b_c3bb_u64.to_be_bytes())),
        ("Music", Guid(0x4bd8d571, 0x6d19, 0x48d3, 0xbe97_4222_2008_0e43_u64.to_be_bytes())),
        ("Videos", Guid(0x18989b1d, 0x99b5, 0x455b, 0x841c_ab7c_74e4_ddfc_u64.to_be_bytes())),
    ];
    let place = |id: &Guid| {
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: `id` and `text` outlive the call; on success `text` is a string that ends in 0. The
        // caller frees it with CoTaskMemFree in every case, which accepts null.
        unsafe {
            let done = SHGetKnownFolderPath(id, DONT_VERIFY, std::ptr::null_mut(), &mut text);
            let path = (done == 0 && !text.is_null()).then(|| {
                let len = (0..).take_while(|&i| *text.add(i) != 0).count();
                PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(text, len)))
            });
            CoTaskMemFree(text.cast_const().cast());
            path.filter(|p| p.is_absolute())
        }
    };
    ids.iter().filter_map(|(name, id)| Some((*name, place(id)?))).collect()
}

const KEYS: &str = "config/api_keys.json";

fn expand(path: &str, user: &Path) -> PathBuf {
    match path.trim().strip_prefix('~') {
        Some(rest) => user.join(rest.trim_start_matches('/')),
        None => path.trim().into(),
    }
}
/// The code root, and whether it is inside an app bundle.
fn find_code(env: Option<&str>, exe: &Path, user: &Path) -> (PathBuf, bool) {
    if let Some(p) = env {
        return (expand(p, user), false);
    }
    let beside = exe.parent().unwrap_or(Path::new(""));
    if let Some(res) = beside.parent().map(|c| c.join("Resources"))
        && res.join("models").is_dir()
    {
        return (res, true);
    }
    let is_root = |d: &&Path| d.join("models").is_dir() && d.join("spec/prompt.txt").is_file();
    (exe.ancestors().skip(1).find(is_root).unwrap_or(beside).to_owned(), false)
}
/// The search order of RUST_ARCHITECTURE.md section 5. Reads no key file.
fn find_data(env: Option<&str>, code: &Path, bundled: bool, home: &Path, user: &Path) -> PathBuf {
    if let Some(p) = env {
        return expand(p, user);
    }
    let saved = read_json(&home.join("root.json"), serde_json::json!({}), false).unwrap_or_default();
    let packed = std::fs::read_to_string(code.join("data_root.txt")).unwrap_or_default();
    for root in [saved.s("root"), &packed] {
        let root = expand(root, user);
        if root.is_absolute() && root.is_dir() {
            return root;
        }
    }
    if code.join(KEYS).is_file() {
        return code.to_owned();
    }
    let newest = |d: &PathBuf| {
        let keys = d.join(KEYS).metadata().and_then(|m| m.modified()).ok();
        (d.join("memory/long_term.json").is_file(), keys)
    };
    let sibling = std::fs::read_dir(code.parent().unwrap_or(code))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("Alfred-Mark-"))
        .map(|e| e.path())
        .filter(|d| d != code && d.join(KEYS).is_file())
        .max_by_key(newest);
    sibling.unwrap_or_else(|| if bundled { home.join("data") } else { code.to_owned() })
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, SystemTime};

    fn touch(p: &Path, text: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    fn checkout(root: &Path, memory: bool, age_s: u64) {
        touch(&root.join(KEYS), "{}");
        let at = SystemTime::now() - Duration::from_secs(age_s);
        fs::File::options().write(true).open(root.join(KEYS)).unwrap().set_modified(at).unwrap();
        if memory {
            touch(&root.join("memory/long_term.json"), "{}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_names_its_user_folders() {
        let found: Vec<_> = known_folders().into_iter().map(|f| f.0).collect();
        assert_eq!(found, ["Desktop", "Documents", "Downloads", "Pictures", "Music", "Videos"]);
    }

    #[cfg(not(windows))]
    #[test]
    fn linux_names_its_user_folders_in_a_file() {
        let text = r#"# written by xdg-user-dirs-update
XDG_DESKTOP_DIR="$HOME/Desktop"
XDG_DESKTOP_DIR="$HOME/Schreibtisch"
#XDG_MUSIC_DIR="$HOME/Musik"
XDG_DOWNLOAD_DIR="/daten/Meine \"Downloads\""
XDG_DOCUMENTS_DIR="$HOME/"
XDG_PICTURES_DIR="Bilder"
XDG_VIDEOS_DIR="/home"
"#;
        let found = user_dirs(text, Path::new("/home/eva"));
        let want = [("Desktop", "/home/eva/Schreibtisch"), ("Downloads", "/daten/Meine \"Downloads\"")];
        assert_eq!(found, want.map(|(name, path)| (name, PathBuf::from(path))));
        assert!(user_dirs("", Path::new("/home/eva")).is_empty());
    }

    #[test]
    fn data_root_search_order() {
        let tmp = tempfile::tempdir().unwrap();
        let (code, home, user) = (tmp.path().join("p/Alfred-Rust"), tmp.path().join("h"), tmp.path());
        fs::create_dir_all(&code).unwrap();
        let find = |env| find_data(env, &code, false, &home, user);
        assert_eq!(find(None), code);
        assert_eq!(find_data(None, &code, true, &home, user), home.join("data"));
        let at = |n: &str| tmp.path().join("p").join(n);
        checkout(&at("Alfred-Mark-VII"), false, 500);
        checkout(&at("Alfred-Mark-VIII"), false, 100);
        checkout(&at("Other-App"), true, 1);
        fs::create_dir_all(at("Alfred-Mark-X")).unwrap();
        assert_eq!(find(None), at("Alfred-Mark-VIII")); // the newest key file
        checkout(&at("Alfred-Mark-VI"), true, 900);
        assert_eq!(find(None), at("Alfred-Mark-VI")); // memory beats newer keys
        checkout(&code, false, 1);
        assert_eq!(find(None), code);
        let packed = tmp.path().join("packed");
        fs::create_dir_all(&packed).unwrap();
        touch(&code.join("data_root.txt"), &format!("{}\n", packed.display()));
        assert_eq!(find(None), packed);
        let saved = tmp.path().join("saved");
        touch(&home.join("root.json"), &serde_json::json!({"root": saved}).to_string());
        assert_eq!(find(None), packed); // the remembered directory is gone
        fs::create_dir_all(&saved).unwrap();
        assert_eq!(find(None), saved);
        assert_eq!(find(Some("~/env")), user.join("env"));
    }

    #[test]
    fn code_root_search_order() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        touch(&root.join("repo/spec/prompt.txt"), "");
        fs::create_dir_all(root.join("repo/models")).unwrap();
        let exe = root.join("repo/target/debug/alfred");
        assert_eq!(find_code(None, &exe, root), (root.join("repo"), false));
        assert_eq!(find_code(Some("~/x"), &exe, root), (root.join("x"), false));
        fs::create_dir_all(root.join("A.app/Contents/Resources/models")).unwrap();
        let exe = root.join("A.app/Contents/MacOS/alfred");
        assert_eq!(find_code(None, &exe, root), (root.join("A.app/Contents/Resources"), true));
    }

    #[test]
    fn a_remembered_data_root_counts_from_the_next_start() {
        let bed = crate::testkit::TestBed::new();
        let (paths, other) = (&bed.core.paths, bed.dir.join("other"));
        let before = paths.config_file();
        fs::create_dir_all(&other).unwrap();
        paths.remember_data_root(&other).unwrap();
        assert_eq!(paths.config_file(), before);
        assert_eq!(find_data(None, paths.code_root(), false, paths.home_root(), &bed.dir), other);
    }

    #[test]
    fn protocols_lowest_priority_first() {
        let bed = crate::testkit::TestBed::new();
        let conf = bed.core.paths.data_root().join("config");
        let shipped = bed.core.paths.code_root().join("config/protocols.yaml");
        assert_eq!(bed.core.paths.protocols_files(""), std::slice::from_ref(&shipped));
        let (own, user) = (conf.join("protocols.yaml"), conf.join("users/Bruce_Wayne/protocols.yaml"));
        touch(&own, "");
        touch(&user, "");
        assert_eq!(bed.core.paths.protocols_files("Bruce Wayne!"), [shipped, own, user]);
    }
}
