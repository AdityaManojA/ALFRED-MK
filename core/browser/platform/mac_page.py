"""
core/browser/platform/mac_page.py — read and drive the page in the user's own Safari or
Chrome-family browser on macOS, with their logins, through AppleScript's JavaScript bridge.

Each browser needs "Allow JavaScript from Apple Events" turned on once:
Safari: Develop menu (Settings > Advanced > Show features for web developers);
Chrome, Brave, Edge: View > Developer.
"""
from __future__ import annotations

import json
import subprocess
import time

# app name -> how its AppleScript runs JavaScript in the front tab
_JS_VERB = {
    "Safari": 'do JavaScript (item 1 of argv) in current tab of front window',
    "Google Chrome": 'execute active tab of front window javascript (item 1 of argv)',
    "Brave Browser": 'execute active tab of front window javascript (item 1 of argv)',
    "Microsoft Edge": 'execute active tab of front window javascript (item 1 of argv)',
}
_NAMES = {"safari": "Safari", "chrome": "Google Chrome", "google chrome": "Google Chrome",
          "brave": "Brave Browser", "brave browser": "Brave Browser",
          "edge": "Microsoft Edge", "microsoft edge": "Microsoft Edge"}
_BUNDLES = {"com.apple.Safari": "Safari", "com.google.Chrome": "Google Chrome",
            "com.brave.Browser": "Brave Browser", "com.microsoft.edgemac": "Microsoft Edge"}

ALLOW_HINT = {
    "Safari": "In Safari: Settings > Advanced > tick 'Show features for web developers', "
              "then Develop menu > 'Allow JavaScript from Apple Events'.",
}
_CHROMIUM_HINT = "In {app}: View menu > Developer > 'Allow JavaScript from Apple Events'."


class PageError(RuntimeError):
    pass


def _osa(lines: list[str], *argv: str, timeout: float = 15) -> str:
    cmd = ["osascript"]
    for ln in lines:
        cmd += ["-e", ln]
    res = subprocess.run(cmd + ["--", *argv], capture_output=True, text=True, encoding="utf-8",
                         errors="replace", timeout=timeout)   # the Dock app runs without a UTF-8 locale
    if res.returncode != 0:
        raise PageError(res.stderr.strip() or "osascript failed")
    return res.stdout.strip()


def _running(app: str) -> bool:
    try:
        return _osa([f'return application "{app}" is running']) == "true"
    except Exception:
        return False


def default_browser() -> str | None:
    """The app macOS opens web links with (System Settings > Desktop & Dock > Default web
    browser), if it is one this module can drive."""
    import plistlib
    try:
        raw = subprocess.run(["defaults", "export",
                              "com.apple.LaunchServices/com.apple.launchservices.secure", "-"],
                             capture_output=True, timeout=5).stdout
        for h in plistlib.loads(raw).get("LSHandlers", []):
            if h.get("LSHandlerURLScheme") in ("https", "http"):
                want = h.get("LSHandlerRoleAll", "").lower()     # stored lower-case: com.brave.browser
                return next((app for b, app in _BUNDLES.items() if b.lower() == want), None)
    except Exception:
        pass
    return None         # never set: macOS uses Safari


def pick_browser(name: str | None = None) -> str:
    """The app to drive: the one the user named, else their default browser (Safari when
    none is set). Raises PageError for a browser that cannot be driven this way."""
    if name:
        app = _NAMES.get(name.lower().strip())
        if not app:
            raise PageError(f"I can drive Safari, Chrome, Brave or Edge, not {name}.")
        return app
    return default_browser() or "Safari"


def run_js(app: str, js: str) -> str:
    """Run `js` in the front tab of `app`; returns what it returns, as text."""
    if not _running(app):
        subprocess.run(["open", "-a", app], timeout=10)
        time.sleep(2)
    try:
        return _osa(["on run argv",
                     f'tell application "{app}"',
                     'if (count of windows) is 0 then make new window',
                     f"return {_JS_VERB[app]}",
                     "end tell", "end run"], js)
    except PageError as e:
        msg = str(e)
        if "JavaScript" in msg and ("Apple Events" in msg or "turned off" in msg or "allow" in msg.lower()):
            raise PageError("JavaScript from Apple Events is off. "
                            + ALLOW_HINT.get(app, _CHROMIUM_HINT.format(app=app))) from None
        if "-1743" in msg or "not authorized" in msg.lower():
            raise PageError(f"macOS has not allowed ALFRED to control {app}: System Settings > "
                            "Privacy & Security > Automation.") from None
        raise


def wait_ready(app: str, timeout: float = 12) -> None:
    end = time.monotonic() + timeout
    time.sleep(0.4)
    while time.monotonic() < end:
        try:
            if run_js(app, "document.readyState") == "complete":
                time.sleep(0.4)       # late scripts often draw the page after "complete"
                return
        except PageError:
            pass
        time.sleep(0.4)


# Numbers every visible control (data-alfred) so a step can name one; returns page state as JSON
_SNAPSHOT_JS = r"""(()=>{
const q='a[href],button,input:not([type=hidden]),textarea,select,summary,[role=button],[role=link],[role=tab],[role=menuitem],[role=option],[role=checkbox],[role=combobox],[role=searchbox],[contenteditable=true],[onclick]';
const vis=e=>{const r=e.getBoundingClientRect(),s=getComputedStyle(e);return r.width>1&&r.height>1&&s.visibility!=='hidden'&&s.display!=='none'};
const inView=e=>{const r=e.getBoundingClientRect();return r.bottom>0&&r.top<innerHeight};
document.querySelectorAll('[data-alfred]').forEach(e=>e.removeAttribute('data-alfred'));
let els=[...document.querySelectorAll(q)].filter(vis);
els=els.filter(inView).concat(els.filter(e=>!inView(e))).slice(0,180);
const lab=e=>(e.getAttribute('aria-label')||e.innerText||e.value||e.placeholder||e.title||e.alt||e.name||'').trim().replace(/\s+/g,' ').slice(0,90);
const out=els.map((e,i)=>{e.setAttribute('data-alfred',i);const t=e.tagName.toLowerCase();
 return i+' '+t+(e.type&&t==='input'?'['+e.type+']':'')+' "'+lab(e)+'"'+(e.href?' -> '+e.href.slice(0,90):'')});
return JSON.stringify({url:location.href,title:document.title,
 text:(document.body?document.body.innerText:'').replace(/\n{2,}/g,'\n').slice(0,3500),controls:out});
})()"""


def snapshot(app: str) -> dict:
    raw = run_js(app, _SNAPSHOT_JS)
    try:
        return json.loads(raw)
    except ValueError:
        raise PageError(f"could not read the page: {raw[:120]}") from None


def _el(ref) -> str:
    """JS expression for a control: a snapshot number, a CSS selector, or visible text."""
    s = json.dumps(str(ref))
    return (f"(()=>{{const r={s};let e=/^\\d+$/.test(r)?document.querySelector('[data-alfred=\"'+r+'\"]'):null;"
            "if(!e){try{e=document.querySelector(r)}catch(_){}}"
            "if(!e){const l=r.toLowerCase(),c=[...document.querySelectorAll('a,button,input,textarea,select,"
            "[role],label,summary,[onclick]')].filter(x=>x.offsetParent!==null);"
            "const t=x=>(x.getAttribute('aria-label')||x.innerText||x.value||x.placeholder||x.title||'')"
            ".trim().toLowerCase();e=c.find(x=>t(x)===l)||c.find(x=>t(x).includes(l));}"
            "return e})()")


def click(app: str, ref) -> str:
    out = run_js(app, f"(()=>{{const e={_el(ref)};if(!e)return 'none';e.scrollIntoView({{block:'center'}});"
                      "e.focus();e.click();return (e.innerText||e.value||e.getAttribute('aria-label')||e.tagName)"
                      ".trim().slice(0,60)})()")
    if out == "none":
        raise PageError(f"nothing on the page matches {ref!r}")
    wait_ready(app)
    return f"Clicked '{out}'"


def type_text(app: str, ref, text: str, submit: bool = False) -> str:
    """Fill a field the way a person would (React and co. see the change); `submit` sends its form."""
    target = _el(ref) if ref not in (None, "") else \
        "(document.activeElement&&document.activeElement!==document.body?document.activeElement:" \
        "document.querySelector('input[type=search],input[type=text],input:not([type]),textarea'))"
    out = run_js(app, f"""(()=>{{const e={target};if(!e)return 'none';const v={json.dumps(text)};
e.scrollIntoView({{block:'center'}});e.focus();
if(e.isContentEditable){{e.textContent=v}}else{{const d=Object.getOwnPropertyDescriptor(Object.getPrototypeOf(e),'value');
d&&d.set?d.set.call(e,v):(e.value=v)}}
e.dispatchEvent(new Event('input',{{bubbles:true}}));e.dispatchEvent(new Event('change',{{bubbles:true}}));
if({'true' if submit else 'false'}){{if(e.form){{e.form.requestSubmit?e.form.requestSubmit():e.form.submit()}}
else{{for(const t of ['keydown','keypress','keyup'])e.dispatchEvent(new KeyboardEvent(t,{{key:'Enter',code:'Enter',keyCode:13,which:13,bubbles:true}}))}}}}
return 'ok'}})()""")
    if out == "none":
        raise PageError(f"no field matches {ref!r}")
    if submit:
        wait_ready(app)
    return f"Typed '{text[:40]}'" + (" and submitted" if submit else "")


def goto(app: str, url: str) -> str:
    if "://" not in url:
        url = "https://" + url
    try:
        before = run_js(app, "location.href")
    except PageError:
        before = ""
    if not _running(app):
        subprocess.run(["open", "-a", app, url], timeout=10)
    else:       # AppleScript, not JavaScript: works on an empty tab too
        tab = "current tab" if app == "Safari" else "active tab"
        _osa(["on run argv", f'tell application "{app}"',
              "if (count of windows) is 0 then make new window",
              f"set URL of {tab} of front window to (item 1 of argv)", "end tell", "end run"], url)
    end = time.monotonic() + 6      # the old page still says "complete" until the new one starts
    while time.monotonic() < end:
        try:
            if run_js(app, "location.href") != before:
                break
        except PageError:
            pass
        time.sleep(0.3)
    wait_ready(app)
    return f"Opened {url}"


def new_tab(app: str) -> str:
    """A fresh tab in the user's browser, opened if need be, so a job never takes over the
    tab they were using."""
    if not _running(app):
        subprocess.run(["open", "-a", app], timeout=10)
        time.sleep(2)
    make = ("set current tab of front window to (make new tab at end of tabs of front window)"
            if app == "Safari" else "make new tab at end of tabs of front window")
    _osa([f'tell application "{app}"', "activate",
          "if (count of windows) is 0 then make new window", make, "end tell"])
    time.sleep(0.5)
    return f"Opened a new tab in {app}"


def scroll(app: str, direction: str = "down") -> str:
    run_js(app, f"window.scrollBy(0,{'-' if direction == 'up' else ''}innerHeight*0.8);'ok'")
    time.sleep(0.4)
    return f"Scrolled {direction}"


def history(app: str, how: str) -> str:
    js = {"back": "history.back()", "forward": "history.forward()", "reload": "location.reload()"}[how]
    run_js(app, js + ";'ok'")
    wait_ready(app)
    return {"back": "Went back", "forward": "Went forward", "reload": "Reloaded"}[how]


def press(app: str, key: str) -> str:
    """A real key press (pages ignore keys sent from JavaScript). Brings the browser forward;
    needs the Accessibility permission."""
    codes = {"enter": 36, "return": 36, "tab": 48, "escape": 53, "esc": 53, "space": 49,
             "down": 125, "up": 126, "left": 123, "right": 124, "pagedown": 121, "pageup": 116}
    k = key.lower().strip()
    stroke = f"key code {codes[k]}" if k in codes else f"keystroke {json.dumps(key)}"
    _osa([f'tell application "{app}" to activate', "delay 0.2",
          f'tell application "System Events" to {stroke}'])
    time.sleep(0.5)
    return f"Pressed {key}"
