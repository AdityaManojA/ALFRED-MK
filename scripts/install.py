"""Install Alfred's packages: python scripts/install.py

Creates .venv in the repo (skip with --no-venv), installs requirements.txt as it is,
and fetches the shared wake word models (skip with --no-models). Safe to run again."""
from __future__ import annotations

import sys
import tempfile
import venv
from pathlib import Path

MIN_PYTHON = (3, 12)
# openwakeword asks for tflite-runtime, which has no Python 3.12 build. Alfred runs its
# ONNX models, so the package goes in without dependencies and these three by hand.
WAKE_PACKAGE = "openwakeword>=0.6.0"
WAKE_NEEDS = ["tqdm", "scipy", "scikit-learn"]
MARKER = ".alfred-installed"


def venv_python(root: Path) -> Path:
    sub = ("Scripts", "python.exe") if sys.platform == "win32" else ("bin", "python")
    return root.joinpath(".venv", *sub)


def without_wake_word(requirements: str) -> str:
    """requirements.txt minus its openwakeword line; the file itself is never edited."""
    return "".join(line for line in requirements.splitlines(keepends=True)
                   if not line.strip().lower().startswith("openwakeword"))


def pip_steps(python: str, filtered: Path,
              models: bool = True) -> list[tuple[str, list[str], bool]]:
    """(what it does, argv, must succeed) in the order they run."""
    pip = [python, "-m", "pip", "install", "--disable-pip-version-check"]
    steps = [("Updating pip", [*pip, "--upgrade", "pip", "wheel", "certifi"], False),
             ("Installing packages (a few minutes the first time)",
              [*pip, "-r", str(filtered)], True),
             ("Installing the wake word engine", [*pip, "--no-deps", WAKE_PACKAGE], True),
             ("Installing what the wake word engine needs", [*pip, *WAKE_NEEDS], True)]
    if models:
        steps.append(("Downloading the wake word models", [
            python, "-c", "import openwakeword.utils as u; u.download_models()"], False))
    return steps


def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else argv
    if sys.version_info < MIN_PYTHON:
        print(f"Alfred needs Python 3.12 or newer; this is {sys.version.split()[0]}.")
        return 1
    root = Path(__file__).resolve().parent.parent
    sys.path.insert(0, str(root))
    from alfred import proc                    # the one place that starts processes

    python = Path(sys.executable)
    if "--no-venv" not in args:
        python = venv_python(root)
        if not python.exists():
            print("Creating .venv")
            venv.EnvBuilder(with_pip=True).create(root / ".venv")
    with tempfile.TemporaryDirectory() as tmp:
        filtered = Path(tmp) / "requirements.txt"
        text = (root / "requirements.txt").read_text(encoding="utf-8")
        filtered.write_text(without_wake_word(text), encoding="utf-8")
        for label, step, required in pip_steps(str(python), filtered, "--no-models" not in args):
            print(f"{label} ...", flush=True)
            done = proc.run(step, timeout=3600, cwd=str(root))
            if done.ok:
                continue
            print("\n".join((done.err or done.out).strip().splitlines()[-15:]))
            if required:
                print("Install failed. Fix the error above and run this again.")
                return 1
            print("  (skipped; Alfred works without it, run this again to retry)")
    if "--no-venv" not in args:
        (root / ".venv" / MARKER).touch()
    print(f"Done. Start Alfred with: {python} -m alfred")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
