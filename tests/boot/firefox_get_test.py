#!/usr/bin/env python3
"""Firefox downloads itself the first time it is opened.

The test image's /etc/aios/firefox-source points at this host
(10.0.2.2:8765 from inside QEMU's user network). Here we serve a stand-in
"Firefox": the same files Mozilla publishes (versions.json, SHA512SUMS,
linux-x86_64/en-US/firefox-V.tar.xz), but the program inside is a small
script that notes its arguments and opens a terminal window, so the test
can see that the OS started it.

    python3 tests/boot/firefox_get_test.py [build/aios-test.img]

Checks:
  1. the top bar / Ask box show the download progress (screenshot)
  2. /var/lib/aios/apps/firefox-V exists and firefox.current says V
  3. the stand-in ran inside the app sandbox (its note file exists)
  4. a second open starts at once, without downloading again
"""
import hashlib
import http.server
import io
import json
import lzma
import os
import sys
import tarfile
import threading
import time

sys.path.insert(0, os.path.dirname(__file__))
from vm import VM, REPO, SLOW  # noqa: E402

IMG = sys.argv[1] if len(sys.argv) > 1 else os.path.join(REPO, "build", "aios-test.img")
EV = os.path.join(REPO, "tests", "evidence", "firefox")
os.makedirs(EV, exist_ok=True)
os.environ.setdefault("MEM", "3G")
os.environ.setdefault("SMP", "4")
VERSION = "146.0.1"
PORT = 8765

# The stand-in program. It runs with HOME inside the app's sandbox folder.
STANDIN = b"""#!/bin/sh
echo "args: $*" > "$HOME/standin-ran.txt"
exec /usr/bin/foot -T "stand-in firefox" sh -c 'echo stand-in firefox; sleep 600'
"""


def make_tarball():
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w") as tar:
        def add(name, data, mode):
            info = tarfile.TarInfo(name)
            info.size = len(data)
            info.mode = mode
            tar.addfile(info, io.BytesIO(data))
        d = tarfile.TarInfo("firefox")
        d.type = tarfile.DIRTYPE
        d.mode = 0o755
        tar.addfile(d)
        add("firefox/firefox", STANDIN, 0o755)
        # Padding, so the download takes long enough to see the progress.
        add("firefox/omni.ja", os.urandom(24 * 1024 * 1024), 0o644)
    return lzma.compress(raw.getvalue(), preset=0)


TARBALL = make_tarball()
TAR_PATH = f"linux-x86_64/en-US/firefox-{VERSION}.tar.xz"
SUMS = (f"{'0' * 128}  linux-x86_64/en-US/firefox-{VERSION}.tar.bz2\n"
        f"{hashlib.sha512(TARBALL).hexdigest()}  {TAR_PATH}\n").encode()
FILES = {
    "/versions.json": json.dumps({"LATEST_FIREFOX_VERSION": VERSION}).encode(),
    f"/releases/{VERSION}/SHA512SUMS": SUMS,
    f"/releases/{VERSION}/{TAR_PATH}": TARBALL,
}
HITS = []


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        HITS.append(self.path)
        body = FILES.get(self.path)
        if body is None:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        # Send slowly (about 4 MB/s) so the progress line is visible.
        for i in range(0, len(body), 256 * 1024):
            self.wfile.write(body[i:i + 256 * 1024])
            if len(body) > 1 << 20:
                time.sleep(0.06)

    def log_message(self, *a):
        pass


server = http.server.ThreadingHTTPServer(("0.0.0.0", PORT), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
print(f"serving stand-in Firefox {VERSION}: {len(TARBALL) / 1e6:.1f} MB tar.xz", flush=True)

vm = VM(IMG, "firefox").start()
result = {"version": VERSION, "tarball_bytes": len(TARBALL)}
try:
    vm.login(timeout=300 * SLOW)
    deadline = time.time() + 180 * SLOW
    while vm.run("test -S /run/user/1000/wayland-0", check=False)[0] != 0:
        if time.time() > deadline:
            raise TimeoutError("no desktop")
        time.sleep(3)
    time.sleep(15)
    rc, out = vm.run("ls /var/lib/aios/apps 2>&1; stat -c '%U %a' /var/lib/aios/apps", check=False)
    result["apps_dir_before"] = out.strip()

    # 1. Open Firefox from the Ask box's app list ("firefox" + Enter).
    vm.sendkey("alt-spc")
    time.sleep(4)
    vm.type("firefox")
    time.sleep(2)
    vm.sendkey("ret")
    t_open = time.time()
    shots = []
    for i in range(12):
        time.sleep(4)
        p = os.path.join(EV, f"progress-{i}.png")
        vm.screenshot(p)
        shots.append(p)
        rc, _ = vm.run("test -f /var/lib/aios/apps/firefox.current", check=False)
        if rc == 0:
            break
    # 2. Installed in its own versioned folder.
    deadline = time.time() + 600 * SLOW
    while vm.run("test -f /var/lib/aios/apps/firefox.current", check=False)[0] != 0:
        if time.time() > deadline:
            raise TimeoutError("Firefox was not installed")
        time.sleep(3)
    result["install_seconds"] = round(time.time() - t_open, 1)
    rc, out = vm.run("cat /var/lib/aios/apps/firefox.current; ls -la /var/lib/aios/apps/", check=False)
    result["apps_after"] = out.strip()
    assert VERSION in out, out
    # 3. The stand-in ran (the launcher started it after the install).
    deadline = time.time() + 120 * SLOW
    note = ""
    while time.time() < deadline:
        rc, note = vm.run("cat /home/aios/.apps/browser/standin-ran.txt 2>/dev/null"
                          " || find /home/aios -name standin-ran.txt -exec cat {} +", check=False)
        if "args" in note:
            break
        time.sleep(3)
    result["standin_note"] = note.strip()
    assert "args" in note, "stand-in did not run"
    time.sleep(5)
    vm.screenshot(os.path.join(EV, "opened.png"))
    rc, out = vm.run("pgrep -a foot | head -3; pgrep -a bwrap | head -3", check=False)
    result["processes"] = out.strip()
    # 4. Second open, through the AI this time ("open firefox", then Allow):
    #    it starts the installed copy, with no new download.
    hits_before = len(HITS)
    vm.run("pkill -f 'stand-in firefox'; rm -f /home/aios/.apps/browser/standin-ran.txt", check=False)
    time.sleep(2)
    vm.sendkey("alt-spc")
    time.sleep(4)
    vm.type("open firefox")
    vm.sendkey("ret")
    # The plan needs Allow (alt a). Press it every 15 s until the
    # stand-in runs; an extra alt a with nothing pending does nothing.
    t0 = time.time()
    again = ""
    shot = False
    while time.time() - t0 < 300:
        time.sleep(15)
        if not shot:
            vm.screenshot(os.path.join(EV, "second-approval.png"))
            shot = True
        vm.sendkey("alt-a")
        time.sleep(5)
        rc, again = vm.run("cat /home/aios/.apps/browser/standin-ran.txt 2>/dev/null", check=False)
        if "args" in again:
            break
    result["second_open_seconds"] = round(time.time() - t0, 1)
    vm.screenshot(os.path.join(EV, "second-open.png"))
    result["second_open_ran"] = "args" in again
    result["downloads_on_second_open"] = sum(1 for h in HITS[hits_before:] if h.endswith(".tar.xz"))
    result["requests"] = HITS
    print("FIREFOX_RESULT " + json.dumps(result), flush=True)
finally:
    vm.stop()
    server.shutdown()
    with open(os.path.join(EV, "firefox-get.json"), "w") as f:
        json.dump(result, f, indent=1)
