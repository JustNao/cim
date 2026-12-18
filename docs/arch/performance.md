# cim — Performance notes (§15)

> Part of the architecture reference split out of `AGENTS.md` (the `CLAUDE.md`
> every session loads). Section numbers are kept, so a `§N` anywhere in the
> tree or the docs still names the same text: `AGENTS.md` maps each to its file.
> Keep this file in sync when the subsystem changes.

---

## 15. Performance notes (VNC / no GPU)

Everything in this section is about making the tool fast **without** a graphics card, and
none of it is superseded by the optional GPU path (§7.1): that path is off by default on
any machine without a hardware adapter, is never used by a pane running the C++
operators, and hands work back to the CPU on any failure. A GPU is an addition here, not
a replacement — the CPU pipeline stays the one that must be fast.

Done: lazy length, persistent readers, bounded LRU cache, LUT render + memoized bounds
+ reused buffer, **cross-frame LUT reuse** (§7 — `ToneLut` per pane, so fixed-tone
playback doesn't rebuild the 64 Ki table each frame), **incremental LRU eviction** (§6 —
a recency-ordered set per `SeqCache`, no whole-cache scan/sort per over-budget tick),
per-pane histogram cache, **paced repaints** (§13, no busy-spin while
decoding/playing), **display-resolution staging** for minified panes (§7 — nearest-decimate
the synchronous render so a grid of sequences doesn't render/copy/upload full-res textures
the screen can't show; seamless across 1×), **playback decode prefetch** (§5 — overlap
decode with display so first-pass / multi-pane playback doesn't stall on decode latency,
now **fair-dispatched** across panes and **adaptive-depth** on measured decode latency),
**worker wake-ups + wall-clock playback pacing** (§13/§8 — the decode/render pools
`request_repaint` on completion, playback wakes when the next frame is actually due and
times itself on `i.time` deltas rather than the paced-repaint-poisoned `stable_dt`
(§14), so render-gated playback holds the requested fps instead of collapsing to a
fraction of it), **off-thread big plain-LUT renders** (§7 — `ASYNC_RENDER_PIXELS`, so a
playback step's tens-of-ms LUT render doesn't block an update and hitch a concurrent
pan), an **off-thread, rate-limited auto-reload watch** (§9 — the signature I/O used to
run inline on every repaint, so panning/zooming with Auto-reload on stalled the frame
60–140×/s), **parallel per-pixel work** (§7/§14 — the display render, the export
composite and the analytic scans all split across cores), and a **single CPU thread
budget** (§5.1 — one live-applied cap covering the decode *and* rayon pools, so an
instance on a shared host runs the thread count Settings shows rather than one per
core). For shared multi-user servers there's also a **">8 sequences" resource warning**
(§13) before opening a heavy number of sequences at once. Remaining candidates: minor
per-frame allocations (`Action::all()`, `grid_cells`); a per-instance cache-budget cap /
lower default for shared hosts; capping the software-GL (llvmpipe) rasterizer threads
per session (`LP_NUM_THREADS`), which is an env/deploy knob, not code; and passing
`-threads` to the export ffmpeg, whose x264 encoder still sizes itself to the machine
(a child process, so outside the budget above).

### Network mounts (shared NFS/SMB) — the read path

Sources normally live on a **shared** mount, where the picture inverts: a 4096²×u16 page
measured **~150 ms of file I/O against ~0.1 ms of CPU decode**. Everything above tunes the
0.1 ms side. Two constraints shape what's allowed on the other: the mount options are not
ours to change, and the link is shared, so the goal is **to stop wasting round trips, not to
grab bandwidth**.

What the measurements said (keep these — they overturned two plausible theories):

- A `dd` block-size sweep plateaus at **~210–280 MB/s regardless of request size**, and cim
  already achieved 213 MB/s. So the ceiling is the path (server / shared link), *not* cim's
  read shape, and **cold-path headroom is ~11%, not a multiple**. Widening concurrency was
  dropped for this reason: at ~89% of the single-stream ceiling it could only contest the
  remainder, and only by taking someone else's share.
- Kernel readahead was **already working** — cim at 512 KB reads beat cold `dd` at the same
  size (213 vs 140 MB/s) — so `posix_fadvise` was dropped too.
- **Warm page cache runs 1.1–2.6 GB/s, ~10× the cold read.** The real lever is therefore *not
  reading cold at all*, which is why the Settings cache slider now shows **how many frames the
  budget holds** (`cache_budget_frames`): at 32 MB/frame the 1.5 GiB default holds only ~48,
  so scrubbing silently evicts and re-reads.

Done, in that light: **strip-run coalescing** (§4 — `decode_strips` merges file-contiguous
strips into one read, ~68 reads/frame → 1; contiguous runs only, since bridging a gap spends
shared bandwidth on bytes we discard), **positional reads** (`read_at` uses
`read_exact_at`/`seek_read` — one syscall, no cursor, and `&File` rather than `&mut File`),
**parallel per-file offset scanning** (§4 — `SCAN_FANOUT`; safe to widen because these are
*header* reads, latency-bound, so they cost the server cheap metadata ops rather than a share
of the link), and an **auto-reload watch that backs off with file count** (§9 —
`watch_interval`; one `stat` per file meant a 500-file run aimed 2500 filesystem calls/s at a
shared server).

Not done, deliberately: **decimated reads** for minified panes would cut bandwidth hugely, but
`FrameData` is the native cache behind the value readout, histograms, stats and export (§14) —
decimating it breaks pixel accuracy, so it would need a *separate* proxy cache. **Latency-driven
auto-tuning** of thread counts is wrong here: it widens exactly when the mount is busiest.
Worth one email to whoever owns the mount, though: `rsize=65536` caps single-stream throughput
at `rsize/RTT`, and `rsize=1048576` + `nconnect=8` would be worth several times anything above.

**Profiling the pipeline (`debug.rs`).** Launch with **`CIM_DEBUG=1`** to enable a
per-stage timing profiler and a **Debug** toolbar button (both hidden otherwise, so
there's zero cost in a normal run — `debug::enabled()` reads the env var once and every
record site is gated on it). Each stage on the read→display path records into a bounded
ring buffer (last ~120 samples → last/avg/min/max): **Read (file I/O)** and **Decode
(CPU)** — split at a `TimedFile` shim under the persistent TIFF reader that accumulates
time spent inside `read`/`seek` calls (the `tiff` crate interleaves reads with
decompression, so the I/O layer is the only place the two can be told apart; carried back
per job on `Done.elapsed`/`Done.io`; an OS-page-cache hit reads as near-zero I/O, and a
standalone still can't split so it records wholly as Decode) —, **LUT / tone render** and **Operators**
(LUT_ALPHA/details, split and timed on the render worker via `RenderDone.lut_time/ops_time`,
plus the synchronous cheap-pane LUT timed in `stage`), **Texture upload** (handing the
image to egui — which only *queues* the copy), **Update** (the whole `update` CPU frame) and
**Paint** — the real cost of getting pixels to the screen: the previous frame's eframe CPU
time (`Frame::info().cpu_usage`, which stops before the swap that waits for the display)
minus its update, i.e. tessellation, the **texture uploads** and the draw, on the main thread
(egui_glow uploads synchronously from client memory: `glTexImage2D` for a `set`,
`glTexSubImage2D` for the partial updates cim writes into existing textures, §7). Paint is also split by whether its update uploaded anything
(`paint_upload` / `paint_idle`): if only the first swings, the uploads are the cost; if
both do, it is the draw or the driver — some drivers take the vsync wait inside a draw call
once their queue of pending frames is full, which then reads as paint, not as the swap.
**Frame interval** (`Metrics::interval`: wall time between two updates' starts, gaps over
`debug::INTERVAL_MAX` = 0.25 s left out as idling) and **Present** (that interval less the
previous update and paint: the swap and any other wait — on a software GL the drawing
itself, so CPU taken by workers shows here) time the frame *rate*: a drag that stutters
while every stage above stays small shows up in these two (added Dec 2026 for the operator
drag, which did exactly that).
Below the table, the texture data handed to egui per update (`Metrics::uploaded`, MiB) and
the frames waiting in the upload queue (§7.4). The `⏱ Debug` window (`draw_debug`)
tabulates them — last / avg / **std** / min / max over the recent samples, plus a lifetime
count — so the bottleneck stands out, and its **Reset** button clears every timing and the
playback counters to measure from a given moment. The window's text is **plain ASCII** (no
`…` / `·` / `—`): it is copied out to be reported, and a VNC clipboard mangles anything past
Latin-1.
