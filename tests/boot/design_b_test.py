#!/usr/bin/env python3
"""Design B on the real desktop: the bottom bar, the AI pill, a tray menu,
a window with the three lights on the left, sound through PipeWire, then
the same after switching to night.

    python3 tests/boot/design_b_test.py [build/aios-test.img]

Screenshots go to tests/evidence/design-b/.
"""
import os
import sys
import time

sys.path.insert(0, os.path.dirname(__file__))
from vm import VM, REPO, SLOW  # noqa: E402

IMG = sys.argv[1] if len(sys.argv) > 1 else os.path.join(REPO, "build", "aios-test.img")
EV = os.path.join(REPO, "tests", "evidence", "design-b")
os.makedirs(EV, exist_ok=True)
os.environ.setdefault("MEM", "3G")
os.environ.setdefault("SMP", "4")
os.environ.setdefault("AUDIO", "1")

AS_USER = ("runuser -u aios -- env XDG_RUNTIME_DIR=/run/user/1000 "
           "WAYLAND_DISPLAY=wayland-0 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus ")


def wait_desktop(vm):
    deadline = time.time() + 180 * SLOW
    while vm.run("test -S /run/user/1000/wayland-0", check=False)[0] != 0:
        if time.time() > deadline:
            raise TimeoutError("no desktop")
        time.sleep(3)
    time.sleep(15)


def point(vm, x, y):
    """Put the pointer at screen pixel (x, y) through the absolute tablet."""
    r = vm.pointer(x, y)
    if "error" in r:
        raise RuntimeError(r)


def click(vm, x, y):
    point(vm, x, y)
    time.sleep(0.4)
    vm.button(True)
    time.sleep(0.15)
    vm.button(False)


def shots(vm, tag):
    vm.screenshot(os.path.join(EV, f"{tag}-1-desktop.png"))
    # Open the Terminal the way a person does: Ask, its name, enter.
    vm.sendkey("alt-spc")
    time.sleep(3)
    vm.type("terminal")
    time.sleep(2)
    vm.screenshot(os.path.join(EV, f"{tag}-2a-apps.png"))
    vm.sendkey("ret")
    time.sleep(6)
    vm.screenshot(os.path.join(EV, f"{tag}-2-window.png"))
    # Hover the close light (left-most): it turns red with its x.
    point(vm, 309, 111)
    time.sleep(1.5)
    vm.screenshot(os.path.join(EV, f"{tag}-2b-close-hover.png"))
    # The volume icon in the tray opens the Sound menu above it.
    click(vm, 886, 751)
    time.sleep(2)
    vm.screenshot(os.path.join(EV, f"{tag}-4-sound-menu.png"))
    vm.sendkey("esc")
    time.sleep(1)
    # The pill opens the AI menu under it.
    click(vm, 1190, 35)
    time.sleep(2)
    vm.screenshot(os.path.join(EV, f"{tag}-5-ai-menu.png"))
    vm.sendkey("esc")
    time.sleep(1)
    click(vm, 1003, 751)
    time.sleep(2)
    vm.screenshot(os.path.join(EV, f"{tag}-6-calendar.png"))
    vm.sendkey("esc")
    time.sleep(1)
    vm.sendkey("alt-spc")
    time.sleep(3)
    vm.type("what can you do")
    time.sleep(2)
    vm.screenshot(os.path.join(EV, f"{tag}-3-sheet.png"))
    vm.sendkey("esc")
    time.sleep(2)


vm = VM(IMG, "designb").start()
try:
    vm.login(timeout=300 * SLOW)
    wait_desktop(vm)
    rc, out = vm.run(AS_USER + "wpctl get-volume @DEFAULT_AUDIO_SINK@", check=False)
    print("WPCTL", rc, out.strip(), flush=True)
    rc, out = vm.run("cat /proc/fb; " + AS_USER + "sh -c 'echo $LABWC_PID'", check=False)
    shots(vm, "day")
    # Night: the same files the tray's theme switch writes, then a fresh
    # session so the shell and labwc both start in night.
    vm.run(AS_USER + "sh -c 'mkdir -p ~/.local/state/aios ~/.local/share/themes && "
           "echo night > ~/.local/state/aios/theme && "
           "ln -sfn /usr/share/themes/aios-night ~/.local/share/themes/aios'", check=False)
    vm.run("systemctl restart aios-session", check=False)
    time.sleep(3)
    wait_desktop(vm)
    shots(vm, "night")
    print("DESIGN_DONE", flush=True)
finally:
    vm.stop()
