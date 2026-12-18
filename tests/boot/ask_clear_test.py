#!/usr/bin/env python3
"""The Ask box opens empty: type into it, close it, open it again.

    python3 tests/boot/ask_clear_test.py [build/aios-test.img]
"""
import os
import sys
import time

sys.path.insert(0, os.path.dirname(__file__))
from vm import VM, REPO, SLOW  # noqa: E402

IMG = sys.argv[1] if len(sys.argv) > 1 else os.path.join(REPO, "build", "aios-test.img")
EV = os.path.join(REPO, "tests", "evidence", "AI")
os.makedirs(EV, exist_ok=True)
os.environ.setdefault("MEM", "3G")
os.environ.setdefault("SMP", "4")

vm = VM(IMG, "ask").start()
try:
    vm.login(timeout=300 * SLOW)
    deadline = time.time() + 180 * SLOW
    while vm.run("test -S /run/user/1000/wayland-0", check=False)[0] != 0:
        if time.time() > deadline:
            raise TimeoutError("no desktop")
        time.sleep(3)
    time.sleep(15)
    vm.sendkey("alt-spc")
    time.sleep(4)
    vm.type("hello alethic")
    time.sleep(3)
    vm.screenshot(os.path.join(EV, "ask-1-typed.png"))
    vm.sendkey("esc")
    time.sleep(3)
    vm.sendkey("alt-spc")
    time.sleep(4)
    vm.screenshot(os.path.join(EV, "ask-2-reopened.png"))
    print("ASK_DONE", flush=True)
finally:
    vm.stop()
