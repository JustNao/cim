//! Profiles (`crate::profiles`): applying one to the selected media, saving
//! one from it, and the default profile a media opens with. Slot 0 is the
//! built-in **Basic** (no change); slot `k` is `Config::profiles[k - 1]`.

use super::*;
use crate::imageproc::Op;
use crate::profiles::{Changes, Look};

/// The Profiles panel's state.
#[derive(Default)]
pub(super) struct ProfilesUi {
    /// The profile the panel shows (a slot).
    pub sel: usize,
    /// The last one applied, which Next / Previous profile step from.
    pub last: usize,
    /// Focus the name field on the next pass (a profile just made).
    pub focus_name: bool,
}

/// What `media` opens with when no profile changes it: Basic. Linear, with
/// the clip on above 8 bits — they need it to be legible, while 8 bits
/// display 1:1.
pub(super) fn basic_visual(media: &Media) -> Visual {
    let mut v = Visual::default();
    v.tone.clip.enabled = media.hi_depth();
    v
}

fn look_of(v: &Visual) -> Look {
    Look {
        contrast: v.contrast,
        tone: v.tone,
        details: v.details,
    }
}

impl CimApp {
    /// Basic and the saved profiles.
    pub(super) fn profile_count(&self) -> usize {
        1 + self.config.profiles.len()
    }

    /// Slot `k`'s name.
    pub(super) fn profile_name(&self, k: usize) -> String {
        match k.checked_sub(1) {
            None => t!("profiles.basic").into_owned(),
            Some(i) => self
                .config
                .profiles
                .get(i)
                .map(|p| p.name.clone())
                .unwrap_or_default(),
        }
    }

    /// Slot `k`'s changes (none for Basic).
    pub(super) fn profile_changes(&self, k: usize) -> Changes {
        k.checked_sub(1)
            .and_then(|i| self.config.profiles.get(i))
            .map(|p| p.changes.clone())
            .unwrap_or_default()
    }

    /// `basic` with slot `k`'s changes made — the overlay kept.
    fn profile_visual(&self, k: usize, basic: Visual) -> Visual {
        let changes = self.profile_changes(k);
        let mut look = look_of(&basic);
        changes.apply(&mut look);
        for (id, keyed) in &changes.op_params {
            let Some(op) = Op::from_id(id) else {
                continue;
            };
            let Some(schema) = crate::imageproc::schema(op) else {
                continue;
            };
            let values = crate::op_params::from_keys(&schema, keyed);
            // Shown as the library preset holding these values, if one does.
            let origin = schema
                .presets
                .iter()
                .position(|p| p.values == values)
                .unwrap_or(schema.default);
            let sel = crate::op_params::Sel {
                values: crate::op_params::intern(&values),
                origin: crate::op_params::Origin::Library(origin),
            };
            look.tone.op_params.set(op, Some(sel));
        }
        Visual {
            contrast: look.contrast,
            tone: look.tone,
            details: look.details,
            ..basic
        }
    }

    /// What a media opening gets: the default profile, over its Basic. A
    /// windowless export opens at Basic, so its command replays exactly.
    pub(super) fn opening_visual(&self, media: &Media) -> Visual {
        let basic = basic_visual(media);
        if self.headless {
            return basic;
        }
        let k = self.config.default_profile.min(self.profile_count() - 1);
        self.profile_visual(k, basic)
    }

    /// What pane `i` shows, as a profile's changes from its Basic.
    pub(super) fn changes_of(&self, i: usize) -> Changes {
        let now = self.visual(i);
        let basic = basic_visual(&self.panes[i].media);
        let mut changes = Changes::between(&look_of(&basic), &look_of(now));
        for op in Op::ALL {
            let (Some(schema), Some(sel)) =
                (crate::imageproc::schema(op), now.tone.op_params.get(op))
            else {
                continue;
            };
            let Some(values) = crate::op_params::get(sel.values) else {
                continue;
            };
            if *values != *schema.default_values() {
                let keyed = crate::op_params::to_keys(&schema, &values);
                changes.op_params.insert(op.id().to_owned(), keyed);
            }
        }
        changes
    }

    /// Apply slot `k` to the selected media — to every synced pane when it
    /// is synced, the way a Transformations edit goes.
    pub(super) fn apply_profile(&mut self, k: usize) {
        let n = self.panes.len();
        if n == 0 || k >= self.profile_count() {
            return;
        }
        let i = self.current.min(n - 1);
        let mut v = self.profile_visual(k, basic_visual(&self.panes[i].media));
        v.overlay = self.visual(i).overlay;
        *self.visual_mut(i) = v;
        self.profiles.last = k;
        let count = if self.panes[i].sync_tone {
            self.panes.iter().filter(|p| p.sync_tone).count()
        } else {
            1
        };
        self.status.set(t!(
            "status.profile_applied",
            name = self.profile_name(k),
            n = count
        ));
    }

    /// Apply the profile after (`step` 1) or before (`step` -1) the last one.
    pub(super) fn step_profile(&mut self, forward: bool) {
        let count = self.profile_count();
        let last = self.profiles.last.min(count - 1);
        let k = if forward {
            (last + 1) % count
        } else {
            (last + count - 1) % count
        };
        self.apply_profile(k);
    }

    /// A new profile holding what the selected media shows, named "Profile
    /// N", picked in the panel with its name to type.
    pub(super) fn new_profile(&mut self) {
        if self.profile_count() >= crate::profiles::MAX {
            return;
        }
        let changes = match self.panes.len() {
            0 => Changes::default(),
            n => self.changes_of(self.current.min(n - 1)),
        };
        let taken = |name: &str| self.config.profiles.iter().any(|p| p.name == name);
        let name = (self.profile_count()..)
            .map(|k| t!("profiles.new_name", n = k).into_owned())
            .find(|name| !taken(name))
            .unwrap_or_default();
        self.config
            .profiles
            .push(crate::profiles::Profile { name, changes });
        self.profiles.sel = self.profile_count() - 1;
        self.profiles.focus_name = true;
    }

    /// Slot `k` takes what the selected media shows.
    pub(super) fn update_profile(&mut self, k: usize) {
        let n = self.panes.len();
        if k == 0 || n == 0 {
            return;
        }
        let changes = self.changes_of(self.current.min(n - 1));
        if let Some(p) = self.config.profiles.get_mut(k - 1) {
            p.changes = changes;
        }
    }

    /// Delete slot `k` (never Basic). The ones after it move up a slot, and
    /// so onto that slot's shortcut; a deleted default falls back to Basic.
    pub(super) fn delete_profile(&mut self, k: usize) {
        if k == 0 || k > self.config.profiles.len() {
            return;
        }
        self.config.profiles.remove(k - 1);
        let shift = |s: &mut usize| match (*s).cmp(&k) {
            std::cmp::Ordering::Equal => *s = 0,
            std::cmp::Ordering::Greater => *s -= 1,
            std::cmp::Ordering::Less => {}
        };
        shift(&mut self.config.default_profile);
        shift(&mut self.profiles.last);
        self.profiles.sel = k - 1;
    }
}
