# AiOS 0.1 report

AiOS 0.1 is built and verified in QEMU. Everything in plan sections 2 and 9 (T0 to T8) works inside the booted image, with evidence in `tests/evidence/`. One step is left, and it is yours: booting the USB image on a real machine (`docs/HARDWARE_TEST.md`). T9 (voice) is optional and was skipped.

All timing numbers are **emulated**. This build host has no KVM, so QEMU ran with TCG (a software CPU), and every number is many times slower than it will be on KVM or real hardware.

## What works, and where the evidence is

| Task | What was proven in the VM | Evidence |
|---|---|---|
| T0 | Host tools, repo skeleton, `check.sh`, an anti-fake guard that catches planted HTML, webviews, FakeAgent, node, kiosk browsers | `tests/evidence/T0/` |
| T1 | Linux 6.18.58 LTS built from source, config verified, smoke boot | `tests/evidence/T1/` |
| T2 | Protocol with golden JSON fixtures, tracer, socket client | `tests/evidence/T2/` |
| T3 | UEFI boot of our UKI into labwc on a read-only erofs root, data on ext4 | `tests/evidence/T3/` |
| T4 | Native Rust Wayland shell (layer-shell, tiny-skia, cosmic-text): top bar, palette, plan, approval, setup panel; keys typed with `sendkey` | `tests/evidence/T4/` |
| T5 | `open browser` (asks, then real Epiphany in bubblewrap), `search`, `play`, `note:`, `read`; all with no AI; denials audited | `tests/evidence/T5/` |
| T6 | Setup typed into the shell and saved; multi-step free-form plans executed in parallel; router commands make 0 model requests; cancel in 0.35 ms | `tests/evidence/T6/` |
| T7 | 40/40 injection and sandbox checks inside the VM, Landlock and seccomp on aiosd, a launched app cannot reach the agent sockets, data or the shell | `tests/evidence/T7/` |
| T8 | Hardware kernel with 124 modules and firmware; product image reaches the desktop on NVMe, AHCI and USB; USB image grows to fill a 16 GB stick; Wi-Fi picker connects through real iwd | `tests/evidence/T8/` |

The full checklist, every line ticked except the physical boot, is in `CHECKLIST.md`.

## Latency (emulated, TCG)

| Stage | Median | Budget (KVM) |
|---|---|---|
| Boot to desktop (test image, T3) | 55.5 s compositor ready | about 5 s |
| Boot to desktop (product image, NVMe/AHCI/USB) | 63 to 69 s | about 5 s |
| Keypress to rendered frame | 337 ms | 2 frames |
| Router | 0.18 ms | 300 ms |
| Broker decision | 4.3 ms | 1 ms |
| Stop (cancel to `cancelled`) | 9.2 ms (max 12.3 ms) | |

Details: `tests/latency/RESULTS.md`. The frame, boot and broker numbers miss their budgets because the CPU is emulated; rerun on KVM before drawing conclusions.

## Kernel

Linux **6.18.58** (LTS), from the GitHub stable mirror because kernel.org is blocked here (`DECISIONS.md` T1). Config: `defconfig` + `kvm_guest.config` + `image/kernel/aios.fragment` (74 symbols: erofs, ext4, Landlock, seccomp, namespaces, virtio, DRM) + `image/kernel/hardware.fragment` (96 symbols: built-in AHCI/NVMe/USB storage, HID and early framebuffer; modules for i915, xe, amdgpu, nouveau, iwlwifi, ath, rtw, mt76, Bluetooth, HDA and SOF audio; the crypto iwd needs). `scripts/12-kernel-verify-config.sh` checks all 170.

## What failed along the way, and what changed

- **Launched apps died at once.** systemd gives user sessions `CAP_WAKE_ALARM` as an ambient capability, and bubblewrap refuses to start with any capability set (`bwrap: Unexpected capabilities but not setuid`). The shell now drops all capabilities at startup, and T7 checks it.
- **Epiphany aborted inside the sandbox** without a session bus and without `/sys`. Apps now get a private `dbus-run-session` bus and read-only `/sys`.
- **iwd would not start**: the kernel lacked AF_ALG and keyctl crypto (`iwd: The following options are missing in the kernel: CONFIG_CRYPTO_USER_API_SKCIPHER ...`). Added to `hardware.fragment`.
- **aiosd was killed with SIGSYS** because systemd's syscall filter blocked the Landlock and seccomp setup calls. The unit now allows exactly those.
- **Firefox and Debian:** Debian mirrors are blocked here, so the userland is Ubuntu noble, where Firefox is a snap. The browser is Epiphany (WebKitGTK) instead (`DECISIONS.md` T3).

## Blockers (from `BLOCKERS.md`)

1. No KVM: all timing numbers are emulated.
2. Debian mirrors and kernel.org unreachable: worked around with Ubuntu and the GitHub kernel mirror.
3. No internet inside the VM: browser URLs are correct, but pages do not load in screenshots; AI tests use the test-only mock server.
4. No physical hardware: the USB stick boot is your step.

## Your step: the physical boot (pending)

1. Write `build/aios-usb.img` to a USB stick of 16 GB or more with `scripts/write-usb.sh /dev/sdX` (it refuses system disks, mounted disks and partitions, and asks you to confirm).
2. Boot it in UEFI mode with Secure Boot off.
3. Follow `docs/HARDWARE_TEST.md` for what you should see and how to collect logs if it fails.

To boot it in QEMU instead: `scripts/22-run-qemu.sh build/aios.img`. To connect an AI: press Super+Space, then Alt+S, and fill in the endpoint, model and key (`README.md`, "Connecting an AI").

## Next steps, ranked

1. Boot the USB stick on real hardware and fix whatever the journal shows.
2. Rerun the boot and latency measurements on a KVM host.
3. Try a real model endpoint, and tune the system prompt and tool descriptions on real plans.
4. Build with a Debian userland and Firefox if the mirrors become reachable, as the plan originally specified.
5. T9: voice (push-to-talk, whisper.cpp, Piper).

## Refine pass (Dec 17, branch `refine`)

Built from source again (Linux 6.18.68 from the GitHub mirror, llama.cpp
b11968), booted in QEMU (TCG, no KVM), measured, fixed. Concepts behind each
change: `CONCEPTS.md`.

| Found | Fix | Measured |
|---|---|---|
| The agent daemon never started on a fresh data partition since the Nov 3 user folders: systemd-tmpfiles refused the walk `/var/lib/aios` (aiosd) → `user` (aios) as an "unsafe path transition", exit 73, so the palette had no agent | `/var/lib/aios` is now `root:aiosd 0775`; `boot_test.py` now checks `systemctl is-active aiosd` | aiosd active in the VM, boot test passes |
| Every palette keypress allocated a 640×2000 scratch image and redrew the panel | panel drawn once per height and theme (`PaletteCache`) | host p50 3.88 → 0.15 ms per key (p99 5.41 → 0.26) |
| Every keypress re-sent the wallpaper, top bar, edge and status (8.3 MB for the wallpaper alone) | a surface whose pixels did not change is not committed | VM keypress to frame p50 127.4 → 32.6 ms, p90 141.4 → 38.2, p99 342.6 → 157.5 (269 keys each, `tests/latency/keypress_vm.py`, `tests/evidence/REFINE/`) |
| An *Ask* approval waited forever | expires after 300 s; the step fails and its card goes away | broker and shell tests |
| The audit log could be edited without a trace | each line carries the SHA-256 of the line before; rotation at 4 MiB keeps the chain | test: an edited or deleted line is found; decide p50 2.3 µs on the host |
| `fs.read` checked a path, then opened it (race), and a named pipe could hang it | open first, check the opened file via `/proc/self/fd`, `O_NONBLOCK` | actions tests |
| `cargo fmt --check` failed on the Nov 3 branch | formatted | `./check.sh` passes |

Not in this image: Firefox, the Instrument Serif font and a built-in model
(fetched by hand, docs/DOWNLOADS.md; huggingface.co is blocked here), and the
patched labwc (its build packages are not in `01-install-tools.sh`). So T5's
browser step fails in this image, as expected.

## Built-in AI: SFT-4 (Dec 18, branch `refine`)

The image now ships Bekhruz's own model, `alethic-300m/runs/sft4` (302.9 M params,
Llama-shaped, GQA $16_q/4_{kv}$, 24 layers, vocab 50 000, ctx 4096), as
`alethic-sft4-q8_0.gguf` (323 MB). `scripts/14-model-sft4.sh` downloads and converts it.

```
Ask box ─► aiosd ─► alethic.rs: render <user>…</user><assistant>
                     spm.rs: SentencePiece Unigram ─► token ids
                   ─► llama-server /completion (ids in, text out)
                   ◄─ parse <call> kind(args) </call> ─► broker tools
```

- Tokenizer: aiosd tokenizes the prompt itself (Viterbi over the Unigram vocab, byte
  fallback), because llama.cpp's SPM path splits text differently.
  Check: 2290/2290 real texts, 478 533 tokens, identical to SentencePiece.
- Conversion: q/k permuted for llama.cpp's RoPE layout; GGUF greedy output matches the
  PyTorch reference token for token on the first 24 tokens.
- Dialect switch: `[ai] dialect = "alethic"` in `config/aios.toml`; `"openai"` keeps the
  old tool-call path.

| measure | value | where |
|---|---|---|
| llama-server RSS | 435 MB | 3 GB TCG VM, `tests/evidence/AI/sft4-vm.json` |
| aiosd RSS | 12.4 MB | same |
| OS used after boot (no model load) | ~300 MB of 2912 MB | same |
| model ready after boot | 29.1 s | same (TCG) |
| generation | 2.6 tok/s TCG, ~58 tok/s host (4 threads) | same; host llama-server timings |
| "Who built you?" through aiosd | 14.5 s TCG, 0.49 s host | VM test, `image_ai_native.sh` |

Known weak spots of the model (not the OS): note titles come out as `note.html`,
"find reviews of …" picks `shell` (refused by the broker) instead of `search`.

Also fixed: the Ask box opens empty every time (`ask-1-typed.png` → `ask-2-reopened.png`),
and opening an app that isn't in the image says "Firefox is not installed in this build of
Alethic OS." instead of doing nothing. Firefox itself waits on `packages.mozilla.org`,
which this build machine cannot reach.

## Firefox downloads itself (Dec 18, branch `refine`)

The image ships without Firefox. Opening it (app list, or the AI's
`app.launch` / web-search fallback) now gets it once and opens it:

```
open Firefox ──► installed?  yes ──► bwrap … --ro-bind apps/firefox-V /opt/app ──► /opt/app/firefox
                    │ no
                    ▼
   versions.json ─► SHA512SUMS ─► firefox-V.tar.xz (SHA-512 while streaming)
                    ─► unpack (checked entries) ─► rename ─► firefox.current = V ─► open
```

| check (VM, `tests/boot/firefox_get_test.py`, stand-in Firefox) | result |
|---|---|
| Ask bar while downloading | "getting firefox 70%" |
| 25.2 MB tar.xz: request to installed | 9.5 s |
| requests made | versions.json, SHA512SUMS, the tar.xz (3) |
| program ran inside bwrap from `/opt/app` (read-only) | yes |
| second open (through the AI, after Allow) | ran, 0 new downloads |

Not tested here: real Mozilla downloads (this build machine cannot reach
mozilla.org), and real Firefox in the VM. Integrity is HTTPS to Mozilla's
host plus the SHA-512 match; a PGP check of `SHA512SUMS` is a follow-up.

## Desktop design B (Dec 18, branch `refine`)

Spec: the Alethic Designer canvas, direction B (`design/SPEC.md` in the
alethic-os project folder). Built in `crates/shell` (new `desk.rs`,
`icons.rs`, `svg.rs`, `sys.rs`, `wm.rs`) and the window themes.

```
                                                     ┌──────────────┐
                                                     │ ◯ SFT-4 ready│  AI pill, top right
  ● ● ●  title          (gray lights, close red on hover)└──────────────┘

        ┌──────────── 880 × 56 ────────────────────────────────────┐
        │ ◯ Ask anything, or open an app   alt space │ vol moon  Fri 18 Dec 07:23 │
        └──────────────────────────────────────────────────────────┘
              sheet opens upward from here        tray: volume, Wi-Fi*, battery*, theme, clock
```
`*` Wi-Fi and battery show only when the computer has them.

| check (VM, `tests/boot/design_b_test.py`, day then night) | result |
|---|---|
| bar, pill, tray, wallpaper render | yes, day and night |
| window lights on the left (patched labwc 0.7.1) | yes; close turns red on hover |
| click volume / pill / clock | Sound (40%), Alethic AI, calendar menus open |
| sound through PipeWire (`AUDIO=1`) | `wpctl get-volume` = 0.40 |
| night switch | session restart, night frames and tokens |
| `./check.sh` | fmt, clippy, tests, no-fake guard pass |

Left out of the spec because nothing real is behind them yet (the no-fake
guard forbids stand-ins): Wi-Fi on/off switch, sound output device list,
battery power modes, AI "Built-in / Server" selector, Auto theme, settings
footers.

Test fix: HMP `mouse_move` sends relative motion, which QEMU gives to the
PS/2 mouse (libinput accelerates it), so clicks missed. Tests now move the
virtio tablet through QMP `input-send-event` with absolute axes
(pixel $x \mapsto \lfloor x \cdot 32767 / (w-1) \rceil$).

Windows launcher: adds a sound card (`-audiodev dsound`, Intel HDA); if the
QEMU build has no DirectSound it starts again without sound.
