# Alfred in Rust: Architecture

Alfred is a macOS-first voice assistant: wake word "Alfred", a live Gemini voice session, 87 tools
and one minimal grey frosted window. This is the design of the Rust version. The exact APIs,
file formats and rules are in `docs/RUST_CONTRACTS.md`. The behaviour is that of the Python remake
(`spec/python-docs/`, source in the sibling checkout `Alfred-Mark-XI`).

## 1. Shape

One Cargo workspace, one binary. A small frozen core crate holds every contract; each feature is its
own crate that depends on the core and on nothing else of ours, so 25 packages can be written at the
same time and each compiles and tests alone.

```
                 alfred (bin): boot, wiring, shutdown, --check, --camera-grab
        ┌───────────────┬───────────────┬──────────────────┬────────────────┐
   UI crates        session        feature crates      platform crates
   alfred-ui        alfred-session  audio, wake,        platform-mac
   alfred-ui-panels                 gemini, vision,     mac-drivers
   (ui-kit)                         media, music,       platform-other
        │               │           schedule, watch,         │
        │               │           phone, 9 tool crates     │
        └───────────────┴───────────────┴──────────────────┴┘
                              alfred-core
```

## 2. Workspace

```
Cargo.toml  Cargo.lock  rustfmt.toml  .cargo/config.toml
crates/                 one directory per crate, section 3
models/                 alfred.onnx, speaker_verifier.onnx, melspectrogram.onnx*, embedding_model.onnx*
assets/  Icons/  config/ (shipped images and protocols.yaml)
spec/                   legacy_tools.json, prompt.txt, python-docs/
scripts/                make_macos_app.sh, package_release.sh, install.sh, install.ps1
docs/                   this file, RUST_CONTRACTS.md, INSTALL.md
.github/workflows/      ci.yml, release.yml (version tags only)
```

`*` Copied from the `openwakeword` Python package, where the Python app gets them.

### The foundation (done)

Root manifest, lock file, `.cargo/config.toml`, `rustfmt.toml`, `target/` in `.gitignore`, the two
models, all of `alfred-core` and `alfred-ui-kit`, and for every other crate a manifest with the
dependencies of section 3, its module files and a `lib.rs` that compiles (the entry points of contract
section 5, without a body). The risky choices are proven by `tests/spike.rs` in alfred-wake, -gemini,
-audio, -ui, -phone and -platform-mac. The shared target directory is warm.

### The bin crate `alfred` (built last, by one agent)

| File | Purpose |
|---|---|
| `src/main.rs` | Argument handling: none = the app, `--check`, `--tools` = print the tool names, `--overlay-demo` = every on-screen mark and card once, with a PASS line for each, `--notch-demo` = the same for the capsule at the notch, `--browser-task` = one job from the shell, `--delegate` = one divided task from the shell, `--point` = one ring from the shell, `--drill` = test sentences for the voice model, `--screen-mode` = screen mode from a drawn line to the question, `--shortcut` = how a shortcut is read and what clashes, `--import-memory` = facts of an older Alfred, `--camera-grab <n>` = camera child. |
| `src/check.rs` | `--check`: build everything, start nothing, run the models, print a pass/fail table; the comparison with spec/legacy_tools.json. |
| `src/task_cli.rs` | `--browser-task`, `--delegate` and `--point`: their arguments, the run, and the proxy that keeps a test run inside one browser window. |
| `src/drill_cli.rs` | `--drill`: puts the cases of `spec/drill/` to the real voice model as text, for a made-up user, with canned tool results; `spec/drill/judge.py` scores the results. |
| `src/wiring.rs` | Builds `Core`, picks the platform, runs every `install` inside `catch_unwind`. |
| `src/lifecycle.rs` | Builds the session; start and stop order, SIGINT/SIGTERM, the second-quit rule. |
| `tests/app.rs` | The whole backend against fakes: all 87 tools equal to the legacy schema, a conversation, setup, quitting, and ten simulated idle minutes without a process, a request or a new thread. |
| `tests/guards.rs` | Source checks: single seams, no file over 800 lines, no `todo!`, no persona words or loop phrases in tool sources. |

## 3. Crates

Every crate also depends on alfred-core, serde_json, chrono, log and parking_lot. "mac:" marks
dependencies only for macOS.

| Crate | Modules (all under `src/`) | Extra dependencies |
|---|---|---|
| **alfred-core** | `error` one error type; `paths` every path; `config` settings; `keys` the global shortcuts, their names and what clashes; `store` atomic JSON and undo; `bus` events, meter; `marks` what is pointed at on the screen (`Event::Marks`), and `Pointing`, the marks of one job; `job` what the screen is told of a tool at work (`Event::Job`) and the way back for Stop; `tunables` timing constants; `time` clock, timers, workers; `proc` the only process launcher; `net` the only HTTP client; `cache` TTL cache; `guard` path policy, with the four areas of the notes; `claude` the claude command and its connections; `text` formatting and matching; `logging` file log, redaction, crash log; `confirm` on-screen Yes/No; `tool` registry; `services` traits and bag; `setup` what is set up and what is left, from the config, the folders and the permissions; `platform` OS traits; `audio`, `link`, `ui` traits; `boot` Core and Boot; `testkit` fakes | reqwest, rustls, tokio, regex, url, serde, tempfile (testkit), unix: libc |
| **alfred-ui-kit** | `lib` palette, fonts, frame, `Overlay`, `UiDeps` | egui |
| alfred-platform-mac | `lib` the Platform impl; `apps` open, quit, front app and its notifications; `sound` volume, mute, mic mute (CoreAudio), player volumes; `input` keys, mouse, paste, clipboard; `system` power, toggles, brightness, wallpaper, notify, trash, login item, dock icon; `permissions` tests, asks for and repairs what macOS allows | url, mac: objc2, block2, objc2-foundation, -app-kit, -core-foundation, -core-graphics, -application-services, -core-audio, libc, trash |
| alfred-mac-drivers | `lib`; `osa` AppleScript runner and its error sentences; `page` browser tabs; `page_js` page scripts; `ax` Accessibility snapshot, press, type, menus, windows; `ax_ffi` the C calls | regex, url, mac: objc2, objc2-foundation, -app-kit, -application-services, -core-foundation, -core-graphics |
| alfred-platform-other | `lib`; `windows` PowerShell and argv; `linux` argv | regex, url |
| alfred-audio | `lib`; `devices` names and matching; `engine` the thread that owns the streams; `mic`; `speaker` ring, prebuffer, drain; `resample`; `sounds` quiet generated effects; `duck` | cpal, rubato |
| alfred-wake | `lib`; `onnx` environment and sessions; `features` mel and embeddings; `detector` the wake thread; `head` the personal scoring layer; `fbank`; `voiceprint` profiles and scoring; `enrol` | ort, ndarray, rustfft, rand |
| alfred-session | `lib`; `state` turn and presence; `reconnect` failure classes and policy; `outbox` app prompts; `dispatch` loop guard; `context` ToolCtx factory; `gate` mic gate, learned noise floor and preroll; `barge` hears the user over his voice (off by default); `stop` stops speech and tools; `session` the select loop; `out` the one send function; `tests/fake_link.rs` | tokio, regex |
| alfred-gemini | `lib`; `wire` setup and message JSON, both directions; `link` the socket; `llm` one-shot calls; `prompt`; `memory` long-term memory; `learn` what a finished conversation teaches it; `tools` its 8 tools | tokio, tokio-tungstenite, futures-util, rustls, base64, regex |
| alfred-schedule | `lib`; `scheduler`; `proactive`; `when` spoken dates and times; `tools` | sysinfo, rand, regex |
| alfred-watch | `lib`; `watcher`; `focus`; `tools_watch`; `tools_focus` | md-5, regex, rand |
| alfred-vision | `lib`; `screen`; `ocr`; `camera` child and parent; `images` show_image; `tools` | image, base64, regex, url, mac: objc2, block2, dispatch2, objc2-foundation, -vision, -av-foundation, -core-media, -core-video, -core-foundation, -core-graphics |
| alfred-media | `lib`; `video` service and yt-dlp; `transcript`; `player` AVPlayer; `surface` native view; `playlist` local music; `tools` | regex, url, mac: objc2, block2, objc2-foundation, -app-kit, -av-foundation, -av-kit, -core-media, -core-foundation |
| alfred-music | `lib`; `spotify` Web API client; `oauth` PKCE and the loopback listener; `secrets` env file; `bridge` Music service; `tools` | sha2, base64, rand, url |
| alfred-phone | `lib`; `server` routes; `pairing` code, tokens, QR; `cert`; `upload`; `phone.html` | tokio, axum, axum-server, rcgen, rustls, futures-util, qrcode, image, rand, sha2, base64, url |
| alfred-tools-money | `lib`; `money` expenses, budgets, subscriptions, loans; `currency`; `market` service and tool | rand |
| alfred-tools-notes | `lib`; `lists`; `journal`; `snippets`; `intel`; `dates`; `trackers` habits, goals, health_log; `flashcards` | regex, rand |
| alfred-tools-everyday | `lib`; `calc` parser and units; `random`; `clock`; `qr`; `weather` with air quality; `travel`; `network`; `translate` | chrono-tz, rand, qrcode, image, url |
| alfred-tools-web | `lib`; `search` service; `news`; `web`; `flights`; `brief` daily_brief, day_review; `calendar` | scraper, quick-xml, regex, url |
| alfred-tools-comms | `lib`; `imap`; `smtp`; `gmail`; `message`; `meeting` | imap, lettre, mailparse, rustls, regex, scraper |
| alfred-tools-files | `lib`; `control`; `search`; `storage`; `desktop`; `process` file_processor; `office` docx, pptx, xlsx, pdf text | image, calamine, zip, quick-xml, pdf-extract, sysinfo, regex |
| alfred-tools-computer | `lib`; `settings`; `actions` the action table and aliases; `control`; `windows`; `open_app` | regex |
| alfred-tools-agents | `lib`; `browser`; `browser_task`; `app_task`; `given` what these two are given and trace; `claude` the CLI runner; `code`; `show` pointing at things on the screen; `cards` diagrams, charts and lists for it; `models` its molecules and 3D shapes; `meaning` which of the places that carry the words is meant; `skills` how-to notes; `delegate` a task divided into parents and children, with `plan` what is asked for and taken and `worker` one sub-agent | regex, url |
| alfred-tools-system | `lib`; `status`; `processes`; `icon`; `games`; `clipboard`; `routines` | sysinfo, serde_norway, regex |
| alfred-ui | `lib` run; `app` eframe app; `window` header, caption, input bar, footer; `orb`; `frost`; `video` picture area and transport bar; `tray`; `hotkey` the global shortcuts; `tap` those with the right Command key (event tap, needs Accessibility); `marks` drawings over all apps: `scene` what is up, `draw` pixel cells and places, `mac` click-through panels that exist only while a mark is up, `cards` the cards and what the mouse does to them, `sheets` what is on a card, `flow` the layout of a diagram, `mac_cards` one panel for each card, `mac_demo` the cards of the demo, `orb` the orb beside the pointer with its bubble and the pills, `jobs` the panel of running jobs, `mac_orb` the small panels of both, `mac_orb_demo` their demo, `notch` the capsule at the notch, `mac_notch` its two panels, `mac_notch_demo` its demo, `ask` screen mode and the box to type in, `game` where everything goes while a game fills the display, `mac_game` finds that out, `mac_motion_demo` the demo of game mode and of what moves on and around the cards, `model` molecules and wire models that turn, `mac_model_demo` their demo, `helper` the card beside System Settings, `mac_helper` its panel, the drag of the icon and its demo | alfred-ui-kit, eframe, egui, raw-window-handle, image, rfd, tray-icon, global-hotkey, Windows: window-vibrancy, mac: objc2, block2, dispatch2, objc2-app-kit, -core-graphics, -foundation, -core-foundation, -application-services, libc |
| alfred-ui-panels | `lib` overlays(); `toasts`; `pills`; `content`; `image_view`; `confirm`; `settings`; `shortcuts` the recorder rows; `setup` the key panel, and the key rows it shares; `folders` the list of folders; `permissions` the rows, the panel and the notice at the start; `memory` what Alfred remembers; `guide` the first start, which shows the rows of these three (Settings shows them too: pages Data, Gemini key and Setup); `guide_art` its small drawings | alfred-ui-kit, egui, image, rfd |
| alfred (bin) | section 2 | everything of ours, tokio |

### Where each tool lives

| Crate | Tools |
|---|---|
| alfred-gemini (8) | save_memory, recall_memory, update_daily_briefing, go_to_sleep, shutdown_alfred, clear_chat, undo, queue_background_task |
| alfred-schedule (3) | schedule_task, reminder, timer |
| alfred-watch (5) | manage_monitor, sentry_monitor, screen_monitor, sentry_focus, focus_protocol |
| alfred-vision (5) | screen_process, close_camera, screen_find, show_image, show_image_popup |
| alfred-media (4) | hud_video, youtube_video, netflix_pilot, streaming_pilot |
| alfred-music (2) | spotify_control, audio_core |
| alfred-tools-money (6) | expenses, budgets, subscriptions, loans, convert_currency, market_sentry |
| alfred-tools-notes (9) | habits, goals, health_log, flashcards, lists, journal, snippets, intel_notes, important_dates |
| alfred-tools-everyday (10) | calculate, random_pick, make_password, world_clock, qr_code, weather_report, air_quality, travel_time, network_tools, quick_translate |
| alfred-tools-web (6) | web_search, news_brief, flight_finder, daily_brief, day_review, calendar_sync |
| alfred-tools-comms (3) | gmail_manager, send_message, meeting_notes |
| alfred-tools-files (5) | file_controller, search_documents, storage_report, desktop_control, file_processor |
| alfred-tools-computer (4) | computer_settings, computer_control, window_manager, open_app |
| alfred-tools-agents (9) | browser_control, browser_task, app_task, ask_claude, code_helper, dev_agent, show_on_screen, skills, delegate_task |
| alfred-tools-system (8) | system_status, system_monitor, process_manager, update_app_icon, game_updater, clipboard_manager, clipboard_history, protocol_engine |

## 4. Threads

One process, plus a child of the same binary for one camera picture at a time.

| Thread | Owner | Runs | Rule |
|---|---|---|---|
| main | alfred-ui (eframe/winit) | window, tray, global hotkey, AVPlayer, NSWorkspace notifications | Nothing over 10 ms. |
| tokio, 2 workers | bin crate | session loop, live socket, phone server | Never blocks. Files, HTTP and processes go to a worker. |
| `timers` | alfred-core | one heap of one-shot timers for scheduler, market, watch, focus, proactive, confirm | Callbacks under 10 ms; the rest goes to a worker. |
| `tool-<name>` | alfred-session dispatcher | one tool call each, at most 12 | May block. Late results come back as a prompt. |
| workers | `core.workers` | duck, notify, topic checks, image decoding | May block. |
| `audio` | alfred-audio | owns the cpal streams: open, close, reopen | Exists while a stream is open. |
| audio callbacks | CoreAudio | level, gate, hand-off; ring to device | No logging, no waiting on a lock another thread holds long. |
| `wake` | alfred-wake | onnx inference on a queue | Exists only while asleep with the wake word on. |

Crossing threads: everything goes over `Bus` (handlers run inline and hand off) or a channel. The UI
drains `Bus::channel` receivers in `logic()`; alfred-ui wakes egui with `request_repaint`. Audio
levels go through two atomics in `Meter`.

Memory: the runtime has 2 worker threads with 1 MB stacks, the wake models load on first sleep and
are dropped with the thread, the player is created on first use, images are scaled before upload.

## 5. Boot, data and shutdown

**Code root** (assets, models, prompt), first match: `$ALFRED_CODE`; `Contents/Resources` beside the
executable when it holds `models/`; the nearest parent of the executable that holds `models/` and
`spec/prompt.txt`.

**Data root** (the user's config/, memory/, data/), first match: `$ALFRED_ROOT`;
`~/.alfred/root.json` `{"root"}` if that directory exists; the path in `<code root>/data_root.txt`
(written by the app packager) if it exists; the code root if it holds config/api_keys.json; a sibling
`Alfred-Mark-*` directory with config/api_keys.json, preferring one with memory/long_term.json, then
the newest key file; else the code root, or `~/.alfred/data` when the code root is inside an app
bundle. Never the working directory.

Boot on the main thread:
1. logging, crash hook, `init_tls`, paths, `Config`, `Bus`, timers: `Core`;
2. platform; `Services`; `Confirm` (it announces through `services.session`);
3. the `install` functions, in this order: gemini, audio, wake, vision, media, music, the tool
   crates, web, comms, money, schedule, watch, phone;
4. registry frozen, `alfred_session::build`;
5. `alfred_ui::run` opens the window and blocks until `ShuttingDown`;
6. on the window's first pass, so that it misses no event: lifecycles start on a worker and
   `session.run()` is spawned on the runtime.

Nothing before step 6 loads a model, opens a device or uses the network. Without an API key the session publishes `NeedsSetup` and waits for `ApiKeySaved`.
`start_at_login` changes are applied on a worker through `platform.set_autostart`.

Shutdown (window without tray, tray Quit, `shutdown_alfred`, SIGINT, SIGTERM): `ShuttingDown`, goodbye
(3 s to start, 8 s to finish), lifecycles stopped in reverse, ducking restored, audio closed. A second
request forces the exit after 2 s. Closing the window hides it where a tray exists.

## 6. State machines

The transition tables, delays and rules are `spec/python-docs/ARCHITECTURE.md` section 7; every
number is in `Tunables`.

```
Connection   OFFLINE -key-> CONNECTING -setupComplete-> ONLINE
             ONLINE -closed(kind)-> WAITING(delay) -> CONNECTING
             any -AUTH-> NEEDS_SETUP -ApiKeySaved-> CONNECTING
             6 connects in 60 s -> HOLD 60 s, doubling to 300 s; RetryRequested ends it

Turn         QUIET -speech or text-> USER -audio or tool call-> MODEL / TOOL
             TOOL -all answered-> MODEL -turn done and speaker dry-> QUIET (echo tail)
             MODEL -Stop, Esc-> QUIET (speaker flushed); 20 s without an event -> QUIET

Presence     AWAKE -15 s quiet with wake word on, go_to_sleep-> ASLEEP
             ASLEEP -wake word, hotkey, typed text-> AWAKE
```

The session is one tokio task with one `select!` over: link events, mic blocks (`Notify`), tool
results, commands (`SessionApi` calls and bus events in one mpsc), the outbox, and one
`sleep_until(next_deadline)`. All state is owned by that task; `SessionApi` getters read a small
snapshot behind a mutex.

## 7. The bugs the design keeps out

| Bug in the legacy app | What prevents it here |
|---|---|
| Tool-call loops | The dispatcher runs an identical call once per user request, at most 12 calls per request, and refuses tools during app prompts. Three refusals in a row start a fresh session. |
| Alfred interrupting himself | One function (`out.rs`) sends to the link and asks `TurnState::may_send`. Mic audio is dropped while the model speaks and during the echo tail; with `voice_interrupt` on, his speech is stopped first and only then the mic goes out. The fake link fails any test that sends during generation. |
| Long thinking | Thinking level MINIMAL, short prompt, tool rules only in tool descriptions, slow tools non-blocking or turned into late results. |
| Camera crash | Capture happens in a child process with a 6 s limit; the parent has no capture code path. |
| Process polling | `proc.rs` is the only launcher and counts; front-app changes come from NSWorkspace; the idle test expects zero. |
| Reconnect storms | Jittered backoff reset only after 30 s alive, a storm hold, AUTH stops instead of retrying. |
| Lost user files | One atomic writer, damaged files set aside, unreadable files never treated as empty. |
| Command injection | argv only, AppleScript values as argv, page values JSON-encoded. |

## 8. Python to Rust

| Python remake | Rust |
|---|---|
| `alfred/{paths,config,store,bus,log,tunables,proc,net,cache,guard,confirm,api}.py`, `tools/__init__.py`, `tests/conftest.py` | alfred-core |
| `platform/base.py` | trait defaults in `alfred-core/platform.rs` |
| `platform/mac.py`; `mac_page.py`, `mac_ax.py`; `windows.py`, `linux.py` | alfred-platform-mac; alfred-mac-drivers; alfred-platform-other |
| `platform.frost`, `platform.register_hotkey` | alfred-ui `frost`, `hotkey` |
| `audio/{mic,speaker,devices,duck}.py` | alfred-audio |
| `audio/{wake,voiceprint}.py` | alfred-wake |
| `session/{state,reconnect,outbox,dispatch,session}.py`, `app.make_ctx` | alfred-session |
| `session/link.py`, `llm.py`, `prompt.py`, `memory.py`, `tools/{memory,session}.py` | alfred-gemini |
| `services/{scheduler,proactive}.py`, `tools/schedule.py` | alfred-schedule |
| `services/{watch,focus}.py`, `tools/watch.py` | alfred-watch |
| `services/{vision,camera_grab}.py`, `tools/{vision,images}.py` | alfred-vision |
| `services/video.py`, `ui/media.py`, `tools/video.py` | alfred-media (transport bar: alfred-ui) |
| `services/{spotify,music}.py`, `tools/music.py` | alfred-music |
| `services/phone.py`, `phone.html` | alfred-phone |
| `services/market.py`, `tools/money.py` | alfred-tools-money |
| `tools/{notes,trackers}.py` | alfred-tools-notes |
| `tools/{calc,outdoors}.py` | alfred-tools-everyday |
| `services/search.py`, `tools/{web,brief}.py` | alfred-tools-web |
| `services/mail.py`, `tools/comms.py` | alfred-tools-comms |
| `tools/{files,file_processor}.py` | alfred-tools-files |
| `tools/computer.py` | alfred-tools-computer |
| `tools/{browser,dev}.py` | alfred-tools-agents |
| `tools/{system,clipboard,routines}.py` | alfred-tools-system |
| `ui/{app,window,orb,theme,frost,tray,hotkey}.py`; `ui/{panels,settings}.py` | alfred-ui, alfred-ui-kit; alfred-ui-panels |
| `app.py`, `__main__.py`, `tests/test_repo_guards.py` | alfred (bin) |
| `scripts/`, `.github/` | scripts/, .github/ |

What changes on the way, with the same result for the user:

| Python | Rust |
|---|---|
| google-genai SDK | raw WebSocket and REST with pinned JSON (contract 6.2, 6.3) |
| openwakeword and numpy | the same ONNX models through `ort`, feature code in Rust |
| rapidocr | Apple Vision text recognition |
| OpenCV camera child | AVFoundation in a child of the same binary |
| mss | `screencapture` to a temp file |
| Qt Multimedia | AVPlayer in a native view over the egui window |
| yt_dlp module, youtube_transcript_api | the `yt-dlp` program (`-J`, subtitles as json3); a plain sentence when it is not installed |
| ddgs | grounded Gemini search first, then Wikipedia with Google News RSS, then DuckDuckGo's HTML page; news from Google News RSS |
| pdfplumber, python-docx, python-pptx, openpyxl | pdf-extract (then Gemini for scans), zip and quick-xml, calamine |
| pyautogui | CGEvent on macOS; PowerShell or xdotool elsewhere |

## 9. Dropped

Everything the Python remake dropped stays dropped (`spec/python-docs/ARCHITECTURE.md` section 12).
New here:

| Dropped | Reason |
|---|---|
| In-app video and local music playback on Windows and Linux | AVPlayer is macOS only. The address opens in the browser; music says it is not available on this system. |
| OCR and camera pictures on Windows and Linux | They would need heavy extra libraries. The answer is "That is not supported on this system." |
| WebP quality setting in file_processor | The Rust encoder is lossless only. |
| `models/1.onnx` to `3.onnx`, `omniparser_v2_quant.onnx`, the root `alfred.onnx` copy | Nothing loads them. The files stay; the app bundle leaves them out. |
| pip install, virtual environment and the Python installer scripts | One binary replaces them. |

## 10. Third-party crates

Versions and features are in contract section 2. All of them compile together on macOS arm64. There
is no `enigo`: keys and mouse are CGEvent through objc2-core-graphics.

| Need | Crate | Why this one |
|---|---|---|
| Async | tokio 1.55 | socket, timers and server in three crates |
| Live socket | tokio-tungstenite 0.30, rustls 0.23 (ring) | asked for; no OpenSSL |
| HTTP client | reqwest 0.13, blocking | tools are blocking functions |
| Phone server | axum 0.8, axum-server 0.8, rcgen 0.14, qrcode 0.14 | self-signed HTTPS with WebSockets |
| Window | eframe/egui 0.38 (glow), rfd 0.18 | asked for; native file dialogs |
| Tray, hotkey, blur | tray-icon 0.29, global-hotkey 0.11, window-vibrancy 0.9 (Windows) | macOS blur is the same CGS call the Python app makes |
| Audio | cpal 0.18, rubato 5.1 | capture, playback, resampling |
| Models | ort 2.0.0-rc.15, ndarray 0.17, rustfft 6.4 | the only maintained onnxruntime binding; scores equal Python's |
| macOS | objc2 0.6 and its framework crates 0.3, block2, dispatch2, trash 5.4 | typed bindings, less hand-written unsafe |
| Mail | imap 3.0.0-alpha.15, lettre 0.11, mailparse 0.16 | imap 2 needs native-tls |
| Files | image 0.25, calamine 0.41, zip 9, quick-xml 0.43, pdf-extract 0.12 | pure Rust |
| Web pages | scraper 0.29 | HTML search results, mail bodies |
| YAML | serde_norway 0.9 | serde_yaml is archived |
| Small | serde_json, chrono, chrono-tz, regex, url, base64, rand, sha2, md-5, sysinfo, parking_lot, log, libc, tempfile (tests) | |

## 11. Build, package, ship

- Development: `cargo run -p alfred`. `cargo run -p alfred -- --check` builds everything and exits.
- Release: `scripts/make_macos_app.sh [folder]` runs `cargo build --release -p alfred` and writes
  `Alfred.app` (default `dist/`; `scripts/install.sh` uses `~/Applications`) with the binary, models, assets, Icons, spec/prompt.txt, an
  Info.plist (bundle id `com.alfred.mark-xii`, usage texts for microphone, camera, Apple events,
  screen capture and local network) and `data_root.txt`. It signs with the identity in
  `ALFRED_SIGN_ID`, else with "Alfred Local Signing" from the keychain, else ad hoc with a warning.
  macOS ties permissions to the signature: with ad hoc signing every rebuild loses them, so the script
  stops when the signature of an identity does not name its certificate.
- CI tests on macOS and runs `cargo check` on Windows and Linux; only macOS is run by hand.
- The panic strategy stays `unwind`: the registry, the bus and boot rely on `catch_unwind`.

## 12. Limits known now

- The wire format was taken from the Python SDK's output, not from a live session.
- Windows, Linux and Intel macOS pass `cargo check` on this machine (`-Z build-std`, with a stand-in C compiler
  for Windows and Linux). Intel macOS also links; none of the three was ever run here.
- The openWakeWord project licenses its pre-trained models CC BY-NC-SA 4.0. They are needed at
  runtime, as in the Python app; keep that in mind before selling or relicensing Alfred.
