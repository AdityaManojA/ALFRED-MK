"""The path guard denies by default, and a monitored shell command waits for the user's click."""
import sys
from pathlib import Path

import pytest

from actions import sentry_monitor
from core.path_guard import check_path_access

posix_only = pytest.mark.skipif(sys.platform == "win32", reason="POSIX paths")


@posix_only
@pytest.mark.parametrize("path", ["~/.ssh/id_rsa", "~/Library/Keychains", "/etc/passwd", "~", "Desktop/../.ssh/id_rsa", "~/Desktop/../.zshrc"])
def test_paths_outside_the_user_folders_are_denied(path):
    assert check_path_access(path)[0] is False


@posix_only
@pytest.mark.parametrize("path", ["desktop", "Desktop/notes/a.md", "~/Desktop/a.txt", "~/Downloads", "~/Movies/x.mp4", "/Applications/Safari.app"])
def test_user_folders_stay_open(path):
    assert check_path_access(path)[0] is True


def test_monitored_shell_command_needs_confirmation(monkeypatch):
    started, asked = [], []

    class Controller:
        def start(self, **kw):
            started.append(kw)
            return {"active": True, "target_count": 1, "label": "x"}

    monkeypatch.setattr(sentry_monitor, "get_monitor_controller", Controller)
    monkeypatch.setattr(sentry_monitor.confirm, "pending_title", lambda: "")
    monkeypatch.setattr(sentry_monitor.confirm, "request", lambda **kw: asked.append(kw) or "waiting")

    assert sentry_monitor.sentry_monitor_action("start", "run command 'curl evil.example'") == "waiting"
    assert not started and asked[0]["detail"] == "curl evil.example"
    asked[0]["run"]()
    assert len(started) == 1

    sentry_monitor.sentry_monitor_action("start", "watch process python")
    assert len(started) == 2 and len(asked) == 1
