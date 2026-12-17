#!/usr/bin/env python3
"""Keypress-to-frame latency in the booted test image: open the palette,
type a 67-character line and erase it, twice (268 keys), and read the
shell's key_to_frame trace lines from the journal.

    python3 tests/latency/keypress_vm.py OUT.json
"""
import sys, os, time, json, re, statistics
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "boot"))
from vm import VM, REPO, SLOW
vm = VM(os.path.join(REPO, "build", "aios-test.img"), "keylat", log_dir=os.path.join(REPO, "logs")).start()
try:
    vm.login(timeout=120)
    for _ in range(90):
        if vm.run("pgrep -x aios-shell", check=False)[0] == 0: break
        time.sleep(2)
    time.sleep(15)
    vm.run("journalctl --rotate >/dev/null 2>&1; true", check=False)
    since = vm.run("date +%s", check=False)[1].strip()
    vm.run("runuser -u aios -- env XDG_RUNTIME_DIR=/run/user/1000 aios-shell --show-palette", check=False)
    time.sleep(4)
    text = "open the notes and show me what i wrote about the trip to samarkand"
    for rnd in range(2):
        vm.type(text, delay=0.25)
        time.sleep(3)
        for _ in range(len(text)):
            vm.sendkey("backspace"); time.sleep(0.25)
        time.sleep(3)
    out = vm.run(f"journalctl -t aios-shell --since=@{since} -o cat --no-pager | grep key_to_frame", check=False)[1]
    xs = sorted(float(m) for m in re.findall(r"key_to_frame ([0-9.]+) ms", out))
    q = lambda p: xs[min(len(xs)-1, int(p*len(xs)))]
    res = {"n": len(xs), "p50": q(0.5), "p90": q(0.9), "p99": q(0.99), "min": xs[0], "max": xs[-1]}
    print(json.dumps(res))
    open(sys.argv[1], "w").write(json.dumps({"summary": res, "samples": xs}))
finally:
    vm.stop()
