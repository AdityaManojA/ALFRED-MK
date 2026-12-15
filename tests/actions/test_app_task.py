"""app_task: steps run one after another in a Mac app until done, and stop for the user."""
import pytest

import actions.app_task as at
from core.platform import mac_ax


@pytest.fixture
def ax(monkeypatch):
    monkeypatch.setattr(at.sys, "platform", "darwin")
    calls = []
    monkeypatch.setattr(mac_ax, "trusted", lambda: True)
    monkeypatch.setattr(mac_ax, "open_app", lambda name: calls.append(("open", name)) or name.title())
    monkeypatch.setattr(mac_ax, "snapshot", lambda app: {"app": app, "window": "w", "elements": []})
    monkeypatch.setattr(mac_ax, "press", lambda ref: calls.append(("press", ref)) or "pressed")
    monkeypatch.setattr(mac_ax, "menu", lambda app, path: calls.append(("menu", app, path)) or "chose")
    monkeypatch.setattr(mac_ax, "set_text", lambda ref, text, submit=False: calls.append(("type", ref, text)) or "typed")
    monkeypatch.setattr(mac_ax, "key", lambda keys: calls.append(("key", keys)) or "ok")
    return calls


def _plan(monkeypatch, steps, seen=None):
    from core import gemini
    it = iter(steps)
    monkeypatch.setattr(gemini, "as_json", lambda prompt, **k: (seen.append(prompt) if seen is not None else None) or next(it))


def test_runs_every_step_in_the_app(ax, monkeypatch):
    _plan(monkeypatch, [{"do": "menu", "path": "File > New Note"},
                        {"do": "type", "ref": 2, "text": "buy milk"},
                        {"do": "key", "keys": "cmd+s"},
                        {"do": "done", "say": "Made the note."}])
    assert at.app_task({"goal": "g", "app": "notes"}) == "Made the note."
    assert ax == [("open", "notes"), ("menu", "Notes", "File > New Note"),
                  ("type", 2, "buy milk"), ("open", "Notes"), ("key", "cmd+s")]


def test_a_failed_step_is_reported_back_not_fatal(ax, monkeypatch):
    def boom(ref):
        raise mac_ax.AXError("there is no element 9 in the last snapshot")
    monkeypatch.setattr(mac_ax, "press", boom)
    seen = []
    _plan(monkeypatch, [{"do": "press", "ref": 9}, {"do": "ask", "say": "Which one?"}], seen)
    assert at.app_task({"goal": "g", "app": "Finder"}) == "Which one?"
    assert "failed: there is no element 9" in seen[1]


def test_missing_accessibility_permission_is_told_to_the_user(ax, monkeypatch):
    monkeypatch.setattr(mac_ax, "trusted", lambda: False)
    out = at.app_task({"goal": "g", "app": "Finder"})
    assert "Privacy & Security > Accessibility" in out
    assert ax == []         # nothing opened or pressed


def test_needs_goal_and_app():
    assert at.app_task({"goal": "g"}).startswith("Tell me")
