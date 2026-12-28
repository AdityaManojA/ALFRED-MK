# Alfred Mark XII

**Desktop voice assistant** | macOS first, Windows and Linux | by Aditya Manoj

[![Rust](https://img.shields.io/badge/Rust-2024-orange.svg?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Gemini Live](https://img.shields.io/badge/AI-Gemini%20Live-8E75B2.svg?logo=google&logoColor=white)](https://ai.google.dev/)
[![License: CC BY-NC 4.0](https://img.shields.io/badge/License-CC%20BY--NC%204.0-lightgrey.svg)](https://creativecommons.org/licenses/by-nc/4.0/)

Alfred is a voice assistant for your desktop, built on Gemini Live. You talk, it answers out
loud, and it can act on the computer: apps, windows, volume, files, music, video, reminders,
web search, email, memory and your screen. This version is a native Rust app with a small grey
window; it keeps the tools and the files of the Python versions.

<p align="center">
  <b>Video playback inside the window</b><br>
  <a href="Readme%20files/DuneTrailer.mp4"><img src="Readme%20files/DuneTrailer_preview.gif" alt="Alfred playing a film trailer" width="80%"></a><br>
  <sub>Preview. <a href="Readme%20files/DuneTrailer.mp4">Full-quality 1080p MP4</a></sub>
</p>

<p align="center">
  <b>Email triage</b><br>
  <img src="Readme%20files/EmailSummary.gif" alt="Alfred summarising email" width="80%">
</p>

## Contents

- [What it does](#what-it-does)
- [Quick start](#quick-start)
- [Permissions](#permissions)
- [Where your files are](#where-your-files-are)
- [Optional programs](#optional-programs)
- [Documentation](#documentation)
- [Licence](#licence)

## What it does

- **Voice.** Say "Alfred" to wake him. The wake word runs on this computer. Once awake, your
  speech goes to Gemini Live and the answer is spoken back. You can interrupt at any time, and
  you can always type instead. Settings has all thirty voices with a sample, the language, answers in
  text only, and talking over him (off by default; best with headphones).
- **Window.** A minimal grey frosted window with a chat log, panels for results, images, video
  and the music player, and a Yes/No banner for anything destructive. Closing the window hides
  it to the menu bar icon (on Windows and Linux, the tray icon).
- **Tools.** 87 tools, grouped as in the architecture document:

| Group | Tools |
|---|---|
| Memory and session | `save_memory`, `recall_memory`, `update_daily_briefing`, `go_to_sleep`, `shutdown_alfred`, `clear_chat`, `undo`, `queue_background_task` |
| Schedule | `schedule_task`, `reminder`, `timer` |
| Watching and focus | `manage_monitor`, `sentry_monitor`, `screen_monitor`, `sentry_focus`, `focus_protocol` |
| Vision and images | `screen_process`, `close_camera`, `screen_find`, `show_image`, `show_image_popup` |
| Video | `hud_video`, `youtube_video`, `netflix_pilot`, `streaming_pilot` |
| Music | `spotify_control`, `audio_core` |
| Money | `expenses`, `budgets`, `subscriptions`, `loans`, `convert_currency`, `market_sentry` |
| Trackers and notes | `habits`, `goals`, `health_log`, `flashcards`, `lists`, `journal`, `snippets`, `intel_notes`, `important_dates` |
| Everyday | `calculate`, `random_pick`, `make_password`, `world_clock`, `qr_code`, `weather_report`, `air_quality`, `travel_time`, `network_tools`, `quick_translate` |
| Web and briefings | `web_search`, `news_brief`, `flight_finder`, `daily_brief`, `day_review`, `calendar_sync` |
| Communication | `gmail_manager`, `send_message`, `meeting_notes` |
| Files | `file_controller`, `search_documents`, `storage_report`, `desktop_control`, `file_processor` |
| Computer | `computer_settings`, `computer_control`, `window_manager`, `open_app` |
| Agents and developer | `browser_control`, `browser_task`, `app_task`, `ask_claude`, `code_helper`, `dev_agent`, `show_on_screen`, `skills`, `delegate_task` |
| System and clipboard | `system_status`, `system_monitor`, `process_manager`, `update_app_icon`, `game_updater`, `clipboard_manager`, `clipboard_history`, `protocol_engine` |

Ask in your own words; the names above are what the model calls. Some tools exist only where
they work: window moving works on macOS, Windows and KDE Plasma, and on other Linux desktops under
X11 with `wmctrl`; the browser page driver, the native-app driver, the camera and video inside the
window are macOS only.

- **Marks on the screen** (macOS). While Alfred works in an app or a page he rings what he is about
  to use and says it in a caption. Ask "where is the export button" and he points at it. The marks
  let every click through. Settings > "Show what Alfred is doing on screen" turns them off.
  A small orb beside the pointer shows your words and his reply over any app; a long job has a
  panel at the top right with a Stop button (press it twice), and Open for its answer once it is done. Settings > "Orb beside the pointer" sets its size, or Off.
  A black capsule at the notch (under the menu bar where there is none) shows whether he listens,
  thinks, speaks or works. Point at it for the current job, Stop, the microphone and the window.
  Settings > "Capsule at the notch" turns it off.
  Cards (diagrams, charts, timelines, checklists, sources, molecules and 3D shapes that turn) can be moved, resized, pinned and saved as a
  picture to `~/Pictures/Alfred`.
- **Tasks with several parts.** Give Alfred a task that has separate parts ("compare three laptops, pick
  one and write me a note about it"). He makes a plan of goals, hands the work of each goal to helpers,
  checks it, and only then goes on to the next goal. The panel shows the goal, its parts and Stop. At
  most two helpers work at once, and only one at a time uses the browser, an app or changes files.
  `alfred --delegate "..." --plan-only` prints a plan without doing anything.
- **Shortcuts** (Settings > Keys; they work while another app is in front). *Draw on the screen
  and ask*, right Command + Down unless you change it and also in the menu bar menu: draw around something,
  then ask about it aloud or by typing. *Type beside the pointer*: a small box; a click elsewhere closes it and
  keeps what you had typed. *Talk*: hold to speak, or tap to turn listening on or off. *Show or hide Alfred*.
- **Look only.** With this switch in Settings > Jobs and focus Alfred reads pages and apps but never clicks
  or types. The same page has the sites he reminds you of in a focus session; Settings > Models has a
  model for each kind of work.
- **Connections.** Settings > Connections lists the apps that `ask_claude` reaches through Claude Code, with
  their state. Alfred reads only the names and states from `claude mcp list`.
- **Skills.** How-to notes in `~/.alfred/skills/<name>/SKILL.md`. Alfred reads one when it fits a job.
  Say "learn this" after a job and he writes one, after your Yes. A skill is text: it runs nothing
  and changes nothing about what needs a Yes.
- **Scheduled jobs.** "Every day at 8 sum up the news." One Yes puts it on the schedule; anything in
  it that sends or deletes asks again. Alfred has to be running and online at that time.
- **First start.** A short guide (name, folders, Gemini key, permissions, a first try, four questions). It
  goes on after a restart. Settings > Setup shows what is done, skipped or still to do, opens each step
  and runs the guide again; while something is left, a line at the bottom of the window says so. Quiet sound effects are in Settings, off by default.
- **Safety.** Destructive actions (restart, shutdown, killing a process, sending a message,
  deleting outside the Trash or Recycle Bin) wait for a click on Yes or No. The model cannot answer for you.
  On Linux `send_message` and scheduled macros are refused while Alfred cannot see which app is in front.

## Quick start

One line installs the newest release (from the first published release on):

```bash
curl -fsSL https://github.com/AdityaManojA/ALFRED-MK/releases/latest/download/install.sh | bash    # macOS, Linux
```

On Windows, in PowerShell: `irm https://github.com/AdityaManojA/ALFRED-MK/releases/latest/download/install.ps1 | iex`

It checks the SHA-256 of the download first. What each system can do is in
[docs/INSTALL.md](docs/INSTALL.md#install-a-release).

To build it yourself you need Rust (stable, from [rustup.rs](https://rustup.rs)) and a Gemini API key from
[Google AI Studio](https://aistudio.google.com/apikey).

```bash
scripts/install.sh                 # macOS: builds ~/Applications/Alfred.app
cargo run -p alfred                # or run from the checkout, without the app
scripts/make_macos_app.sh          # writes dist/Alfred.app instead
cargo run -p alfred -- --check     # checks the setup; opens no window, microphone or connection
```

`scripts/install.sh` only checks for Rust and then calls `scripts/make_macos_app.sh`, which
builds the release binary and the app bundle. On other systems it builds the release binary.
The first start shows a setup panel that asks for the API key and your name. Alfred makes no
connection until a key is saved. Full steps are in [docs/INSTALL.md](docs/INSTALL.md).

## Permissions

macOS asks for each permission the first time it is needed:

- **Microphone**: hearing you and the wake word.
- **Camera**: "look through the camera".
- **Accessibility**: typing, clicking and shortcuts in other apps, moving windows, and Alfred's own
  shortcuts with the right Command key (right Command + Down: draw on the screen and ask).
- **Automation**: controlling the browser, Music, Spotify, System Events and Finder.
- **Screen & System Audio Recording**, **Local Network**: only when you use those features.

Alfred's Permissions panel (in Settings, or say "check your permissions") tests each one and shows what
to do. macOS ties permissions to the app's signature, so sign with a certificate (the build script finds
one named `Alfred Local Signing`) or every rebuild loses them. If a switch is on but Alfred is still
refused, the entry belongs to an older build: **Repair** in the panel removes Alfred's own entry, and you
turn the switch on once more.

The exact System Settings paths are in [docs/INSTALL.md](docs/INSTALL.md#5-macos-permissions).

## Where your files are

Alfred keeps the **code folder** (this checkout) apart from the **data folder** (your settings
and memory). The data folder is the first of these that applies: the folder in `ALFRED_ROOT`;
the folder in `~/.alfred/root.json`; for the app, the checkout it was built from; the checkout, if
it has `config/api_keys.json`; a sibling `Alfred-Mark-*` folder with `config/api_keys.json`;
otherwise the checkout. It is never the current working directory.

| What | Where (in the data folder) |
|---|---|
| Settings and the Gemini key | `config/api_keys.json` |
| Long-term memory, and its last good copy | `memory/long_term.json`, `memory/long_term.good.json` |
| Playlist and routines | `config/music_playlist.json`, `config/protocols.yaml` |
| Reminders, watchlist, window state | `data/` |
| Everyday stores (expenses, habits, lists, journal, ...) | `~/.alfred/*.json` |
| Finished conversations Alfred has not learned from yet (at most 5) | `~/.alfred/pending_talks.json` |
| Voice profiles | `~/.alfred/voice_profiles/` |
| Alfred's spoken goodbye, kept once for each voice | `~/.alfred/goodbye/` |
| Optional service secrets, such as Spotify (read only) | `~/.alfred/secrets.env` |
| Logs | `~/.alfred/logs/alfred.log` |
| Conversation log: what you and Alfred said, and each tool call | `~/.alfred/logs/chat.log` |

Every write is atomic (a temporary file, then a rename). A file that cannot be read is set aside
instead of being overwritten.

Privacy in short: while Alfred is awake, your speech and any screenshots or camera frames you
ask him to look at go to Google's Gemini API. When a conversation ends, its text goes there once more
so that Alfred can note a summary, new facts and open promises; typed messages, and lines that look like a
password, a code or a card number, are left out. Requests for news go to Google News;
when Gemini's own search does not answer, the words of a web search go there too, and to Wikipedia and
DuckDuckGo. The wake word, voice profiles, memory, notes and logs stay on your computer. Settings whose names contain `key`, `secret`, `token` or `password`
are redacted from logs. There is no telemetry.

**Memory** (in Settings) lists what Alfred remembers; there you can search, change and delete facts, forget
everything, or start a short first conversation of four questions. Saying "forget that ..." works too. A notes
folder chosen in Settings is searched first; Alfred's file tools refuse to change anything in it, except in its
research area. Settings > Data has four areas in the notes: raw, context, research and projects. To take over the facts of an older Alfred,
quit Alfred and run `ALFRED_ROOT=<data folder> alfred --import-memory <old>/memory/long_term.json`.

## Optional programs

Alfred works without these; the tools that need one say so when it is missing.

- **yt-dlp**: video lookup and playback (`youtube_video`, `hud_video`).
- **ffmpeg**: media processing in `file_processor`.
- **Claude Code** (`claude` on your PATH): `ask_claude` and `dev_agent` run it on your behalf.

## Platforms

macOS is the platform Alfred is built and used on. CI runs the tests, the installer and the app on
Windows and on Ubuntu 26.10 (the base of Kubuntu 26.10); neither has had much real use yet, so expect rough edges there.

## Documentation

- [docs/INSTALL.md](docs/INSTALL.md): requirements, build, run, permissions, start at login,
  updating and troubleshooting.
- [docs/RUST_ARCHITECTURE.md](docs/RUST_ARCHITECTURE.md): the shape of the app, the threads,
  the boot order and the reasons.
- [docs/RUST_CONTRACTS.md](docs/RUST_CONTRACTS.md): the code-level contracts between crates.

Tests need no microphone, speaker, display or network: `cargo test --workspace`.

## Licence

[CC BY-NC 4.0](LICENSE) ([summary](https://creativecommons.org/licenses/by-nc/4.0/)).
Plus Jakarta Sans: SIL Open Font Licence (`assets/fonts/OFL.txt`).

<p align="center">
  <a href="https://buymeacoffee.com/adityamanoj" target="_blank">
    <img src="https://cdn.buymeacoffee.com/buttons/v2/default-yellow.png" alt="Buy Me A Coffee" height="48">
  </a>
</p>
