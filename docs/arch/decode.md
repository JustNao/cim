# cim — Decode pool, CPU budget & frame cache (§5–§6)

> Part of the architecture reference split out of `AGENTS.md` (the `CLAUDE.md`
> every session loads). Section numbers are kept, so a `§N` anywhere in the
> tree or the docs still names the same text: `AGENTS.md` maps each to its file.
> Keep this file in sync when the subsystem changes.

---

## 5. Background decode pool (`decoder.rs`)

- `BackgroundDecoder::new(threads)` shares one `mpsc` job queue behind a `Mutex`
  (locked only for the hand-off). The thread count is `CimApp::resolve_decode_threads`
  — this pool's share of the **CPU budget** (§5.1). A budget change is **live-applied**
  in `update` by rebuilding the pool (and clearing `inflight`, since jobs queued on the
  old pool won't land on the new one — they re-request; persistent readers reopen on
  demand).
- **Jobs addressed by stable pane `id`**, not Vec index, so results land after
  reorder/close.
- **Persistent readers.** A **TIFF** file has a small **pool** of `SeqReader`s
  (`tiff: HashMap<(pane id, file), Arc<TiffPool>>`): a job takes the most recently used
  idle one, or opens another when every one is busy, and puts it back when done (a reader
  whose decode failed is dropped). So **the pages of one file decode in parallel** on the
  workers that would otherwise serve other sequences — no thread added, never more readers
  than workers — and they share the file's `PageTable`, so each re-bases onto pages another
  found. Before, a single multi-page TIFF decoded one page at a time on one reader, which
  capped playback at 1 ÷ (read + decode) — ~40 Hz on 25 ms LZW pages — and the decode timer,
  started before the job's turn, read the queueing as decode time (110 ms against 30 ms at
  120 fps). `one_file_s_pages_decode_on_several_readers` pins the result against one walking
  reader. A **video** keeps one reader, `readers: HashMap<(pane id, 0), Arc<Slot>>`, a `Slot`
  holding its `VideoReader` (a streaming ffmpeg child can't be shared or cloned cheaply),
  served **in queue order**: a job takes a **ticket** while still holding the queue lock
  (`take_ticket`, after the epoch check, so ticket order *is* queue order) and waits for that
  number (`Slot::wait_turn`, a `Condvar`); the `Held` guard passes the reader on when
  dropped, however the job ends. A plain mutex guaranteed no order:
  on Windows one worker re-won a video's reader through a run of later frames while the
  worker holding the frame playback waited on starved, and that frame then lay behind
  the stream and cost a seek — measured on a 4K GOP-40 clip with 4 workers and 6 frames
  queued, 120 frames took **44 s** with 0.6–2.6 s stalls every few frames, against
  **2.7 s** in order. `forget(id)` drops all of a pane's readers (killing a video's
  ffmpeg child via `Drop`; a TIFF reader in use goes back to an unreachable pool). A
  `File` job has no persistent reader and takes no ticket.
  A video job's `elapsed` is timed from its turn, not its wait, so the latency EMA below
  measures decode rather than queueing.
- **Frontier probes run on their own thread and file handles** (`spawn_probe_thread`):
  `request` routes every `DecodeReq::Tiff { probe: true }` there instead of the
  ticket queue. One thread owning one `SeqReader` per `(pane id, file)` (no tickets
  needed); `forget` reaches it as an in-order `ProbeMsg::Forget`; the epoch check is
  shared. Why: "Load offsets" keeps ~`FRONTIER_PROBES` probes queued per update, each a
  small scattered read — one round trip on a network mount — and in the shared ticket
  queue every playback frame waited behind them (25 fps media playing at ~13 Hz on an
  SMB mount while discovering). The two readers share the file's `PageTable` (§3
  `SeqReader`), so after discovery a far decode re-bases instead of walking.
- `request` enqueues; `drain()` collects finished `Done` non-blocking each update.
  `Done.result: Result<Decoded>` — `Decoded::Frame` a decoded frame, `Decoded::Exists`
  a **metadata-only** frontier probe hit (`DecodeReq::Tiff { probe: true }`, page exists
  but not decoded — §4), `Decoded::End` past-end, `Err` failure.
- App side (`app/decode.rs`, state in `app/workers.rs`): `work.inflight: HashSet<(id,
  frame)>` dedupes both `request` and `probe`; `pump_decoder` drains (insert + `touch`, or
  `note_frontier` for a probe hit, or `frontier_ended`, or set pane `error`).
- **Bounds computed on the worker.** A decode request carries the whole-frame bounds the
  pane will render with (`bounds_hint`: its clip percentile, or `None` when a region or the
  Control's shared clip supplies them); the worker computes them after decoding, so they
  are memoized in the frame before it lands and `stage` never scans it on the UI thread.
- **Shown frame first.** Pages of one file decode in queue order, so `ensure_lookahead`
  queues the shown frame (when not resident) before the next page.
- **Playback prefetch (`prefetch_playback`).** While playing, each on-screen pane (plus
  the loop-driving pane) pre-decodes the next `PLAY_PREFETCH` (3) frames along the loop window
  (same walk as `advance_playback`; wraps when looping), so playback overlaps decode with
  display instead of stalling on decode latency at a not-yet-resident frame — the win grows
  with pane count, since the lock-step commit waits for the slowest pane. Requests dedupe
  via `inflight` and never go past the known length (frontier discovery stays with
  `ensure_lookahead`), so re-running it every update is cheap.
  - **Fair dispatch:** each pane's next-frame list is flattened **round-robin by
    distance** (`interleave_prefetch` — every pane's `+1`, then every pane's `+2`, …), so
    one pane's whole burst can't front-load the single decode queue and starve the pane
    that gates the commit.
  - **Adaptive depth:** `prefetch_depth` is the **lead** a frame needs — asked for one
    decode latency (`decode_ema_secs`, an always-on EMA kept in `pump_decoder`) before it
    is due, i.e. `latency ÷ interval` frames ahead, + 1 — stretched by `panes ÷ workers`
    when the panes outnumber the workers, between `PLAY_PREFETCH` (3) and `PREFETCH_CAP`
    (12). It used to divide by the workers, which left a single pane 3 frames ahead of a
    30 ms decode at 120 fps (it needs ~4.6) even once its pages could decode in parallel.

### 5.1 CPU thread budget (`cpu.rs`)

`Config.cpu_budget` is the **total** worker threads this instance may run across the
two *shared* pools, split by `cpu::split(n) -> (decode, rayon)`: decode takes a
quarter, floored at 2 and capped at 8 (decoding is as much I/O as CPU, and on a shared
mount extra readers crowd out other users); rayon takes the rest. Default **16**
(→ 4 + 12), slider range `cpu::MIN` 4 … `cpu::MAX` 64. Because it is a *total*, the
number in Settings is the number of threads the instance actually runs — the point of
the setting on a shared host. Live-applied, so a user can raise it for one heavy export
and drop it back without restarting.

**Per-pane render workers sit outside the budget** (one per open pane, §7): each is
idle unless its pane re-renders, and tying them to the budget would make opening a pane
silently slow decoding.

**Why it exists.** Rayon's *global* pool sizes itself to the machine, so before this a
64-core host gave one instance 64 threads no matter how the rest was capped — the
parallel render / composite / scans (§7, §14, `media`) all ran on it. `cpu::install(f)`
runs `f` on the budgeted pool instead; rayon resolves nested parallelism against the
pool the caller is in, so **install at thread boundaries, not at `par_iter` call
sites** — the wrapper then covers parallel calls added later, which is what stops the
cap leaking. Current install points: the render worker's per-job body (`renderer.rs`),
the export composer (`export_ui::run_export`), the stats worker's jobs (`app::stats::run`),
and the UI thread's two parallel entry points (the synchronous `stage` render,
`own_tone_curve`). The UI thread can't be wrapped wholesale — `install` runs its
closure *on a pool thread*, and eframe needs the main thread for GL.

`set_budget` swaps an `Arc<ThreadPool>` behind an `RwLock`; `install` clones the `Arc`
and **releases the lock before running**, so a resize can't deadlock against a long
render, and a replaced pool lives until its last in-flight job finishes. Sizing helpers
that read `rayon::current_num_threads` (`media::scan_band`) see the budgeted count
inside `install`, so they adapt on their own.

Replaces the old `decode_threads` knob, which capped only the decode pool. An old
config's `decode_threads` is an unknown field and simply ignored, so an instance that
had capped it comes back at the default budget.

---

## 6. Cache memory budget / LRU (`app/decode.rs::enforce_cache_budget`)

Frames are held at native bit depth and never freed by decode alone. Guard:

- `CimApp::cache_budget_bytes()` = `config.cache_budget_mb` (**default 1.5 GiB**,
  adjustable via the **Frame cache** slider in Settings, 128 MiB–32 GiB).
- `clock` increments each update; frames are `touch`ed on decode and on display →
  LRU recency. When `resident_bytes()` exceeds budget, evict the oldest frames that
  are **not currently shown** (each pane's `frame_disp(i)` is protected) until under.
  Eviction is **incremental**: each `SeqCache` keeps its resident frames in a
  recency-ordered `BTreeSet` (maintained in O(log n) by `insert`/`touch`/`evict`), and
  the budget merges per-pane `lru_evictable` peeks to pop the globally oldest — so it
  never scans/sorts the thousands of known-but-non-resident slots each over-budget tick
  (the steady-state during multi-sequence playback at the cache ceiling). The per-update
  residency queries are O(resident) or better too: `resident_count` is the LRU set's size, and
  `resident_extent` (global statistics) and `resident_runs` (the scrubber's shading) are
  memoized on a `residency` counter that insert / evict bump.
- **Bulk loads (`Pane.eager: Eager` = `Off | Full | Offsets`), driven by
  `drive_eager`:**
  - **"Load all"** (`Eager::Full`) decodes every known frame and drives the frontier
    to the end. When it exceeds the budget, `enforce_cache_budget` **downgrades it to
    `Eager::Offsets`** (sets `load_cache_exhausted`) rather than stopping — so length
    discovery **continues with metadata-only probes (headers alone)** while eviction
    keeps memory bounded. Decoding just stops adding frames the cache can't hold.
    - **Fast-forward stride** (`Playback::stride`: the user's `fast_forward` while the
      frame bar's **Step** toggle is on, else 1 — `step_on`, so it switches off and back
      without retyping; editing the value turns it on): decode only **1 of every `fast_forward` frames**; the `ff-1` between are
      **skimmed by a header probe** (`probe`, never decoded) — to skim a huge sequence
      fast and low-memory. Applies to **both**: "Load all" (`(0..known).step_by(ff)` +
      a probed frontier) *and* **playback** (§8 — `advance_playback` steps by `ff`;
      `prefetch_playback` strides to match; `ensure_lookahead` probes the frontier when
      `ff > 1` so the jumped-over frames aren't decoded). Viewing/landing on a frame
      still decodes it on demand (`stage`); `1` = every frame (unchanged). For an
      instant skim of an *undiscovered* sequence, run **Load offsets** first so the
      length is known and playback can jump freely.
  - **"Load offsets"** (`Eager::Offsets`) drives the frontier to the true end with
    **probes only** (no pixel decode, no cache pressure) — enough to complete the
    timeline / export range.
  - A **Stop** button (frame bar / export panel, shown while `decoding_all`) cancels
    either via `stop_load`.
- Stills never evict. A generated Compute sequence (§9) evicts like any sequence —
  its frames are recomputed on demand when shown again. Export decodes through its own `SeqReader`, so it's unaffected —
  but an **export-initiated "Load all"** that hits the budget raises a modal warning
  on completion (`warn_popup`) that not the whole sequence is resident (`§10`).
