//! The session bus, with the answers of KWin scripts, and the Wayland clipboard.
use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use alfred_core::platform::Guarded;
use alfred_core::{AlfredError, Core, Res};
use parking_lot::{Condvar, Mutex};
use wl_clipboard_rs::{copy, paste, utils::PASSWORD_MANAGER_HINT_MIME_TYPE};
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;

const KWIN: &str = "org.kde.KWin";
const SCRIPTING: (&str, &str) = ("/Scripting", "org.kde.kwin.Scripting");
const CALL: Duration = Duration::from_secs(5);

type Waiting = Arc<Mutex<HashMap<String, mpsc::Sender<String>>>>;

/// What scripts call at /alfred.
struct Answer(Waiting);
#[zbus::interface(name = "io.github.alfred.Answer")]
impl Answer {
    #[zbus(name = "answer")]
    fn answer(&self, id: String, text: String) {
        if let Some(to) = self.0.lock().get(&id) {
            let _ = to.send(text); // nobody waits any longer
        }
    }
}

pub struct Bus {
    pub(super) core: Arc<Core>,
    link: Mutex<Option<Connection>>,
    waiting: Waiting,
    pub(super) remote: Mutex<super::portal::Remote>,
    pub(super) answered: Condvar,
}

pub(super) fn failed(e: impl std::fmt::Display) -> AlfredError {
    log::warn!("session bus: {e}");
    AlfredError::user("The desktop did not answer me.")
}
pub(super) fn next(what: &str) -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    format!("alfred_{what}_{}_{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed))
}

/// A script in KWin; dropping it ends the script.
struct Loaded {
    link: Connection,
    waiting: Waiting,
    name: String,
    file: PathBuf,
}
impl Drop for Loaded {
    fn drop(&mut self) {
        self.waiting.lock().remove(&self.name);
        let (at, face) = SCRIPTING;
        let _ = self.link.call_method(Some(KWIN), at, Some(face), "unloadScript", &(self.name.as_str(),));
        let _ = std::fs::remove_file(&self.file);
    }
}

impl Bus {
    pub fn new(core: &Arc<Core>) -> Self {
        Self {
            core: core.clone(),
            link: Mutex::default(),
            waiting: Waiting::default(),
            remote: Mutex::default(),
            answered: Condvar::new(),
        }
    }
    pub(super) fn link(&self) -> Res<Connection> {
        let mut link = self.link.lock();
        if let Some(open) = link.as_ref().filter(|c| !c.is_closed()) {
            return Ok(open.clone());
        }
        let new = Builder::session()
            .and_then(|b| b.method_timeout(CALL).serve_at("/alfred", Answer(self.waiting.clone())))
            .and_then(Builder::build)
            .map_err(failed)?;
        Ok(link.insert(new).clone())
    }
    pub fn has_kwin(&self) -> bool {
        let there = |c: Connection| {
            let bus = "org.freedesktop.DBus";
            let r = c.call_method(Some(bus), "/org/freedesktop/DBus", Some(bus), "NameHasOwner", &(KWIN,));
            r.and_then(|m| m.body().deserialize::<bool>())
        };
        self.link().is_ok_and(|c| there(c).unwrap_or(false))
    }
    /// KWin takes a script only as a file, and may read it after this returns.
    fn load(&self, code: &str) -> Res<(Loaded, mpsc::Receiver<String>)> {
        let (link, name) = (self.link()?, next("kwin"));
        let me = link.unique_name().map(|n| n.to_string()).unwrap_or_default();
        let folder = self.core.paths.cache_dir();
        let file = folder.join(format!("{name}.js"));
        std::fs::create_dir_all(&folder).map_err(failed)?;
        std::fs::write(&file, format!("const ME = {me:?}, ID = {name:?};\n{code}")).map_err(failed)?;
        let (to, answers) = mpsc::channel();
        self.waiting.lock().insert(name.clone(), to);
        let loaded = Loaded { link: link.clone(), waiting: self.waiting.clone(), name, file };
        let path = loaded.file.to_string_lossy();
        let (at, face) = SCRIPTING;
        let id = link
            .call_method(Some(KWIN), at, Some(face), "loadScript", &(&*path, loaded.name.as_str()))
            .and_then(|m| m.body().deserialize::<i32>())
            .map_err(failed)?;
        let script = format!("/Scripting/Script{id}");
        link.call_method(Some(KWIN), script, Some("org.kde.kwin.Script"), "run", &()).map_err(failed)?;
        Ok((loaded, answers))
    }
    /// Runs a script that tells one thing, and returns that.
    pub fn script(&self, code: &str) -> Res<String> {
        let (_loaded, answers) = self.load(code)?;
        answers.recv_timeout(CALL).map_err(failed)
    }
    /// Runs a script that stays, and calls `f` with everything it tells.
    pub fn watch(me: &Arc<Self>, code: &str, f: Box<dyn Fn(String) + Send>) -> Guarded {
        let Ok((loaded, answers)) = me.load(code) else { return Guarded { undo: None } };
        // Not on the thread of the bus: `f` may ask KWin something itself.
        me.core.workers.spawn("front-window", Box::new(move || answers.iter().for_each(f)));
        Guarded { undo: Some(Box::new(move || drop(loaded))) }
    }
}

/// The text, and whether a password manager put it there.
pub fn clipboard_get(core: &Core) -> Res<(String, bool)> {
    use paste::{ClipboardType::Regular, Error, MimeType, Seat::Unspecified};
    let empty = |e: &Error| matches!(e, Error::NoSeats | Error::ClipboardEmpty | Error::NoMimeType);
    let secret = match paste::get_mime_types(Regular, Unspecified) {
        Ok(types) => types.contains(PASSWORD_MANAGER_HINT_MIME_TYPE),
        Err(e) if empty(&e) => return Ok(Default::default()),
        Err(e) => return Err(failed(e)),
    };
    let mut pipe = match paste::get_contents(Regular, Unspecified, MimeType::Text) {
        Ok((pipe, _)) => pipe,
        Err(e) if empty(&e) => return Ok(Default::default()),
        Err(e) => return Err(failed(e)),
    };
    // The app that has the text writes it, and one that hangs never does.
    let (to, text) = mpsc::channel();
    let read = move || {
        let mut all = vec![];
        let _ = to.send(pipe.read_to_end(&mut all).map(|_| all));
    };
    core.workers.spawn("clipboard-read", Box::new(read));
    let all = text.recv_timeout(CALL).map_err(failed)?.map_err(failed)?;
    Ok((String::from_utf8_lossy(&all).into_owned(), secret))
}
/// Alfred serves the text until something else is copied; Klipper keeps it after he quits.
pub fn clipboard_set(text: &str, secret: bool) -> Res<()> {
    let mut how = copy::Options::new();
    how.sensitive(secret);
    how.copy(copy::Source::Bytes(text.as_bytes().into()), copy::MimeType::Text).map_err(failed)
}
