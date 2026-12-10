"""Tests for `tools/screenshots compare`: run with `uv run --with pillow --with pytest pytest tools/screenshots_test.py`."""
import importlib.machinery, importlib.util, pathlib, subprocess

import pytest

from PIL import Image

path = pathlib.Path(__file__).with_name("screenshots")
spec = importlib.util.spec_from_loader("screenshots", importlib.machinery.SourceFileLoader("screenshots", str(path)))
tool = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tool)


def test_a_small_drift_passes_and_a_changed_window_fails():
    base = Image.new("RGB", (200, 100), (30, 30, 40))
    near = base.copy()
    near.paste((33, 30, 40), (0, 0, 200, 100))  # a few levels: anti-aliasing, not a change
    moved = base.copy()
    moved.paste((250, 250, 250), (0, 0, 60, 100))  # 30% of the window differs
    assert tool.judge(near, base)[0] == 0
    assert tool.judge(moved, base)[0] > tool.BAD


def test_a_different_size_is_a_mismatch():
    assert tool.judge(Image.new("RGB", (10, 10)), Image.new("RGB", (11, 10))) is None


def names(**over):
    base = {"sidebar_heading": "Machines", "settings_tabs": ["General", "Network"], "new_machine_fields": ["Engine", "Model"], "install_steps": ["Release", "Media"],
            "about": ["About Origami", "Version 0.6.2"], "dialog_titles": ["New machine", "Settings"], "toolbar_tooltips": ["Open the main menu"]}
    return {p: {**base, **over.get(p, {})} for p in ("linux", "macos", "windows")}


def test_apps_that_name_things_alike_pass_and_windows_may_show_fewer_tabs():
    assert tool.differences(names(windows={"settings_tabs": ["Network"]})) == []


def test_a_different_heading_field_order_tab_or_step_is_reported():
    assert tool.differences(names(macos={"sidebar_heading": "Library"}))
    assert tool.differences(names(windows={"new_machine_fields": ["Model", "Engine"]}))
    assert tool.differences(names(macos={"settings_tabs": ["General", "System Information", "Network"]}))
    assert tool.differences(names(windows={"settings_tabs": ["Processor and memory"]}))
    assert tool.differences(names(linux={"install_steps": ["Release"]}))


def test_the_method_step_is_not_compared_because_it_depends_on_the_machine():
    assert tool.differences(names(linux={"install_steps": ["Release", "Method", "Media"]})) == []


def test_about_and_dialog_titles_must_match_and_the_version_may_differ():
    assert tool.differences(names(macos={"about": ["About Origami", "Version 0.6.3"]})) == []
    assert tool.differences(names(macos={"about": ["About Origami", "0.6.2"]}))
    assert tool.differences(names(windows={"dialog_titles": ["New Machine", "Settings"]}))
    assert tool.differences(names(windows={"toolbar_tooltips": ["Open menu"]}))


def test_every_android_picture_says_what_to_show():
    assert set(tool.ANDROID_SCREENS) == set(tool.SETS["android"])


def test_android_pictures_are_taken_in_order_from_the_device(tmp_path, monkeypatch):
    shots = []

    def fake_run(argv, **kw):
        assert argv[:5] == ["adb", "-s", "SERIAL", "exec-out", "screencap"]
        shots.append(argv)
        return subprocess.CompletedProcess(argv, 0, stdout=b"PNG%d" % len(shots))

    prompts = []
    monkeypatch.setattr(tool.subprocess, "run", fake_run)
    tool.capture_android("SERIAL", tmp_path, ask=prompts.append)
    names = tool.SETS["android"]
    assert [p.split(":")[0] for p in prompts] == names
    assert [(tmp_path / f"{n}.png").read_bytes() for n in names] == [b"PNG%d" % i for i in range(1, len(names) + 1)]


def test_a_folder_missing_an_android_picture_is_refused(tmp_path):
    with pytest.raises(SystemExit):
        tool.collect(tmp_path, "android")
