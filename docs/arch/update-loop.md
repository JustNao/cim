# cim — The update loop (§13)

> Part of the architecture reference split out of `AGENTS.md` (the `CLAUDE.md`
> every session loads). Section numbers are kept, so a `§N` anywhere in the
> tree or the docs still names the same text: `AGENTS.md` maps each to its file.
> Keep this file in sync when the subsystem changes.

---

## 13. The update loop (`app/mod.rs::update`)

Each frame: apply `ui_scale`; `clock += 1` (on the **first** frame send
`ViewportCommand::Maximized(true)` — the window is **not** created maximized:
on Windows winit applies `with_maximized` at creation via `ShowWindow(SW_MAXIMIZE)`,
flashing the still-unpainted window **white** before eframe's own
hidden-until-first-frame logic can help, and Linux/Wayland often ignores the builder
flag anyway. Instead `main.rs` asks for an oversized window (eframe clamps it to the
monitor) and this command — processed after the first frame is painted — maximizes
it. On Windows the window is additionally **DWM-cloaked** in `new`
(`platform::set_cloak`) because eframe *shows* the window just **before** the first
`swap_buffers` presents it — a race the DWM intermittently loses, compositing the
still-blank window white for a few frames. A cloaked window is fully managed but
never composited, so nothing can flash; `tick` **uncloaks on the third frame**, once
a real maximized frame has been swapped, requesting repaints until then so those
first frames come even while idle); **resize both shared pools if `cpu_budget`
changed** (§5.1); `poll_opening` (add finished background opens) → `pump_decoder` →
`pump_render` (stage
finished tone renders) → `pump_dai` → `refresh_dai_filter` → `handle_input` → `advance_playback` → `drive_seek`;
`drive_eager` → `ensure_lookahead` → `prefetch_playback` (pre-decode upcoming frames while
playing, §5) → `poll_decoding_all` → `enforce_cache_budget`; clamp
`shared_frame` (and any stale `playback.prefetch`); `poll_watches` (reload any watched
pane whose source file changed and settled) then recompute any Compute pane (a deferred
`pending_recompute` button click, then `refresh_auto_compute`) — all **before**
`refresh_textures`, so a reloaded/recomputed texture (nulled by the reload/recompute)
re-renders and commits in the same lock-step group as the other panes, never drawn black
between the two; `refresh_textures`
(stage on-screen panes and, when all ready, flip them + commit a playback step, then render
the upcoming frames ahead, §7.4 — runs last so it sees settled frame/tone state, just before
drawing reads the textures); expire
the transient `status` note and `autosave_config` (write a settled Settings edit, §12);
draw the central panel (always the **whole window** —
the toolbar and bottom frame bar are anchored `Area` **overlays** floating over its
top/bottom edges, not layout panels, so hiding them via `Action::ToggleChrome` never
reflows the images; the frame bar shows whenever **any** media is a sequence), the
compute draft, windows (manager/export/settings/view-command/help), error popup, the
**">8 sequences" resource warning** (`pending_open` — Open anyway → `commit_open`,
Quit → close); apply deferred actions; `export_tick`; then a **paced repaint**.

**Transient notifications (`status`).** A single line shown **top-right in the toolbar**
at normal size (e.g. "Settings saved", "View command copied"). `update` shadows the
last value (`status_shadow`) to detect a fresh message, stamps `status_at`, and clears
it after `STATUS_TTL` (10 s) — so every `self.status = …` site, current and future,
auto-expires for free (and a `request_repaint_after` wakes an idle app to clear it).
Per-media errors are **not** this: they stay centred in their pane (`draw_pane_error`),
as does the modal `error_popup`. (There is no per-pane decode spinner — a pane holds its
last committed frame while the next one decodes / renders; see §7.)

**Paced repaint** (not `request_repaint()` at monitor rate — pure waste over VNC):
playback wakes when the **next frame is due** — `request_repaint_after(step −
playback.accum)`, not a fixed `1/fps` interval, so a render-gated commit that already
consumed part of the interval doesn't push the next frame late (while a playback step is
**in flight** awaiting its gate it instead sets a slow `DECODE_POLL` fallback, since the
worker wakes it the instant the frame lands — below); a pending background decode, an
**in-flight tone render** (`Workers::busy`), **or a running export** (which encodes on
its own thread — we just poll progress) wakes every `DECODE_POLL` (~30 fps, enough to
pick up landed frames and commit them); a fully idle app requests no repaint at all.

**Worker wake-ups.** Both the decode pool (`decoder.rs`) and the tone-render pool
(`renderer.rs`) hold a cloned `egui::Context` and call `request_repaint()` the instant a
job finishes, so a landed frame / render is drained (and, during **render-gated
playback**, committed) immediately rather than on the next paced repaint. Without this the
gate waited up to a whole frame interval for the paced tick, so playback ran at a fraction
of the requested fps whenever a frame needed a decode or an off-thread render (moving the
mouse — which forces input-driven repaints — masked it by waking the loop constantly).

Deferred actions (`pending_remove`, `pending_reload(_all)`, `pending_compute_create`,
`error_popup`) avoid mutating panes mid-draw.
