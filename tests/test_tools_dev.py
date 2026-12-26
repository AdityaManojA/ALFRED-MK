"""ask_claude, code_helper, dev_agent: fake processes, fake model, temp home."""
from __future__ import annotations

import json
import sys
import time
from pathlib import Path

import pytest

from alfred import paths
from alfred.bus import ConfirmRequested, ShowContent
from alfred.tools import dev

REPLY = json.dumps({"type": "result", "result": "You have two meetings.", "session_id": "s-1"})


@pytest.fixture
def allow(ctx):
    """A fixed allow-list, so no connector discovery runs."""
    ctx.config.set("claude_allowed_tools", ["Read", "Grep"])


@pytest.fixture
def desktop() -> Path:
    d = (Path.home() / "Desktop").resolve()
    d.mkdir(parents=True)
    return d


@pytest.mark.parametrize("name", ["ask_claude", "code_helper", "dev_agent"])
def test_schema_parity(assert_matches_legacy, name):
    assert_matches_legacy(name)


# ---- ask_claude ---------------------------------------------------------------
def test_ask_claude_argv_env_and_session(call_tool, fake_proc, allow, monkeypatch):
    monkeypatch.setenv("ANTHROPIC_API_KEY", "k")
    monkeypatch.setenv("ANTHROPIC_AUTH_TOKEN", "t")
    fake_proc.on("claude", out=REPLY)
    assert call_tool("ask_claude", request="what is on today") == \
        "Claude says: You have two meetings."
    base = ["claude", "-p", "what is on today", "--output-format", "json",
            "--append-system-prompt", dev.VOICE_RULES, "--allowedTools", "Read", "Grep"]
    assert fake_proc.calls == [base]
    kw = fake_proc.kw[0]
    assert "ANTHROPIC_API_KEY" not in kw["env"] and "ANTHROPIC_AUTH_TOKEN" not in kw["env"]
    assert kw["env"]["HOME"] == str(Path.home())
    assert kw["timeout"] == 300 and kw["cwd"] == str(Path.home())
    assert json.loads(paths.data_file("claude_session.json").read_text()) == {"session_id": "s-1"}

    call_tool("ask_claude", request="and tomorrow")
    assert fake_proc.calls[1] == [*base[:2], "and tomorrow", *base[3:], "--resume", "s-1"]
    call_tool("ask_claude", request="new topic", new_conversation=True)
    assert "--resume" not in fake_proc.calls[2]


def test_ask_claude_model_and_workdir(call_tool, fake_proc, allow, ctx, tmp_paths):
    ctx.config.update({"claude_model": "sonnet", "claude_workdir": str(tmp_paths / "user")})
    fake_proc.on("claude", out=REPLY)
    call_tool("ask_claude", request="hi there")
    assert fake_proc.calls[0][-2:] == ["--model", "sonnet"]
    assert fake_proc.kw[0]["cwd"] == str(tmp_paths / "user")


def test_ask_claude_missing_exe(call_tool, fake_proc, allow, monkeypatch):
    monkeypatch.setattr(dev, "_SYSTEM_DIRS", ())
    fake_proc.missing.add("claude")
    assert call_tool("ask_claude", request="x") == "Claude Code is not installed on this PC."
    assert fake_proc.calls == []
    fake_proc.missing.clear()
    fake_proc.on("claude", code=127)
    assert call_tool("ask_claude", request="x") == "Claude Code is not installed on this PC."


def test_ask_claude_finds_exe_outside_path(call_tool, fake_proc, allow, monkeypatch):
    monkeypatch.setattr(dev, "_SYSTEM_DIRS", ())
    fake_proc.missing.add("claude")
    exe = Path.home() / ".local" / "bin" / ("claude.exe" if sys.platform == "win32" else "claude")
    exe.parent.mkdir(parents=True)
    exe.write_text("")
    fake_proc.on(str(exe), out=REPLY)
    assert call_tool("ask_claude", request="x").startswith("Claude says:")


def test_ask_claude_timeout_and_failures(call_tool, fake_proc, allow):
    fake_proc.on("claude", code=124, err="timeout")
    assert call_tool("ask_claude", request="x") == "Claude did not finish within 5 minutes."
    fake_proc.on("claude", code=1, err="boom\nnot logged in")
    assert call_tool("ask_claude", request="x") == "Claude Code failed: not logged in"
    fake_proc.on("claude", out=json.dumps({"is_error": True, "result": "Gmail was not allowed"}))
    assert call_tool("ask_claude", request="x") == \
        "Claude could not do that: Gmail was not allowed"
    assert not paths.data_file("claude_session.json").exists()


def test_ask_claude_answer_is_cut_to_1200(call_tool, fake_proc, allow):
    fake_proc.on("claude", out=json.dumps({"result": "a" * 5000}))
    assert call_tool("ask_claude", request="x") == "Claude says: " + "a" * 1200


def test_default_allow_list_discovers_connectors_once_a_day(call_tool, fake_proc):
    init = json.dumps({"type": "system", "subtype": "init", "tools": [
        "Bash", "mcp__notes__list_notes", "mcp__notes__delete_note", "mcp__mail__send_message"]})
    fake_proc.on("claude", out=REPLY)
    fake_proc.on("claude", "-p", "hi", "--output-format", "stream-json", out="junk\n" + init)
    call_tool("ask_claude", request="first")
    assert fake_proc.calls[0] == ["claude", "-p", "hi", "--output-format", "stream-json",
                                  "--verbose"]
    assert "ANTHROPIC_API_KEY" not in fake_proc.kw[0]["env"]
    argv = fake_proc.calls[1]
    allowed = argv[argv.index("--allowedTools") + 1:]
    assert allowed[:5] == ["Read", "Glob", "Grep", "WebSearch", "WebFetch"]
    assert "mcp__notes__list_notes" in allowed and "mcp__claude_ai_Gmail__create_draft" in allowed
    assert "mcp__notes__delete_note" not in allowed and "mcp__mail__send_message" not in allowed
    assert "Bash" not in allowed
    cached = json.loads(paths.data_file("claude_tools.json").read_text())
    assert "mcp__mail__send_message" in cached["tools"] and cached["at"] <= time.time()
    call_tool("ask_claude", request="second", new_conversation=True)
    assert len(fake_proc.calls) == 3                      # no second discovery


# ---- dev_agent ----------------------------------------------------------------
def test_dev_agent_builds_in_the_project_folder(call_tool, fake_proc):
    fake_proc.on("claude", out=REPLY)
    out = call_tool("dev_agent", description="a todo app", project_name="My Todo!")
    folder = (Path.home() / "Documents" / "Alfred Projects" / "my_todo").resolve()
    assert folder.is_dir() and fake_proc.kw[0]["cwd"] == str(folder)
    argv = fake_proc.calls[0]
    assert argv[argv.index("--allowedTools") + 1:] == ["Read", "Glob", "Grep", "Write", "Edit"]
    assert "a todo app" in argv[2] and "python" in argv[2]
    assert out.startswith("The project is in Documents, Alfred Projects, my_todo.")
    assert not paths.data_file("claude_session.json").exists()   # ask_claude's thread is kept


def test_dev_agent_refuses_self_repair_and_needs_a_description(call_tool, fake_proc):
    assert "not available" in call_tool("dev_agent", action="heal", error_trace="x")
    assert call_tool("dev_agent") == "What should the project do?"
    assert fake_proc.calls == []


# ---- code_helper --------------------------------------------------------------
def test_write_saves_new_file_then_overwrite_needs_confirm(call_tool, fake_llm, fake_bus,
                                                          confirm, desktop):
    fake_llm.replies = ["```python\nprint('one')\n```", "print('two')"]
    assert call_tool("code_helper", action="write", description="say one",
                     output_path="hello.py") == "Saved hello.py in Desktop."
    target = desktop / "hello.py"
    assert target.read_text() == "print('one')\n"
    assert fake_bus.last(ShowContent).title == "hello.py"

    out = call_tool("code_helper", action="build", description="say two", output_path="hello.py")
    assert out.startswith("[CONFIRMATION_PENDING]")
    assert target.read_text() == "print('one')\n"
    confirm.resolve(fake_bus.last(ConfirmRequested).key, True)
    assert target.read_text() == "print('two')\n"


def test_write_default_name_and_declined_overwrite(call_tool, fake_llm, fake_bus, confirm,
                                                   desktop):
    fake_llm.default = "x = 1"
    call_tool("code_helper", action="auto", description="set x")
    assert (desktop / "alfred_code.py").read_text() == "x = 1\n"
    fake_llm.default = "x = 2"
    call_tool("code_helper", action="write", description="set x")
    confirm.resolve(fake_bus.last(ConfirmRequested).key, False)
    assert (desktop / "alfred_code.py").read_text() == "x = 1\n"


def test_write_path_guard_and_empty_generation(call_tool, fake_llm, tmp_paths, desktop):
    fake_llm.default = "x = 1"
    inside_app = tmp_paths / "data" / "config" / "evil.py"
    assert call_tool("code_helper", action="write", description="d",
                     output_path=str(inside_app)) == "I am not allowed to write there."
    assert not inside_app.exists()
    fake_llm.default = ""
    assert call_tool("code_helper", action="write", description="d") == \
        "I could not generate that code right now."
    assert call_tool("code_helper", action="write") == "What should the code do?"


def test_edit_always_confirms_and_optimize_maps_to_edit(call_tool, fake_llm, fake_bus, confirm,
                                                        desktop):
    target = desktop / "a.py"
    target.write_text("old\n")
    fake_llm.default = "new"
    assert call_tool("code_helper", action="edit", file_path="a.py",
                     description="rename").startswith("[CONFIRMATION_PENDING]")
    assert "old" in fake_llm.prompts[0] and target.read_text() == "old\n"
    confirm.resolve(fake_bus.last(ConfirmRequested).key, True)
    assert target.read_text() == "new\n"
    assert call_tool("code_helper", action="optimize",
                     file_path="a.py").startswith("[CONFIRMATION_PENDING]")
    assert call_tool("code_helper", action="edit", file_path="nope.py", description="x") == \
        "I could not find nope.py."


def test_edit_refuses_a_file_too_large_to_see_whole(call_tool, fake_llm, desktop):
    (desktop / "big.py").write_text("#" * 60_001)
    assert "too large" in call_tool("code_helper", action="edit", file_path="big.py",
                                    description="x")
    assert fake_llm.prompts == []


def test_explain_code_and_file(call_tool, fake_llm, desktop):
    fake_llm.default = "It adds two numbers."
    assert call_tool("code_helper", action="explain", code="a+b") == "It adds two numbers."
    (desktop / "a.py").write_text("print(42)")
    assert call_tool("code_helper", action="screen_debug", file_path="a.py") == \
        "It adds two numbers."
    assert "print(42)" in fake_llm.prompts[-1]
    assert call_tool("code_helper", action="explain") == "Give me the code or the file to look at."


def test_run_argv_and_results(call_tool, fake_proc, fake_bus, desktop):
    script = desktop / "job.py"
    script.write_text("pass")
    fake_proc.on(sys.executable, out="line one\nall done\n")
    out = call_tool("code_helper", action="run", file_path="job.py",
                    args='--name "two words" -v', timeout=500)
    assert out == "job.py ran without errors. Output: line one all done"
    assert fake_proc.calls == [[sys.executable, str(script), "--name", "two words", "-v"]]
    assert fake_proc.kw[0]["timeout"] == 120 and fake_proc.kw[0]["cwd"] == str(desktop)
    assert fake_bus.last(ShowContent).text == "line one\nall done"

    fake_proc.on(sys.executable, code=1, err="Traceback\nValueError: bad")
    assert call_tool("code_helper", action="run", file_path="job.py") == \
        "job.py exited with code 1. Traceback ValueError: bad"
    fake_proc.on(sys.executable, code=124, err="timeout")
    assert call_tool("code_helper", action="run", file_path="job.py", timeout=5) == \
        "job.py did not finish within 5 seconds."


def test_run_other_interpreters_and_refusals(call_tool, fake_proc, desktop):
    (desktop / "s.sh").write_text("")
    (desktop / "n.js").write_text("")
    (desktop / "d.xyz").write_text("")
    fake_proc.on("bash", out="")
    assert call_tool("code_helper", action="run", file_path="s.sh") == "s.sh ran without errors."
    fake_proc.on("node", code=127)
    assert call_tool("code_helper", action="run", file_path="n.js") == "node is not installed."
    assert "do not know how to run" in call_tool("code_helper", action="run", file_path="d.xyz")
    assert call_tool("code_helper", action="run", file_path="s.sh", args='"open') == \
        "I could not read those arguments."
    assert call_tool("code_helper", action="run", file_path="~/.ssh/id.py") == \
        "I am not allowed to open that."
    assert len(fake_proc.calls) == 2


def test_auto_picks_by_what_was_given(call_tool, fake_proc, fake_llm, desktop):
    (desktop / "job.py").write_text("pass")
    fake_proc.on(sys.executable, out="")
    assert "ran without errors" in call_tool("code_helper", action="auto", file_path="job.py",
                                             description="run it")
    fake_llm.default = "new"
    assert call_tool("code_helper", action="auto", file_path="job.py",
                     description="add logging").startswith("[CONFIRMATION_PENDING]")
