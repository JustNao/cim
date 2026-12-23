//! Configuration: rebindable keybindings, column count, texture filtering.
//! Persisted as JSON in the platform config dir.

use std::collections::BTreeMap;
use std::path::PathBuf;

use eframe::egui::{self, Key};
use rust_i18n::t;
use serde::{Deserialize, Serialize};

/// The UI languages cim ships with: the locale code stored in the config (and
/// naming `locales/<code>.yml`) plus the name shown in the Settings picker —
/// each in *its own* language, the convention for a language menu. English is the
/// default; French is the `i18n!` fallback, so a key missing from `en.yml`
/// shows French rather than the bare key.
pub const LANGUAGES: [(&str, &str); 2] = [("en", "English"), ("fr", "Français")];

/// The default UI language.
pub const DEFAULT_LANGUAGE: &str = "en";

/// Point rust-i18n at `code`, falling back to the default for anything we don't
/// ship (a hand-edited config, or a locale dropped from a later build).
pub fn apply_locale(code: &str) {
    let code = if LANGUAGES.iter().any(|(c, _)| *c == code) {
        code
    } else {
        DEFAULT_LANGUAGE
    };
    rust_i18n::set_locale(code);
}

/// Everything a key can be bound to. `SelectMedia(i)` jumps straight to media i.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    ToggleView,
    ViewGrid,
    ViewSingle,
    ViewAb,
    NextMedia,
    PrevMedia,
    NextFrame,
    PrevFrame,
    /// Step forward by the Step value, whether Step is on or not.
    NextStep,
    /// Step back by the Step value, whether Step is on or not.
    PrevStep,
    /// Start the loop window at the transport's current frame.
    LoopStartHere,
    /// End the loop window at the transport's current frame.
    LoopEndHere,
    ResetView,
    ActualSize,
    ZoomIn,
    ZoomOut,
    LoadAll,
    OpenFiles,
    ToggleSettings,
    ToggleManager,
    ToggleVis,
    /// Show / hide the DAI window.
    ToggleDai,
    /// Show / hide the Layers window (§19).
    ToggleLayers,
    /// Show / hide the Agent panel, while an agent is connected.
    ToggleAgent,
    ToggleExport,
    OpenCompute,
    PlayPause,
    ReloadMedia,
    ReloadAll,
    HideMedia,
    ToggleChrome,
    ToggleOverlay,
    /// Show / hide the magnifying glass (the lens that replaces the cursor
    /// over the panes).
    ToggleLens,
    /// Show / hide the View command window.
    ToggleViewCmd,
    /// Pin the pixel under the cursor as the stats zone (the Pipette's click,
    /// with any tool).
    PinPixel,
    /// Pick the Pan tool on the rail.
    ToolPan,
    /// Show / hide the Probe panel.
    ToggleProbe,
    SelectMedia(usize),
    /// Apply profile slot `i` (0 = Basic) to the selected media.
    ApplyProfile(usize),
    /// Apply the profile after / before the last one applied.
    NextProfile,
    PrevProfile,
}

impl Action {
    /// Stable string id used as the JSON key.
    pub fn id(&self) -> String {
        match self {
            Action::ToggleView => "toggle_view".into(),
            Action::ViewGrid => "view_grid".into(),
            Action::ViewSingle => "view_single".into(),
            Action::ViewAb => "view_ab".into(),
            Action::NextMedia => "next_media".into(),
            Action::PrevMedia => "prev_media".into(),
            Action::NextFrame => "next_frame".into(),
            Action::PrevFrame => "prev_frame".into(),
            Action::NextStep => "next_step".into(),
            Action::PrevStep => "prev_step".into(),
            Action::LoopStartHere => "loop_start_here".into(),
            Action::LoopEndHere => "loop_end_here".into(),
            Action::ResetView => "reset_view".into(),
            Action::ActualSize => "actual_size".into(),
            Action::ZoomIn => "zoom_in".into(),
            Action::ZoomOut => "zoom_out".into(),
            Action::LoadAll => "load_all".into(),
            Action::OpenFiles => "open_files".into(),
            Action::ToggleSettings => "toggle_settings".into(),
            Action::ToggleManager => "toggle_manager".into(),
            Action::ToggleVis => "toggle_vis".into(),
            Action::ToggleDai => "toggle_dai".into(),
            Action::ToggleLayers => "toggle_layers".into(),
            Action::ToggleAgent => "toggle_agent".into(),
            Action::ToggleExport => "toggle_export".into(),
            Action::OpenCompute => "open_compute".into(),
            Action::PlayPause => "play_pause".into(),
            Action::ReloadMedia => "reload_media".into(),
            Action::ReloadAll => "reload_all".into(),
            Action::HideMedia => "hide_media".into(),
            Action::ToggleChrome => "toggle_chrome".into(),
            Action::ToggleOverlay => "toggle_overlay".into(),
            Action::ToggleLens => "toggle_lens".into(),
            Action::ToggleViewCmd => "toggle_view_cmd".into(),
            Action::PinPixel => "pin_pixel".into(),
            Action::ToolPan => "tool_pan".into(),
            Action::ToggleProbe => "toggle_probe".into(),
            Action::SelectMedia(i) => format!("select_media_{}", i + 1),
            Action::ApplyProfile(i) => format!("apply_profile_{}", i + 1),
            Action::NextProfile => "next_profile".into(),
            Action::PrevProfile => "prev_profile".into(),
        }
    }

    /// Human label for the settings UI, in the current UI language. The action's
    /// own [`Self::id`] doubles as the translation key stem, so a new action
    /// needs no second table here — just an `action.<id>` entry per locale.
    pub fn label(&self) -> String {
        match self {
            Action::SelectMedia(i) => t!("action.select_media", n = i + 1).into_owned(),
            Action::ApplyProfile(i) => t!("action.apply_profile", n = i + 1).into_owned(),
            _ => t!(format!("action.{}", self.id())).into_owned(),
        }
    }

    /// The group it is listed under in the shortcuts panel.
    pub fn group(&self) -> ActionGroup {
        match self {
            Action::ToggleView
            | Action::ViewGrid
            | Action::ViewSingle
            | Action::ViewAb
            | Action::OpenFiles
            | Action::ToggleSettings
            | Action::ToggleManager
            | Action::ToggleChrome => ActionGroup::Interface,
            Action::ToggleVis
            | Action::ToggleDai
            | Action::ToggleLayers
            | Action::ToggleAgent
            | Action::ToggleExport
            | Action::OpenCompute
            | Action::ToggleOverlay
            | Action::ToggleLens
            | Action::ToggleViewCmd
            | Action::PinPixel
            | Action::ToolPan
            | Action::ToggleProbe => ActionGroup::Tools,
            Action::NextMedia
            | Action::PrevMedia
            | Action::NextFrame
            | Action::PrevFrame
            | Action::NextStep
            | Action::PrevStep
            | Action::LoopStartHere
            | Action::LoopEndHere
            | Action::ResetView
            | Action::ActualSize
            | Action::ZoomIn
            | Action::ZoomOut
            | Action::LoadAll
            | Action::PlayPause
            | Action::ReloadMedia
            | Action::ReloadAll
            | Action::HideMedia
            | Action::SelectMedia(_) => ActionGroup::Control,
            Action::ApplyProfile(_) | Action::NextProfile | Action::PrevProfile => {
                ActionGroup::Profiles
            }
        }
    }

    /// The full ordered list of bindable actions (8 media slots).
    pub fn all() -> Vec<Action> {
        let mut v = vec![
            Action::ToggleView,
            Action::ViewGrid,
            Action::ViewSingle,
            Action::ViewAb,
            Action::NextMedia,
            Action::PrevMedia,
            Action::NextFrame,
            Action::PrevFrame,
            Action::NextStep,
            Action::PrevStep,
            Action::LoopStartHere,
            Action::LoopEndHere,
            Action::ResetView,
            Action::ActualSize,
            Action::ZoomIn,
            Action::ZoomOut,
            Action::LoadAll,
            Action::OpenFiles,
            Action::ToggleSettings,
            Action::ToggleManager,
            Action::ToggleVis,
            Action::ToggleDai,
            Action::ToggleLayers,
            Action::ToggleAgent,
            Action::ToggleExport,
            Action::OpenCompute,
            Action::PlayPause,
            Action::ReloadMedia,
            Action::ReloadAll,
            Action::HideMedia,
            Action::ToggleChrome,
            Action::ToggleOverlay,
            Action::ToggleLens,
            Action::ToggleViewCmd,
            Action::PinPixel,
            Action::ToolPan,
            Action::ToggleProbe,
        ];
        v.extend((0..8).map(Action::SelectMedia));
        v.extend((0..crate::profiles::MAX).map(Action::ApplyProfile));
        v.extend([Action::NextProfile, Action::PrevProfile]);
        v
    }
}

/// The groups the shortcuts panel lists the actions in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActionGroup {
    /// The windows and the layout.
    Interface,
    /// Moving through the media and the view.
    Control,
    /// The tools that work on the media.
    Tools,
    /// Switching between the profiles.
    Profiles,
}

impl ActionGroup {
    pub const ALL: [ActionGroup; 4] = [
        ActionGroup::Interface,
        ActionGroup::Control,
        ActionGroup::Tools,
        ActionGroup::Profiles,
    ];

    pub fn label(self) -> std::borrow::Cow<'static, str> {
        match self {
            ActionGroup::Interface => t!("settings.group_interface"),
            ActionGroup::Control => t!("settings.group_control"),
            ActionGroup::Tools => t!("settings.group_tools"),
            ActionGroup::Profiles => t!("settings.group_profiles"),
        }
    }
}

/// What a shortcut is pressed with: a keyboard key, or one of the mouse
/// buttons that don't already drive the view (the middle button and the two
/// side buttons — the primary and secondary buttons pan and draw).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Trigger {
    Key(Key),
    Mouse(egui::PointerButton),
}

/// The mouse buttons a shortcut may use, with their stored / displayed names.
const MOUSE_TRIGGERS: [(egui::PointerButton, &str); 3] = [
    (egui::PointerButton::Middle, "MiddleClick"),
    (egui::PointerButton::Extra1, "Mouse4"),
    (egui::PointerButton::Extra2, "Mouse5"),
];

impl Trigger {
    /// A mouse button as a trigger, or `None` for the buttons the view owns.
    pub fn mouse(b: egui::PointerButton) -> Option<Self> {
        MOUSE_TRIGGERS
            .iter()
            .any(|&(m, _)| m == b)
            .then_some(Trigger::Mouse(b))
    }

    fn name(self) -> &'static str {
        match self {
            Trigger::Key(k) => k.name(),
            Trigger::Mouse(b) => MOUSE_TRIGGERS
                .iter()
                .find_map(|&(m, n)| (m == b).then_some(n))
                .unwrap_or("?"),
        }
    }

    fn from_name(s: &str) -> Option<Self> {
        MOUSE_TRIGGERS
            .iter()
            .find_map(|&(m, n)| n.eq_ignore_ascii_case(s).then_some(Trigger::Mouse(m)))
            .or_else(|| Key::from_name(s).map(Trigger::Key))
    }
}

/// A bindable shortcut: a key (or a spare mouse button, [`Trigger`]) plus
/// optional modifiers (Ctrl / Shift / Alt). `ctrl` maps to egui's
/// cross-platform `command` (Ctrl on Windows/Linux, ⌘ on macOS). Serialised as
/// a `Ctrl+Shift+Key` string, so a pre-modifier config storing a bare key name
/// (e.g. `"Tab"`) still parses as a no-modifier chord.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Chord {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub input: Trigger,
}

impl Chord {
    /// A key with no modifiers.
    pub fn plain(key: Key) -> Self {
        Self::plain_input(Trigger::Key(key))
    }

    /// A key or mouse button with no modifiers.
    pub fn plain_input(input: Trigger) -> Self {
        Self {
            ctrl: false,
            shift: false,
            alt: false,
            input,
        }
    }

    /// Build from a captured press's modifier state.
    pub fn from_modifiers(input: Trigger, m: egui::Modifiers) -> Self {
        Self {
            ctrl: m.command,
            shift: m.shift,
            alt: m.alt,
            input,
        }
    }

    /// Canonical `Ctrl+Shift+Alt+Key` string (used for both storage and display).
    pub fn name(&self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("Ctrl+");
        }
        if self.shift {
            s.push_str("Shift+");
        }
        if self.alt {
            s.push_str("Alt+");
        }
        s.push_str(self.input.name());
        s
    }

    /// Parse the canonical string. A bare key name (no `+`) means no modifiers,
    /// so an older single-key config still loads.
    pub fn from_name(s: &str) -> Option<Self> {
        let (mut ctrl, mut shift, mut alt) = (false, false, false);
        let mut input = None;
        for part in s.split('+') {
            let p = part.trim();
            match p.to_ascii_lowercase().as_str() {
                "ctrl" | "control" | "cmd" | "command" => ctrl = true,
                "shift" => shift = true,
                "alt" | "option" => alt = true,
                _ => input = Trigger::from_name(p),
            }
        }
        Some(Self {
            ctrl,
            shift,
            alt,
            input: input?,
        })
    }

    /// How many times this exact chord (its key **and** its modifier set) fired
    /// this frame — an exact match, so `R` and `Ctrl+R` are distinct. A count,
    /// not a flag: presses that pile up during one slow frame each count, so
    /// pressing a key `n` times always acts `n` times.
    pub fn presses(&self, i: &egui::InputState) -> usize {
        let mods = i.modifiers.command == self.ctrl
            && i.modifiers.shift == self.shift
            && i.modifiers.alt == self.alt;
        if !mods {
            return 0;
        }
        match self.input {
            Trigger::Key(k) => i.num_presses(k),
            Trigger::Mouse(b) => i
                .events
                .iter()
                .filter(|e| {
                    matches!(e, egui::Event::PointerButton { button, pressed: true, .. } if *button == b)
                })
                .count(),
        }
    }

    /// Whether a focused text field owns this chord, so the shortcut must not
    /// fire while one is being typed in: a bare key or Shift+key types a
    /// character, Space / arrows / Home / End move the caret (egui's
    /// `conflicts_with_text_editing`), and Ctrl+A/C/V/X/Z/Y select, copy,
    /// paste and undo. Everything else — Ctrl+R, Alt+F, F5 … — stays live, and
    /// so does a mouse button, which types nothing.
    pub fn yields_to_text_edit(&self) -> bool {
        let Trigger::Key(key) = self.input else {
            return false;
        };
        let mods = egui::Modifiers {
            alt: self.alt,
            ctrl: self.ctrl,
            shift: self.shift,
            command: self.ctrl,
            ..Default::default()
        };
        let editing = matches!(key, Key::A | Key::C | Key::V | Key::X | Key::Z | Key::Y);
        egui::KeyboardShortcut::new(mods, key).conflicts_with_text_editing()
            || (!self.ctrl && !self.alt)
            || (self.ctrl && !self.alt && editing)
    }
}

/// Maps action ids -> chord strings (`Ctrl+Shift+Key`). Serialized as a plain
/// string map, so pre-modifier configs (bare key names) still load.
#[derive(Clone, Serialize, Deserialize)]
pub struct Keybindings {
    #[serde(flatten)]
    map: BTreeMap<String, String>,
    /// Every bound action with its parsed chord, built on first use and dropped
    /// by any edit: the shortcut scan reads it every update, and re-parsing ~40
    /// chord strings (allocating each action's id) per update added up.
    #[serde(skip)]
    parsed: std::sync::OnceLock<Vec<(Action, Chord)>>,
}

/// Bindings compare by what is bound — the parsed cache is derived from it.
impl PartialEq for Keybindings {
    fn eq(&self, other: &Self) -> bool {
        self.map == other.map
    }
}

impl Eq for Keybindings {}

impl Default for Keybindings {
    fn default() -> Self {
        let mut map = BTreeMap::new();
        let mut set = |a: Action, c: Chord| {
            map.insert(a.id(), c.name());
        };
        let key = Chord::plain;
        let ctrl = |k: Key| Chord {
            ctrl: true,
            ..Chord::plain(k)
        };
        set(Action::ToggleView, key(Key::Tab));
        set(Action::ViewGrid, key(Key::G));
        set(Action::ViewSingle, key(Key::U));
        set(Action::ViewAb, key(Key::B));
        set(Action::NextMedia, key(Key::ArrowRight));
        set(Action::PrevMedia, key(Key::ArrowLeft));
        set(Action::NextFrame, key(Key::F));
        set(Action::PrevFrame, key(Key::D));
        set(Action::NextStep, ctrl(Key::F));
        set(Action::PrevStep, ctrl(Key::D));
        // I for "in" (O is Open), P beside it — away from D / F, so a slip
        // while stepping doesn't move the loop.
        set(Action::LoopStartHere, key(Key::I));
        set(Action::LoopEndHere, key(Key::P));
        set(Action::ActualSize, ctrl(Key::S));
        set(Action::ZoomIn, key(Key::Plus));
        set(Action::ZoomOut, key(Key::Minus));
        set(Action::LoadAll, key(Key::W));
        set(Action::OpenFiles, key(Key::O));
        // Fit has no default key: its old ones went to the DAI window (Z) and
        // Settings (X). A saved config that still has Fit bound keeps it — and
        // `migrate` never takes a key in use, so the newcomer is left unbound.
        set(Action::ToggleSettings, key(Key::X));
        set(Action::ToggleManager, key(Key::Q));
        set(Action::ToggleVis, key(Key::V));
        set(Action::ToggleDai, key(Key::Z));
        set(Action::ToggleLayers, key(Key::L));
        // Plain A is the chrome's.
        set(Action::ToggleAgent, ctrl(Key::A));
        set(Action::ToggleExport, key(Key::E));
        set(Action::ToggleViewCmd, ctrl(Key::E));
        set(Action::OpenCompute, key(Key::C));
        set(Action::PlayPause, key(Key::Space));
        set(Action::ReloadMedia, key(Key::R));
        set(Action::ReloadAll, ctrl(Key::R));
        set(Action::HideMedia, key(Key::T));
        set(Action::ToggleChrome, key(Key::A));
        set(Action::ToggleOverlay, key(Key::M));
        set(Action::ToggleLens, ctrl(Key::T));
        // P is taken by the loop's end.
        set(Action::PinPixel, key(Key::K));
        // H for the hand; J beside K, the pin.
        set(Action::ToolPan, key(Key::H));
        set(Action::ToggleProbe, key(Key::J));
        // Media 1..=5 -> the digit row (AZERTY: `'` is the 4 key); 6..8 are left
        // unbound by default (rebindable) — the 6 key is `-`, which is Zoom out.
        let digits = [Key::Num1, Key::Num2, Key::Num3, Key::Quote, Key::Num5];
        for (i, k) in digits.into_iter().enumerate() {
            set(Action::SelectMedia(i), key(k));
        }
        // Profile n on Ctrl+Shift+n: Shift gives the digits on AZERTY's top
        // row, and with them the keys these name.
        let digits = [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ];
        for (i, k) in digits.into_iter().take(crate::profiles::MAX).enumerate() {
            let chord = Chord {
                shift: true,
                ..ctrl(k)
            };
            set(Action::ApplyProfile(i), chord);
        }
        Self {
            map,
            parsed: Default::default(),
        }
    }
}

impl Keybindings {
    /// Every bound action and its chord, in `Action::all` order.
    pub fn bound(&self) -> &[(Action, Chord)] {
        self.parsed.get_or_init(|| {
            Action::all()
                .into_iter()
                .filter_map(|a| {
                    let chord = self.map.get(&a.id()).and_then(|s| Chord::from_name(s))?;
                    Some((a, chord))
                })
                .collect()
        })
    }

    pub fn chord_for(&self, action: Action) -> Option<Chord> {
        self.bound()
            .iter()
            .find_map(|&(a, c)| (a == action).then_some(c))
    }

    pub fn set(&mut self, action: Action, chord: Chord) {
        // Keep bindings unique: clear any other action holding this exact chord.
        let name = chord.name();
        let this = action.id();
        self.map.retain(|k, v| k == &this || v != &name);
        self.map.insert(this, name);
        self.parsed = Default::default();
    }

    /// The chord `action` has by default (`None`: unbound).
    pub fn default_for(action: Action) -> Option<Chord> {
        Keybindings::default().chord_for(action)
    }

    /// Give `action` its default chord back (taking it from any action that
    /// holds it now), or unbind it when it has none.
    pub fn reset(&mut self, action: Action) {
        match Self::default_for(action) {
            Some(chord) => self.set(action, chord),
            None => self.clear(action),
        }
    }

    /// Unbind `action`. Stored as an empty chord (not removed), so `migrate`
    /// can tell a deliberately cleared action from one the config predates.
    pub fn clear(&mut self, action: Action) {
        self.map.insert(action.id(), String::new());
        self.parsed = Default::default();
    }

    /// Rename legacy action ids in a loaded config so old bindings carry over
    /// (`toggle_headers` — the removed auto-hide-headers toggle — became
    /// `toggle_chrome`, the show/hide-all-UI toggle), and give an action added
    /// since the config was saved its default chord — unless another action
    /// already holds that chord.
    fn migrate(&mut self) {
        self.parsed = Default::default();
        if let Some(v) = self.map.remove("toggle_headers") {
            self.map.entry(Action::ToggleChrome.id()).or_insert(v);
        }
        // Bindings of actions that are gone (media slots 9 to 12) would still
        // hold their keys away from the defaults below.
        let known: std::collections::BTreeSet<String> =
            Action::all().iter().map(Action::id).collect();
        self.map.retain(|id, _| known.contains(id));
        let defaults = Self::default();
        // Layers was on Ctrl+A, now the Agent panel's: a config from before
        // moves it to its new key, if that one is free.
        let (layers, agent) = (Action::ToggleLayers.id(), Action::ToggleAgent.id());
        if !self.map.contains_key(&agent) && self.map.get(&layers) == defaults.map.get(&agent) {
            let new = defaults.map[&layers].clone();
            if !self.map.values().any(|v| *v == new) {
                self.map.insert(layers, new);
            }
        }
        for action in Action::all() {
            let id = action.id();
            if self.map.contains_key(&id) {
                continue;
            }
            if let Some(d) = defaults.map.get(&id) {
                if !self.map.values().any(|v| v == d) {
                    self.map.insert(id, d.clone());
                }
            }
        }
    }
}

/// Per-pane tone-mapping mode, chosen in the media manager. `LutAlpha` and
/// `Boost` route the rendered image through a proprietary auto-contrast operator
/// (see `crate::imageproc`); `Linear` is the built-in full-range map, with an
/// optional percentile clip toggled per pane (see [`ClipOptions`]).
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default, Debug)]
pub enum ContrastMode {
    /// Full-range mapping (native range → [0, 255]). A per-tail percentile clip
    /// is applied when [`ClipOptions::enabled`] is set (on by default for
    /// >8-bit sources). The default mode.
    #[default]
    Linear,
    /// Proprietary LUT_ALPHA auto-contrast, applied to the rendered image.
    LutAlpha,
    /// Proprietary Boost auto-contrast — an alternative to LUT_ALPHA with the
    /// same contract (full range in, its own contrast out), from its own library.
    Boost,
    /// False-colour a **mono** image through a palette (see [`ToneOptions::palette`]).
    /// Uses the same window/clip bounds as Linear; multi-channel frames fall back
    /// to the plain render. A display-only tone (no proprietary operators).
    Colormap,
    /// The **raw** samples, untouched: an 8-bit image shown 1:1 (value `v` →
    /// level `v`), with no clip, curve, global statistics, region, Share clip
    /// or operator. Offered only for 8-bit mono / RGB media
    /// ([`raw_accepts`](crate::tone::raw_accepts)); a deeper frame that reaches it
    /// anyway (a synced tone) gets the plain full-range map, the same untouched
    /// window.
    Raw,
}

impl ContrastMode {
    /// The modes in dropdown order.
    pub const ORDER: [ContrastMode; 5] = [
        ContrastMode::Raw,
        ContrastMode::Linear,
        ContrastMode::LutAlpha,
        ContrastMode::Boost,
        ContrastMode::Colormap,
    ];

    /// Short label for the media-manager dropdown. LUT_ALPHA and Boost are the
    /// operators' own names (`proprietary.yaml`'s, else the placeholders), so
    /// they read the same in every language.
    pub fn label(self) -> String {
        match self {
            ContrastMode::Linear => t!("tone.linear").into_owned(),
            ContrastMode::LutAlpha => crate::imageproc::Op::LutAlpha.name().to_owned(),
            ContrastMode::Boost => crate::imageproc::Op::Boost.name().to_owned(),
            ContrastMode::Colormap => t!("tone.colormap").into_owned(),
            ContrastMode::Raw => t!("tone.raw").into_owned(),
        }
    }

    /// A **proprietary operator tone** (LUT_ALPHA or Boost): it takes the full
    /// native range and computes its own contrast, so the clip, Share clip,
    /// region-tone and export-crop bounds all skip it. The one predicate every
    /// such rule reads, so a new operator tone joins them all at once.
    pub fn is_operator(self) -> bool {
        matches!(self, ContrastMode::LutAlpha | ContrastMode::Boost)
    }

    /// A tone that **maps the full native range** and owns its window: the
    /// operator tones (which then compute their own contrast) and Raw (which
    /// shows the samples as they are). The clip, Share clip, global statistics,
    /// manual curve, region tone and export-crop bounds all skip it — the one
    /// predicate those rules read.
    pub fn full_range(self) -> bool {
        self.is_operator() || self == ContrastMode::Raw
    }

    /// Whether this tone's operator library is loaded (always true for the
    /// built-in tones) — what the tone picker gates an operator tone on.
    pub fn library_loaded(self) -> bool {
        match self {
            ContrastMode::LutAlpha => crate::imageproc::lut_alpha_available(),
            ContrastMode::Boost => crate::imageproc::boost_available(),
            ContrastMode::Linear | ContrastMode::Colormap | ContrastMode::Raw => true,
        }
    }
}

/// The optional percentile clip on the **Linear** tone: a toggle plus the
/// per-tail percentile. When `enabled`, the render clips `percent`% off each
/// tail before the full-range stretch (robust auto-contrast); when off, it maps
/// the plain native range. `enabled` defaults on (seeded per source depth in
/// `add_pane`: on for >8-bit, off for 8-bit which displays 1:1).
#[derive(Clone, Copy, PartialEq)]
pub struct ClipOptions {
    /// Whether the percentile clip is applied at all.
    pub enabled: bool,
    /// Percentile clipped at *each* tail before the full-range stretch, in
    /// percent (0.01 = the robust default; 0 = plain min/max).
    pub percent: f32,
}

impl Default for ClipOptions {
    fn default() -> Self {
        Self {
            enabled: true,
            percent: 0.01,
        }
    }
}

/// Per-pane tone options. Extend by growing this struct and reading it in
/// `stage`/`tone_bounds`/`tone_sig`/`view_command`/`export_pane`. (LUT_ALPHA and
/// Boost take only their construction parameters, `op_params`.)
#[derive(Clone, Copy, PartialEq, Default)]
pub struct ToneOptions {
    pub clip: ClipOptions,
    /// Lock this pane's display bounds to the **Control** media's `[lo, hi]`
    /// (its clip / full-range map) instead of computing its own, so panes share
    /// identical bounds — real intensity differences then show as brightness
    /// rather than being hidden by per-pane auto-normalisation. Off by default;
    /// overrides this pane's own clip when on. Ignored by LUT_ALPHA / Boost, which
    /// do their own contrast.
    pub share_clip: bool,
    /// **Global statistics**: map `[min, max]` of the samples over **every frame
    /// of this media in memory** (`Media::resident_extent`) instead of this
    /// frame's own bounds, so a sequence keeps one fixed stretch while it plays.
    /// Overrides the clip; a pinned region / export crop still wins (it is the
    /// more specific request). Ignored by LUT_ALPHA / Boost. The Control's global
    /// bounds are what "Share clip" panes then lock to.
    pub global: bool,
    /// Palette for the Colormap tone (ignored by other modes).
    pub palette: crate::palette::Palette,
    /// A **manual** tone curve, edited by dragging / adding points on the
    /// Transformations histogram: `None` is automatic (the linear window the
    /// clip, global statistics or a region compute), `Some` maps through these
    /// points instead and overrides all of them — but not "Share clip", which
    /// still locks the pane to the Control's tone. Ignored by LUT_ALPHA / Boost.
    pub curve: Option<crate::curve::Curve>,
    /// The operator tones' construction parameters, edited in the ⚙ panel
    /// beside the tone (`op_params`): `None` per operator = the library's own
    /// default preset. Only read by LUT_ALPHA / Boost.
    pub op_params: crate::op_params::OpParamSel,
    /// **Invert** the displayed image — every channel `255 - v` — after the
    /// whole tone (curve, palette, operators, Details), so black and white
    /// swap on exactly what was shown.
    pub invert: bool,
    /// The bits of an integer sample turned **off** (Transformations > Bits):
    /// each sample is shown as `v & !bits_off`, and an automatic tone then maps
    /// the kept bits' range (`tone::Stretch::Bits`). `0` = every bit shown.
    pub bits_off: u16,
}

/// Grid columns before wrapping, by default — also what the view command
/// leaves out (`--cols`) as unchanged.
pub const DEFAULT_MAX_COLUMNS: usize = 3;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    /// UI language: one of the codes in [`LANGUAGES`], naming `locales/<code>.yml`.
    /// Applied through [`apply_locale`] at startup (before the CLI even parses, so
    /// `--help` is localised too) and whenever the Settings picker changes it.
    #[serde(default = "default_language")]
    pub language: String,
    /// The backdrop behind every pane's image (the letterbox around a fitted
    /// image and the area a panned image has moved off), as sRGB `[r, g, b]`.
    #[serde(default = "default_background")]
    pub background: [u8; 3],
    pub max_columns: usize,
    /// How many of a file's parent folders to prefix to its name in the pane
    /// header (`0` = the file name alone). Tells apart same-named files from
    /// different folders — the usual shape of a before/after comparison.
    #[serde(default)]
    pub header_parents: usize,
    /// Global UI zoom factor for buttons/text (egui zoom_factor).
    #[serde(default = "default_ui_scale")]
    pub ui_scale: f32,
    /// Soft ceiling, in MiB, on decoded frames kept resident across all
    /// sequences before the least-recently-viewed ones are evicted.
    #[serde(default = "default_cache_budget_mb")]
    pub cache_budget_mb: usize,
    /// **Total** CPU worker threads this instance may run across the two shared
    /// pools — background decoding, and the parallel render / composite /
    /// analytic scans (`crate::cpu::split` divides it). Lower it to leave CPU
    /// for other users when several instances share one server / VNC host.
    ///
    /// Per-pane render workers sit outside this budget (see `crate::cpu`).
    ///
    /// Replaces the old `decode_threads`, which capped the decode pool while
    /// leaving rayon to size itself to the machine. An old config's
    /// `decode_threads` is simply ignored (unknown fields are), so such an
    /// instance comes back at the default budget rather than its former cap.
    #[serde(default = "default_cpu_budget")]
    pub cpu_budget: usize,
    /// Most **megapixels** to decode from one JPEG 2000 image; a larger file is
    /// decoded at a reduced resolution level instead (see `media::jp2`), which
    /// is what makes a 25000² satellite tile open in about a second rather than
    /// half a minute and gigabytes. `0` = always decode whole.
    ///
    /// Live: changing it re-levels every open JPEG 2000 pane from its kept
    /// codestream, without re-reading the file.
    #[serde(default = "default_jp2_max_mp")]
    pub jp2_max_mp: usize,
    /// Replicate the hovered pixel onto the other panes as a red square on the
    /// pixel grid (the pane under the cursor is skipped — its own cursor marks
    /// the spot).
    #[serde(default = "default_true")]
    pub cursor_dot: bool,
    /// Draw that square filled rather than as an outline.
    #[serde(default)]
    pub cursor_square_filled: bool,
    /// The square's side in image pixels (`CURSOR_SIZE`, odd, so it sits on
    /// the pixel grid), centred on the hovered pixel: 1 is that pixel alone.
    #[serde(default = "default_cursor_size")]
    pub cursor_square_size: u32,
    /// Show a thumbnail of the hovered frame above the frame bar's scrubber
    /// (see `app::preview`). On by default; worth turning off on a busy shared
    /// mount, where previewing a frame that isn't in memory costs a real read.
    #[serde(default = "default_true")]
    pub timeline_preview: bool,
    /// **Adaptive rendering**: when a pane is zoomed into a large image, render
    /// only the visible region (plus margin) at full sharpness over a small
    /// decimated whole-image base, instead of one huge whole-image texture (see
    /// `app::roi`). On by default; turning it off restores the whole-image path,
    /// which is also what the proprietary operators see then (in adaptive mode
    /// they run on the reduced visible region, by design).
    #[serde(default = "default_true")]
    pub adaptive_render: bool,
    /// Directory holding the proprietary C++ operator shared libraries (`.so`).
    /// Empty = resolve them by bare name via the system loader search path
    /// (`LD_LIBRARY_PATH`). Applied at startup (see `crate::imageproc::init`).
    #[serde(default)]
    pub cpp_lib_dir: String,
    /// The plugins switched off (§20), by name.
    #[serde(default)]
    pub plugins_off: Vec<String>,
    /// Run the proprietary operators on single-channel `uint8` / float frames
    /// too, scaled to the 16-bit range first; off restricts them to native
    /// `uint16`. On by default (see `crate::imageproc::accepts`).
    #[serde(default = "default_true")]
    pub force_ops_non_u16: bool,
    /// Run an operator's GPU build when one is loaded, else its CPU build (on
    /// by default). One setting for every operator that has a GPU build —
    /// mirrored into `crate::imageproc::set_gpu_operators`. Read from the
    /// retired per-pane LUT_ALPHA choice's key, so that choice carries over.
    #[serde(default = "default_true", alias = "lut_alpha_gpu")]
    pub gpu_operators: bool,
    /// Build a pane's display pixels on the GPU when the machine has a hardware
    /// adapter (see `crate::gpu`). **Off by default:** the CPU path is what every
    /// run used before this existed, it is the one tested on every machine, and
    /// the GPU only wins on a specific interaction (re-toning a big resident
    /// frame) — so it is opt-in rather than something a driver or a
    /// remote-desktop stack gets to surprise a user with.
    ///
    /// Read once at startup — it also selects eframe's renderer — so a change
    /// needs a restart, which the Settings panel says.
    ///
    /// An old config's `render_backend` (the former Auto/CPU/GPU dropdown) is an
    /// unknown field and simply ignored, so an instance that had it on `Auto`
    /// comes back on the CPU, which is the point of the change.
    #[serde(default)]
    pub hardware_accel: bool,
    /// The export panel's output settings, kept across runs.
    #[serde(default)]
    pub export: ExportSettings,
    /// What the layers' tags show on the image (§19).
    #[serde(default)]
    pub layer_tag: crate::layers::TagFields,
    /// Whether the LUT editor (docked beside the Transformations panel) is
    /// open — kept across runs.
    #[serde(default)]
    pub lut_editor: bool,
    /// The layers' score threshold the user last chose (the Layers window's
    /// slider) — kept across runs; `--layer-min-score` overrides it.
    #[serde(default)]
    pub layer_min_score: f64,
    /// The tool rail stays open instead of hiding (its pin) — kept across runs.
    /// Pinned by default, so the rail is seen.
    #[serde(default = "default_true")]
    pub rail_pinned: bool,
    /// The frame bar's Step value (frames per step), kept across runs.
    #[serde(default = "default_step")]
    pub step: usize,
    /// Where each tool window was left (by its panel key), and its size —
    /// reopened there, across runs.
    #[serde(default)]
    pub windows: BTreeMap<String, WindowPlace>,
    /// Where the tool windows are docked — on a side of the view, or among
    /// the panes — kept across runs: each opens there again.
    #[serde(default)]
    pub docks: DockPlaces,
    /// The saved profiles (Settings > Profiles), Basic not among them: it is
    /// built in (`crate::profiles`).
    #[serde(default)]
    pub profiles: Vec<crate::profiles::Profile>,
    /// The profile a media opens with: 0 is Basic, `k` is `profiles[k - 1]`.
    #[serde(default)]
    pub default_profile: usize,
    pub keybindings: Keybindings,
}

/// Where the tool windows are docked (`Config::docks`), by panel key. A key
/// or side this build doesn't know is skipped on load.
#[derive(Clone, PartialEq, Serialize, Deserialize, Default, Debug)]
#[serde(default)]
pub struct DockPlaces {
    /// Docked on a side of the view (`left`, `right`, `top`, `bottom`), in
    /// order along it.
    pub sides: Vec<(String, String)>,
    /// Each side's thickness (left, right, top, bottom), when it was set.
    pub side_size: Option<[f32; 4]>,
    /// Each window's share of its side's length, against the others there.
    pub weights: Vec<(String, f32)>,
    /// Docked among the panes, with the place it takes among them.
    pub cells: Vec<(String, usize)>,
}

/// The export panel's settings that persist (§10): each format's own (MP4's
/// compression and frame rate, JPEG's quality, PNG's background), and the burnt-in names' toggle and style. The rest of the panel —
/// region, frame range, file name, output height — describes one export and
/// starts fresh each run. Every field defaults on its own, so a config saved
/// before a field existed keeps the others.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportSettings {
    /// x264 CRF, 0 (lossless) – 51 (MP4).
    pub crf: u32,
    /// Frame rate (MP4).
    pub fps: f32,
    /// JPEG quality, 1 – 100.
    pub jpeg_quality: u8,
    /// A PNG's background (the area no image covers) is transparent, else
    /// black (0).
    pub png_transparent: bool,
    /// Burn each media's name into the output ("Add names").
    pub labels_on: bool,
    /// One style shared by every label (colour, background, size, position).
    pub label_style: crate::export::LabelStyle,
}

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            crf: 5,
            fps: 25.0,
            jpeg_quality: 90,
            png_transparent: true,
            labels_on: true,
            label_style: Default::default(),
        }
    }
}

fn default_language() -> String {
    DEFAULT_LANGUAGE.to_owned()
}

/// The panes' default backdrop: a dark gray.
pub const DEFAULT_BACKGROUND: [u8; 3] = [24, 24, 24];

fn default_background() -> [u8; 3] {
    DEFAULT_BACKGROUND
}

fn default_ui_scale() -> f32 {
    1.0
}

/// The cursor square's sides Settings offers, in image pixels — odd ones only.
pub const CURSOR_SIZE: std::ops::RangeInclusive<u32> = 1..=15;

fn default_cursor_size() -> u32 {
    3
}

/// The cursor square's side as drawn: odd and within `CURSOR_SIZE`, whatever
/// a hand-edited config holds.
pub fn cursor_size(n: u32) -> u32 {
    (n | 1).clamp(*CURSOR_SIZE.start(), *CURSOR_SIZE.end())
}

fn default_step() -> usize {
    10
}

/// A window's place and outer size, in points (whole ones: a sub-point jitter
/// must not rewrite the config).
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct WindowPlace {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl WindowPlace {
    pub fn of(r: egui::Rect) -> Self {
        Self {
            x: r.min.x.round(),
            y: r.min.y.round(),
            w: r.width().round(),
            h: r.height().round(),
        }
    }

    pub fn rect(&self) -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(self.x, self.y), egui::vec2(self.w, self.h))
    }
}

fn default_true() -> bool {
    true
}

fn default_cache_budget_mb() -> usize {
    1536 // 1.5 GiB
}

fn default_cpu_budget() -> usize {
    crate::cpu::DEFAULT
}

fn default_jp2_max_mp() -> usize {
    crate::media::jp2::DEFAULT_BUDGET_PX / 1_000_000
}

impl Default for Config {
    fn default() -> Self {
        Self {
            language: default_language(),
            background: DEFAULT_BACKGROUND,
            max_columns: DEFAULT_MAX_COLUMNS,
            header_parents: 0,
            ui_scale: default_ui_scale(),
            cache_budget_mb: default_cache_budget_mb(),
            cpu_budget: default_cpu_budget(),
            jp2_max_mp: default_jp2_max_mp(),
            cursor_dot: true,
            cursor_square_filled: false,
            cursor_square_size: default_cursor_size(),
            timeline_preview: true,
            adaptive_render: true,
            cpp_lib_dir: String::new(),
            plugins_off: Vec::new(),
            force_ops_non_u16: true,
            gpu_operators: true,
            hardware_accel: false,
            export: ExportSettings::default(),
            layer_tag: Default::default(),
            lut_editor: false,
            layer_min_score: 0.0,
            rail_pinned: true,
            step: default_step(),
            windows: BTreeMap::new(),
            docks: DockPlaces::default(),
            profiles: Vec::new(),
            default_profile: 0,
            keybindings: Keybindings::default(),
        }
    }
}

/// The directory cim keeps its settings in (the config JSON, and the user's
/// operator presets beside it — `op_params::UserPresets`).
pub fn config_dir() -> Option<PathBuf> {
    Some(
        directories::ProjectDirs::from("dev", "cim", "cim")?
            .config_dir()
            .to_path_buf(),
    )
}

impl Config {
    /// Keep `rect` as where window `key` is, for the next time it opens (in
    /// this run or a later one). Only a change is written: the settings are
    /// saved when they change.
    pub fn remember_window(&mut self, key: &str, rect: egui::Rect) {
        let place = WindowPlace::of(rect);
        if self.windows.get(key) != Some(&place) {
            self.windows.insert(key.to_owned(), place);
        }
    }

    fn path() -> Option<PathBuf> {
        let dir = config_dir()?;
        // On Linux the XDG config dir is `~/.config/cim`, so the file lands at
        // `~/.config/cim/cim.json`. Other platforms keep `config.json`.
        let name = if cfg!(target_os = "linux") {
            "cim.json"
        } else {
            "config.json"
        };
        Some(dir.join(name))
    }

    pub fn load() -> Self {
        let Some(path) = Self::path() else {
            return Self::default();
        };
        match std::fs::read_to_string(&path) {
            Ok(s) => {
                let mut c: Config = serde_json::from_str(&s).unwrap_or_default();
                c.keybindings.migrate();
                c
            }
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else { return };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A focused text field keeps the keys that type or edit in it; other
    /// modified shortcuts stay live.
    #[test]
    fn text_fields_keep_the_typing_keys() {
        let c = |s: &str| Chord::from_name(s).unwrap();
        for owned in [
            "R", "Shift+R", "Space", "Left", "Home", "Ctrl+C", "Ctrl+Z", "Ctrl+A",
        ] {
            assert!(c(owned).yields_to_text_edit(), "{owned}");
        }
        for live in ["Ctrl+R", "Alt+F", "Ctrl+Shift+S", "Ctrl+Alt+C"] {
            assert!(!c(live).yields_to_text_edit(), "{live}");
        }
    }

    /// A saved binding of a media slot past 8 is dropped on load, so its key
    /// can go to the action whose default it is.
    #[test]
    fn media_slots_past_eight_are_dropped() {
        assert!(!Action::all().contains(&Action::SelectMedia(8)));
        let mut kb = Keybindings::default();
        kb.map.remove(&Action::LoopStartHere.id());
        kb.map.insert("select_media_10".into(), "I".into());
        kb.migrate();
        assert!(!kb.map.contains_key("select_media_10"));
        assert_eq!(
            kb.chord_for(Action::LoopStartHere),
            Some(Chord::plain(Key::I))
        );
    }

    /// A config from when Layers was on Ctrl+A: Layers moves to L and the
    /// Agent panel takes Ctrl+A, unless L is in use; a binding of the user's
    /// own stays.
    #[test]
    fn layers_leaves_ctrl_a_to_the_agent() {
        let saved = |layers: &str, chrome: &str| {
            let mut kb = Keybindings::default();
            kb.map.remove(&Action::ToggleAgent.id());
            kb.map.insert(Action::ToggleLayers.id(), layers.into());
            kb.map.insert(Action::ToggleChrome.id(), chrome.into());
            kb.migrate();
            [Action::ToggleLayers, Action::ToggleAgent]
                .map(|a| kb.chord_for(a).map(|c| c.name()).unwrap_or_default())
        };
        assert_eq!(saved("Ctrl+A", "A"), ["L", "Ctrl+A"]);
        assert_eq!(saved("Ctrl+A", "L"), ["Ctrl+A", ""]);
        assert_eq!(saved("F2", "A"), ["F2", "Ctrl+A"]);
    }

    /// The spare mouse buttons bind like keys: stored by name, with
    /// modifiers.
    #[test]
    fn mouse_buttons_bind_as_shortcuts() {
        let middle = Chord::from_name("MiddleClick").unwrap();
        assert_eq!(middle.input, Trigger::Mouse(egui::PointerButton::Middle));
        let side = Chord::from_name("Ctrl+Mouse5").unwrap();
        assert!(side.ctrl);
        assert_eq!(Chord::from_name(&side.name()), Some(side));
        assert!(!middle.yields_to_text_edit());
        // The buttons that pan and draw stay the view's.
        assert_eq!(Trigger::mouse(egui::PointerButton::Primary), None);
    }

    /// The export settings survive a save/load, a config from before they were
    /// persisted loads with the defaults, and a partial block keeps what it has.
    #[test]
    fn export_settings_round_trip() {
        let mut c = Config::default();
        c.export.crf = 18;
        c.export.fps = 12.5;
        c.export.label_style.anchor = crate::export::LabelAnchor::TopRight;
        c.export.label_style.bg_color = eframe::egui::Color32::from_rgba_premultiplied(9, 8, 7, 60);
        let back: Config = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert!(back.export == c.export);

        let mut v = serde_json::to_value(Config::default()).unwrap();
        v.as_object_mut().unwrap().remove("export");
        let old: Config = serde_json::from_value(v.clone()).unwrap();
        assert!(old.export == ExportSettings::default());

        v["export"] = serde_json::json!({ "crf": 30 });
        let partial: Config = serde_json::from_value(v).unwrap();
        assert_eq!(partial.export.crf, 30);
        assert_eq!(partial.export.fps, ExportSettings::default().fps);
    }

    /// The parsed chords are a cache of the map: every edit is seen by the next
    /// lookup, including one made after the cache was built.
    #[test]
    fn rebinding_is_seen_through_the_parsed_cache() {
        let mut kb = Keybindings::default();
        let x = Chord::plain(Key::X);
        assert_eq!(kb.chord_for(Action::ToggleSettings), Some(x));
        kb.set(Action::ResetView, x);
        assert_eq!(kb.chord_for(Action::ResetView), Some(x));
        assert_eq!(kb.chord_for(Action::ToggleSettings), None, "taken over");
        kb.clear(Action::ResetView);
        assert_eq!(kb.chord_for(Action::ResetView), None);
        assert!(kb.bound().iter().all(|&(a, _)| a != Action::ResetView));
    }

    /// The defaults bypass `Keybindings::set` (which keeps chords unique), so a
    /// key given twice would fire both actions on every press.
    /// The cursor square is always an odd side within range, so it sits on
    /// the pixel grid — whatever a saved config holds.
    #[test]
    fn the_cursor_square_is_an_odd_size() {
        assert_eq!(cursor_size(Config::default().cursor_square_size), 3);
        assert_eq!(cursor_size(0), 1);
        assert_eq!(cursor_size(2), 3);
        assert_eq!(cursor_size(15), 15);
        assert_eq!(cursor_size(40), 15);
    }

    #[test]
    fn default_bindings_are_unique() {
        let kb = Keybindings::default();
        let mut seen = std::collections::BTreeMap::new();
        for (action, chord) in &kb.map {
            if let Some(other) = seen.insert(chord.clone(), action.clone()) {
                panic!("{chord} is bound to both {other} and {action}");
            }
        }
    }

    /// Top-level keys of a version-1 locale file, in file order. The format is
    /// one flat `key: value` per entry, so the keys are exactly the lines that
    /// start at column 0 with an identifier — no YAML parser needed (and none in
    /// the dependency tree).
    fn keys_of(src: &str) -> Vec<String> {
        src.lines()
            .filter(|l| !l.starts_with('#') && !l.starts_with(char::is_whitespace))
            .filter_map(|l| l.split_once(':'))
            .map(|(k, _)| k.trim().to_owned())
            .filter(|k| k != "_version")
            .collect()
    }

    const EN: &str = include_str!("../locales/en.yml");
    const FR: &str = include_str!("../locales/fr.yml");

    /// Every locale carries the same keys. English is only the *fallback*, so a
    /// key missing from `fr.yml` degrades silently to English in the French UI —
    /// exactly the kind of gap that survives review, hence the test.
    #[test]
    fn locales_have_the_same_keys() {
        let (en, fr) = (keys_of(EN), keys_of(FR));
        let missing: Vec<_> = en.iter().filter(|k| !fr.contains(k)).collect();
        let extra: Vec<_> = fr.iter().filter(|k| !en.contains(k)).collect();
        assert!(missing.is_empty(), "missing from fr.yml: {missing:?}");
        assert!(extra.is_empty(), "not in en.yml (typo?): {extra:?}");
        // Duplicate keys are worse than missing ones: YAML keeps the *last*, so
        // an accidental repeat silently overrides an earlier translation.
        let mut sorted = en.clone();
        sorted.sort();
        let before = sorted.len();
        sorted.dedup();
        assert_eq!(before, sorted.len(), "duplicate key in en.yml");
    }

    /// Every `t!("literal")` key in the source exists in the locales. Catches a
    /// typo or a forgotten entry, which `t!` would otherwise surface only at
    /// runtime — as the raw key in the UI.
    #[test]
    fn every_literal_key_is_translated() {
        let keys = keys_of(EN);
        let mut missing = Vec::new();
        for path in rust_sources(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src")) {
            let src = std::fs::read_to_string(&path).unwrap();
            for used in literal_keys(&src) {
                if !keys.contains(&used) {
                    missing.push(format!("{} ({})", used, path.display()));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "keys used but not defined: {missing:#?}"
        );
    }

    /// Every `t!("…")` key literal in one source file. (Dynamic keys — the
    /// `action.<id>` and `compute.reduce_<token>` families — are built from an
    /// id at runtime and so can't be checked this way; their tables are covered
    /// by `every_action_has_a_label` below.)
    fn literal_keys(src: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = src;
        while let Some(i) = rest.find("t!(") {
            rest = &rest[i + 3..];
            let after = rest.trim_start();
            let Some(body) = after.strip_prefix('"') else {
                continue;
            };
            if let Some(end) = body.find('"') {
                let key = &body[..end];
                if key
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_')
                    && key.contains('.')
                {
                    out.push(key.to_owned());
                }
            }
        }
        out
    }

    fn rust_sources(dir: std::path::PathBuf) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return out;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(rust_sources(p));
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
        out
    }

    /// A fresh config — and a saved one predating the setting — starts in the
    /// default language, and an unknown code (hand-edited config, or a locale a
    /// later build dropped) falls back to it rather than showing raw keys.
    #[test]
    fn default_language_is_shipped_and_applied() {
        assert_eq!(Config::default().language, DEFAULT_LANGUAGE);
        let old: Config = serde_json::from_str("{\"max_columns\":3,\"keybindings\":{}}").unwrap();
        assert_eq!(old.language, DEFAULT_LANGUAGE);
        assert!(LANGUAGES.iter().any(|(c, _)| *c == DEFAULT_LANGUAGE));

        apply_locale("kl");
        assert_eq!(&*rust_i18n::locale(), DEFAULT_LANGUAGE);
        for (code, _) in LANGUAGES {
            apply_locale(code);
            assert_eq!(&*rust_i18n::locale(), code);
        }
        apply_locale(DEFAULT_LANGUAGE);
    }

    /// Hardware acceleration is **opt-in**: a config saved before it existed, and
    /// one saved while the old Auto/CPU/GPU dropdown was on `Auto`, must both come
    /// back on the CPU rather than silently swapping the renderer under a user who
    /// never asked for it. The toggle also has to survive a save/load round trip,
    /// since it is only read at startup and a silently dropped value would look
    /// like the checkbox doing nothing.
    #[test]
    fn hardware_accel_defaults_off_and_round_trips() {
        let old: Config = serde_json::from_str("{\"max_columns\":3,\"keybindings\":{}}").unwrap();
        assert!(!old.hardware_accel);
        assert!(!Config::default().hardware_accel);

        // The retired dropdown's value is an unknown field now, so it is ignored
        // rather than carried over as an enabled GPU.
        let legacy = "{\"max_columns\":3,\"render_backend\":\"Auto\",\"keybindings\":{}}";
        let legacy: Config = serde_json::from_str(legacy).unwrap();
        assert!(!legacy.hardware_accel);

        for on in [false, true] {
            let c = Config {
                hardware_accel: on,
                ..Default::default()
            };
            let json = serde_json::to_string(&c).unwrap();
            let back: Config = serde_json::from_str(&json).unwrap();
            assert_eq!(back.hardware_accel, on);
        }
    }

    /// The dynamic `action.<id>` family: every bindable action must have a label
    /// entry, since `Action::label` builds the key from the id.
    #[test]
    fn every_action_has_a_label() {
        let keys = keys_of(EN);
        for a in Action::all() {
            let key = match a {
                Action::SelectMedia(_) => "action.select_media".to_owned(),
                Action::ApplyProfile(_) => "action.apply_profile".to_owned(),
                _ => format!("action.{}", a.id()),
            };
            assert!(keys.contains(&key), "no locale entry for {key}");
        }
    }
}
