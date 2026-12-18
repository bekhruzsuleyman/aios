#!/usr/bin/env python3
"""The built-in AI (Alethic SFT-4) inside the test image, sized like a
small laptop VM (MEM=3G, SMP=4 by default): memory of llama-server and
aiosd, generation speed, and real requests through aiosd.

    python3 tests/boot/sft4_vm_test.py [build/aios-test.img]
"""
import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(__file__))
os.environ.setdefault("MEM", "3G")
os.environ.setdefault("SMP", "4")
from vm import VM, REPO, KVM, SLOW  # noqa: E402

IMG = sys.argv[1] if len(sys.argv) > 1 else os.path.join(REPO, "build", "aios-test.img")
EV = os.path.join(REPO, "tests", "evidence", "AI")
os.makedirs(EV, exist_ok=True)
CLIENT = "/usr/local/libexec/aios-test/aios-testkit-client"
out = {"accel": "kvm" if KVM else "tcg (emulated)", "mem": os.environ["MEM"], "smp": os.environ["SMP"]}


def wait_until(vm, cmd, timeout, every=5):
    deadline = time.time() + timeout * SLOW
    while time.time() < deadline:
        code, o = vm.run(cmd, check=False, timeout=60)
        if code == 0:
            return o
        time.sleep(every)
    raise TimeoutError(cmd)


def http(path, body_file=None):
    """A shell command doing one HTTP/1.0 request to llama-server (the image
    has no curl)."""
    if body_file is None:
        req = f'printf "GET {path} HTTP/1.0\\r\\n\\r\\n" >&3'
    else:
        req = (f'printf "POST {path} HTTP/1.0\\r\\nContent-Type: application/json\\r\\n'
               f'Content-Length: %s\\r\\n\\r\\n" $(wc -c < {body_file}) >&3; cat {body_file} >&3')
    return f"bash -c 'exec 3<>/dev/tcp/127.0.0.1/8180 && {req} && cat <&3'"


def rss_mb(vm, name):
    _, o = vm.run(f"ps -C {name} -o rss= | head -n1", check=False)
    return round(int(o.strip() or 0) / 1024, 1)


vm = VM(IMG, "sft4").start()
try:
    t0 = time.time()
    vm.login(timeout=300 * SLOW)
    wait_until(vm, http("/health") + " | grep -q ok", 300)
    out["llm_ready_s"] = round(time.time() - t0, 1)
    _, mem = vm.run("free -m | sed -n 2p", check=False)
    out["free_after_boot"] = mem.strip()
    # Raw speed: one completion straight to llama-server.
    body = json.dumps({"prompt": "<user>\nWho built you?\n</user>\n<assistant>\n",
                       "n_predict": 64, "temperature": 0, "stop": ["</assistant>"]})
    vm.run(f"printf '%s' '{body}' > /tmp/req.json", check=False)
    _, o = vm.run(http("/completion", "/tmp/req.json"), timeout=600 * SLOW, check=False)
    r = json.loads(o[o.index("{"):])
    out["raw_answer"] = r["content"]
    out["prompt_tok_s"] = round(r["timings"]["prompt_per_second"], 1)
    out["gen_tok_s"] = round(r["timings"]["predicted_per_second"], 1)
    out["llama_rss_mb"] = rss_mb(vm, "llama-server")
    # Through aiosd, as the Ask box does it.
    sock = "/run/aios/agent.sock"
    runs = []
    for q in ["Who built you?", "Read notes.txt", "search wikipedia for the Aral Sea"]:
        t = time.time()
        _, o = vm.run(f"{CLIENT} run {sock} '{q}' --timeout-s 600 2>&1 | grep -E 'plan_created|answer|SUMMARY' | tail -3",
                      check=False, timeout=700 * SLOW)
        runs.append({"ask": q, "s": round(time.time() - t, 1), "out": o.strip()[-600:]})
    out["aiosd"] = runs
    out["aiosd_rss_mb"] = rss_mb(vm, "aiosd")
    out["llama_rss_after_mb"] = rss_mb(vm, "llama-server")
    _, mem = vm.run("free -m | sed -n 2p", check=False)
    out["free_after_runs"] = mem.strip()
finally:
    vm.stop()
    with open(os.path.join(EV, "sft4-vm.json"), "w") as f:
        json.dump(out, f, indent=1)
    print(json.dumps(out, indent=1))
