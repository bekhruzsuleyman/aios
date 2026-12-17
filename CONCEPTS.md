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
