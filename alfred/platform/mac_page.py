"""Read and drive the page in the user's own Safari or Chrome-family browser on macOS, with
their logins, through AppleScript's JavaScript bridge.

Each browser needs "Allow JavaScript from Apple Events" turned on once:
Safari: Develop menu (Settings > Advanced > Show features for web developers);
Chrome, Brave, Edge: View > Developer.

JavaScript, addresses and typed text travel as osascript arguments, never inside the script.
The only text put into a script is an app name from the fixed table below. Every wait is an
AppleScript `delay` inside the one call, so nothing here sleeps in Python.
"""
from __future__ import annotations

import json
import re
from urllib.parse import urlparse

from alfred import AlfredError, proc

_APPS = ("Safari", "Google Chrome", "Brave Browser", "Microsoft Edge")
_NAMES = {"safari": "Safari", "chrome": "Google Chrome", "google chrome": "Google Chrome",
          "brave": "Brave Browser", "brave browser": "Brave Browser",
          "edge": "Microsoft Edge", "microsoft edge": "Microsoft Edge"}
_BUNDLES = {"com.apple.safari": "Safari", "com.google.chrome": "Google Chrome",
            "com.brave.browser": "Brave Browser", "com.microsoft.edgemac": "Microsoft Edge"}
_SAFARI_HINT = ("In Safari: Settings > Advanced > tick 'Show features for web developers', "
                "then Develop menu > 'Allow JavaScript from Apple Events'.")
_CHROMIUM_HINT = "In {app}: View menu > Developer > 'Allow JavaScript from Apple Events'."
_KEY_CODES = {"enter": 36, "return": 36, "tab": 48, "escape": 53, "esc": 53, "space": 49,
              "down": 125, "up": 126, "left": 123, "right": 124, "pagedown": 121, "pageup": 116}
_TLD = r"\.(com|org|net|io|co|ai|app|edu|gov|in|me|dev|xyz|so)$"


class PageError(AlfredError):
    """Speakable. needs_user marks a setting or step only the user can do."""
    def __init__(self, text: str, *, needs_user: bool = False) -> None:
        super().__init__(text)
        self.needs_user = needs_user


def _osa(app: str, script: str, *argv: str, timeout: float = 15.0) -> str:
    res = proc.osascript(script, *argv, timeout=timeout)
    if res.ok:
        return res.out.strip()
    msg = res.err.strip() or "osascript failed"
    low = msg.lower()
    if "javascript" in low and ("apple events" in low or "turned off" in low or "allow" in low):
        raise PageError("JavaScript from Apple Events is off. " + (
            _SAFARI_HINT if app == "Safari" else _CHROMIUM_HINT.format(app=app)), needs_user=True)
    if "-1743" in msg or "not authorized" in low:
        raise PageError(f"macOS has not allowed Alfred to control {app}. Allow it in System "
                        "Settings > Privacy & Security > Automation.", needs_user=True)
    if "not allowed to send keystrokes" in low or "assistive access" in low:
        raise PageError("macOS has not given Alfred Accessibility access, which key presses "
                        "need. Allow it in System Settings > Privacy & Security > "
                        "Accessibility.", needs_user=True)
    if res.code == 124:
        raise PageError(f"{app} did not answer in time.")
    raise PageError(msg)


def _tell(app: str, body: str, *argv: str, timeout: float = 15.0) -> str:
    if app not in _APPS:        # the name goes into the script: fixed table only
        raise PageError(f"I can drive Safari, Chrome, Brave or Edge, not {app}.")
    return _osa(app, f'on run argv\ntell application "{app}"\n{body}\nend tell\nend run',
                *argv, timeout=timeout)


def _js(app: str, n: int = 1) -> str:
    """AppleScript expression that runs argv item n as JavaScript in the front tab."""
    if app == "Safari":
        return f"do JavaScript (item {n} of argv) in current tab of front window"
    return f"execute active tab of front window javascript (item {n} of argv)"


def _wait(app: str, n: int, seconds: float = 12.0) -> str:
    """AppleScript lines that wait until argv item n (document.readyState) says complete."""
    return (f"repeat {max(1, int(seconds / 0.15))} times\ntry\n"
            f'if ({_js(app, n)}) is "complete" then exit repeat\nend try\ndelay 0.15\n'
            "end repeat\ndelay 0.25")    # late scripts often draw the page after "complete"


def default_browser() -> str | None:
    """The app macOS opens web links with, if it is one this module can drive."""
    import plistlib
    raw = proc.run(["defaults", "export",
                    "com.apple.LaunchServices/com.apple.launchservices.secure", "-"],
                   timeout=5, binary=True).out
    try:
        handlers = plistlib.loads(raw if isinstance(raw, bytes) else raw.encode("utf-8"))
        for h in handlers.get("LSHandlers", []):
            if h.get("LSHandlerURLScheme") in ("https", "http"):
                return _BUNDLES.get(str(h.get("LSHandlerRoleAll", "")).lower())
    except Exception:       # no such domain, or not a plist: the default was never changed
        pass
    return None


def pick_browser(name: str | None = None) -> str:
    """The app to drive: the one the user named, else their default browser (Safari when
    none is set). Raises PageError for a browser that cannot be driven this way."""
    if name and name.strip():
        app = _NAMES.get(name.lower().strip())
        if not app:
            raise PageError(f"I can drive Safari, Chrome, Brave or Edge, not {name}.")
        return app
    return default_browser() or "Safari"


def run_js(app: str, js: str, *, wait: bool = False, settle: float = 0.0) -> str:
    """Run `js` in the front tab of `app` (started if need be); returns what it returns, as
    text. `wait` then waits for the page to finish loading, `settle` just pauses."""
    body = f"if (count of windows) is 0 then make new window\nset r to {_js(app)}\n"
    if wait:
        body += "delay 0.3\n" + _wait(app, 2) + "\n"
    elif settle:
        body += f"delay {settle}\n"
    return _tell(app, body + "return r", js, "document.readyState",
                 timeout=40.0 if wait else 15.0)


def wait_ready(app: str, timeout: float = 12.0) -> None:
    _tell(app, _wait(app, 1, timeout), "document.readyState", timeout=timeout * 2 + 5)


# Numbers every visible control (data-alfred) so a step can name one; returns page state as JSON
_SNAPSHOT_JS = r"""(()=>{
const q='a[href],button,input:not([type=hidden]),textarea,select,summary,[role=button],[role=link],[role=tab],[role=menuitem],[role=option],[role=checkbox],[role=combobox],[role=searchbox],[contenteditable=true],[onclick]';
const vis=e=>{const r=e.getBoundingClientRect(),s=getComputedStyle(e);return r.width>1&&r.height>1&&s.visibility!=='hidden'&&s.display!=='none'};
const inView=e=>{const r=e.getBoundingClientRect();return r.bottom>0&&r.top<innerHeight};
document.querySelectorAll('[data-alfred]').forEach(e=>e.removeAttribute('data-alfred'));
let els=[...document.querySelectorAll(q)].filter(vis);
els=els.filter(inView).concat(els.filter(e=>!inView(e))).slice(0,180);
const lab=e=>(e.getAttribute('aria-label')||e.innerText||(e.type==='password'?'':e.value)||e.placeholder||e.title||e.alt||e.name||'').trim().replace(/\s+/g,' ').slice(0,90);
const out=els.map((e,i)=>{e.setAttribute('data-alfred',i);const t=e.tagName.toLowerCase();
 return i+' '+t+(e.type&&t==='input'?'['+e.type+']':'')+' "'+lab(e)+'"'+(e.href?' -> '+e.href.slice(0,90):'')});
return JSON.stringify({url:location.href,title:document.title,
 text:(document.body?document.body.innerText:'').replace(/\n{2,}/g,'\n').slice(0,3500),controls:out});
})()"""  # noqa: E501


def snapshot(app: str) -> dict:
    """{"url", "title", "text" (first 3,500 characters), "controls": ['<n> <tag> "label"']}."""
    raw = run_js(app, _SNAPSHOT_JS)
    try:
        snap = json.loads(raw)
    except ValueError:
        snap = None
    if not isinstance(snap, dict):
        raise PageError(f"I could not read the page: {raw[:120]}")
    return snap


def _el(ref: object) -> str:
    """JS expression for a control: a snapshot number, a CSS selector, or visible text."""
    s = json.dumps(str(ref))
    return (f"(()=>{{const r={s};let e=/^\\d+$/.test(r)?"
            "document.querySelector('[data-alfred=\"'+r+'\"]'):null;"
            "if(!e){try{e=document.querySelector(r)}catch(_){}}"
            "if(!e){const l=r.toLowerCase(),c=[...document.querySelectorAll('a,button,input,"
            "textarea,select,[role],label,summary,[onclick]')].filter(x=>x.offsetParent!==null);"
            "const t=x=>(x.getAttribute('aria-label')||x.innerText||x.value||x.placeholder||"
            "x.title||'').trim().toLowerCase();"
            "e=c.find(x=>t(x)===l)||(/^\\d+$/.test(r)?null:c.find(x=>t(x).includes(l)));}"
            "return e})()")


def click(app: str, ref: object) -> str:
    out = run_js(app, f"(()=>{{const e={_el(ref)};if(!e)return 'none';"
                      "e.scrollIntoView({block:'center'});e.focus();e.click();"
                      "return (e.innerText||(e.type==='password'?'':e.value)||"
                      "e.getAttribute('aria-label')||e.tagName)"
                      ".trim().slice(0,60)})()", wait=True)
    if out == "none":
        raise PageError(f"Nothing on the page matches {ref!r}.")
    return f"Clicked '{out}'"


def type_text(app: str, ref: object, text: str, submit: bool = False) -> str:
    """Fill a field the way a person would (React and co. see the change); `submit` sends its
    form. Password fields are refused: only the user types those."""
    target = _el(ref) if ref not in (None, "") else (
        "(document.activeElement&&document.activeElement!==document.body?document.activeElement:"
        "document.querySelector('input[type=search],input[type=text],input:not([type]),textarea'))")
    js = f"""(()=>{{const e={target};if(!e)return 'none';if(e.type==='password')return 'password';
const v={json.dumps(text)};e.scrollIntoView({{block:'center'}});e.focus();
if(e.isContentEditable){{e.textContent=v}}else{{const d=Object.getOwnPropertyDescriptor(Object.getPrototypeOf(e),'value');
d&&d.set?d.set.call(e,v):(e.value=v)}}
e.dispatchEvent(new Event('input',{{bubbles:true}}));e.dispatchEvent(new Event('change',{{bubbles:true}}));
if({'true' if submit else 'false'}){{if(e.form){{e.form.requestSubmit?e.form.requestSubmit():e.form.submit()}}
else{{for(const t of ['keydown','keypress','keyup'])e.dispatchEvent(new KeyboardEvent(t,{{key:'Enter',code:'Enter',keyCode:13,which:13,bubbles:true}}))}}}}
return 'ok'}})()"""  # noqa: E501
    out = run_js(app, js, wait=submit)
    if out == "password":
        raise PageError("That is a password field. Please type the password yourself.",
                        needs_user=True)
    if out == "none":
        raise PageError(f"No field matches {ref!r}.")
    return f"Typed '{text[:40]}'" + (" and submitted" if submit else "")


def goto(app: str, url: str) -> str:
    url = url.strip()
    if "://" not in url:
        url = "https://" + url
    if urlparse(url).scheme not in ("http", "https"):
        raise PageError("I only open web addresses.")
    tab = "current tab" if app == "Safari" else "active tab"
    # AppleScript sets the address (works on an empty tab too); the old page still says
    # "complete" until the new one starts, so wait for the address to change first
    _tell(app, "activate\nif (count of windows) is 0 then make new window\n"
               f'set oldHref to ""\ntry\nset oldHref to {_js(app, 2)}\nend try\n'
               f"set URL of {tab} of front window to (item 1 of argv)\n"
               f"repeat 40 times\ntry\nif ({_js(app, 2)}) is not oldHref then exit repeat\n"
               "end try\ndelay 0.15\nend repeat\n" + _wait(app, 3),
          url, "location.href", "document.readyState", timeout=45.0)
    return f"Opened {url}"


def new_tab(app: str) -> str:
    """A fresh tab in the user's browser, opened if need be, so a job never takes over the
    tab they were using."""
    make = ("set current tab of front window to (make new tab at end of tabs of front window)"
            if app == "Safari" else "make new tab at end of tabs of front window")
    _tell(app, f"activate\nif (count of windows) is 0 then\nmake new window\nelse\n{make}\n"
               "end if\ndelay 0.2")
    return f"Opened a new tab in {app}"


def scroll(app: str, direction: str = "down") -> str:
    up = str(direction).lower().strip() == "up"
    run_js(app, f"window.scrollBy(0,{'-' if up else ''}innerHeight*0.8);'ok'", settle=0.4)
    return f"Scrolled {'up' if up else 'down'}"


def history(app: str, how: str) -> str:
    js = {"back": "history.back()", "forward": "history.forward()",
          "reload": "location.reload()"}[how]
    run_js(app, js + ";'ok'", wait=True)
    return {"back": "Went back", "forward": "Went forward", "reload": "Reloaded"}[how]


def _stroke(app: str, stroke: str, *argv: str) -> None:
    """A real key press through System Events, with the browser in front."""
    if app not in _APPS:
        raise PageError(f"I can drive Safari, Chrome, Brave or Edge, not {app}.")
    _osa(app, f'on run argv\ntell application "{app}" to activate\ndelay 0.2\n'
              f'tell application "System Events" to {stroke}\ndelay 0.3\nend run', *argv)


def press(app: str, key: str) -> str:
    """A real key press (pages ignore keys sent from JavaScript). Brings the browser forward;
    needs the Accessibility permission."""
    code = _KEY_CODES.get(key.lower().strip())
    if code is not None:
        _stroke(app, f"key code {code}")
    elif len(key) == 1:         # one key, not a way to type text past type_text's checks
        _stroke(app, "keystroke (item 1 of argv)", key)
    else:
        raise PageError(f"I do not know the key {key[:20]!r}.")
    return f"Pressed {key}"


def tab_candidates(query: str) -> list[str]:
    """What a spoken tab name may match: as said, its host, and both without the ending."""
    raw = query.strip().lower()
    host = urlparse(raw if "://" in raw else "http://" + raw).netloc.removeprefix("www.")
    bare = re.sub(r"^https?://(www\.)?", "", raw).rstrip("/")
    out: list[str] = []
    for cand in (raw, host, re.sub(_TLD, "", host), bare, re.sub(_TLD, "", bare)):
        if len(cand) >= 2 and cand not in out:
            out.append(cand)
    return out


def close_tab(app: str, query: str = "") -> str:
    """Close the front tab, or the first tab whose title or address contains `query`. Never
    closes some other tab when nothing matches."""
    tab = "current tab" if app == "Safari" else "active tab"
    if not query.strip():
        _tell(app, f"close {tab} of front window")
        return "Closed the tab"
    title = "name" if app == "Safari" else "title"
    out = _tell(app, "repeat with cand in argv\nset c to cand as text\n"
                     "repeat with w in windows\nrepeat with t in tabs of w\n"
                     f"if ({title} of t contains c) or (URL of t contains c) then\n"
                     f'set n to {title} of t\nclose t\nreturn "closed " & n\nend if\n'
                     'end repeat\nend repeat\nend repeat\nreturn "none"',
                *tab_candidates(query))
    if not out.startswith("closed"):
        raise PageError(f"No open tab in {app} matches {query}.")
    return f"Closed the tab '{out[7:67]}'"


def switch_tab(app: str, direction: str = "next") -> str:
    prev = str(direction).lower().strip() in ("prev", "previous", "back", "left")
    _stroke(app, f'keystroke "{"[" if prev else "]"}" using {{command down, shift down}}')
    return f"Switched to the {'previous' if prev else 'next'} tab"


def reopen_tab(app: str) -> str:
    _stroke(app, 'keystroke "t" using {command down, shift down}')
    return "Reopened the last closed tab"


def close_window(app: str) -> str:
    _tell(app, "close front window")
    return f"Closed the {app} window"
