# ALFRED Mark X: Echo Dot edition

ALFRED is a voice assistant for the Windows desktop, built on Gemini Live. Mark X makes an
**Amazon Echo Dot (2nd gen)** its microphone and speaker. Say "Alfred, ..." anywhere in the
room: the Dot hears you, ALFRED answers through the Dot's speaker, and the PC stays silent.

Mark X is the Echo build. Mark IX is the desktop build, for anyone without an Echo:
[ALFRED-MK](https://github.com/AdityaManojA/ALFRED-MK). Its readme, covering every tool ALFRED
has, is kept here as [MARK_IX_README.md](MARK_IX_README.md).

```
"Alfred, ..." → Echo Dot (hassmic, Wyoming) → tools/echo_bridge.py → ALFRED → Gemini Live
                    Echo speaker ◄──────────────── reply ◄────────────────────┘
```

## What's new in Mark X

**Echo Dot connectivity**
- `tools/echo_bridge.py` links the Dot and ALFRED over your LAN. The Dot streams its mic to the
  bridge, and the bridge plays ALFRED's replies on the Dot.
- "Alfred" is the wake word. The bridge runs ALFRED's own wake word model on the Dot's audio,
  then has Whisper check that the word really was "Alfred", so the Dot doesn't wake on TV,
  music or its own replies.
- Follow-up questions: for 7 s after a reply you can just keep talking, no wake word. This is
  skipped while another app plays sound, so music doesn't trigger it.
- Typed questions are answered on the Dot too.
- If the Dot is muted or unplugged mid-question, ALFRED drops that question instead of
  answering a fragment later.
- The PC mic is never opened while the Dot is the microphone (`"pc_mic": false`). The mic
  button reads **PC mic off**. ALFRED only hears you through the Dot, or when you type.
- The bridge reconnects by itself when the Dot restarts or drops off the Wi-Fi.

**Ask Claude by voice**
- "Alfred, ask Claude to ..." hands the request to [Claude Code](https://claude.com/claude-code)
  (`claude -p`) on your own Claude subscription, never the paid API, and reads Claude's
  answer out. Follow-ups continue the same Claude conversation. A request takes 10 to 60 s.
- Claude only uses the tools you allow (`claude_allowed_tools`, see the settings below), so a
  misheard command can't send mail or run commands.

**Quiet by default**
- No startup briefing, check-ins, CPU/RAM alerts or "get some rest" remarks, and no goodbye
  on close. ALFRED speaks when asked.
- After it does what you asked, ALFRED confirms in one sentence and stops.
- Other apps' volume dips only while ALFRED speaks, and is put back even if ALFRED is killed
  mid-sentence. Your music is never paused or muted.
- "How's the system?" reports ALFRED's own CPU and RAM use.

**Desktop**
- Grayscale frosted glass window, one taskbar entry, rounded controls, and Plus Jakarta Sans
  throughout (bundled in `assets/fonts`, OFL licence).
- One launcher starts ALFRED and the bridge with no console windows, and can run at sign-in.
- Lighter: the bridge uses about 125 MB of RAM and 16 % of one core; ALFRED about 60 MB.

## What you need
- Windows 10 or 11 and Python 3.12.
- A Gemini API key (ALFRED's voice runs on Gemini Live).
- An Echo Dot 2nd gen running [hassmic](https://github.com/jeffc/hassmic) in Wyoming mode
  (`PROTO=wyoming`), on the same network as the PC. This means replacing the Dot's Amazon
  software; follow the hassmic project's instructions for your Dot.
- Optional: [Claude Code](https://claude.com/claude-code), signed in with a Claude Pro, Max,
  Team or Enterprise plan, for "ask Claude".

## Set up

1. Install and start ALFRED once, to enter your Gemini key:

   ```powershell
   pip install -r requirements.txt
   python main.py
   ```

2. Pair the bridge, once. In ALFRED press **Remote Control** and note the 6-character key, then:

   ```powershell
   python tools\echo_bridge.py --alfred https://127.0.0.1:8000 --pair KEY
   ```

   It says `Paired with ALFRED`.

3. On the Dot's hassmic page (`http://<echo-ip>:28931/`), set **Wake word › Engine** to
   **Home Assistant**, so the Dot streams to the bridge and ALFRED does the wake word.

4. Make the Dot ALFRED's only mic and speaker. In `config\api_keys.json` add:

   ```json
   "pc_mic": false,
   "pc_speaker": false
   ```

5. Start both, from now on with one command:

   ```powershell
   powershell -ExecutionPolicy Bypass -File tools\start_alfred_echo.ps1 -Echo <echo-ip>
   ```

   Logs go to `logs\`. To start at sign-in, point a Task Scheduler task at the same command.

Then say: "Alfred, what's the time in London?"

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
| `claude_allowed_tools` | read and web only | Tools Claude may use, e.g. `["Read", "WebSearch", "mcp__gmail__*"]` |
| `claude_workdir` | your home folder | Folder Claude works in |
| `claude_model` | Claude Code's default | e.g. `"sonnet"` |

## More
- [ECHO-BRIDGE-WINDOWS.md](ECHO-BRIDGE-WINDOWS.md): how the bridge works, troubleshooting,
  and putting the Dot back to Home Assistant.
- [MARK_IX_README.md](MARK_IX_README.md): everything else ALFRED can do.

## Licence
[CC BY-NC 4.0](LICENSE), as Mark IX. Plus Jakarta Sans: SIL Open Font Licence
(`assets/fonts/OFL.txt`).
