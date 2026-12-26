# Alfred Mark XI: Architecture

Status: binding for every builder. `docs/CONTRACTS.md` holds the exact code-level
contracts; this file explains the shape and the reasons. Where the two disagree,
CONTRACTS.md wins and this file is the bug.

The legacy app (`Alfred-Mark-IX`, about 113k lines) is read-only reference material.
Never edit it, never run it, never import from it.

## 1. Goals, in order

1. A voice assistant that never talks over itself, never repeats a tool call in a
   loop, and never storms the server with reconnects.
2. Idle cost near zero: no timers ticking, no subprocess launched on a schedule,
   no repaint when nothing changed.
3. Every legacy tool name and parameter schema still works (except Echo/Alexa),
   and every user file is read where it already lives.
4. Small: under 30,000 lines including tests. Budget below adds up to about
   27,500.
5. Every module testable with no mic, speaker, network, display or real home
   directory.

Fixed inputs: Python 3.12, PyQt6, google-genai (Gemini Live), the dependency set
in `requirements.txt` exactly as it is. No new dependencies.

## 2. The backbone and what was grafted onto it

Three proposals were written. The chosen backbone is the parallel-build one:
a small frozen contract layer, one owner per file, tools discovered from one
folder, cross-package calls only through Protocols held in one `Services` bag.
It is the only shape that lets 26 builders work at once without touching the
same file.

Grafted from the reliability proposal:
- data-root discovery (the user's files are in a sibling checkout, not this one);
- one `Tunables` dataclass holding every timing constant, with `fast()` for tests;
- failure classification and a reconnect policy with a storm breaker;
- app-initiated prompts as a queue with priority, expiry, key coalescing and
  `tools_allowed=False`;
- audio devices that outlive Gemini sessions;
- a fake link that checks protocol invariants in every session test.

Grafted from the simplicity proposal:
- flat foundation modules (`alfred/paths.py`, not `alfred/core/paths.py`);
- the request epoch (bumped only by real user input) as the scope of the
  tool-loop guard;
- one adapter file as the only importer of `google.genai` for the live link;
- honest thin tools where the legacy backend was dropped;
- the mic stream fully closed when muted, or asleep with wake word off.

## 3. Processes and threads

One process. A second, short-lived child process exists only while the camera is
in use (section 8.4).

| Thread | Created by | Runs | Rule |
|---|---|---|---|
| main | Python | Qt event loop, all widgets, QMediaPlayer | Nothing blocks longer than 10 ms. No network, no file reads over 1 MB, no subprocess. |
| `alfred-loop` | `alfred.app` | one asyncio loop: session, outbox, scheduler, watch, focus, proactive, phone server | Nothing blocks. Blocking work goes to the tool pool with `run_in_executor`. |
| `tool-N` (4 workers) | `alfred.app` | tool handlers, one-shot LLM calls, HTTP, subprocess | May block. Never touches Qt. Never touches the live link directly. |
| PortAudio input callback | `audio/mic.py` | level, gate verdict, hand-off | No allocation beyond the chunk copy, no locks that the loop holds, no logging. |
| PortAudio output callback | `audio/speaker.py` | pulls from a byte ring | Same rule. |
| `wake` | `audio/wake.py` | openwakeword inference, blocked on a queue | Exists only while wake word is enabled and Alfred is asleep. Imports openwakeword itself (2.4 s) so nobody else pays for it. |

Crossing threads:
- Anything -> UI: `bus.publish(event)`. UI subscribers register with
  `post=qt_post`, which emits one queued Qt signal. No other Qt signal crosses a
  thread boundary anywhere in the code base.
- Anything -> backend: `bus.publish(event)`. Backend subscribers register with
  `post=loop.call_soon_threadsafe`.
- Audio callback -> loop: `loop.call_soon_threadsafe(queue.put_nowait, chunk)`
  with a bounded queue (40 chunks, drop oldest).
- Audio levels -> UI: `bus.Meter`, two plain floats written by the audio threads
  and read by the orb while it is animating. No event per audio block.

No thread is created at import time. `import alfred` creates nothing and reads
nothing.

## 4. Boot sequence (`alfred/app.py`)

1. `log.setup()`, crash handler installed (`sys.excepthook`,
   `threading.excepthook`, loop exception handler), certifi CA env vars and
   `LANG` defaulted.
2. `paths.discover_data_root()`; `Config` loaded; `Bus`, `Meter`, `Tunables`
   created.
3. `QApplication` and the window are created and shown (target: window visible
   under 1 s from process start). State `initialising`.
4. The loop thread starts. On it, in order: platform object, `Services` bag
   filled (memory, llm, scheduler, ...), tools discovered, audio devices opened,
   session task started. Each service constructor is cheap; anything heavy is
   deferred to first use.
5. No API key: `NeedsSetup("missing_key")` is published, the setup panel opens,
   the session task waits on `ApiKeySaved`. No connection attempt is made
   without a key.
6. Shutdown (`QuitRequested`, `shutdown_alfred`, SIGINT, tray Quit):
   `ShuttingDown` is published, the session says goodbye if connected (3 s to
   start, 8 s to finish), media ducking is restored, audio closed, loop stopped,
   Qt quits. A second quit request forces exit after 2 s.

Closing the window hides it to the tray; the assistant keeps listening. Where no
system tray exists, closing the window quits.

## 5. Package layout and line budget

`F` = foundation (built first, frozen afterwards). `Wnn` = parallel package that
owns the file. A file has exactly one owner. Budgets are ceilings; no file may
exceed 800 lines.

### 5.1 Source

| File | Owner | Lines | Purpose |
|---|---|---:|---|
| `main.py` | W25 | 10 | Shim: `from alfred.app import main; main()` |
| `pyproject.toml` | F1 | 40 | Package metadata, pytest config. No new dependencies. |
| `alfred/__init__.py` | F1 | 15 | `__version__`, `AlfredError`. Nothing else. |
| `alfred/__main__.py` | W25 | 5 | `python -m alfred` |
| `alfred/paths.py` | F1 | 150 | Every path as a function; data-root discovery; `set_roots` for tests |
| `alfred/config.py` | F1 | 220 | The single `Config` object over `config/api_keys.json` |
| `alfred/store.py` | F1 | 190 | Atomic JSON I/O, named stores in `~/.alfred`, undo stack |
| `alfred/bus.py` | F1 | 280 | `Bus`, `Meter`, every event dataclass |
| `alfred/log.py` | F1 | 140 | Structured logging, crash handler, secret redaction |
| `alfred/tunables.py` | F1 | 90 | Every timing constant |
| `alfred/proc.py` | F1 | 110 | The only importer of `subprocess`; launch counter |
| `alfred/net.py` | F1 | 110 | The only importer of `requests`; JSON/text/bytes helpers |
| `alfred/cache.py` | F1 | 50 | TTL dict |
| `alfred/guard.py` | F1 | 80 | Path policy for file-writing tools |
| `alfred/api.py` | F2 | 330 | Protocols, `Services` bag, live-link types |
| `alfred/confirm.py` | F2 | 110 | The one confirmation gate |
| `alfred/tools/__init__.py` | F2 | 280 | `@tool`, schema helpers, `Registry`, `ToolContext`, `discover()` |
| `alfred/platform/__init__.py` | F2 | 150 | `Platform` Protocol, `get_platform()` |
| `alfred/platform/base.py` | F2 | 160 | `BasePlatform`: safe defaults for every method |
| `alfred/{session,audio,services,ui}/__init__.py` | F2 | 4 | Empty package markers |
| `alfred/platform/mac.py` | W01 | 620 | macOS: volume, mute, frontmost, open, notify, power, toggles, ducking, autostart, hotkey, icon |
| `alfred/platform/mac_page.py` | W02 | 330 | Browser page driver (JS through Apple Events) |
| `alfred/platform/mac_ax.py` | W02 | 330 | Accessibility driver for native apps and windows |
| `alfred/platform/windows.py` | W03 | 330 | Windows backend |
| `alfred/platform/linux.py` | W03 | 220 | Linux backend |
| `alfred/audio/devices.py` | W04 | 150 | Device listing and picking by saved name |
| `alfred/audio/mic.py` | W04 | 230 | Input stream, level, taps, reopen |
| `alfred/audio/speaker.py` | W04 | 300 | Output ring, prebuffer, drain detection, flush |
| `alfred/audio/duck.py` | W04 | 120 | Media ducking with a saved restore state |
| `alfred/audio/wake.py` | W05 | 280 | Wake word thread |
| `alfred/audio/voiceprint.py` | W05 | 300 | Speaker verification and enrolment |
| `alfred/session/state.py` | W06 | 330 | `TurnState`: the pure turn/presence state machine |
| `alfred/session/reconnect.py` | W06 | 170 | `classify`, `ReconnectPolicy` |
| `alfred/session/outbox.py` | W06 | 120 | App-prompt queue |
| `alfred/session/dispatch.py` | W06 | 280 | `Dispatcher`: tool execution and the loop guard |
| `alfred/session/link.py` | W07 | 330 | The only importer of `google.genai` live API |
| `alfred/session/session.py` | W07 | 620 | The session task: connect, pump, receive, send |
| `alfred/llm.py` | W08 | 260 | One-shot Gemini helper (`LLM` Protocol) |
| `alfred/memory.py` | W08 | 300 | Long-term memory over `memory/long_term.json` |
| `alfred/prompt.py` + `alfred/prompt.txt` | W08 | 150 + 220 | System prompt assembly |
| `alfred/services/scheduler.py` | W09 | 300 | Reminders ledger, one `call_at` |
| `alfred/services/proactive.py` | W09 | 220 | Check-ins, morning brief trigger, system alerts |
| `alfred/services/watch.py` | W10 | 330 | Topic and screen watches |
| `alfred/services/focus.py` | W10 | 280 | Focus sessions |
| `alfred/services/vision.py` | W11 | 260 | Screen capture, camera, OCR |
| `alfred/services/camera_grab.py` | W11 | 60 | Child process: one camera frame to stdout |
| `alfred/services/video.py` | W12 | 250 | Stream resolving, video commands |
| `alfred/ui/media.py` | W12 | 320 | Video view and music player widgets |
| `alfred/services/spotify.py` | W13 | 420 | Spotify Web API client and OAuth |
| `alfred/services/music.py` | W13 | 70 | Bridge between `audio_core` and the UI player |
| `alfred/secrets.py` | W13 | 90 | Read-only reader for `~/.alfred/secrets.env` |
| `alfred/services/market.py` | W14 | 220 | Quotes and the watchlist |
| `alfred/services/search.py` | W17 | 230 | Web search and news (`Search` Protocol) |
| `alfred/services/mail.py` | W18 | 200 | Gmail IMAP/SMTP (`Mail` Protocol) |
| `alfred/services/phone.py` + `phone.html` | W26 | 320 + 380 | Phone link, started only on request |
| `alfred/ui/app.py` | W23 | 140 | `run_ui`, `qt_post`, font and palette load |
| `alfred/ui/theme.py` | W23 | 120 | Palette, fonts, shared stylesheet |
| `alfred/ui/frost.py` | W23 | 110 | Translucency and blur per OS |
| `alfred/ui/window.py` | W23 | 520 | Main window, header, input bar, footer, shortcuts |
| `alfred/ui/orb.py` | W23 | 260 | Emblem, globe, level ring, captions |
| `alfred/ui/panels.py` | W24 | 380 | Content panel, confirm banner, toasts, image view, status pills |
| `alfred/ui/settings.py` | W24 | 420 | Setup (API key) and the single settings sheet |
| `alfred/ui/tray.py` | W25 | 110 | Tray icon and menu |
| `alfred/ui/hotkey.py` | W25 | 100 | Global hotkey and push-to-talk |
| `alfred/app.py` | W25 | 360 | Boot, wiring, shutdown |
| `alfred/tools/*.py` | W02, W08-W22 | 6,900 | Tool groups, table 5.2 |

Source total: about 19,500 lines. UI total (everything under `alfred/ui/`):
2,480 lines.

### 5.2 Tool files

| File | Owner | Lines | Tools |
|---|---|---:|---|
| `tools/browser.py` | W02 | 380 | browser_control, browser_task, app_task |
| `tools/memory.py` | W08 | 130 | save_memory, recall_memory, update_daily_briefing |
| `tools/session.py` | W08 | 150 | go_to_sleep, shutdown_alfred, clear_chat, undo, queue_background_task |
| `tools/schedule.py` | W09 | 330 | schedule_task, reminder, timer |
| `tools/watch.py` | W10 | 300 | manage_monitor, sentry_monitor, screen_monitor, sentry_focus, focus_protocol |
| `tools/vision.py` | W11 | 260 | screen_process, close_camera, screen_find |
| `tools/images.py` | W11 | 200 | show_image, show_image_popup |
| `tools/video.py` | W12 | 380 | hud_video, youtube_video, netflix_pilot, streaming_pilot |
| `tools/music.py` | W13 | 330 | spotify_control, audio_core |
| `tools/money.py` | W14 | 480 | expenses, budgets, subscriptions, loans, convert_currency, market_sentry |
| `tools/trackers.py` | W15 | 330 | habits, goals, health_log, flashcards |
| `tools/notes.py` | W15 | 360 | lists, journal, snippets, intel_notes, important_dates |
| `tools/calc.py` | W16 | 300 | calculate, random_pick, make_password, world_clock, qr_code |
| `tools/outdoors.py` | W16 | 330 | weather_report, air_quality, travel_time, network_tools, quick_translate |
| `tools/web.py` | W17 | 260 | web_search, news_brief, flight_finder |
| `tools/brief.py` | W17 | 300 | daily_brief, day_review, calendar_sync |
| `tools/comms.py` | W18 | 420 | gmail_manager, send_message, meeting_notes |
| `tools/files.py` | W19 | 520 | file_controller, search_documents, storage_report, desktop_control |
| `tools/file_processor.py` | W19 | 330 | file_processor |
| `tools/computer.py` | W20 | 620 | computer_settings, computer_control, window_manager, open_app |
| `tools/system.py` | W21 | 400 | system_status, system_monitor, process_manager, update_app_icon, game_updater |
| `tools/clipboard.py` | W21 | 170 | clipboard_manager, clipboard_history |
| `tools/dev.py` | W22 | 330 | ask_claude, code_helper, dev_agent |
| `tools/routines.py` | W22 | 300 | protocol_engine |

84 tools. Names and parameter schemas match
`tests/golden/legacy_tools.json`, which F2 generates by AST-parsing the legacy
declarations.

### 5.3 Tests

One test file per source file or tool file, owned by the same package, named
`tests/test_<area>.py`. Foundation owns `tests/conftest.py`,
`tests/golden/legacy_tools.json` and its own tests. W25 owns the repo-wide guard
tests. Test budget: about 8,000 lines.

## 6. Data: where the user's files are

The Mark XI checkout has no `config/api_keys.json` and no
`memory/long_term.json`. The populated files are in a sibling checkout. So the
code root and the data root are different things.

`paths.discover_data_root()` picks, first match wins:
1. `$ALFRED_ROOT`;
2. the directory named in `~/.alfred/root.json` (`{"root": "..."}`), if it
   exists;
3. the code root, if it contains `config/api_keys.json`;
4. a sibling directory of the code root named `Alfred-Mark-*` that contains
   `config/api_keys.json`, preferring one that also has
   `memory/long_term.json`, then the newest `api_keys.json`;
5. the code root (fresh install; the setup panel creates the file).

Never the current working directory. The first time step 4 is used, the app
writes `~/.alfred/root.json` so the choice is stable and visible. Settings shows
the data folder and lets the user change it.

Files, all read and written in place, all writes atomic (temp file in the same
directory, `os.replace`, five retries on `PermissionError`):

| File | Root | Format rules |
|---|---|---|
| `config/api_keys.json` | data | indent 4; unknown keys preserved; read-modify-write under a lock |
| `memory/long_term.json` | data | categories of `{key: {value, updated}}`, plus `sessions`, `monitors`; bare strings accepted |
| `config/music_playlist.json` | data | read with `utf-8-sig` |
| `config/protocols.yaml`, `config/users/<user>/protocols.yaml` | data, then code | user routines override shipped ones |
| `config/intel_notes.json`, `memory/clipboard_history.json` | data | legacy shapes |
| `data/schedule.json`, `data/watchlist.json`, `data/ui_state.json`, `data/duck_state.json`, `data/claude_session.json`, `data/claude_tools.json` | data | resolved against the data root, never cwd (legacy bug) |
| `~/.alfred/<name>.json` | home | indent 2, `ensure_ascii=False`; damaged file renamed to `<name>.damaged-<ns>.json` |
| `~/.alfred/voice_profiles/*.json` | home | schema 1 |
| `~/.alfred/secrets.env` | home | read only; never rewritten |
| `~/.alfred/logs/alfred.log`, `~/.alfred/crashes.log` | home | rotated at 2 MB, 3 backups |

The Gemini key is read from the file first (`gemini_api_key`, then
`GEMINI_API_KEY`, then `api_key`), then from the `GEMINI_API_KEY` environment
variable. The file wins because that is what the legacy code did and it is the
file the settings panel edits.

Secrets never reach a log line: `log.py` redacts any value stored under a config
key whose name contains `key`, `secret`, `token` or `password`.

## 7. The session: state machines

All timing values live in `Tunables`. All state logic is pure (methods take
`now`), so every transition is testable with a fake clock.

### 7.1 Connection (`session/reconnect.py`)

```
OFFLINE --key present--> CONNECTING --ok--> ONLINE
ONLINE --closed(kind)--> WAITING(delay) --timer--> CONNECTING
CONNECTING --fail(kind)--> WAITING(delay)
any --AUTH--> NEEDS_SETUP --ApiKeySaved--> CONNECTING
any --6 connects in 60 s--> OFFLINE_HOLD(60 s, doubling to 300 s) --timer or RetryRequested--> CONNECTING
```

`classify(exc)` maps a close or an exception to one `FailureKind`:

| Kind | Trigger | Next delay | Other effect |
|---|---|---|---|
| VOLUNTARY | we closed (voice change, clear chat, sleep policy) | 0 | none |
| SERVER_REFRESH | `go_away`, close 1000/1001 | 0 | keep resume handle |
| RESUME_REJECTED | error text mentions the session handle | 0, once | drop the handle |
| CONFIG_REJECTED | 1007/1008 not about the key | 2 s | step down the feature tier |
| POLICY | 1008 policy, 1011 | 60 s | fresh session |
| AUTH | text says the API key is invalid or missing | none | `NeedsSetup("invalid_key")`, stop |
| NETWORK | DNS, TLS, timeout, connection reset | backoff | keep handle |
| UNKNOWN | anything else | backoff | keep handle |

Backoff: 0.5 s doubling to 30 s, with 20% jitter. The counter resets only after
a connection has lived 30 s, so a server that accepts and immediately drops is
still backed off. Feature tiers, tried in order when the server rejects the
setup: full (proactive audio, `v1alpha`) -> no proactive audio (`v1beta`) -> no
turn tuning and default media resolution. The tier is remembered for the
process.

`go_away` is handled: the session finishes the current turn if it can within the
time left, then reconnects with the resume handle. Legacy ignored it and got
dropped mid-sentence.

Audio devices are not part of this machine. A reconnect never reopens PortAudio
and a device change never reconnects Gemini.

### 7.2 Turn and presence (`session/state.py`, class `TurnState`)

Presence: `ASLEEP`, `AWAKE`. Turn (only meaningful while awake and online):

```
QUIET --user audio above speech level, or user text--> USER
USER --model audio / tool call / 20 s without either--> MODEL / TOOL / QUIET
MODEL --tool call--> TOOL        TOOL --all responses sent--> MODEL
MODEL --turn_complete and speaker drained--> QUIET (echo tail starts)
MODEL --interrupted (Stop, Esc)--> QUIET (speaker flushed)
MODEL --no server event for 20 s--> QUIET (stale turn; logged)
AWAKE --go_to_sleep, or 15 s quiet with wake word on--> ASLEEP
ASLEEP --wake word, ToggleAwake, typed text, hotkey--> AWAKE (3 s holdoff before auto-sleep)
```

UI state is derived, never stored separately: `offline`, `initialising`,
`muted`, `sleeping`, `speaking` (MODEL with audio), `thinking` (MODEL without
audio yet, or TOOL), `listening` (USER), `idle`.

`TurnState.next_deadline(now)` returns the single next time anything must
happen (auto-sleep, stale turn, echo-tail end). The session arms exactly one
`loop.call_at` for it and re-arms on every transition. There is no periodic
tick.

### 7.3 What may be sent, and when

One function, `Session._send`, is the only caller of the link's send methods.
It asks `TurnState.may_send(kind, now)`:

| Kind | Allowed when |
|---|---|
| MIC_AUDIO | awake, not muted, turn is QUIET or USER, not inside the echo tail, no reply-incoming hold |
| USER_TEXT | online. If the model is speaking, the session interrupts first (flush speaker), then sends. Bumps the epoch. |
| APP_PROMPT | foreground idle: online, awake (or the prompt says it does not need awake), turn QUIET, speaker drained and echo tail over, no user speech for 0.25 s, no tool running, no other app prompt in flight |
| TOOL_RESPONSE | always while the call is still live (not cancelled) |
| KEEPALIVE | online, turn QUIET, 20 s since the last send |
| IMAGE | same as APP_PROMPT, or immediately after the tool response of the tool that produced it |

App prompts wait in the `Outbox`. One is sent at a time; the next is not sent
until `turn_complete` arrives for the previous one (120 s cap). A prompt past
its `ttl_s` is dropped and logged, never spoken late. Prompts with the same
`key` replace each other.

### 7.4 Mic gate (audio thread)

The audio callback reads an immutable `GateView` (a frozen dataclass swapped by
reference whenever `TurnState` changes) and decides per 32 ms block:

1. muted -> DROP;
2. asleep -> WAKE (feed the wake thread) if wake word is on, else DROP;
3. model speaking, or `now < echo_until` -> DROP;
4. reply-incoming hold (0.5 s after end of user speech) -> DROP;
5. otherwise SEND, with 16 chunks of preroll when speech starts and a 1.2 s
   hangover after it ends, then `audio_stream_end`.

When muted, or asleep with wake word off, the input stream is closed, not just
ignored: zero callbacks, zero CPU.

## 8. The designed-out bugs

### 8.1 Tool-call loops

Cause in legacy: no generic guard; a tool result that read like an instruction
("the daily brief has been delivered") made the model call the tool again, and
app-injected prompts could trigger tools that triggered prompts.

Prevention (`session/dispatch.py`, rules D1-D8 in CONTRACTS.md):
- The **epoch** is a counter bumped only by real user input (speech transcript
  start, typed text, attached file, phone text). Tool results, app prompts and
  reconnects never bump it.
- Within one epoch an identical call (same name, same normalised args) is
  executed once. A repeat gets `"[ALREADY_DONE] ..."` with `SILENT` scheduling
  and is not executed. Tools declared `once_per_request` (daily_brief,
  day_review, news_brief, ...) are keyed by name alone.
- A tool may declare `repeat=N` for legitimate repeats (volume up three times).
- At most 12 executed calls per epoch; then every call is refused with a
  sentence telling the model to answer the user.
- Three suppressed calls in a row trigger one fresh reconnect without the resume
  handle: the model's context is the thing that is stuck.
- App prompts are sent with `tools_allowed=False` unless the caller opts in;
  a tool call arriving during such a turn is answered with a refusal and not
  run. So "prompt -> tool -> prompt" cannot cycle.
- Tool results are neutral facts. No result contains an imperative aimed at the
  model, and none says "delivered" about something the model is about to say.
  A guard test greps tool sources for the known bad phrases.

### 8.2 Alfred interrupting himself

Cause in legacy: the server treats any client input during generation as a
barge-in, and six code paths sent text without waiting for idle. Also the mic
picked up the speaker tail.

Prevention:
- Section 7.3: one send function, one table. App text cannot be sent while the
  model is generating; there is no second path to bypass it. A guard test
  asserts that only `session/session.py` calls the link's send methods.
- Section 7.4: the mic is not sent while the model speaks, nor during the echo
  tail (output latency + 0.25 s after the speaker drains). No voice barge-in
  while speaking; Stop, Esc and the hotkey interrupt.
- The fake link raises on any send that the real server would treat as a
  barge-in during generation, so every session test checks this for free.
- Keepalive silence is never sent during a model turn.

### 8.3 Long "thinking" for simple requests

- `thinking_level=MINIMAL` by default; a thinking budget only when the user
  turned `thinking_enabled` on.
- The system prompt is short (target under 1,800 tokens plus the memory block);
  routing rules live in tool descriptions, once.
- Tool declarations are sent once per connection and descriptions are capped at
  400 characters by a guard test.
- Slow tools declare `blocking=False` (NON_BLOCKING) with `WHEN_IDLE`
  scheduling; the dispatcher also converts any tool that exceeds its
  `timeout_s` into a late `[Background Task Result]` prompt, so the voice turn
  never stalls behind a tool.
- First mic audio is not held back by setup: tool discovery and prompt assembly
  happen before the connection, off the main thread.

### 8.4 Camera crash

Cause in legacy: OpenCV camera access from a worker thread in the Qt process
(AVFoundation needs the main run loop; a permission prompt or a busy device
aborted the process).

Prevention: the parent never imports `cv2` for capture. `services/vision.py`
runs `python -m alfred.services.camera_grab <index>` through `proc.run` with a
6 s timeout; the child opens the camera, writes one JPEG to stdout and exits.
A crash, hang or denied permission becomes a returned sentence. `close_camera`
has nothing to release, by construction. Screen capture uses `mss` in the tool
thread, which is safe.

### 8.5 Subprocess polling

Cause in legacy: osascript twice a second for the frontmost app, three osascript
calls per duck, git and system probes on timers.

Prevention:
- `alfred/proc.py` is the only importer of `subprocess`; a guard test fails on
  any other import. It counts launches.
- Frontmost-app changes come from `NSWorkspace` activation notifications (macOS)
  delivered as a callback; nothing polls. Windows and Linux backends answer
  `frontmost()` on demand only.
- Mic-mute state is read through CoreAudio via ctypes, no process.
- Ducking spawns `osascript` only when Spotify or Music is running (checked with
  `psutil`), once to duck and once to restore, and records the previous volumes
  in `data/duck_state.json` on every OS so a crash cannot leave music quiet.
- `tests/test_repo_guards.py` runs the whole backend against fakes for 10
  simulated idle minutes and asserts zero process launches and zero new threads.

### 8.6 Reconnect storms

Section 7.1: jittered backoff to 30 s, reset only after 30 s alive, storm
breaker at 6 connects per minute, AUTH stops instead of retrying, one fresh
reconnect per stuck context. The UI shows `LinkStatus("offline", retry_in_s)`
with a Retry button instead of hammering.

### 8.7 Idle cost

- The orb repaints only on a state change or, while speaking or hearing speech,
  from one 30 Hz timer that is stopped in every other state and whenever the
  window is hidden or minimised.
- No `QTimer` runs while idle. The header clock uses a single-shot timer aligned
  to the next minute and only while the window is visible.
- Services use `loop.call_at` for their next due time; none has a tick.
- `import alfred` imports no third-party module. Heavy imports (`google.genai`,
  `numpy`, `sounddevice`, `PyQt6`, `openwakeword`, `onnxruntime`, `cv2`, `mss`,
  `requests`, `psutil`, `yt_dlp`) happen inside the function that needs them.
  A guard test imports `alfred` and every `alfred.tools.*` module in a
  subprocess-free way and asserts none of those names is in `sys.modules`.

## 9. Tools

- One file per group under `alfred/tools/`, discovered by `tools.discover()`
  in sorted order. A file that fails to import is logged and skipped; startup
  continues.
- One decorator, `@tool(...)`, registers a plain function
  `fn(args: dict, ctx: ToolContext) -> str | ToolResult`.
- A tool returns a short, neutral, speakable sentence. No persona words, no
  markdown, no emoji. Errors are returned as sentences; `AlfredError` is the way
  to bail out with a message.
- A tool file imports only: the stdlib, the foundation modules listed in
  CONTRACTS.md section 1, and its own third-party packages lazily inside
  functions. It never imports another tool file, the session, the UI, or a
  service implementation. Everything else is reached through `ctx.services`,
  `ctx.platform` and `ctx.bus`.
- Destructive actions go through `ctx.confirm(...)`, which is the single gate:
  the model gets a `[CONFIRMATION_PENDING]` sentence at once and the action runs
  only after the human clicks Yes. The model cannot confirm for the user.
  Gated in Mark XI: restart, shutdown, toggle_wifi, process kill, sending email,
  sending a message, running a routine step marked dangerous, overwriting an
  existing file from generated code, deleting outside the Trash, clearing all
  notes.
- Platform limits: a tool declared with `platforms=("darwin",)` is not sent to
  Gemini on other systems.

### 9.1 Thin tools

Kept by name and schema; the legacy backend was dropped because it was unsafe,
broken or unreachable from the grey UI.

| Tool | Mark XI behaviour |
|---|---|
| dev_agent | Delegates to the same Claude Code runner as `ask_claude`, in a project folder under `~/Documents/Alfred Projects`. No pip installs, no self-heal loop. |
| code_helper | write, explain, run, edit. Path guard; confirm before overwriting; `build`/`optimize`/`screen_debug`/`auto` map onto those. |
| quick_translate | One `llm.text` call. Legacy imported a class that did not exist. |
| news_brief | `services.search.news`. |
| show_image_popup | Same handler as `show_image`. |
| clipboard_history | View over the same store as `clipboard_manager`. |
| game_updater | Steam only, through `steam://` URLs and the local library manifest. No Epic, no scheduling, no auto-shutdown. |
| flight_finder | Builds the Google Flights search URL, opens it, and reads back a grounded `llm.search` summary. |
| focus_protocol | Alias surface over the focus service used by `sentry_focus`. |
| calendar_sync | Local list in `~/.alfred/calendar.json`, same shape. |
| update_daily_briefing | Saves `preferences.briefing_preference` through the memory service. |
| update_app_icon | `platform.set_app_icon` with the files in `Icons/`. |
| netflix_pilot, streaming_pilot | URL-based open, search and genre. No OCR profile gates, no coordinate clicking. |
| weather_report | Real data from open-meteo (legacy opened a Google tab). |
| window_manager | Declared only where the platform backend can move windows. |
| desktop_control | wallpaper, list, organize, clean. The generated-code `task` path is gone; unknown actions return an error. |
| file_processor | Summarise, describe, OCR, transcribe, convert, resize, trim. No code execution, no CSV streaming pipeline. |

## 10. UI

One native-title-bar `QMainWindow`, 1120x720 (minimum 920x600), translucent and
blurred, grey scale only. Exact palette, fonts, tints and orb geometry are in
survey `ui.md` sections 1-3 and are reproduced by W23.

- Header: name, status word, link status, clock. Centre: the orb (emblem plus
  wireframe globe plus level ring), caption (220 characters, 4 lines) and "You
  said" line (140 characters). Bottom: input bar (attach, text field, mic
  toggle with level outline, Stop, Send) and the footer hint.
- Overlays (W24) are self-managing child widgets: each subscribes to its own
  bus events, shows and hides itself, and exposes `place(parent_rect)` so the
  window can position it in `resizeEvent`. The window knows their class names
  and nothing else about them.
- One settings sheet replaces the six legacy panels: API key, names, voice,
  audio devices, wake word and voice enrolment, push-to-talk and hotkey,
  proactive toggles, frost, data folder, phone pairing, start at login.
- Tray: show/hide, mute, sleep/wake, settings, quit.
- Shortcuts: F4 mute, F11 fullscreen, Esc (close top panel; answer No to a
  confirmation; else interrupt), Ctrl+Space push-to-talk in the window with a
  420 ms latch, one global hotkey through `platform.register_hotkey`.
- The UI holds no backend reference. It publishes and subscribes on the bus and
  reads `Config`. That is the whole interface (CONTRACTS.md section 9).

## 11. Logging and crashes

`log.get(name)` returns a stdlib logger. One line per event,
`key=value` pairs, to `~/.alfred/logs/alfred.log` and, when
`debug_timestamps` is on or `ALFRED_DEBUG=1`, to stderr. `log.event(logger,
"tool.done", name=..., ms=...)` is the structured form. State transitions,
connects, closes with their `FailureKind`, tool calls with duration, suppressed
loop calls, dropped prompts and audio device changes are always logged.

Unhandled exceptions on any thread or in the loop are appended to
`~/.alfred/crashes.log` with a redacted traceback and published as
`CrashReported`. A crash in a tool, a service callback or a bus handler never
ends the process. `ALFRED_STRICT=1` turns swallowed errors into raises for
tests.

## 12. Dropped, and why

| Dropped | Reason |
|---|---|
| Echo Dot / Alexa bridge (`core/integrations/alexa`, its dialogs, the `alexa_ctx` prompt block) | Out of scope by decision. |
| `my_plugin` | Only ever the plugin template; never a real tool. Plugins are now ordinary tool files. |
| `screen_capture` | Never a declared tool; a dead name the legacy prompt tests forbid. |
| `shutdown_jarvis` | A dispatch alias of `shutdown_alfred`, never declared. |
| Batcomputer/Beyond themes, HUD datagrid, visual effects, six settings panels, plugin manager | Not reachable from the grey UI. |
| Local LLM / local STT / faster-whisper pipeline, edge-tts voice engine | A second voice stack nobody can select from the grey UI; Gemini Live is the product. |
| Playwright browser sessions | macOS already bypassed them; `browser_task` covers multi-step work. |
| fastembed clipboard embeddings, clipboard polling listener | 130 MB model and a 0.5 s poll for a feature that was never started. |
| `desktop_control` generated-code exec, `file_processor` code run, `dev_agent` self-heal and pip | Unconfirmed execution of model-written code. |
| EchoGuard spectral class | Used only for a 0.3 s tail; a timed mute does the job. |
| Media arbiter, intents router, boot pipeline, `core/tools/runner.py`, background worker | Dead or duplicate code. |
| "Heavenly restriction" guard | Hard-coded Windows paths with false positives on ordinary text. Replaced by `guard.py` for file tools only. |
| Per-reminder generated scripts, launchd plists, schtasks | One ledger and one scheduler replace them. |
| Redis cache backend, NVML/WMI probing, socket scan | Unused or noisy. |
| Persona strings in tool results ("sir") | The system prompt sets the voice. |
| tinytuya / MQTT printer / smart-home leftovers | No tool reaches them. |

## 13. Rules that keep it this way

`tests/test_repo_guards.py` (W25) enforces, with no network and no display:
only `proc.py` imports `subprocess`; only `net.py` imports `requests`; only
`session/link.py` and `llm.py` import `google.genai`; only files under
`alfred/ui/` import `PyQt6`; tool files import no forbidden module; no file over
800 lines; total under 30,000; `import alfred` loads no heavy module; every
tool matches the golden schema; every tool description is at most 400
characters; no tool source contains persona words or the known loop phrases;
ten simulated idle minutes launch no process and start no thread.
