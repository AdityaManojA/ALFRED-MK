"""
tests/tools/test_echo_bridge_mac_playing.py — Tests for tools/echo_bridge.py _mac_app_playing().

subprocess.run is replaced with a fake that returns canned `pmset -g assertions` and
`ps -p PID -o comm=` output, so no real process table or audio state is read.
"""
from __future__ import annotations

import subprocess
from types import SimpleNamespace

import pytest

import tools.echo_bridge as eb

# Real pmset sample. Whitespace matters: assertion lines start with 3 spaces,
# detail lines start with a tab.
PMSET_SAMPLE = (
    "   pid 309(coreaudiod): [0x00006fbb00018944] 00:00:01 PreventUserIdleSystemSleep named: "
    "\"com.apple.audio.x.context.preventuseridlesleep\"  \n"
    "\tCreated for PID: 338. \n"
    "\tResources: audio-in AOP Audio-1 \n"
    "   pid 309(coreaudiod): [0x00006fbb0001842b] 00:00:01 PreventUserIdleSystemSleep named: "
    "\"com.apple.audio.BuiltInSpeakerDevice.context.preventuseridlesleep\"  \n"
    "\tCreated for PID: 23249. \n"
    "\tResources: audio-out BuiltInSpeakerDevice \n"
)

SPOTIFY = "/Applications/Spotify.app/Contents/MacOS/Spotify"


def _audio_in_only_pmset() -> str:
    """Only the microphone assertion (PID 338); no audio-out assertion."""
    return (
        "   pid 309(coreaudiod): [0x00006fbb00018944] 00:00:01 PreventUserIdleSystemSleep named: "
        "\"com.apple.audio.x.context.preventuseridlesleep\"  \n"
        "\tCreated for PID: 338. \n"
        "\tResources: audio-in AOP Audio-1 \n"
    )


def _fake_run(pmset_out, ps_names=None, pmset_exc=None):
    """Build a subprocess.run stand-in. ps_names maps str(pid) -> comm output."""
    ps_names = ps_names or {}
    calls = []

    def run(args, **kwargs):
        calls.append(list(args))
        if args[0] == "pmset":
            if pmset_exc is not None:
                raise pmset_exc
            return SimpleNamespace(stdout=pmset_out)
        if args[0] == "ps":
            return SimpleNamespace(stdout=ps_names.get(args[2], "") + "\n")
        raise AssertionError(f"unexpected command: {args}")

    run.calls = calls
    return run


@pytest.fixture
def patch_run(monkeypatch):
    def _patch(pmset_out="", ps_names=None, pmset_exc=None):
        fake = _fake_run(pmset_out, ps_names, pmset_exc)
        monkeypatch.setattr(eb.subprocess, "run", fake)
        return fake
    return _patch


def test_audio_out_pid_maps_to_app_name(patch_run):
    fake = patch_run(PMSET_SAMPLE, {"23249": SPOTIFY})
    assert eb._mac_app_playing() == "Spotify"
    # The app name is looked up by PID with ps.
    assert ["ps", "-p", "23249", "-o", "comm="] in fake.calls


def test_audio_in_only_returns_empty(patch_run):
    fake = patch_run(_audio_in_only_pmset(), {"338": SPOTIFY})
    assert eb._mac_app_playing() == ""
    # No audio-out PID, so ps is never asked about one.
    assert not any(c[0] == "ps" for c in fake.calls)


def test_audio_out_pid_named_python_returns_empty(patch_run):
    patch_run(PMSET_SAMPLE, {"23249": "python3.12"})
    assert eb._mac_app_playing() == ""


def test_non_coreaudiod_owner_with_audio_out_returns_empty(patch_run):
    pmset = (
        "   pid 412(Spotify): [0x00006fbb0001842b] 00:00:01 PreventUserIdleSystemSleep named: "
        "\"com.spotify.client.preventuseridlesleep\"  \n"
        "\tCreated for PID: 23249. \n"
        "\tResources: audio-out BuiltInSpeakerDevice \n"
    )
    fake = patch_run(pmset, {"23249": SPOTIFY})
    assert eb._mac_app_playing() == ""
    assert not any(c[0] == "ps" for c in fake.calls)


def test_pmset_exception_returns_empty(patch_run):
    fake = patch_run(pmset_exc=OSError("pmset not found"))
    assert eb._mac_app_playing() == ""
    # pmset is the only command attempted when it fails.
    assert [c[0] for c in fake.calls] == ["pmset"]


def test_alfred_app_own_reply_returns_empty(patch_run):
    """ALFRED.app playing its own reply is not 'another app': it blocked every follow-up."""
    patch_run(PMSET_SAMPLE, {"23249": "/Users/x/Applications/ALFRED.app/Contents/MacOS/ALFRED"})
    assert eb._mac_app_playing() == ""
