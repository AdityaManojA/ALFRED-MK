from __future__ import annotations

import os
from pathlib import Path

import pytest

import alfred.tools.files  # noqa: F401  (registers the tools)
from alfred import paths, store
from alfred.bus import ShowContent
from alfred.platform import PlatformError
from alfred.tools import registry

PNG = b"\x89PNG\r\n\x1a\n" + b"0" * 32


@pytest.fixture
def home() -> Path:
    """The temp OS home with the usual folders, as guard resolves it."""
    root = Path(os.path.realpath(Path.home()))
    for name in ("Desktop", "Documents", "Downloads"):
        (root / name).mkdir()
    return root


@pytest.fixture
def call_tool(ctx):
    """conftest's call_tool takes the tool as 'name', which file_controller also uses."""
    return lambda tool, **args: registry.call(tool, args, ctx).text


def test_schemas_match_legacy(assert_matches_legacy):
    for name in ("file_controller", "search_documents", "storage_report", "desktop_control"):
        assert_matches_legacy(name)


def test_open_reveal_list_info_read(call_tool, home, fake_platform, fake_bus):
    note = home / "Downloads" / "note.txt"
    note.write_text("hello there")
    (home / "Desktop" / "sub").mkdir()
    assert call_tool("file_controller", action="open", name="note.txt") == "Opened note.txt."
    assert fake_platform.called("open_path") == [(str(note),)]
    call_tool("file_controller", action="explore", path="downloads/note.txt")
    assert fake_platform.called("reveal") == [(str(note),)]
    listing = call_tool("file_controller", action="list", path="downloads")
    assert "note.txt (11 bytes)" in listing and fake_bus.last(ShowContent).title == "Downloads"
    assert "11 bytes" in call_tool("file_controller", action="info", path=str(note))
    assert call_tool("file_controller", action="read", path="downloads", name="note.txt") == \
        "hello there"
    note.write_text("x" * 9000)
    capped = call_tool("file_controller", action="read", path=str(note))
    assert capped.endswith("(The file continues.)") and len(capped) < 4100
    assert call_tool("file_controller", action="open", name="nope.txt") == \
        "I cannot find nope.txt."


def test_delete_goes_to_trash_and_never_unlinks(call_tool, home, fake_platform):
    doomed = home / "Desktop" / "old.txt"
    doomed.write_text("x")
    assert call_tool("file_controller", action="delete", name="old.txt") == \
        "Moved old.txt to the Trash."
    assert fake_platform.called("trash") == [(str(doomed),)]
    assert doomed.exists()                      # the fake Trash moved nothing; we did not unlink
    assert "Trash" in store.undo()


def test_delete_failure_is_a_sentence(call_tool, home, fake_platform):
    (home / "Desktop" / "old.txt").write_text("x")
    fake_platform.answers["trash"] = PlatformError("I could not move that to the Trash.")
    assert call_tool("file_controller", action="delete", name="old.txt") == \
        "I could not move that to the Trash."
    assert store.undo_labels() == []


@pytest.mark.parametrize("path", ["desktop", "home", "documents", "downloads"])
def test_protected_roots_are_refused(call_tool, home, fake_platform, path):
    for action, extra in (("delete", {}), ("move", {"destination": "documents/x"}),
                          ("rename", {"new_name": "x"})):
        assert "protected folder" in call_tool("file_controller", action=action, path=path,
                                               **extra)
    assert fake_platform.called("trash") == [] and (home / "Desktop").is_dir()


def test_write_outside_home_and_secrets_are_refused(call_tool, home, tmp_paths):
    outside = tmp_paths / "elsewhere.txt"
    for action in ("write", "create_file"):
        assert call_tool("file_controller", action=action, path=str(outside), content="x") == \
            "I am not allowed to write there."
    assert call_tool("file_controller", action="create_folder", path="/tmp/alfred-nope") == \
        "I am not allowed to write there."
    assert not outside.exists() and not Path("/tmp/alfred-nope").exists()
    (home / "Desktop" / "a.txt").write_text("a")
    assert call_tool("file_controller", action="copy", name="a.txt",
                     destination=str(tmp_paths / "data" / "config")) == \
        "I am not allowed to write there."
    secrets = paths.secrets_file()
    secrets.parent.mkdir(parents=True, exist_ok=True)
    secrets.write_text("KEY=1")
    keys = home / "Documents" / "api_keys.json"
    keys.write_text("{}")
    for target in (secrets, keys):
        for action in ("read", "open", "copy", "delete"):
            assert call_tool("file_controller", action=action, path=str(target),
                             destination="desktop") == "I am not allowed to open that."


def test_create_write_append_and_undo(call_tool, home, fake_platform):
    f = home / "Desktop" / "todo.txt"
    assert call_tool("file_controller", action="create_file", name="todo.txt",
                     content="one") == "Created todo.txt in Desktop."
    assert call_tool("file_controller", action="write", name="todo.txt", content="two") \
        .startswith("Replaced todo.txt")
    call_tool("file_controller", action="write", name="todo.txt", content="!", append=True)
    assert f.read_text() == "two!"
    assert store.undo() == "Restored the previous todo.txt." and f.read_text() == "two"
    assert store.undo() == "Restored the previous todo.txt." and f.read_text() == "one"
    assert store.undo() == "Moved todo.txt to the Trash."     # undoing the create
    assert fake_platform.called("trash") == [(str(f),)]
    assert not list((home / "Desktop").glob("*.tmp-*"))


def test_folder_move_copy_rename_each_undo(call_tool, home, fake_platform):
    desk = home / "Desktop"
    (desk / "a.txt").write_text("a")
    assert call_tool("file_controller", action="create_folder", name="box/inner") == \
        "Created the folder inner."
    assert store.undo() == "Removed the folder inner." and not (desk / "box").exists()

    assert call_tool("file_controller", action="move", name="a.txt",
                     destination="documents") == "Moved a.txt to Documents."
    assert (home / "Documents" / "a.txt").exists() and not (desk / "a.txt").exists()
    assert store.undo() == "Moved 1 item back." and (desk / "a.txt").exists()

    assert call_tool("file_controller", action="rename", name="a.txt", new_name="b.txt") == \
        "Renamed a.txt to b.txt."
    store.undo()
    assert (desk / "a.txt").exists() and not (desk / "b.txt").exists()

    assert call_tool("file_controller", action="copy", name="a.txt",
                     destination="documents/copy.txt") == "Copied a.txt to Documents."
    assert (home / "Documents" / "copy.txt").read_text() == "a"
    store.undo()
    assert fake_platform.called("trash") == [(str(home / "Documents" / "copy.txt"),)]
    assert store.undo_labels() == []

    (home / "Documents" / "a.txt").write_text("other")
    assert call_tool("file_controller", action="move", name="a.txt",
                     destination="documents") == "a.txt already exists there."
    assert (home / "Documents" / "a.txt").read_text() == "other"
    assert call_tool("file_controller", action="move", name="a.txt") == "Where should it go?"


def test_find_largest_and_disk_usage(call_tool, home):
    docs = home / "Documents"
    (docs / "deep").mkdir()
    (docs / "deep" / "Report Final.pdf").write_bytes(b"x" * 5000)
    (docs / "report.txt").write_bytes(b"x" * 10)
    (docs / "node_modules").mkdir()
    (docs / "node_modules" / "report.js").write_text("x")
    found = call_tool("file_controller", action="find", path="documents", name="report")
    assert found.startswith("Found 2 in Documents") and "node_modules" not in found
    assert call_tool("file_controller", action="find", path="documents", name="report",
                     extension="pdf").count("\n") == 1
    assert "no matching" in call_tool("file_controller", action="find", path="documents",
                                      name="zzz")
    big = call_tool("file_controller", action="largest", path="documents", count=1)
    assert "Report Final.pdf (5.0 KB) in deep" in big and "report.txt" not in big
    assert " free of " in call_tool("file_controller", action="disk_usage")
    assert "Unknown action" in call_tool("file_controller", action="launch")


def _fill_desktop(home: Path) -> Path:
    desk = home / "Desktop"
    for name in ("a.png", "b.pdf", "c.xyz", ".hidden", "link.webloc"):
        (desk / name).write_text(name)
    (desk / "Keep").mkdir()
    return desk


def test_organize_desktop_is_one_undo(call_tool, home):
    desk = _fill_desktop(home)
    assert call_tool("file_controller", action="organize_desktop").startswith("Moved 3 files")
    assert (desk / "Images" / "a.png").exists() and (desk / "Documents" / "b.pdf").exists()
    assert (desk / "Others" / "c.xyz").exists() and (desk / "link.webloc").exists()
    assert store.undo_labels() == ["organize the Desktop"]
    assert store.undo() == "Moved 3 items back."
    assert sorted(p.name for p in desk.iterdir()) == \
        [".hidden", "Keep", "a.png", "b.pdf", "c.xyz", "link.webloc"]
    assert "no loose files" not in call_tool("desktop_control", action="stats")


def test_desktop_organize_by_date_clean_list_stats(call_tool, home):
    desk = _fill_desktop(home)
    assert "3 loose files and 1 folders" in call_tool("desktop_control", action="stats")
    assert "a.png" in call_tool("desktop_control", action="list")
    os.utime(desk / "a.png", (1_700_000_000, 1_700_000_000))      # November 2023
    call_tool("desktop_control", action="organize", mode="by_date")
    assert (desk / "2023-11" / "a.png").exists()
    store.undo()
    assert (desk / "a.png").exists() and not (desk / "2023-11").exists()
    assert "Desktop Archive" in call_tool("desktop_control", action="clean")
    archive = next(p for p in desk.iterdir() if p.name.startswith("Desktop Archive"))
    assert len(list(archive.iterdir())) == 3 and len(store.undo_labels()) == 1
    store.undo()
    assert not archive.exists() and (desk / "b.pdf").exists()
    assert call_tool("desktop_control", action="clean") and store.undo()
    assert call_tool("desktop_control", action="organize", mode="sideways").startswith("Unknown")


def test_desktop_unknown_action_and_task_run_nothing(call_tool, home, fake_llm):
    out = call_tool("desktop_control", action="task", task="delete everything")
    assert out.startswith("I cannot do 'task'") and fake_llm.prompts == []


def test_wallpaper_from_file_and_url(call_tool, home, fake_platform, fake_http):
    pic = home / "Desktop" / "bg.png"
    pic.write_bytes(PNG)
    assert call_tool("desktop_control", action="wallpaper", path="desktop/bg.png") == \
        "The wallpaper is set."
    fake_http.on("example.com/pic", content=PNG)
    assert call_tool("desktop_control", action="wallpaper_url",
                     url="https://example.com/pic") == "The wallpaper is set."
    saved = Path(fake_platform.called("set_wallpaper")[1][0])
    assert saved.parent == paths.home_root() / "wallpapers" and saved.suffix == ".png"
    assert saved.read_bytes() == PNG and len(list(saved.parent.iterdir())) == 1


def test_wallpaper_failures_are_sentences(call_tool, home, fake_platform, fake_http):
    fake_http.on("example.com/page", text="<html>")
    fake_http.on("down.example", error=ConnectionError())
    assert call_tool("desktop_control", action="wallpaper_url",
                     url="https://example.com/page") == "That link is not a picture I can use."
    assert "down.example" in call_tool("desktop_control", action="wallpaper",
                                       url="https://down.example/a.png")
    assert call_tool("desktop_control", action="wallpaper_url", url="file:///etc/passwd") == \
        "That is not a web address."
    (home / "Desktop" / "notes.txt").write_text("x")
    assert "JPEG" in call_tool("desktop_control", action="wallpaper", path="desktop/notes.txt")
    assert fake_platform.called("set_wallpaper") == []
    (home / "Desktop" / "bg.png").write_bytes(PNG)
    fake_platform.answers["set_wallpaper"] = PlatformError()
    assert call_tool("desktop_control", action="wallpaper", path="desktop/bg.png") == \
        "That is not supported on this system."


def test_search_documents(call_tool, home, fake_bus):
    (home / "Documents" / "lease.txt").write_text("The Deposit is due in March.")
    (home / "Downloads" / "other.md").write_text("deposit only")
    (home / "Desktop" / "api_keys.json").write_text('{"deposit": "march"}')
    (home / "Desktop" / "photo.png").write_bytes(b"deposit march")
    big = home / "Documents" / "big.txt"
    big.write_text("deposit march" + " " * 2_000_001)
    out = call_tool("search_documents", words="deposit MARCH")
    assert out.startswith("1 file mention deposit march") and out.endswith("lease.txt")
    assert fake_bus.last(ShowContent).title == "Files containing deposit march"
    assert call_tool("search_documents", words="deposit", folder="downloads").endswith("other.md")
    assert call_tool("search_documents", words="unicorn") == "No text file mentions unicorn."
    assert big.exists() and (home / "Documents" / "lease.txt").read_text().startswith("The")


def test_storage_report(call_tool, home, fake_bus):
    dl = home / "Downloads"
    (dl / "games").mkdir()
    (dl / "games" / "big.bin").write_bytes(b"x" * 3000)
    (dl / "small.txt").write_bytes(b"x" * 10)
    out = call_tool("storage_report")
    assert "Downloads holds 3.0 KB in 2 files." in out
    assert "Biggest folders: games (3.0 KB)." in out and "games/big.bin (3.0 KB)" in out
    assert out.startswith("Disk: ") and fake_bus.last(ShowContent).title == "Storage"
    assert call_tool("storage_report", folder="downloads/missing") == "I cannot find missing."
    assert registry.get("storage_report").once_per_request
