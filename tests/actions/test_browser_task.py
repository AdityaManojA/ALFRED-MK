"""browser_task: steps run one after another in a new tab until done, and stop for the user."""
from unittest.mock import MagicMock

import pytest

import actions.browser_task as bt
from core.browser.platform import mac_page


@pytest.fixture
def page(monkeypatch):
    monkeypatch.setattr(bt.sys, "platform", "darwin")
    calls = []
    monkeypatch.setattr(mac_page, "pick_browser", lambda b=None: "Safari")
    monkeypatch.setattr(mac_page, "new_tab", lambda app: calls.append("new_tab"))
    monkeypatch.setattr(mac_page, "snapshot", lambda app: {"url": "u", "title": "t", "text": "", "controls": []})
    monkeypatch.setattr(mac_page, "goto", lambda app, url: calls.append(("goto", url)) or "ok")
    monkeypatch.setattr(mac_page, "click", lambda app, ref: calls.append(("click", ref)) or "ok")
    return calls


def _plan(monkeypatch, steps):
    from core import gemini
    it = iter(steps)
    monkeypatch.setattr(gemini, "as_json", lambda *a, **k: next(it))


def test_runs_every_step_in_a_new_tab(page, monkeypatch):
    _plan(monkeypatch, [{"do": "goto", "url": "x.com"}, {"do": "click", "ref": 3},
                        {"do": "done", "say": "Opened the cheapest flight."}])
    assert bt.browser_task({"goal": "g"}) == "Opened the cheapest flight."
    assert page == ["new_tab", ("goto", "x.com"), ("click", 3)]


def test_a_failed_step_is_reported_back_not_fatal(page, monkeypatch):
    def boom(app, ref):
        raise mac_page.PageError("nothing matches")
    monkeypatch.setattr(mac_page, "click", boom)
    seen = []
    from core import gemini
    steps = iter([{"do": "click", "ref": 9}, {"do": "ask", "say": "Which one?"}])
    monkeypatch.setattr(gemini, "as_json", lambda prompt, **k: seen.append(prompt) or next(steps))
    assert bt.browser_task({"goal": "g"}) == "Which one?"
    assert "failed: nothing matches" in seen[1]


def test_browser_setting_off_is_told_to_the_user(page, monkeypatch):
    def off(app):
        raise mac_page.PageError("JavaScript from Apple Events is off. In Safari: ...")
    monkeypatch.setattr(mac_page, "snapshot", off)
    assert bt.browser_task({"goal": "g"}).startswith("JavaScript from Apple Events is off")


def test_default_browser_is_read_from_launchservices(monkeypatch):
    import plistlib
    from types import SimpleNamespace
    data = plistlib.dumps({"LSHandlers": [{"LSHandlerURLScheme": "mailto", "LSHandlerRoleAll": "x"},
                                          {"LSHandlerURLScheme": "https", "LSHandlerRoleAll": "com.brave.browser"}]})
    monkeypatch.setattr(mac_page.subprocess, "run", lambda *a, **k: SimpleNamespace(stdout=data))
    assert mac_page.pick_browser() == "Brave Browser"
    assert mac_page.pick_browser("safari") == "Safari"      # a named browser wins


def test_start_url_opens_before_the_first_model_call(page, monkeypatch):
    _plan(monkeypatch, [{"do": "done", "say": "Top story: X."}])
    assert bt.browser_task({"goal": "g", "start_url": "news.ycombinator.com"}) == "Top story: X."
    assert page == ["new_tab", ("goto", "news.ycombinator.com")]
