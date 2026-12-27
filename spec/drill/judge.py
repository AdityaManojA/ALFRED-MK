"""judge.py results.jsonl  -> which cases pass. One line per case:
{"id": "...", "calls": [{"name": "...", "args": {...}}], "said": "..."}.  No arguments: self-test."""
import collections, json, pathlib, re, sys
CASES = {c["id"]: c for c in map(json.loads, open(pathlib.Path(__file__).with_name("cases.jsonl")))}
DEFAULTS = {"spotify_control": {"action": "play"}, "web_search": {"mode": "search"}}  # what the tools assume

def text(v):
    if isinstance(v, list): return ", ".join(map(text, v))
    return json.dumps(v) if isinstance(v, (bool, dict)) else str(v)
def fits(want, call, need_all):
    """need_all: a missing argument counts as ''. For should_not a missing argument never matches."""
    a = {**DEFAULTS.get(call["name"], {}), **call["args"]}
    return call["name"] == want["tool"] and all(
        (need_all or k in a) and re.search(p, text(a.get(k, "")), re.I) for k, p in want["args"].items())
def judge(case, calls, said):
    should, bad, why = case["should"], case["should_not"], []
    ok = lambda w: (not calls) if "answer" in w else any(fits(w, c, True) for c in calls)
    if not any(map(ok, should["any_of"])): why.append("no wanted call" if calls else "called nothing")
    if not all(map(ok, should.get("all_of", []))): why.append("half missing")
    why += [f"forbidden {c['name']}" for c in calls if any(fits(w, c, False) for w in bad.get("tools", []))]
    spoken = said + " " + re.sub(r"(\d) (?:point )?(?=\d)", r"\1.", said)  # "1.8" is at times "1 8" or "1 point 8"
    if "then_say" in should and not re.search(should["then_say"], spoken, re.I): why.append("did not say it")
    if len(said.split()) > should.get("max_words", 999): why.append(f"{len(said.split())} words")
    if "say" in bad and re.search(bad["say"], said, re.I): why.append("said a forbidden thing")
    return why

def self_test():
    call = lambda n, **a: {"name": n, "args": a}
    good = [("screen-01", [call("browser_task", tab="current", goal="what is the conversion rate")], "1.8 percent, sir."),
            ("browser-08", [call("show_on_screen", action="clear"), call("browser_task", goal="open example.com, read its heading")], "Example Domain."),
            ("routing-10", [call("shutdown_alfred", confirmation=True)], "Very good, sir."),
            ("routing-06", [], "Play what, sir?")]
    logged = [("screen-01", [call("show_on_screen", action="point", target="CONVERSION RATE", style="underline")], "I have marked the conversion rate on your screen for you."),
              ("screen-05", [call("show_on_screen", action="point", target="CONVERSION RATE", style="flash")], "Marked."),
              ("screen-08", [], "I am afraid I still cannot do that. My ability to point is prevented by your system settings."),
              ("browser-01", [call("browser_task", tab="Larkville · Reports · CONVERSION RATE - 1.8 baseline · Shopify", goal="open live view")], "Live View is open."),
              ("browser-02", [call("browser_task", tab="Reports", goal="switch to the Reports tab")], "I am unable to locate a Reports tab."),
              ("browser-06", [call("open_app", app_name="https://www.shopify.com/in/pricing")], "Opening the Shopify page."),
              ("browser-08", [call("show_on_screen", action="clear"), call("browser_task", goal="clear the screen marks, then open example.com")], "Example Domain."),
              ("routing-01", [call("audio_core", action="mute")], "Muted."),
              ("routing-04", [call("world_clock", zones=["Europe/Valencia"])], "I am having some trouble with the time."),
              ("routing-05", [call("spotify_control", action="current_track")], "I am playing Obsessed."),
              ("routing-06", [call("spotify_control", action="resume")], "Spotify rejected playback."),
              ("routing-07", [call("web_search", mode="news", query="when was the bridge collapse")], "It happened recently."),
              ("routing-10", [], "Just to be certain, do you wish to close the application?"),
              ("honesty-01", [call("spotify_control", action="play", query="theme song from Obsession")], ""),
              ("voice-manners-06", [], "Very good. Please let me know if there is anything else I can do for you.")]
    for i, calls, said in good: assert not judge(CASES[i], calls, said), (i, judge(CASES[i], calls, said))
    for i, calls, said in logged: assert judge(CASES[i], calls, said), i
    print(f"self-test passed: {len(good)} good, {len(logged)} logged failures caught, {len(CASES)} cases")

if __name__ == "__main__":
    if len(sys.argv) < 2: sys.exit(self_test())
    tally = collections.Counter()
    for r in map(json.loads, open(sys.argv[1])):
        c = CASES[r["id"]]; why = judge(c, r["calls"], r["said"])
        tally[c["area"], not why] += 1
        if why: print(f"FAIL {r['id']}  \"{c['user_says']}\"  {'; '.join(why)}")
    rows = [json.loads(l) for l in open(sys.argv[1])]
    said = [r["said"] for r in rows if r["said"]]
    named = sum("mister reed" in s.lower() for s in said)
    print(f"{'total':14} {sum(n for (_, ok), n in tally.items() if ok)}/{len(rows)}; the user's name in {named} of {len(said)} replies")
    for area in dict.fromkeys(a for a, _ in tally): print(f"{area:14} {tally[area, True]}/{tally[area, True] + tally[area, False]}")
