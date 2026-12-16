# cim — Testing (§16)

> Part of the architecture reference split out of `AGENTS.md` (the `CLAUDE.md`
> every session loads). Section numbers are kept, so a `§N` anywhere in the
> tree or the docs still names the same text: `AGENTS.md` maps each to its file.
> Keep this file in sync when the subsystem changes.

---

## 16. Testing

Inline `#[cfg(test)]`, run against **synthetic fixtures generated at test time**
(`src/testutil.rs` — multi-page u16 TIFFs with varying page sizes, PNG runs, a
hand-written 1-bit bilevel-mask TIFF, plus the two checked-in `.jp2` fixtures of
§1); the ffmpeg-dependent tests (MP4 encode, `media::video` probe/decode/seek
against a generated `testsrc` clip) skip when `ffmpeg` is absent, while the
ffprobe-output parsing and the seek math test without it. `media::jp2` decodes
its fixtures **bit-exactly** against the closed-form values they were written
from — 16-bit grey staying 16-bit and RGB coming back through the reversible
colour transform, both encoded by an independent implementation, so the test
pins interoperability and not just self-consistency — plus `shape_for`'s colour
space mapping (grey+alpha → mono, RGB(+A), CMYK refused), the lossy-overshoot
clamp, garbage erroring instead of panicking, and every extension in `EXTS`
being present in `LOADABLE_EXTS`. Coverage: `cli` token expansion/grouping (incl. **video dir/token/completion
exclusion**); `media` lazy length / probe
discovery / eviction (incl. **LRU peek order + shown-frame protection**), **LUT render
matches the float reference** bit-for-bit, a manual curve renders through its points on
the table, small-output arithmetic, float and 16-bit paths alike, **Colormap maps through
the palette**,
mask/intensity renders, region stats + save round-trip; **offset-anchored jump** (lands
on a mixed-shape page bit-exact with the chain walk, nothing before it discovered; an
anchor survives an in-place rewrite and is refused by a reshaped file, which then walks);
**percentile equivalence**
(whole-image == full-frame region, integer and float, with golden values);
**parallel-scan equivalence** (percentile, histogram, stack reduction and binary combine
each give bit-identical results across 1/2/3/4/8-thread rayon pools, and a region scan
still ignores pixels outside it); `cpu` **budget split** (the two shared pools never
exceed the total at any budget, out-of-range values clamp, **nested** parallel work stays
within the cap — counting the distinct workers that actually ran, since
`current_num_threads` alone wouldn't catch a job escaping to the global pool — and a
resize mid-job can't deadlock; the resizing tests share a `SERIAL` mutex because the
pool is process-global);
`renderer` **worker output == plain LUT render** when no operator library is loaded;
`render` **the operators' 16-bit input is independent of the split** (whole image,
decimated, region and a serial-sized region against a naive per-pixel reference at
1/2/4/8 threads, into a reused buffer with stale longer contents) and **the expansion
keeps the top byte** on both sinks, above and below `PAR_MIN_PX`;
`thumbs` **a thumbnail is the decimated pane render** (the preview is a
decimation of `render_lut`, not a second tone path) and `step_for` bringing every size under
`THUMB_PX` without over-decimating; `app::decode` **prefetch interleave order** + **adaptive depth**, the **texture-limit clamp**
(`texture_fit_step` brings every size within the backend's limit across a spread of limits,
and never decimates one step more than needed — a `floor` instead of a `div_ceil` leaves the
texture a texel too wide, which is a crash, not a blemish); **out-of-order probe
results can't truncate a sequence** (a batch's misses delivered before the hits ahead of
them — the ordering a walk racing a probe can genuinely produce); `app::help` inline-span parsing (every character of a line survives, an
unterminated marker stays literal); **localisation** (§12.1 — `en.yml` and `fr.yml`
carry identical, duplicate-free key sets; every literal `t!` key in the source is
defined; every bindable `Action` has an `action.<id>` entry — the three gaps that
otherwise show up only as English text or a raw key at runtime); `palette` endpoints /
diverging-centre / token round-trip; `cli` **`--share-clip` / `--tone colormap`** parsing; **JPEG 2000 levels** (the chosen
level is the *finest* that fits the budget and always brings the image under it across a
spread of budgets and sizes, an image already under it is never reduced, `0` means whole,
a tiny budget stops at the thumbnail floor rather than reducing forever, a reduced image
says so in its name, and a re-level decodes **from the kept codestream** — changing the
frame's size and no-oping when the level is unchanged);
**DAI** (`dai` — a folder with images lacking a DAI file (still run and one-page-TIFF
concatenation), a hand-named file, yaml beyond the subset, csv header skipping / decimal comma / quoted `;` / padding, the yaml
subset, the preamble-proof csv header, UTF-16 / Latin-1 decoding, `proprietary.yaml`
parsing (and the committed example), column typing (0/1 stays int) and merging across files, fuzzy ranking, float
display, name affinity and csv-vs-yaml preference, the graph's range clamp, a TIFF's rows per page, a still run binding
per-file yamls or one run-wide csv, an unreadable match reported but not fatal; and
`dai_rotation_follows_the_exported_frame` — the export's per-frame rotation adds to the
pane's); `the_dai_filter_limits_playback_and_steps` (the passing frames only, over the
frontier and the wrap, conditions added up, off, none passing) and
`a_filtered_stride_lands_on_passing_frames_only`; **`export_command_replays_to_the_same_pixels`** (a chrome-shown session's export
command, replayed windowless under a different saved config, composes the same bytes —
both an uncropped grid with rotation/labels and a Local-LUT crop; mutation-checked
against a rounded zoom and a flipped LUT switch); `cli` export-flag parsing, label-anchor
tokens, `split_command` and `parse_command`; `view` `fit_within` (a fit clear of the
bars); `export` full compose→ffmpeg encode, **two-pane parallel (scoped-thread) compose**,
**pixel-exact region crop** (incl. rotated), **multi-row grid labels anchored inside
their own cell** (the output-fraction the panel's label preview scales by), **a Computed source recomputed per
exported frame** (the composed pixels equal the same `combine_frames` done by hand on
each page, and the values move frame to frame — the export/view parity rule of §10),
**full-frame export == live LUT render** (and the same at 256×128, past `PAR_MIN_PX`, so
the **row-parallel composite** is checked against it at several thread counts),
content-only export (`content_region`
excludes background) + still background crop, **a size-mismatched overlay skipped rather
than stretched** and **a pinned region driving the exported tone** (the two §10 mirrors
that had actually drifted — the export used to stretch the overlay the view refused to
draw, and carried no region at all). `tone` covers its own maths directly:
**`frame_bounds` == the `FrameData` call it stands for** across clip on/off × region
some/none on an integer and a float frame, a **region outside the frame falling back to
whole-frame bounds**, `stretch` ignoring LUT_ALPHA, and `synced_index` holding a short
media / pinning an unsynced one / not dividing by zero. The parity/equivalence tests are
the net that guards the unified `render_display` / `percentile_rect_*` / `tone::*`
paths (§7, §10).

The typed scans are held to their per-sample originals: `the_extent_scan_matches_a_naive_fold`
and `the_level_histogram_matches_the_per_sample_formula` (every sample type, alpha, NaN / ±∞,
both sides of the parallel split — `level_histogram` folds the typed slice pixel by pixel through
`fold_pixels`, an integer frame straight into one bin per value). The app-level ones: `a_scale_change_tears_down_what_the_old_frames_built` (the one
`frames_changed` teardown moves `render_gen`, which rejects renders and decodes in flight),
`a_binary_pane_fills_as_its_inputs_land` (the Add/Sub fill skips itself while nothing in memory
moved, and resumes when it does), `pane_flags_round_trip_through_the_view_command`,
`quoted_args_split_back_whole`, `default_bindings_are_unique`,
`bucketed_matching_picks_what_an_exhaustive_search_does` (DAI), and
`concat_sequence_concatenates_pages` (which also refuses a full layout shorter than
discovery).

The network-mount read path (§15) is guarded the same way — by equivalence, since every
change there is meant to alter *only* the shape of the I/O: **strip-run coalescing**
assembles the same bytes however a page's strips split into runs (contiguous, disjoint,
and both mixed orders, against a naive strip-by-strip reference), and a multi-strip page
still decodes bit-identically to the `tiff` crate; **parallel offset scanning** keeps
counts in file order across more files than one batch holds, and an unscannable file
does not cancel a `fast_jump` that lands before it (while one that needs it still fails);
`app::watch` covers the signing back-off (flat call rate, capped). All three were
mutation-checked — misaligning the chunk assignment, and failing the whole batch instead
of the prefix, each make the relevant test fail.
