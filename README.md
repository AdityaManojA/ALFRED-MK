# ALFRED Mark X

**Version 10, Echo Dot edition** | Windows | by Aditya Manoj

[![Version 10](https://img.shields.io/badge/Build-Mark%20X%20(Version%2010)-555555.svg?logo=windows&logoColor=white)](https://github.com/AdityaManojA/ALFRED-MK-X)
[![Python 3.12](https://img.shields.io/badge/Python-3.12%20(recommended)-blue.svg?logo=python&logoColor=white)](https://www.python.org/)
[![AI Backend](https://img.shields.io/badge/AI-Gemini%203.1%20Flash%20Live%20%7C%20Local%20Ollama-8E75B2.svg?logo=google&logoColor=white)](https://ai.google.dev/)
[![Local LLMs](https://img.shields.io/badge/Local%20LLM-Ollama%20%7C%20LM%20Studio%20%7C%20vLLM-orange.svg)](https://ollama.com)
[![PyQt6](https://img.shields.io/badge/GUI-PyQt6-41CD52.svg?logo=qt&logoColor=white)](https://riverbankcomputing.com/software/pyqt/)
[![Mobile remote](https://img.shields.io/badge/Mobile-AES--256%20dashboard%20(iOS%2FAndroid)-555555.svg)](https://github.com/AdityaManojA/ALFRED-MK-X)
[![License: CC BY-NC 4.0](https://img.shields.io/badge/License-CC%20BY--NC%204.0-lightgrey.svg)](https://creativecommons.org/licenses/by-nc/4.0/)

ALFRED is a voice assistant for the Windows desktop, built on Gemini Live. It listens, sees
your screen, and controls the computer: files, apps, volume, windows, music, video, reminders,
web search, memory, and an encrypted phone remote. Mark X makes an **Amazon Echo Dot (2nd
gen)** its microphone and speaker. Say "Alfred, ..." anywhere in the room: the Dot hears you,
ALFRED answers through the Dot's speaker, and the PC stays silent.

Mark X is the Echo build. Mark IX is the desktop build, for anyone without an Echo:
[ALFRED-MK](https://github.com/AdityaManojA/ALFRED-MK). Everything Mark IX does is still in
Mark X and is documented below.

<p align="center">
  <img src="docs/screenshots/mark-x-main.png" alt="ALFRED Mark X main window" width="92%">
</p>

<p align="center">
  <img src="docs/screenshots/mark-x-chat.png" alt="ALFRED Mark X passing a question to Claude" width="92%">
</p>

<p align="center">
  <b>Video playback inside the HUD (Dune trailer)</b><br>
  <a href="Readme%20files/DuneTrailer.mp4"><img src="Readme%20files/DuneTrailer_preview.gif" alt="ALFRED playing the Dune trailer in the HUD" width="80%"></a><br>
  <sub>Preview. <a href="Readme%20files/DuneTrailer.mp4">Full-quality 1080p MP4</a></sub>
</p>

<p align="center">
  <b>Email triage</b><br>
  <img src="Readme%20files/EmailSummary.gif" alt="ALFRED summarising email" width="80%">
</p>

## Table of contents

1. [What's new in Mark X](#whats-new-in-mark-x)
2. [How the Echo link works](#how-the-echo-link-works)
3. [Quick start](#quick-start)
4. [Echo Dot setup](#echo-dot-setup)
5. [Gemini key setup](#gemini-key-setup)
6. [Ask Claude](#ask-claude)
7. [Settings](#settings)
8. [Example commands](#example-commands)
9. [Voice command codex](#voice-command-codex)
10. [Vision and screen grounding](#vision-and-screen-grounding)
11. [Desktop automation](#desktop-automation)
12. [Spotify](#spotify)
13. [Media and HUD video](#media-and-hud-video)
14. [Sentry mode](#sentry-mode)
15. [Memory and briefings](#memory-and-briefings)
16. [Mobile remote](#mobile-remote)
17. [Themes and interface](#themes-and-interface)
18. [Protocol engine](#protocol-engine)
19. [Process watchdog](#process-watchdog)
20. [Audio, ducking and performance](#audio-ducking-and-performance)
21. [Local and air-gapped mode](#local-and-air-gapped-mode)
22. [Wake word and speaker verification](#wake-word-and-speaker-verification)
23. [Security and privacy](#security-and-privacy)
24. [How it differs](#how-it-differs)
25. [Architecture](#architecture)
26. [Configuration reference and hotkeys](#configuration-reference-and-hotkeys)
27. [Knowledge graph](#knowledge-graph)
28. [Troubleshooting](#troubleshooting)
29. [Author and licence](#author-and-licence)

---

## What's new in Mark X

### Echo Dot connectivity

- `tools/echo_bridge.py` links the Dot and ALFRED over your LAN. The Dot streams its mic to the
  bridge, and the bridge plays ALFRED's replies on the Dot.
- "Alfred" is the wake word. The bridge runs ALFRED's own wake word model on the Dot's audio,
  then has Whisper check that the word really was "Alfred", so the Dot doesn't wake on TV,
  music or its own replies.
- Follow-up questions: for 7 s after a reply you can just keep talking, no wake word. This is
  skipped while another app plays sound, so music doesn't trigger it.
- Cutting in: while ALFRED speaks on the Dot, say "Alfred" and the reply stops; what you say
  next is the question. Needs hassmic in duplex mode (`-D`, see [Echo Dot setup](#echo-dot-setup)),
  otherwise the Dot's mic is closed while it speaks. Duplex is off by default: on a Dot 2 it
  turned the voice down so far that "Alfred" was rarely heard.
- Typed questions are answered on the Dot too.
- If the Dot is muted or unplugged mid-question, ALFRED drops that question instead of
  answering a fragment later.
- With `"pc_mic": false` the PC mic is never opened while the Dot is the microphone. The mic
  button reads **PC mic off**. ALFRED only hears you through the Dot, or when you type.
- The bridge reconnects by itself when the Dot restarts or drops off the Wi-Fi.

### Ask Claude by voice

- "Alfred, ask Claude to ..." hands the request to [Claude Code](https://claude.com/claude-code)
  (`claude -p`) on your own Claude subscription, never the paid API, and reads Claude's
  answer out. Follow-ups continue the same Claude conversation. A request takes 10 to 60 s.
- Claude only uses read tools and drafts unless you allow more (`claude_allowed_tools`), so a misheard command can't
  send mail or run commands. See [Ask Claude](#ask-claude).

### Quiet by default

- No startup briefing, check-ins, CPU/RAM alerts or "get some rest" remarks, and no goodbye
  on close. ALFRED speaks when asked. Each can be turned back on in
  [Settings](#settings).
- After it does what you asked, ALFRED confirms in one sentence and stops.
- Other apps' volume dips only while ALFRED speaks, and is put back even if ALFRED is killed
  mid-sentence. Your music is never paused or muted unless you set `suppress_other_media`.
- "How's the system?" reports ALFRED's own CPU and RAM use.
- The TRON background music from Mark IX is removed, along with its voice commands.

### Desktop

- Grayscale frosted glass window, one taskbar entry, rounded controls, and Plus Jakarta Sans
  throughout (bundled in `assets/fonts`, OFL licence).
- One launcher starts ALFRED and the bridge with no console windows, and can run at sign-in.
- Lighter: the bridge uses about 125 MB of RAM and 16 % of one core; ALFRED about 60 MB.

---

## How the Echo link works

```
"Alfred, ..." → Echo Dot (hassmic, Wyoming) → tools/echo_bridge.py → ALFRED → Gemini Live
                    Echo speaker ◄──────────────── reply ◄────────────────────┘
```

1. The Dot runs [hassmic](https://github.com/jeffc/hassmic) in Wyoming mode (port 16700) and
   streams its microphone to the bridge all the time.
2. The bridge runs ALFRED's wake word model on that stream. Each candidate must also be heard
   as "Alfred" by Whisper. This replaces the speaker check used on the PC mic, because the
   model's threshold, tuned loose for the PC mic, woke the Dot on its own replies.
3. After the wake word, the bridge finds the end of the question by sound level (0.8 s quiet,
   10 s cap), stops the Dot's mic, and sends the audio to ALFRED's `/ws/audio` endpoint over
   the pairing token you create in [Echo Dot setup](#echo-dot-setup).
4. ALFRED sends it to Gemini Live. The reply audio goes back through the bridge and plays on
   the Dot. With `"pc_speaker": false` the PC speakers stay quiet.
5. For 7 s after a reply, speech at 4x the room's level for 0.4 s starts the next question
   without "Alfred". A reply that starts while you are still talking is dropped.

A few consequences of using the Home Assistant wake word engine on the Dot: the Dot's mic
streams to the PC all the time (about 256 kbit/s on the LAN), "Alexa" no longer wakes it, and
"Alexa, stop" is gone. Pick Amazon's engine again to go back.

---

## Quick start

### Prerequisites

- **Operating system**: Windows 10 or 11, or macOS. Linux is supported for the desktop
  build below. **The Echo bridge and the launcher run on Windows and macOS** (macOS: see
  [ECHO-BRIDGE-MAC.md](ECHO-BRIDGE-MAC.md)).
- **Python**: 3.12.x recommended. 3.11 also works. 3.13 is not recommended, because of
  binary wheel and C-extension problems with PyAudio, PyQt6 and PyAutoGUI.
- **Hardware**: standard microphone and speakers (or an Echo Dot, see below). No dedicated GPU
  is needed; the GUI uses software rendering.
- **Intelligence backend**: a free Gemini API key from [Google AI Studio](https://aistudio.google.com/),
  or local Ollama / LM Studio (see [Local and air-gapped mode](#local-and-air-gapped-mode)).
- **For the Echo link**: an Echo Dot 2nd gen running hassmic in Wyoming mode, on the same
  network as the PC.
- **Optional**: [Claude Code](https://claude.com/claude-code), signed in with a Claude Pro,
  Max, Team or Enterprise plan, for [Ask Claude](#ask-claude).

### Windows

```powershell
# 1. Clone the repository and install dependencies
git clone https://github.com/AdityaManojA/ALFRED-MK-X.git
cd ALFRED-MK-X
python setup.py          # or: pip install -r requirements.txt

# 2. Launch ALFRED
python main.py
```

On first launch ALFRED shows the System Initialisation overlay, where you set the operator
callsign and assistant name, and choose Gemini Live, local Ollama, LM Studio or OpenRouter.
Then continue with [Gemini key setup](#gemini-key-setup) and, for the Echo,
[Echo Dot setup](#echo-dot-setup).

### macOS (Apple Silicon or Intel)

```bash
# 1. Install Python 3.12 from python.org, or: brew install python@3.12
#    (macOS's /usr/bin/python3 is 3.9, too old)
#    Optional, for audio/video conversion: brew install ffmpeg

# 2. Clone the repository
git clone https://github.com/AdityaManojA/ALFRED-MK-X.git
cd ALFRED-MK-X

# 3. Set up once (creates .venv and installs the packages), then launch ALFRED
./run_macos.command
```

### Linux (Ubuntu, Debian, Fedora, Arch)

```bash
# 1. Install prerequisites
sudo apt install -y python3-pyqt6 python3-tk yt-dlp ffmpeg gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav xdotool wmctrl playerctl libportaudio2 maim

# 2. Clone and launch
git clone https://github.com/AdityaManojA/ALFRED-MK-X.git
cd ALFRED-MK-X
pip install -r requirements.txt
python main.py
```

For platform-specific notes see [`docs/crossplatform/SETUP.md`](docs/crossplatform/SETUP.md)
and [`docs/crossplatform/VERIFY.md`](docs/crossplatform/VERIFY.md).

### Platform support

- `core/platform/` is a single OS backend interface for windowing flags, master volume
  (`osascript`, `pactl`, `pycaw`), native TTS fallbacks (`say`, `espeak-ng`), media
  pause and resume (`playerctl`, AppleScript, `WM_APPCOMMAND`) and screen capture.
- On macOS and Linux the startup overlay defaults to Gemini Live, so no local compute is
  required. This avoids macOS 14+ GUI compatibility blocks on older systems (macOS 11 to 13).
- Video playback uses AVFoundation (macOS) and GStreamer (Linux), so VP9 video and Opus audio
  render without clipping above Qt widgets.
- Phased technical notes are in `docs/crossplatform/PHASE_0_NOTES.md` through
  `PHASE_5_NOTES.md`.

---

## Echo Dot setup

You need an Echo Dot 2nd gen running [hassmic](https://github.com/jeffc/hassmic) in Wyoming
mode (`PROTO=wyoming`). This means replacing the Dot's Amazon software; follow the hassmic
project's instructions for your Dot.

**1. Install and start ALFRED once**, to enter your Gemini key:

```powershell
pip install -r requirements.txt
python main.py
```

**2. Pair the bridge, once.** In ALFRED press **Remote Control** and note the 6-character
key under the QR code. In a second PowerShell window:

```powershell
python tools\echo_bridge.py --alfred https://127.0.0.1:8000 --pair KEY
```

It says `Paired with ALFRED`. The token is kept in `%USERPROFILE%\.alfred_echo_bridge.json`.
If you have no certificates, pair with `--alfred http://127.0.0.1:8000` instead.

**3. Set the Dot's wake word engine.** On the Dot's hassmic page (`http://<echo-ip>:28931/`),
press **Ask the Echo**, then press the Dot's action button (the one with the dot) within a
minute. Under **Wake word > Engine > Wake word engine**, pick **Home Assistant**. The Dot
restarts its voice satellite for a few seconds. Now the Dot streams to the bridge and ALFRED
does the wake word.

**4. Make the Dot ALFRED's only mic and speaker.** In `config\api_keys.json` add:

```json
"pc_mic": false,
"pc_speaker": false
```

With `pc_mic` false, ALFRED does not load its own wake word engine (about 1 GB of models) and
the PC mic is never opened.

**5. Start both, from now on with one command.** On Windows:

```powershell
powershell -ExecutionPolicy Bypass -File tools\start_alfred_echo.ps1 -Echo <echo-ip>
```

On macOS or Linux:

```bash
tools/start_alfred_echo.sh --echo <echo-ip>
tools/start_alfred_echo.sh --echo <echo-ip> --install    # and at every sign-in
tools/start_alfred_echo.sh --uninstall                   # stop starting at sign-in
```

On a Mac, `--install` adds a LaunchAgent (`~/Library/LaunchAgents/com.alfred.mark-x.plist`);
on Linux, an autostart entry. The first time ALFRED runs, macOS asks to allow the microphone
(only needed if you leave `pc_mic` on) and, for screen and app control, Accessibility and
Screen Recording, in System Settings > Privacy & Security.

The launcher stops old copies, starts ALFRED under `pythonw` (no console window) and the
bridge hidden. Logs go to `logs\`.

To start at sign-in on Windows, point a Task Scheduler task at the same command. A task named
**ALFRED with Echo** that runs `tools\start_alfred_echo.ps1` 30 s after sign-in works well:

```powershell
Start-ScheduledTask -TaskName "ALFRED with Echo"        # run it by hand
Unregister-ScheduledTask -TaskName "ALFRED with Echo"   # remove it
```

Then say: "Alfred, what's the time in London?"

**6. Optional, not recommended: let yourself cut in.** On a Dot 2, duplex mode's echo
cancelling made "Alfred" too faint to be heard most of the time; leave it off unless your Dot
still wakes reliably with it. To stop ALFRED mid-reply by talking over it, the Dot's
mic must stay open while it speaks: hassmic's duplex mode. On the Dot's hassmic page turn on
adb (it asks for the action button again), then from a PC with
[Android platform-tools](https://developer.android.com/tools/releases/platform-tools):

```powershell
adb connect <echo-ip>
adb shell "sed -i 's/^ARGS=\"/ARGS=\"-D /' /data/local/hassmic/hassmic.conf"
adb reboot
```

To turn it off again, remove the `-D ` from that line the same way and reboot.

To run the bridge by hand instead of the launcher, with ALFRED already running:

```powershell
python -u tools\echo_bridge.py --echo <echo-ip> --wake alfred --follow-up 7
```

Add `-v` for more detail. You should see `Connected to the Echo`, then for each question
`Wake word: listening`, `ALFRED answers` and `Reply played`.

More on the bridge, including the list of fixes made while testing it live, is in
[ECHO-BRIDGE-WINDOWS.md](ECHO-BRIDGE-WINDOWS.md). For macOS, see
[ECHO-BRIDGE-MAC.md](ECHO-BRIDGE-MAC.md).

---

## Gemini key setup

ALFRED uses **Google Gemini 3.1 Flash Live** for real-time bidirectional voice and vision. A
free API key takes a minute to get.

### Getting a key

1. Go to [aistudio.google.com](https://aistudio.google.com/) and sign in with a Google account.
2. Click **Get API key** in the left sidebar (or open
   [aistudio.google.com/app/apikey](https://aistudio.google.com/app/apikey)).
3. Click **Create API key**, then **Create API key in new project** (or attach it to an
   existing Google Cloud project).
4. Copy the key. It starts with `AIzaSy`.

### Giving ALFRED the key

Use any one of these.

**A. The setup dialog (recommended).** On first launch (`python main.py`) ALFRED shows the
System Initialisation dialog. Paste the key and click **Save & Initialise**.

**B. The config file.** Edit `config/api_keys.json` and set `gemini_api_key`:

```json
{
    "gemini_api_key": "YOUR_GEMINI_API_KEY"
}
```

**C. An environment variable.** Set it in your terminal before starting ALFRED:

```powershell
# Windows PowerShell
$env:GEMINI_API_KEY="YOUR_GEMINI_API_KEY"

# Linux / macOS (Bash or Zsh)
export GEMINI_API_KEY="YOUR_GEMINI_API_KEY"
```

If `GEMINI_API_KEY` is set, ALFRED uses it in preference to the config file.

---

## Ask Claude

Say "Alfred, ask Claude to ..." and ALFRED hands the request to
[Claude Code](https://claude.com/claude-code) (`claude -p`), then reads the answer out.

- It runs on your own Claude subscription (Pro, Max, Team or Enterprise), never the paid API.
- Follow-up requests continue the same Claude conversation.
- A request takes 10 to 60 s.
- Claude can use the connectors you added in Claude (Gmail, Google Calendar, Drive, Docs,
  meetings, and any MCP server Claude Code has), but by default only to read: search, list,
  get and read tools, plus Gmail drafts and Levern to-dos, which stay private and can be
  undone. Nothing that sends, deletes or shares runs, so a misheard command can't email
  anyone. Headless, Claude Code can't ask you first: a tool it isn't allowed is refused,
  and Claude says which.
- To choose the tools yourself, list them in `claude_allowed_tools`. This replaces the
  default, for example `["Read", "WebSearch", "mcp__claude_ai_Gmail__search_threads",
  "mcp__claude_ai_Gmail__send_message"]`.
- Claude also knows what your Claude Code sessions are doing: each request carries a short
  digest of your latest sessions (project, the last request, the last reply), so "ask Claude
  for a status update" or "what is Claude working on" gets a real answer.
- Examples: "Alfred, ask Claude what's on my calendar this week", "ask Claude to summarise
  my latest emails", "tell Claude to draft a reply to the last email from my bank".
- `claude_workdir` sets the folder Claude works in (default: your home folder).
- `claude_model` picks the model, for example `"sonnet"` (default: Claude Code's default).

These keys are in the table below.

---

## Settings

All in `config\api_keys.json`; every key is optional.

| Key | Default | What it does |
|---|---|---|
| `pc_mic` | `true` | `false`: ALFRED never opens the PC mic; it hears only the Dot |
| `pc_speaker` | `true` | `false`: ALFRED's voice plays only on the Dot |
| `morning_brief_enabled` | `false` | A briefing at every launch |
| `proactive_checkins` | `false` | Unprompted check-ins after a silence |
| `system_alerts` | `false` | Spoken CPU/RAM alerts |
| `wellbeing_remarks` | `false` | Remarks on the hour, "get some rest" |
| `suppress_other_media` | `false` | Pause other apps' media while ALFRED's own player runs |
| `ui_frosted` | `false` | Frosted glass window |
| `claude_allowed_tools` | read tools, drafts, to-dos | Exact list of tools Claude may use; replaces the default |
| `claude_workdir` | your home folder | Folder Claude works in |
| `claude_model` | Claude Code's default | e.g. `"sonnet"` |

The keys from Mark IX (provider, Spotify, theme and so on) are listed in
[Configuration reference and hotkeys](#configuration-reference-and-hotkeys).

---

## Example commands

ALFRED's persona is Alfred Pennyworth: dignified, dry British wit, and errors spoken in
character without stack traces. A few examples:

**Persona**
- "Good morning, Alfred." Greeting with the weather.
- "Alfred, tell me a joke." / "Alfred, give me some advice." Dry, understated replies.
- "Who is Batman?" A discreet answer that protects the secret identity.
- "Are you ready for the night shift, Alfred?" Engages night readiness mode.

**Vision and screen**
- "Look at my screen and tell me why this code isn't compiling." Captures the active IDE,
  reads the stack trace, explains the bug.
- "Look at my webcam, how do I look?" One webcam frame, with an opinion.
- "Click that green button on the screen." Local OCR grounding (under 150 ms), then a click.
- "Take a screenshot and beam it to my phone." Saves a PNG to the Desktop and pushes a preview
  and download link to the phone.
- "What's in my clipboard?" Reads the clipboard text.

**Music**
- "Play Starboy on Spotify."
- "Queue some Daft Punk next." Adds tracks without interrupting playback.
- "Pause the music, Alfred." An explicit OS pause command, no toggle inversion.

**Customisation and housekeeping**
- "Alfred, switch insignia to Batman Beyond." Hot-swaps window icon, taskbar, tray and shortcuts.
- "Update app icon to Arkham Asylum."
- "Lock workstation." / "Lock the Batcave." OS-native lock.
- "Wipe conversation, Alfred." Clears context.

---

## Voice command codex

Commands are natural language; the phrases below are examples. Parameter names are the tool
arguments the model fills in.

### Echo and Claude

| Voice command | Behavior |
|---|---|
| *"Alfred, ask Claude to [request]"* | Hands the request to Claude Code and reads the answer |
| *"Alfred, how's the system?"* | Reports ALFRED's own CPU and RAM use |

### Sentry commands

| Voice command | Behavior | Context |
|---|---|---|
| *"Watch this terminal"* / *"Keep an eye on this build"* | MONITOR on build/terminal | Target: `terminal` / `build` |
| *"Watch the screen until it's done"* | Passive screen watch plus answer window | Target: `screen` / `download` |
| *"Monitor status"* / *"Stop monitoring"* | Query telemetry or shut down | Mode control |
| *"Focus on this tab for 25 minutes"* | Timed FOCUS session with deferred lock | 1 to 180 min |
| *"Lock on this tab"* | Explicit browser tab domain lock | Host hash lock |
| *"Drill sergeant mode"* | Maximum accountability cadence | `drill_sergeant` |
| *"Gentle mode"* / *"Normal cadence"* | Supportive or balanced tone | `gentle` / `normal` |
| *"Snooze for 30 seconds"* | Silence drift alerts briefly | Default 15 s |
| *"Extend 10 minutes"* | Extends the focus countdown | Keeps the streak |
| *"Excuse: Research"* | Grants an excursion waiver | Escalation pause |
| *"Pause / Resume / Stop focus"* | Session lifecycle | Report card on stop |
| *"Focus status"* | Spoken telemetry | Live metrics |

### Desktop automation and vision

| Voice command | Behavior | Context |
|---|---|---|
| *"Take a screenshot"* | Full-resolution PNG to the Desktop plus phone preview | Dual destination |
| *"Look at my screen and [question]"* | Multimodal inspection | Dynamic context |
| *"Look at my camera"* | Single-frame webcam capture | Situational awareness |
| *"Click [element]"* | Local OCR and ONNX grounding | e.g. *"Click Save"* |
| *"Scroll up/down"* | Mouse wheel on the focused window | Native emulation |
| *"Copy to clipboard"* / *"What's in my clipboard?"* | Clipboard read and write | Both directions |

### OS, hardware and applications

| Voice command | Behavior | Context |
|---|---|---|
| *"Open [application]"* | Resolves and launches (VS Code, Chrome, Steam, ...) | OS-aware resolver |
| *"Set volume to 50%"* / *"Mute"* | OS audio endpoints | `pycaw` / `pulsectl` |
| *"Set brightness to 80%"* | Display backlight | Direct control |
| *"System status"* | CPU, RAM, disk, thermals | Live telemetry |
| *"Watch process [name]"* | Watchdog daemon | Security monitor |
| *"Lock workstation"* / *"Sleep PC"* | OS power state | Cross-platform |

### Compound protocols

| Voice command | Behavior | Context |
|---|---|---|
| *"[Custom trigger]"* | Runs a multi-step YAML playbook (e.g. *"FCC CLAUDE"* opens admin terminals and servers) | `protocols.yaml` |
| *"Let's create a workflow"* | Interactive builder with a confirmation gate | Confirm gate |

### Memory and reversibility

| Voice command | Behavior | Context |
|---|---|---|
| *"Remember that [fact]"* | Persistent memory | `memory/long_term.json` |
| *"What do you remember about [topic]?"* | Local keyword recall | Sub-millisecond search |
| *"Undo"* / *"Revert that"* | Rolls back the last reversible action | Undo journal |
| *"Wipe conversation"* | Clears the conversation context | Context reset |

### Briefings and information

| Voice command | Behavior | Context |
|---|---|---|
| *"Daily briefing"* | Briefing on request | Multi-tier synthesis |
| *"Update my daily briefing"* | Conversational customizer | Cache invalidation |
| *"Search the web for [query]"* | Parallel multi-engine search | Live scraping |
| *"Latest news on [topic]"* | News summary | Live scraper |
| *"What is the weather in [city]?"* | Weather report | Live conditions |

### Mobile remote commands

| Voice command | Behavior | Context |
|---|---|---|
| *"Remote control"* | QR code and auto-login link | Instant pairing |
| *"Send screenshot to phone"* | Phone push preview | Full-resolution plus link |
| Remote WebAudio streaming | Low-latency bidirectional voice | `/ws/audio` gateway |

### Spotify commands

| Voice command | Action | Parameters |
|---|---|---|
| *"Play songs"* / *"Play some music"* | Resume or suggest | `action="play"` |
| *"Play [track/artist/album]"* | Catalog search and stream | `query="..."` |
| *"Pause"* / *"Stop"* | Clean OS pause | `action="pause"` |
| *"Next"* / *"Skip"* | Advance queue | `action="skip_next"` |
| *"Previous"* / *"Go back"* | Rewind | `action="skip_previous"` |
| *"Queue [track]"* | Append to the active queue | `action="queue"` |
| *"Set Spotify volume to 70%"* | Independent volume | `volume_percent=70` |
| *"Shuffle"* / *"Repeat track"* | Toggle modes | `action="shuffle"` / `"repeat"` |
| *"What song is playing?"* | Track query | `action="status"` |
| *"Close Spotify"* | Graceful shutdown | `action="close"` |

### Chassis customisation

| Voice command | Behavior | Context |
|---|---|---|
| *"Update app icon to [insignia]"* | Hot-swaps window icon, taskbar, tray and shortcuts | Real time |

### HUD video

| Voice command | Action | Parameters / context |
|---|---|---|
| *"Play [query] in the app"* / *"... on the hud"* | Resolves and streams video inside the HUD | `action="play"`, `target="..."`, `locus_confirmed=True` |
| *"Play [query] at [time] on the hud"* | Starts the video at a timestamp | `target="..."`, `start_s=70` |
| *"Pause"* / *"Freeze"* | Pauses playback (HUD visible) | `action="pause"` |
| *"Resume"* / *"Unpause"* | Resumes playback | `action="resume"` |
| *"Replay"* / *"Play again"* | Restarts from the beginning | `action="replay"` |
| *"Play the current video at 2:35"* | Seeks to an absolute position | `action="seek"`, `seek_s=155.0` |
| *"Forward 30 seconds"* / *"Skip 30s"* | Relative jump forward | `action="seek"`, `seek_s=30.0`, `is_relative=True` |
| *"Back 10 seconds"* / *"Rewind 10s"* | Relative jump backward | `action="seek"`, `seek_s=-10.0`, `is_relative=True` |
| *"How much is left?"* / *"Where are we?"* | Speaks the remaining time | `action="query_time"`, e.g. "1:58 left, sir." |
| *"Pause focus"* | Pauses Sentry Focus without touching the HUD video | `action="pause_focus"` |
| *"Close the Visual HUD"* / *"Back to the globe"* | Restores the avatar globe | `action="stop"` |

---

## Vision and screen grounding

ALFRED can look at your screen or camera on request (`actions/screen_processor.py`):
on-demand multi-monitor and webcam capture, with frames labelled by origin.

Finding an element to click (`actions/screen_find.py`) is done locally first, because sending
a full screenshot to a cloud API for every click costs tokens and time:

1. **Local RapidOCR (under 150 ms).** `rapidocr_onnxruntime` scans the capture, with toolbar
   strip partitioning, and finds buttons and labels in about 75 to 95 ms.
2. **Quantized ONNX vision detector.** For icons and glyphs, a cached quantized model
   (`omniparser_v2_quant.onnx` / `florence2_quant.onnx`) runs with no cold start.
3. **Delegation threshold.** At confidence 0.80 or higher, the normalized `(x, y)` is returned
   immediately. Below 0.80, ALFRED falls back to Gemini and logs:

   ```text
   [screen] Local grounding confidence low (<score>) — delegating to Gemini
   ```

Other capture commands: "Take a screenshot" saves a full-resolution PNG to the Desktop and
sends a preview to the phone; the clipboard can be read and written.

---

## Desktop automation

- **Deep OS automation**: keystrokes, mouse positioning, clicks, drags, window focus,
  clipboard read and write, and AI-driven element location (`screen_find`).
- **OS-native scheduling**: reminders through Windows Task Scheduler (`schtasks`), macOS
  `launchd`, or Linux `systemd`/`at`.
- **Windows autostart**: registry management for `ALFRED_AI`, with cleanup of legacy entries.
- **Persistent browser profiles**: multi-tier profile automation in `~/.alfred_profiles`, so
  sessions don't drop out.
- **Other actions** (auto-discovered, in `actions/`): file operations and PDF/DOCX/TXT
  analysis, app launching, volume/brightness/WiFi/power, web search, flights, Gmail digest,
  weather, WhatsApp and Telegram messages, Steam and Epic game updates, code analysis and an
  autonomous code developer, and mission notes.
- **Added in Mark IX**, still present:

| Action | Purpose |
|---|---|
| `clipboard_history` | Ring buffer of the last 20 copies. *"What did I copy earlier?"* |
| `window_manager` | Snap, tile, fullscreen, minimize by voice. Pure Win32. |
| `quick_translate` | Any language to any language through authenticated Gemini. |
| `network_tools` | Speed test, public and local IP, ping, active connections. |
| `process_manager` | Kill, find and list CPU hogs by name or PID. |
| `news_brief` | On-demand headlines with a topic filter. 15-minute cache. |
| `hud_video` | In-HUD video player: YouTube, direct URLs, local files. |

---

## Spotify

`actions/spotify_control.py` is a Spotify agent for playback control, catalog search and HUD
synchronization. Asking for "some music", or for a track, artist or playlist, targets Spotify
by default. While Spotify plays, the HUD shows the live track title and artist and drives the
equalizer (`set_spotify_playback(title, artist)`).

### Two control tiers

| Tier | Mechanism | Advantages |
|---|---|---|
| 1. Spotify Web API | HTTPS REST calls (`/v1/me/player/...`) with OAuth 2.0 tokens | Low latency, background execution, device-targeted streaming (Desktop, Mobile, Echo, Connect) |
| 2. OS fallback | Native `WM_APPCOMMAND` and `spotify:` URIs | No API tokens needed; works with free accounts |

### No toggle inversion

A blind `VK_MEDIA_PLAY_PAUSE (0xB3)` toggle inverts state under rapid or duplicate prompts and
can restart playback in a loop. ALFRED sends explicit application commands instead:

| Action | Command |
|---|---|
| Play | `APPCOMMAND_MEDIA_PLAY = 46` |
| Pause | `APPCOMMAND_MEDIA_PAUSE = 47` |
| Stop | `APPCOMMAND_MEDIA_STOP = 13` |
| Next | `APPCOMMAND_MEDIA_NEXTTRACK = 11` |
| Previous | `APPCOMMAND_MEDIA_PREVIOUSTRACK = 12` |

### Client behavior

1. Lazy singleton: `SpotifyClient` is created on first use.
2. HTTP connection pooling: `requests.Session` with Keep-Alive and `Retry` backoff
   (`total=3, backoff_factor=0.3`), 65% faster round-trips.
3. TTL caching: OAuth token (1 hr), device registry (5 min), playback state.
4. Tool debouncing (`_CALL_DEBOUNCE_SEC = 1.5s`): identical calls within the window are
   dropped.
5. No self-triggering: action results return to the LLM as text, not as synchronous speech
   (`speak()` calls were removed from `spotify_control.py`), so live music can't trigger
   duplicate tool calls.
6. Console logging is standardized to avoid Windows `charmap` UnicodeEncodeErrors on legacy
   code pages.

### OAuth 2.0 setup

**Step 1.** Create an app at the [Spotify Developer Dashboard](https://developer.spotify.com/dashboard).
Redirect URI: `http://127.0.0.1:8888/callback`. APIs: **Web API** and **Web Playback SDK**.

**Step 2.** Add to `config/api_keys.json`:

```json
{
    "spotify_client_id": "YOUR_SPOTIFY_CLIENT_ID",
    "spotify_client_secret": "YOUR_SPOTIFY_CLIENT_SECRET",
    "spotify_redirect_uri": "http://127.0.0.1:8888/callback"
}
```

**Step 3.** Run the authorizer:

```powershell
python actions/spotify_control.py
```

ALFRED starts a local callback server, opens Spotify authorization, captures the code,
exchanges it for `refresh_token` and `access_token`, and writes them into `api_keys.json`.

---

## Media and HUD video

The central HUD canvas turns into a video surface on demand, so video plays inside the app
without a browser tab or a floating window.

### Playing video

Say the target plus a locus phrase: *"in the app"*, *"in the player"*, *"in the HUD"*,
*"on screen"*, or *"in the batcomputer"*.

```
"Play the new Dune trailer in the app"
"Watch this in the player"            (the clipboard URL is used)
"Show me the Blender demo on screen"
```

One pipeline handles every source:

- **YouTube URL or search**: yt-dlp extracts a VP9 + Opus stream and `QMediaPlayer` plays it
  natively.
- **Direct HTTP media URL**: mp4, webm, mkv, m3u8 and more.
- **Local file path**: validated by the path guard, then passed to `QMediaPlayer` as a
  `file://` URI.

Extra controls beyond the [HUD video table](#hud-video):

| Voice | Action |
|---|---|
| *"stop video"* / *"close player"* / *"bring back the avatar"* | Stops and restores the globe |
| *"mute"* / *"unmute"* | Audio gate (starts unmuted, volume is retained) |
| *"louder"* / *"quieter"* | Volume plus or minus 10% |

Time phrases are parsed by `core/hud_video/mediatime.py`: colons (`"1:10"`), spoken words
(`"one minute twenty seconds"`, `"two minutes thirty"`), landmarks (`"the beginning"`,
`"halfway"`, `"the end"`), and relative skips (`"forward 30 seconds"`, `"back 10s"`).

### How it works

- `HudVideoSurface` sits in slot 2 of the existing `_hud_cam_stack` (`QStackedWidget`) inside
  `ui.py`, so the camera and globe slots are unaffected.
- State machine: `IDLE → RESOLVING → LOADING → PLAYING → PAUSED → ERROR → IDLE`
  (`core/hud_video/controller.py`).
- Dual `QMediaPlayer` audio/video sync for web streams, with native audio unmuted and the
  user's volume kept.
- **Win32 airspace**: native `QVideoWidget` viewports clip and paint over child overlays.
  The control strip (`HudVideoControlsStrip`) sits below the video in the layout, and modal
  dialogs and toasts are frameless tool windows (`core/hud_video/layering.py`, `Qt.WindowType.Tool`)
  with the Z-order
  `Z_VISUAL_HUD < Z_HUD_BUTTONS < Z_DROPDOWN_CARD_TOAST < Z_SETTINGS_MODAL`.
- **Scrubber**: `VideoTimeline` supports click-to-seek and drag-to-scrub with a floating
  timestamp, and commits on release to avoid FFmpeg seek thrashing. It prebuilds its `QPen`,
  `QBrush` and `QFont` objects so `paintEvent` allocates nothing, and state emissions are
  throttled (`STATE_EMIT_HZ = 4`), keeping idle CPU near 0%.
- The acknowledgement is spoken before the resolve starts. Playback pauses on minimize and
  resumes on restore, and a paused video in the background stops after 5 minutes.
- The controller is registered through `core/registry.py` (see [Architecture](#architecture)).
- **Codec policy**: yt-dlp is told to prefer VP9 (`bestvideo[vcodec^=vp9]`) and Opus
  (`bestaudio[acodec^=opus]`), falling back to H.264 + AAC, and to exclude AV1 (`av01`).
  FFmpeg decodes VP9 in software, so no hardware acceleration is needed, and this avoids
  Windows D3D11 hardware-decode failures. `QT_LOGGING_RULES=qt.multimedia.ffmpeg=false` is
  set at boot in `main.py`, before `QApplication` is created, to silence FFmpeg hwaccel noise.
- **Audio**: video audio ducks to 30% whenever ALFRED speaks or push-to-talk is held, and
  restores afterwards.
- **Privacy**: signed CDN stream tokens and raw media URLs are never written to disk, logged,
  or exposed to the model's state ledger.
- **Media arbiter**: ALFRED's own player no longer pauses other apps' media unless
  `suppress_other_media` is `true`.

---

## Sentry mode

Sentry Mode v2 (`core/sentry/mode_manager.py`) coordinates two modes.

### MONITOR (passive watching)

Watches long-running external work without polling loops, across five targets: `terminal`,
`build`, `download`, `test` and `screen`. When the task finishes or something looks wrong,
ALFRED opens an 8-second conversational `AnswerWindow`, so you can reply without a wake word.

### FOCUS (distraction defense)

A separate 1 Hz session loop (`core/sentry/focus/engine.py`) locks onto an application or
browser tab.

- 800 ms grace window, 3 escalation tiers, and cadences `normal`, `gentle` and
  `drill_sergeant`.
- **Settle rule and deferred lock**: start a session from the HUD or by voice without locking
  onto ALFRED itself. ALFRED waits for 2 consecutive ticks on your active work surface before
  locking (*"Locked on, sir."*), and falls back to an application-only lock after 45 seconds
  on home base.
- **OS lock collision guard**: phrases like *"lock on this tab"* are handled before the OS
  workstation lock (`Win+L`), and native window enumeration finds the underlying browser tab
  when you click from the HUD.
- **Floating countdown card** (`core/sentry/focus/card.py`): a 170x48 px translucent draggable
  widget with a progress arc, `mm:ss` timer, pulsing red border on an excursion, screen-edge
  clamping and a right-click menu.
- **Report card**: spoken summary on completion, with clean-streak tracking. Only numeric
  totals are stored, in `data/focus_ledger.json`.

For the privacy rules, see [Security and privacy](#security-and-privacy). Voice commands are
in the [codex](#sentry-commands).

---

## Memory and briefings

<p align="center">
  <img src="Screenies/Daily_breifing.png" alt="ALFRED briefing card" width="75%">
</p>

- **Pruning engine**: memory trimming went from O(N²) to O(N log N) using single-pass size
  accumulators. 50,000 records are trimmed in 0.33 seconds.
- **Tiered memory** (`memory/long_term.json`): core identity facts stay in context, and
  extended history is recalled on demand by local keyword search (sub-millisecond).
- **Briefing customizer** (`update_daily_briefing.py`): *"update my daily briefing"* starts an
  interactive session that stores topics, sources or location changes in permanent memory.
- **Briefing on request**: *"Daily briefing"* gives one at any time. The briefing at every
  launch is off by default (`morning_brief_enabled`).
- **Interruption**: interrupting ALFRED during a briefing silences playback at once and
  cancels the remaining paragraphs (`self._briefing_cancelled = True`).
- **Mission notes**: `actions/intel_notes.py`. **Daily topic watcher**:
  `actions/background_monitor.py`. **Check-ins**: `actions/proactive.py` (off by default,
  `proactive_checkins`).

---

## Mobile remote

<p align="center">
  <img src="Screenies/Remote_Uplink.png" alt="Mobile remote pairing dialog" width="75%">
</p>

- **Encrypted web remote (AES-256-CBC)**: scan the on-screen QR code from the desktop or
  browse locally over WiFi. Session keys are encrypted locally with no external server.
- **Phone layout**: responsive, with collapsible telemetry cards and no button overflow,
  designed against an iPhone 16 viewport (`dashboard/static/app.html`).
- **Dual-destination screenshots**: a high-resolution PNG goes to the Desktop
  (`~/Desktop/alfred_screenshot_<timestamp>.png`) and to the phone feed, with an inline
  thumbnail and a one-tap **View / Save Image** link.
- **Instant pairing**: `main.py` (`_make_remote_key`) passes full `/auto-login?key={key}` paths
  to the LAN and localhost links, and `dashboard/server.py` (`get_manual_url`) prepends
  `http://` or `https://` as needed. `RemoteKeyOverlay` has clickable links and an
  **OPEN IN BROWSER** button.
- **WebAudio**: `/ws/audio` carries browser voice I/O, with separate queues for the phone mic
  and WebSocket audio. The Echo bridge uses the same endpoint.
- **Telemetry log tags**: `[phone]`, `[control]`, `[screen]`, `[camera]`, `[out]`, `[warn]`,
  `[error]`, `[mic]`, `[speaker]`, `[listen]`, `[link]`, `[online]`, `[halt]`, `[brief]`,
  `[monitor]`, `[proactive]`.
- A tuple-unpacking bug in `MainWindow._open_remote` (`ui.py`) that corrupted the overlay's QR
  code, manual coordinates, desktop link and key was fixed in Mark IX.

---

## Themes and interface

<p align="center">
  <img src="Screenies/Reconfigure_settings.png" alt="Reconfigure settings panel" width="80%">
</p>

### Mark X look

The default theme is grayscale (`"ui_color": "grayscale"`, defined in
`core/ui/themes/catalog.py`), set in Plus Jakarta Sans (`assets/fonts`, OFL licence). With
`"ui_frosted": true`, the main window and the minimized dock use Windows acrylic blur behind
the window, with a tint of ALFRED's background over it. This needs Windows
**Settings > Personalization > Colors > Transparency effects** switched on; with it off the
window just shows its tint. On Windows the minimized overlay and the globe orb are tool windows,
so ALFRED shows as one taskbar entry whether full or minimized. Linux keeps real windows.

### Theme gallery

The earlier themes are still in the theme picker. These screenshots are from Mark IX.

| **Wayne Classic** | **Batman Beyond** | **Arkham Asylum** |
|:---:|:---:|:---:|
| <img src="Screenies/Default_theme.png" width="320" alt="Wayne Classic theme"> | <img src="Screenies/Batman_beyond_Theme.png" width="320" alt="Batman Beyond theme"> | <img src="Screenies/ArkymAsylum_theme.png" width="320" alt="Arkham Asylum theme"> |

| **Bane Protocol** | **The Joker** | **The Riddler** |
|:---:|:---:|:---:|
| <img src="Screenies/Bane_theme.png" width="320" alt="Bane Protocol theme"> | <img src="Screenies/joker%20_ui.png" width="320" alt="Joker theme"> | <img src="Screenies/Riddler_ui.png" width="320" alt="Riddler theme"> |

| **Two-Face** | **Catwoman** | **Mr. Freeze** |
|:---:|:---:|:---:|
| <img src="Screenies/2_face_theme.png" width="320" alt="Two-Face theme"> | <img src="Screenies/Catwoman_theme.png" width="320" alt="Catwoman theme"> | <img src="Screenies/Mr.Freeze.png" width="320" alt="Mr. Freeze theme"> |

| **Justice League Watchtower** |
|:---:|
| <img src="Screenies/Watchtower_theme.png" width="480" alt="Watchtower theme"> |

### Insignia and icons

- **Insignia catalog**: scans and registers assets from `Icons/` (Batman Beyond, Arkham
  Asylum, Classic Bat, White Bat, Tactical Stealth).
- **Live reconfiguration** (`update_app_icon.py`): hot-swaps the window icon, Windows taskbar
  and system tray by voice (*"update the app icon to Batman Beyond"*).
- **Shortcut sync**: updates `A.L.F.R.E.D.lnk` on the Desktop without interrupting the session.
- The theme picker in Reconfigure has one chromatic picker under *AUTHENTIC CRT THEMES //
  CHROMATICS*, with display names such as `DEFAULT BATCAVE`, `BANE MODE` and `BATMAN BEYOND`.
  Live previews and persistence are kept.

### Interface details

- **Tactical Controls drawer** (gear icon): quick settings, including **VOICE BIOMETRICS**.
  The Directives Archive stays on the main screen header row (`DIRECTIVES ARCHIVE`).
- **Hover help**: `TacticalHoverHelpManager` shows a plain-language tooltip after a 600 ms
  hover (`HOVER_HELP_DELAY_MS = 600`) on settings, labels and buttons in Reconfigure, Tactical
  Controls, Directive Archives and the main HUD. It closes on pointer leave or modal close and
  works with keyboard focus.
- **Thinking trace**: a `THINKING TRACE: ON/OFF` button above the HUD chat streams internal
  reasoning steps from models that support thinking.
- **Plugins**: installed, valid and approved plugins activate automatically at startup, with
  failures isolated per plugin. Legacy configuration is migrated.
- **Answer panel**: search text is rendered as HTML. Links show as their domain and open on
  click.
- **Speech debounce**: `FINISH_MS = 900` in `core/local_stt.py` avoids cutting sentences short,
  while stop and wake keywords still interrupt instantly.

---

## Protocol engine

`actions/protocol_engine.py` runs multi-step workflows from custom voice triggers, defined in
`config/protocols.yaml`.

- **Voice triggers**: saying **"FCC CLAUDE"** opens PowerShell as Administrator, starts
  `fcc-server`, waits for it to initialise, opens a second terminal and runs `fcc-claude`.
- **Interactive creation**: *"Let's create a workflow"* starts a formulation mode with a
  confirmation gate before anything is written to `config/protocols.yaml`. Creating a
  non-destructive workflow does not ask twice (`ask_confirmation=False`).
- **Variables**: `{timestamp}`, `{date}`, `{time}`, `{user}`, `{workspace}`, and custom voice
  arguments.
- **Pacing**: per-step `sleep_ms`, for example to let a server bind its port before the
  client starts.
- **Path guard**: every step argument is checked by `core.path_guard`. A violation aborts the
  remaining steps:

  ```text
  [error] Protocol <Name> halted at Step <X>: <reason>
  ```

- **Progress log**: `[control] Executing Protocol <Name> Step <X>/<Y>: <Tool_Name>`

---

## Process watchdog

`actions/system_monitor.py` watches processes, flags anomalies, inspects sockets and can
throttle. Spoken CPU/RAM alerts are off by default (`system_alerts`); the log lines below
still appear.

- **Process tree** (`watch_process_tree`): uses `psutil` to find non-system processes holding
  more than 90% CPU for more than 10 consecutive seconds.

  ```text
  [monitor] Resource anomaly: Process <PID:Name> utilizing <X>% CPU
  ```

- **Suspicious sockets** (`track_suspicious_sockets`): tracks outbound TCP/UDP on non-standard
  ports, filtering RFC private subnets and standard services.

  ```text
  [monitor] Suspicious socket: Process <PID:Name> -> <Remote_IP>:<Port>
  ```

- **Throttling** (`throttle_process`): lowers priority to `psutil.BELOW_NORMAL_PRIORITY_CLASS`
  (nice 10 on Unix), and supports `process.suspend()` and `resume_process()`.
- **Protected processes**:
  - Core system: `csrss.exe`, `explorer.exe`, `lsass.exe`, `services.exe`, `systemd`, `launchd`.
  - Developer tools: `code.exe`, `cl.exe`, `gcc.exe`, `g++.exe`, `rustc.exe`, `python.exe`,
    `py.exe`.
  - ALFRED's own PID and all its child workers.
- **Termination** (`terminate_process`): never automatic. Every request goes through the
  on-screen confirmation gate (`core/confirm.py`).

---

## Audio, ducking and performance

### Audio

| Subsystem | Implementation |
|---|---|
| Live audio | Bidirectional streaming through Gemini 3.1 Flash Live, or local Ollama / LM Studio streaming |
| WebAudio | `/ws/audio` WebSocket for browser voice I/O, with separate queues for phone mic and WebSocket audio |
| Lip-sync | About 50 mouth shapes/sec from real-time FFT formants (F1 openness, F2 spread) combined with Unicode articulatory decomposition across 20+ languages |
| Push-to-talk | Hold `Ctrl+Space`. The hardware mic is shut off when idle. Polled at 30 Hz through Windows raw virtual-key polling |
| Echo guard | Output-latency-calibrated echo cancellation (`_out_latency + _TAIL_MARGIN`) drops ALFRED's own voice tail so the mic doesn't trigger on it |

With `"pc_mic": false` the PC mic is never opened, and the push-to-talk and echo guard paths
are not used for the Echo.

### Ducking

- `core/audio_ducker.py` talks to OS audio session managers (`pycaw` on Windows, `pulsectl` on
  Linux). While ALFRED speaks it lowers Spotify, Chrome, YouTube, VLC and Edge by 70%
  (factor `0.3`), and restores the exact earlier volumes when speech ends or is interrupted.
- If ALFRED is killed mid-sentence, the volumes are saved in `data/duck_state.json` and
  restored at the next start.
- Nothing is paused or muted by ducking.

### Background work

- **Worker pool** (`main.py`): an asynchronous `background_task_queue` runs long tasks (web
  scraping, video processing) without blocking voice turns, with `[control] [background XX%]`
  progress.
- **Bounded concurrency** (`core/concurrency.py`): worker pools with limits (default 5) to
  prevent socket exhaustion.
- **Cache** (`core/cache.py`): thread-safe TTL/LRU with deterministic hashing, prefix
  invalidation, and fail-open behavior.

### Stability and performance fixes

- **Audio starvation**: `sd.RawOutputStream` uses `blocksize=0` (hardware-native buffer
  sizing), with jitter pre-buffering on utterance starts and a 3-count debounce on
  `is_speaking`. This removed PortAudio buffer starvation and crackling on Windows. Output
  uses `latency="high"` with 250 ms of start pre-buffering. `_play_audio` hands audio to a
  `speaker-writer` thread, so event-loop stalls don't cause voice breaks.
- **Frame drops**: `wmi.WMI` COM namespaces and `pynvml.nvmlInit()` GPU handles are cached,
  removing periodic 40 to 100 ms hangs. Heavy process counting and boot time queries moved
  from Qt's 500 ms timer to the background `_SysMetrics` daemon.
- **Garbage collection**: GC thresholds are `(70000, 15, 15)`. The startup memory trim no
  longer runs while ALFRED speaks, and is followed by `gc.freeze()`.
- **HUD frame pacing**: the CRT grid, scanline/reticle overlay and scaled crest are rendered
  once per size and theme (cache bounded to 8 entries). More than 1,000 per-segment `QPen` /
  `drawLine` calls on the globe became depth-grouped `drawLines` batches. Reopening Configure
  skips icon-card restyling when nothing changed. In the repeatable 1200x700 offscreen
  software-renderer benchmark, a warm HUD frame went from about 125 ms to 22 ms, and
  repeated Configure refresh from about 3.5 ms to 0.66 ms.
- **Network resilience**: Windows socket error strings (`wsarecv`, `wsasend`,
  `stream reading error`, `WinError`, `BrokenPipeError`, `ConnectionResetError`,
  `ConnectionAbortedError`) are in the reconnect classifier. Startup runs concurrently
  (`ThreadPoolExecutor`).
- **Windows fixes**: volume control uses the modern `pycaw.EndpointVolume` scalar setters;
  `core/path_guard.py` no longer flags plain single-word parameters (`"Save"`, `"File"`);
  a `QPoint` namespace issue in the HUD volume popup was fixed.
- **Shutdown safety**: `shutdown_jarvis` requires `confirmation=True`, so music, lyrics or
  ambient voice can't close ALFRED by accident. ALFRED says no goodbye on close.
- **Echo path**: the bridge runs with one math thread per library, and Whisper's Intel MKL
  backend is turned off (`CT2_USE_MKL=0`), which cut the bridge's committed memory
  substantially. Only the wake model's candidates are checked by Whisper, not every burst of
  speech in the room.

---

## Local and air-gapped mode

ALFRED can use Google's **Gemini 3.1 Flash Live API** (cloud WebSocket) or local open-weight
models (Ollama, LM Studio, vLLM, Jan, LocalAI or llama.cpp), switched by configuration alone.
The Echo link is documented and tested with Gemini Live.

| Feature | Gemini 3.1 Flash Live | Local (Ollama / vLLM / LM Studio) |
|---|---|---|
| Audio latency | Sub-second bidirectional WebSocket | Local STT/TTS or text streaming |
| Privacy | Encrypted TLS to Google Cloud | Fully offline, no network egress |
| Hardware | No local compute | 8 GB to 24 GB+ VRAM/RAM depending on model |
| API cost | Pay-per-token, free tier | None |
| Tool calling | Native Gemini AFC | JSON mode or prompt schema |
| Offline | Needs internet | Works air-gapped |

### Option A: Ollama (simplest)

1. Install from [ollama.com](https://ollama.com/) (macOS 14.0+, Windows, Linux). On macOS
   11 to 13, install the CLI with `brew install ollama` and run `ollama serve`.
2. Pull a model:

   ```powershell
   # 8 GB VRAM (fast and accurate):
   ollama pull llama3.2:3b-instruct-q4_K_M
   # 16 GB VRAM (higher reasoning):
   ollama pull qwen2.5:7b-instruct
   # Programming and tool execution:
   ollama pull deepseek-coder-v2:16b
   ```

3. The daemon runs at `http://localhost:11434`.

### Option B: LM Studio

1. Download from [lmstudio.ai](https://lmstudio.ai/).
2. Download any quantized GGUF model, for example `Qwen2.5-7B-Instruct-GGUF`.
3. Click **Local Server**, set port `1234`, and click **Start Server**.
4. The OpenAI-compatible endpoint is `http://localhost:1234/v1`.

### Option C: vLLM or llama.cpp

```bash
python -m vllm.entrypoints.openai.api_server --model Qwen/Qwen2.5-7B-Instruct --port 8000
```

### Configuration templates (`config/api_keys.json`)

**Ollama:**

```json
{
    "llm_provider": "ollama",
    "llm_url": "http://localhost:11434",
    "llm_model": "llama3.2",
    "assistant_name": "ALFRED",
    "user_name": "Master Wayne",
    "ui_color": "#e5a93b",
    "voice_name": "Charon",
    "wake_word_enabled": true,
    "push_to_talk_enabled": true
}
```

**LM Studio / vLLM (OpenAI-compatible):**

```json
{
    "llm_provider": "openai",
    "llm_url": "http://localhost:1234/v1",
    "llm_model": "qwen2.5-7b-instruct"
}
```

**OpenRouter (multi-model gateway):**

```json
{
    "llm_provider": "openrouter",
    "openrouter_api_key": "sk-or-v1-YOUR_OPENROUTER_KEY",
    "openrouter_model": "anthropic/claude-3.5-sonnet"
}
```

Some OpenRouter models:

- `anthropic/claude-3.5-sonnet`: analytical reasoning
- `google/gemini-2.0-flash-001`: speed
- `meta-llama/llama-3.3-70b-instruct`: open weights
- `deepseek/deepseek-r1`: chain-of-thought
- `openai/gpt-4o`: multimodal
- `openrouter/auto`: automatic routing

### Launch and verify

```powershell
python main.py
```

Expected handshake:

```text
[LLM] Connected to local Ollama server at http://localhost:11434 (model: llama3.2)
[Actions] Action discovery complete: 30 active.
```

When offline, ALFRED uses `openwakeword` on the local CPU for keyword activation.

### Switching back to Gemini

Add your key to `config/api_keys.json` or set the environment variable
(`$env:GEMINI_API_KEY="YOUR_GEMINI_API_KEY"`). ALFRED uses Gemini Live whenever a valid key
is found.

---

## Wake word and speaker verification

This section covers the PC-microphone wake path. On the Echo, the bridge runs the same wake
word model on the Dot's stream and confirms the word with Whisper instead of a speaker check
(see [How the Echo link works](#how-the-echo-link-works)). With `"pc_mic": false`, ALFRED does
not load its own wake word engine.

The design adapts published work from Apple Machine Learning Research, run entirely on-device
with no cloud verification:

- [Personalized Hey Siri](https://machinelearning.apple.com/research/personalized-hey-siri):
  multi-stage speaker scoring and enrolled-centroid matching, to suppress wake-ups from other
  people and from TV.
- [Voice Trigger System for Siri](https://machinelearning.apple.com/research/voice-trigger):
  cascaded low-power keyword detection followed by verification.
- [Streaming Speaker Verification](https://arxiv.org/abs/2011.01151): incremental embedding
  extraction and calibrated decision thresholds.

### Two-pass pipeline

```
          Live microphone input (16 kHz mono)
                         │
                         ▼
        ┌─────────────────────────────────────┐
        │ Ring buffer, 5.0 s circular         │
        │ core/speaker/ring_buffer.py         │
        └──────────────────┬──────────────────┘
                           ▼
        ┌─────────────────────────────────────┐
        │ PASS 1: keyword spotting            │
        │ OpenWakeWord ONNX                   │
        │ "Hey Alfred" >= 0.70                │
        │ "Alfred"     >= 0.85                │
        │ GATE_TTS echo suppression           │
        └──────────────────┬──────────────────┘
                 candidate keyword?
                  NO │         │ YES
                     ▼         ▼
               [continue]   ┌──────────────────────────────┐
                            │ PASS 2: slice ~1.5 to 2.0 s  │
                            │ of pre-trigger audio         │
                            └──────────────┬───────────────┘
                                           ▼
                            ┌──────────────────────────────┐
                            │ CAM++ embedding (512-dim)    │
                            │ models/speaker_verifier.onnx │
                            └──────────────┬───────────────┘
                                           ▼
                            ┌──────────────────────────────┐
                            │ Cosine similarity vs.        │
                            │ enrolled centroid            │
                            │ ~/.alfred/voice_profiles/    │
                            └──────────────┬───────────────┘
                          similarity >= calibrated threshold?
                     NO │                          │ YES
                        ▼                          ▼
            ┌───────────────────────┐   ┌───────────────────────┐
            │ Reject, log the score │   │ Wake: un-gate Gemini  │
            │ Mic stays asleep      │   │ Live / STT, animate   │
            │                       │   │ HUD, open session     │
            └───────────────────────┘   └───────────────────────┘
```

### Stages

1. **Ring buffer** (`core/speaker/ring_buffer.py`): 16 kHz PCM chunks from `sounddevice` go
   into a thread-safe bounded buffer holding the last 5.0 seconds, so the start of the
   utterance is kept when the keyword fires.
2. **Pass 1, keyword spotting** (`core/wake_word.py`, `core/audio/wakeword_tiny.py`):
   OpenWakeWord (`models/alfred.onnx`) on ONNX Runtime. `"Hey Alfred"` needs confidence 0.70
   or more; the bare `"Alfred"` needs 0.85 or more to avoid media false triggers. `GATE_TTS`
   suppresses the detector while ALFRED speaks, and a 1500 ms refractory period follows a
   detection.
3. **Pass 2, embedding** (`core/speaker/extractor.py`): the utterance window is sliced from the
   ring buffer and a CAM++ network (`CampplusOnnxExtractor`, `models/speaker_verifier.onnx`)
   produces a 512-dimensional vector, L2-normalized.
4. **Comparison** (`core/speaker/profile_store.py`): the score is the cosine similarity
   between the embedding and the enrolled centroid. It must reach the per-operator calibrated
   threshold, set at enrollment from intra-sample variance and margin floors, between 0.45
   and 0.65 (typically 0.50 to 0.65). Rejected triggers are dropped at near-zero cost and never
   reach Gemini Live or the LLM.
5. **After the wake**: verification is enforced only at the wake barrier. Once an enrolled
   operator wakes ALFRED, anyone in the room can talk to it until it goes to sleep (timeout or
   *"go to sleep"*), when the gate re-engages.

### Enrolling your voice

Enrolment takes under 30 seconds.

**In the app (recommended).** Open the Tactical Controls drawer (gear icon), then click
**VOICE BIOMETRICS**. The enrollment dialog (`core/ui/voice_enroll_modal.py`) takes the
active theme, confirms the operator identity, and asks for three utterances of "Hey Alfred"
(1/3, 2/3, 3/3). It checks each one: duration between 0.4 s and 2.0 s, RMS at least 0.015,
no clipping, and consistency between utterances. It then computes the centroid, calibrates
the threshold and saves the profile atomically.

**Headless CLI** (`tools/enroll_voice.py`), for SSH or scripted use:

```powershell
# 1. Interactive 3-sample microphone enrollment
py tools/enroll_voice.py --enroll "Master Wayne"

# 2. Inspect enrolled profiles and calibrated thresholds
py tools/enroll_voice.py --list

# 3. Test verification against a recorded WAV sample
py tools/enroll_voice.py --verify sample.wav --user "Master Wayne"

# 4. Remove an enrolled profile
py tools/enroll_voice.py --delete "Master Wayne"
```

Profiles are versioned atomic JSON files in `~/.alfred/voice_profiles/<user_id>.json`, holding
the L2-normalized 512-dimensional centroid and the calibration parameters. Raw microphone
audio is discarded from memory right after feature extraction. No audio or biometric data
goes over the network.

### Training a custom wake word model

```
record samples → package dataset → train (Colab or local) → models/alfred.onnx → live check
```

**Step 1: record samples** (`tools/record_training_samples.py`, 16 kHz mono WAV):

```powershell
# 1. Primary operator (15-20 clips of "Hey Alfred" or "Alfred")
py tools/record_training_samples.py --speaker aditya --clips 15 --phrase "Hey Alfred"

# 2. Secondary operator or friend (multi-user)
py tools/record_training_samples.py --speaker friend --clips 15 --phrase "Hey Alfred"

# 3. Negative samples: typing, room silence, background TV, chatter
py tools/record_training_samples.py --negative --clips 15

# 4. Package into alfred_training_data.zip for Colab or archive
py tools/record_training_samples.py --zip
```

Vary your tone across clips (normal, quiet or whispered, enthusiastic) and your distance from
the mic (1 to 3 meters).

**Step 2, option A: Google Colab** (`training/train_alfred_colab.ipynb`):

1. Open the notebook in [Google Colab](https://colab.research.google.com/).
2. Run Step 1 to install `openwakeword`, `onnx`, `onnxruntime`, `torch`, `torchaudio` and
   `audiomentations`.
3. Run Step 2 and upload `alfred_training_data.zip`.
4. Augmentation and feature extraction produce 96-dimensional acoustic embeddings (16 frames =
   1536 features) for positive and negative clips.
5. `AlfredWakeNet` (`1536 → 32 → 32 → 1`) is initialized from the baseline `alfred.onnx`
   weights and trained for 25 epochs.
6. The new `alfred.onnx` downloads to your computer.
7. Drop it into `models/alfred.onnx` or `training/alfred.onnx`. The original is backed up
   automatically.

**Step 2, option B: local training**

```powershell
py tools/record_training_samples.py --train-local
```

- Copies the existing `models/alfred.onnx` to `models/alfred.onnx.original` first.
- Starts from the base weights in `models/alfred.onnx` for fast convergence.
- Synthesizes Gaussian white noise and ambient clips if the negative pool has fewer than 30.
- Exports ONNX Opset 14 with dynamic batching, matching OpenWakeWord's runtime signature
  (`PartitionedCall:0`).

**Option C: community models** from the [OpenWakeWord library](https://openwakeword.com/library)
(such as `1.onnx`, `2.onnx`, `3.onnx`):

1. Place the ONNX files in `models/` or `training/` (named `1.onnx`, `2.onnx`, `3.onnx`, or
   containing `alfred`, `wake` or `hey`).
2. On startup ALFRED finds all wake models. OpenWakeWord runs the shared feature extractor
   (`melspectrogram.onnx` and `embedding_model.onnx`) once per frame and evaluates all models
   (`alfred`, `1`, `2`, `3`) in parallel, adding under 0.2 ms.
3. ALFRED wakes if any model in the ensemble fires with high confidence.

**Step 3: live check** (`tools/wake_model_live_check.py`):

```powershell
py tools/wake_model_live_check.py
```

It shows a live VU meter with the noise floor, the raw OpenWakeWord score and which model
fired, and uses Faster-Whisper to confirm the phonetics across accents.

**Model integrity:**

```powershell
# Check model presence, SHA-256 hash and ONNX Runtime tensor bindings
py tools/train_wakeword.py --verify

# Re-download the official baseline OpenWakeWord weights
py tools/train_wakeword.py --download --force
```

---

## Security and privacy

### What leaves your computer

ALFRED has no server of its own. In the default cloud mode it talks to these services from your
computer, using your keys:

- **Your voice**: the wake word is detected on your computer. Through the Echo, only your question
  (after "Alfred", or a follow-up within 7 s) goes to Google's Gemini Live. With the PC mic on,
  speech goes to Gemini whenever ALFRED is awake; if the wake word is off, that is all the time he
  is not muted. Push-to-talk limits it to while you hold the key.
- **Your screen, camera and files**: a picture or a file's text goes to Gemini when a request needs
  it, for example *"what's on my screen"* or *"summarise this PDF"*.
- **Connected services**: Spotify, Gmail, web search, weather and so on get what your request needs.

What Google keeps, and for how long, is set by the
[Gemini API terms](https://ai.google.dev/gemini-api/terms). To send nothing to Gemini, use
[local mode](#local-and-air-gapped-mode).

Kept on your computer, in ALFRED's folder, until you delete it:

- `memory/long_term.json`: what ALFRED remembers, and short summaries of past conversations.
- `data/echo_requests/`: recordings of the last 10 questions asked through the Echo.
- `data/echo_wake_rejects/`: the last 20 sounds that were nearly taken for "Alfred".
- `logs/`: on a Mac, or with the start script, what was said and done, as text.

### Sentry privacy rules

ALFRED treats privacy in Sentry mode as a fixed rule, not a toggle:

- **URL anonymization**: full URLs, query parameters, tokens and fragments are stripped in
  memory. Only the domain host is kept, hashed as `sha256(host)[:16]`.
- **Nothing persisted**: no raw URLs, domain names, window titles or spoken distraction labels
  are written to disk or logs, or shown to the model.
- **Transient labels**: distraction labels live in RAM for one engine tick, long enough to
  form the spoken callout.
- **Numeric ledger only**: `data/focus_ledger.json` holds `total_sessions`,
  `total_planned_seconds`, `total_on_target_seconds`, `total_drift_count`, `clean_streak`,
  `best_clean_streak` and daily buckets.

### File and system limits

- **The Heavenly Restriction**: ALFRED may not access, open, read, list, modify or execute
  files inside `D:\Projects\Personal-Assistant` or any subpath.
  > *"Due to the heavenly restriction placed upon my creator, I cannot."*
- **C: drive quarantine**: on `C:`, file operations are confined to Desktop and Documents.
  Touching `C:\Windows`, `C:\Program Files`, `Downloads`, `AppData` or the root is blocked with:
  > *"Access denied: Access to C: drive is restricted to Desktop and Documents only."*
- **Safe zones**: `D:` and `E:` are safe storage zones (with `D:\Projects\Personal-Assistant`
  locked).

### Enforcement layers

- **System prompt**: baseline refusal.
- **Dispatch interceptor**: `_execute_tool()` validates all arguments through
  `core.path_guard` before dispatch.
- **Subsystem checks**: `file_controller`, `file_processor`, `open_app`, `action_loader` and
  `computer_control` each check paths independently.
- **Confirmation gate**: destructive operations (shutdown, reboot, WiFi toggle) show an
  on-screen confirmation button (`core/confirm.py`).
- **Undo stack**: *"Undo"*, *"revert that"* and *"put it back"* roll back file creations,
  moves, renames, writes and settings changes (`core/undo.py`).
- **Ask Claude**: limited to `claude_allowed_tools`.
- **Echo link**: the bridge pairs with ALFRED through a token from the Remote Control key,
  stored in `%USERPROFILE%\.alfred_echo_bridge.json`.
- **Biometrics**: voice profiles stay local, see above.

---

## How it differs

- **Tools**: 30+ self-describing actions discovered at startup (`core/action_loader.py`),
  covering OS, files, vision, music, protocols, Sentry, network, windows, clipboard, news,
  translation and process control.
- **Backends**: Gemini Live or local Ollama / LM Studio / vLLM / OpenRouter from one
  codebase, chosen in config.
- **Screen clicks**: local OCR and ONNX first (about 75 to 150 ms), with a Gemini fallback only
  when confidence is low.
- **Music control**: Spotify Web API with a native OS fallback, explicit media commands instead
  of a play/pause toggle, and call debouncing.
- **Safety**: path guard, drive restrictions, confirmation gates, an undo stack and process
  shields.
- **Echo Dot as a voice endpoint** (Mark X): a LAN bridge, wake word verified by Whisper,
  follow-ups and cut-in, with the PC mic optionally off.

---

## Architecture

```
ALFRED-MK-X/
├── main.py                     # Main loop, Live WebSocket / local LLM router, audio, tool dispatcher
├── ui.py                       # PyQt6 HUD, audio visualizer, drawer settings
├── ui_overlay.py               # Minimal floating HUD widget
├── setup.py                    # OS-aware dependency installer
├── assets/fonts/               # Plus Jakarta Sans + OFL.txt
├── core/
│   ├── sentry/                       # Sentry Mode v2
│   │   ├── mode_manager.py           # Singleton coordinating MONITOR + FOCUS
│   │   ├── answer_window.py          # 8-second conversational timeout
│   │   └── focus/
│   │       ├── engine.py             # 1 Hz session loop, settle + deferred lock
│   │       ├── reader.py             # Cross-platform window reader, SHA-256 host hashing
│   │       ├── labels.py             # Transient distraction labels
│   │       ├── lines.py              # Escalation tiers, canned speech pools
│   │       ├── ledger.py             # Atomic focus_ledger.json + report card
│   │       ├── card.py               # FloatingFocusCard (170x48 desktop widget)
│   │       ├── state.py              # Whitelisted FocusState (numbers/booleans only)
│   │       └── platform/             # win.py, mac.py, linux.py
│   ├── prompt.txt              # Master persona directives
│   ├── llm_client.py           # Dual-backend LLM connector
│   ├── action_loader.py        # Tool discovery + parameter validation
│   ├── plugin_loader.py        # Plugin discovery and sandboxing
│   ├── audio_ducker.py         # Process-level ducking
│   ├── concurrency.py          # Bounded worker pool
│   ├── cache.py                # Thread-safe TTL/LRU
│   ├── heal_error.py           # Autonomous error recovery
│   ├── viseme.py               # Unicode → mouth shapes
│   ├── echo.py                 # Calibrated echo cancellation guard
│   ├── hotkey.py               # PTT chord interceptor
│   ├── undo.py                 # Reversible action journal
│   ├── confirm.py              # UI confirmation gate
│   ├── audio_devices.py        # Host API enumeration
│   ├── path_guard.py           # Path validation + Heavenly Restriction
│   ├── registry.py             # Process-wide service registry (cross-module singletons)
│   ├── wake_word.py            # Offline openwakeword thread
│   ├── platform/               # Per-OS backends
│   ├── ui/themes/catalog.py    # Theme catalog (incl. grayscale)
│   ├── audio/
│   │   ├── gate.py             # Acoustic gating (GATE_TTS suppression)
│   │   └── wakeword_tiny.py    # Dual-phrase detector with refractory suppression
│   └── hud_video/              # In-HUD video surface package
│       ├── controller.py       # State machine: IDLE→RESOLVING→LOADING→PLAYING→PAUSED
│       ├── surface.py          # HudVideoSurface Qt widget (stack slot 2)
│       ├── resolve.py          # Resolver: YouTube / direct URL / local file
│       ├── intent.py           # Locus-phrase detection + transport command parser
│       └── backends/
│           ├── __init__.py     # BackendBase (plain class, no ABCMeta: QObject compat)
│           ├── local_url.py    # QMediaPlayer adapter (local + HTTP streams)
│           └── youtube.py      # yt-dlp VP9/H.264 stream extractor (AV1 excluded)
├── actions/                    # Self-describing operational tools
│   ├── spotify_control.py      # Spotify agent
│   ├── protocol_engine.py      # Macro playbook engine
│   ├── screen_find.py          # Local hybrid grounding
│   ├── computer_control.py     # OS automation, keys, mouse, screenshots
│   ├── screen_processor.py     # Multi-monitor + camera capture
│   ├── file_controller.py      # Guarded file ops
│   ├── file_processor.py       # PDF/DOCX/TXT analysis
│   ├── open_app.py             # OS-specific launcher
│   ├── computer_settings.py    # Volume, brightness, WiFi, power
│   ├── web_search.py           # Parallel multi-mode search
│   ├── intel_notes.py          # Mission notes
│   ├── proactive.py            # Context-aware check-ins
│   ├── background_monitor.py   # Daily topic watcher
│   ├── reminder.py             # OS-native scheduler
│   ├── system_monitor.py       # Watchdog + throttling
│   ├── dev_agent.py            # Autonomous code developer
│   ├── code_helper.py          # Code analysis + debug
│   ├── send_message.py         # WhatsApp + Telegram
│   ├── youtube_video.py        # YouTube search
│   ├── update_app_icon.py      # Insignia switcher
│   ├── update_daily_briefing.py# Briefing customizer
│   ├── game_updater.py         # Steam + Epic updater
│   ├── flight_finder.py        # Flight search
│   ├── gmail_manager.py        # Gmail digest
│   ├── weather_report.py       # Weather reports
│   ├── clipboard_history.py    # Session ring buffer
│   ├── network_tools.py        # Speedtest, IP, ping
│   ├── news_brief.py           # RSS/DDG digest, 15-min cache
│   ├── process_manager.py      # CPU hog detection
│   ├── quick_translate.py      # Gemini instant translation
│   ├── window_manager.py       # Win32 window snapping
│   └── hud_video.py            # In-HUD video player (locus gate + transport commands)
├── config/
│   ├── protocols.yaml          # Compound playbooks
│   ├── api_keys.json           # Credentials + settings
│   └── certs/                  # Self-signed SSL
├── models/
│   ├── alfred.onnx             # Fine-tuned OpenWakeWord acoustic model
│   ├── alfred.onnx.original    # Baseline model backup
│   ├── alfred_verifier.pkl     # Personal voice verifier (optional)
│   └── omniparser_v2_quant.onnx
├── tools/
│   ├── echo_bridge.py          # Echo Dot <-> ALFRED bridge
│   ├── start_alfred_echo.ps1   # One-command launcher (ALFRED + bridge)
│   ├── enroll_voice.py         # Voice profile enrollment CLI
│   ├── record_training_samples.py   # Multi-speaker dataset recorder and packager
│   ├── train_personal_verifier.py   # Personal voice verifier trainer
│   ├── wake_model_live_check.py     # Live microphone test and VU meter
│   ├── train_wakeword.py       # Baseline ONNX integrity verifier and downloader
│   ├── benchmark_latency_pipeline.py # End-to-end pipeline benchmark
│   └── profile_alfred_ui.py    # UI frame timing and rendering profiler
├── training/                   # Wake-word training, notebooks, community models
│   ├── train_alfred_colab.ipynb
│   ├── content.md              # Personalized Hey Siri research reference
│   ├── alfred.onnx             # Baseline training model
│   └── 1.onnx, 2.onnx, 3.onnx  # Community and fine-tuned wake models
├── plugins/
│   ├── _template.py
│   ├── calendar_sync.py
│   └── focus_protocol.py
├── dashboard/                  # Mobile remote
│   ├── server.py               # FastAPI + Uvicorn + WebSocket (/ws/audio)
│   ├── static/
│   │   ├── app.html            # Responsive phone app
│   │   └── login.html          # Login gateway
│   └── uploads/
├── memory/
│   ├── memory_manager.py       # O(N log N) persistence
│   ├── config_manager.py       # Settings management
│   ├── graph_manager.py        # Knowledge graph mutation
│   └── long_term.json          # Fact database
├── tests/                      # Unit + integration + benchmarks (incl. echo_bridge_selfcheck.py)
│   └── benchmarks/
├── logs/                       # Launcher logs
├── data/                       # focus_ledger.json, duck_state.json
└── graphify-out/               # GraphRAG knowledge graph
```

Two infrastructure notes:

- **`core/registry.py`** is a process-wide service dictionary that solves the `__main__` versus
  `import main` module-identity split in `python main.py` sessions. Any subsystem can
  `register("key", obj)` and `lookup("key")` without circular imports.
- **`BackendBase`** is a plain class with `NotImplementedError` stubs, because Qt's
  `pyqtWrapperType` and Python's `ABCMeta` can't share a metaclass hierarchy.

---

## Configuration reference and hotkeys

`config/api_keys.json` (placeholders shown; see [Settings](#settings) for the Mark X keys):

```json
{
    "assistant_name": "ALFRED",
    "user_name": "Master Wayne",
    "ui_color": "#e5a93b",
    "voice_name": "Charon",
    "wake_word_enabled": false,
    "push_to_talk_enabled": true,
    "llm_provider": "openrouter",
    "openrouter_api_key": "sk-or-v1-YOUR_OPENROUTER_KEY",
    "openrouter_model": "anthropic/claude-3.5-sonnet",
    "gemini_api_key": "YOUR_GEMINI_API_KEY",
    "llm_url": "http://localhost:11434",
    "llm_model": "llama3.2",
    "app_icon": "Icons/Classic Bat.png",
    "spotify_client_id": "YOUR_SPOTIFY_CLIENT_ID",
    "spotify_client_secret": "YOUR_SPOTIFY_CLIENT_SECRET",
    "spotify_redirect_uri": "http://127.0.0.1:8888/callback",
    "spotify_refresh_token": "YOUR_SPOTIFY_REFRESH_TOKEN",
    "spotify_market": "from_token"
}
```

In Mark X, `ui_color` defaults to `grayscale`; the `#e5a93b` value above is Mark IX's gold.

### Hotkeys

| Shortcut | Action |
|---|---|
| `Ctrl+Space` (hold) | Global push-to-talk (PC mic) |
| `F4` | Mic mute / unmute |
| `F11` | Toggle fullscreen HUD |
| `Escape` | Interrupt speech mid-utterance and re-arm the mic |

---

## Knowledge graph

<p align="center">
  <img src="Screenies/Graphify.png" alt="Graphify knowledge graph" width="85%">
</p>

The codebase is indexed as a persistent GraphRAG knowledge graph in `graphify-out/`. At the
time of the Mark IX build it held 5,436 nodes and 11,125 relationships across 283 communities.

- Interactive view: [`graphify-out/graph.html`](graphify-out/graph.html)
- Architecture report: [`graphify-out/GRAPH_REPORT.md`](graphify-out/GRAPH_REPORT.md)
- `memory/graph_manager.py` does real-time mutation, entity and relationship addition,
  exponential decay and 2-hop queries.

---

## Troubleshooting

### Echo

Run the bridge with `-v` for more detail.

| What you see | Likely cause |
|---|---|
| `Echo link: ... refused; again in 5 s` | The Dot is still starting, or isn't on the Wi-Fi. Check that `<echo-ip>` answers `ping` |
| `ALFRED: ... 4001` or `refused` | Pairing was lost: run the pairing step again with a new key |
| `ALFRED: ... Connect call failed` | ALFRED isn't running, or its dashboard is off. The Dot plays its error sound |
| `No answer after 12 s` | Gemini heard nothing it could answer. Speak right after the wake word |
| Answer plays on the PC instead | `pc_speaker` is not `false` in `config\api_keys.json` |
| `ALFRED: ... SSL` | No certificates: pair with `--alfred http://127.0.0.1:8000` |
| The Dot doesn't react to "Alfred" | The Dot's wake word engine is still Amazon's. Set it to Home Assistant on the hassmic page, see [Echo Dot setup](#echo-dot-setup) |

### Back to Home Assistant

To put the Dot back to ESPHome (Home Assistant), with the Dot on USB, on Linux or anywhere
with adb:

```
adb shell cp /data/local/hassmic/hassmic.conf.esphome /data/local/hassmic/hassmic.conf
adb reboot
```

### Frosted window shows no blur

Turn on Windows **Settings > Personalization > Colors > Transparency effects**, and set
`"ui_frosted": true`.

---

## Author and licence

- **Author**: Aditya Manoj
- **Project**: ALFRED Mark X (Version 10, Echo Dot edition), [github.com/AdityaManojA/ALFRED-MK-X](https://github.com/AdityaManojA/ALFRED-MK-X)
- **Mark IX**: [github.com/AdityaManojA/ALFRED-MK](https://github.com/AdityaManojA/ALFRED-MK)
- **Licence**: [CC BY-NC 4.0](LICENSE), as Mark IX
  ([summary](https://creativecommons.org/licenses/by-nc/4.0/)). Plus Jakarta Sans: SIL Open
  Font Licence (`assets/fonts/OFL.txt`).

More: [ECHO-BRIDGE-WINDOWS.md](ECHO-BRIDGE-WINDOWS.md) and [ECHO-BRIDGE-MAC.md](ECHO-BRIDGE-MAC.md)
for the bridge's details, [MARK_IX_README.md](MARK_IX_README.md) for the original Mark IX readme.

<p align="center">
  <a href="https://buymeacoffee.com/adityamanoj" target="_blank">
    <img src="https://cdn.buymeacoffee.com/buttons/v2/default-yellow.png" alt="Buy Me A Coffee" height="48">
  </a>
</p>
