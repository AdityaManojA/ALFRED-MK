"""Install and launch scripts, the docs and the CI file: parsed and driven with fakes,
nothing is installed and nothing is launched."""
from __future__ import annotations

import ast
import importlib.util
import json
import os
import plistlib
import re
import sys
from pathlib import Path

import pytest

import conftest

REPO = Path(__file__).resolve().parent.parent
SCRIPTS = REPO / "scripts"


def load(name: str):
    spec = importlib.util.spec_from_file_location(f"alfred_script_{name}", SCRIPTS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def read(*parts: str) -> str:
    return REPO.joinpath(*parts).read_bytes().decode("utf-8")


@pytest.mark.parametrize("name", ["install", "make_macos_app"])
def test_scripts_parse_and_keep_the_single_process_seam(name):
    tree = ast.parse(read("scripts", f"{name}.py"))
    imported = {a.name.split(".")[0] for n in ast.walk(tree) if isinstance(n, ast.Import)
                for a in n.names}
    imported |= {(n.module or "").split(".")[0] for n in ast.walk(tree)
                 if isinstance(n, ast.ImportFrom)}
    assert "subprocess" not in imported and "py2app" not in imported
    assert imported <= set(sys.stdlib_module_names) | {"alfred"}       # no new dependency
    # importing does nothing: the module body is only imports, constants and functions
    allowed = (ast.Import, ast.ImportFrom, ast.FunctionDef, ast.Assign, ast.Expr, ast.If)
    assert all(isinstance(node, allowed) for node in tree.body)


def test_requirements_are_filtered_in_memory_only():
    install = load("install")
    text = read("requirements.txt")
    filtered = install.without_wake_word(text)
    assert "openwakeword>=" in text and "openwakeword>=" not in filtered
    assert len(text.splitlines()) - len(filtered.splitlines()) == 1
    assert "PyQt6" in filtered and "\r" not in filtered.replace("\r\n", "\n")


def test_pip_steps_install_the_wake_word_without_its_dependencies():
    install = load("install")
    steps = install.pip_steps("py", Path("req.txt"))
    argvs = [argv for _, argv, _ in steps]
    pip = ["py", "-m", "pip", "install", "--disable-pip-version-check"]
    assert argvs[1:4] == [[*pip, "-r", "req.txt"], [*pip, "--no-deps", "openwakeword>=0.6.0"],
                          [*pip, "tqdm", "scipy", "scikit-learn"]]
    assert [required for _, _, required in steps] == [False, True, True, True, False]
    assert "download_models" in argvs[4][2]
    assert len(install.pip_steps("py", Path("req.txt"), models=False)) == 4


def test_install_runs_every_step_through_proc(fake_proc, monkeypatch, capsys):
    monkeypatch.setattr(sys, "path", list(sys.path))
    install = load("install")
    fake_proc.on(sys.executable)
    assert install.main(["--no-venv", "--no-models"]) == 0
    assert len(fake_proc.calls) == 4 and all(c[0] == sys.executable for c in fake_proc.calls)
    assert fake_proc.kw[0]["cwd"] == str(REPO) and fake_proc.kw[0]["timeout"] >= 600
    assert not Path(fake_proc.calls[1][-1]).exists()          # the filtered copy is temporary
    assert "-m alfred" in capsys.readouterr().out
    assert not (REPO / ".venv" / install.MARKER).exists() or (REPO / ".venv").is_dir()


def test_install_stops_on_a_required_failure_and_shrugs_at_an_optional_one(fake_proc,
                                                                           monkeypatch, capsys):
    monkeypatch.setattr(sys, "path", list(sys.path))
    install = load("install")
    fake_proc.on(sys.executable)
    fake_proc.on(sys.executable, "-c", code=1, err="no network")       # the model download
    assert install.main(["--no-venv"]) == 0
    assert "no network" in capsys.readouterr().out
    fake_proc.calls.clear()
    fake_proc.on(sys.executable, "-m", "pip", "install", "--disable-pip-version-check",
                 "--no-deps", code=1, err="boom")
    assert install.main(["--no-venv"]) == 1
    assert len(fake_proc.calls) == 3 and "Install failed" in capsys.readouterr().out


def test_install_refuses_an_old_python(monkeypatch, capsys, fake_proc):
    install = load("install")
    monkeypatch.setattr(install, "MIN_PYTHON", (99, 0))
    assert install.main([]) == 1 and fake_proc.calls == []
    assert "needs Python 3.12" in capsys.readouterr().out


def test_app_bundle_has_the_four_usage_descriptions(tmp_path):
    app_mod = load("make_macos_app")
    app = app_mod.build(tmp_path, REPO, "11.0.0")
    info = plistlib.loads((app / "Contents" / "Info.plist").read_bytes())
    for key in ("NSMicrophoneUsageDescription", "NSCameraUsageDescription",
                "NSLocalNetworkUsageDescription", "NSAppleEventsUsageDescription"):
        assert len(info[key]) > 20, key
    assert info["CFBundleExecutable"] == "Alfred" and info["CFBundleShortVersionString"] == "11.0.0"
    launcher = app / "Contents" / "MacOS" / "Alfred"
    body = launcher.read_bytes().decode("utf-8")
    assert body.startswith("#!/bin/bash\n") and "\r" not in body
    assert f'exec "{REPO}/scripts/run_macos.command"' in body
    if sys.platform != "win32":
        assert os.access(launcher, os.X_OK)
    assert (app / "Contents" / "Resources" / "ALFRED.icns").is_file()
    assert sorted(p.name for p in app.rglob("*") if p.is_file()) == ["ALFRED.icns", "Alfred",
                                                                     "Info.plist"]


def test_app_bundle_replaces_itself_but_never_someone_elses_app(tmp_path):
    app_mod = load("make_macos_app")
    app = app_mod.build(tmp_path, REPO, "11.0.0")
    (app / "stale.txt").write_text("x", encoding="utf-8")
    app_mod.build(tmp_path, REPO, "11.0.1")
    assert not (app / "stale.txt").exists()
    other = tmp_path / "other" / "Alfred.app" / "Contents"
    other.mkdir(parents=True)
    (other / "Info.plist").write_bytes(plistlib.dumps({"CFBundleIdentifier": "com.someone.else"}))
    with pytest.raises(FileExistsError):
        app_mod.build(tmp_path / "other", REPO, "11.0.1")
    assert (other / "Info.plist").exists()


def test_macos_launcher_sets_the_environment_and_starts_the_package():
    path = SCRIPTS / "run_macos.command"
    text = path.read_bytes().decode("utf-8")
    assert text.startswith("#!/bin/bash\n") and "\r" not in text
    for needed in ("export LANG=en_US.UTF-8", "SSL_CERT_FILE=", "REQUESTS_CA_BUNDLE=",
                   "certifi.where()", "scripts/install.py"):
        assert needed in text, needed
    assert text.rstrip().splitlines()[-1] == 'exec "$PY" -m alfred "$@"'
    assert "main.py" not in text
    if sys.platform != "win32":
        assert os.access(path, os.X_OK)


def test_readme_describes_mark_xi_and_no_dropped_feature():
    text = read("README.md")
    low = text.lower()
    for dropped in ("alexa", "echo dot", "theme", "batcomputer", "ollama", "lm studio"):
        assert dropped not in low, dropped
    for needed in ("Mark XI", "python -m alfred", "ALFRED_ROOT", "~/.alfred", "grey",
                   "wake", "docs/INSTALL.md", "## What was dropped", "## Privacy and safety"):
        assert needed in text, needed
    listed = set(re.findall(r"`([a-z_]+)`", text))
    golden = json.loads(conftest.GOLDEN.read_text(encoding="utf-8"))
    assert len(golden) == 84 and not set(golden) - listed     # every tool is in the table
    for link in re.findall(r'(?:src|href)="([^":]+)"', text):  # local media still exists
        assert REPO.joinpath(link.replace("%20", " ")).is_file(), link
    for link in re.findall(r"\]\(((?:docs/)?[A-Za-z_/]+\.md|LICENSE)\)", text):
        assert REPO.joinpath(link).is_file(), link


def test_install_guide_covers_the_wake_word_detour_and_macos_permissions():
    text = read("docs", "INSTALL.md")
    for needed in ("Python 3.12", "pip install -r", '--no-deps "openwakeword>=0.6.0"',
                   "pip install tqdm scipy scikit-learn", "**Microphone**", "**Camera**",
                   "**Accessibility**", "**Automation**", "scripts/install.py",
                   "scripts/make_macos_app.py", "ALFRED_ROOT"):
        assert needed in text, needed


def test_ci_runs_the_three_systems_on_python_312():
    text = read(".github", "workflows", "tests.yml")
    for needed in ("os: [windows-latest, ubuntu-latest, macos-latest]", 'python-version: "3.12"',
                   "QT_QPA_PLATFORM: offscreen", 'PYTHONUTF8: "1"', "pytest -q",
                   "scripts/install.py --no-venv"):
        assert needed in text, needed
    assert "\t" not in text and "\r" not in text


def test_gitignore_keeps_secrets_and_local_state_out():
    lines = read(".gitignore").splitlines()
    patterns = [line for line in lines if line.strip() and not line.startswith("#")]
    for needed in ("config/api_keys.json", "**/api_keys.json", ".env", ".venv/", "__pycache__/",
                   "memory/long_term.json", ".pytest_cache/", "*.log"):
        assert needed in patterns, needed
    # git has no trailing comments: "pattern  # note" would silently match nothing
    assert not [p for p in patterns if " #" in p]
