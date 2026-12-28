# Alfred in Rust: Contracts

Binding for every crate. The architecture, crate list and reasons are in
`docs/RUST_ARCHITECTURE.md`. Where the two differ, this file wins.

**Status of the code below.** The foundation is built: alfred-core and alfred-ui-kit are complete
and tested. Their blocks here are copied by script from the source, without the tests; a body that
says `/* see the source */` was left out for length. The other crates are compiling skeletons:
`register` and `install` add nothing yet, and an entry point that returns something has a `todo!()`
body. The owner of each crate replaces it, and no `todo!()` may be left when a package is reported
done. **Section 10 holds what was learned while building this: read it first.**

**Where behaviour comes from**, highest first:
1. this file;
2. the Python remake, `/Users/aditya/Desktop/Projects/Alfred-Mark-XI/alfred/` (read only). It is
   the source of truth for sentences, limits, URLs, JSON shapes and edge cases;
3. `spec/python-docs/CONTRACTS.md` and `ARCHITECTURE.md` (the Python remake's own contracts);
4. `spec/legacy_tools.json` for tool names, parameters, types, required lists, behavior and
   scheduling, and `spec/prompt.txt` for the system prompt.

Port behaviour, not syntax. The Python tests in `/Users/aditya/Desktop/Projects/Alfred-Mark-XI/tests/`
show the intended results; port the cases that still mean something.

## 1. Rules

### 1.1 Working rules (every agent)

- User data must keep working unchanged: config/api_keys.json (secrets: note key names only, NEVER
  print values), memory/long_term.json, ~/.alfred/*.json stores, ~/.alfred/voice_profiles,
  config/music_playlist.json, config/protocols.yaml. Same file formats as the Python remake
  reads/writes; atomic writes. No test and no agent opens the real files.
- The machine is short on RAM and shared. All cargo commands use the one shared target dir (default
  /Users/aditya/Desktop/Projects/Alfred-Rust/target); cargo serialises on a lock, so waits are
  normal: never set a private CARGO_TARGET_DIR, never kill another cargo. Build/test ONLY your own
  crate: `cargo check -p <crate>`, `cargo test -p <crate>`. Never run --workspace or --release
  unless you are told you are the foundation or wiring agent.
- Never launch the app or any GUI window, never open the microphone or speaker, never hit the real
  network in tests (use the fakes/traits from alfred-core), never run commands that change git
  state, never touch files outside your package's owned files.
- Other crates are being written at the same time. Code against this file, not against their
  current content. Contract problems go in your report, not into other people's files.
- No stubs, no todo!(), no unimplemented!(), no "not supported yet" for behaviour the Python remake
  has, unless RUST_ARCHITECTURE.md section 9 says it is dropped.
- Finish only when `cargo test -p <your crate>` passes and `cargo check -p <your crate>` has no
  errors. Report honestly: what works, the test result line, what you skipped, contract problems.

### 1.2 Code rules

1. Edition 2024. Run `cargo fmt -p <your crate>` before you finish. No file over 800 lines.
2. `unsafe` only where FFI demands it, with a one-line `// SAFETY:` comment.
3. No `unwrap()`/`expect()`/indexing that can fail at runtime (I/O, parsing, user input) outside
   tests. `value["key"]` on a `serde_json::Value` is fine for reading: it gives Null.
4. Locks are `parking_lot`. Never hold one while calling a trait object, publishing an event or
   running a callback.
5. No process globals (`static` state, `LazyLock` services). Everything hangs off `Arc<Core>` or
   your own struct, because tests run in parallel. Exceptions: compiled regexes, and the single
   `ort` environment in alfred-wake.
6. Single seams. `std::process` only in alfred-core `proc.rs`; `reqwest` only in `net.rs`; `ort`
   only in alfred-wake; `cpal` only in alfred-audio; `tokio-tungstenite` only in alfred-gemini;
   egui only in the UI crates. Local time comes from `core.clock`, never `Local::now()`.
7. Nothing polls. Waiting is a channel, a condvar, `core.timers.after` or a tokio timer. No
   `std::thread::sleep` outside `store.rs` and `RealClock`; a tool pauses with `ctx.wait(secs)`.
8. Tools and services are blocking functions on worker threads. They never run on the tokio runtime
   and never on the UI thread. Async exists in three crates only: alfred-gemini (link),
   alfred-session, alfred-phone. `core.net` must never be called from an async task
   (reqwest::blocking panics there): use `tokio::task::spawn_blocking`.
9. A feature crate depends on alfred-core and third-party crates only, never on another alfred
   crate. Reach others through `ctx.services`, `ctx.platform`, `core.bus`.
10. Every tool returns a short speakable string: plain sentences, facts only, no markdown, no emoji,
    no "sir", no instruction aimed at the model except the documented bracket tags. Under 600
    characters unless the user asked for a list (hard cap 4,000, applied by the registry).
11. Errors are sentences: `bail!("...")` or `user!("...")`. `?` on an io or JSON error becomes
    `Tool '<name>' failed: <error>`; use it only where that is good enough to say. No error text
    carries a secret or a full home path.
12. Tool names and JSON parameter schemas equal spec/legacy_tools.json exactly. Descriptions come
    from the Python remake and are at most 400 characters.
13. Destructive actions go through `ctx.confirm`. Its return value is the tool's return value,
    unchanged.
14. No shell. Arguments are argv entries. AppleScript goes through `proc.osascript` with values as
    argv; the few places that need a literal use `proc::as_quote`. Values that go into page
    JavaScript are encoded with `serde_json::to_string`.
15. Log with the `log` macros: `log::info!("tool.done name={name} ms={ms}")`. No `println!`. Never
    log prompt text, message bodies, addresses or secrets. Two exceptions, both owner-only files:
    the conversation goes to chat.log through `logging::chat`, and browser_task, app_task and delegate_task
    trace their goal, steps and page addresses in alfred.log (with ALFRED_DEBUG=1 or --browser-task also
    the text the model saw). Neither may hold a password field's text. Of a private turn, and of a job that
    works with what others found (`Given::found`), only the kind of each step is traced.
16. OS code sits behind `#[cfg(target_os = "...")]`; the other branch compiles and answers
    `AlfredError::unsupported()`. Never `compile_error!`. alfred-platform-mac and alfred-mac-drivers
    are empty crates elsewhere (`#![cfg(target_os = "macos")]`, also in each file under `tests/`).
17. A name the .gitignore swallows never gets committed: no directory called `bin`, `build`, `dist`
    or `logs`, no file name containing `secret`, `api_key` or `credentials` with a .json ending.
18. Comments say why, in one line. A known limit is written
    `// shortcut: <the limit>, <when to upgrade>`.

### 1.3 Cargo files

The root manifest, `Cargo.lock` and one compiling skeleton crate per package, with its dependencies
in place, exist. Your own crate's `Cargo.toml` is yours: you may drop a dependency or add
one that is **already in `[workspace.dependencies]`** (`x.workspace = true`). New third-party
crates, version changes and feature changes are not allowed; report the need instead. macOS-only
crates go under `[target.'cfg(target_os = "macos")'.dependencies]`.

## 2. Workspace manifest

#### `Cargo.toml` (root)

`crates/*` picks up every crate, so nobody edits this file to add one.

```toml
[workspace]
resolver = "3"
members = ["crates/*"]

[workspace.package]
version = "12.0.0"
edition = "2024"
license-file = "LICENSE"
publish = false

[workspace.dependencies]
alfred-core = { path = "crates/alfred-core" }
alfred-ui-kit = { path = "crates/alfred-ui-kit" }
alfred-audio = { path = "crates/alfred-audio" }
alfred-gemini = { path = "crates/alfred-gemini" }
alfred-mac-drivers = { path = "crates/alfred-mac-drivers" }
alfred-media = { path = "crates/alfred-media" }
alfred-music = { path = "crates/alfred-music" }
alfred-phone = { path = "crates/alfred-phone" }
alfred-platform-mac = { path = "crates/alfred-platform-mac" }
alfred-platform-other = { path = "crates/alfred-platform-other" }
alfred-schedule = { path = "crates/alfred-schedule" }
alfred-session = { path = "crates/alfred-session" }
alfred-tools-agents = { path = "crates/alfred-tools-agents" }
alfred-tools-comms = { path = "crates/alfred-tools-comms" }
alfred-tools-computer = { path = "crates/alfred-tools-computer" }
alfred-tools-everyday = { path = "crates/alfred-tools-everyday" }
alfred-tools-files = { path = "crates/alfred-tools-files" }
alfred-tools-money = { path = "crates/alfred-tools-money" }
alfred-tools-notes = { path = "crates/alfred-tools-notes" }
alfred-tools-system = { path = "crates/alfred-tools-system" }
alfred-tools-web = { path = "crates/alfred-tools-web" }
alfred-ui = { path = "crates/alfred-ui" }
alfred-ui-panels = { path = "crates/alfred-ui-panels" }
alfred-vision = { path = "crates/alfred-vision" }
alfred-wake = { path = "crates/alfred-wake" }
alfred-watch = { path = "crates/alfred-watch" }
serde = { version = "1", features = ["derive"] }
serde_json = { version = "1.0.157", features = ["preserve_order"] }
serde_norway = "0.9.42"
chrono = { version = "0.4.46", default-features = false, features = ["clock", "std"] }
chrono-tz = "0.10.4"
log = "0.4.35"
parking_lot = "0.12"
regex = "1.13"
url = "2.5.9"
base64 = "0.22"
rand = "0.9"
sha2 = "0.10"
md-5 = "0.10"
libc = "0.2"
tempfile = "3.27"
tokio = { version = "1.55", features = ["rt-multi-thread", "macros", "sync", "time", "net", "io-util"] }
futures-util = { version = "0.3", default-features = false, features = ["sink", "std"] }
tokio-tungstenite = { version = "0.30", default-features = false, features = ["connect", "handshake", "rustls-tls-webpki-roots"] }
rustls = { version = "0.23", default-features = false, features = ["ring", "std", "tls12"] }
reqwest = { version = "0.13.5", default-features = false, features = ["blocking", "rustls-no-provider", "gzip", "http2"] }
axum = { version = "0.8.9", default-features = false, features = ["http1", "json", "tokio", "ws"] }
axum-server = { version = "0.8", default-features = false, features = ["tls-rustls-no-provider"] }
rcgen = { version = "0.14.12", default-features = false, features = ["crypto", "pem", "ring"] }
imap = { version = "=3.0.0-alpha.15", default-features = false, features = ["rustls-tls"] }
lettre = { version = "0.11.26", default-features = false, features = ["builder", "smtp-transport", "rustls", "ring", "webpki-roots"] }
mailparse = "0.16"
cpal = "0.18.2"
rubato = "5.1"
ort = { version = "=2.0.0-rc.15", default-features = false, features = ["std", "ndarray", "download-binaries", "tls-native"] }
rustfft = "6.4"
image = { version = "0.25.10", default-features = false, features = ["jpeg", "png", "webp", "bmp", "tiff", "gif"] }
qrcode = { version = "0.14", default-features = false }
sysinfo = { version = "0.40", default-features = false, features = ["system", "disk", "component", "network"] }
trash = "5.4"
calamine = "0.41"
zip = { version = "9", default-features = false, features = ["deflate"] }
quick-xml = "0.43"
pdf-extract = "0.12"
scraper = "0.29"
eframe = { version = "0.38.1", default-features = false, features = ["glow", "default_fonts", "accesskit", "x11", "wayland", "clipboard", "links"] }
egui = { version = "0.38.1", default-features = false }
raw-window-handle = "0.6"
window-vibrancy = "0.9"
tray-icon = { version = "0.29", default-features = false, features = ["ksni"] }
global-hotkey = "0.11"
rfd = { version = "0.18", default-features = false, features = ["xdg-portal"] }
objc2 = "0.6.5"
block2 = "0.6.2"
objc2-foundation = "0.3.2"
objc2-app-kit = "0.3.2"
objc2-core-foundation = "0.3.2"
objc2-core-graphics = "0.3.2"
objc2-application-services = "0.3.2"
objc2-core-audio = "0.3.2"
objc2-core-media = "0.3.2"
objc2-core-video = "0.3.2"
objc2-av-foundation = "0.3.2"
objc2-av-kit = "0.3.2"
objc2-vision = "0.3.2"
dispatch2 = "0.3.1"

[profile.dev]
debug = "line-tables-only"
[profile.dev.package."*"]
debug = false
opt-level = 1
[profile.release]
# No lto = "thin": it drops std's __isPlatformVersionAtLeast, which only the onnxruntime library calls.
strip = "symbols"
```

Notes that cost time if you do not know them:
- `rustls` uses the **ring** provider everywhere. More than one provider or none installed panics at
  the first handshake, so anything that opens TLS calls `alfred_core::net::init_tls()` first.
- `ort` allows **one environment per process**: `static ENV: LazyLock<ort::environment::Environment>`
  with `ort::init().with_telemetry(false).build()`, then `Session::builder(&ENV)`. onnxruntime is
  linked statically; its build script downloads the prebuilt library once.
- `tray-icon` uses the `ksni` feature and `rfd` uses `xdg-portal`, so Linux needs no GTK. Linux
  still needs the ALSA headers (`libasound2-dev`) for cpal.

#### `.cargo/config.toml`

```toml
[build]
jobs = 4          # the machine has 16 GB and is shared
```

#### `rustfmt.toml`

```toml
max_width = 110
use_small_heuristics = "Max"
```

#### A crate manifest

```toml
[package]
name = "alfred-tools-money"
version.workspace = true
edition.workspace = true
license-file.workspace = true
publish.workspace = true

[dependencies]
alfred-core.workspace = true
chrono.workspace = true
log.workspace = true
parking_lot.workspace = true
serde_json.workspace = true

[dev-dependencies]
alfred-core = { workspace = true, features = ["testkit"] }
```

A crate of this workspace is itself in `[workspace.dependencies]`, for the bin crate only.

## 3. alfred-core

`crates/alfred-core/Cargo.toml` is the manifest above plus `regex`, `url`, `reqwest`, `rustls`,
`tokio`, `serde`, `libc` (unix) and `tempfile` as an optional dependency:
`[features] testkit = ["dep:tempfile", "tokio/test-util"]`.


#### `crates/alfred-core/src/lib.rs`

```rust
//! alfred-core: every contract the other crates code against. No third-party type leaks
//! out of here except serde_json::Value, chrono dates and tokio's mpsc.
pub mod audio;
pub mod boot;
pub mod bus;
pub mod cache;
pub mod config;
pub mod confirm;
pub mod error;
pub mod guard;
pub mod link;
pub mod logging;
pub mod job;
pub mod marks;
pub mod net;
pub mod paths;
pub mod platform;
pub mod proc;
pub mod services;
pub mod store;
#[cfg(feature = "testkit")]
pub mod testkit;
pub mod text;
pub mod time;
pub mod tool;
pub mod tunables;
pub mod ui;

pub use boot::{Boot, Core, Lifecycle};
pub use bus::{Bus, Event, EventKind, Meter, State};
pub use error::{AlfredError, ErrorKind, Res};
pub use serde_json::{Map, Value, json};
pub use services::Services;
pub use tool::{Args, Registry, Tool, ToolCtx, ToolOut, ToolResult};
pub use tunables::Tunables;
```

#### `crates/alfred-core/src/error.rs`

```rust
//! One error type. `say` is a finished sentence: safe and useful to speak.
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// Speak it as it is (Python's AlfredError / ToolError).
    User,
    /// The platform cannot do this ("That is not supported on this system.").
    Unsupported,
    /// Only the user can fix it: a permission, a password field (PageError/AXError.needs_user).
    NeedsUser,
    /// A bug or an I/O failure: the registry wraps it as "Tool '<name>' failed: <say>".
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlfredError {
    pub kind: ErrorKind,
    pub say: String,
}
pub type Res<T> = Result<T, AlfredError>;

impl AlfredError {
    pub fn user(say: impl Into<String>) -> Self {
        Self { kind: ErrorKind::User, say: say.into() }
    }
    pub fn needs_user(say: impl Into<String>) -> Self {
        Self { kind: ErrorKind::NeedsUser, say: say.into() }
    }
    pub fn internal(say: impl Into<String>) -> Self {
        Self { kind: ErrorKind::Internal, say: say.into() }
    }
    pub fn unsupported() -> Self {
        Self { kind: ErrorKind::Unsupported, say: "That is not supported on this system.".into() }
    }
}
impl fmt::Display for AlfredError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.say)
    }
}
impl std::error::Error for AlfredError {}
impl From<std::io::Error> for AlfredError {
    fn from(e: std::io::Error) -> Self {
        Self::internal(e.to_string())
    }
}
impl From<serde_json::Error> for AlfredError {
    fn from(e: serde_json::Error) -> Self {
        Self::internal(e.to_string())
    }
}

/// `return Err(user!("I found no {thing}."))` and `bail!("Which one?")`.
#[macro_export]
macro_rules! user {
    ($($t:tt)*) => { $crate::AlfredError::user(format!($($t)*)) };
}
#[macro_export]
macro_rules! bail {
    ($($t:tt)*) => { return Err($crate::AlfredError::user(format!($($t)*))) };
}
```

#### `crates/alfred-core/src/boot.rs`

```rust
//! The shared objects, and what a crate's install() gets.
use std::sync::Arc;

use crate::bus::{Bus, Meter};
use crate::cache::Cache;
use crate::config::Config;
use crate::confirm::Confirm;
use crate::guard::Guard;
use crate::net::Net;
use crate::paths::Paths;
use crate::platform::Platform;
use crate::proc::Proc;
use crate::services::Services;
use crate::store::Store;
use crate::time::{Clock, Timers, Workers};
use crate::tool::Registry;
use crate::tunables::Tunables;

/// One Arc<Core> per app (and per test): there are no process globals.
pub struct Core {
    pub paths: Paths,
    pub config: Arc<Config>,
    pub store: Arc<Store>,
    pub bus: Bus,
    pub net: Arc<dyn Net>,
    pub proc: Arc<dyn Proc>,
    pub clock: Arc<dyn Clock>,
    pub timers: Arc<dyn Timers>,
    pub workers: Arc<dyn Workers>,
    pub cache: Cache,
    pub meter: Arc<Meter>,
    pub guard: Guard,
    pub tunables: Tunables,
    /// Up while the box to type in or screen mode is: a driver asks `may_send_input()` right before
    /// every key, click and turn of the wheel it makes.
    pub ask_box: AskBox,
}

/// Started after every install() has run, in order; stopped in reverse order.
pub trait Lifecycle: Send + Sync {
    fn name(&self) -> &'static str;
    fn start(&self) {}
    /// At most 1 s.
    fn stop(&self) {}
}

/// Every feature crate exposes `pub fn install(boot: &mut Boot) -> Res<()>`: build the services,
/// set the slots, push lifecycles, register the tools. It starts nothing, opens no device and
/// uses no network. An Err (or a panic) costs that feature and never the boot.
pub struct Boot {
    pub core: Arc<Core>,
    pub services: Arc<Services>,
    pub platform: Arc<dyn Platform>,
    pub confirm: Arc<Confirm>,
    pub registry: Registry,
    pub lifecycles: Vec<Arc<dyn Lifecycle>>,
    /// The tokio runtime, for crates that own async work (link, phone).
    pub rt: tokio::runtime::Handle,
}
```

#### `crates/alfred-core/src/paths.rs`

```rust
//! Every path the app uses. Never the cwd. Cloning shares the data root.
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::RwLock;

use crate::Res;
use crate::store::{JsonExt, atomic_write_json, read_json};

#[derive(Clone, Debug)]
pub struct Paths {
    code: PathBuf,
    data: Arc<RwLock<PathBuf>>,
    home: PathBuf,
    user: PathBuf,
}

impl Paths {
    /// code: assets/, Icons/, models/, config/*.png, spec/prompt.txt. data: the user's config/,
    /// memory/, data/. home: ~/.alfred. user: the OS home directory.
    pub fn new(code: PathBuf, data: PathBuf, home: PathBuf, user: PathBuf) -> Self {
        Self { code, data: Arc::new(RwLock::new(data)), home, user }
    }
    /// Real roots, in the search order of RUST_ARCHITECTURE.md section 5.
    pub fn discover() -> Self { /* see the source */ }

    pub fn code_root(&self) -> &Path {
        &self.code
    }
    pub fn data_root(&self) -> PathBuf {
        self.data.read().clone()
    }
    pub fn home_root(&self) -> &Path {
        &self.home
    }
    pub fn user_home(&self) -> &Path {
        &self.user
    }
    /// Writes ~/.alfred/root.json {"root": ...} atomically; it counts from the next start.
    pub fn remember_data_root(&self, path: &Path) -> Res<()> { /* see the source */ }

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
    pub fn protocols_files(&self, user_name: &str) -> Vec<PathBuf> { /* see the source */ }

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

const KEYS: &str = "config/api_keys.json";

fn expand(path: &str, user: &Path) -> PathBuf { /* see the source */ }
/// The code root, and whether it is inside an app bundle.
fn find_code(env: Option<&str>, exe: &Path, user: &Path) -> (PathBuf, bool) { /* see the source */ }
/// The search order of RUST_ARCHITECTURE.md section 5. Reads no key file.
fn find_data(env: Option<&str>, code: &Path, bundled: bool, home: &Path, user: &Path) -> PathBuf { /* see the source */ }
```

#### `crates/alfred-core/src/config.rs`

```rust
//! The one settings object over config/api_keys.json. indent 4, unknown keys kept.
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use parking_lot::{Mutex, RwLock};
use serde_json::{Map, Value, json};

use crate::Res;
use crate::store::{atomic_write_json, read_json};
use crate::tool::plain;

pub const VOICES: [&str; 5] = ["Charon", "Puck", "Kore", "Fenrir", "Aoede"];
/// A key whose lower-case name contains one of these holds a secret.
pub const SECRET_WORDS: [&str; 4] = ["key", "secret", "token", "password"];

/// Defaults, exactly the Python DEFAULTS table (a default beats the caller's fallback).
pub fn defaults() -> Map<String, Value> { /* see the source */ }

pub type OnChange = Arc<dyn Fn(&[String]) + Send + Sync>;
type Sig = Option<(SystemTime, u64)>;

pub struct Config {
    path: PathBuf,
    env_key: Option<String>,
    defaults: Map<String, Value>,
    /// The file as last read, and its (mtime, size) then.
    cached: Mutex<(Sig, Map<String, Value>)>,
    listeners: RwLock<Vec<OnChange>>,
}

fn truthy(v: &Value) -> bool { /* see the source */ }
fn number(v: &Value) -> Option<f64> {
    plain(v).parse().ok().filter(|n: &f64| n.is_finite())
}

impl Config {
    /// Reads nothing until first use. env_key: the value of $GEMINI_API_KEY (tests pass None).
    pub fn new(path: PathBuf, env_key: Option<String>) -> Self {
        Self { path, env_key, defaults: defaults(), cached: Mutex::default(), listeners: RwLock::default() }
    }
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
    pub fn exists(&self) -> bool {
        self.path.exists()
    }
    // Nothing below may log while `cached` is held: the log redaction reads this object.
    fn read<R>(&self, f: impl FnOnce(&Map<String, Value>) -> R) -> R { /* see the source */ }
    /// File value, else default, else Value::Null. Re-reads when (mtime, size) changed.
    /// A missing or unparsable file reads as {}.
    pub fn get(&self, key: &str) -> Value {
        self.read(|m| m.get(key).or_else(|| self.defaults.get(key)).cloned()).unwrap_or(Value::Null)
    }
    /// Trimmed text; "" when absent or null. Numbers and booleans are rendered.
    pub fn str(&self, key: &str) -> String {
        plain(&self.get(key))
    }
    /// Python truthiness: 0, "" and null are false, any other text is true.
    pub fn flag(&self, key: &str) -> bool {
        truthy(&self.get(key))
    }
    /// A number, also when it is stored as text.
    pub fn num(&self, key: &str) -> Option<f64> {
        number(&self.get(key))
    }
    /// What the file holds, without the defaults.
    pub fn all(&self) -> Map<String, Value> {
        self.read(Map::clone)
    }
    pub fn set(&self, key: &str, value: Value) -> Res<()> {
        let mut m = Map::new();
        m.insert(key.to_owned(), value);
        self.update(m)
    }
    /// Read-modify-write under a lock, atomic. Nothing changed -> no write, no callback. An
    /// unparsable file is first renamed api_keys.damaged-<ns>.json; an unreadable one is an Err.
    /// Listeners run after the lock is released.
    pub fn update(&self, changes: Map<String, Value>) -> Res<()> {
        self.edit(changes.into_iter().map(|(k, v)| (k, Some(v))).collect())
    }
    pub fn remove(&self, key: &str) -> Res<()> {
        self.edit(vec![(key.to_owned(), None)])
    }
    fn edit(&self, changes: Vec<(String, Option<Value>)>) -> Res<()> { /* see the source */ }
    pub fn on_change(&self, f: OnChange) {
        self.listeners.write().push(f);
    }

    /// gemini_api_key, GEMINI_API_KEY, api_key from the file, then the env key. "" when none.
    pub fn api_key(&self) -> String { /* see the source */ }
    pub fn is_secret(key: &str) -> bool {
        let k = key.to_lowercase();
        SECRET_WORDS.iter().any(|w| k.contains(w))
    }
    /// Every non-empty string stored under a secret-named key, and the env key (for redaction).
    pub fn secret_values(&self) -> Vec<String> { /* see the source */ }
    pub fn assistant_name(&self) -> String {
        Some(self.str("assistant_name")).filter(|n| !n.is_empty()).unwrap_or_else(|| "Alfred".into())
    }
    pub fn user_name(&self) -> String {
        self.str("user_name")
    }
    /// voice_name when it is one of VOICES, else "Charon".
    pub fn voice_name(&self) -> String {
        let v = self.str("voice_name");
        if VOICES.contains(&v.as_str()) { v } else { VOICES[0].into() }
    }
    pub fn turn_tuning(&self) -> TurnTuning { /* see the source */ }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TurnTuning {
    pub enabled: bool,
    pub silence_ms: u32,           // clamped 200..=3000, default 550
    pub prefix_ms: u32,            // clamped 0..=1000, default 150
    pub end_sensitivity: String,   // "high" | "low" | "default"
    pub start_sensitivity: String, // same
}
```

#### `crates/alfred-core/src/store.rs`

```rust
//! Atomic JSON files and the undo stack. All user data goes through here.
use std::io::{ErrorKind, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::ReentrantMutex;
use serde::Serialize;
use serde_json::Value;

use crate::paths::Paths;
use crate::{AlfredError, Res};

pub const MAX_UNDO: usize = 10;

/// mkdir parents; write "<name>.tmp-<pid>-<n>" beside it; fsync; rename. PermissionDenied is
/// retried 5 times, 50 ms apart. Leaves no temp file behind. Keeps the target's file mode.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Res<()> { /* see the source */ }
/// Pretty JSON like Python's json.dump(ensure_ascii=False, indent=n) plus a trailing newline.
pub fn atomic_write_json(path: &Path, value: &Value, indent: usize) -> Res<()> { /* see the source */ }
/// default when the file is missing, unparsable, or not the same JSON type as default. A
/// leading BOM is accepted. quarantine renames a damaged file "<stem>.damaged-<ns>.<ext>".
/// A file that exists but cannot be read is an Err: reading it as empty would wipe it.
pub fn read_json(path: &Path, default: Value, quarantine: bool) -> Res<Value> { /* see the source */ }

pub type UndoFn = Box<dyn FnOnce() -> String + Send>;

type Undo = Arc<ReentrantMutex<std::cell::RefCell<Vec<(String, UndoFn)>>>>;
/// One reentrant lock covers every read-modify-write and the undo stack.
pub struct Store {
    paths: Paths,
    undo: Undo,
}

impl Store {
    pub fn new(paths: Paths) -> Self {
        Self { paths, undo: Undo::default() }
    }
    /// Named store ~/.alfred/<name>.json. Quarantines damage.
    pub fn load(&self, name: &str, default: Value) -> Res<Value> {
        self.load_file(&self.paths.store_file(name), default)
    }
    /// Under one lock: load, edit in place, save only if changed (indent 2). A non-empty label
    /// pushes an undo entry that restores the previous content. Returns what edit returned.
    pub fn change<R>(
        &self,
        name: &str,
        default: Value,
        label: &str,
        edit: impl FnOnce(&mut Value) -> R,
    ) -> Res<R> {
        self.change_file(&self.paths.store_file(name), default, 2, label, edit)
    }
    pub fn load_file(&self, path: &Path, default: Value) -> Res<Value> {
        let _held = self.undo.lock();
        read_json(path, default, true)
    }
    pub fn change_file<R>(
        &self,
        path: &Path,
        default: Value,
        indent: usize,
        label: &str,
        edit: impl FnOnce(&mut Value) -> R,
    ) -> Res<R> { /* see the source */ }

    /// f undoes one action and returns a sentence. LIFO, depth MAX_UNDO, label cut to 120 chars.
    pub fn push_undo(&self, label: &str, f: UndoFn) { /* see the source */ }
    /// Runs the newest entry; "Nothing to undo." when there is none. Never fails.
    pub fn undo(&self) -> String { /* see the source */ }
    /// Drops the entries whose label begins like this: what they would bring back must stay gone.
    pub fn drop_undo(&self, prefix: &str) { /* see the source */ }
    pub fn undo_labels(&self) -> Vec<String> {
        self.undo.lock().borrow().iter().map(|(l, _)| l.clone()).collect()
    }
}

/// Forgiving readers for the loosely shaped files already on disk.
pub trait JsonExt {
    /// "" when absent or not a string.
    fn s(&self, key: &str) -> &str;
    /// 0.0 when absent; numeric strings are parsed.
    fn n(&self, key: &str) -> f64;
    fn b(&self, key: &str) -> bool;
    /// The value as an object / array, replacing it with an empty one if it is something else.
    fn obj(&mut self) -> &mut serde_json::Map<String, Value>;
    fn arr(&mut self) -> &mut Vec<Value>;
}
impl JsonExt for Value {
    fn s(&self, key: &str) -> &str {
        self.get(key).and_then(Value::as_str).unwrap_or("")
    }
    fn n(&self, key: &str) -> f64 { /* see the source */ }
    fn b(&self, key: &str) -> bool {
        self.get(key).and_then(Value::as_bool).unwrap_or(false)
    }
    fn obj(&mut self) -> &mut serde_json::Map<String, Value> { /* see the source */ }
    fn arr(&mut self) -> &mut Vec<Value> { /* see the source */ }
}
```

#### `crates/alfred-core/src/bus.rs`

```rust
//! In-process publish/subscribe with one Event enum.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Weak, mpsc};

use parking_lot::Mutex;

/// Declares Event and the field-less EventKind from one list.
macro_rules! events {
    ($( $(#[$m:meta])* $name:ident $({ $($f:ident : $t:ty),* $(,)? })? ),* $(,)?) => {
        #[derive(Debug, Clone, PartialEq)]
        pub enum Event { $( $(#[$m])* $name $({ $($f: $t),* })? ),* }
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum EventKind { $( $name ),* }
        impl Event {
            pub fn kind(&self) -> EventKind {
                match self { $( Event::$name { .. } => EventKind::$name ),* }
            }
        }
        impl EventKind { pub const ALL: &'static [EventKind] = &[ $( EventKind::$name ),* ]; }
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    Offline,
    Initialising,
    Idle,
    Listening,
    Thinking,
    Speaking,
    Sleeping,
    Muted,
}
impl State {
    /// Lower-case wire name ("offline", ...), used by the phone link and logs.
    pub fn name(self) -> &'static str { /* see the source */ }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Connecting,
    Online,
    Offline,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Alfred,
    System,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Yes,
    No,
    Expired,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeState {
    Ready,
    Loading,
    Off,
    Unavailable,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VideoCmd {
    Pause,
    Resume,
    Stop,
    Seek(f64),
    SeekRel(f64),
    Volume(u8),
    Fullscreen,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Playback {
    Loading,
    Playing,
    Paused,
    Stopped,
    Error,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MusicCmd {
    Play,
    Pause,
    Toggle,
    Next,
    Prev,
    Stop,
    Volume(u8),
}

events! {
    // ---- backend -> UI ----
    StateChanged { state: State },
    LinkStatus { link: Link, detail: String, retry_in_s: f64 },
    /// A non-final line replaces the previous non-final line of the same role.
    Transcript { role: Role, text: String, is_final: bool },
    Toast { text: String, level: Level },
    ShowContent { title: String, text: String },
    ShowImage { path: String, caption: String, index: usize, total: usize },
    CloseImage,
    ConfirmRequested { key: String, title: String, detail: String, timeout_s: f64 },
    ConfirmClosed { key: String, outcome: Outcome },
    /// After a Yes: the action has run.
    ConfirmDone { key: String, ok: bool },
    /// reason: "missing_key" | "invalid_key"
    NeedsSetup { reason: String },
    AudioStatus { input: String, output: String, ok: bool, detail: String },
    MicMuted { muted: bool },
    WakeStatus { status: WakeState },
    RemindersChanged { count: usize, next_text: String },
    FocusChanged { active: bool, label: String, ends_at: f64, paused: bool },
    WatchChanged { count: usize, summary: String },
    VideoRequested { url: String, title: String, start_s: f64, headers: Vec<(String, String)> },
    VideoCommand { cmd: VideoCmd },
    VideoState { state: Playback, title: String, position_s: f64, duration_s: f64 },
    MusicCommand { cmd: MusicCmd },
    MusicState { playing: bool, track: String, volume: u8 },
    /// qr_png: path of a PNG to display.
    PhonePairing { url: String, code: String, qr_png: String },
    PhoneLinked { linked: bool },
    ChatCleared,
    ConfigChanged { keys: Vec<String> },
    CrashReported { summary: String },
    ShuttingDown,
    /// Something to draw on the screen, over all apps.
    Marks { op: crate::marks::MarkOp },
    /// A tool is at work. title and step: what it is for and what it does now, only for a job of many
    /// steps, which StopJob can cancel. end: it is over, and how; step is then what it answered.
    Job { id: u64, name: String, title: String, step: Option<String>, end: Option<crate::job::JobEnd> },
    /// The parts of what a job does now, all of them each time one of them changes.
    JobParts { id: u64, parts: Vec<(String, crate::job::Part)> },
    JobModel { id: u64, model: String },
    QuotaUsedUp,
    EnrolVoiceProgress { step: u32, total: u32, message: String, done: bool, ok: bool },
    // ---- UI (or phone) -> backend ----
    /// source: "ui" | "phone" | "screen" (screen mode: about its picture, and never remembered)
    UserText { text: String, source: String },
    FileAttached { path: String },
    Interrupt,
    /// Cancels the job of this id.
    StopJob { id: u64 },
    SetMuted { muted: bool },
    ToggleAwake,
    PttHeld { down: bool },
    ConfirmAnswered { key: String, accepted: bool },
    ApiKeySaved,
    RetryRequested,
    EnrolVoiceRequested,
    PairPhoneRequested,
    /// Tray or dock asked for the window; the UI shows and focuses it.
    ShowWindow,
    OpenSettings,
    /// row: the permission something just failed for.
    OpenPermissions { row: Option<crate::platform::Perm> },
    OpenMemory,
    /// page: a name in the settings sheet's list of pages.
    OpenSettingsPage { page: String },
    /// Something tested what macOS allows: every permission with its state.
    PermissionsTested { rows: Vec<(crate::platform::Perm, crate::platform::Grant)> },
    /// The first-start guide, from its first step.
    OpenGuide,
    /// Alfred opened the page of the system settings that has the switch for this one, or asked a question
    /// that leads there.
    PermissionPage { which: crate::platform::Perm },
    /// A fresh conversation; what is remembered stays.
    NewChat,
    QuitRequested,
    // ---- screen mode and shortcuts ----
    /// A global shortcut other than the talk key.
    ShortcutPressed { which: crate::keys::Shortcut },
    /// The settings record a new shortcut: the registered ones let go meanwhile.
    RecordingShortcut { on: bool },
    /// The user drew around this place: a picture of it is wanted.
    ScreenMarked { at: crate::marks::Area },
    /// That picture; it goes to the model with the user's next words. None: there is none, or the user
    /// closed screen mode.
    ScreenCrop { crop: Option<crate::services::Capture> },
    /// Screen mode: the user types the question, so what the microphone hears is not it.
    ScreenTyping { on: bool },
}

pub type Handler = Arc<dyn Fn(&Event) + Send + Sync>;

type Table = Mutex<(u64, Vec<(u64, Vec<EventKind>, Handler)>)>;
#[derive(Clone, Default)]
pub struct Bus {
    table: Arc<Table>,
}

/// Unsubscribes when dropped. Keep it in the subscriber, or call forever().
#[must_use]
pub struct Subscription {
    f: Option<Box<dyn FnOnce() + Send + Sync>>,
}
impl Subscription {
    pub fn forever(mut self) {
        self.f = None;
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(f) = self.f.take() {
            f()
        }
    }
}

impl Bus {
    pub fn new() -> Self {
        Self::default()
    }
    /// The handler runs inline on the publisher's thread: hand off and return. No lock is held
    /// while handlers run, so a handler may publish or subscribe.
    pub fn subscribe(&self, kinds: &[EventKind], f: Handler) -> Subscription { /* see the source */ }
    /// Events copied into a channel; for loops that own a thread.
    pub fn channel(&self, kinds: &[EventKind]) -> (mpsc::Receiver<Event>, Subscription) { /* see the source */ }
    /// Any thread. A panicking handler is caught and logged; the others still run.
    pub fn publish(&self, event: Event) { /* see the source */ }
    pub fn has_subscribers(&self, kind: EventKind) -> bool {
        self.table.lock().1.iter().any(|(_, k, _)| k.contains(&kind))
    }
    pub fn toast(&self, text: impl Into<String>, level: Level) {
        self.publish(Event::Toast { text: text.into(), level });
    }
}

/// Audio levels 0..1, written by the audio threads and read by the orb. Lock-free.
#[derive(Default)]
pub struct Meter {
    mic: AtomicU32,
    out: AtomicU32,
}
impl Meter {
    pub fn mic(&self) -> f32 {
        f32::from_bits(self.mic.load(Ordering::Relaxed))
    }
    pub fn out(&self) -> f32 {
        f32::from_bits(self.out.load(Ordering::Relaxed))
    }
    pub fn set_mic(&self, v: f32) {
        self.mic.store(v.to_bits(), Ordering::Relaxed)
    }
    pub fn set_out(&self, v: f32) {
        self.out.store(v.to_bits(), Ordering::Relaxed)
    }
}
```

#### `crates/alfred-core/src/job.rs`

`Registry::call` tells of every tool; `browser_task` and `app_task` also tell their steps, through
`Pointing::job`. A tick means that the tool gave no error, not that its answer is a good one.
`delegate_task` has the one panel for all its sub-agents and tells their state with `Working::parts`; a
sub-agent gets its tools from `services.tools`, a brain that counts (`Services::with_llm`) and a cancel
flag of the tree, and never `delegate_task`. A sub-agent opens an address only when it is in the user's
words or came from a tool (`Links`), never because a model wrote it. In a browser or app child an "ask"
marked `risky` goes to the on-screen Yes/No (`Given::approve`) and the job goes on after a Yes; any other
question ends the tree. What such a child, or one that changes files, did without proof is not tried again.
Stop is `Cancel::stop`: unlike a call the server takes back, a job that ends after its timeout is still
reported. A research child searches three times at most, never on its last step, and ends when it repeats a
search that brought nothing; while `Search::down` no research begins unless a page is known.

```rust
//! What the screen is told about a tool at work (`Event::Job`), and the Stop button's way back to it.
pub enum JobEnd { Done, Asks, Stopped, Failed }

/// One tool at work. Dropping it tells its end, on every way out.
pub struct Working<'a> { /* see the source */ }
impl<'a> Working<'a> {
    /// A tool without steps.
    pub fn tool(ctx: &'a ToolCtx, name: &'a str) -> Self { /* see the source */ }
    /// A job of many steps for `goal`; Event::StopJob cancels it.
    pub fn steps(ctx: &'a ToolCtx, name: &'a str, goal: &str) -> Self { /* see the source */ }
    pub fn step(&self, words: &str) { /* see the source */ }
    /// What the tool answers; the panel keeps it for a moment.
    pub fn told(&self, answer: &Res<String>) { /* see the source */ }
    /// How it will have ended. Without this it failed, or was stopped.
    pub fn ends(&self, end: JobEnd) { /* see the source */ }
}
```

#### `crates/alfred-core/src/marks.rs`

Text that comes from an app or a page goes through `plain_line` or `caption` before it is sent.

```rust
//! What Alfred points at on the screen, over all apps: only what is said, no drawing.
use std::cell::Cell;

use crate::bus::{Event, EventKind};
use crate::text::elide;
use crate::{Res, ToolCtx, bail};

/// Seconds between showing a mark and acting: the crosshair arrives, the ring closes and its name
/// is there to read (the times are in alfred-ui's marks/scene.rs).
const LEAD_S: f64 = 0.95;
/// The longest caption.
const CAPTION: usize = 80;

/// Points on the desktop: origin at the top left of the main display, y down. The space
/// Accessibility, CGEvent and AppleScript use; a display to the left or above has negative values.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
impl Area {
    /// Around one point, for the crosshair.
    pub fn point(x: i32, y: i32) -> Self { /* see the source */ }
    pub fn is_empty(&self) -> bool { /* see the source */ }
}

/// A control that was found on the screen.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Spot {
    pub name: String,
    /// In words: "button", "pop up button".
    pub kind: String,
    /// Empty when the place is not certain.
    pub at: Area,
    /// "File > Export…" when only the menu it is in can be seen; `at` is then that menu's title.
    pub via: String,
    /// Who found it: "accessibility" or "page".
    pub from: &'static str,
    /// Of several things that are one place: how many of them can be seen.
    pub parts: usize,
}

/// One piece of text or one control of a window or a page, with what tells its meaning. Lengths are in
/// the space of whoever read it: only the driver turns them into places on the screen.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Bit {
    /// Never what the user typed.
    pub text: String,
    /// In words: "button", "column header", "text".
    pub kind: String,
    /// Where it is when that is not the main content: "side panel", "navigation", "toolbar".
    pub part: String,
    pub control: bool,
    /// Not scrolled out of view, and as far as is known not covered.
    pub seen: bool,
    pub at: Area,
    /// The table cell around it; empty outside tables.
    pub cell: Area,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Mark {
    /// Only the crosshair, for a bare click point.
    Target {
        to: Area,
    },
    Ring {
        at: Area,
        tag: String,
    },
    /// The pointer rests here: a dotted ring, and the crosshair stays.
    Hover {
        at: Area,
        tag: String,
    },
    Frame {
        at: Area,
        tag: String,
    },
    Underline {
        at: Area,
    },
    /// Everything else on that display goes dim.
    Spotlight {
        at: Area,
    },
    Highlight {
        at: Area,
    },
    Number {
        at: Area,
        n: u8,
    },
    /// Comes from the side where the display has more room.
    Arrow {
        at: Area,
    },
    Caption {
        text: String,
    },
    /// The user's words while they speak; `done` once the sentence is complete.
    Heard {
        text: String,
        done: bool,
    },
    /// `title` is the heading, `lines` are the bullets.
    Card {
        title: String,
        lines: Vec<String>,
        beside: Option<Area>,
    },
    /// A card with something other than bullets.
    Board {
        title: String,
        body: Body,
        beside: Option<Area>,
    },
}

/// What a card shows under its heading.
#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    Points(Vec<String>),
    Flow {
        nodes: Vec<Node>,
        edges: Vec<Edge>,
    },
    Sources(Vec<Source>),
    /// Bars, or one line through the points.
    Chart {
        line: bool,
        points: Vec<(String, f64)>,
    },
    /// (when, what)
    Timeline(Vec<(String, String)>),
    /// (what, done)
    Checklist(Vec<(String, bool)>),
    /// It turns. Every point is within 1 of the origin, y up; a line joins two of them, as 1 to 3 bonds.
    Model {
        points: Vec<[f32; 3]>,
        /// The elements of a molecule, one for each point; none for a wire model.
        names: Vec<String>,
        lines: Vec<(usize, usize, u8)>,
    },
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Node {
    pub text: String,
    /// Drawn as a diamond.
    pub decision: bool,
}
/// An arrow between two nodes, by their index.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Edge {
    pub from: usize,
    pub to: usize,
    pub label: String,
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Source {
    pub title: String,
    /// The host of `url`, shown under the title.
    pub site: String,
    /// http or https; a click opens it.
    pub url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MarkOp {
    /// The same id replaces. Ids are "group/part": "task/ring", "show/1".
    Put { id: String, mark: Mark, secs: f32 },
    /// Everything whose id starts with this; "" is everything.
    Clear { group: String },
    /// Moves the highlight of the diagram `id` to these nodes.
    Step { id: String, nodes: Vec<usize> },
    /// For a moment the cards let clicks through: ALFRED is about to make one.
    Through,
    /// The screen says that the card `id` is no longer there: closed, cleared or expired.
    Gone { id: String },
}

/// One harmless line for the screen. Names come from pages and apps: control characters and the
/// invisible ones that reorder or hide text go, and it is never longer than `max`.
pub fn plain_line(text: &str, max: usize) -> String { /* see the source */ }
pub fn caption(text: &str) -> Mark { /* see the source */ }

/// How well a label fits the words someone said: 0 the whole label, 1 whole words in it. Case, "…"
/// and punctuation around a word do not count, nor the # of "#1042"; part of a word never fits.
pub fn rank(label: &str, words: &str) -> Option<u8> { /* see the source */ }

/// Whether marks may be drawn: the setting is on and something draws them.
pub fn enabled(ctx: &ToolCtx) -> bool { /* see the source */ }
/// Call it right before a click or a turn of the wheel of ALFRED's own: a card may lie over that place,
/// and would take it.
pub fn let_through(core: &Core) { /* see the source */ }
pub fn put(ctx: &ToolCtx, id: &str, mark: Mark, secs: f32) { /* see the source */ }
pub fn clear(ctx: &ToolCtx, group: &str) { /* see the source */ }

/// The marks of one job that clicks and types. Dropping it clears them, on every way out.
pub struct Pointing<'a> {
    ctx: &'a ToolCtx,
    used: Cell<bool>,
}
impl<'a> Pointing<'a> {
    pub fn new(ctx: &'a ToolCtx) -> Self { /* see the source */ }
    /// Of a job of many steps: its panel shows the same words.
    pub fn job(ctx: &'a ToolCtx, name: &'a str, goal: &str) -> Self { /* see the source */ }
    pub fn ends(&self, end: JobEnd) { /* see the source */ }
    pub fn told(&self, answer: &Res<String>) { /* see the source */ }
    /// Asked at every step: the setting may change during a job.
    pub fn on(&self) -> bool { /* see the source */ }
    /// Says what comes next and points at it; then waits until the eye is there. Without a mark
    /// nothing waits. An error when the job was cancelled meanwhile: the step must not happen.
    pub fn show(&self, words: &str, mark: Option<Mark>) -> Res<()> { /* see the source */ }
}
impl Drop for Pointing<'_> {
    fn drop(&mut self) { /* see the source */ }
}
```

#### `crates/alfred-core/src/tunables.rs`

```rust
//! Every timing constant, in one place.
#[derive(Debug, Clone, PartialEq)]
pub struct Tunables {
    // audio
    pub mic_rate: u32,
    pub mic_block: usize,
    pub out_rate: u32,
    pub speech_level: f32,
    pub hangover_s: f64,
    pub preroll_chunks: usize,
    pub mic_backlog: usize,
    pub reply_hold_s: f64,
    pub echo_tail_s: f64,
    pub out_latency_s: f64,
    pub out_prebuffer_samples: usize,
    pub out_queue_s: f64,
    // session
    pub keepalive_s: f64,
    pub stale_turn_s: f64,
    pub user_quiet_s: f64,
    pub prompt_turn_cap_s: f64,
    pub auto_sleep_s: f64,
    pub wake_holdoff_s: f64,
    pub goodbye_start_s: f64,
    pub goodbye_finish_s: f64,
    pub asleep_close_s: f64,
    pub connect_timeout_s: f64,
    // reconnect
    pub backoff_base_s: f64,
    pub backoff_cap_s: f64,
    pub backoff_jitter: f64,
    pub lived_reset_s: f64,
    pub storm_connects: usize,
    pub storm_window_s: f64,
    pub storm_hold_s: f64,
    pub storm_hold_cap_s: f64,
    pub policy_delay_s: f64,
    // tools
    pub calls_per_epoch: u32,
    pub suppressed_before_reset: u32,
    pub tool_timeout_s: f64,
    pub confirm_timeout_s: f64,
    pub result_cap_chars: usize,
    // wake word
    pub wake_threshold: f32,
    pub wake_frames: u32,
    pub wake_rms_min: f32,
    pub wake_cooldown_s: f64,
    // proactive
    pub checkin_silence_s: f64,
    pub checkin_cooldown_s: f64,
    pub alert_cooldown_s: f64,
}
impl Default for Tunables {
    fn default() -> Self { /* see the source */ }
}
impl Tunables {
    /// Short timings for the few tests that must use real time.
    pub fn fast() -> Self { /* see the source */ }
}
```

#### `crates/alfred-core/src/time.rs`

```rust
//! Clock, one-shot timers and worker threads behind traits, so no test ever sleeps.
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::NaiveDateTime;
use parking_lot::{Condvar, Mutex, MutexGuard};

use crate::tool::Cancel;

pub type Job = Box<dyn FnOnce() + Send>;

pub trait Clock: Send + Sync {
    /// Monotonic seconds. Stands still while the machine sleeps.
    fn mono(&self) -> f64;
    /// Local wall-clock time.
    fn now(&self) -> NaiveDateTime;
    /// Seconds since the Unix epoch.
    fn unix(&self) -> f64;
    /// Blocks for `secs` or until cancelled; true when cancelled. Tools use ToolCtx::wait.
    fn wait(&self, secs: f64, cancel: &Cancel) -> bool;
}

pub type TimerId = u64;
pub trait Timers: Send + Sync {
    /// Runs f once after `secs`, on the timer thread: under 10 ms of work, anything longer goes
    /// through Workers. There is no periodic timer; re-arm from the callback.
    fn after(&self, secs: f64, f: Job) -> TimerId;
    fn cancel(&self, id: TimerId);
}

pub trait Workers: Send + Sync {
    /// Runs f on its own named thread (may block). Tests run it inline.
    fn spawn(&self, name: &str, f: Job);
}

/// Holds at most one pending timer; arming again replaces it, dropping it cancels.
pub struct TimerSlot {
    timers: Arc<dyn Timers>,
    id: Mutex<Option<TimerId>>,
}
impl TimerSlot {
    pub fn new(timers: Arc<dyn Timers>) -> Self {
        Self { timers, id: Mutex::new(None) }
    }
    pub fn arm(&self, secs: f64, f: impl FnOnce() + Send + 'static) { /* see the source */ }
    pub fn clear(&self) {
        if let Some(old) = self.id.lock().take() {
            self.timers.cancel(old)
        }
    }
}
impl Drop for TimerSlot {
    fn drop(&mut self) {
        self.clear()
    }
}

/// Real implementations. RealTimers owns one thread, started on the first after().
pub struct RealClock {
    start: Instant,
}
impl Default for RealClock {
    fn default() -> Self {
        Self { start: Instant::now() }
    }
}
impl Clock for RealClock {
    fn mono(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }
    fn now(&self) -> NaiveDateTime {
        chrono::Local::now().naive_local()
    }
    fn unix(&self) -> f64 {
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64()
    }
    fn wait(&self, secs: f64, cancel: &Cancel) -> bool {
        cancel.wait(secs)
    }
}

#[derive(Default)]
struct Queue {
    jobs: BTreeMap<(Instant, TimerId), Job>,
    last_id: TimerId,
    running: bool,
    closed: bool,
}
#[derive(Default)]
pub struct RealTimers {
    shared: Arc<(Mutex<Queue>, Condvar)>,
}
impl RealTimers {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }
}
fn run_timers(shared: &(Mutex<Queue>, Condvar)) { /* see the source */ }
/// A panicking job costs that job, not the thread that runs it.
fn guarded(name: &str, job: Job) {
    if catch_unwind(AssertUnwindSafe(job)).is_err() {
        log::error!("a job on '{name}' panicked");
    }
}
impl Timers for RealTimers {
    fn after(&self, secs: f64, f: Job) -> TimerId { /* see the source */ }
    fn cancel(&self, id: TimerId) { /* see the source */ }
}
impl Drop for RealTimers {
    fn drop(&mut self) {
        self.shared.0.lock().closed = true;
        self.shared.1.notify_one();
    }
}

pub struct RealWorkers;
impl Workers for RealWorkers {
    fn spawn(&self, name: &str, f: Job) { /* see the source */ }
}
```

#### `crates/alfred-core/src/proc.rs`

```rust
//! The only module that starts processes. argv only, never a shell.
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use parking_lot::Mutex;

#[derive(Debug, Clone, PartialEq)]
pub struct Cmd {
    pub argv: Vec<String>,
    pub timeout_s: f64, // default 10
    pub stdin: Vec<u8>,
    pub env: Vec<(String, String)>, // added to the inherited environment
    pub env_remove: Vec<String>,
    pub cwd: Option<std::path::PathBuf>,
}
impl Cmd {
    pub fn new<S: AsRef<OsStr>>(argv: impl IntoIterator<Item = S>) -> Self {
        let argv = argv.into_iter().map(|a| a.as_ref().to_string_lossy().into_owned()).collect();
        Self { argv, timeout_s: 10.0, stdin: vec![], env: vec![], env_remove: vec![], cwd: None }
    }
    pub fn timeout(mut self, s: f64) -> Self {
        self.timeout_s = s;
        self
    }
    pub fn stdin(mut self, b: impl Into<Vec<u8>>) -> Self {
        self.stdin = b.into();
        self
    }
    pub fn env(mut self, k: &str, v: &str) -> Self {
        self.env.push((k.into(), v.into()));
        self
    }
    pub fn env_remove(mut self, k: &str) -> Self {
        self.env_remove.push(k.into());
        self
    }
    pub fn cwd(mut self, p: impl Into<std::path::PathBuf>) -> Self {
        self.cwd = Some(p.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProcResult {
    pub code: i32,
    pub out: Vec<u8>,
    pub err: String,
}
impl ProcResult {
    pub fn ok(&self) -> bool {
        self.code == 0
    }
    /// stdout as text (lossy UTF-8), not trimmed.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.out).into_owned()
    }
}

pub trait Proc: Send + Sync {
    /// Never fails: missing program (or empty argv) = 127, timeout = 124 with err "timeout"
    /// (the child's process group is killed), any other OS error = 126.
    fn run(&self, cmd: &Cmd) -> ProcResult;
    /// Detached, no pipes. The pid, or 0 on failure.
    fn spawn(&self, cmd: &Cmd) -> u32;
    /// Absolute path of a program, or None. Searches PATH plus /opt/homebrew/bin,
    /// /usr/local/bin and ~/.local/bin: an app started from Finder has a bare PATH.
    fn which(&self, name: &str) -> Option<String>;
    /// run + spawn calls since start (idle-budget test).
    fn launches(&self) -> u64;
}
impl dyn Proc {
    /// macOS: the script goes in on stdin and values as argv ("on run argv"), so no value is
    /// ever part of the script. Arrives at run() as ["osascript", "-", args...].
    pub fn osascript(&self, script: &str, args: &[&str], timeout_s: f64) -> ProcResult {
        let argv = ["osascript", "-"].into_iter().chain(args.iter().copied());
        self.run(&Cmd::new(argv).stdin(script).timeout(timeout_s))
    }
}
/// A quoted AppleScript string literal, for the few places that cannot use argv
/// (`tell application "X"`). Escapes \ and ", drops control characters.
pub fn as_quote(text: &str) -> String { /* see the source */ }

/// Children get the same extended PATH that which() searches, so yt-dlp finds ffmpeg too.
pub struct RealProc {
    path: Vec<PathBuf>,
    launches: AtomicU64,
    /// Spawned children not yet reaped; looked at on the next launch.
    detached: Mutex<Vec<Child>>,
}
impl RealProc {
    pub fn new() -> Self { /* see the source */ }
    fn command(&self, cmd: &Cmd) -> std::io::Result<Command> { /* see the source */ }
}
impl Default for RealProc {
    fn default() -> Self {
        Self::new()
    }
}
fn failed(code: i32, err: impl ToString) -> ProcResult {
    ProcResult { code, out: vec![], err: err.to_string() }
}
fn could_not_start(e: std::io::Error) -> ProcResult {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    if matches!(e.kind(), NotFound | NotADirectory) { failed(127, "not found") } else { failed(126, e) }
}
/// Reads a pipe to its end on a thread of its own: a full pipe would stop the child.
fn drain(pipe: Option<impl Read + Send + 'static>) -> JoinHandle<Vec<u8>> { /* see the source */ }
fn exit_code(status: std::process::ExitStatus) -> i32 { /* see the source */ }
fn kill_tree(pid: u32) { /* see the source */ }
impl Proc for RealProc {
    fn run(&self, cmd: &Cmd) -> ProcResult { /* see the source */ }
    fn spawn(&self, cmd: &Cmd) -> u32 { /* see the source */ }
    fn which(&self, name: &str) -> Option<String> { /* see the source */ }
    fn launches(&self) -> u64 {
        self.launches.load(Ordering::Relaxed)
    }
}
fn runnable(path: &Path) -> bool { /* see the source */ }
```

#### `crates/alfred-core/src/net.rs`

```rust
//! Blocking HTTP for tool and worker threads. Never call it from async code.
use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

use reqwest::blocking::Client;
use serde_json::Value;
use url::{Url, form_urlencoded};

use crate::{AlfredError, Res};

pub const UA: &str = "Alfred/12 (personal assistant)";

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Body {
    #[default]
    None,
    Json(Value),
    Form(Vec<(String, String)>),
    Raw(Vec<u8>, String), // bytes, content type
}
#[derive(Debug, Clone, PartialEq)]
pub struct Req {
    pub method: String,
    pub url: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub body: Body,
    pub timeout_s: f64,   // default 8
    pub max_bytes: usize, // default 20_000_000
    pub follow: bool,     // redirects, at most 10; default true
}
impl Req {
    pub fn new(method: &str, url: impl Into<String>) -> Self { /* see the source */ }
    pub fn get(url: impl Into<String>) -> Self {
        Self::new("GET", url)
    }
    pub fn post(url: impl Into<String>) -> Self {
        Self::new("POST", url)
    }
    pub fn query(mut self, k: &str, v: impl ToString) -> Self {
        self.query.push((k.into(), v.to_string()));
        self
    }
    pub fn header(mut self, k: &str, v: impl ToString) -> Self {
        self.headers.push((k.into(), v.to_string()));
        self
    }
    pub fn json(mut self, v: Value) -> Self {
        self.body = Body::Json(v);
        self
    }
    pub fn form(mut self, k: &str, v: impl ToString) -> Self { /* see the source */ }
    pub fn raw(mut self, bytes: Vec<u8>, mime: &str) -> Self {
        self.body = Body::Raw(bytes, mime.into());
        self
    }
    pub fn timeout(mut self, s: f64) -> Self {
        self.timeout_s = s;
        self
    }
    pub fn max_bytes(mut self, n: usize) -> Self {
        self.max_bytes = n;
        self
    }
    /// A redirect is the answer, for a caller that must look at where it leads.
    pub fn no_redirects(mut self) -> Self {
        self.follow = false;
        self
    }
    /// Host for error texts: "open.er-api.com".
    pub fn host(&self) -> String { /* see the source */ }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Resp {
    pub status: u16,
    pub body: Vec<u8>,
    pub headers: Vec<(String, String)>,
}
impl Resp {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

pub trait Net: Send + Sync {
    /// Ok for every status. Err only when the host cannot be reached
    /// ("I could not reach <host>.") or the body is too large
    /// ("The file from <host> is too large."). Follows at most 10 redirects, none after no_redirects().
    fn send(&self, req: &Req) -> Res<Resp>;
}
impl dyn Net {
    /// Err "<host> answered <status>." for a status of 400 or more.
    pub fn ok(&self, req: &Req) -> Res<Resp> { /* see the source */ }
    /// ok() plus parsing; Err "<host> sent an answer I could not read.". Empty body = Null.
    pub fn json(&self, req: &Req) -> Res<Value> { /* see the source */ }
    pub fn text(&self, req: &Req) -> Res<String> {
        Ok(self.ok(req)?.text())
    }
    pub fn bytes(&self, req: &Req) -> Res<Vec<u8>> {
        Ok(self.ok(req)?.body)
    }
}

/// Installs rustls' ring provider for the process. Idempotent. Every constructor that opens
/// TLS (RealNet, the live link, IMAP, SMTP, the phone server) calls it first.
#[allow(deprecated)] // the aws-lc default adds a C build for post-quantum ciphers we do not need
pub fn init_tls() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Two reqwest::blocking::Clients, built on first use: how redirects are taken belongs to the client.
#[derive(Default)]
pub struct RealNet {
    client: OnceLock<Client>,
    still: OnceLock<Client>,
}
impl RealNet {
    pub fn new() -> Self {
        Self::default()
    }
    fn client(&self, follow: bool) -> reqwest::Result<&Client> { /* see the source */ }
    fn exchange(&self, req: &Req, url: Url) -> Result<Resp, Box<dyn std::error::Error>> { /* see the source */ }
}
impl Net for RealNet {
    fn send(&self, req: &Req) -> Res<Resp> { /* see the source */ }
}

/// Percent-encodes one query value or path segment.
pub fn quote(text: &str) -> String {
    let keep = |b: u8| b.is_ascii_alphanumeric() || b"-_.~".contains(&b);
    text.bytes().map(|b| if keep(b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect()
}
```

#### `crates/alfred-core/src/cache.rs`

```rust
//! In-memory TTL cache over the injected clock.
use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::Value;

use crate::time::Clock;

pub struct Cache {
    clock: Arc<dyn Clock>,
    items: Mutex<HashMap<String, (f64, Value)>>,
}
impl Cache {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self { clock, items: Mutex::default() }
    }
    /// Keys are "<namespace>:<rest>", e.g. "fx:AED".
    pub fn get(&self, key: &str) -> Option<Value> { /* see the source */ }
    pub fn put(&self, key: &str, value: Value, ttl_s: f64) {
        self.items.lock().insert(key.into(), (self.clock.mono() + ttl_s, value));
    }
    /// How many entries went.
    pub fn invalidate(&self, prefix: &str) -> usize { /* see the source */ }
}
```

#### `crates/alfred-core/src/guard.rs`

```rust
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
    pub fn resolve(&self, path: &str) -> PathBuf { /* see the source */ }
    /// "I am not allowed to open that." for ~/.ssh, ~/.gnupg, keychains, ~/.alfred/secrets.env,
    /// ~/.alfred/phone_cert and any file named api_keys.<...>, damaged copies included.
    pub fn check_read(&self, path: &str) -> Res<PathBuf> { /* see the source */ }
    /// As check_read, and inside the user's home or /Volumes/<x>, outside ~/Library, ~/.alfred,
    /// the data root's config/ and memory/, the notes folder (but its research area, guard/areas.rs) and the code root. "I am not allowed to write there."
    pub fn check_write(&self, path: &str) -> Res<PathBuf> { /* see the source */ }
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
fn real(path: &Path) -> PathBuf { /* see the source */ }
/// macOS and Windows disks ignore case: "~/.SSH" is "~/.ssh" there.
fn fold(path: &Path) -> PathBuf { /* see the source */ }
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
```

#### `crates/alfred-core/src/text.rs`

```rust
//! Small formatting and matching helpers shared by the tools.
use std::collections::HashMap;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime, Timelike};

/// Python's f"{x:,.2f}": commas(4540.0, 2) == "4,540.00".
pub fn commas(x: f64, decimals: usize) -> String { /* see the source */ }
/// "1 minute", "2 minutes".
pub fn plural(n: i64, word: &str) -> String {
    if n == 1 { format!("{n} {word}") } else { format!("{n} {word}s") }
}
/// Whitespace squeezed to one line, at most `max` characters, "…" when cut.
pub fn elide(text: &str, max: usize) -> String { /* see the source */ }
/// First `max` characters, on a character boundary.
pub fn head(text: &str, max: usize) -> &str {
    text.char_indices().nth(max).map_or(text, |(i, _)| &text[..i])
}
/// Whitespace squeezed to single spaces, trimmed.
pub fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
/// Python's difflib.SequenceMatcher(None, a, b).ratio().
pub fn ratio(a: &str, b: &str) -> f64 { /* see the source */ }
/// difflib's find_longest_match: (start in a, start in b, length).
fn longest_match(
    a: &[char],
    b: &[char],
    at: &HashMap<char, Vec<usize>>,
    (alo, ahi, blo, bhi): (usize, usize, usize, usize),
) -> (usize, usize, usize) { /* see the source */ }
/// Python's difflib.get_close_matches.
pub fn close_matches<'a>(word: &str, options: &[&'a str], n: usize, cutoff: f64) -> Vec<&'a str> { /* see the source */ }
/// YYYY-MM-DD (also a full ISO date-time: its date part).
pub fn parse_date(text: &str) -> Option<NaiveDate> { /* see the source */ }
/// HH:MM, HH:MM:SS, "7 pm", "7:30pm".
pub fn parse_time(text: &str) -> Option<NaiveTime> { /* see the source */ }
/// Python datetime.fromisoformat for naive values, "T" or space, optional fraction.
pub fn parse_iso(text: &str) -> Option<NaiveDateTime> { /* see the source */ }
/// Python datetime.isoformat(): "2026-12-26T10:00:00", microseconds only when not zero.
pub fn iso(t: NaiveDateTime) -> String {
    let micros = t.nanosecond() % 1_000_000_000 / 1_000;
    let base = t.format("%Y-%m-%dT%H:%M:%S");
    if micros == 0 { base.to_string() } else { format!("{base}.{micros:06}") }
}
/// First letter upper case, the rest as it is.
pub fn title_case(text: &str) -> String {
    let mut c = text.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// int16 mono PCM <-> little-endian bytes.
pub fn pcm_bytes(pcm: &[i16]) -> Vec<u8> {
    pcm.iter().flat_map(|s| s.to_le_bytes()).collect()
}
pub fn pcm_from_bytes(b: &[u8]) -> Vec<i16> {
    b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect()
}
```

#### `crates/alfred-core/src/logging.rs`

```rust
//! The `log` facade is the API (log::info! etc). This installs the sink.
use std::backtrace::Backtrace;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, OnceLock, mpsc};
use std::time::Duration;

use parking_lot::Mutex;
use regex::Regex;

use crate::paths::Paths;
use crate::{AlfredError, Res};

pub type Secrets = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

const MAX_BYTES: u64 = 2_000_000;
const KEEP: usize = 3;

struct Target {
    file: PathBuf,
    chat: PathBuf,
    secrets: Secrets,
    stderr: bool,
}
/// The one logger the `log` crate allows per process; setup() points it at a file.
struct Sink(Mutex<Option<Arc<Target>>>);
static SINK: OnceLock<Sink> = OnceLock::new();

impl log::Log for Sink {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Warn || m.target().starts_with("alfred")
    }
    fn log(&self, r: &log::Record) { /* see the source */ }
    fn flush(&self) {}
}

fn stamp() -> impl std::fmt::Display {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S,%3f")
}
/// Appends one line, first moving a full file to .1 (then .2, .3).
fn append(file: &Path, line: &str) -> std::io::Result<()> { /* see the source */ }

/// Idempotent. ~/.alfred/logs/alfred.log, rotated at 2 MB x 3; stderr too when debug or
/// ALFRED_DEBUG=1. Every line is redacted. Third-party crates log at Warn and above only.
pub fn setup(paths: &Paths, secrets: Secrets, debug: bool) -> Res<()> { /* see the source */ }
/// One line of the conversation log, ~/.alfred/logs/chat.log: `who` is a speaker or "tool <name>".
/// Rotated and redacted like alfred.log, never on stderr. Nothing before setup().
pub fn chat(who: &str, text: &str) { /* see the source */ }
/// "my password is x" -> "my password is ***", for text that says what the user said.
pub fn hide_passwords(text: &str) -> String { /* see the source */ }
/// Replaces each secret of 4+ characters, AIza[0-9A-Za-z_-]{20,} and sk-[A-Za-z0-9]{20,}
/// with "***".
pub fn redact(text: &str, secrets: &[String]) -> String { /* see the source */ }
const REPORTER: &str = "crash-report";
/// std::panic hook: appends a redacted backtrace to paths.crash_log(), calls on_crash(summary).
/// Both happen on a thread of their own, because the panicking thread may hold any lock.
pub fn install_crash_hook(paths: &Paths, secrets: Secrets, on_crash: Arc<dyn Fn(&str) + Send + Sync>) { /* see the source */ }
```

#### `crates/alfred-core/src/confirm.rs`

```rust
//! The one gate for destructive actions. Only a human click runs the parked action.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Weak};

use parking_lot::Mutex;

use crate::bus::{Bus, Event, EventKind, Outcome};
use crate::time::{TimerId, Timers, Workers};

pub fn pending(title: &str) -> String { /* see the source */ }
pub fn busy(title: &str) -> String { /* see the source */ }
pub const NO_UI: &str = "I cannot do that without the on-screen confirmation, and no window is open.";

pub type Action = Box<dyn FnOnce() -> crate::Res<String> + Send>;
pub type Announce = Arc<dyn Fn(&str) + Send + Sync>;

struct Pending {
    id: u64,
    key: String,
    title: String,
    run: Action,
    timer: TimerId,
}

pub struct Confirm {
    me: Weak<Confirm>,
    bus: Bus,
    timers: Arc<dyn Timers>,
    workers: Arc<dyn Workers>,
    timeout_s: f64,
    announce: Announce,
    pending: Mutex<(u64, Option<Pending>)>,
}
impl Confirm {
    /// Subscribes to ConfirmAnswered.
    pub fn new(
        bus: Bus,
        timers: Arc<dyn Timers>,
        workers: Arc<dyn Workers>,
        timeout_s: f64,
        announce: Announce,
    ) -> Arc<Self> { /* see the source */ }
    /// Returns at once: NO_UI when nobody subscribes to ConfirmRequested; busy() while another is
    /// pending (never replaced); else publishes ConfirmRequested and returns pending().
    pub fn request(&self, key: &str, title: &str, detail: &str, run: Action) -> String { /* see the source */ }
    pub fn pending_title(&self) -> Option<String> {
        self.pending.lock().1.as_ref().map(|p| p.title.clone())
    }
    /// Wrong or stale key: ignored. No: ConfirmClosed(No), announces "Cancelled: <title>.".
    /// Yes: ConfirmClosed(Yes), then runs the action on a worker; its sentence, or
    /// "That failed: <error>", is announced, and ConfirmDone says which it was. Expiry: ConfirmClosed(Expired), nothing announced.
    pub fn resolve(&self, key: &str, accepted: bool) { /* see the source */ }
    pub fn cancel_all(&self, outcome: Outcome) {
        self.close(|_| true, outcome);
    }

    fn close(&self, wanted: impl Fn(&Pending) -> bool, outcome: Outcome) -> Option<Pending> { /* see the source */ }
}
```

#### `crates/alfred-core/src/tool.rs`

```rust
//! The tool registry: the only API a tool file needs.
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::{Condvar, Mutex};
use serde_json::{Map, Value, json};

use crate::boot::Core;
use crate::bus::{Event, Level};
use crate::confirm::Confirm;
use crate::platform::Platform;
use crate::services::{Prompt, Services};
use crate::{AlfredError, ErrorKind, Res, bail};

// ---- schema helpers (Gemini function-declaration dialect, upper-case types) ----
fn typed(kind: &str, description: &str) -> Value {
    json!({"type": kind, "description": description})
}
pub fn string(description: &str) -> Value {
    typed("STRING", description)
}
pub fn number(description: &str) -> Value {
    typed("NUMBER", description)
}
pub fn integer(description: &str) -> Value {
    typed("INTEGER", description)
}
pub fn boolean(description: &str) -> Value {
    typed("BOOLEAN", description)
}
pub fn object(description: &str) -> Value {
    typed("OBJECT", description)
}
/// An array of strings.
pub fn strings(description: &str) -> Value {
    array(json!({"type": "STRING"}), description)
}
/// An array of anything else; `items` is that schema.
pub fn array(items: Value, description: &str) -> Value {
    json!({"type": "ARRAY", "items": items, "description": description})
}

// ---- arguments (the model sends loose types; never trust them) ----
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Args(pub Map<String, Value>);
impl Args {
    /// Keeps objects only, and drops nulls.
    pub fn from_value(v: Value) -> Self { /* see the source */ }
    pub fn raw(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }
    pub fn has(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }
    /// Trimmed text, "" when absent. 5.0 reads "5", true reads "true".
    pub fn str(&self, key: &str) -> String {
        self.str_or(key, "")
    }
    pub fn str_or(&self, key: &str, default: &str) -> String {
        self.0.get(key).map_or_else(|| default.to_owned(), plain)
    }
    /// Err "'<v>' is not a number."; "" and absent give the default. "1,200" is 1200.
    pub fn num(&self, key: &str, default: f64) -> Res<f64> { /* see the source */ }
    pub fn int(&self, key: &str, default: i64) -> Res<i64> {
        Ok(self.num(key, default as f64)? as i64)
    }
    pub fn bool(&self, key: &str, default: bool) -> bool { /* see the source */ }
    /// Trimmed non-empty entries; a plain string is split at commas.
    pub fn list(&self, key: &str) -> Vec<String> { /* see the source */ }
    /// Lower-cased value with spaces and dashes as underscores; must be one of `allowed`.
    /// Err "Unknown <key> '<v>'. Use one of: a, b."
    pub fn choice(&self, key: &str, allowed: &[&str], default: &str) -> Res<String> { /* see the source */ }
}
/// How a loose value reads as text.
pub fn plain(v: &Value) -> String { /* see the source */ }

// ---- results ----
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Then {
    #[default]
    Nothing,
    Sleep,
    Shutdown,
    ClearChat,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolResult {
    pub text: String,
    /// The tool did not do it, and `text` says why. The model gets it as an error, not as a result.
    pub failed: bool,
    /// The reply goes with SILENT scheduling; the model stays quiet.
    pub silent: bool,
    /// Hold app prompts back this long afterwards (music just started).
    pub quiet_s: f64,
    /// JPEG shown to the model right after the tool response.
    pub image: Option<Vec<u8>>,
    /// e.g. "[IMAGE SOURCE: SCREEN CAPTURE]"
    pub image_note: String,
    /// What the session does after the reply.
    pub then: Then,
}
impl From<String> for ToolResult {
    fn from(text: String) -> Self {
        Self { text, ..Self::default() }
    }
}
impl From<&str> for ToolResult {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}
pub type ToolOut = Res<ToolResult>;

// ---- context ----
/// A one-way flag a tool can wait on.
#[derive(Clone, Default)]
pub struct Cancel(Arc<(Mutex<bool>, Condvar, AtomicBool)>);
impl Cancel {
    /// Nobody waits for the result any more.
    pub fn set(&self) { /* see the source */ }
    /// The user pressed Stop: what was done until then is still told.
    pub fn stop(&self) { /* see the source */ }
    pub fn is_set(&self) -> bool {
        *self.0.0.lock()
    }
    /// By `set`, not only by `stop`.
    pub fn is_unwanted(&self) -> bool { /* see the source */ }
    /// Real time. True when cancelled. Tools use ToolCtx::wait instead.
    pub fn wait(&self, secs: f64) -> bool { /* see the source */ }
}

pub type CallTool = Arc<dyn Fn(&str, Map<String, Value>) -> String + Send + Sync>;

#[derive(Clone)]
pub struct ToolCtx {
    pub core: Arc<Core>,
    pub services: Arc<Services>,
    pub platform: Arc<dyn Platform>,
    pub gate: Arc<Confirm>,
    pub cancel: Cancel,
    /// Last file the user dropped on the window.
    pub attached_file: Option<PathBuf>,
    /// Runs another tool (protocol_engine only). One loop guard per top-level call.
    pub call_tool: Option<CallTool>,
}
impl ToolCtx {
    /// Speak later, when the conversation is idle. Never interrupts. A toast without a session.
    pub fn say(&self, text: &str, key: &str) { /* see the source */ }
    pub fn show(&self, title: &str, text: &str) {
        self.core.bus.publish(Event::ShowContent { title: title.into(), text: text.into() });
    }
    pub fn toast(&self, text: &str, level: Level) {
        self.core.bus.toast(text, level);
    }
    /// Refuses while the user has "Look only" on. Before every click, key and typed text.
    pub fn may_act(&self) -> Res<()> { /* see the source */ }
    /// Parks a destructive action behind the on-screen Yes/No. Return this unchanged.
    pub fn confirm(
        &self,
        key: &str,
        title: &str,
        detail: &str,
        run: impl FnOnce() -> Res<String> + Send + 'static,
    ) -> String {
        self.gate.request(key, title, detail, Box::new(run))
    }
    /// Pause inside a tool. True when the call was cancelled: stop then. Instant in tests.
    pub fn wait(&self, secs: f64) -> bool {
        self.core.clock.wait(secs, &self.cancel)
    }
}

// ---- a tool ----
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheduling {
    WhenIdle,
    Silent,
    Interrupt,
}
impl Scheduling {
    pub fn wire(self) -> &'static str { /* see the source */ }
}
type ToolFn = Arc<dyn Fn(&Args, &ToolCtx) -> ToolOut + Send + Sync>;

#[derive(Clone)]
pub struct Tool {
    pub name: &'static str,
    pub description: String,
    pub params: Map<String, Value>,
    pub required: Vec<&'static str>,
    pub blocking: bool,
    pub declare_behavior: bool,
    pub scheduling: Option<Scheduling>,
    /// std::env::consts::OS values ("macos", "windows", "linux"); empty = everywhere.
    pub platforms: &'static [&'static str],
    /// After this the reply is "Still working on ...".
    pub timeout_s: f64,
    /// Identical calls allowed per user request.
    pub repeat: u32,
    /// The loop-guard key is the name alone.
    pub once_per_request: bool,
    f: ToolFn,
}
impl Tool {
    /// `f` is `fn(&Args, &ToolCtx) -> Res<R>` with R = String, &str or ToolResult. It runs on
    /// its own thread and may block.
    pub fn new<R: Into<ToolResult>>(
        name: &'static str,
        description: &str,
        f: impl Fn(&Args, &ToolCtx) -> Res<R> + Send + Sync + 'static,
    ) -> Self { /* see the source */ }
    /// Parameters are declared in the order they are added.
    pub fn param(mut self, name: &str, schema: Value) -> Self {
        self.params.insert(name.into(), schema);
        self
    }
    pub fn required(mut self, names: &[&'static str]) -> Self {
        self.required = names.to_vec();
        self
    }
    pub fn non_blocking(mut self) -> Self {
        self.blocking = false;
        self
    }
    /// Sends an explicit "behavior": "BLOCKING", as the legacy app did for six tools.
    pub fn declare_behavior(mut self) -> Self {
        self.declare_behavior = true;
        self
    }
    pub fn scheduling(mut self, s: Scheduling) -> Self {
        self.scheduling = Some(s);
        self
    }
    pub fn platforms(mut self, p: &'static [&'static str]) -> Self {
        self.platforms = p;
        self
    }
    pub fn timeout(mut self, s: f64) -> Self {
        self.timeout_s = s;
        self
    }
    pub fn repeat(mut self, n: u32) -> Self {
        self.repeat = n;
        self
    }
    pub fn once_per_request(mut self) -> Self {
        self.once_per_request = true;
        self
    }
    /// The voice model does not get this tool while `ready` says no; it is told that `what` is missing.
    pub fn needs(mut self, what: &'static str, ready: fn(&Core, &Services) -> bool) -> Self { /* see the source */ }

    /// The JSON Gemini gets.
    pub fn declaration(&self) -> Value { /* see the source */ }
    fn runs_here(&self) -> bool {
        self.platforms.is_empty() || self.platforms.contains(&std::env::consts::OS)
    }
}

#[derive(Default)]
pub struct Registry {
    tools: BTreeMap<&'static str, Tool>,
}
impl Registry {
    pub fn new() -> Self {
        Self::default()
    }
    /// Panics on a duplicate or bad name and on a required name without a parameter: these are
    /// mistakes in the code, caught by the first test that registers the tool.
    pub fn add(&mut self, tool: Tool) { /* see the source */ }
    pub fn get(&self, name: &str) -> Option<&Tool> {
        self.tools.get(name)
    }
    pub fn names(&self) -> Vec<&'static str> {
        self.tools.keys().copied().collect()
    }
    /// Sorted by name, without the tools of other systems.
    pub fn declarations(&self) -> Vec<Value> {
        self.tools.values().filter(|t| t.runs_here()).map(Tool::declaration).collect()
    }
    /// declarations() without the tools that cannot work until something is set up, and what that is.
    pub fn live(&self, core: &Core, services: &Services) -> (Vec<Value>, Vec<&'static str>) { /* see the source */ }
    /// Runs one tool. Never fails and never panics. No loop guard here: that is the Dispatcher.
    pub fn call(&self, name: &str, args: Value, ctx: &ToolCtx, cap: usize) -> ToolResult { /* see the source */ }
}
```

#### `crates/alfred-core/src/services.rs`

```rust
//! Service traits and the bag that holds them. Crates reach each other only through these.
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use chrono::{NaiveDate, NaiveDateTime};
use parking_lot::RwLock;
use serde_json::Value;

use crate::bus::{Playback, State};
use crate::tool::Cancel;
use crate::{AlfredError, Res};

// ---- session (alfred-session) ----
/// An app prompt for the model. tag "ANNOUNCE" sends "[ANNOUNCE] Tell the user this now, in one
/// short sentence: <text>"; any other tag sends "[<tag>] <text>".
#[derive(Debug, Clone, PartialEq)]
pub struct Prompt {
    pub text: String,
    pub tag: String,
    pub key: String,
    pub priority: i32,
    pub ttl_s: f64,
    pub tools_allowed: bool,
    pub needs_awake: bool,
}
impl Prompt {
    pub fn announce(text: impl Into<String>) -> Self { /* see the source */ }
    pub fn tagged(tag: &str, text: impl Into<String>) -> Self {
        Self { tag: tag.into(), ..Self::announce(text) }
    }
    /// The same non-empty key replaces a queued prompt.
    pub fn key(mut self, k: &str) -> Self {
        self.key = k.into();
        self
    }
    pub fn priority(mut self, p: i32) -> Self {
        self.priority = p;
        self
    }
    pub fn ttl(mut self, s: f64) -> Self {
        self.ttl_s = s;
        self
    }
    pub fn tools_allowed(mut self) -> Self {
        self.tools_allowed = true;
        self
    }
    pub fn needs_awake(mut self) -> Self {
        self.needs_awake = true;
        self
    }
}
/// Every method is thread-safe and returns at once.
pub trait SessionApi: Send + Sync {
    /// Queued until the conversation is idle; never interrupts speech. Offline or expired: shown
    /// as a Toast instead.
    fn say(&self, prompt: Prompt);
    fn send_user_text(&self, text: &str, source: &str);
    fn send_image(&self, jpeg: Vec<u8>, note: &str);
    fn interrupt(&self);
    fn sleep(&self, reason: &str);
    fn wake(&self, reason: &str);
    fn reconnect(&self, reason: &str, fresh: bool);
    fn request_shutdown(&self);
    /// A fresh session; publishes ChatCleared.
    fn clear_chat(&self);
    fn state(&self) -> State;
    /// No link and none on the way, so say() would only show a Toast. After a long sleep the state is
    /// Offline too, but then a wake or a prompt connects at once: that is false here.
    fn is_offline(&self) -> bool {
        self.state() == State::Offline
    }
    fn is_awake(&self) -> bool;
    /// Model turn, tool running or user speaking.
    fn is_busy(&self) -> bool;
    /// Since the last real user input.
    fn seconds_since_user(&self) -> f64;
    fn hold_prompts(&self, seconds: f64);
}

// ---- brain (alfred-gemini) ----
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Fast,
    Smart,
    /// One step of a browser or app job: the best model that answers within seconds, and it thinks
    /// first.
    Steps,
    /// As Steps: divides a task into parts.
    Plan,
    /// As Steps, but the models for quick answers come first: the best one has few requests a day.
    LightSteps,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub prompt: String,
    pub tier: Tier,
    pub parts: Vec<(Vec<u8>, String)>,
    /// json(): pictures at medium resolution, half the tokens. Too coarse to find a small icon.
    pub medium_pictures: bool,
    pub timeout_s: f64,
}
impl Ask {
    pub fn fast(prompt: impl Into<String>) -> Self {
        Self { prompt: prompt.into(), tier: Tier::Fast, parts: vec![], medium_pictures: false, timeout_s: 20.0 }
    }
    pub fn smart(prompt: impl Into<String>) -> Self {
        Self { tier: Tier::Smart, ..Self::fast(prompt) }
    }
    pub fn steps(prompt: impl Into<String>) -> Self {
        Self { tier: Tier::Steps, timeout_s: 36.0, ..Self::fast(prompt) }
    }
    /// An image, audio or PDF part.
    pub fn part(mut self, bytes: Vec<u8>, mime: &str) -> Self {
        self.parts.push((bytes, mime.into()));
        self
    }
    pub fn medium_pictures(mut self) -> Self {
        self.medium_pictures = true;
        self
    }
    pub fn timeout(mut self, s: f64) -> Self {
        self.timeout_s = s;
        self
    }
}
/// Web pages that a search came from: (title, address).
pub type Pages = Vec<(String, String)>;
/// What Google says about a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCheck { Works, Wrong, QuotaUsedUp, NoAnswer }
/// How `Llm::trouble` begins when every model has used up its day: nobody waits for that.
pub const DAY_IS_OVER: &str = "The Gemini quota for today is used up";
/// One-shot Gemini calls. They block, never fail loudly, and give None on any failure.
pub trait Llm: Send + Sync {
    fn text(&self, ask: &Ask) -> Option<String>;
    fn json(&self, ask: &Ask) -> Option<Value>;
    /// Google-grounded answer; None on failure or while the quota breaker is open.
    fn search(&self, query: &str, timeout_s: f64) -> Option<String>;
    /// search(), and the pages it drew on.
    fn search_pages(&self, query: &str, timeout_s: f64) -> Option<(String, Pages)> { /* see the source */ }
    /// search() would be refused right now: its quota is used up. Asks nobody.
    fn search_closed(&self) -> bool { false }
    /// The model that gave the last answer this thread got.
    fn answered(&self) -> Option<String> { None }
    /// One small call with this key, which need not be the saved one. Never logs it.
    fn check_key(&self, _key: &str) -> KeyCheck { KeyCheck::NoAnswer }
}
pub trait Memory: Send + Sync {
    fn get(&self, category: &str, key: &str) -> Option<String>;
    /// A sentence.
    fn save(&self, category: &str, key: &str, value: &str) -> Res<String>;
    fn forget(&self, category: &str, key: &str) -> Res<bool>;
    /// (category, key, value)
    fn search(&self, query: &str, limit: usize) -> Vec<(String, String, String)>;
    fn prompt_block(&self) -> String;
    /// Keeps a finished conversation on disk, without typed text and secrets, until it is learned from.
    fn keep_talk(&self, lines: &[String]) -> Res<()>;
    /// Learns from every kept conversation. Blocks for a model call each; call it on a worker.
    fn learn(&self, llm: &dyn Llm);
    /// Every fact, promise and conversation, for good. Watches ("monitors") stay.
    fn forget_everything(&self) -> Res<()>;
    /// A raw top-level key such as "monitors".
    fn section(&self, name: &str, default: Value) -> Value;
    fn set_section(&self, name: &str, value: Value) -> Res<()>;
}

/// spec/prompt.txt filled in; built once per connection, off the UI thread.
pub trait PromptBuilder: Send + Sync {
    /// missing: what is not set up, so its tools are not declared.
    fn build(&self, missing: &[&str]) -> String;
}

// ---- services ----
/// Stored tasks keep the on-disk JSON shape (id, name, trigger_time, recurrence, action_type,
/// payload, status, warned, acknowledged).
pub trait Scheduler: Send + Sync {
    /// recurrence "once" | "daily"; action_type "speak" | "reminder" | "macro" | "job"; payload is an
    /// object, or text that becomes {"message": text}. Returns the stored task.
    fn add(
        &self,
        name: &str,
        when: NaiveDateTime,
        recurrence: &str,
        action_type: &str,
        payload: Value,
    ) -> Res<Value>;
    /// How many were cancelled.
    fn cancel(&self, id_or_name: &str) -> Res<usize>;
    fn tasks(&self, active_only: bool) -> Vec<Value>;
    fn due_on(&self, day: NaiveDate) -> Vec<Value>;
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewsItem {
    pub title: String,
    pub url: String,
    pub source: String,
    pub snippet: String,
    pub date: String,
}
pub trait Search: Send + Sync {
    /// A spoken-length answer. mode: "search" | "news" | "research" | "price" | "compare" (query: "A, B in
    /// terms of price"), or "background", a search that nobody waits for and that may take longer,
    /// or "private", the same but only Gemini sees the words.
    fn web(&self, query: &str, mode: &str) -> Res<String>;
    /// web(), and the pages it came from. None for news.
    fn found(&self, query: &str, mode: &str) -> Res<(String, Pages)> { /* see the source */ }
    fn news(&self, query: &str, max_results: usize) -> Res<Vec<NewsItem>>;
    /// news() without grounded search, for checks that nobody asked for. Err when the feed cannot be read.
    fn headlines(&self, query: &str, max_results: usize) -> Res<Vec<NewsItem>> { /* see the source */ }
    /// Why no search can be answered right now: grounded search is closed and the free sources just failed.
    /// Asks nobody.
    fn down(&self) -> Option<String> { None }
    /// The words of a public web page.
    fn page(&self, url: &str) -> Res<String> { /* see the source */ }
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MailItem {
    pub sender: String,
    pub subject: String,
    pub snippet: String,
}
pub trait Mail: Send + Sync {
    fn configured(&self) -> bool;
    /// (total unread, newest first)
    fn unread(&self, max_count: usize) -> Res<(usize, Vec<MailItem>)>;
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Capture {
    pub jpeg: Vec<u8>,
    /// "[IMAGE SOURCE: SCREEN CAPTURE]" or "[IMAGE SOURCE: WEBCAM]"
    pub note: String,
    /// "[WINDOW_CONTEXT] App: ... | Title: ... | Monitor: ..."
    pub context: String,
}
/// Text and its box as fractions of the image, origin top left.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OcrLine {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
pub trait Vision: Send + Sync {
    /// Monitors count from 1.
    fn screen(&self, monitor: u32) -> Res<Capture>;
    /// Only this part of the desktop.
    fn area(&self, at: crate::marks::Area) -> Res<Capture> { /* unsupported */ }
    /// The screen is locked or the display sleeps: a picture of it shows nothing.
    fn screen_off(&self) -> bool { false }
    /// Two pictures of the screen look the same, the clock in the menu bar aside. False when unsure.
    fn same(&self, one: &[u8], other: &[u8]) -> bool { false }
    fn camera(&self) -> Res<Capture>;
    fn close_camera(&self) -> String;
    fn ocr(&self, image: &[u8]) -> Res<Vec<OcrLine>>;
}
#[derive(Debug, Clone, PartialEq)]
pub struct VideoStatus {
    pub state: Playback,
    pub title: String,
    pub position_s: f64,
    pub duration_s: f64,
    pub volume: u8,
}
pub trait Video: Send + Sync {
    /// Query or URL; "Starting <title>." Starts nothing once cancelled or stopped.
    fn play(&self, target: &str, start_s: f64, cancel: &Cancel) -> Res<String>;
    /// toggle | pause | resume | stop | fullscreen | replay | seek | seek_rel | volume | louder |
    /// quieter | mute | unmute | query_time
    fn command(&self, action: &str, value: f64) -> Res<String>;
    fn status(&self) -> VideoStatus;
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MusicStatus {
    pub playing: bool,
    pub track: String,
    pub volume: u8,
}
pub trait Music: Send + Sync {
    /// play | pause | toggle | next | prev | stop | volume
    fn command(&self, action: &str, value: f64) -> Res<String>;
    fn status(&self) -> MusicStatus;
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FocusStatus {
    pub active: bool,
    pub label: String,
    pub minutes_left: i64,
    pub paused: bool,
}
pub trait Focus: Send + Sync {
    fn status(&self) -> FocusStatus;
}
pub trait Watch: Send + Sync {
    fn summary(&self) -> String;
    fn stop_all(&self) -> usize;
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Quote {
    pub symbol: String,
    pub display_name: String,
    pub price: f64,
    pub change_pct: f64,
    pub currency: String,
}
pub trait Market: Send + Sync {
    fn quote(&self, symbol: &str) -> Option<Quote>;
    fn watches(&self) -> Vec<Value>;
}
pub trait Phone: Send + Sync {
    /// Starts the server on first use; publishes PhonePairing.
    fn start_pairing(&self);
    fn stop(&self);
    fn is_linked(&self) -> bool;
}

// ---- the bag ----
/// Filled once at boot. Empty = the feature is absent or failed to start.
pub struct Slot<T: ?Sized> {
    label: &'static str,
    cell: OnceLock<Arc<T>>,
}
impl<T: ?Sized> Slot<T> {
    const fn new(label: &'static str) -> Self {
        Self { label, cell: OnceLock::new() }
    }
    /// A second set is ignored and logged.
    pub fn set(&self, v: Arc<T>) {
        if self.cell.set(v).is_err() {
            log::error!("{} was set twice", self.label);
        }
    }
    pub fn get(&self) -> Option<Arc<T>> {
        self.cell.get().cloned()
    }
    /// Err "<Label> is not available right now."
    pub fn need(&self) -> Res<Arc<T>> {
        self.get().ok_or_else(|| AlfredError::user(format!("{} is not available right now.", self.label)))
    }
}
macro_rules! bag {
    ($($name:ident: $t:ty = $label:literal),* $(,)?) => {
        pub struct Services {
            $( pub $name: Slot<$t>, )*
            ext: RwLock<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
        }
        impl Default for Services {
            fn default() -> Self { Self { $( $name: Slot::new($label), )* ext: RwLock::default() } }
        }
        impl Services {
            /// slot name -> filled, for the boot log and --check.
            pub fn loaded(&self) -> Vec<(&'static str, bool)> {
                vec![$( (stringify!($name), self.$name.cell.get().is_some()) ),*]
            }
        }
    };
}
bag! {
    session: dyn SessionApi = "Session",
    audio_in: dyn crate::audio::MicSource = "The microphone",
    audio_out: dyn crate::audio::SpeakerSink = "The speaker",
    wake: dyn crate::audio::WakeDetector = "The wake word",
    ducker: dyn crate::audio::Ducker = "Ducking",
    llm: dyn Llm = "Gemini",
    memory: dyn Memory = "Memory",
    scheduler: dyn Scheduler = "Scheduler",
    search: dyn Search = "Search",
    mail: dyn Mail = "Mail",
    vision: dyn Vision = "Vision",
    video: dyn Video = "Video",
    music: dyn Music = "Music",
    focus: dyn Focus = "Focus",
    watch: dyn Watch = "Watch",
    market: dyn Market = "Market",
    phone: dyn Phone = "Phone",
    link: dyn crate::link::LinkFactory = "The live link",
    prompt: dyn PromptBuilder = "The system prompt",
    devices: dyn crate::audio::AudioDevices = "The device list",
    // All tools, for a tool that uses others. Filled when the registry is complete.
    tools: crate::tool::Registry = "The tool list",
}
impl Services {
    /// A concrete service for tools of the same crate (e.g. Spotify, FocusSessions). Never used
    /// across crates.
    pub fn put_ext<T: Any + Send + Sync>(&self, v: Arc<T>) {
        self.ext.write().insert(TypeId::of::<T>(), v);
    }
    pub fn ext<T: Any + Send + Sync>(&self) -> Res<Arc<T>> { /* see the source */ }
}
```

#### `crates/alfred-core/src/platform.rs`

```rust
//! The operating system. Every method has a default that answers honestly "not here", so a
//! backend implements only what it can do. NullPlatform is the default set as it is.
use std::sync::Arc;

use crate::{AlfredError, Res};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct WindowInfo {
    pub id: String,
    pub app: String,
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WinState {
    Minimize,
    Maximize,
    Restore,
    Close,
    Fullscreen,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    Lock,
    SleepDisplay,
    Restart,
    Shutdown,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggle {
    Wifi,
    DarkMode,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}
/// What the user has to allow before Alfred can do something (macOS Privacy & Security).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Perm {
    Accessibility,
    Screen,
    Microphone,
    Camera,
    /// Apple Events to the browser Alfred drives.
    Browser,
    /// Apple Events to everything else; tested with System Events.
    Apps,
}
impl Perm {
    pub const ALL: [Perm; 6] =
        [Perm::Accessibility, Perm::Screen, Perm::Microphone, Perm::Camera, Perm::Browser, Perm::Apps];
    pub fn label(self) -> &'static str {
        match self {
            Perm::Accessibility => "Accessibility",
            Perm::Screen => "Screen Recording",
            Perm::Microphone => "Microphone",
            Perm::Camera => "Camera",
            Perm::Browser => "Automation of the browser",
            Perm::Apps => "Automation of other apps",
        }
    }
    /// Ends every refusal for this reason: by it Registry::call knows which row to open.
    pub fn fix(self) -> String {
        format!("See {} in my Permissions panel.", self.label())
    }
    pub fn refused_in(text: &str) -> Option<Perm> {
        Self::ALL.into_iter().find(|p| text.contains(&p.fix()))
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grant {
    Granted,
    NotAsked,
    /// Refused or switched off. Accessibility and Screen say this too when nobody was asked, and
    /// when the switch is on for an older build of Alfred: macOS does not tell these apart.
    Denied,
    /// macOS says yes, but it does not work.
    NotWorking,
    /// The other app is closed, so macOS does not say.
    Unknown,
}
impl Grant {
    pub fn is_missing(self) -> bool {
        matches!(self, Grant::Denied | Grant::NotWorking)
    }
}

/// Called with (app name, window title), on any thread.
pub type FrontFn = Arc<dyn Fn(&str, &str) + Send + Sync>;
/// Undoes a registration when dropped.
#[must_use]
pub struct Guarded {
    pub undo: Option<Box<dyn FnOnce() + Send + Sync>>,
}
impl Drop for Guarded {
    fn drop(&mut self) {
        if let Some(f) = self.undo.take() {
            f()
        }
    }
}

fn no<T>() -> Res<T> {
    Err(AlfredError::unsupported())
}

#[allow(unused_variables)]
pub trait Platform: Send + Sync {
    fn name(&self) -> &'static str; // "mac" | "windows" | "linux" | "null" | "fake"
    // ---- apps and windows ----
    /// ("", "") when unknown.
    fn frontmost(&self) -> (String, String) {
        Default::default()
    }
    /// Push notifications, never a poll. An empty Guarded where the OS has none.
    fn on_frontmost_changed(&self, f: FrontFn) -> Guarded {
        Guarded { undo: None }
    }
    /// Returns the name actually opened.
    fn open_app(&self, name: &str) -> Res<String> {
        no()
    }
    /// Only a real scheme passes; file: and bare paths are refused. browser "" = the default.
    fn open_url(&self, url: &str, browser: &str) -> Res<()> {
        no()
    }
    fn open_path(&self, path: &str) -> Res<()> {
        no()
    }
    fn reveal(&self, path: &str) -> Res<()> {
        no()
    }
    fn default_browser(&self) -> String {
        String::new()
    }
    fn running_apps(&self) -> Vec<String> {
        vec![]
    }
    fn quit_app(&self, name: &str) -> Res<()> {
        no()
    }
    /// Refuses pid <= 1 and Alfred himself.
    fn kill_process(&self, pid: i32) -> Res<()> {
        no()
    }
    fn can_move_windows(&self) -> bool {
        false
    }
    fn windows(&self) -> Vec<WindowInfo> {
        vec![]
    }
    fn move_window(&self, id: &str, x: i32, y: i32, w: i32, h: i32) -> Res<()> {
        no()
    }
    fn window_state(&self, id: &str, state: WinState) -> Res<()> {
        no()
    }
    fn focus_window(&self, title: &str) -> bool {
        false
    }
    /// Main screen in points; (0, 0) without a display.
    fn screen_size(&self) -> (i32, i32) {
        (0, 0)
    }
    /// Whether a point of the desktop is on any display; true where that is not known.
    fn on_a_display(&self, x: f32, y: f32) -> bool {
        true
    }
    // ---- sound ----
    fn get_volume(&self) -> Option<u8> {
        None
    }
    fn set_volume(&self, percent: u8) -> Res<()> {
        no()
    }
    fn set_output_muted(&self, muted: bool) -> Res<()> {
        no()
    }
    /// OS input mute, without a process.
    fn mic_muted(&self) -> Option<bool> {
        None
    }
    /// Running players only: [("Spotify", 80)].
    fn media_volumes(&self) -> Vec<(String, u8)> {
        vec![]
    }
    fn set_media_volume(&self, app: &str, percent: u8) -> Res<()> {
        no()
    }
    // ---- input ----
    fn clipboard_get(&self) -> Res<String> {
        no()
    }
    fn clipboard_set(&self, text: &str) -> Res<()> {
        no()
    }
    /// As clipboard_set, for a password. True when the clipboard history of the desktop was told to leave it out.
    fn clipboard_set_secret(&self, text: &str) -> Res<bool> {
        self.clipboard_set(text).map(|()| false)
    }
    /// Empties the clipboard if it still holds `text`.
    fn clipboard_clear(&self, text: &str) -> Res<()> {
        if self.clipboard_get()? == text { self.clipboard_set("") } else { Ok(()) }
    }
    /// Clipboard paste into the focused app; the old clipboard text comes back 0.5 s later.
    fn paste_text(&self, text: &str) -> Res<()> {
        no()
    }
    /// ["mod", "shift", "3"]; "mod" is cmd on macOS and ctrl elsewhere.
    fn hotkey(&self, keys: &[&str]) -> Res<()> {
        no()
    }
    fn press(&self, key: &str) -> Res<()> {
        no()
    }
    fn click(&self, x: i32, y: i32, button: Button, count: u8) -> Res<()> {
        no()
    }
    fn move_mouse(&self, x: i32, y: i32) -> Res<()> {
        no()
    }
    /// Positive scrolls up (or left).
    fn scroll(&self, amount: i32, horizontal: bool) -> Res<()> {
        no()
    }
    // ---- system ----
    fn power(&self, action: Power) -> Res<()> {
        no()
    }
    /// The new state.
    fn toggle(&self, what: Toggle) -> Res<bool> {
        no()
    }
    fn brightness(&self, delta: i32) -> Res<()> {
        no()
    }
    fn set_wallpaper(&self, path: &str) -> Res<()> {
        no()
    }
    fn notify(&self, title: &str, text: &str) -> Res<()> {
        no()
    }
    fn trash(&self, path: &str) -> Res<()> {
        no()
    }
    // ---- app integration ----
    /// The user asked the system for less motion. Quick, so also for the UI thread.
    fn reduce_motion(&self) -> bool {
        false
    }
    fn set_autostart(&self, enabled: bool) -> Res<()> {
        no()
    }
    fn autostart_enabled(&self) -> bool {
        false
    }
    fn set_app_icon(&self, png_path: &str) -> bool {
        false
    }
    /// Tests each one for real and asks the user nothing; empty where the system has none. May run a
    /// process, so not on the UI thread; nor the four below.
    fn permissions(&self) -> Vec<(Perm, Grant)> {
        vec![]
    }
    /// One of them, tested alone; for other apps those that `permission_settings` was opened for.
    fn permission(&self, which: Perm) -> Grant {
        self.permissions().into_iter().find(|r| r.0 == which).map_or(Grant::Unknown, |r| r.1)
    }
    /// Shows the system's own question, where it still has one. May wait for the answer.
    fn ask_permission(&self, which: Perm) -> Res<()> {
        no()
    }
    /// Forgets what the system holds about Alfred (and only him) for this one, then asks again.
    fn repair_permission(&self, which: Perm) -> Res<()> {
        no()
    }
    /// Opens the page of the system settings that has the switch.
    fn permission_settings(&self, which: Perm) -> Res<()> {
        no()
    }
    // ---- macOS automation drivers ----
    fn page(&self) -> Option<Arc<dyn PageDriver>> {
        None
    }
    fn ax(&self) -> Option<Arc<dyn AxDriver>> {
        None
    }
}

pub struct NullPlatform;
impl Platform for NullPlatform {
    fn name(&self) -> &'static str {
        "null"
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PageSnap {
    pub url: String,
    pub title: String,
    /// Part 1 of the page text; `read_text` gives the others.
    pub text: String,
    /// How many parts the page text has.
    pub parts: usize,
    /// The text that is on the screen now, with the numbers of the controls in it.
    pub screen: String,
    /// The beginning of what comes below the screen.
    pub below: String,
    /// How far the page is scrolled: "2 of 5" screens.
    pub at: String,
    /// The dialog or pop-up in front of the page; "" when there is none.
    pub front: String,
    /// The control that has the keyboard cursor.
    pub cursor: String,
    /// One line for each control: `[12] button "Add" (disabled) near "Milk"`. Those on the screen
    /// come first.
    pub controls: Vec<String>,
    /// How many of `controls` are on the screen.
    pub seen: usize,
    /// How many controls are not listed.
    pub rest: usize,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TabInfo {
    /// Stays the same while the tab is open. Safari has no such number: there it is "window:place", and
    /// another tab has it once one before it is closed.
    pub id: String,
    pub title: String,
    pub url: String,
    /// The tab the user is looking at: the active one of the front window.
    pub active: bool,
}

/// Drives the front tab of the user's own browser (Python: platform/mac_page.py). `target` is
/// `[12]` (control 12 of the last snapshot; an error when that is another control by now), visible
/// text, or a CSS selector. Returned strings are short facts; those of an action also say what it
/// changed on the page, in the page's own words.
pub trait PageDriver: Send + Sync {
    fn pick_browser(&self, name: &str) -> Res<String>;
    fn goto(&self, app: &str, url: &str) -> Res<String>;
    fn new_tab(&self, app: &str) -> Res<String>;
    fn close_tab(&self, app: &str, query: &str) -> Res<String>;
    fn switch_tab(&self, app: &str, direction: &str) -> Res<String>;
    /// The open tabs of every window, front window first. Never starts the browser.
    fn list_tabs(&self, app: &str) -> Res<Vec<TabInfo>>;
    /// Brings forward the open tab whose title or address contains `query`. The error names the
    /// open tabs.
    fn focus_tab(&self, app: &str, query: &str) -> Res<String>;
    /// Brings forward exactly this one of `list_tabs`.
    fn show_tab(&self, app: &str, tab: &TabInfo) -> Res<String> { /* default: unsupported */ }
    fn reopen_tab(&self, app: &str) -> Res<String>;
    fn close_window(&self, app: &str) -> Res<String>;
    fn snapshot(&self, app: &str) -> Res<PageSnap>;
    /// One part of the page text, counted from 1.
    fn read_text(&self, app: &str, part: usize) -> Res<String>;
    fn click(&self, app: &str, target: &str) -> Res<String>;
    /// Puts the pointer on something, for menus and notes that show only then.
    fn hover(&self, app: &str, target: &str) -> Res<String>;
    /// target "" = the focused or first text field. In a list, text is the option to choose. `add`
    /// keeps what the field has. Password fields are refused (NeedsUser).
    fn type_text(&self, app: &str, target: &str, text: &str, submit: bool, add: bool) -> Res<String>;
    /// "up" | "down" (most of a screen) | "top" | "bottom"
    fn scroll(&self, app: &str, direction: &str) -> Res<String>;
    /// Scrolls to text on the page; the same text again goes to the next place that has it.
    fn find(&self, app: &str, text: &str) -> Res<String>;
    /// Waits until `text` is on the page (or `gone` from it); with no text, until the page changes.
    fn wait(&self, app: &str, text: &str, gone: bool, secs: f64) -> Res<String>;
    /// "back" | "forward" | "reload"
    fn history(&self, app: &str, how: &str) -> Res<String>;
    fn press(&self, app: &str, key: &str) -> Res<String>;
    /// Scrolls to `target` as click does and says where it is on the screen; `at` is empty when that
    /// is not certain. Starts nothing on the page.
    #[allow(unused_variables)]
    fn locate(&self, app: &str, target: &str) -> Res<Spot> {
        no()
    }
    /// All text and controls of the page, on the screen or not.
    #[allow(unused_variables)]
    fn bits(&self, app: &str) -> Res<Vec<Bit>> {
        no()
    }
    /// Where these of the last `bits` are, as one place; `words` narrows a text to them. `scroll` brings
    /// the first one into view when none can be seen.
    #[allow(unused_variables)]
    fn place(&self, app: &str, of: &[usize], words: &str, scroll: bool) -> Res<Spot> {
        no()
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AxSnap {
    /// Which look this was: see `AxDriver::current`.
    pub id: u64,
    pub app: String,
    pub window: String,
    pub elements: Vec<String>,
}

/// Drives native apps through the Accessibility API (Python: platform/mac_ax.py). `n` is a
/// number from the last snapshot.
pub trait AxDriver: Send + Sync {
    fn trusted(&self) -> bool;
    fn permission_hint(&self) -> &'static str;
    fn open_app(&self, name: &str) -> Res<String>;
    fn snapshot(&self, app: &str) -> Res<AxSnap>;
    fn press(&self, n: usize) -> Res<String>;
    /// Whether the numbers still are those of snapshot `id`: all callers share the last one.
    fn current(&self, id: u64) -> bool { /* default: true */ }
    /// The number of the only control of the last snapshot that is called `words`, and nothing more:
    /// "Save" is not "Don't Save".
    fn named(&self, words: &str) -> Res<usize> { /* default: unsupported */ }
    fn set_text(&self, n: usize, text: &str, submit: bool) -> Res<String>;
    fn key(&self, combo: &str) -> Res<String>;
    /// path "File > New Window"
    fn menu(&self, app: &str, path: &str) -> Res<String>;
    fn list_windows(&self) -> Res<Vec<WindowInfo>>;
    fn move_window(&self, id: &str, x: i32, y: i32, w: i32, h: i32) -> Res<()>;
    fn set_window_state(&self, id: &str, state: WinState) -> Res<()>;
    /// Element `n`, when it can be seen; `at` is empty when something lies over it. Its name never holds what the user typed.
    #[allow(unused_variables)]
    fn spot(&self, n: usize) -> Option<Spot> {
        None
    }
    /// All text and controls of the front window, and the names of the menus. `page`: also what is inside
    /// web pages. Leaves the numbers of the last snapshot alone.
    #[allow(unused_variables)]
    fn bits(&self, app: &str, page: bool) -> Res<Vec<Bit>> {
        no()
    }
    /// Where these of the last `bits` are, as one place; `at` is empty when all are out of view or covered.
    fn place(&self, _of: &[usize]) -> Res<Spot> {
        no()
    }
    /// The items one level inside the menus of `app` that fit `words` best, each at its menu's name.
    #[allow(unused_variables)]
    fn menu_items(&self, app: &str, words: &str) -> Res<Vec<Spot>> {
        no()
    }
}
```

#### `crates/alfred-core/src/audio.rs`

```rust
//! Audio traits. PCM is always int16 mono: 16 kHz in, 24 kHz out.
use std::sync::Arc;

use crate::bus::WakeState;
use crate::platform::Guarded;

/// (512-sample block, level 0..1). Runs on the audio thread: copy, hand off, return.
pub type ChunkFn = Arc<dyn Fn(&[i16], f32) + Send + Sync>;
pub type TapFn = Arc<dyn Fn(&[i16]) + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Input,
    Output,
}

pub trait AudioDevices: Send + Sync {
    /// Names as the settings store them, without duplicates. Asked for when the sheet opens.
    fn list(&self, kind: DeviceKind) -> crate::Res<Vec<String>>;
}

pub trait MicSource: Send + Sync {
    /// Opening twice is a no-op. A failure publishes AudioStatus{ok: false} once; the engine then
    /// tries again every few seconds until close(). Must not block the caller for the device to start.
    fn open(&self, on_chunk: ChunkFn);
    /// Really closes the stream: zero callbacks, zero CPU. Resets Meter.mic.
    fn close(&self);
    fn reopen(&self);
    fn is_open(&self) -> bool;
    fn add_tap(&self, f: TapFn) -> Guarded;
    fn device_name(&self) -> String;
}

pub trait SpeakerSink: Send + Sync {
    fn open(&self);
    fn close(&self);
    fn reopen(&self);
    /// Never blocks. Taps get every chunk, on the calling thread.
    fn play(&self, pcm: &[i16]);
    /// Drops everything queued, now, and fires the drained callbacks if it was playing.
    fn flush(&self);
    /// Queued audio plus device latency.
    fn pending_s(&self) -> f64;
    /// Clock::mono() when the ring ran dry; None while playing.
    fn idle_since(&self) -> Option<f64>;
    /// Called once per drain, on any thread. With no device, every play() counts as a drain.
    fn on_drained(&self, f: Arc<dyn Fn() + Send + Sync>);
    fn add_tap(&self, f: TapFn) -> Guarded;
    fn device_name(&self) -> String;
}

pub trait WakeDetector: Send + Sync {
    /// on_wake(score) runs on the wake thread. The thread exists only between start and stop.
    fn start(&self, on_wake: Arc<dyn Fn(f32) + Send + Sync>);
    fn stop(&self);
    /// From the audio thread; drops the oldest beyond 60 blocks.
    fn feed(&self, pcm: &[i16]);
    fn status(&self) -> WakeState;
}

pub trait Ducker: Send + Sync {
    /// Idempotent; saves previous volumes to data/duck_state.json first. May block.
    fn duck(&self);
    /// Idempotent; also called at boot for a stale state file. May block.
    fn restore(&self);
}
```

#### `crates/alfred-core/src/link.rs`

```rust
//! The live Gemini link as a pair of channels. alfred-gemini implements LinkFactory over a raw
//! WebSocket; alfred-session is its only user and has a scripted one in its tests.
use std::future::Future;
use std::pin::Pin;

use serde_json::{Map, Value};
use tokio::sync::mpsc;

use crate::config::TurnTuning;

pub const LIVE_MODEL: &str = "models/gemini-3.1-flash-live-preview";

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub args: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LinkSetup {
    pub api_key: String,
    pub system_prompt: String,
    pub tools: Vec<Value>,
    pub voice: String,
    pub model: String,
    pub resume_handle: Option<String>,
    pub thinking: bool,
    /// 0 full, 1 no proactive audio, 2 also no tuning and no media resolution
    pub tier: u8,
    pub proactive_audio: bool,
    pub media_resolution: String,
    pub turn_tuning: TurnTuning,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ServerEvent {
    Audio(Vec<i16>),
    InputText(String),
    OutputText(String),
    ToolCalls(Vec<ToolCall>),
    ToolCancel(Vec<String>),
    Interrupted,
    GenerationDone,
    TurnDone,
    Resumable(String),
    GoAway { time_left_s: f64 },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClientMsg {
    Audio(Vec<i16>),
    AudioEnd,
    Text(String),
    /// Earlier turns, {"role", "parts"} in Gemini's own form, that the model does not answer.
    History(Vec<Value>),
    /// What the user shows while speaking: part of their turn, asks for no reply by itself.
    Frame(Vec<u8>),
    Image { jpeg: Vec<u8>, note: String },
    ToolResponse { id: String, name: String, text: String, failed: bool, scheduling: Option<&'static str> },
    Close,
}

/// Why a connection ended or never started. code is None for DNS, TLS and timeouts, so the
/// reconnect policy can tell a network fault from what the server said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkClosed {
    pub code: Option<u16>,
    pub reason: String,
}

pub struct LinkConn {
    /// A failed send means the link is gone; the reason arrives on rx.
    pub tx: mpsc::Sender<ClientMsg>,
    /// Exactly one Err ends the stream, then None.
    pub rx: mpsc::Receiver<Result<ServerEvent, LinkClosed>>,
}

pub type ConnectFuture = Pin<Box<dyn Future<Output = Result<LinkConn, LinkClosed>> + Send>>;
pub trait LinkFactory: Send + Sync {
    /// Resolves after the server's setupComplete. Dropping the future aborts the attempt.
    fn connect(&self, setup: LinkSetup) -> ConnectFuture;
}
```

#### `crates/alfred-core/src/ui.rs`

```rust
//! What the window needs from other crates, without egui types.
use std::ffi::c_void;

/// Points, origin at the top left of the window's content area.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HostRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// The native video view and the music player. Main thread only (it is not Send).
/// alfred-media implements it; it subscribes to VideoRequested/VideoCommand/MusicCommand itself.
pub trait MediaSurface {
    /// Once, with the window's NSView (macOS) or null (elsewhere).
    fn attach(&mut self, native_view: *mut c_void);
    /// Handles queued commands and player changes, publishes VideoState / MusicState. Returns
    /// seconds until it wants to be called again, None while idle.
    fn tick(&mut self) -> Option<f64>;
    /// (title, state, position_s, duration_s) while a video is loaded.
    fn video(&self) -> Option<(String, crate::bus::Playback, f64, f64)>;
    /// Where the video picture goes; the egui transport bar is drawn by the window below it.
    fn place(&mut self, rect: HostRect);
    fn shutdown(&mut self);
}
/// Used where there is no player (and in UI tests).
pub struct NoMedia;
impl MediaSurface for NoMedia {
    fn attach(&mut self, _v: *mut c_void) {}
    fn tick(&mut self) -> Option<f64> {
        None
    }
    fn video(&self) -> Option<(String, crate::bus::Playback, f64, f64)> {
        None
    }
    fn place(&mut self, _r: HostRect) {}
    fn shutdown(&mut self) {}
}
```

### 3.1 The testkit

Behind the `testkit` feature; every crate has it as a dev-dependency. Unplanned HTTP requests and
processes panic. `registry.call` turns a panic inside a tool into text, so a test that asserts on
the text still notices.

#### `crates/alfred-core/src/testkit.rs`

```rust
//! Fakes for every seam. Nothing here touches the network, a process, a device or real time.
//! Files are real, inside a temp directory that goes away with the bed.
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{Duration, NaiveDate, NaiveDateTime};
use parking_lot::Mutex;
use serde_json::{Value, json};

use crate::boot::{Boot, Core};
use crate::bus::{Bus, Event, EventKind, State};
use crate::cache::Cache;
use crate::config::Config;
use crate::confirm::Confirm;
use crate::guard::Guard;
use crate::net::{Net, Req, Resp};
use crate::paths::Paths;
use crate::platform::*;
use crate::proc::{Cmd, Proc, ProcResult};
use crate::services::*;
use crate::store::Store;
use crate::time::{Clock, Job, TimerId, Timers, Workers};
use crate::tool::{Cancel, Registry, ToolCtx, ToolResult};
use crate::{AlfredError, Res, Tunables};

// ---- time ----
struct TimeState {
    mono: f64,
    start: NaiveDateTime,
    timers: Vec<(f64, TimerId, Job)>,
}
/// Clock and Timers in one. Starts at mono 1000.0 and 2026-03-10 09:00:00 (a Tuesday).
pub struct FakeTime {
    s: Mutex<TimeState>,
    next: AtomicU64,
}
impl FakeTime {
    pub fn new() -> Arc<Self> { /* see the source */ }
    /// Moves the wall clock without moving mono.
    pub fn set_now(&self, t: NaiveDateTime) {
        let mut s = self.s.lock();
        s.start = t - Duration::milliseconds(((s.mono - 1000.0) * 1000.0) as i64);
    }
    /// Runs every timer that comes due, in order, including those armed on the way.
    pub fn advance(&self, secs: f64) { /* see the source */ }
    pub fn armed(&self) -> usize {
        self.s.lock().timers.len()
    }
}
impl Clock for FakeTime {
    fn mono(&self) -> f64 {
        self.s.lock().mono
    }
    fn now(&self) -> NaiveDateTime {
        let s = self.s.lock();
        s.start + Duration::milliseconds(((s.mono - 1000.0) * 1000.0) as i64)
    }
    fn unix(&self) -> f64 {
        self.now().and_utc().timestamp_millis() as f64 / 1000.0
    }
    fn wait(&self, secs: f64, cancel: &Cancel) -> bool {
        self.advance(secs);
        cancel.is_set()
    }
}
impl Timers for FakeTime {
    fn after(&self, secs: f64, f: Job) -> TimerId { /* see the source */ }
    fn cancel(&self, id: TimerId) {
        let gone: Vec<_> = self.s.lock().timers.extract_if(.., |t| t.1 == id).collect();
        drop(gone); // after the lock: a job may own a TimerSlot that cancels on drop
    }
}
/// Runs the job at once on the caller's thread.
pub struct InlineWorkers;
impl Workers for InlineWorkers {
    fn spawn(&self, _name: &str, f: Job) {
        f()
    }
}

// ---- net and processes ----
/// Unplanned URLs panic. The newest matching plan wins.
#[derive(Default)]
pub struct FakeNet {
    pub sent: Mutex<Vec<Req>>,
    plans: Mutex<Vec<(String, Res<Resp>)>>,
}
impl FakeNet {
    pub fn on_json(&self, url_part: &str, body: Value) {
        self.on_bytes(url_part, 200, body.to_string().as_bytes());
    }
    pub fn on_text(&self, url_part: &str, body: &str) {
        self.on_bytes(url_part, 200, body.as_bytes());
    }
    pub fn on_bytes(&self, url_part: &str, status: u16, body: &[u8]) {
        self.plans.lock().push((url_part.into(), Ok(Resp { status, body: body.into(), headers: vec![] })));
    }
    pub fn on_error(&self, url_part: &str, say: &str) {
        self.plans.lock().push((url_part.into(), Err(AlfredError::user(say))));
    }
}
impl Net for FakeNet {
    fn send(&self, req: &Req) -> Res<Resp> { /* see the source */ }
}
/// Unplanned commands panic. A plan matches on its argv prefix; the newest wins.
#[derive(Default)]
pub struct FakeProc {
    pub ran: Mutex<Vec<Cmd>>,
    pub spawned: Mutex<Vec<Cmd>>,
    pub missing: Mutex<Vec<String>>,
    plans: Mutex<Vec<(Vec<String>, ProcResult)>>,
}
impl FakeProc {
    pub fn on(&self, argv_prefix: &[&str], out: &str) {
        self.on_result(argv_prefix, 0, out, "");
    }
    pub fn on_result(&self, argv_prefix: &[&str], code: i32, out: &str, err: &str) {
        let key = argv_prefix.iter().map(|s| s.to_string()).collect();
        self.plans.lock().push((key, ProcResult { code, out: out.into(), err: err.into() }));
    }
    /// argv of every run, for short assertions.
    pub fn argvs(&self) -> Vec<Vec<String>> {
        self.ran.lock().iter().map(|c| c.argv.clone()).collect()
    }
}
impl Proc for FakeProc {
    fn run(&self, cmd: &Cmd) -> ProcResult { /* see the source */ }
    fn spawn(&self, cmd: &Cmd) -> u32 {
        self.spawned.lock().push(cmd.clone());
        4242
    }
    /// The bare name, so that plans match, unless it is in `missing`.
    fn which(&self, name: &str) -> Option<String> {
        (!self.missing.lock().iter().any(|m| m == name)).then(|| name.to_owned())
    }
    fn launches(&self) -> u64 {
        (self.ran.lock().len() + self.spawned.lock().len()) as u64
    }
}

// ---- platform ----
/// Records each action as text, e.g. "hotkey mod+shift+3". `fail` makes every action an Err.
pub struct FakePlatform {
    pub calls: Mutex<Vec<String>>,
    pub fail: Mutex<Option<AlfredError>>,
    pub front: Mutex<(String, String)>,
    pub windows: Mutex<Vec<WindowInfo>>,
    pub apps: Mutex<Vec<String>>,
    pub volume: Mutex<Option<u8>>,
    pub muted_mic: Mutex<Option<bool>>,
    pub players: Mutex<Vec<(String, u8)>>,
    pub clipboard: Mutex<String>,
    pub page: Mutex<Option<Arc<dyn PageDriver>>>,
    pub ax: Mutex<Option<Arc<dyn AxDriver>>>,
    /// What permissions() answers.
    pub grants: Mutex<Vec<(Perm, Grant)>>,
    /// What reduce_motion() answers.
    pub still: Mutex<bool>,
    front_fns: Arc<Mutex<Vec<FrontFn>>>,
}
impl Default for FakePlatform {
    fn default() -> Self { /* see the source */ }
}
impl FakePlatform {
    fn did(&self, what: String) -> Res<()> {
        self.calls.lock().push(what);
        self.fail.lock().clone().map_or(Ok(()), Err)
    }
    pub fn called(&self) -> Vec<String> {
        self.calls.lock().clone()
    }
    /// Changes the front window and tells the subscribers.
    pub fn switch_to(&self, app: &str, title: &str) { /* see the source */ }
}
impl Platform for FakePlatform {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn frontmost(&self) -> (String, String) {
        self.front.lock().clone()
    }
    fn on_frontmost_changed(&self, f: FrontFn) -> Guarded {
        self.front_fns.lock().push(f.clone());
        let fns = self.front_fns.clone();
        Guarded { undo: Some(Box::new(move || fns.lock().retain(|g| !Arc::ptr_eq(g, &f)))) }
    }
    fn open_app(&self, name: &str) -> Res<String> {
        self.did(format!("open_app {name}")).map(|()| name.into())
    }
    fn open_url(&self, url: &str, browser: &str) -> Res<()> {
        self.did(format!("open_url {url} {browser}").trim().into())
    }
    fn open_path(&self, path: &str) -> Res<()> {
        self.did(format!("open_path {path}"))
    }
    fn reveal(&self, path: &str) -> Res<()> {
        self.did(format!("reveal {path}"))
    }
    fn running_apps(&self) -> Vec<String> {
        self.apps.lock().clone()
    }
    fn quit_app(&self, name: &str) -> Res<()> {
        self.did(format!("quit_app {name}"))
    }
    fn kill_process(&self, pid: i32) -> Res<()> {
        self.did(format!("kill_process {pid}"))
    }
    fn can_move_windows(&self) -> bool {
        true
    }
    fn windows(&self) -> Vec<WindowInfo> {
        self.windows.lock().clone()
    }
    fn move_window(&self, id: &str, x: i32, y: i32, w: i32, h: i32) -> Res<()> {
        self.did(format!("move_window {id} {x} {y} {w} {h}"))
    }
    fn window_state(&self, id: &str, s: WinState) -> Res<()> {
        self.did(format!("window_state {id} {s:?}"))
    }
    fn focus_window(&self, title: &str) -> bool {
        self.did(format!("focus_window {title}")).is_ok()
    }
    fn screen_size(&self) -> (i32, i32) {
        (1440, 900)
    }
    fn on_a_display(&self, x: f32, y: f32) -> bool {
        (0.0..1440.0).contains(&x) && (0.0..900.0).contains(&y)
    }
    fn get_volume(&self) -> Option<u8> {
        *self.volume.lock()
    }
    fn set_volume(&self, p: u8) -> Res<()> {
        *self.volume.lock() = Some(p);
        self.did(format!("set_volume {p}"))
    }
    fn set_output_muted(&self, m: bool) -> Res<()> {
        self.did(format!("set_output_muted {m}"))
    }
    fn mic_muted(&self) -> Option<bool> {
        *self.muted_mic.lock()
    }
    fn media_volumes(&self) -> Vec<(String, u8)> {
        self.players.lock().clone()
    }
    fn set_media_volume(&self, app: &str, p: u8) -> Res<()> {
        self.did(format!("set_media_volume {app} {p}"))
    }
    fn clipboard_get(&self) -> Res<String> {
        Ok(self.clipboard.lock().clone())
    }
    fn clipboard_set(&self, text: &str) -> Res<()> {
        *self.clipboard.lock() = text.into();
        self.did("clipboard_set".into())
    }
    fn paste_text(&self, text: &str) -> Res<()> {
        self.did(format!("paste_text {text}"))
    }
    fn hotkey(&self, keys: &[&str]) -> Res<()> {
        self.did(format!("hotkey {}", keys.join("+")))
    }
    fn press(&self, key: &str) -> Res<()> {
        self.did(format!("press {key}"))
    }
    fn click(&self, x: i32, y: i32, b: Button, n: u8) -> Res<()> {
        self.did(format!("click {x} {y} {b:?} {n}"))
    }
    fn move_mouse(&self, x: i32, y: i32) -> Res<()> {
        self.did(format!("move_mouse {x} {y}"))
    }
    fn scroll(&self, n: i32, h: bool) -> Res<()> {
        self.did(format!("scroll {n} {h}"))
    }
    fn power(&self, a: Power) -> Res<()> {
        self.did(format!("power {a:?}"))
    }
    fn toggle(&self, t: Toggle) -> Res<bool> {
        self.did(format!("toggle {t:?}")).map(|()| true)
    }
    fn brightness(&self, d: i32) -> Res<()> {
        self.did(format!("brightness {d}"))
    }
    fn set_wallpaper(&self, p: &str) -> Res<()> {
        self.did(format!("set_wallpaper {p}"))
    }
    fn notify(&self, t: &str, x: &str) -> Res<()> {
        self.did(format!("notify {t}: {x}"))
    }
    fn trash(&self, p: &str) -> Res<()> {
        self.did(format!("trash {p}"))
    }
    fn set_autostart(&self, on: bool) -> Res<()> {
        self.did(format!("set_autostart {on}"))
    }
    fn set_app_icon(&self, p: &str) -> bool {
        self.did(format!("set_app_icon {p}")).is_ok()
    }
    fn permissions(&self) -> Vec<(Perm, Grant)> {
        self.grants.lock().clone()
    }
    fn reduce_motion(&self) -> bool {
        *self.still.lock()
    }
    fn ask_permission(&self, p: Perm) -> Res<()> {
        self.did(format!("ask_permission {p:?}"))
    }
    fn repair_permission(&self, p: Perm) -> Res<()> {
        self.did(format!("repair_permission {p:?}"))
    }
    fn permission_settings(&self, p: Perm) -> Res<()> {
        self.did(format!("permission_settings {p:?}"))
    }
    fn page(&self) -> Option<Arc<dyn PageDriver>> {
        self.page.lock().clone()
    }
    fn ax(&self) -> Option<Arc<dyn AxDriver>> {
        self.ax.lock().clone()
    }
}

// ---- brain and session ----
/// Replies are used in order, then None. `asked` keeps the prompts.
#[derive(Default)]
pub struct FakeLlm {
    pub key: Mutex<Option<KeyCheck>>, // the answer of check_key
    pub asked: Mutex<Vec<String>>,
    pub replies: Mutex<std::collections::VecDeque<Value>>,
}
impl FakeLlm {
    pub fn reply(&self, v: impl Into<Value>) {
        self.replies.lock().push_back(v.into());
    }
    fn next(&self, prompt: &str) -> Option<Value> {
        self.asked.lock().push(prompt.into());
        self.replies.lock().pop_front()
    }
}
impl Llm for FakeLlm {
    fn text(&self, a: &Ask) -> Option<String> {
        self.next(&a.prompt).map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
    }
    fn json(&self, a: &Ask) -> Option<Value> {
        self.next(&a.prompt)
    }
    fn search(&self, q: &str, _t: f64) -> Option<String> {
        self.next(q).and_then(|v| v.as_str().map(str::to_owned))
    }
}
pub struct FakeSession {
    pub said: Mutex<Vec<Prompt>>,
    pub actions: Mutex<Vec<String>>,
    pub now: Mutex<State>,
    pub awake: Mutex<bool>,
    /// With State::Offline: only parked.
    pub parked: Mutex<bool>,
    pub busy: Mutex<bool>,
    pub quiet_s: Mutex<f64>,
}
impl Default for FakeSession {
    fn default() -> Self { /* see the source */ }
}
impl FakeSession {
    pub fn texts(&self) -> Vec<String> {
        self.said.lock().iter().map(|p| p.text.clone()).collect()
    }
    fn did(&self, a: String) {
        self.actions.lock().push(a.trim_end().into());
    }
}
impl SessionApi for FakeSession {
    fn say(&self, p: Prompt) {
        self.said.lock().push(p);
    }
    fn send_user_text(&self, t: &str, s: &str) {
        self.did(format!("user_text {s} {t}"));
    }
    fn send_image(&self, _j: Vec<u8>, n: &str) {
        self.did(format!("image {n}"));
    }
    fn interrupt(&self) {
        self.did("interrupt".into());
    }
    fn sleep(&self, r: &str) {
        self.did(format!("sleep {r}"));
    }
    fn wake(&self, r: &str) {
        self.did(format!("wake {r}"));
    }
    fn reconnect(&self, r: &str, fresh: bool) {
        self.did(format!("reconnect {r} {fresh}"));
    }
    fn request_shutdown(&self) {
        self.did("shutdown".into());
    }
    fn clear_chat(&self) {
        self.did("clear_chat".into());
    }
    fn state(&self) -> State {
        *self.now.lock()
    }
    fn is_offline(&self) -> bool {
        self.state() == State::Offline && !*self.parked.lock()
    }
    fn is_awake(&self) -> bool {
        *self.awake.lock()
    }
    fn is_busy(&self) -> bool {
        *self.busy.lock()
    }
    fn seconds_since_user(&self) -> f64 {
        *self.quiet_s.lock()
    }
    fn hold_prompts(&self, s: f64) {
        self.did(format!("hold {s}"));
    }
}

// ---- the bed ----
/// A runtime handle for TestBed::install in crates without tokio of their own.
pub fn rt() -> tokio::runtime::Handle { /* see the source */ }
/// Everything a test needs. session and llm are filled; a test sets the other slots it uses.
pub struct TestBed {
    pub core: Arc<Core>,
    pub services: Arc<Services>,
    pub gate: Arc<Confirm>,
    pub registry: Registry,
    pub time: Arc<FakeTime>,
    pub net: Arc<FakeNet>,
    pub proc: Arc<FakeProc>,
    pub platform: Arc<FakePlatform>,
    pub session: Arc<FakeSession>,
    pub llm: Arc<FakeLlm>,
    pub events: Arc<Mutex<Vec<Event>>>,
    pub dir: PathBuf,
    _dir: tempfile::TempDir,
}
impl Default for TestBed {
    fn default() -> Self {
        Self::new()
    }
}
impl TestBed {
    /// Paths under a temp dir: code = the real repo root (read-only assets), data = <dir>/data,
    /// home = <dir>/home/.alfred, user = <dir>/home. A recorder subscribes to every event, so
    /// confirmations have a "window".
    pub fn new() -> Self { /* see the source */ }
    /// A bed with one crate's tools: TestBed::with(register).
    pub fn with(register: impl FnOnce(&mut Registry)) -> Self {
        let mut bed = Self::new();
        register(&mut bed.registry);
        bed
    }
    /// Runs a crate's install() against this bed and keeps its tools. Lifecycles are returned,
    /// not started.
    pub fn install(
        &mut self,
        rt: tokio::runtime::Handle,
        f: impl FnOnce(&mut Boot) -> Res<()>,
    ) -> Res<Vec<Arc<dyn crate::Lifecycle>>> { /* see the source */ }
    pub fn ctx(&self) -> ToolCtx { /* see the source */ }
    /// The whole result of one tool call.
    pub fn run(&self, tool: &str, args: Value) -> ToolResult {
        self.registry.call(tool, args, &self.ctx(), 4_000)
    }
    /// Its text.
    pub fn call(&self, tool: &str, args: Value) -> String {
        self.run(tool, args).text
    }
    /// Clicks Yes or No on the pending confirmation and returns what was then announced.
    pub fn answer(&self, accepted: bool) -> String { /* see the source */ }
    /// Published events of one kind.
    pub fn seen(&self, kind: EventKind) -> Vec<Event> {
        self.events.lock().iter().filter(|e| e.kind() == kind).cloned().collect()
    }
}

/// A schema without its descriptions, nested ones included.
fn shape(schema: &Value) -> Value { /* see the source */ }
/// Fails unless each named tool has the parameter names, types, required list, array items,
/// behavior and scheduling recorded in spec/legacy_tools.json, and a description of 1 to 400
/// characters. Every tool crate has one test that calls this with all its tools.
pub fn assert_matches_legacy(reg: &Registry, names: &[&str]) { /* see the source */ }
```

## 4. alfred-ui-kit

Depends on alfred-core and egui; used by alfred-ui, alfred-ui-panels and the bin crate only.

#### `crates/alfred-ui-kit/src/lib.rs`

```rust
//! Shared by the two UI crates: the palette, the font, the widgets' look and the Overlay trait.
use std::sync::Arc;

use alfred_core::{Core, platform::Platform, ui::MediaSurface};
use egui::{Color32, Context, FontId, Rect, Stroke, Ui, vec2};

pub mod theme {
    use super::*;
    pub const BG: Color32 = Color32::from_gray(0x0b);
    pub const PANEL: Color32 = Color32::from_gray(0x12);
    pub const PANEL2: Color32 = Color32::from_gray(0x18);
    pub const BORDER: Color32 = Color32::from_gray(0x23);
    pub const BORDER_A: Color32 = Color32::from_gray(0x33);
    pub const BORDER_B: Color32 = Color32::from_gray(0x5a);
    pub const PRI: Color32 = Color32::from_gray(0xd6);
    pub const PRI_DIM: Color32 = Color32::from_gray(0x8c);
    pub const PRI_GHO: Color32 = Color32::from_gray(0x1e);
    pub const TEXT: Color32 = Color32::from_gray(0xe8);
    pub const TEXT_MED: Color32 = Color32::from_gray(0xa6);
    pub const TEXT_DIM: Color32 = Color32::from_gray(0x6e);
    pub const TEXT_BRIGHT: Color32 = Color32::WHITE;
    pub const WHITE: Color32 = Color32::from_gray(0xf5);
    pub const DARK: Color32 = Color32::from_gray(0x03);
    pub const BAR_BG: Color32 = Color32::from_gray(0x16);
    pub const ACC2: Color32 = Color32::from_gray(0xb3);
    pub const GREEN_D: Color32 = Color32::from_gray(0x7a);
    pub const MUTED: Color32 = Color32::from_gray(0x66);
    pub const MUTED_C: Color32 = Color32::from_gray(0xbd);

    /// Points on screen: Qt's 8.5 / 10 / 13 pt.
    pub const SMALL: f32 = 11.0;
    pub const BODY: f32 = 13.0;
    pub const LARGE: f32 = 17.0;
    pub fn font(size: f32) -> FontId {
        FontId::proportional(size)
    }
    /// The bundled Plus Jakarta Sans at weight 600 (the file is a variable font).
    pub fn bold(size: f32) -> FontId {
        FontId::new(size, egui::FontFamily::Name("bold".into()))
    }
    /// `c` at `alpha` over the blur when frosted, solid otherwise.
    pub fn tint(c: Color32, alpha: f32, frosted: bool) -> Color32 {
        if frosted { c.gamma_multiply(alpha) } else { c }
    }
    /// Loads the font (system fallback when missing) and sets one dark grey style for both egui
    /// themes: ghost buttons, 10 px radius, 28 px min height, 8 px scroll bars, no hue anywhere.
    pub fn install(ctx: &Context, paths: &alfred_core::paths::Paths) {
        ctx.set_fonts(fonts(paths));
        ctx.set_theme(egui::Theme::Dark);
        ctx.all_styles_mut(restyle);
    }

    fn fonts(paths: &alfred_core::paths::Paths) -> egui::FontDefinitions { /* see the source */ }

    fn restyle(style: &mut egui::Style) { /* see the source */ }
}

/// The solid light button (Save, Yes). Ghost buttons are plain ui.button().
pub fn primary_button(ui: &mut Ui, text: &str) -> egui::Response { /* see the source */ }
/// The 14 px radius panel frame every overlay sits in.
pub fn panel_frame(frosted: bool) -> egui::Frame { /* see the source */ }

/// Something floating over the window. It subscribes to the bus itself (Bus::channel) and
/// drains its events in logic(). It never blocks the UI thread.
pub trait Overlay {
    /// Every pass, also while the window is hidden. Ask for repaints with ctx.request_repaint*.
    fn logic(&mut self, ctx: &Context);
    fn visible(&self) -> bool;
    /// Only when visible. `area` is the window below the header and above the footer.
    fn show(&mut self, ui: &mut Ui, area: Rect);
    /// True while Esc should close this overlay.
    fn wants_escape(&self) -> bool {
        self.visible()
    }
    fn on_escape(&mut self) {}
}

/// Built by the bin crate, given to alfred_ui::run.
pub struct UiDeps {
    pub core: Arc<Core>,
    pub platform: Arc<dyn Platform>,
    /// Created on the main thread. NoMedia where there is no player.
    pub media: Box<dyn MediaSurface>,
    /// In z-order, lowest first (alfred_ui_panels::overlays()).
    pub overlays: Vec<Box<dyn Overlay>>,
}
```

UI rules:
- The UI holds no backend reference. It publishes and subscribes on the bus, reads `Config` and
  `Meter`. SettingsSheet may also call `services.devices`, and the permissions panel and notice
  `platform.permissions()` and the three calls after it, on a
  worker (`core.workers`), never on the UI thread.
- Nothing on the UI thread takes longer than 10 ms: no network, no process, no file over 1 MB. An
  image is decoded on a worker and handed over through a channel.
- alfred-ui subscribes to every backend->UI event and calls `ctx.request_repaint()` for each, so an
  overlay that got an event is drawn. There is no periodic repaint: 30 Hz only while the orb moves
  (speaking, listening), otherwise `request_repaint_after` for the next due change (clock minute,
  toast expiry, confirm countdown).
- egui 0.38: `App::logic` runs on every pass, also while the window is hidden; `App::ui` draws.
  `clear_color` returns `[0.0; 4]` so the blur shows. Everything works by keyboard and AccessKit
  labels are set on icon-only buttons.

## 5. Entry points

The public surface of each crate. Anything else is `pub(crate)`.

#### `(shown as one file; each module is a crate)`

```rust
//! Public functions of each crate. Nothing else of a crate is public to other crates.
use std::sync::Arc;

use alfred_core::platform::{AxDriver, PageDriver, Platform};
use alfred_core::ui::MediaSurface;
use alfred_core::{Boot, Core, Registry, Res, Services, Tool};
use alfred_ui_kit::{Overlay, UiDeps};

/// Every feature crate (all but the platform, session, UI and packaging ones).
pub mod any_feature_crate {
    use super::*;
    /// Adds this crate's tools; called by install() and by the schema test.
    pub fn register(_reg: &mut Registry) {
        todo!()
    }
    pub fn install(boot: &mut Boot) -> Res<()> {
        register(&mut boot.registry);
        Ok(())
    }
}
pub mod alfred_mac_drivers {
    use super::*;
    /// macOS only: the crate starts with #![cfg(target_os = "macos")]. Loads nothing until first use.
    pub fn drivers(_core: &Arc<Core>) -> (Arc<dyn PageDriver>, Arc<dyn AxDriver>) {
        todo!()
    }
}
pub mod alfred_platform_mac {
    use super::*;
    /// macOS only: the crate starts with #![cfg(target_os = "macos")].
    pub fn platform(
        _core: &Arc<Core>,
        _page: Arc<dyn PageDriver>,
        _ax: Arc<dyn AxDriver>,
    ) -> Arc<dyn Platform> {
        todo!()
    }
}
pub mod alfred_platform_other {
    use super::*;
    /// Compiled and tested on every OS (argv only, no FFI).
    pub fn windows(_core: &Arc<Core>) -> Arc<dyn Platform> {
        todo!()
    }
    pub fn linux(_core: &Arc<Core>) -> Arc<dyn Platform> {
        todo!()
    }
}
pub mod alfred_vision {
    /// Body of the child process `alfred --camera-grab <index>`: one JPEG on stdout, exit code 0;
    /// 2 = no camera or no frame, 3 = permission refused, with one line on stderr. Main thread.
    pub fn camera_child(_index: u32) -> i32 {
        todo!()
    }
}
pub mod alfred_media {
    use super::*;
    /// Main thread. NoMedia where the OS has no player.
    pub fn surface(_core: &Arc<Core>) -> Box<dyn MediaSurface> {
        todo!()
    }
}
pub mod alfred_session {
    use super::*;
    /// Builds the session from the finished Boot, fills services.session and subscribes to the
    /// bus. The registry is frozen here. Starts nothing.
    pub fn build(_boot: Boot) -> Res<Arc<Session>> {
        todo!()
    }
    pub struct Session {
        _p: (),
    }
    impl Session {
        /// Runs until the shutdown is finished; spawned on the runtime by the bin crate.
        /// Publishes QuitRequested itself when the shutdown_alfred tool ended it.
        pub async fn run(self: Arc<Self>) {
            todo!()
        }
    }
}
pub mod alfred_ui_panels {
    use super::*;
    /// ToastStrip, StatusPills, ContentPanel, ImageView, PermissionNotice, ConfirmBanner, SettingsSheet,
    /// SetupPanel, PermissionsPanel, MemoryPanel, Guide, in this z-order.
    pub fn overlays(
        _core: &Arc<Core>,
        _services: &Arc<Services>,
        _platform: &Arc<dyn Platform>,
    ) -> Vec<Box<dyn Overlay>> {
        todo!()
    }
}
pub mod alfred_ui {
    use super::*;
    /// Blocks on the main thread until ShuttingDown. Publishes QuitRequested when the window
    /// loop ends by itself.
    pub fn run(_deps: UiDeps) -> Res<()> {
        todo!()
    }
}
#[allow(dead_code)]
fn _uses(_: Tool) {}
```

Who fills what in `install`:

| Crate | Slots | Lifecycles, in boot order |
|---|---|---|
| alfred-gemini | llm, memory, prompt, link | |
| alfred-audio | audio_in, audio_out, ducker, devices | `ducker` (start: `restore()` of a stale state file, on a worker) |
| alfred-wake | wake | |
| alfred-vision | vision | |
| alfred-media | video | |
| alfred-music | music (and ext `Spotify`) | |
| alfred-tools-web | search | |
| alfred-tools-comms | mail (and ext `Gmail`, meeting recorder) | `meeting` (stop: finish the file) |
| alfred-tools-money | market (and ext `MarketService`) | `market` |
| alfred-schedule | scheduler | `scheduler`, `proactive` |
| alfred-watch | watch, focus (and ext) | `watch`, `focus` |
| alfred-phone | phone | `phone` (stop: close the server) |
| alfred-tools-notes, -everyday, -files, -computer, -agents, -system | none | none |
| bin crate | session (through `alfred_session::build`) | |

A service must cope with every other slot being empty, also at runtime: use `slot.get()` and carry
on, or `slot.need()?` in a tool.

## 6. Behaviour that types do not show

### 6.1 Session, turn state, outbox, reconnect, dispatcher

`spec/python-docs/CONTRACTS.md` section 11 (dispatcher rules D1-D8, session rules 1-10) and
`spec/python-docs/ARCHITECTURE.md` sections 7 and 8 are binding, with these translations:

| Python | Rust |
|---|---|
| `loop.call_at(next_deadline)` | one `tokio::time::sleep_until` in the session's `select!`, re-armed on every transition |
| tool pool of 4 threads | one named `std::thread` per tool call, at most 12 alive (D4 caps an epoch at 12); more are queued |
| `GateView` swapped by reference | a `Copy` struct in a `parking_lot::Mutex`, held for the copy only |
| `loop.call_soon_threadsafe(queue.put_nowait)` | a bounded `VecDeque` (40 blocks, drop oldest) plus `tokio::sync::Notify` |
| `ctx.call_tool` from `app.make_ctx` | `ContextFactory` in alfred-session: a nested `Dispatcher` per top-level call, so all steps of a routine share one loop guard and one cap |
| `FileAttached` | session keeps the last path for `ToolCtx.attached_file` and sends `[FILE_UPLOADED] path=<path> \| name=<name> \| type=<ext> \| size=<n> bytes \| Briefly tell the user you have the file and ask what to do with it.` |

Pure logic (`state.rs`, `reconnect.rs`, `outbox.rs`) takes `now: f64` and owns no clock.
`cancel` is observed by `ToolCtx::wait` and by long loops in tools; a thread is never killed.

### 6.2 Gemini Live on the wire (alfred-gemini only)

Captured offline from google-genai 2.34.0 driving a fake socket; not tried against the live server.

- URL `wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.<v>.GenerativeService.BidiGenerateContent`,
  `<v>` = `v1alpha` when `tier == 0 && proactive_audio`, else `v1beta`. Headers
  `Content-Type: application/json` and `x-goog-api-key: <key>`. The key is never in the URL.
- Connect timeout `connect_timeout_s` (20 s) covers TCP, TLS, upgrade and `setupComplete`.
- The first message is `setup`; nothing else is sent before `{"setupComplete":{}}` arrives. Server
  frames may be **binary** frames that contain JSON.

```json
{"setup":{"model":"models/gemini-3.1-flash-live-preview",
 "generationConfig":{"responseModalities":["AUDIO"],"mediaResolution":"MEDIA_RESOLUTION_MEDIUM",
  "speechConfig":{"voice_config":{"prebuilt_voice_config":{"voice_name":"Charon"}}},
  "thinkingConfig":{"thinking_level":"MINIMAL"}},
 "systemInstruction":{"parts":[{"text":"SYS"}],"role":"user"},
 "tools":[{"functionDeclarations":[{"name":"t","description":"d",
   "parameters":{"type":"OBJECT","properties":{},"required":[]},"behavior":"NON_BLOCKING"}]}],
 "sessionResumption":{"handle":"H"},
 "inputAudioTranscription":{},"outputAudioTranscription":{},
 "realtimeInputConfig":{"automatic_activity_detection":{
   "end_of_speech_sensitivity":"END_SENSITIVITY_HIGH","prefix_padding_ms":150,"silence_duration_ms":550}},
 "contextWindowCompression":{"sliding_window":{}},
 "proactivity":{"proactive_audio":true}}}
```

| Condition | Change |
|---|---|
| `thinking` | `"thinkingConfig":{"thinking_budget":-1}` |
| no resume handle | `"sessionResumption":{}` |
| `turn_tuning.enabled` is false | no `realtimeInputConfig`; a sensitivity of `"default"` leaves its key out; start sensitivity is `start_of_speech_sensitivity: START_SENSITIVITY_HIGH/LOW` |
| `media_resolution` not low/medium/high | no `mediaResolution` |
| tier 1 (or `proactive_audio` off) | no `proactivity` |
| tier 2 | also no `mediaResolution` and no `realtimeInputConfig` |

Client messages:

```json
{"realtime_input":{"audio":{"data":"<base64>","mime_type":"audio/pcm"}}}
{"realtime_input":{"audioStreamEnd":true}}
{"client_content":{"turns":[{"parts":[{"text":"hi"}],"role":"user"}],"turnComplete":true}}
{"client_content":{"turns":[{"role":"model","parts":[{"text":"yes"}]}],"turnComplete":false}}
{"client_content":{"turns":[{"parts":[{"inlineData":{"data":"<base64>","mime_type":"image/jpeg"}},{"text":"note"}],"role":"user"}],"turnComplete":true}}
{"tool_response":{"functionResponses":[{"scheduling":"SILENT","id":"1","name":"t","response":{"result":"ok"}}]}}
```

`scheduling` is left out when there is none. Never send the old `media_chunks`: the server closes
with 1007.

Server messages (camelCase), turned into events in this order for each message:
`sessionResumptionUpdate{newHandle,resumable}` -> Resumable (only when resumable and non-empty);
`serverContent.modelTurn.parts[].inlineData.data` -> Audio (skip parts with `thought: true`);
`serverContent.inputTranscription.text` -> InputText; `outputTranscription.text` -> OutputText;
`interrupted` -> Interrupted; `toolCall.functionCalls[{id,name,args}]` -> ToolCalls;
`toolCallCancellation.ids` -> ToolCancel; `generationComplete` -> GenerationDone; `turnComplete` ->
TurnDone; `goAway.timeLeft` ("50s") -> GoAway; `usageMetadata` only goes to the log.
Transcripts lose `<ctrl\d+>` marks and control characters. Audio is 24 kHz int16 little endian and
accepts standard and url-safe base64. A close frame gives `LinkClosed{code: Some(..), reason}`; DNS,
TLS, timeouts and resets give `code: None`.

### 6.3 One-shot Gemini (alfred-gemini `llm.rs`)

POST `https://generativelanguage.googleapis.com/v1beta/models/<model>:generateContent` through
`core.net` with `x-goog-api-key`. Body: `contents[{role:"user", parts}]`, parts as `inlineData` then
text; JSON answers with `generationConfig.responseMimeType = "application/json"` and the tolerant
parser of `llm.py`; search with `tools:[{"google_search":{}}]`. The models:

| Use | First model |
|---|---|
| steps of a job, plan of a divided task | gemini-3-flash-preview |
| fast, smart, search | gemini-3.5-flash-lite |

Then the backups of Settings, Models (`backup_model_1` to `_4`; `Config::models(job)` gives the whole list, each
once): gemini-3.5-flash-lite, gemini-3.1-flash-lite, gemini-flash-lite-latest, gemini-flash-latest. A model
that hangs gets the whole deadline (12 s for a step), then the next is asked: with half as much again, at
least 10 s, or with as much again when the deadline is over 60 s. A model that hung rests a minute, but is
asked all the same when every model rests: it may have been the connection. `Llm::answered()` is the
model that gave this thread its last answer; the job panel shows it (`Event::JobModel`).

Lite mode (`lite_mode`): `LIGHTEST_MODEL` first for every job and little thinking, no learning pass and no
recent conversations in the prompt, one sub-agent at a time, 12 steps for a browser or app job, 5 for a
helper, 40 calls and 15 minutes for a divided task. `Event::QuotaUsedUp` (every model for a one-shot call,
search not counted) while he is awake and online makes Alfred offer it once a day, counted from the start of
the app; `computer_settings` `lite_mode` turns it on or off. The last 30 conversations wait to be learned from.

A refusal rests that model as long as the server asks, or by its kind (`limits.rs`; search counts
separately). With every model resting (and none of them only because it hung) no request is sent, and
`Llm::trouble()` is the sentence for the user. The model chosen in Settings (`Config::model(job)`) takes the place of the first. Minimum HTTP timeout 10 s.
Never an Err: `None`.

### 6.4 Audio, wake word, voice profile

- Capture: 16 kHz mono int16, 512-sample blocks, whatever the device's own format is. Playback:
  24 kHz mono in, the device's format out. The cpal streams live on one owner thread because they
  may not be `Send`; `open/close/reopen` post to it. Callbacks do not log and do not allocate beyond
  the block copy.
- Wake pipeline, from openWakeWord 0.6 streaming: int16 samples cast to f32 **without scaling**.
  Every 1,280 samples: `models/melspectrogram.onnx` on the newest 1,280+480 samples, output squeezed
  to rows of 32, `x / 10 + 2`, appended to a mel buffer (starts as ones(76,32), keeps 970 rows).
  `models/embedding_model.onnx` on the last 76 rows as [1,76,32,1] gives 96 floats, appended to a
  feature buffer (keeps 120). `models/alfred.onnx` on the last 16 features as [1,16,96] gives the
  score. The first 5 scores after a reset count as 0. The feature buffer starts from the embeddings
  of 4 s of noise in Python; use a fixed-seed noise so tests are repeatable.
- The score is the larger of the model and the personal layer (`head.rs`, `data/wake_head.json`,
  threshold `wake_head_threshold`), trained after enrolment when `data/wakeword_samples/negative` holds
  at least 20 clips. The loaded model is kept between sleeps.
- A wake is a score of at least `wake_threshold` (0.038) for `wake_frames` (2) frames in a row, with
  a maximum RMS over the last 19 frames of at least 50, not within 1.2 s of the last one, and, when
  a voice profile exists, the voiced part of the last 1.5 s accepted by the speaker check. The thread flushes with 20
  silent frames after loading and after each candidate. Enrolment suppresses wakes.
- Speaker features: 25 ms Hamming window, 10 ms hop, 512-point FFT, power / 512, 80 HTK mel filters
  with bins floor(513 * hz / 16000), 10*log10 (zero becomes f64 epsilon), per-bin mean removed, at
  least 6,400 samples (zero padded); `models/speaker_verifier.onnx` `feats` [1,T,80] -> `embs`
  [1,512], L2-normalised.
- Score = .50 centroid + .35 best + .15 mean of the top 3 (without a centroid .70 best + .30 top 3).
  Accept at the profile's threshold (default 0.52). Clips under 0.30 s or RMS 40 are not checked.
- Enrolment: 8 clips of 2 s, 6 s wait for speech; 0.40-4.00 s, RMS at least 50, at most 1% of
  samples clipped (>= 32700); pairwise floors .32/.35/.40 as in `voiceprint.py`; threshold =
  clip(mean * .85, .48, .58). File: `~/.alfred/voice_profiles/<id>.json`, mode 0600, directory 0700,
  fields schema_version 1, profile_id, user_name, enrolled_at, template_embeddings,
  centroid_embedding, threshold, sample_count, metadata{avg_pairwise_sim, model: "campplus"}.
  Existing profiles must keep working: the Rust features must match numpy to 1e-3.

### 6.5 Files

Shapes: `spec/python-docs/CONTRACTS.md` sections 3 and 4, and the module that owns each file.
JSON stores keep key order (`preserve_order`) and unknown keys. Indent 4 for config/api_keys.json,
2 elsewhere unless the Python writer passes something else. `config/music_playlist.json` is
`{"current_track": str, "tracks": [str], "base_volume": float}` and may start with a BOM. A file the
app cannot parse is renamed `<stem>.damaged-<ns>.<ext>`, never overwritten.

Dates in files are local, naive and written like Python's `isoformat()`: `text::iso`.

### 6.6 Idle budget

Ten idle minutes start no process and no thread, and send no HTTP request. The wiring agent tests
this with fakes over the whole app. Services arm one timer for their next due time and none when
nothing is due.

## 7. Worked examples

Complete tool files with tests. They are the finished `convert_currency` and `intel_notes`, in place
as `crates/alfred-tools-money/src/currency.rs` and `crates/alfred-tools-notes/src/intel.rs`: the
packages that own those tools start from them.

#### `convert.rs: HTTP plus cache`

```rust
//! convert_currency: an HTTP tool with a cache.
use alfred_core::net::Req;
use alfred_core::text::{commas, head};
use alfred_core::tool::{number, string, strings};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, Value, bail};

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "convert_currency",
            "Converts money between currencies at today's mid-market rate: 'what is 200 dirhams in \
             rupees'. Never estimate a rate yourself.",
            convert,
        )
        .param("amount", number("Default 1."))
        .param("from_currency", string("ISO code, e.g. AED."))
        .param("to_currencies", strings("ISO codes, e.g. ['INR']."))
        .required(&["from_currency", "to_currencies"]),
    );
}

fn code(value: &str) -> Res<String> {
    let c = value.trim().to_uppercase();
    if c.len() != 3 || !c.bytes().all(|b| b.is_ascii_uppercase()) {
        bail!("'{value}' is not a three-letter currency code.");
    }
    Ok(c)
}

fn rates(ctx: &ToolCtx, base: &str) -> Res<Value> {
    let key = format!("fx:{base}");
    if let Some(hit) = ctx.core.cache.get(&key) {
        return Ok(hit);
    }
    let data = ctx.core.net.json(&Req::get(format!("https://open.er-api.com/v6/latest/{base}")))?;
    if data["result"] != "success" {
        bail!("I could not get exchange rates for {base}.")
    }
    ctx.core.cache.put(&key, data.clone(), 3600.0);
    Ok(data)
}

fn convert(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let base = code(&args.str("from_currency"))?;
    let targets = args.list("to_currencies").iter().map(|t| code(t)).collect::<Res<Vec<_>>>()?;
    if targets.is_empty() {
        bail!("Which currency should I convert to?")
    }
    let amount = args.num("amount", 1.0)?;
    let data = rates(ctx, &base)?;
    let (mut known, mut unknown) = (vec![], vec![]);
    for t in targets {
        match data["rates"][&t].as_f64() {
            Some(rate) => known.push(format!("{} {t}", commas(amount * rate, 2))),
            None => unknown.push(t),
        }
    }
    if known.is_empty() {
        return Ok(format!("I have no rate for {}.", unknown.join(", ")));
    }
    let day = head(data["time_last_update_utc"].as_str().unwrap_or("today"), 16).trim();
    let mut out = format!(
        "{} {base} = {} (mid-market rate of {day}; banks and cards charge a little more)",
        commas(amount, 2),
        known.join(", ")
    );
    if !unknown.is_empty() {
        out += &format!(". No rate for {}.", unknown.join(", "));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::json;
    use alfred_core::testkit::{TestBed, assert_matches_legacy};

    fn bed() -> TestBed {
        let bed = TestBed::with(register);
        bed.net.on_json("open.er-api.com/v6/latest/AED", json!({"result": "success",
            "time_last_update_utc": "Tue, 10 Mar 2026 00:00:01 +0000", "rates": {"INR": 22.7, "USD": 0.2723}}));
        bed
    }

    #[test]
    fn schema() {
        assert_matches_legacy(&bed().registry, &["convert_currency"]);
    }

    #[test]
    fn converts_and_caches_the_rates_for_an_hour() {
        let bed = bed();
        let args = json!({"amount": "200", "from_currency": "aed", "to_currencies": ["INR", "XYZ"]});
        let said = bed.call("convert_currency", args.clone());
        assert_eq!(
            said,
            "200.00 AED = 4,540.00 INR (mid-market rate of Tue, 10 Mar 2026; banks and \
                          cards charge a little more). No rate for XYZ."
        );
        bed.call("convert_currency", args.clone());
        assert_eq!(bed.net.sent.lock().len(), 1);
        bed.time.advance(3601.0);
        bed.call("convert_currency", args);
        assert_eq!(bed.net.sent.lock().len(), 2);
    }

    #[test]
    fn bad_input_is_a_sentence() {
        let bed = bed();
        assert_eq!(
            bed.call("convert_currency", json!({"from_currency": "dirham", "to_currencies": "INR"})),
            "'dirham' is not a three-letter currency code."
        );
        assert_eq!(bed.call("convert_currency", json!({"from_currency": "AED"})), "Missing: to_currencies.");
        bed.net.on_error("open.er-api.com", "I could not reach open.er-api.com.");
        assert_eq!(
            bed.call("convert_currency", json!({"from_currency": "AED", "to_currencies": ["INR"]})),
            "I could not reach open.er-api.com."
        );
    }
}
```

#### `intel.rs: store, undo and confirmation`

```rust
//! intel_notes: a store tool with undo and a confirmed destructive action.
//! config/intel_notes.json is [{"title", "content", "type", "time", "date"}].
use alfred_core::store::JsonExt;
use alfred_core::text::{head, title_case};
use alfred_core::tool::string;
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, Value, json};

const MAX_NOTES: usize = 200;

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "intel_notes",
            "Saves a note, link, code snippet or reference data to the user's notes when they ask to \
             note or keep something, and lists or clears those notes.",
            intel_notes,
        )
        .param("action", string("add | list | clear. Default add."))
        .param("title", string("Short title for the entry."))
        .param("content", string("The note text, link, code or data. With list or clear: 'all'."))
        .param("note_type", string("note | link | data | code. Detected from the content if left out."))
        .required(&["content"]),
    );
}

fn note_type(content: &str, explicit: &str) -> &'static str {
    if let Some(t) = ["note", "link", "data", "code"].into_iter().find(|t| *t == explicit.to_lowercase()) {
        return t;
    }
    if content.contains("http://") || content.contains("https://") {
        return "link";
    }
    if content.starts_with("```") {
        return "code";
    }
    if content.starts_with(['{', '[']) || (content.contains(':') && content.lines().count() > 2) {
        return "data";
    }
    "note"
}

fn intel_notes(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = args.choice("action", &["add", "list", "clear"], "add")?;
    let (store, path) = (ctx.core.store.clone(), ctx.core.paths.intel_notes_file());
    if action != "add" {
        let mut data = store.load_file(&path, json!([]))?;
        let notes = data.arr();
        if notes.is_empty() {
            return Ok("There are no notes.".into());
        }
        if action == "clear" {
            let detail = format!("{} saved notes will be removed.", notes.len());
            return Ok(ctx.confirm("clear_notes", "Clear all notes", &detail, move || {
                store.change_file(&path, json!([]), 2, "clear all notes", |d| d.arr().clear())?;
                Ok("All notes cleared.".into())
            }));
        }
        let last = &notes[notes.len().saturating_sub(10)..];
        let lines = |f: fn(&Value) -> String, sep: &str| last.iter().map(f).collect::<Vec<_>>().join(sep);
        ctx.show("Notes", &lines(|n| format!("{}\n{}", n.s("title"), n.s("content")), "\n\n"));
        let names = lines(|n| format!("{} ({}, {})", n.s("title"), n.s("type"), n.s("date")), "\n");
        return Ok(format!("{} notes, newest last:\n{names}", notes.len()));
    }
    let (content, mut title) = (args.str("content"), args.str("title"));
    if title.is_empty() {
        let first = content.lines().next().unwrap_or("");
        title = head(first, 40).to_owned();
        if title.len() < first.len() {
            title += "...";
        }
    }
    let (kind, now) = (note_type(&content, &args.str("note_type")), ctx.core.clock.now());
    let entry = json!({"title": title, "content": content, "type": kind,
                       "time": now.format("%H:%M:%S").to_string(), "date": now.format("%Y-%m-%d").to_string()});
    store.change_file(&path, json!([]), 2, &format!("note '{title}'"), |d| {
        let notes = d.arr();
        notes.push(entry);
        let extra = notes.len().saturating_sub(MAX_NOTES);
        notes.drain(..extra);
    })?;
    ctx.show(&title, &content);
    Ok(format!("{} saved: '{title}'.", title_case(kind)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::EventKind;
    use alfred_core::testkit::{TestBed, assert_matches_legacy};

    #[test]
    fn schema() {
        assert_matches_legacy(&TestBed::with(register).registry, &["intel_notes"]);
    }

    #[test]
    fn adds_lists_and_undoes() {
        let bed = TestBed::with(register);
        assert_eq!(
            bed.call("intel_notes", json!({"content": "https://example.org"})),
            "Link saved: 'https://example.org'."
        );
        assert_eq!(
            bed.call("intel_notes", json!({"action": "list", "content": "all"})),
            "1 notes, newest last:\nhttps://example.org (link, 2026-03-10)"
        );
        assert_eq!(bed.seen(EventKind::ShowContent).len(), 2);
        assert_eq!(bed.core.store.undo(), "Undone: note 'https://example.org'");
        assert_eq!(
            bed.call("intel_notes", json!({"action": "list", "content": "all"})),
            "There are no notes."
        );
    }

    #[test]
    fn clearing_waits_for_yes() {
        let bed = TestBed::with(register);
        bed.call("intel_notes", json!({"content": "buy milk"}));
        let path = bed.core.paths.intel_notes_file();
        assert!(
            bed.call("intel_notes", json!({"action": "clear", "content": "all"}))
                .starts_with("[CONFIRMATION_PENDING]")
        );
        assert_eq!(bed.answer(false), "Cancelled: Clear all notes.");
        assert_eq!(bed.core.store.load_file(&path, json!([])).unwrap().arr().len(), 1);
        bed.call("intel_notes", json!({"action": "clear", "content": "all"}));
        assert_eq!(bed.answer(true), "All notes cleared.");
        assert_eq!(bed.core.store.load_file(&path, json!([])).unwrap(), json!([]));
    }
}
```

## 8. Tests

- Each crate: unit tests beside the code, one schema test
  (`assert_matches_legacy(&reg, &[..all its tools..])`), and one test per rule of its brief.
- `cargo test -p <crate>` runs without a display, microphone, speaker, network or permission prompt.
- No test sleeps longer than 50 ms. Time is `bed.time.advance(secs)`.
- Async tests use `#[tokio::test(start_paused = true)]` for tokio's own timers (the testkit turns on
  tokio's `test-util`, for tests only). Prefer pure logic plus channels.
- FFI code: test the pure part (building requests, parsing answers, key-code tables). Calls that
  need a device, a permission or a window are kept thin and listed in your report as untested.

## 9. Done means

1. `cargo check -p <crate>` has no errors and no warnings of yours; `cargo test -p <crate>` passes.
2. `cargo fmt -p <crate>` was run.
3. No `todo!`, `unimplemented!`, `dbg!`, `println!` (the bin crate's `--check` excepted).
4. The report says what works, the test result line, what was skipped or not tested, and contract
   problems.

## 10. Verified facts for builders

Everything here was tried on this machine on 2026-12-26.

### 10.1 Commands

```sh
cd /Users/aditya/Desktop/Projects/Alfred-Rust
/opt/homebrew/bin/cargo check -p alfred-music 2>&1 | grep -E '^(error|warning: unused v)' -A6
/opt/homebrew/bin/cargo test  -p alfred-music                 # the finish line
/opt/homebrew/bin/cargo test  -p alfred-music spotify::       # one module
/opt/homebrew/bin/cargo fmt   -p alfred-music
/opt/homebrew/bin/cargo clippy -p alfred-music                # optional
```

- "Blocking waiting for file lock on build directory" is normal: another agent is compiling.
- The first `check` and `test` of each crate were already run, so a change should rebuild only your
  crate and not its dependencies. If it rebuilds dozens of crates, you changed a manifest.
- Adding a feature or a crate to a manifest recompiles for everybody. Do it once, early.
- Use `check` while writing and `test` when it compiles. Do not run both in a loop.
- cargo 1.100 warns `unused dependency` for a crate you list and never use. In a skeleton that is
  expected. When you are done, use it or delete the line from your own `Cargo.toml`.
- A sentence said by a tool or a test failure is easier to find with
  `cargo test -p <crate> -- --nocapture`.

### 10.2 What a skeleton holds, and how a tool gets registered

Each crate has its module files (one doc line each) and a `lib.rs` with `mod` lines and the entry
points. There is no discovery and no macro. A tool exists when this chain is complete:

1. `src/<module>.rs` has `pub fn register(reg: &mut Registry) { reg.add(Tool::new(..)) }`;
2. `lib.rs` `register` calls `<module>::register(reg);`
3. `install` calls `register(&mut boot.registry)` (already written) and fills your service slots;
4. the bin crate calls `install` (wiring agent).

`Registry::add` panics on a duplicate name, a bad name, and a required name without a parameter.
Finish with one test over the whole crate, as in `alfred-tools-money/src/lib.rs`:

```rust
#[test]
fn install_registers_every_tool_with_its_legacy_schema() {
    let mut bed = TestBed::new();
    bed.install(rt(), super::install).unwrap();                  // testkit::rt(): a runtime handle
    assert_eq!(bed.registry.names(), ["convert_currency"]);      // all tools of the crate, sorted
    assert_matches_legacy(&bed.registry, &bed.registry.names());
}
```

`assert_matches_legacy` compares names, types, required order, `items`, behavior and scheduling, and
wants a description of 1 to 400 characters. 15 legacy descriptions are longer: take the Python
remake's text. `behavior_was` in the spec file is a note, not a rule. Only `flashcards` and
`protocol_engine` have array items that are not plain strings. Descriptions inside `items` are
ignored; an array without `items` in the spec file must be `strings(..)`.

### 10.3 The fakes

`let bed = TestBed::with(register);` gives a temp data root, a temp home and a recorder on the bus.

| Need | Do |
|---|---|
| Call a tool | `bed.call("name", json!({..}))` for the text, `bed.run(..)` for the whole `ToolResult` |
| HTTP | `bed.net.on_json("part/of/url", json!(..))`, `on_text`, `on_bytes(part, status, body)`, `on_moved(part, to)`, `on_error(part, sentence)`; requests are in `bed.net.sent.lock()` |
| A process | `bed.proc.on(&["yt-dlp", "-J"], "stdout")`, `on_result(prefix, code, out, err)`; see `bed.proc.argvs()`, `ran` (with stdin), `spawned`; `missing.lock().push("ffmpeg".into())` |
| Time | `bed.time.advance(secs)` runs due timers in order, on your thread; `set_now(..)`; `armed()` counts timers, which is how a test shows that an idle service has none |
| Settings | `bed.core.config.set("city", "Pune".into())` |
| Gemini | `bed.llm.reply("text")` or `reply(json!(..))`, in order; without one the answer is `None` |
| Speech | `bed.session.texts()`, `said` (whole prompts), `actions` |
| Yes / No | `bed.answer(true)` clicks and returns what was then announced |
| Events | `bed.seen(EventKind::Toast)` |
| The Mac | `bed.platform.called()`, `switch_to(app, title)`, `*bed.platform.fail.lock() = Some(err)` |
| Your own service | `bed.services.search.set(Arc::new(MyFake))`: a slot can be set once per bed |

- An unplanned request or command panics. Inside a tool the registry turns that into "Tool 'x'
  failed: an internal error.", so assert on the text.
- The newest plan that matches wins, so a general plan comes first and the special one after it.
- Workers run inline in tests: a job that waits for something the caller does later hangs the test.
- `code_root()` of a bed is the real repository. Read assets from it, never write there. It can hold
  the user's real `config/api_keys.json`; the bed's `config_file()` is another, temporary file.
- `catch_unwind` over anything with a `parking_lot` lock needs `AssertUnwindSafe`.
- The logger and the panic hook are per process. Only `alfred-core/tests/logging.rs` sets them.
- `#[tokio::test(start_paused = true)]` works. tokio's clock and `bed.time` are two clocks: code that
  uses both needs `bed.time.advance(s)` and `tokio::time::advance(..).await`.

### 10.4 alfred-core behaviour worth knowing

- **`serde_json::Map::remove` reorders the file.** With `preserve_order` it swaps the last key in. Use
  `shift_remove` on anything that is saved.
- `Config::flag` has Python's truth rules: the text `"false"` is true. `Config::get` gives a stored
  `null` as Null, not as the default.
- `Config` and `Store` answer Err when a file exists and cannot be read. Pass the Err on; never go on
  with an empty value.
- `Store::change` with a label pushes undo by itself. Do not also call `push_undo`.
- Timers and `Clock::mono` stand still while the Mac sleeps. A service that waits for a wall-clock time
  arms at most 300 s ahead and compares `clock.now()` again (`RECHECK_S` in the Python scheduler).
  Arm nothing when nothing is planned.
- Timer callbacks share one thread. Hand anything slow to `core.workers`.
- `Proc::run` gives children a PATH with Homebrew and `~/.local/bin`. A signal gives a negative code. A
  timeout kills the child's whole process group and returns no output.
- `Proc::which` returns None for a file that is not executable.
- `Net`: only the host is ever in an error. Header names in `Resp` are lower case. A query value goes
  through `Req::query`, never into the URL by hand; a path segment goes through `net::quote`.
- `Guard` compares without case on macOS and Windows (`~/.SSH` is refused too; the Python remake
  missed that), resolves links, and knows a folder under its other macOS names
  (`/System/Volumes/Data/Users/..`). Use the path it returns, not the one you passed in.
- `text::ratio` and `close_matches` equal Python's difflib, including its rule for long texts.
- The function given to `install_crash_hook` runs on a thread of its own.

### 10.4b The state of the setup (`alfred-core/src/setup.rs`)

`setup::steps(core, grants)` is the only place that decides what is done: the folders, the key and one step for
each permission of `Platform::permissions`, each `Done`, `Skipped`, `ToDo` or `Unknown` (automation of a closed
app). `setup::left` counts `Skipped` and `ToDo`. It looks on the disk, so it runs on a worker.

- Folders are done when the notes folder is there and no area that was created or chosen is gone, even
  when `Guard::areas` shows the folder with the usual name instead (`setup::area_ready`). An area that nobody
  chose may be missing.
- `setup::skip` keeps the names of skipped steps in the setting `setup_skipped`; a step that is done later
  counts as done.
- Every test of the permissions by a panel publishes `PermissionsTested`; the window counts again then, and
  when the key or a folder setting changes. It shows "Setup: 2 things left" in the footer.
- The guide never saves a key that Google refused over the saved one, and saves nothing while a check runs.
- While the guide is under way or about to start, `NeedsSetup{missing_key}` does not open the key panel.

### 10.5 Third-party crates

- **rustls**: `ClientConfig::builder()` is deprecated. Use
  `builder_with_provider(Arc::new(rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions()?`
  and still call `init_tls()` first, because other crates look for the process default.
  `ring::default_provider` itself is marked deprecated: put `#[allow(deprecated)]` on that function.
- **tokio-tungstenite 0.30**: `"wss://..".into_client_request()?`, then
  `headers_mut().insert("x-goog-api-key", key.parse()?)`, then `connect_async(request)`. A header value
  that does not parse is an Err, not a panic. `Message::into_text()` reads binary frames too.
  `accept_async` on 127.0.0.1 is available for tests (`alfred-gemini/tests/spike.rs`).
- **ort**: `ort::inputs![tensor]` binds by position, so the odd input names do not matter;
  `out[0].try_extract_tensor::<f32>()` gives `(shape, &[f32])`; `Session::run` needs `&mut`. All four
  models load and equal Python's onnxruntime to 1e-3 (`alfred-wake/tests/spike.rs`). For 1,760 samples
  the mel output is [1,1,8,32]. `models/alfred.onnx` on all zeros scores 0.24, above the 0.038
  threshold: that is why the first scores after a reset must count as 0.
- **cpal 0.18**: a device's name is `device.description()?.name()`. Listing devices opens no stream and
  asks for no permission.
- **axum-server 0.8**: `from_tcp_rustls(listener, config)` needs `listener.set_nonblocking(true)` first
  and returns a Result. `RustlsConfig::from_der(vec![cert], key).await`, with rcgen's
  `cert.der()` and `signing_key.serialize_der()` (`alfred-phone/tests/spike.rs`).
- **egui 0.38**: `eframe::App` has `logic(&mut self, ctx, frame)` and `ui(&mut self, ui, frame)`. Styles
  are changed with `ctx.all_styles_mut`. The window handle comes from `Frame` or `CreationContext`
  (`HasWindowHandle`).
- **UI tests without a window**: `let ctx = Context::default(); theme::install(&ctx, &bed.core.paths);
  ctx.run_ui(Default::default(), |ui| ..)`. Install the theme first: `FontFamily::Name("bold")` panics
  when it is unknown, and alfred-ui-panels has no built-in egui fonts.
- **Blur**: `CGSDefaultConnectionForThread` and `CGSSetWindowBackgroundBlurRadius` link from the
  CoreGraphics framework (`alfred-ui/tests/spike.rs`). Python passes the connection as a pointer, the
  window number as a C int, and 30 or 0 as the radius.
- **tray-icon, global-hotkey**: creating the tray or the hotkey manager needs the main thread and a
  running event loop. Icons and `"alt+Space".parse::<HotKey>()` do not, so test those.
- **Keys and mouse** are `objc2_core_graphics::CGEvent`, not enigo. Building an event needs no
  permission; posting does (`alfred-platform-mac/tests/spike.rs`).

`tests/spike.rs` belongs to the owner of the crate: keep it, or replace it with better tests.

### 10.6 Not verified

- Nothing was compiled for Windows or Linux.
- No window, tray, hotkey, microphone, speaker, camera or live Gemini session was opened.
- imap, lettre, the Vision and AVFoundation bindings, calamine, pdf-extract and scraper compile; no
  code here has used them yet.

### 10.7 Voice behaviour (differs from the sections above)

- `gate.rs` learns the noise floor of the room; `speech_level` is only its lowest value. A mic opened
  by noise alone closes again after `no_words_s`.
- Stop, Esc, an orb click while he speaks or thinks, and a spoken "stop" cancel running tools. The talk
  key and typed text only cut his speech: the tools work on in the background. So does manual sleep.
- A tool that may take longer than `tool_timeout_s` is acknowledged after `long_ack_s`, the mic opens,
  and its whole `ToolResult` (picture included) comes later as a prompt of its own. Its text is fenced
  as data, and until the user speaks the model may only call the tools in `READS` (`turn.rs`).
- A stopped tool that still runs after 2 s is told as a toast, and the same call is refused until it
  has ended. Long tools look at `ctx.cancel`; long children run through `Proc::run_until`.
- `ToolCtx::private` and `Prompt::private`: the job belongs to a question about the screen, so the turn
  that tells its result stays out of the memory too.
- A reply that would start over the user's voice is held for `reply_held_s`. It is dropped only when
  words came; sound alone makes it wait for quiet or for the end of the reply.
- A user turn ends `utterance_cap_s` after its last words while sound goes on, or after four times that.
- New settings: `text_only`, `voice_interrupt`, `duck_while_listening` (all off), `language`, and
  `model_live`, `model_fast`, `model_smart`, `model_steps`, `model_search` (empty: automatic).
- `VoiceSampleRequested` plays a sample of a voice, kept in `data/voice_samples`.
- `LinkSetup.language` is a hint for the transcription. A live model that is refused is
  tried once more with fewer features, then the default one is used until the choice changes.
- A used-up live quota is a toast and the status text: without the link he cannot speak.
