"""protocol_engine: YAML routines in temp roots, steps through a recording call_tool."""
from __future__ import annotations

import datetime as dt
from pathlib import Path

import pytest
import yaml

from alfred import paths
from alfred.bus import ConfirmRequested, ShowContent
from alfred.tools import routines

SHIPPED = """\
morning_routine:
  description: Volume, weather and brief
  triggers:
  - morning routine
  - Good Morning, Alfred
  steps:
  - tool: computer_settings
    parameters:
      action: volume_set
      value: 50
    sleep_ms: 5
  - action: weather_report
    params:
      note: "for {date} in {city}"
  - tool: daily_brief
    parameters: {}
fcc_claude:
  description: admin shell
  triggers: [fcc claude]
  steps:
  - tool: terminal_admin
    parameters:
      command: fcc-server
loop:
  steps:
  - tool: protocol_engine
    parameters: {action: execute, protocol_name: loop}
"""
STEPS = [{"tool": "open_app", "parameters": {"app_name": "Notes"}, "sleep_ms": 99999},
         {"tool": "timer", "parameters": {"minutes": 5}}]


def _write(path: Path, text: str) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    return path


@pytest.fixture
def shipped(tmp_paths) -> Path:
    return _write(tmp_paths / "code" / "config" / "protocols.yaml", SHIPPED)


@pytest.fixture
def steps_run(ctx) -> list:
    """Records (tool, parameters); a tool named in .fail answers with a failure."""
    calls: list = []

    def run(name: str, params: dict) -> str:
        calls.append((name, params))
        return f"Unknown tool: {name}" if name in run.fail else f"{name} ok."
    run.fail = []
    ctx.call_tool = run
    return calls


def user_file() -> Path:
    return paths.data_root() / "config" / "protocols.yaml"


def test_schema_parity(assert_matches_legacy):
    assert_matches_legacy("protocol_engine")


def test_legacy_yaml_runs_steps_in_order_with_interpolation(call_tool, shipped, steps_run):
    out = call_tool("protocol_engine", action="execute", protocol_name="Good morning Alfred",
                    variables={"city": "Pune"})
    today = dt.date.today().isoformat()
    assert steps_run == [("computer_settings", {"action": "volume_set", "value": 50}),
                         ("weather_report", {"note": f"for {today} in Pune"}),
                         ("daily_brief", {})]
    assert out.startswith("Routine 'morning_routine' finished, 3 steps.")
    assert "daily_brief ok." in out


def test_stops_at_the_first_failing_step(call_tool, shipped, steps_run, ctx):
    ctx.call_tool.fail.append("weather_report")
    out = call_tool("protocol_engine", action="run", protocol_name="morning_routine")
    assert [name for name, _ in steps_run] == ["computer_settings", "weather_report"]
    assert out == ("Routine 'morning_routine' stopped at step 2, weather_report: "
                   "Unknown tool: weather_report")


def test_a_raising_step_and_a_pending_confirmation_stop_it(call_tool, shipped, ctx):
    seen: list = []

    def boom(name: str, params: dict) -> str:
        seen.append(name)
        raise RuntimeError("no device")
    ctx.call_tool = boom
    assert "stopped at step 1, computer_settings: Error: no device" in call_tool(
        "protocol_engine", action="execute", protocol_name="morning routine")
    ctx.call_tool = lambda name, params: seen.append(name) or "[CONFIRMATION_PENDING] press Yes"
    assert call_tool("protocol_engine", action="execute",
                     protocol_name="morning routine") == "[CONFIRMATION_PENDING] press Yes"
    assert seen == ["computer_settings", "computer_settings"]


def test_admin_steps_and_recursion_are_refused_before_anything_runs(call_tool, shipped,
                                                                    steps_run):
    assert "administrator command" in call_tool("protocol_engine", action="execute",
                                                protocol_name="fcc claude")
    assert "another routine" in call_tool("protocol_engine", action="execute",
                                          protocol_name="loop")
    assert steps_run == []
    bad = [{"tool": "open_app", "parameters": {}}, {"tool": "powershell_admin", "parameters": {}}]
    assert "Step 2 runs an administrator command" in call_tool(
        "protocol_engine", action="create", protocol_name="x", steps=bad)
    assert "another routine" in call_tool("protocol_engine", action="create", protocol_name="x",
                                          steps=[{"tool": "protocol_engine", "parameters": {}}])
    assert not user_file().exists()


def test_user_file_overrides_shipped_one(call_tool, shipped, steps_run):
    _write(user_file(), "morning_routine:\n  steps:\n  - tool: timer\n    parameters: {}\n")
    call_tool("protocol_engine", action="execute", protocol_name="morning_routine")
    assert steps_run == [("timer", {})]


def test_unknown_routine_missing_runner_and_damaged_file(call_tool, shipped, ctx, tmp_paths):
    assert call_tool("protocol_engine", action="execute", protocol_name="nope") == \
        "There is no routine called 'nope'."
    assert call_tool("protocol_engine", action="execute",
                     protocol_name="morning_routine") == "Routines cannot run right now."
    _write(user_file(), "{{ not yaml")
    assert "3 routines" in call_tool("protocol_engine", action="list")


def test_list_and_match_trigger(call_tool, shipped, fake_bus):
    assert call_tool("protocol_engine", action="list") == \
        "3 routines: morning routine, fcc claude, loop."
    assert "morning_routine (3 steps): Volume, weather and brief" in fake_bus.last(ShowContent).text
    assert call_tool("protocol_engine", action="match_trigger", text="morning routine") == \
        "That matches the routine 'morning_routine', 3 steps: Volume, weather and brief"


def test_create_writes_nothing_before_yes(call_tool, shipped, fake_bus, confirm, steps_run,
                                          fake_session):
    out = call_tool("protocol_engine", action="create", protocol_name="Desk Time", steps=STEPS,
                    triggers=["desk time", "at my desk"], description="Notes and a timer",
                    ask_confirmation=False)          # the model cannot switch the gate off
    assert out.startswith("[CONFIRMATION_PENDING]") and not user_file().exists()
    asked = fake_bus.last(ConfirmRequested)
    assert asked.key == "routine_create:desk_time" and "1. open_app" in asked.detail
    confirm.resolve(asked.key, True)
    assert fake_session.said[-1][0] == "Routine 'desk_time' saved with 2 steps."
    saved = yaml.safe_load(user_file().read_text(encoding="utf-8"))
    assert list(saved) == ["desk_time"]              # shipped routines are not copied in
    assert saved["desk_time"]["steps"][0] == {"tool": "open_app",
                                              "parameters": {"app_name": "Notes"},
                                              "sleep_ms": 2000}       # capped
    assert saved["desk_time"]["triggers"] == ["desk time", "at my desk"]
    call_tool("protocol_engine", action="execute", protocol_name="at my desk")
    assert [name for name, _ in steps_run] == ["open_app", "timer"]


def test_create_declined_or_invalid_saves_nothing(call_tool, shipped, fake_bus, confirm):
    call_tool("protocol_engine", action="create", protocol_name="x", steps=STEPS)
    confirm.resolve(fake_bus.last(ConfirmRequested).key, False)
    assert not user_file().exists()
    assert call_tool("protocol_engine", action="create", protocol_name="x") == \
        "A routine needs at least one step."
    assert call_tool("protocol_engine", action="create", steps=STEPS) == \
        "What should the routine be called?"


def test_create_replaces_a_per_user_copy_that_would_shadow_it(call_tool, ctx, fake_bus, confirm):
    ctx.config.set("user_name", "Bruce Wayne")
    per_user = _write(paths.data_root() / "config" / "users" / "Bruce_Wayne" / "protocols.yaml",
                      "x:\n  steps:\n  - tool: old\n    parameters: {}\nkeep:\n  steps: []\n")
    call_tool("protocol_engine", action="create", protocol_name="x", steps='[{"tool": "new"}]',
              triggers="go x, start x")
    confirm.resolve(fake_bus.last(ConfirmRequested).key, True)
    assert list(yaml.safe_load(per_user.read_text())) == ["keep"]
    saved = yaml.safe_load(user_file().read_text())["x"]
    assert saved["steps"] == [{"tool": "new", "parameters": {}}]
    assert saved["triggers"] == ["go x", "start x"]


def test_delete_waits_for_yes_and_keeps_built_ins(call_tool, shipped, fake_bus, confirm,
                                                  fake_session):
    _write(user_file(), "mine:\n  steps:\n  - tool: timer\n    parameters: {}\n"
                        "morning_routine:\n  steps:\n  - tool: timer\n    parameters: {}\n")
    assert call_tool("protocol_engine", action="delete", protocol_name="loop") == \
        "'loop' is a built-in routine and cannot be removed."
    assert call_tool("protocol_engine", action="delete",
                     protocol_name="mine").startswith("[CONFIRMATION_PENDING]")
    assert "mine" in yaml.safe_load(user_file().read_text())
    confirm.resolve(fake_bus.last(ConfirmRequested).key, True)
    assert fake_session.said[-1][0] == "Routine 'mine' removed."
    assert list(yaml.safe_load(user_file().read_text())) == ["morning_routine"]
    call_tool("protocol_engine", action="remove", protocol_name="morning_routine")
    confirm.resolve(fake_bus.last(ConfirmRequested).key, True)
    assert "the built-in one is back" in fake_session.said[-1][0]
    assert shipped.read_text() == SHIPPED


def test_sleep_is_capped_and_cancel_stops_the_routine(call_tool, shipped, steps_run, ctx):
    waits: list = []

    class Cancel:
        def wait(self, seconds: float) -> bool:
            waits.append(seconds)
            return True

        def is_set(self) -> bool:
            return True
    _write(user_file(), "slow:\n  steps:\n  - tool: a\n    parameters: {}\n    sleep_ms: 60000\n"
                        "  - tool: b\n    parameters: {}\n")
    ctx.cancel = Cancel()
    assert call_tool("protocol_engine", action="execute", protocol_name="slow") == \
        "Routine 'slow' was cancelled after step 1."
    assert routines.MAX_SLEEP_MS == 2000 and waits == [2.0]
    assert [name for name, _ in steps_run] == ["a"]
