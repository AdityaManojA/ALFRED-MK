# Installing Alfred Mark XI

## 1. What you need

- **Python 3.12.** macOS's own `/usr/bin/python3` is too old: install 3.12 from
  [python.org](https://www.python.org/downloads/) or with `brew install python@3.12`.
- A **Gemini API key** from [Google AI Studio](https://aistudio.google.com/apikey).
- A microphone and speakers.

## 2. Install

### The short way

```bash
python3.12 scripts/install.py
```

This creates `.venv` in the repo, installs everything in `requirements.txt` and downloads
the shared wake word models. It is safe to run again. Options: `--no-venv` installs into
the Python that runs the script; `--no-models` skips the download.

On macOS, double-clicking `scripts/run_macos.command` does the same on its first run and
then starts Alfred. `scripts/run_macos.command --setup` reinstalls the packages only.

### By hand

```bash
python3.12 -m venv .venv
source .venv/bin/activate                 # Windows: .venv\Scripts\activate
pip install --upgrade pip

grep -v '^openwakeword' requirements.txt > /tmp/alfred-requirements.txt
pip install -r /tmp/alfred-requirements.txt
pip install --no-deps "openwakeword>=0.6.0"
pip install tqdm scipy scikit-learn
python -c "import openwakeword.utils as u; u.download_models()"
```

Why the detour: `openwakeword` declares a dependency on `tflite-runtime`, which has no
build for Python 3.12, so a plain `pip install -r requirements.txt` can fail. Alfred runs
the ONNX models, so the package is installed without its dependencies and the three it
really needs (`tqdm`, `scipy`, `scikit-learn`) are added by hand. `requirements.txt`
itself is not changed.

On Windows without `grep`, open `requirements.txt`, copy it without the `openwakeword`
line to another file, and install from that; or just use `scripts/install.py`.

### Linux system packages

```bash
sudo apt-get install libportaudio2 pulseaudio-utils libnotify-bin wmctrl xdotool
```

`pactl` (volume), `notify-send` (notifications), `wmctrl` and `xdotool` (windows) and
`nmcli` (Wi-Fi) are used when present. Optional: `brightnessctl` for screen brightness.
Without one of them, the matching request is answered with "That needs ..., which is not
installed" and everything else works.

## 3. Run

```bash
.venv/bin/python -m alfred                # Windows: .venv\Scripts\python -m alfred
```

The first start shows the setup panel: paste the Gemini key, enter your name, save. The key
is stored in `config/api_keys.json` in the data folder (see
[Where your data lives](../README.md#where-your-data-lives)). Alfred does not connect
until a key is saved.

To reuse the settings and memory of an older install, either leave the old checkout next to
this one (a sibling folder named `Alfred-Mark-*` is found on its own) or point Alfred at
it:

```bash
ALFRED_ROOT=/path/to/old/checkout .venv/bin/python -m alfred
```

## 4. macOS permissions

macOS asks for each of these the first time it is needed. If you answered No, switch it on
in **System Settings > Privacy & Security**. A permission belongs to the app that started
Alfred: Terminal if you ran the command there, `Alfred` if you use the app from section 5.

| Permission | Needed for | Without it |
|---|---|---|
| **Microphone** | Hearing you, the wake word | Alfred cannot hear; typing still works |
| **Camera** | "Look through the camera" | Camera requests are refused |
| **Accessibility** | Typing, clicking and shortcuts in other apps; moving windows; the global hotkey | Those actions fail with a sentence saying so |
| **Automation** | Controlling the browser, Music, Spotify, System Events and Finder through Apple Events | The matching tool says it is not allowed |

Also asked for when you use the feature: **Screen Recording** (reading the screen) and
**Local Network** (the phone link). After changing a permission, quit and restart Alfred.

## 5. macOS app for the Dock

```bash
.venv/bin/python scripts/make_macos_app.py            # builds ~/Applications/Alfred.app
```

The bundle is a small launcher for this checkout, not a copy: code changes need no rebuild.
Rebuild it only if you move the folder. Its `Info.plist` carries the usage descriptions for
the microphone, camera, local network and Apple Events, so the permission prompts name
Alfred. Output of a Dock launch is kept in `~/.alfred/logs/launch.log`.

## 6. Start at login

Switch it on in Settings. Alfred registers himself with the operating system (on Windows
the `Run` registry key, on Linux an entry in `~/.config/autostart`).

## 7. Running the tests

```bash
.venv/bin/python -m pip install pytest pytest-asyncio
QT_QPA_PLATFORM=offscreen .venv/bin/python -m pytest -q
```

No microphone, speaker, display or network is used.

## 8. Trouble

- **`CERTIFICATE_VERIFY_FAILED`** on macOS: python.org's Python trusts no certificates
  until its "Install Certificates" step. `scripts/run_macos.command` works around it; when
  starting by hand run that step once, or
  `export SSL_CERT_FILE="$(python -c 'import certifi; print(certifi.where())')"`.
- **No sound or the wrong microphone**: pick the devices in Settings.
- **Something broke**: `~/.alfred/logs/alfred.log` and `~/.alfred/crashes.log`. Run with
  `ALFRED_DEBUG=1` to see the log in the terminal.
