//! The display-bounds maths shared by the **live view** and the **export**.
//!
//! `agents.md` §10 states the rule this module exists to enforce: what an
//! exported frame shows must be what the panes showed at that timeline position.
//! Both sides therefore have to answer the same three questions — *does this
//! pane clip?*, *over what region?*, *which frame does it show at time `t`?* —
//! and they used to answer them with hand-written mirrors of each other
//! (`export::frame_bounds` "mirroring" `own_tone_bounds`, `src_index` mirroring
//! `frame_disp`, and two byte-identical copies of the region's pixel clamp, now `media::Zone::bounds`). A mirror only
//! holds while someone maintains it, and drift here is invisible: the panes and
//! the video simply disagree.
//!
//! So the maths lives here, once. What deliberately stays on each side is the
//! *state*: the view reads live panes, the export reads an owned snapshot, and
//! the export worker must never touch UI-thread-owned `Media` (§10/§14). This
//! module unifies the functions, not the ownership — it borrows nothing but a
//! frame and plain parameters, so both callers can reach it.

use crate::media::{FrameData, Pixels, Zone};
use crate::settings::{ContrastMode, ToneOptions};
use crate::timeline::TimeMap;

/// How a pane's tone stretches a frame's own values onto the display levels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stretch {
    /// The sample type's nominal range (0..=255, 0..=65535; a float's extent).
    /// What a full-range tone maps: the operators take their input over it,
    /// and Raw shows an 8-bit frame 1:1.
    Full,
    /// The frame's own min/max — Linear / Colormap with the clip off. An 8-bit
    /// frame keeps its nominal range, so it still displays 1:1.
    Extent,
    /// Clip this per-tail percentile off each end.
    Clip(f32),
    /// An integer frame shown through its `keep` bits only (Transformations >
    /// Bits, some bit off): the kept bits' whole range, `0` to every kept bit
    /// up to the frame's highest one set — a bit plane at full contrast,
    /// whatever the clip or a region would say.
    Bits(u16),
}

/// The stretch a pane's tone applies to each frame.
///
/// An operator tone (LUT_ALPHA / Boost) or Raw always takes the full range — the
/// operators compute their own contrast — so the clip toggle doesn't apply to
/// it. Linear and Colormap share the same bounds: the clip percentile when it is
/// on, else the frame's min/max.
pub fn stretch(contrast: ContrastMode, tone: &ToneOptions) -> Stretch {
    if contrast.full_range() {
        Stretch::Full
    } else if tone.clip.enabled {
        Stretch::Clip(tone.clip.percent)
    } else {
        Stretch::Extent
    }
}

/// Whether the **Raw** tone is offered for `frame`: 8-bit samples, mono or
/// colour (not a boolean mask, whose look isn't a tone). Raw is a 1:1 view of
/// such a frame; deeper samples need a window to be seen at all.
pub fn raw_accepts(frame: &FrameData) -> bool {
    !frame.hi_depth() && !frame.is_mask()
}

/// Whether a pane renders through the palette rather than the plain LUT.
///
/// Colormap is a *mono* tone: a multi-channel frame falls back to the ordinary
/// render, and a boolean mask paints false/true as black/white, bypassing tone
/// entirely.
pub fn uses_colormap(contrast: ContrastMode, frame: &FrameData) -> bool {
    contrast == ContrastMode::Colormap && frame.color_channels() == 1 && !frame.is_mask()
}

/// Display bounds `[lo, hi]` for `frame` — **the** definition, used by the live
/// render and the export compositor alike.
///
/// A `region` (the export crop or the pinned stats region) restricts the bounds
/// to those pixels: its min/max, or its per-tail percentile when clipping.
/// A region that doesn't cover a pixel of this frame falls back to whole-frame
/// bounds rather than yielding nothing.
pub fn frame_bounds(frame: &FrameData, stretch: Stretch, region: Option<Zone>) -> (f32, f32) {
    if let Stretch::Bits(keep) = stretch {
        return (0.0, (bits_below_max(frame) & keep) as f32);
    }
    if let Some(px) = region.and_then(|z| Pixels::of(&z, frame.size)) {
        return match stretch {
            Stretch::Clip(pct) => frame.region_display_bounds(&px, true, pct),
            _ => frame.region_display_bounds(&px, false, DEFAULT_CLIP_PCT),
        };
    }
    match stretch {
        Stretch::Clip(pct) => frame.clip_bounds(pct),
        // The extent is memoized on the frame (computed on the decode worker).
        Stretch::Extent if frame.hi_depth() => frame.value_extent(),
        _ => frame.display_bounds(false),
    }
}

/// Every bit up to the highest one set in `frame`'s largest sample (from its
/// memoized extent): the bits the frame's range spans.
fn bits_below_max(frame: &FrameData) -> u16 {
    let top = frame.value_extent().1.max(0.0) as u32;
    (u32::MAX.checked_shr(top.leading_zeros()).unwrap_or(0)) as u16
}

/// Percentile handed to `region_display_bounds` when the clip is *off* — unused
/// by it in that case (it takes the region's plain min/max), but the parameter
/// is not optional. Matches the default clip percentile.
const DEFAULT_CLIP_PCT: f32 = 0.01;

/// Which source frame a `count`-frame media shows at timeline position `t`.
///
/// A temporally synced media tracks `t`, **holding on its last frame** when it's
/// shorter than the timeline; an unsynced one stays pinned to its own frame.
/// This is what lets a still pair with every frame of a sequence — the still
/// always shows its only frame — and it must agree between the view
/// (`frame_disp` / `stage_target`) and the export, or a video exports frames the
/// panes never displayed.
///
/// On a timeline by time (§20.7) `map` turns the position into the media's frame.
pub fn synced_index(
    t: usize,
    count: usize,
    sync_temporal: bool,
    own_frame: usize,
    map: Option<&TimeMap>,
) -> usize {
    let c = count.max(1);
    if sync_temporal {
        map.map_or(t, |m| m.frame(t)).min(c - 1)
    } else {
        own_frame % c
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{FrameData, Samples};
    use eframe::egui::{Pos2, Rect};

    /// With bits off, the window is the kept bits up to the frame's highest
    /// bit set, whatever a region says; and `bits_used` ORs the samples.
    #[test]
    fn a_bit_window_spans_the_kept_bits() {
        let f = FrameData::new(
            [4, 1],
            1,
            Samples::U16(vec![0x0001, 0x0100, 0x0a00, 0x0004]),
        );
        assert_eq!(f.bits_used(), Some(0x0b05));
        assert_eq!(frame_bounds(&f, Stretch::Bits(0xffff), None), (0.0, 4095.0));
        assert_eq!(frame_bounds(&f, Stretch::Bits(0x00ff), None), (0.0, 255.0));
        assert_eq!(frame_bounds(&f, Stretch::Bits(0xfffe), None), (0.0, 4094.0));
        let zero = FrameData::new([1, 1], 1, Samples::U8(vec![0]));
        assert_eq!(frame_bounds(&zero, Stretch::Bits(0x0f), None), (0.0, 0.0));
        let float = FrameData::new([1, 1], 1, Samples::F32(vec![1.5]));
        assert_eq!(float.bits_used(), None);
    }

    /// A 4×4 u16 ramp 0..15, plus one outlier so a clip has something to cut.
    fn ramp_u16() -> FrameData {
        let mut v: Vec<u16> = (0..16).collect();
        v[15] = 60000;
        FrameData::new([4, 4], 1, Samples::U16(v))
    }

    fn ramp_f32() -> FrameData {
        let v: Vec<f32> = (0..16).map(|i| i as f32 * 0.5).collect();
        FrameData::new([4, 4], 1, Samples::F32(v))
    }

    fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1))
    }

    /// Each (stretch × region some/none) combination must equal the
    /// `FrameData` call it stands for. This is the property the export used to
    /// restate by hand.
    #[test]
    fn frame_bounds_matches_the_frame_data_reference() {
        for f in [ramp_u16(), ramp_f32()] {
            assert_eq!(
                frame_bounds(&f, Stretch::Full, None),
                f.display_bounds(false)
            );
            assert_eq!(frame_bounds(&f, Stretch::Extent, None), f.value_extent());
            assert_eq!(
                frame_bounds(&f, Stretch::Clip(0.5), None),
                f.clip_bounds(0.5)
            );

            let reg = Zone::plain(rect(0.0, 0.0, 2.0, 2.0));
            for s in [Stretch::Full, Stretch::Extent] {
                assert_eq!(
                    frame_bounds(&f, s, Some(reg)),
                    f.region_display_bounds(&Pixels::rect(0, 0, 2, 2), false, DEFAULT_CLIP_PCT)
                );
            }
            assert_eq!(
                frame_bounds(&f, Stretch::Clip(0.5), Some(reg)),
                f.region_display_bounds(&Pixels::rect(0, 0, 2, 2), true, 0.5)
            );
        }
    }

    /// Linear without a clip maps a deep frame's min/max, not its whole nominal
    /// range; an 8-bit frame keeps 0..=255 (shown 1:1), and a full-range tone
    /// keeps the nominal range on every depth.
    #[test]
    fn an_unclipped_linear_maps_the_frame_s_extent() {
        let f = ramp_u16();
        assert_eq!(frame_bounds(&f, Stretch::Extent, None), (0.0, 60000.0));
        assert_eq!(frame_bounds(&f, Stretch::Full, None), (0.0, 65535.0));
        let b = FrameData::new([2, 1], 1, Samples::U8(vec![10, 20]));
        assert_eq!(frame_bounds(&b, Stretch::Extent, None), (0.0, 255.0));
    }

    /// A region that misses the frame entirely (pages can differ in size) must
    /// fall back to whole-frame bounds, not produce an empty/degenerate window.
    #[test]
    fn a_region_outside_the_frame_falls_back_to_whole_frame() {
        let f = ramp_u16();
        let away = Zone::plain(rect(100.0, 100.0, 120.0, 120.0));
        assert_eq!(
            frame_bounds(&f, Stretch::Extent, Some(away)),
            f.value_extent()
        );
        assert_eq!(
            frame_bounds(&f, Stretch::Clip(0.5), Some(away)),
            f.clip_bounds(0.5)
        );
    }

    #[test]
    fn stretch_follows_the_toggle_and_ignores_full_range_tones() {
        let mut tone = ToneOptions::default();
        tone.clip.enabled = true;
        tone.clip.percent = 0.25;
        assert_eq!(stretch(ContrastMode::Linear, &tone), Stretch::Clip(0.25));
        assert_eq!(stretch(ContrastMode::Colormap, &tone), Stretch::Clip(0.25));
        // LUT_ALPHA / Boost compute their own contrast: always the full range.
        assert_eq!(stretch(ContrastMode::LutAlpha, &tone), Stretch::Full);
        assert_eq!(stretch(ContrastMode::Boost, &tone), Stretch::Full);
        // Raw shows the samples untouched: never clipped.
        assert_eq!(stretch(ContrastMode::Raw, &tone), Stretch::Full);
        tone.clip.enabled = false;
        assert_eq!(stretch(ContrastMode::Linear, &tone), Stretch::Extent);
        assert_eq!(stretch(ContrastMode::LutAlpha, &tone), Stretch::Full);
    }

    #[test]
    fn synced_index_holds_short_media_and_pins_unsynced_ones() {
        // Synced: tracks `t`, then holds on the last frame.
        assert_eq!(synced_index(3, 10, true, 0, None), 3);
        assert_eq!(synced_index(30, 10, true, 0, None), 9);
        // A still paired with a sequence shows its only frame at every `t`.
        assert_eq!(synced_index(7, 1, true, 0, None), 0);
        // Unsynced: pinned to its own frame regardless of `t`.
        assert_eq!(synced_index(7, 10, false, 4, None), 4);
        // A zero-length media must not divide by zero.
        assert_eq!(synced_index(7, 0, true, 0, None), 0);
        assert_eq!(synced_index(7, 0, false, 3, None), 0);
    }
}
