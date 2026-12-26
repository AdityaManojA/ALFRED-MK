# Alfred Mark XI

**Desktop voice assistant** | macOS first, Windows and Linux | by Aditya Manoj

[![Python 3.12](https://img.shields.io/badge/Python-3.12-blue.svg?logo=python&logoColor=white)](https://www.python.org/)
[![Gemini Live](https://img.shields.io/badge/AI-Gemini%20Live-8E75B2.svg?logo=google&logoColor=white)](https://ai.google.dev/)
[![PyQt6](https://img.shields.io/badge/GUI-PyQt6-41CD52.svg?logo=qt&logoColor=white)](https://riverbankcomputing.com/software/pyqt/)
[![License: CC BY-NC 4.0](https://img.shields.io/badge/License-CC%20BY--NC%204.0-lightgrey.svg)](https://creativecommons.org/licenses/by-nc/4.0/)

Alfred is a voice assistant for your desktop, built on Gemini Live. You talk, it answers
out loud, and it can act on the computer: apps, windows, volume, files, music, video,
reminders, web search, email, memory and your screen.

Mark XI is a from-scratch rewrite of Mark IX. It keeps every tool name and reads your
existing files where they already are. The goals, in order:

1. Alfred never talks over himself, never repeats a tool call in a loop, and never floods
   the server with reconnects.
2. When nothing is happening, Alfred costs almost nothing: no ticking timers, no scheduled
   subprocesses, no repaint when nothing changed.
3. The code is small enough to read: under 30,000 lines including tests.

<p align="center">
  <b>Video playback inside the window</b><br>
  <a href="Readme%20files/DuneTrailer.mp4"><img src="Readme%20files/DuneTrailer_preview.gif" alt="Alfred playing a film trailer" width="80%"></a><br>
  <sub>Preview. <a href="Readme%20files/DuneTrailer.mp4">Full-quality 1080p MP4</a></sub>
</p>

<p align="center">
  <b>Email triage</b><br>
  <img src="Readme%20files/EmailSummary.gif" alt="Alfred summarising email" width="80%">
</p>

<p align="center"><sub>Both clips were recorded with Mark IX. The features are the same; the
Mark XI window is the grey one described below.</sub></p>

## Contents

1. [Quick start](#quick-start)
2. [The window](#the-window)
3. [Voice and the wake word](#voice-and-the-wake-word)
4. [What Alfred can do](#what-alfred-can-do)
5. [Quiet by default](#quiet-by-default)
6. [Where your data lives](#where-your-data-lives)
7. [Privacy and safety](#privacy-and-safety)
8. [What was dropped](#what-was-dropped)
9. [For developers](#for-developers)

## Quick start

You need Python 3.12 and a Gemini API key from
[Google AI Studio](https://aistudio.google.com/apikey).

```bash
python3.12 scripts/install.py        # creates .venv and installs the packages
.venv/bin/python -m alfred           # Windows: .venv\Scripts\python -m alfred
```

On macOS you can double-click `scripts/run_macos.command` instead; it installs on the first
run and starts Alfred after that. `python scripts/make_macos_app.py` builds an `Alfred.app`
for the Dock.

The first start shows a setup panel that asks for the API key and your name. Alfred makes no
connection until a key is saved. Full steps, the manual `pip` route and the macOS
permissions are in [docs/INSTALL.md](docs/INSTALL.md).

## The window

One window, grey scale only, translucent with the desktop blurred behind it.

- **Header**: the assistant's name, a status word, the link status and a clock.
- **Centre**: the orb (emblem, wireframe globe and a ring that follows the audio level),
  Alfred's caption, and a "You said" line.
- **Bottom**: attach a file, type a message, the microphone toggle, Stop and Send.
- **Panels** appear over the window when needed: results, images, video, the music
  player, toasts, and the Yes/No banner for anything destructive.
- **Settings** is a single sheet: API key, names, voice, audio devices, wake word and
  voice enrolment, push-to-talk and the global hotkey, the proactive switches, blur,
  data folder, phone pairing, start at login.
- **Tray**: show or hide, mute, sleep or wake, settings, quit. Closing the window hides
  it to the tray and Alfred keeps listening.

| Key | Does |
|---|---|
| `F4` | Mute or unmute the microphone |
| `F11` | Fullscreen |
| `Esc` | Close the top panel; answer No to a confirmation; otherwise interrupt Alfred |
| `Ctrl+Space` (hold) | Push-to-talk while the window has focus |
| Your global hotkey | Push-to-talk from any app (set it in Settings) |

## Voice and the wake word

- Say **"Alfred"** to wake him. The wake word runs on this computer (openWakeWord with the
  bundled `alfred.onnx` models); no audio leaves the machine while Alfred is asleep.
- Once awake, speech goes to Gemini Live and the reply is spoken back. You can interrupt
  at any time by speaking, pressing `Esc` or clicking Stop.
- After a short silence Alfred goes back to sleep. "Go to sleep" does it at once.
- Voice enrolment (Settings) lets the wake word answer only to your voice. The voice
  profile is stored on this computer.
- Five voices: Charon, Puck, Kore, Fenrir, Aoede.
- Other apps' music is lowered while Alfred speaks and put back afterwards.
- You can always type instead of talking.

## What Alfred can do

84 tools, grouped the way the code is (`alfred/tools/`). Ask in your own words; the names
are what the model calls.

| Group | Tools |
|---|---|
| Browser | `browser_control`, `browser_task`, `app_task` |
| Memory | `save_memory`, `recall_memory`, `update_daily_briefing` |
| Session | `go_to_sleep`, `shutdown_alfred`, `clear_chat`, `undo`, `queue_background_task` |
| Schedule | `schedule_task`, `reminder`, `timer` |
| Watching and focus | `manage_monitor`, `sentry_monitor`, `screen_monitor`, `sentry_focus`, `focus_protocol` |
| Vision | `screen_process`, `close_camera`, `screen_find` |
| Images | `show_image`, `show_image_popup` |
| Video | `hud_video`, `youtube_video`, `netflix_pilot`, `streaming_pilot` |
| Music | `spotify_control`, `audio_core` |
| Money | `expenses`, `budgets`, `subscriptions`, `loans`, `convert_currency`, `market_sentry` |
| Trackers | `habits`, `goals`, `health_log`, `flashcards` |
| Notes | `lists`, `journal`, `snippets`, `intel_notes`, `important_dates` |
| Calculators | `calculate`, `random_pick`, `make_password`, `world_clock`, `qr_code` |
| Outdoors and network | `weather_report`, `air_quality`, `travel_time`, `network_tools`, `quick_translate` |
| Web | `web_search`, `news_brief`, `flight_finder` |
| Briefings | `daily_brief`, `day_review`, `calendar_sync` |
| Communication | `gmail_manager`, `send_message`, `meeting_notes` |
| Files | `file_controller`, `search_documents`, `storage_report`, `desktop_control` |
| Documents and media | `file_processor` |
| Computer | `computer_settings`, `computer_control`, `window_manager`, `open_app` |
| System | `system_status`, `system_monitor`, `process_manager`, `update_app_icon`, `game_updater` |
| Clipboard | `clipboard_manager`, `clipboard_history` |
| Developer | `ask_claude`, `code_helper`, `dev_agent` |
| Routines | `protocol_engine` |

Things you can say:

- "Set a timer for ten minutes." "Remind me to call the bank at four."
- "What's on my screen?" "Click the Export button."
- "Put this window on the left half." "Turn the volume down to thirty."
- "Play some jazz on Spotify." "Play the new Dune trailer."
- "I spent 450 on lunch." "How am I doing against my food budget?"
- "Summarise my unread email." "What's the weather tomorrow?"
- "Remember that my passport expires in March." "Undo that."

Some tools are declared only where they work: window moving needs macOS, Windows, or Linux
with `wmctrl`; the browser page driver and the native-app driver are macOS only.

### Platforms

macOS is the platform Alfred is developed and used on. The Windows and Linux backends
implement the same interface and are covered by tests that use stand-ins for the operating
system; they have had far less real use, so expect rough edges there.

## Quiet by default

Alfred does what you asked, says one sentence, and stops. There is no startup briefing, no
check-in, no CPU or memory alert and no wellbeing remark unless you switch each one on in
Settings (`morning_brief_enabled`, `proactive_checkins`, `system_alerts`,
`wellbeing_remarks`).

## Where your data lives

Alfred keeps two places apart: the **code folder** (this checkout) and the **data folder**
(where your settings and memory are). The data folder is the first of these that applies:

1. the folder named in the `ALFRED_ROOT` environment variable;
2. the folder recorded in `~/.alfred/root.json`;
3. this checkout, if it has `config/api_keys.json`;
4. a sibling folder named `Alfred-Mark-*` that has `config/api_keys.json` (so an existing
   Mark IX install is picked up as it is, and the choice is then written to
   `~/.alfred/root.json`);
5. this checkout (a fresh install).

Never the current working directory. Settings shows the data folder and lets you change it.

| What | Where |
|---|---|
| Settings and the Gemini key | `<data>/config/api_keys.json` |
| Long-term memory | `<data>/memory/long_term.json` |
| Playlist, routines, notes | `<data>/config/music_playlist.json`, `protocols.yaml`, `intel_notes.json` |
| Reminders, watchlist, window state | `<data>/data/*.json` |
| Everyday tools (expenses, habits, lists, journal, calendar, ...) | `~/.alfred/<name>.json` |
| Voice profiles | `~/.alfred/voice_profiles/` |
| Optional service secrets (read only, never rewritten) | `~/.alfred/secrets.env` |
| Logs and crash reports | `~/.alfred/logs/alfred.log`, `~/.alfred/crashes.log` |

Every write is atomic (a temporary file, then a rename), so a crash cannot leave a
half-written file. A file that cannot be read is set aside with `damaged` in its name
instead of being overwritten.

## Privacy and safety

- **What leaves the computer**: while Alfred is awake, your speech, and the screenshots or
  camera frames you ask him to look at, go to Google's Gemini API. Tools that fetch
  something (weather, search, mail, Spotify) talk to that service. Nothing else is sent
  anywhere; there is no telemetry.
- **What stays**: wake word detection, voice profiles, memory, notes and logs are local
  files.
- **Secrets stay out of logs**: any setting whose name contains `key`, `secret`, `token`
  or `password` is redacted from every log line and crash report.
- **Destructive actions need a click**: restart, shutdown, switching Wi-Fi, killing a
  process, sending an email or a message, overwriting a file with generated code, deleting
  outside the Trash and clearing all notes show a Yes/No banner. The model cannot answer
  it for you.
- **File tools are fenced**: they refuse SSH and GPG folders, keychains, key files, and
  writes outside your home folder or into Alfred's own config and memory.
- **The phone link** starts only when you ask for it.
- **The camera** runs in a short-lived child process, only while it is in use.

## What was dropped

Mark XI removes what could not be reached from the grey window, what duplicated something
else, and what was unsafe:

- the smart-speaker bridge (that lives in its own project);
- alternate colour skins, the data-grid overlay and the visual effects;
- the second, offline voice stack and the local model backends;
- the separate automated-browser sessions (`browser_task` covers multi-step work);
- tools that ran model-written code without asking;
- per-reminder scripts and OS scheduler entries (one ledger and one scheduler now);
- the plug-in manager (a tool is now an ordinary file in `alfred/tools/`).

The full list, with reasons, is section 12 of
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## For developers

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): the shape, the threads, the state machines
  and the reasons.
- [docs/CONTRACTS.md](docs/CONTRACTS.md): the exact code-level contracts.
- Tests need no microphone, speaker, display or network:

  ```bash
  pip install pytest pytest-asyncio
  QT_QPA_PLATFORM=offscreen python -m pytest -q
  ```

- A new tool is one decorated function in a file under `alfred/tools/`; it is discovered
  at start.
- `ALFRED_DEBUG=1` also prints the log to the terminal.

## Licence

[CC BY-NC 4.0](LICENSE) ([summary](https://creativecommons.org/licenses/by-nc/4.0/)).
Plus Jakarta Sans: SIL Open Font Licence (`assets/fonts/OFL.txt`).

<p align="center">
  <a href="https://buymeacoffee.com/adityamanoj" target="_blank">
    <img src="https://cdn.buymeacoffee.com/buttons/v2/default-yellow.png" alt="Buy Me A Coffee" height="48">
  </a>
</p>
