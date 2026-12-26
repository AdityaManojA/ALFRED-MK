from __future__ import annotations

import logging
import random
import sys
import types
from pathlib import Path

import pytest

import alfred.tools.calc as calc
from alfred.bus import ShowImage

TOOLS = ("calculate", "random_pick", "make_password", "world_clock", "qr_code")


def test_schemas_match_legacy(assert_matches_legacy):
    for name in TOOLS:
        assert_matches_legacy(name)


@pytest.mark.parametrize("expression, want", [
    ("2 + 2", "4"),
    ("200 + 10%", "220"),
    ("200 - 10%", "180"),
    ("18% of 2450", "441"),
    ("50%", "0.5"),
    ("(3+4)*sqrt(16)", "28"),
    ("2^10", "1,024"),
    ("1,200 × 3", "3,600"),
    ("10 ÷ 4", "2.5"),
    ("max(3, 7)", "7"),
    ("7 // 2", "3"),
    ("round(pi, 2)", "3.14"),
    ("1234567.891 * 1", "1,234,567.89"),
])
def test_calculate_expressions(call_tool, expression, want):
    assert call_tool("calculate", expression=expression) == f"{expression} = {want}"


@pytest.mark.parametrize("expression, part", [
    ("1/0", "divides by zero"),
    ("9**9**9", "too large"),
    ("1e308*10", "too large"),
    ("(-8)**0.5", "no real answer"),
    ("2 +", "could not read"),
    ("__import__('os').system('true')", "only numbers"),
    ("(1).real", "only numbers"),
    ("'a'*3", "only numbers"),
    ("1+" * 160 + "1", "too long"),
])
def test_calculate_refuses(call_tool, fake_proc, expression, part):
    assert part in call_tool("calculate", expression=expression)
    assert fake_proc.calls == []


@pytest.mark.parametrize("value, src, dst, want", [
    ("6", "feet", "cm", "6 feet = 182.88 cm"),
    ("1", "mile", "km", "1 mile = 1.60934 km"),
    ("100", "celsius", "fahrenheit", "100 celsius = 212 fahrenheit"),
    ("32", "°F", "C", "32 °F = 0 C"),
    ("0", "c", "kelvin", "0 c = 273.15 kelvin"),
    ("2", "hours", "minutes", "2 hours = 120 minutes"),
    ("1", "gb", "mb", "1 gb = 1,000 mb"),
    ("10% of 50", "kg", "lbs", "5 kg = 11.0231 lbs"),
])
def test_calculate_converts(call_tool, value, src, dst, want):
    assert call_tool("calculate", expression=value, from_unit=src, to_unit=dst) == want


def test_calculate_rejects_mixed_and_unknown_units(call_tool):
    assert "do not measure the same thing" in call_tool(
        "calculate", expression="1", from_unit="kg", to_unit="km")
    assert "do not know the unit 'furlongs'" in call_tool(
        "calculate", expression="1", from_unit="furlongs", to_unit="km")


def test_random_pick_kinds_with_seeded_rng(call_tool, monkeypatch):
    monkeypatch.setattr(calc, "_rng", random.Random(7))
    flips = call_tool("random_pick", kind="coin", count=100).rstrip(".").split(", ")
    assert set(flips) == {"heads", "tails"} and 30 < flips.count("heads") < 70
    dice = call_tool("random_pick", kind="dice", count=100)
    rolls = [int(x) for x in dice.split(". Total")[0].split(", ")]
    assert set(rolls) == {1, 2, 3, 4, 5, 6} and dice.endswith(f"Total {sum(rolls)}.")
    numbers = call_tool("random_pick", kind="number", low=0, high=1, count=50)
    assert set(numbers.rstrip(".").split(", ")) == {"0", "1"}        # low=0 is honoured
    assert call_tool("random_pick", kind="number", low=9, high=9) == "9."
    names = ["Ann", "Bo", "Cy", "Di"]
    assert call_tool("random_pick", kind="choose", options=names).rstrip(".") in names
    assert sorted(call_tool("random_pick", kind="order", options=names).rstrip(".").split(", ")) \
        == names
    teams = call_tool("random_pick", kind="teams", options=names).splitlines()
    assert [t.split(":")[0] for t in teams] == ["Team 1", "Team 2"]
    assert sorted(n for t in teams for n in t.split(": ")[1].split(", ")) == names


def test_random_pick_guards(call_tool):
    assert call_tool("random_pick", kind="choose", options=["one"]) == "Between which options?"
    assert call_tool("random_pick", kind="choose", options=["a", "b"], count=3) == \
        "There are only 2 to pick from."
    assert call_tool("random_pick", kind="coin", count=500) == "Between 1 and 100 at a time."
    assert call_tool("random_pick", kind="tarot").startswith("Unknown kind")


class _Clipboard(types.ModuleType):
    def __init__(self) -> None:
        super().__init__("pyperclip")
        self.value = "before"

    def copy(self, text: str) -> None:
        self.value = text

    def paste(self) -> str:
        return self.value


class _Timer:
    made: list["_Timer"] = []

    def __init__(self, delay, fn, args=()) -> None:
        self.delay, self.fn, self.args = delay, fn, args
        self.started = self.cancelled = False
        _Timer.made.append(self)

    def start(self) -> None:
        self.started = True

    def cancel(self) -> None:
        self.cancelled = True


@pytest.fixture
def clipboard(monkeypatch):
    clip = _Clipboard()
    monkeypatch.setitem(sys.modules, "pyperclip", clip)
    monkeypatch.setattr(calc.threading, "Timer", _Timer)
    monkeypatch.setattr(calc, "_timer", None)
    _Timer.made = []
    return clip


def test_password_goes_only_to_the_clipboard(call_tool, clipboard, fake_bus, caplog):
    caplog.set_level(logging.DEBUG)
    out = call_tool("make_password", length=16)
    pw = clipboard.value
    assert len(pw) == 16 and "16 characters" in out
    assert any(c.islower() for c in pw) and any(c.isupper() for c in pw)
    assert any(c.isdigit() for c in pw) and any(c in calc._SYMBOLS for c in pw)
    assert pw not in out and pw not in caplog.text
    assert not any(pw in repr(e) for e in fake_bus.events)
    timer = _Timer.made[0]
    assert timer.started and timer.daemon and timer.delay == 90
    timer.fn(*timer.args)
    assert clipboard.value == ""                     # cleared: it still held the password


def test_password_options_single_timer_and_untouched_clipboard(call_tool, clipboard):
    call_tool("make_password", length=99, symbols=False)
    first = clipboard.value
    assert len(first) == 32 and first.isalnum()
    call_tool("make_password", length=3)
    assert len(clipboard.value) == 12 and clipboard.value != first
    assert _Timer.made[0].cancelled and not _Timer.made[1].cancelled
    clipboard.value = "something the user copied later"
    _Timer.made[1].fn(*_Timer.made[1].args)
    assert clipboard.value == "something the user copied later"


def test_password_clipboard_failure_is_a_sentence(call_tool, clipboard, monkeypatch):
    def boom(text: str) -> None:
        raise RuntimeError(f"cannot copy {text}")
    monkeypatch.setattr(clipboard, "copy", boom)
    out = call_tool("make_password")
    assert out == "I could not reach the clipboard (RuntimeError)."
    assert _Timer.made == []


def test_world_clock_converts_a_time(call_tool):
    out = call_tool("world_clock", zones=["Asia/Dubai", "America/New_York", "Asia/Kolkata"],
                    time="12:00", date="2026-01-15", from_zone="Asia/Kolkata")
    assert out.splitlines() == [
        "12:00 Thursday in Asia/Kolkata is:",
        "Dubai: 10:30, Thursday 15 January (1.5 hours behind)",
        "New York: 01:30, Thursday 15 January (10.5 hours behind)",
        "Kolkata: 12:00, Thursday 15 January (same time)",
    ]
    ahead = call_tool("world_clock", zones="Asia/Tokyo", time="23:00", date="2026-01-15",
                      from_zone="Europe/London")
    assert "Tokyo: 08:00, Friday 16 January (9 hours ahead)" in ahead


def test_world_clock_now_and_errors(call_tool):
    assert call_tool("world_clock", zones=["Asia/Dubai"]).startswith("Now:\nDubai: ")
    assert "not a time zone name" in call_tool("world_clock", zones=["Gotham"])
    assert "could not work out" in call_tool("world_clock", zones=["Asia/Dubai"], time="6pm")
    assert call_tool("world_clock", zones=[]) == "Which place?"


def test_qr_code_saves_and_shows(call_tool, fake_bus):
    out = call_tool("qr_code", text="https://example.com/menu", label="Menu")
    path = Path.home() / "Documents" / "Alfred QR codes" / "Menu.png"
    assert path.read_bytes().startswith(b"\x89PNG")
    assert out == "The code for Menu is on screen and saved as Menu.png in Documents, " \
                  "Alfred QR codes."
    shown = fake_bus.last(ShowImage)
    assert Path(shown.path).resolve() == path.resolve() and shown.caption == "Menu"


def test_qr_code_wifi_payload_and_guards(call_tool, fake_bus):
    assert calc._wifi("Home;Net", "p:w") == r"WIFI:T:WPA;S:Home\;Net;P:p\:w;;"
    assert calc._wifi("Cafe", "") == "WIFI:T:nopass;S:Cafe;;"
    out = call_tool("qr_code", wifi_name="Home Net", wifi_password="hunter2 secret")
    assert (Path.home() / "Documents" / "Alfred QR codes" / "Wi-Fi-Home-Net.png").is_file()
    assert "hunter2" not in out and "hunter2" not in fake_bus.last(ShowImage).caption
    assert call_tool("qr_code") == "What should the code contain?"
    assert call_tool("qr_code", text="x" * 9000) == "That is too long for a QR code."


def test_description_keeps_the_no_invention_rule():
    from alfred.tools import registry
    assert "never make a result up" in registry.get("random_pick").description
    assert "Never invent one yourself" in registry.get("make_password").description
