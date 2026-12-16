"""Tests for tools/echo_bridge.py find_echo (bounded scan) and the resume watchdog. No network."""
from __future__ import annotations

import asyncio
import time
from types import SimpleNamespace

import tools.echo_bridge as eb


def test_find_echo_bounds_concurrency_and_returns_hassmic_host(monkeypatch):
    live, peak, seen = 0, 0, []

    async def fake_open(host, port, timeout=2.5):
        nonlocal live, peak
        if port == eb.ECHO_PAGE_PORT:
            return host == "10.0.0.51"
        live += 1
        peak = max(peak, live)
        await asyncio.sleep(0)
        live -= 1
        seen.append(host)
        return host in ("10.0.0.51", "10.0.0.77")      # .77 has 16700 but no hassmic page

    monkeypatch.setattr(eb, "_port_open", fake_open)
    monkeypatch.setattr(eb, "_my_address", lambda: "10.0.0.9")
    assert asyncio.run(eb.find_echo("10.0.0.58")) == "10.0.0.51"
    assert peak <= eb.SCAN_CONCURRENCY
    assert len(seen) == 254


def test_find_echo_second_sweep_catches_a_slow_first_answer(monkeypatch):
    calls = {"n": 0}

    async def fake_open(host, port, timeout=2.5):
        if port == eb.ECHO_PAGE_PORT:
            return True
        if host == "10.0.0.51":
            calls["n"] += 1
            return calls["n"] > 1                       # misses the first sweep
        return False

    monkeypatch.setattr(eb, "_port_open", fake_open)
    assert asyncio.run(eb.find_echo("10.0.0.2")) == "10.0.0.51"


def test_find_echo_none(monkeypatch):
    async def fake_open(host, port, timeout=2.5):
        return False

    monkeypatch.setattr(eb, "_port_open", fake_open)
    assert asyncio.run(eb.find_echo("10.0.0.2")) is None


def test_read_timeout_is_short_only_while_the_stream_is_due():
    b = SimpleNamespace(resume_by=0.0)
    assert eb.Bridge._read_timeout(b) == eb.ECHO_SILENT_S
    b.resume_by = time.monotonic() + eb.ECHO_RESUME_S
    assert 0.1 <= eb.Bridge._read_timeout(b) <= eb.ECHO_RESUME_S
    b.resume_by = time.monotonic() - 5          # overdue: still a positive wait
    assert eb.Bridge._read_timeout(b) == 0.1


def test_find_echo_also_scans_the_macs_new_network(monkeypatch):
    async def fake_open(host, port, timeout=2.5):
        return host == "192.168.1.40"

    monkeypatch.setattr(eb, "_port_open", fake_open)
    monkeypatch.setattr(eb, "_my_address", lambda: "192.168.1.7")
    assert asyncio.run(eb.find_echo("10.0.0.51")) == "192.168.1.40"
