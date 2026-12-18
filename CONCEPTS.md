# Concepts behind the `refine` branch

One entry per idea in the code changed on this branch. Each entry: what it
is, a small picture, the numbers, and where it lives.

## 1. Percentiles: p50, p90, p99

Time the same action $n$ times and sort the results $t_{(1)} \le \dots \le t_{(n)}$.
The $p$-th percentile is the value below which $p\%$ of runs fall:

$$p_{q} = t_{(\lceil q \cdot n \rceil)}$$

```
 fastest                    p50          p90    p99  slowest
 |---------------------------|-------------|------|----|
                     half the runs     9 in 10   99 in 100
```

p50 is the usual feel; p99 is the stutter you notice. Every number on this
branch is reported as p50 / p90 / p99.

## 2. Palette background cache

Before, every keypress in the palette did:

```
new 640 x 2000 scratch  ->  draw panel + text  ->  copy 640 x h  ->  draw onto frame
   0.24 ms                                        0.09 ms           1.36 ms
```

The panel (rounded box, shadow) is the same on every key; only the text
changes. Now the panel is drawn once per (height, theme) and kept; each key
copies that panel and draws only the text on it.

| per keypress | p50 | p90 | p99 |
|---|---|---|---|
| before | 3.88 ms | 4.20 ms | 5.41 ms |
| after | 0.15 ms | 0.19 ms | 0.26 ms |

$3.88 / 0.15 \approx 26\times$ less CPU per key. Code:
`crates/shell/src/ui.rs` (`PaletteCache`, `draw_palette_cached`).

## 3. Skipping frames that did not change

A keypress marks every surface as dirty: wallpaper, top bar, edge, status,
palette. Only the palette really changed. Sending a frame costs a copy and
a colour conversion of every pixel:

$$1920 \times 1080 \times 4\ \text{bytes} = 8.3\ \text{MB}$$

for the wallpaper alone, on every key. Now each surface keeps the last
pixels it sent. If the new pixels are equal, nothing is sent:

```
key -> redraw surface -> same pixels as last time? --yes--> skip (0 bytes)
                                                  \--no---> send frame
```

Code: `crates/shell/src/app.rs` (`Surface::shown`).

## 4. Hash-chained audit log

Every line of `audit.log` now carries `prev`, the SHA-256 of the line before:

$$\text{prev}_{i+1} = \mathrm{SHA256}(\text{line}_i)$$

```
line 1 {.., prev: 000..0}
          |  sha256
          v
line 2 {.., prev: 3fa1..}
          |  sha256
          v
line 3 {.., prev: 9c07..}
```

Change one byte of line 2 and its hash changes, so line 3's `prev` no
longer matches: the check stops at line 3. Delete line 2 and line 3's
`prev` points at a hash nobody has. To hide an edit you must rewrite every
later line, and any copy of a later hash (a backup, a screenshot) exposes it.
SHA-256 has $2^{256}$ outputs, so finding another line with the same hash
is out of reach.

When the file passes 4 MiB it is renamed to `audit.log.1` and a new file
starts; the chain continues across the two files. Cost per decision on the
host: p50 2.3 µs, p99 7.0 µs (20,000 runs, `crates/broker/examples/decide_bench.rs`).
Code: `crates/broker/src/lib.rs` (`line_hash`, `verify_chain`, `AuditState`).

## 5. Approvals that expire

A step with risk *Ask* waits for your answer. Before, it waited forever: a
forgotten card could be approved hours later, when the screen and your
intent had changed. Now:

```
ask --------------------- 300 s --------------------> expired: not run
  \-- you answer in time --> run or refuse
```

An answer that arrives after 300 s is refused, the step is marked failed,
and the shell removes that step's card. Code: `Broker::wait`
(`APPROVAL_TIMEOUT`), `crates/shell/src/ui.rs` (`StepFailed`).

## 6. Open, then check (closing a file-read race)

`fs.read` must only read files inside the readable folders. The old order:

```
t0  check: /user/docs/todo.txt is inside /user      ok
t1  (another program swaps /user/docs for a link to /etc)
t2  open /user/docs/todo.txt   -> actually opens /etc/...
```

Between the check (t0) and the open (t2) the path can change: a
*time-of-check to time-of-use* race. The new order opens first, then asks
the kernel which file it really opened (`/proc/self/fd/N`), and checks
that. The opened file cannot change under us, so the check and the read
are about the same file. Opening with `O_NONBLOCK` also stops a named pipe
from hanging the read. Code: `crates/actions/src/fsread.rs`.

## 7. Never-list that ignores case and spaces

The broker refuses some actions outright (risk *Never*) by name prefix.
Before, `"  Shell.Exec"` did not match `shell.` and fell through to
*unknown action* (an approval card) instead of a flat refusal. No handler
would run it, so this is a second wall, not a hole. Now the name is trimmed
and lower-cased before the check.

## 8. Unigram tokenizer: the best split by Viterbi

SFT-4's tokenizer is a SentencePiece **Unigram** model: 50,000 pieces, each
with a score $s(p) = \log P(p)$. A text is split into the pieces whose
scores add up highest:

$$\text{split}(x) = \arg\max_{p_1 \dots p_k = x} \sum_{i=1}^{k} s(p_i)$$

Viterbi does it in one pass left to right: `best[j]` is the best total for
the first $j$ characters, and each piece that ends at $j$ is tried.

```
text:   ▁ w o r l d
best:   0 . . . . . .
         \___▁world___/   s = -9.1  -> best[6] = -9.1   (one piece wins)
         \_▁w_/\_or_/\_ld_/ s = -4.0 -5.2 -4.8 = -14.0
```

$$\text{best}[j] = \max_{i<j,\ x[i..j] \in V} \big(\text{best}[i] + s(x[i..j])\big)$$

Cost: $O(n \cdot L)$ for $n$ characters and longest piece $L$. Why aiosd has
its own (`crates/aiosd/src/spm.rs`): llama.cpp's built-in SentencePiece
code splits `world` as `w/or/ld`, so the model would see token ids it was
never trained on. Ours matched Google's `sentencepiece` on **2290 / 2290**
texts (478,533 tokens). One mismatch remained until the scores were stored
at full `f32` precision: two splits tied at 6 decimals.

## 9. Byte fallback

A character with no piece (an emoji, a rare script) is not lost: it is
written as its UTF-8 bytes, each a piece `<0xAB>`.

```
"é" not in vocab ->  UTF-8  C3 A9  ->  <0xC3> <0xA9>
```

So every string maps to tokens, and $256$ byte pieces cover everything the
other $49,744$ do not.

## 10. RoPE halves vs pairs (the q/k permute)

RoPE rotates each query/key vector by an angle that grows with position
$m$: $\theta_i = 10000^{-2i/d}$, pair $i$ turned by $m\theta_i$.

$$\begin{pmatrix} x'_a \\ x'_b \end{pmatrix} =
\begin{pmatrix} \cos m\theta_i & -\sin m\theta_i \\ \sin m\theta_i & \cos m\theta_i \end{pmatrix}
\begin{pmatrix} x_a \\ x_b \end{pmatrix}$$

Which two numbers form "pair $i$" differs:

```
SFT-4 (halves):   a = x[i],   b = x[i + 32]      x0..x31 | x32..x63
llama.cpp (pairs): a = x[2i], b = x[2i + 1]       (x0 x1)(x2 x3)...
```

Same maths, different layout. The converter (`tools/sft4/convert_sft4.py`,
`permute`) reorders the rows of $W_q$ and $W_k$ once, so llama.cpp's pairs
are SFT-4's halves. Check: the GGUF and a numpy copy of SFT-4's PyTorch
code wrote the same 24 tokens, with the same top-5 ids.

## 11. Q8_0 quantization

Weights go in blocks of 32. Each block keeps one scale $d$ (fp16) and 32
signed bytes $q_j$:

$$d = \frac{\max_j |w_j|}{127}, \qquad q_j = \text{round}(w_j / d), \qquad \hat w_j = d \cdot q_j$$

Bits per weight: $(32 \cdot 8 + 16) / 32 = 8.5$, against 32 for fp32.

| file | size | same answer as fp32 (10 prompts, 120 tokens) | gen tok/s (host, 4 threads) |
|---|---|---|---|
| fp32 | 1,212 MB | 10 / 10 | 33.7 |
| Q8_0 | 323 MB | 9 / 10 | 58.3 |
| Q4_K_M | 194 MB | 4 / 10 | 76.2 |

Q8_0 is shipped: $3.75\times$ smaller and $1.7\times$ faster, and it nearly
never changes a greedy answer. Q4_K_M changed 6 of 10.

## 12. Two dialects in one agent

aiosd's planner speaks OpenAI chat JSON (`ai.rs`). SFT-4 was trained on
plain text:

```
<user>\nRead notes.txt\n</user>\n<assistant>\n
<call> read(notes.txt, 1-100) </call>\n          <- model
<result>\n1 Buy milk\n</result>\n               <- aiosd
notes.txt has 1 line: "Buy milk".\n</assistant> <- model
```

`alethic.rs` sits between them: `render` turns messages into this text,
`parse` turns the first `<call>` back into a tool call, and every call goes
through the same broker as before:

| SFT-4 call | aiosd action | broker |
|---|---|---|
| `search(q, wikipedia)` | `web.search {query: q}` | allowed |
| `read(path, a-b)` | `fs.read {path}` | allowed in read roots |
| `write(name)` + body | `notes.create {title, body}` | allowed |
| `shell(cmd)` | `shell.exec` | never |

`[ai] dialect = "alethic"` picks it; any other model keeps `openai`.

## 13. An app that downloads itself (`actions/getapp.rs`)

The disk image has no Firefox. The first time you open it, the session
fetches it from Mozilla and keeps it on the data partition:

```
product-details.mozilla.org/1.0/firefox_versions.json
   └─ LATEST_FIREFOX_VERSION = "V"          (digits and dots only)
archive.mozilla.org/pub/firefox/releases/V/SHA512SUMS
   └─ line "<128 hex>  linux-x86_64/en-US/firefox-V.tar.xz"
archive.mozilla.org/pub/firefox/releases/V/linux-x86_64/en-US/firefox-V.tar.xz
   └─ streamed to .firefox-V.tar.xz.part, hashed while it arrives
```

Order matters: nothing is unpacked until the hash matches.

## 14. SHA-512 check while streaming

SHA-512 maps any file to 512 bits. Reading the download in chunks
$c_1, c_2, \dots, c_n$, the hasher keeps a running state, so

$$H(c_1 \Vert c_2 \Vert \dots \Vert c_n) = \text{finish}(\text{update}(\dots\text{update}(s_0, c_1)\dots, c_n))$$

and the file is never read twice. Changing even one bit changes about half
of the 512 output bits, so a wrong or cut-off file fails the check: the
chance of a random file matching is $2^{-512}$.

What it proves: the file is the one Mozilla listed. What it does not
prove: that the list itself is Mozilla's. Here HTTPS to Mozilla's own host
covers that; a PGP signature check on `SHA512SUMS` would add a second key.

## 15. Safe unpacking

`firefox-V.tar.xz` = tar archive inside xz compression. Each tar entry is
checked before it is written:

| entry | kept when |
|---|---|
| regular file | path starts `firefox/`, no `..`, not absolute |
| directory | same |
| symlink | target is relative and stays inside `firefox/` |
| anything else (device, fifo, hard link) | never |

It unpacks into `.staging-V`, then one `rename` makes it `firefox-V`. A
rename inside one folder is atomic: you see either nothing or the whole
app, never half.

## 16. Side-by-side versions

```
/var/lib/aios/apps/
  firefox-146.0/        <- previous, kept for one update
  firefox-146.0.1/      <- current
  firefox.current       <- "146.0.1"  (written to .tmp, then renamed)
  firefox.checked       <- touched after each check; mtime = last check
```

An update never touches the folder in use. Once a day (mtime older than
$24 \times 3600$ s) opening Firefox also checks quietly for a newer one.

## 17. Running a downloaded app read-only

The launcher's bubblewrap command gains one mount, after the empty `/var`:

```
--ro-bind /var/lib/aios/apps/firefox-V  /opt/app
program = /opt/app/firefox
```

Firefox can read its own files but cannot change them, and it still sees
no other part of `/var/lib/aios`.

## 18. SVG path data, and arcs as cubic curves (`shell/src/svg.rs`)

The tray icons, the mark and the wallpaper come from the design canvas as
SVG `d="…"` strings. The shell reads them itself, so it draws the very
shapes that were designed. A path is a list of pen commands:

```
M 10 15.8      move the pen (no line)
L 14 12        straight line          l = same, relative to the pen
C x1 y1 x2 y2 x y   cubic Bezier      S = cubic whose first handle mirrors the last
A rx ry rot large sweep x y           elliptical arc
Z              close the shape
```

tiny-skia draws lines and Beziers, not arcs. So each arc is turned into its
centre form (SVG spec F.6.5) and then into cubic pieces of at most $90°$.
A $90°$ circular arc of radius $r$ is drawn by a cubic whose two handles
have length

$$k = \tfrac{4}{3}\tan\!\left(\tfrac{\theta}{4}\right) r, \qquad \theta = 90° \Rightarrow k \approx 0.5523\,r$$

```
        handle k
   P0 ●──────○
               \
                ○  handle k
                |
                ● P1      the curve stays within 0.03 % of the circle
```

Check: the Wi-Fi arc with centre $y = 15.8$ and $r = 11.6$ must reach
$15.8 - 11.6 = 4.2$ at its top; the test `arc_reaches_its_end_point` checks it.

## 19. A soft shadow from 10 rounded rectangles (`gfx::shadow`, `lift`)

The design's shadow `lift` is a blur. Real blur reads every pixel around
every pixel. The shell instead stacks 10 rounded rectangles, each a little
bigger, all with the same small alpha $a$:

```
  layer 10 ┌──────────────┐   biggest, faint
  layer  5   ┌──────────┐
  layer  1     ┌──────┐     smallest
               │ card │     the middle is covered by all 10 layers
```

Where all $n = 10$ layers overlap, the alpha adds up like this:

$$1 - (1 - a)^n = \alpha \quad\Rightarrow\quad a = 1 - (1-\alpha)^{1/n}$$

For the day lift's big layer, $\alpha = 0.12$: $a = 1 - 0.88^{0.1} = 0.0127$.
Near the card the shadow is $0.12$; at the outer edge only one layer
covers, $0.0127$. That fall-off is the blur, at about 10 fills.

## 20. Layer-shell surfaces: anchors, margins, exclusive zone (`shell/src/app.rs`)

The shell's pieces are Wayland *layer-shell* surfaces. Each one says which
screen edges it sticks to (anchors), how far from them (margins), and how
much space windows must leave free (exclusive zone).

```
 ┌────────────────────────────────────────┐
 │                            [ SFT-4 ready ]  Pill: anchor TOP|RIGHT
 │                                        │
 │      ┌──── sheet 880 ────┐             │  Card: anchor BOTTOM, margin 54
 │      └───────────────────┘             │
 │   [ Ask anything ……   vol  moon  clock ]  Bar: anchor BOTTOM, 928 x 100
 └────────────────────────────────────────┘       exclusive zone 76
```

The bar surface is 928 x 100 but the bar itself is 880 x 56; the extra
pixels hold its shadow. The exclusive zone is 76 = 56 + 20: windows stop
20 px above the bar. A tray menu is anchored BOTTOM|LEFT, with

$$\text{left} = \operatorname{clamp}\!\left(c - \tfrac{w}{2},\ 20,\ W - 20 - w\right) - 20$$

where $c$ is the icon's centre on screen, $w$ the menu's width and $W$ the
screen's width; the last $-20$ is the shadow pad.

## 21. Input regions and the click catcher

A surface with a shadow is bigger than what you see. Clicks on the shadow
must fall through to the window below. Each surface sets an *input region*:
only the bar's 880 x 56 rectangle, only the pill, only the card.

To close a menu with a click anywhere else, an open menu adds one more
surface, the *catcher*: full screen, fully transparent, anchored to all
four edges, exclusive zone $-1$ (ignore the bar's zone, cover everything).
Its input region is the screen minus two holes:

```
 catcher input = screen − bar rect − pill rect
 click lands on the catcher  -> close the menu
 click lands in a hole       -> goes to the bar or the pill as usual
```

So a click on another tray icon switches menus in one click.

## 22. Day and night for window frames (`shell/src/wm.rs`)

labwc draws title bars and the three window lights from a theme folder. It
looks for `themes/aios` in two places, the first one found wins:

```
1. ~/.local/share/themes/aios        (the user's)
2. /usr/share/themes/aios            (day, in the image)
```

Night is `/usr/share/themes/aios-night`. Switching to night makes a link
`~/.local/share/themes/aios -> /usr/share/themes/aios-night`; day removes
it. Then the shell sends labwc `SIGHUP` (labwc puts its own process id in
`$LABWC_PID`), and labwc reloads its theme: every window frame changes at
once. The choice is kept in `~/.local/state/aios/theme`.

The lights are 26 x 26 SVG boxes placed edge to edge. The circles sit
off-centre so they are 20 px apart: close at $x = 19$, minimise at
$26 + 13 = 39$, maximise at $52 + 7 = 59$. Files are made by
`scripts/gen-window-themes.py`.

## 23. Sound through `wpctl`, battery through sysfs (`shell/src/sys.rs`)

Volume is PipeWire's default output. The shell runs

```
wpctl get-volume @DEFAULT_AUDIO_SINK@     ->  "Volume: 0.40"  or  "Volume: 0.40 [MUTED]"
wpctl set-volume @DEFAULT_AUDIO_SINK@ 0.60
wpctl set-mute   @DEFAULT_AUDIO_SINK@ toggle
```

If `wpctl` finds no output, the Sound menu says "No sound device found."
The battery is read from files the kernel keeps:

```
/sys/class/power_supply/BAT0/capacity   82
/sys/class/power_supply/BAT0/status     Discharging
```

No `BAT*` folder means no battery: the tray hides the battery icon (a VM or
a desktop PC). The same rule hides Wi-Fi when there is no Wi-Fi adapter.

## 24. Cached card shape with a mask (`desk::CardCache`)

A menu card is a rounded rectangle with a shadow. Typing in the sheet only
changes the text. So the card's background (shadow and rounded fill) and
its rounded *mask* are drawn once per (width, height, theme) and kept:

```
key -> draw text on a plain scratch (cw x 520)
    -> copy cached background
    -> paint scratch through the rounded mask onto it
```

A mask is one byte per pixel, 0 to 255: how much of the source shows. The
rounded corners are 0 outside the curve, so the square scratch becomes a
rounded card without drawing the shape again.
