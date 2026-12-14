# Run Alfred with the Echo on macOS

The Echo Dot 2 hears "Alfred", the bridge sends what you say to Alfred, and Alfred's
answer (Gemini Live) plays on the Echo. This is the macOS counterpart of
[ECHO-BRIDGE-WINDOWS.md](ECHO-BRIDGE-WINDOWS.md).

```
"Alfred, ..." → Echo (the Echo's IP, Wyoming port 16700) → tools/echo_bridge.py → Alfred /ws/audio → Gemini Live
                         Echo speaker ◄──────────────────── reply ◄─────────────────────┘
```

## Steps

**1. Set up once.** macOS's own `/usr/bin/python3` is 3.9, too old for Alfred. Install Python
3.12 (or 3.11) from [python.org](https://www.python.org/downloads/macos/) or with
`brew install python@3.12`, then from this folder in Terminal:

```bash
./run_macos.command --setup
```

It creates `.venv` in this folder and installs `requirements.txt`, including `faster-whisper`,
which the bridge uses to confirm that "Alfred" was said.

**2. Start Alfred.** In Terminal, `./run_macos.command`, or double-click `run_macos.command`
in Finder.

**3. Pair the bridge, once.** In Alfred, press **Remote Control** and note the 6-character key
under the QR code. In a second Terminal window:

```bash
.venv/bin/python tools/echo_bridge.py --alfred https://127.0.0.1:8000 --pair KEY
```

It should say `Paired with ALFRED`. The token is kept in `~/.alfred_echo_bridge.json`.

**4. Run the bridge** (leave this window open):

```bash
.venv/bin/python tools/echo_bridge.py --echo <echo-ip> --wake alfred --follow-up 7 --cut-in
```

You should see `Connected to the Echo` and `Echo says it is 'Echo Dot 2 2995d0'`.

**5. Talk:** "Alfred, what's the time in London?" The bridge window shows
`Wake word: listening` → `ALFRED answers` → `Reply played`. The Mac speakers stay quiet while
the Echo speaks.

## Both at once

```bash
./run_macos.command --echo <echo-ip>
```

This calls `tools/start_alfred_echo.sh`, which stops old copies and starts Alfred and the
bridge with their output in `logs/`.

To start both at every sign-in, add a LaunchAgent:

```bash
tools/start_alfred_echo.sh --echo <echo-ip> --install
```

This writes `~/Library/LaunchAgents/com.alfred.mark-x.plist`. Remove it with:

```bash
tools/start_alfred_echo.sh --uninstall
```

## macOS permissions

In **System Settings > Privacy & Security**:

| Permission | Why |
|---|---|
| Local Network | Terminal (and the Python it starts) must reach the Echo on the LAN. macOS 15 and later asks the first time |
| Microphone | Only if `pc_mic` is left on |
| Accessibility, Screen Recording | Screen and app control |

The macOS firewall may also ask to allow incoming connections for Python. Allow it: the
dashboard listens on port 8000.

## Media and the follow-up window

After a reply, the bridge skips the 7 s follow-up window while another app is playing sound
(Music, Spotify, a browser video). It detects this from `pmset -g assertions`, which lists
apps that make sound. Say "Alfred" to ask again.

## Settings

`pc_speaker: false` and `pc_mic: false` go in `config/api_keys.json`, as on Windows.

## If something is wrong

| What you see | Likely cause |
|---|---|
| `Echo link: ... refused; again in 5 s` | The Echo is still starting, or isn't on the Wi-Fi. Check that the Echo's IP answers `ping` |
| `No route to host` or `timed out` | Local Network permission is off for Terminal: allow it in System Settings |
| `ALFRED needs Python 3.11 or 3.12` | Run `./run_macos.command --setup` |
| `ALFRED: ... 4001` or `refused` | Pairing was lost: run step 3 again with a new key |
| `ALFRED: ... Connect call failed` | Alfred isn't running, or its dashboard is off. The Echo plays its error sound |
| `No answer after 12 s` | Gemini heard nothing it could answer. Speak right after the wake word |
| Answer plays on the Mac instead | `pc_speaker` is not `false` in `config/api_keys.json` |
| `ALFRED: ... SSL` | No certificates: use `--alfred http://127.0.0.1:8000` when pairing |

Run with `-v` for more detail. Logs from the launcher are in `logs/`.

## ALFRED in the Dock

```bash
tools/build_mac_app.sh
```

This builds `~/Applications/ALFRED.app`, with ALFRED's own icon (its pixel bat in chrome on black
glass, drawn by `tools/make_mac_icon.py`). Open it, then right-click its Dock icon and choose
**Options > Keep in Dock**. It runs this folder's code with its `.venv`, so code changes need no
rebuild; rebuild only if the folder moves. When the bridge is paired and the Echo's address is
known (`data/echo_address.txt`), the app starts the bridge too.

## Frosted windows

`"ui_frosted": true` in `config/api_keys.json` makes ALFRED's windows see-through glass on macOS
as on Windows. macOS draws the blur itself, so it costs ALFRED no CPU.
