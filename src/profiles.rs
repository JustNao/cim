//! Profiles (Settings > Profiles): named sets of Visualization settings that a
//! shortcut switches between. A profile holds only what differs from
//! **Basic** — what a media opens with: Linear, the clip on above 8 bits —
//! so a profile that leaves the clip alone gives an 8-bit and a 16-bit media
//! each its own. Basic itself is built in: the empty profile, slot 1, never
//! stored. The others live in `Config::profiles`, one of them (or Basic) the
//! **default** a media opens with (`Config::default_profile`).
//!
//! The overlay is left out: it names another open media, which a profile
//! can't count on. Nothing else in the Visualization set is.

use std::borrow::Cow;
use std::collections::BTreeMap;

use rust_i18n::t;
use serde::{Deserialize, Serialize};

use crate::curve::Curve;
use crate::palette::Palette;
use crate::settings::{ContrastMode, ToneOptions};

/// The most profiles, Basic included: one per shortcut slot
/// (`Action::ApplyProfile`).
pub const MAX: usize = 9;

/// A saved profile: its name and what it changes from Basic.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    #[serde(default)]
    pub changes: Changes,
}

/// What a profile changes from Basic: `None` (or an empty map) leaves the
/// media's own value. Every field defaults, so a profile saved by a later
/// version with more of them still loads.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Changes {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tone: Option<ContrastMode>,
    /// The Colormap palette, by its token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub palette: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clip: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clip_percent: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub share_clip: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub global: Option<bool>,
    /// A manual curve's points (Basic's is automatic).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub curve: Option<Vec<[f32; 2]>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invert: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bits_off: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<bool>,
    /// Operator parameters, by operator id then parameter key (the user
    /// presets' form, so a library that reorders its parameters still reads
    /// them). Filled and read by the app, which has the schemas.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub op_params: BTreeMap<String, BTreeMap<String, Vec<f64>>>,
}

/// The settings a profile covers: the Visualization set less the overlay.
#[derive(Clone, Copy, PartialEq, Default)]
pub struct Look {
    pub contrast: ContrastMode,
    pub tone: ToneOptions,
    pub details: bool,
}

impl Changes {
    /// What `now` changes from `basic` (operator parameters aside).
    pub fn between(basic: &Look, now: &Look) -> Self {
        fn diff<T: PartialEq + Clone>(b: &T, n: &T) -> Option<T> {
            (b != n).then(|| n.clone())
        }
        let (b, n) = (&basic.tone, &now.tone);
        Self {
            tone: diff(&basic.contrast, &now.contrast),
            palette: diff(&b.palette, &n.palette).map(|p| p.token().to_owned()),
            clip: diff(&b.clip.enabled, &n.clip.enabled),
            clip_percent: diff(&b.clip.percent, &n.clip.percent),
            share_clip: diff(&b.share_clip, &n.share_clip),
            global: diff(&b.global, &n.global),
            curve: diff(&b.curve, &n.curve).map(|c| c.map_or(Vec::new(), |c| c.points().to_vec())),
            invert: diff(&b.invert, &n.invert),
            bits_off: diff(&b.bits_off, &n.bits_off),
            details: diff(&basic.details, &now.details),
            op_params: BTreeMap::new(),
        }
    }

    /// `look` with these changes made (operator parameters aside).
    pub fn apply(&self, look: &mut Look) {
        let t = &mut look.tone;
        if let Some(v) = self.tone {
            look.contrast = v;
        }
        if let Some(p) = self.palette.as_deref().and_then(Palette::from_token) {
            t.palette = p;
        }
        if let Some(v) = self.clip {
            t.clip.enabled = v;
        }
        if let Some(v) = self.clip_percent {
            t.clip.percent = v;
        }
        if let Some(v) = self.share_clip {
            t.share_clip = v;
        }
        if let Some(v) = self.global {
            t.global = v;
        }
        if let Some(pts) = &self.curve {
            // Fewer than two points can't be a curve: back to automatic.
            t.curve = (pts.len() >= 2).then(|| Curve::from_points(pts));
        }
        if let Some(v) = self.invert {
            t.invert = v;
        }
        if let Some(v) = self.bits_off {
            t.bits_off = v;
        }
        if let Some(v) = self.details {
            look.details = v;
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// One row per change, for the Profiles panel: the setting and its value.
    pub fn rows(&self) -> Vec<(Cow<'static, str>, String)> {
        let on_off = |v: bool| {
            if v {
                t!("profiles.on").into_owned()
            } else {
                t!("profiles.off").into_owned()
            }
        };
        let mut rows = Vec::new();
        if let Some(v) = self.tone {
            rows.push((t!("transform.lut"), v.label()));
        }
        if let Some(p) = self.palette.as_deref().and_then(Palette::from_token) {
            rows.push((t!("transform.palette"), p.label()));
        }
        if let Some(v) = self.clip {
            rows.push((t!("transform.clip"), on_off(v)));
        }
        if let Some(v) = self.clip_percent {
            rows.push((t!("profiles.clip_percent"), format!("{v} %")));
        }
        if let Some(v) = self.share_clip {
            rows.push((t!("transform.share_clip"), on_off(v)));
        }
        if let Some(v) = self.global {
            rows.push((t!("transform.global_stats"), on_off(v)));
        }
        if let Some(pts) = &self.curve {
            let v = if pts.len() >= 2 {
                t!("profiles.curve_points", n = pts.len()).into_owned()
            } else {
                t!("profiles.curve_auto").into_owned()
            };
            rows.push((t!("profiles.curve"), v));
        }
        if let Some(v) = self.invert {
            rows.push((t!("transform.invert"), on_off(v)));
        }
        if let Some(v) = self.bits_off {
            rows.push((
                t!("transform.bits"),
                t!("profiles.bits_off", n = v.count_ones()).into_owned(),
            ));
        }
        if let Some(v) = self.details {
            let name = crate::imageproc::Op::Details.name();
            rows.push((Cow::Borrowed(name), on_off(v)));
        }
        for op in self.op_params.keys() {
            let name = crate::imageproc::Op::from_id(op).map_or(op.as_str(), |o| o.name());
            rows.push((
                t!("profiles.op_params", op = name),
                t!("profiles.changed").into_owned(),
            ));
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn basic(hi_depth: bool) -> Look {
        let mut l = Look::default();
        l.tone.clip.enabled = hi_depth;
        l
    }

    /// A profile records only what was changed, and gives that back on any
    /// media — leaving each media its own value of what it didn't change.
    #[test]
    fn changes_record_only_what_differs_and_apply_back() {
        let mut now = basic(true);
        now.contrast = ContrastMode::Colormap;
        now.tone.palette = Palette::Viridis;
        now.tone.invert = true;
        now.tone.curve = Some(Curve::from_points(&[[10.0, 0.0], [500.0, 255.0]]));
        let c = Changes::between(&basic(true), &now);
        assert_eq!(c.clip, None, "the clip wasn't changed");
        assert_eq!(c.tone, Some(ContrastMode::Colormap));
        assert_eq!(c.rows().len(), 4);

        let mut on_16 = basic(true);
        c.apply(&mut on_16);
        assert!(on_16 == now);
        let mut on_8 = basic(false);
        c.apply(&mut on_8);
        assert!(!on_8.tone.clip.enabled, "an 8-bit media keeps its own clip");
        assert!(on_8.tone.invert && on_8.contrast == ContrastMode::Colormap);
    }

    /// Basic changes nothing, and a profile that sets a value back to Basic's
    /// on another media still records it.
    #[test]
    fn nothing_changed_is_empty_and_round_trips_through_json() {
        assert!(Changes::between(&basic(true), &basic(true)).is_empty());
        let mut now = basic(false);
        now.tone.clip.enabled = true;
        now.tone.clip.percent = 0.5;
        now.details = true;
        let p = Profile {
            name: "Fluo".into(),
            changes: Changes::between(&basic(false), &now),
        };
        let json = serde_json::to_string(&p).unwrap();
        assert!(
            !json.contains("invert"),
            "unchanged fields are left out: {json}"
        );
        let back: Profile = serde_json::from_str(&json).unwrap();
        assert_eq!(back, p);
        // Removing a changed curve goes back to automatic.
        let mut l = basic(true);
        l.tone.curve = Some(Curve::from_points(&[[0.0, 0.0], [1.0, 255.0]]));
        let auto = Changes {
            curve: Some(Vec::new()),
            ..Default::default()
        };
        auto.apply(&mut l);
        assert!(l.tone.curve.is_none());
    }
}
