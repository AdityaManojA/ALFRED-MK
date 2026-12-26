"""alfred.paths and alfred.config."""
from __future__ import annotations

import json
import os
from pathlib import Path

import pytest

from alfred import config, log, paths


@pytest.fixture(autouse=True)
def roots(tmp_path: Path, monkeypatch: pytest.MonkeyPatch):
    for name in ("code", "data", "home"):
        (tmp_path / name).mkdir(exist_ok=True)
    paths.set_roots(code=tmp_path / "code", data=tmp_path / "data", home=tmp_path / "home")
    monkeypatch.delenv("GEMINI_API_KEY", raising=False)
    monkeypatch.delenv("ALFRED_ROOT", raising=False)
    config.set_config(config.Config())
    yield tmp_path
    config.set_config(None)
    paths.reset_roots()


def _checkout(parent: Path, name: str, *, keys: bool = True, memory: bool = False,
              mtime: int = 0) -> Path:
    root = parent / name
    (root / "config").mkdir(parents=True)
    if keys:
        (root / "config" / "api_keys.json").write_text("{}")
        if mtime:
            os.utime(root / "config" / "api_keys.json", (mtime, mtime))
    if memory:
        (root / "memory").mkdir()
        (root / "memory" / "long_term.json").write_text("{}")
    return root


def _discovering(tmp_path: Path) -> Path:
    """Roots with no data override: code is projects/Alfred-Mark-XI."""
    code = _checkout(tmp_path / "projects", "Alfred-Mark-XI", keys=False)
    paths.reset_roots()
    paths.set_roots(code=code, home=tmp_path / "home")
    return code


def test_discovery_order(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    code = _discovering(tmp_path)
    assert paths.discover_data_root() == code                      # 5: fresh install
    old = _checkout(code.parent, "Alfred-Mark-VIII", memory=True, mtime=1_000)
    _checkout(code.parent, "Alfred-Mark-IX", mtime=2_000)
    _checkout(code.parent, "Alfred-Mark-X", keys=False)
    _checkout(code.parent, "Other-App", memory=True)
    assert paths.discover_data_root() == old                       # 4: memory beats newer keys
    (code / "config" / "api_keys.json").write_text("{}")
    assert paths.discover_data_root() == code                      # 3
    saved = tmp_path / "saved"
    (tmp_path / "home" / "root.json").write_text(json.dumps({"root": str(saved)}))
    assert paths.discover_data_root() == code                      # 2 ignored: dir missing
    saved.mkdir()
    assert paths.discover_data_root() == saved                     # 2
    monkeypatch.setenv("ALFRED_ROOT", str(tmp_path / "env"))
    assert paths.discover_data_root() == tmp_path / "env"          # 1


def test_sibling_tie_goes_to_newest_keys(tmp_path: Path) -> None:
    code = _discovering(tmp_path)
    _checkout(code.parent, "Alfred-Mark-VII", mtime=1_000)
    newest = _checkout(code.parent, "Alfred-Mark-VIII", mtime=3_000)
    assert paths.discover_data_root() == newest


def test_never_the_cwd(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    code = _discovering(tmp_path)
    cwd = _checkout(tmp_path / "elsewhere", "Alfred-Mark-I", memory=True)
    monkeypatch.chdir(cwd)
    assert paths.discover_data_root() == code
    assert paths.data_root() == code and paths.config_file().is_relative_to(code)


def test_data_root_is_cached_and_remembered(tmp_path: Path) -> None:
    code = _discovering(tmp_path)
    assert paths.data_root() == code
    _checkout(code.parent, "Alfred-Mark-IX")
    assert paths.data_root() == code                               # discovered once
    paths.remember_data_root(tmp_path / "data")
    assert paths.data_root() == tmp_path / "data"
    assert json.loads((tmp_path / "home" / "root.json").read_text()) == {
        "root": str(tmp_path / "data")}
    paths.reset_roots()
    paths.set_roots(code=code, home=tmp_path / "home")
    assert paths.data_root() == tmp_path / "data"                  # read back from root.json


def test_named_paths(roots: Path) -> None:
    code, data, home = roots / "code", roots / "data", roots / "home"
    assert paths.config_file() == data / "config" / "api_keys.json"
    assert paths.memory_file() == data / "memory" / "long_term.json"
    assert paths.data_file("schedule.json") == data / "data" / "schedule.json"
    assert paths.store_file("lists") == home / "lists.json"
    assert paths.crash_log() == home / "crashes.log"
    assert paths.secrets_file() == home / "secrets.env"
    assert paths.asset("macos", "ALFRED.png") == code / "assets" / "macos" / "ALFRED.png"
    assert paths.model("alfred.onnx") == code / "alfred.onnx"      # models/ copy missing
    (code / "models").mkdir()
    (code / "models" / "alfred.onnx").write_bytes(b"")
    assert paths.model("alfred.onnx") == code / "models" / "alfred.onnx"
    assert paths.emblem_file() == code / "config" / "alfred_bg.png"
    assert not home.joinpath("logs").exists()                      # nothing is created on call


def test_protocols_files_lowest_priority_first(roots: Path) -> None:
    assert paths.protocols_files() == []
    config.get_config().set("user_name", "Bruce Wayne!")
    wanted = [roots / "code" / "config" / "protocols.yaml",
              roots / "data" / "config" / "protocols.yaml",
              roots / "data" / "config" / "users" / "Bruce_Wayne" / "protocols.yaml"]
    for path in wanted:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("")
    assert paths.protocols_files() == wanted


# ---- config ------------------------------------------------------------------
def test_defaults_and_deep_copies(roots: Path) -> None:
    cfg = config.get_config()
    assert not cfg.exists() and cfg.all() == {}
    assert cfg.get("voice_name") == "Charon" and cfg.get("nope", 7) == 7
    cfg.get("turn_tuning")["silence_ms"] = 1
    assert config.DEFAULTS["turn_tuning"]["silence_ms"] == 550
    cfg.set("streaming", {"netflix": {"surface": "app"}})
    cfg.get("streaming")["netflix"]["surface"] = "changed"
    cfg.all()["streaming"].clear()
    assert cfg.get("streaming") == {"netflix": {"surface": "app"}}
    assert not roots.joinpath("data", "config", "api_keys.json.tmp").exists()


def test_update_is_atomic_and_keeps_unknown_keys(roots: Path) -> None:
    path = paths.config_file()
    path.parent.mkdir(parents=True)
    path.write_text(json.dumps({"mystery_setting": [1, 2], "user_name": "Bruce"}))
    cfg, seen = config.get_config(), []
    cfg.on_change(seen.append)
    cfg.update({"user_name": "Bruce", "voice_name": "Kore", "city": "Gotham"})
    text = path.read_text(encoding="utf-8")
    assert json.loads(text) == {"mystery_setting": [1, 2], "user_name": "Bruce",
                                "voice_name": "Kore", "city": "Gotham"}
    assert '\n    "voice_name": "Kore"' in text                    # indent=4
    assert seen == [frozenset({"voice_name", "city"})]
    assert [p.name for p in path.parent.iterdir()] == ["api_keys.json"]   # no temp left
    cfg.remove("city")
    cfg.remove("city")
    assert "city" not in cfg.all() and seen[1:] == [frozenset({"city"})]


def test_no_write_when_nothing_changed(roots: Path) -> None:
    cfg, seen = config.get_config(), []
    cfg.set("voice_name", "Puck")
    before = paths.config_file().stat().st_mtime_ns
    os.utime(paths.config_file(), ns=(5, 5))
    cfg.on_change(seen.append)
    cfg.set("voice_name", "Puck")
    cfg.update({})
    assert paths.config_file().stat().st_mtime_ns == 5 != before and seen == []


def test_rereads_when_the_file_changes_and_survives_damage(roots: Path) -> None:
    cfg = config.get_config()
    cfg.set("user_name", "Bruce")
    paths.config_file().write_text(json.dumps({"user_name": "Selina Kyle"}))
    assert cfg.user_name == "Selina Kyle"
    paths.config_file().write_text("{ not json")
    assert cfg.all() == {} and cfg.assistant_name == "Alfred"
    cfg.set("city", "Gotham")                                      # damaged file is set aside
    kept = [p for p in paths.config_file().parent.iterdir() if ".damaged-" in p.name]
    assert len(kept) == 1 and kept[0].read_text() == "{ not json"
    assert cfg.all() == {"city": "Gotham"}


def test_api_key_file_then_env(monkeypatch: pytest.MonkeyPatch) -> None:
    cfg = config.get_config()
    assert cfg.api_key() == ""
    monkeypatch.setenv("GEMINI_API_KEY", " from-env ")
    assert cfg.api_key() == "from-env"
    cfg.set("api_key", "third")
    assert cfg.api_key() == "third"
    cfg.update({"GEMINI_API_KEY": "second", "gemini_api_key": "  "})
    assert cfg.api_key() == "second"
    cfg.set("gemini_api_key", " first ")
    assert cfg.api_key() == "first"


def test_typed_conveniences() -> None:
    cfg = config.get_config()
    cfg.update({"voice_name": "Bogus", "wake_word_enabled": False,
                "turn_tuning": {"silence_ms": 99999, "prefix_ms": "x", "enabled": 1}})
    assert cfg.voice_name == "Charon"
    assert cfg.flag("wake_word_enabled") is False and cfg.flag("proactive_audio") is True
    assert cfg.flag("never_heard_of_it") is False
    assert cfg.turn_tuning() == {"enabled": True, "silence_ms": 3000, "prefix_ms": 150,
                                 "end_sensitivity": "high", "start_sensitivity": "default"}


def test_secrets_and_redaction() -> None:
    cfg = config.get_config()
    cfg.update({"gemini_api_key": "alpha-secret-1", "spotify_refresh_token": "beta-secret-2",
                "gmail_app_password": "gamma-secret-3", "user_name": "Bruce", "api_key": "",
                "streaming": {"netflix": {"session_token": "delta-secret-4"}}})
    assert cfg.is_secret("spotify_client_SECRET") and not cfg.is_secret("user_name")
    assert sorted(cfg.secret_values()) == ["alpha-secret-1", "beta-secret-2", "delta-secret-4",
                                           "gamma-secret-3"]
    line = log.redact("k=alpha-secret-1 t=beta-secret-2 p=gamma-secret-3 n=delta-secret-4 Bruce "
                      "AIza" + "x" * 30 + " sk-" + "a1" * 12)
    assert line == "k=*** t=*** p=*** n=*** Bruce *** ***"


def test_set_config_swaps_the_process_instance(tmp_path: Path) -> None:
    other = config.Config(tmp_path / "other.json")
    config.set_config(other)
    assert config.get_config() is other
    other.set("user_name", "Dick")
    assert json.loads((tmp_path / "other.json").read_text())["user_name"] == "Dick"
    config.set_config(None)
    assert config.get_config() is not other
