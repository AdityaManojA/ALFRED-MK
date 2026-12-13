# Run Alfred with the Echo on Windows

The Echo Dot 2 hears "Alexa", the bridge sends what you say to Alfred, and Alfred's
answer (Gemini Live) plays on the Echo.

```
"Alexa, …" → Echo (192.168.68.58, Wyoming 16700) → tools\echo_bridge.py → Alfred /ws/audio → Gemini Live
                         Echo speaker ◄──────────────────── reply ◄─────────────────────┘
```

## Already done
- **The Echo** is in Wyoming mode (`PROTO=wyoming`). It answers as "Echo Dot 2 2995d0".
- **This folder** (`Projects\Alfred-Mark-VIII-echo-bridge`, branch `feat/echo-bridge`) is your
  last commit plus the bridge. Your `config\api_keys.json` and `config\certs\` are copied in.
  Git ignores both, so they won't be committed.
- **The bridge** passed 22 checks on Linux with a fake Echo and Alfred's real dashboard.

> This folder is a git worktree created on Linux, so `git` commands won't work in it from
> Windows. Python runs it fine. Your normal `Alfred-Mark-VIII` folder is untouched, including
> its unfinished revert and uncommitted changes.

## Steps
Use the Python you normally run Alfred with: it already has `websockets`, through google-genai.

**1. Start Alfred from this folder** (PowerShell):

```powershell
cd "<drive>:\D-backup\Projects\Alfred-Mark-VIII-echo-bridge"
python main.py
```

**2. Pair the bridge, once.** In Alfred, press **Remote Control** and note the 6-character key
under the QR code. In a second PowerShell window:

```powershell
cd "<drive>:\D-backup\Projects\Alfred-Mark-VIII-echo-bridge"
python tools\echo_bridge.py --alfred https://127.0.0.1:8000 --pair KEY
```

It should say `Paired with ALFRED`. The token is kept in `%USERPROFILE%\.alfred_echo_bridge.json`.

**3. Run the bridge** (leave this window open):

```powershell
python tools\echo_bridge.py --echo 192.168.68.58
```

You should see `Connected to the Echo` and `Echo says it is 'Echo Dot 2 2995d0'`.

**4. Talk:** "Alexa, what's the time in London?" The bridge window shows
`Wake word: listening` → `ALFRED answers` → `Reply played`. The PC speakers stay quiet while
the Echo speaks.

## If something is wrong
| What you see | Likely cause |
|---|---|
| `Echo link: ... refused; again in 5 s` | The Echo is still starting, or isn't on the Wi-Fi. Check that `192.168.68.58` answers `ping` |
| `ALFRED: ... 4001` or `refused` | Pairing was lost: run step 2 again with a new key |
| `ALFRED: ... Connect call failed` | Alfred isn't running, or its dashboard is off. The Echo plays its error sound |
| `No answer after 12 s` | Gemini heard nothing it could answer. Speak right after the wake word |
| Answer plays on the PC instead | You're running Alfred from the old folder, not this one |
| `ALFRED: ... SSL` | No certificates: use `--alfred http://127.0.0.1:8000` when pairing |

Run with `-v` for more detail.

## Put the Echo back to ESPHome (Home Assistant)
With the Echo on USB, on Linux or anywhere with adb:

```
adb shell cp /data/local/hassmic/hassmic.conf.esphome /data/local/hassmic/hassmic.conf
adb reboot
```

## Not done yet
- Nothing is committed. Once it works, commit on branch `feat/echo-bridge` from Linux, or from
  your normal folder after merging.
- Your uncommitted changes in `Alfred-Mark-VIII\main.py` touch the same spot (`turn_complete`),
  so the patch needs a small hand merge there. It's 14 lines in `main.py` and the
  `/ws/audio` section of `dashboard\server.py`.

## Fixed on Windows (2026-12-12), tested live with the Echo
The first live run reached Gemini but got no answer. Gemini's proactive audio ignores
"Alexa, ..." as not meant for ALFRED, and the Echo streams until told to stop, so the turn
never ended. Changes:
- `tools\echo_bridge.py` (`_pump_mic`): drops the Echo's ~1 s wake-word buffer, sends nothing
  until the question starts, finds its end by level (0.8 s quiet, 10 s cap), stops the
  Echo's mic and sends `{"type": "end_of_speech"}`.
- `dashboard\server.py` (`/ws/audio`): accepts that text frame and queues `{"end": True}`.
- `main.py`: `_send_realtime` sends `audio_stream_end` on it; `_echo_end_of_speech` asks Gemini
  to answer if it hasn't started within 1.5 s; `_relay_phone_audio` keeps the PC mic off while
  the Echo is connected (otherwise the PC mic hears the Echo's reply and answers it).
  `_model_active_at` is stamped in the receive loop.
These are in addition to the 14 lines above, so the hand merge covers them too.

## Also changed on 2026-12-12 (token use and theme)
- `main.py`: PC mic silence gate (`MIC_SPEECH_LEVEL`, `MIC_HANGOVER_S`, `MIC_PREROLL_CHUNKS`):
  audio goes to Gemini only from ~0.5 s before speech to 1.2 s after, then `audio_stream_end`.
  Before, an always-awake Alfred streamed silence nonstop (~25 tokens/s, ~90k/hour).
- `main.py` `_describe_tools`: the prompt's capability list is tool names only; descriptions
  already reach Gemini in the tool declarations (system prompt ~6.5k -> ~4.5k tokens).
- `main.py`: the startup briefing is retried once if the Live preview model drops the new
  session (`1007 Precondition check failed`, intermittent, server side).
- `core\ui\themes\catalog.py`: new `GRAYSCALE` theme. `config\api_keys.json` `ui_color` is now
  `grayscale` (was `#8e9bff`; backup `api_keys.json.bak-theme`). Pick another theme in the
  app's theme picker to go back.
- `ui.py`: while that theme is on, stylesheets with hardcoded colours are grayed as they are
  set (reds kept for errors), and the globe's emblem image is grayed.
- `tests\echo_bridge_selfcheck.py`: self-check for the bridge's question detection.
- `main.py` voice breaks: the event loop stalls 200-500 ms every few seconds while ALFRED
  speaks (another thread holding the GIL), and the speaker was fed straight from that loop
  with only an 80 ms device buffer. `_play_audio` now hands audio to a `speaker-writer`
  thread with up to `SPEAKER_LEAD_BATCHES` queued; `interrupt()` drains that queue too.
- `main.py`: `go_to_sleep` is refused while a /ws/audio client (the Echo) is connected:
  Gemini took "Alexa, ..." for a sleep request, and only a voice at the PC can wake ALFRED.
- `tools\echo_bridge.py --follow-up 7`: after a reply, listen 7 s for another question
  without "Alexa". Needs the Echo's hassmic run with `-D` (duplex): without it the Echo
  closes its mic when a reply starts (probed 2026-12-12: no mic audio during or after a reply),
  so the option only delays the end of each reply. To turn `-D` on (Echo on USB):
  `adb shell "sed -i 's/^ARGS=\"/ARGS=\"-D /' /data/local/hassmic/hassmic.conf"`, then `adb reboot`.
- `main.py` `_run_gc_manager`: the startup memory trim (a ~250 ms full GC) no longer runs
  while ALFRED speaks, and is followed by `gc.freeze()` so later full GCs are shorter.

## "Alfred" as the Echo's wake word, PC mic off (2026-12-12)
ALFRED kept answering "Alexa" on its own: the word reached Gemini through the PC mic, and
"Alexa" alone is something Gemini answers. Both changes are opt-in; defaults are unchanged.
- `config\api_keys.json` `"pc_mic": false` (set in this install): ALFRED ignores the PC mic,
  wake word included. Remove the key to get it back.
- `tools\echo_bridge.py --wake alfred`: the bridge runs ALFRED's own wake word engine
  (`core\wake_word.py`, no speaker check) on the Echo's stream. Needs the Echo's wake word
  engine set to Home Assistant, so the Echo streams all the time:
  1. Open `http://192.168.68.58:28931/`, press **Ask the Echo**, then the Echo's action button
     (the one with the dot) within a minute.
  2. **Wake word › Engine › Wake word engine**: pick **Home Assistant**. The Echo restarts its
     voice satellite for a few seconds.
  Then "Alfred, ..." works, and "Alexa" no longer wakes the Echo. Pick Amazon's engine again
  to go back to "Alexa". Costs: the Echo's mic streams to the PC all the time (~256 kbit/s on
  the LAN), and "Alexa, stop" is gone.
- Bridge, other fixes: the wait for a reply now runs a full 20 s from the end of the question
  (it ended at once before: "No answer after 0 s"); a short sound then a pause is held back as
  the wake word's tail; a reply that starts while you still talk is dropped.
- Each wake candidate must also be heard as "Alfred" by Whisper (`SaidAlfred` in place of the
  speaker check): the model's threshold, tuned loose for the PC mic, woke the Echo on its own
  replies. The Echo starts its next wake stream during a reply; the bridge listens to it once
  the request ends.
- Switched on this Echo 2026-12-12 and tested live: "Alfred, what is the capital of Japan?" and
  "Alfred, what is two plus two?" answered on the Echo, "Alexa, ..." ignored, no false wakes.
- `--follow-up 7` with `--wake alfred`: for 7 s after a reply has played, speech at 4x the
  room's level for 0.4 s starts the next question, no "Alfred" needed. No `-D` needed: the
  Echo's wake stream already runs after a reply. Tested live: "And what about Spain?" after a
  reply was answered; a quiet window started nothing.
- `main.py`: with the PC mic off nothing went to Gemini between requests, and it closed the
  session every ~2 min ("client inactivity", 10 in 30 min, 4 lost the conversation). Now
  0.1 s of silence goes every `KEEPALIVE_S` (60 s) while the PC mic is off.
- Run: `python -u tools\echo_bridge.py --echo 192.168.68.58 --wake alfred --follow-up 7`

## Auto start, no consoles (2026-12-12)
- Task Scheduler task **ALFRED with Echo** runs `tools\start_alfred_echo.ps1` 30 s after you
  sign in (no time limit). Run it by hand: `Start-ScheduledTask -TaskName "ALFRED with Echo"`.
  Remove it: `Unregister-ScheduledTask -TaskName "ALFRED with Echo"`.
- ALFRED runs under `pythonw` (no console window to close by mistake), the bridge hidden. Only
  ALFRED's own windows show. Logs: `logs\`.
- ALFRED no longer loads its own wake word engine (~1 GB of models) while `"pc_mic": false`.
- `ui.py`: on Windows the minimized overlay (`MinimizedHudOverlay`) and the globe orb
  (`BatGlobeOrb`) are tool windows: no taskbar button or Alt-Tab entry of their own, so ALFRED
  shows as one taskbar entry whether full or minimized. Linux keeps real windows (compositors
  hide tool windows there).
- Bridge: a wake candidate within 1.5 s of a rejected one is not checked again (the model flags
  one sentence 2-3 times); no huggingface.co check at start (`HF_HUB_OFFLINE`).

## Frosted glass window (2026-12-12, `"ui_frosted": true`)
- Off unless `config\api_keys.json` has `"ui_frosted": true` (on in this install). Applies to
  the main window and the minimized dock (`_frost_window` in `ui.py`).
- Windows' acrylic "blur behind" (`SetWindowCompositionAttribute`, accent 4), not the documented
  system backdrop: that one goes flat grey whenever the window is not focused, and the dock never
  is. ALFRED paints a 45 % tint of its background over the blur (dock: 45 % of its panel colour,
  with Windows 11 rounded corners). Set again after every show (Qt's show resets it).
- The globe canvas paints the tint itself (composition mode Source): left unpainted, Windows
  showed that area solid even though Qt reported it transparent.
- Search/news, quiz and side panels and the input bar are frosted too, with a heavier tint
  than the window for reading (`MainWindow._bg_css(alpha, col, solid)`).
- `WA_TranslucentBackground` is set first thing in `MainWindow.__init__`, before
  `set_app_icon` creates the native window. Set later, the surface has no alpha channel
  (`alphaBufferSize -1`), Qt never clears old pixels, and every repaint blends over the last:
  ghost text, darkening blocks behind labels, a stale globe in the news panel (2026-12-13).
- The content panel renders search text as HTML (`_content_html`): links show as their domain
  and open on click, `**` is dropped, relative `/go/v1/...` DDG redirects are left out (and
  `web_search` no longer sends them to Gemini). `main.py` had ~120 lines of "â€”" mojibake,
  including the panel title and prompt text; repaired.
- Needs Windows' **Settings > Personalization > Colors > Transparency effects** on (turned on
  2026-12-13). With it off the window just shows its tint, no blur.
- Cost: ALFRED ~30 % of one core with the main window open, against ~25.5 % before. The blur
  itself is drawn by Windows on the GPU. Minimized it pauses as before. Audio code untouched.

## Memory, and one launcher (2026-12-12)
Start both with `powershell -ExecutionPolicy Bypass -File tools\start_alfred_echo.ps1`: it stops
old copies, starts ALFRED with its console minimized and the bridge with no window, logs in `logs\`.
Commit (private bytes) measured before -> after:
- Bridge 1,544 -> 364 MB. Two causes: OpenBLAS/OpenMP reserving buffers per core (~450 MB; now
  one thread each), and Whisper's Intel MKL backend reserving ~720 MB on load (`CT2_USE_MKL=0`:
  ~150 MB, 0.1 s slower per check, same transcripts). Both are set at the top of `echo_bridge.py`.
- ALFRED 401 -> 345 MB (one math thread, set by the launcher only). ALFRED's voice path uses
  numpy's FFT, which does not use those threads; the speaker code is unchanged.
RAM actually in use (private working set) was already small: ALFRED ~30-50 MB, bridge ~100 MB.
- Bridge CPU: the detector also ran Whisper on every burst of speech in the room (~8 a minute,
  ~1.3 cores; ALFRED's system monitor called it a runaway Python process). Off for the Echo:
  only the model's candidates are checked. Measured after: bridge ~16 % of one core, RAM 26 MB.

## Quiet by default (this branch)

ALFRED speaks only when asked, and only on the Echo. Settings in `config/api_keys.json`; all default to off:

| Key | When `true` |
|---|---|
| `pc_speaker` | ALFRED's voice also plays on the PC speakers (default `true` upstream; set `false` here) |
| `morning_brief_enabled` | A briefing at every launch |
| `proactive_checkins` | Unprompted check-ins after a silence |
| `system_alerts` | Spoken CPU/RAM alerts (asking "how's the system?" still works, and includes ALFRED's own use) |
| `wellbeing_remarks` | Remarks on the hour, "get some rest", and the like |
| `suppress_other_media` | Pause other apps' media while ALFRED's own player runs |

Other apps' volume is lowered only while ALFRED speaks, and put back after. If ALFRED is killed
mid-sentence, the volumes are saved in `data/duck_state.json` and restored at the next start.
After a reply, the 7 s follow-up is skipped while another app plays sound (say "Alfred" instead),
and a follow-up that held no speech gets no answer. Closing ALFRED says no goodbye, and the TRON
background score is gone.
