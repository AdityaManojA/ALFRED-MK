# Installing Alfred Mark XII

## Install a release

From the first published release on, one line installs Alfred without Rust or a checkout:

```bash
curl -fsSL https://github.com/AdityaManojA/ALFRED-MK/releases/latest/download/install.sh | bash    # macOS, Linux
```
```powershell
irm https://github.com/AdityaManojA/ALFRED-MK/releases/latest/download/install.ps1 | iex     # Windows
```

It fetches the archive for the computer and `SHA256SUMS`, installs nothing when the sum is wrong, and replaces
only an earlier Alfred. The sum finds a damaged download; it comes from the same place as the archive.

| System | Goes to | Limits |
|---|---|---|
| macOS 13.4 or later, Apple silicon | `~/Applications/Alfred.app` | Signed ad hoc: macOS asks for the permissions again after each update (section 8) |
| macOS, Intel | the same | No wake word and no voice profile: there is no onnxruntime for it. Use a shortcut or the window |
| Linux, x86_64 | `~/.local/share/alfred`, `~/.local/bin/alfred`, the application menu | Less testing; made for Kubuntu 26.10 (see below) |
| Windows 10 (version 2004) or later, x86_64 | `%LOCALAPPDATA%\Programs\Alfred`, Start menu | Less testing. Not there: camera, video inside the window (it opens in the browser), work inside browser pages and apps, marks and cards on the screen, orb and capsule |

Settings and memory go to `~/.alfred/data`. An app that was built from a checkout keeps using the checkout's
data. In a checkout `scripts/install.sh --release` does the same as the line above.

**Kubuntu** (Plasma on Wayland): run the install line in Konsole, then start **Alfred** from the application
menu. `~/.local/bin/alfred` starts the same program; the short `alfred` works in a terminal from the next login on.
Starting him while he runs shows his window. The menu entry is `~/.local/share/applications/alfred.desktop`.
The first time he presses a key or clicks in another app, Plasma asks whether he may control the computer: allow it.
Keys, windows, the clipboard, brightness and screenshots work through Plasma itself; `xdotool`, `wmctrl`,
`wl-clipboard`, `brightnessctl` and `grim` are not needed.

**Publishing a release:** set `version` in `Cargo.toml`, then push the tag `v<version>`. The workflow
`release` builds the four archives with `scripts/package_release.sh` and attaches them with their sums.
A version with a dash, such as `1.2.0-beta.1`, becomes a pre-release, which the line above never fetches.

## 1. What you need

- **macOS 13.4 or later** for the app (the onnxruntime library needs it). Windows and Linux have a release too, or build from source (section 3), with less testing.
- **Rust, stable** (edition 2024, so Rust 1.85 or newer). Install it from [rustup.rs](https://rustup.rs).
  Homebrew's `brew install rust` also works.
- **Xcode Command Line Tools** for `codesign` and `plutil`: run `xcode-select --install` once.
  On Windows instead: the [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/) with
  "Desktop development with C++".
- A **Gemini API key** from [Google AI Studio](https://aistudio.google.com/apikey).
- A microphone and speakers.

Optional programs, used only by some tools: `yt-dlp` (video), `ffmpeg` (media files) and the
Claude Code CLI, `claude` on your PATH (`ask_claude`, `dev_agent`).

## 2. Build and install the app (macOS)

```bash
cd /path/to/Alfred-Rust
scripts/install.sh                     # builds ~/Applications/Alfred.app
```

`scripts/install.sh` checks that `cargo` exists, then runs `scripts/make_macos_app.sh`, which:

1. runs `cargo build --release -p alfred`;
2. writes `Alfred.app` in a temporary folder next to the destination, then moves it into place;
3. signs it, and checks the signature.

Options:

- `scripts/install.sh /Applications` (or any folder) puts the app there. The default is `~/Applications`.
- `scripts/make_macos_app.sh` on its own writes `dist/Alfred.app` in the checkout.
- `scripts/make_macos_app.sh --dry-run` prints the steps and writes nothing.
- `scripts/make_macos_app.sh --help` shows the options.
- An existing `Alfred.app` is replaced only if its bundle id is `com.alfred.mark-xii` or
  `com.alfred.mark-xi`. Any other app with that name is refused; choose another folder.
- `ALFRED_SIGN_ID="Apple Development: Your Name (TEAMID)"` signs with that identity and the
  hardened runtime. Without it the app is signed ad hoc (see section 7).

Drag `Alfred.app` to the Dock to keep it there.

## 3. Build and run from the checkout

```bash
cargo run -p alfred                    # development build, runs the app
cargo run --release -p alfred          # release build
```

On Ubuntu or Debian, install the build libraries first:

```bash
sudo apt-get install libasound2-dev libssl-dev pkg-config
```

A build from the checkout adds no entry to the application menu.

At run time Linux uses programs of the desktop, such as `pactl` (volume) and `notify-send` (notifications); Kubuntu
has both. On Wayland `wmctrl`, `xdotool` and `xclip` do not help: they reach X11 windows only. When a tool needs a
program that is missing, Alfred names it.

Without the app bundle, macOS credits the permissions to the program that started Alfred
(Terminal, iTerm, or your IDE). With the app, they belong to `Alfred`.

## 4. First start

The first start opens a guide: your name, your folders, the Gemini key, the permissions, a first try and four
questions. The key is stored in `config/api_keys.json` in the data folder (section 6). Alfred makes no
connection until a key is saved. The folders and the key can be skipped. The guide goes on where it was after a
restart; Settings > Setup shows what is left, opens each step and runs the guide again.

To keep the settings and memory of an older install in the **app**, open Settings, choose
**Change folder** beside **Data folder**, pick the old checkout and restart Alfred.

When you run from a checkout that has no `config/api_keys.json` yet, a sibling folder named
`Alfred-Mark-*` that has one is found on its own, or you can point Alfred at it:

```bash
ALFRED_ROOT=/path/to/old/checkout cargo run -p alfred
```

## 5. macOS permissions

macOS asks for each permission the first time a feature needs it. If you answered No, switch it on
in System Settings. Alfred's **Permissions** panel (Settings > Permissions, or say "check your
permissions") tests each one and has a button to the right page of System Settings. The panel also opens
by itself when a request fails for a permission. Beside System Settings a small card says what to do; for
Accessibility and Screen Recording you can drag Alfred's icon from it onto the list. Only Screen Recording needs Alfred to be quit and opened again.

**Why a switch can be on and still not work.** macOS ties a permission to the signature of the app, not to
its name. An ad hoc signed build has a new signature every time, so the old entry stays in System
Settings, switched on, but belongs to a build that is gone. A build signed with a certificate keeps its
permissions, because the signature names the certificate (section 8).

**What Repair does.** It runs `tccutil reset <that permission> com.alfred.mark-xii`: macOS forgets its entry
for Alfred, for that one permission and no other app. The switch goes off. Alfred asks again, and you turn it on
once more. Both Automation rows share one entry, so repairing one asks again for every app Alfred controls.

| Permission | System Settings path | Needed for | Without it |
|---|---|---|---|
| **Microphone** | Privacy & Security > Microphone | Hearing you and the wake word | Alfred cannot hear; typing still works |
| **Camera** | Privacy & Security > Camera | "Look through the camera" | Camera requests are refused |
| **Accessibility** | Privacy & Security > Accessibility | Typing, clicking and shortcuts in other apps; moving windows; Alfred's shortcuts with the right Command key | Those actions fail with a sentence saying so |
| **Automation** | Privacy & Security > Automation | Controlling the browser, Music, Spotify, System Events and Finder through Apple Events | The matching tool says it is not allowed |
| **Screen & System Audio Recording** | Privacy & Security > Screen & System Audio Recording | Reading the screen | Screen requests fail |
| **Local Network** | Privacy & Security > Local Network | The phone link | Pairing a phone fails |

In System Settings, open **Privacy & Security** in the sidebar and choose the item in the list.
Allow `Alfred` (or your terminal, when you run from the checkout).

## 6. Where your data lives

The data folder is the first of these that applies:

1. the folder in the `ALFRED_ROOT` environment variable;
2. the folder in `~/.alfred/root.json`, if that folder exists;
3. the folder in `data_root.txt` inside the app bundle (written by the packaging script: the checkout), or beside
   `alfred.exe` on Windows (written by `install.ps1`: `%USERPROFILE%\.alfred\data`) and beside `alfred` on Linux
   (written by `install.sh`: `~/.alfred/data`);
4. the checkout, if it has `config/api_keys.json`;
5. a sibling `Alfred-Mark-*` folder with `config/api_keys.json`, preferring one with `memory/long_term.json`;
6. otherwise the checkout, or `~/.alfred/data` when the code sits inside an app bundle.

Never the current working directory.

| What | Where (in the data folder) |
|---|---|
| Settings and the Gemini key | `config/api_keys.json` (secrets: never share this file) |
| Long-term memory | `memory/long_term.json` |
| Playlist and routines | `config/music_playlist.json`, `config/protocols.yaml` |
| Reminders, watchlist, window state | `data/` |
| Everyday stores | `~/.alfred/*.json` |
| Voice profiles | `~/.alfred/voice_profiles/` |
| Logs | `~/.alfred/logs/alfred.log` |
| Conversation log: what you and Alfred said, and each tool call | `~/.alfred/logs/chat.log` |

Every write is atomic: a temporary file, then a rename. A file that cannot be read is set aside
instead of being overwritten.

## 7. Start at login

Turn on **start at login** in Alfred's Settings. Alfred registers itself with macOS; on Linux
it writes `~/.config/autostart/alfred.desktop`. Turn it off in the same place to remove it.

## 8. Updating

A release on Windows or Linux: choose Quit in the menu of the tray icon, run the install line again and start
Alfred. If the old one still runs, starting Alfred only shows the old one. From a checkout on macOS:

```bash
cd /path/to/Alfred-Rust
git pull
scripts/install.sh
```

The app reads your data from this checkout unless you chose another folder, so do not move or delete
it (rebuild after moving it). Your data folder is not touched by an update. The app is replaced in place in its folder.

The script signs with the identity named `Alfred Local Signing` when your Keychain has one, and stops if the
signature does not name the certificate. Without an identity it signs ad hoc and warns: every rebuild then
loses the permissions in section 5. To create the identity once, open Keychain Access, choose
**Certificate Assistant > Create a Certificate**, and enter the name `Alfred Local Signing`, identity type
**Self Signed Root** and certificate type **Code Signing**. To use another identity:

```bash
ALFRED_SIGN_ID="Apple Development: Your Name (TEAMID)" scripts/install.sh
```

## 9. Troubleshooting

- **Check the build and the setup.** `alfred --check` builds everything without a window, microphone
  or connection, runs the models once, and prints a PASS/FAIL table (exit code 1 when something
  failed). `alfred --tools` prints the tool names. For the app:

  ```bash
  ~/Applications/Alfred.app/Contents/MacOS/Alfred --check
  ```

  On Windows, in PowerShell (`| Out-Host` makes it wait for the table):

  ```powershell
  & "$env:LOCALAPPDATA\Programs\Alfred\alfred.exe" --check | Out-Host
  ```

  On Linux: `~/.local/bin/alfred --check`. From the checkout: `cargo run -p alfred -- --check`.
- **Windows, Linux: Alfred seems to be gone.** Closing the window hides him in the tray, perhaps behind the arrow
  beside the clock. Starting him again from the Start menu or the application menu brings the window back.
- **Read the log.** `~/.alfred/logs/alfred.log` holds what Alfred did and what went wrong. Settings
  whose names contain `key`, `secret`, `token` or `password` are never written to it. For browser_task,
  app_task and delegate_task it has every step. `~/.alfred/logs/chat.log` has the conversation and the tool calls.
  Only you can read these files; delete them whenever you like.
- **Try one browser job from the shell.** `alfred --browser-task "GOAL" --tab current` prints every
  step; `alfred --help` lists the options.
- **See where Alfred would point.** `alfred --point "Export"` rings it in the app in front and prints what
  it chose, where, and what else fits.
- **Test how the voice model reacts to sentences.** `alfred --drill --smoke` asks it 25 test sentences as text,
  for a made-up user, and runs no tool; it uses your Gemini quota. It prints the command that scores the
  answers. `alfred --drill` asks all 138, in about 30 minutes.
- **See the marks Alfred draws on the screen.** `alfred --overlay-demo` shows each kind, every card
  and every control of a card once, then the orb and the job panel, then what moves and game mode, then molecules and 3D models, in about 85 seconds (`ALFRED_DEMO=orb` or `ALFRED_DEMO=motion`: only the orb, or only the motion and game mode, 20 seconds; `ALFRED_DEMO=models`: only the molecules and models, 8 seconds). Settings > "Show what Alfred is doing on screen" turns them off.
- **Game mode does not start.** It is off until you turn it on in Settings > Window. The game has to fill the
  display; if macOS does not list the app as a game, add its name to "Also games".
- **See the capsule at the notch.** `alfred --notch-demo` shows each of its states in about 12 seconds.
- **Test drawing on the screen.** `alfred --screen-mode` goes from a drawn line to the question in a few
  seconds, without your mouse and keyboard; `alfred --help` has its arguments.
- **Alfred will not change a file in the notes folder.** That is on purpose: he only reads there, except in the
  research area that you create or choose in Settings > Data. Settings >
  Data > Clear notes folder ends it.
- **Alfred does not connect.** Check the key in Settings, and that the computer is online.
- **Alfred cannot hear you.** Check Microphone in the Permissions panel (section 5) and the microphone chosen in
  Settings.
- **An action says it is not allowed.** The Permissions panel opens on the row to fix. If its switch is already
  on, press **Repair** (section 5).
- **`cargo` not found.** Install Rust from [rustup.rs](https://rustup.rs) and open a new terminal.
- **`codesign` or `plutil` not found.** Run `xcode-select --install`.
- **"Refusing to replace"**: the folder already holds an app that is not Alfred. Choose another folder.
