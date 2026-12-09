//! Tunable construction parameters of the proprietary operators (the optional
//! `cim_<op>_param_*` / `_preset_*` / `_create_with` ABI, `INTEGRATION_CPP.md`).
//!
//! An operator library that exports them describes its parameters as a
//! [`Schema`] plus its named presets. A parameter is a **variable number of
//! elements**, each `width` numbers, float or int: a scalar is one element of
//! width 1, a list `[x1 … xn]` `n` elements of width 1, and points
//! `[l1 c1; l2 c2]` two elements of width 2 ([`Shape::Rows`], one panel row per
//! element). An element count may be **driven by another parameter** — an int
//! scalar such as `window_count` sizing `windows` ([`ParamInfo::count_from`]).
//!
//! A value set ([`Values`]) holds each parameter's numbers flat, in order, its
//! element count being their number over `width`. A pane picks values through
//! its tone ([`OpParamSel`]), the render workers hand them to `create_with`
//! (flattened, with the counts beside them: [`flatten`]), and the export does
//! the same, so the view and the output agree.
//!
//! **Values are interned** ([`intern`] / [`get`]): the tone options, the render
//! job and the export plan carry only a [`ParamsRef`] — a hash of the values —
//! so they stay `Copy` (as [`crate::curve::Curve`] does with its fixed capacity),
//! `tone_sig` has a ready identity to fold in, and a worker thread resolves the
//! values itself. The table only grows by committed edits (one per released
//! slider), so it is never pruned.
//!
//! **User presets** are kept by parameter *key* rather than by position
//! ([`UserPresets`], `op_presets.json` beside the config), so a library that
//! reorders or adds parameters still reads them: a missing key takes the
//! library default's value and an unknown one is dropped ([`from_keys`]).

use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};

/// How the ⚙ panel lays a parameter out: its elements on **one** row
/// (`CIM_SHAPE_LIST`, width 1 — a scalar or a list), or **one row per element**
/// (`CIM_SHAPE_ROWS` — `[l1 c1; l2 c2]` is two rows).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    List,
    Rows,
}

/// One parameter: elements of `width` numbers, between `min_count` and
/// `max_count` of them (`None` = unbounded) — or exactly the value of the int
/// scalar `count_from`, when another parameter drives the count. Every number
/// is float or int and bounded by `min`/`max` (`NaN` = unbounded).
#[derive(Clone, Debug)]
pub struct ParamInfo {
    pub key: String,
    pub int: bool,
    pub shape: Shape,
    pub width: usize,
    pub min_count: usize,
    pub max_count: Option<usize>,
    /// The index of the int scalar whose value is this parameter's count.
    pub count_from: Option<usize>,
    pub min: f64,
    pub max: f64,
    /// `Rows` column labels (`lig`, `col`), `width` of them, or empty.
    pub col_names: Vec<String>,
}

impl ParamInfo {
    /// `v` clamped to this parameter's bounds, and rounded when it is an int.
    pub fn clamp(&self, v: f64) -> f64 {
        let mut v = if self.int { v.round() } else { v };
        if self.min.is_finite() {
            v = v.max(self.min);
        }
        if self.max.is_finite() {
            v = v.min(self.max);
        }
        v
    }

    /// `count` brought within the element-count bounds.
    pub fn clamp_count(&self, count: usize) -> usize {
        let count = count.max(self.min_count);
        self.max_count.map_or(count, |m| count.min(m))
    }

    /// Whether this is a single number, fixed (one element of width 1) — what a
    /// [`count_from`](Self::count_from) must name.
    pub fn is_scalar(&self) -> bool {
        self.width == 1 && self.min_count == 1 && self.max_count == Some(1)
    }

    /// Whether the user may add or remove elements: the count can vary and no
    /// other parameter drives it.
    pub fn resizable(&self) -> bool {
        self.count_from.is_none() && self.max_count != Some(self.min_count)
    }
}

/// Each parameter's numbers, flat and in order (`count × width` of them).
pub type Values = Vec<Vec<f64>>;

/// A preset the library ships: its name and its values.
#[derive(Clone, Debug)]
pub struct Preset {
    pub name: String,
    pub values: Values,
}

/// An operator library's parameters and presets, copied out of the library once
/// at load (no string crosses the boundary later).
#[derive(Clone, Debug)]
pub struct Schema {
    pub params: Vec<ParamInfo>,
    pub presets: Vec<Preset>,
    /// The preset plain `create` uses — what a pane with no selection shows.
    pub default: usize,
}

impl Schema {
    /// Build from the parameters and presets. `None` when it isn't usable: no
    /// parameter or preset, a default out of range, a zero width, a list wider
    /// than one, inverted count bounds, a `count_from` that isn't another int
    /// scalar, or a preset that breaks any of it (see [`Schema::fits`]).
    pub fn new(params: Vec<ParamInfo>, presets: Vec<Preset>, default: usize) -> Option<Self> {
        let n = params.len();
        let sound = |p: &ParamInfo, params: &[ParamInfo]| {
            p.width >= 1
                && (p.shape == Shape::Rows || p.width == 1)
                && p.max_count.is_none_or(|m| m >= p.min_count)
                && (p.col_names.is_empty() || p.col_names.len() == p.width)
                && p.count_from.is_none_or(|d| {
                    d < n
                        && params[d].int
                        && params[d].is_scalar()
                        && params[d].count_from.is_none()
                })
        };
        let schema = Schema {
            params,
            presets,
            default,
        };
        let ok = n > 0
            && schema.params.iter().all(|p| sound(p, &schema.params))
            && schema.default < schema.presets.len()
            && schema.presets.iter().all(|p| schema.fits(&p.values));
        ok.then_some(schema)
    }

    /// Whether `values` is a valid set: one entry per parameter, a whole number
    /// of elements each, every count within its bounds and equal to its driver's
    /// value, every number within its bounds.
    pub fn fits(&self, values: &Values) -> bool {
        values.len() == self.params.len()
            && self.params.iter().zip(values).all(|(p, v)| {
                let count = v.len() / p.width;
                v.len() % p.width == 0
                    && p.clamp_count(count) == count
                    && p.count_from
                        .is_none_or(|d| self.driven_count(values, d) == Some(count))
                    && v.iter().all(|&x| p.clamp(x) == x)
            })
    }

    /// The count driver `d`'s value as an element count.
    fn driven_count(&self, values: &Values, d: usize) -> Option<usize> {
        let x = *values.get(d)?.first()?;
        (x >= 0.0).then_some(x as usize)
    }

    /// The default preset's values.
    pub fn default_values(&self) -> &Values {
        &self.presets[self.default].values
    }

    /// `values` made valid, keeping as much of it as it can: numbers clamped,
    /// each count clamped to its bounds — or set to its driver's (clamped) value
    /// — by dropping trailing elements or adding new ones. A new element is the
    /// default preset's element at that position when it has one, else a copy of
    /// the last, else each number's lower bound (or 0). What every edit and
    /// every value read from outside (a user preset, the view command) goes
    /// through, so a pane only ever holds a set [`fits`](Self::fits) accepts.
    pub fn normalize(&self, mut values: Values) -> Values {
        values.resize(self.params.len(), Vec::new());
        // Drivers first: a dependent's count reads its driver's final value.
        for pass in [false, true] {
            for (i, p) in self.params.iter().enumerate() {
                if p.count_from.is_some() != pass {
                    continue;
                }
                let have = values[i].len() / p.width;
                let want = match p.count_from {
                    Some(d) => {
                        let n = self.driven_count(&values, d).unwrap_or(0);
                        let n = p.clamp_count(n);
                        // Write a clamped count back to the driver, so the two agree.
                        if self.driven_count(&values, d) != Some(n) {
                            values[d] = vec![self.params[d].clamp(n as f64)];
                        }
                        p.clamp_count(self.driven_count(&values, d).unwrap_or(0))
                    }
                    None => p.clamp_count(have),
                };
                values[i] = self.resize(i, std::mem::take(&mut values[i]), want);
            }
        }
        values
    }

    /// Parameter `i`'s numbers `v` brought to `count` elements — dropping
    /// trailing ones, or adding the default preset's element at that position,
    /// else a copy of the last, else each number's lower bound (or 0) — and
    /// clamped. What [`normalize`](Self::normalize) resizes with, and the ⚙
    /// panel's + adds with. `count` is taken as given (not clamped).
    pub fn resize(&self, i: usize, mut v: Vec<f64>, count: usize) -> Vec<f64> {
        let p = &self.params[i];
        let w = p.width;
        v.truncate((v.len() / w).min(count) * w);
        for e in v.len() / w..count {
            let def = &self.default_values()[i];
            let elem: Vec<f64> = if def.len() >= (e + 1) * w {
                def[e * w..(e + 1) * w].to_vec()
            } else if v.len() >= w {
                v[v.len() - w..].to_vec()
            } else {
                vec![if p.min.is_finite() { p.min } else { 0.0 }; w]
            };
            v.extend(elem);
        }
        for x in &mut v {
            *x = p.clamp(*x);
        }
        v
    }
}

/// `values` as the library receives them: each parameter's element count, and
/// every number in one flat array.
pub fn flatten(schema: &Schema, values: &Values) -> (Vec<usize>, Vec<f64>) {
    let counts = schema
        .params
        .iter()
        .zip(values)
        .map(|(p, v)| v.len() / p.width)
        .collect();
    (counts, values.concat())
}

/// Interned parameter values: the hash of the value bits. Equal values intern
/// to the same reference.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ParamsRef(u64);

static TABLE: RwLock<Option<HashMap<u64, Arc<Values>>>> = RwLock::new(None);

fn hash_values(values: &Values) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    values.len().hash(&mut h);
    for p in values {
        p.len().hash(&mut h);
        for v in p {
            v.to_bits().hash(&mut h);
        }
    }
    h.finish()
}

/// Intern `values`, returning their reference.
pub fn intern(values: &Values) -> ParamsRef {
    let key = hash_values(values);
    let mut table = TABLE.write().unwrap();
    table
        .get_or_insert_with(HashMap::new)
        .entry(key)
        .or_insert_with(|| Arc::new(values.clone()));
    ParamsRef(key)
}

/// The values behind a reference.
pub fn get(r: ParamsRef) -> Option<Arc<Values>> {
    TABLE.read().unwrap().as_ref()?.get(&r.0).cloned()
}

/// Where a pane's values started from, for the preset dropdown's label: a
/// library preset (by index) or a user preset (by its stable id).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Origin {
    Library(usize),
    User(u64),
}

/// A pane's chosen values for one operator plus where they came from.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Sel {
    pub values: ParamsRef,
    pub origin: Origin,
}

/// A pane's selections, one per tunable operator. `None` = the library's own
/// default (plain `create`, exactly the behaviour without this feature).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct OpParamSel {
    pub lut_alpha: Option<Sel>,
    pub boost: Option<Sel>,
    pub details: Option<Sel>,
}

impl OpParamSel {
    /// The selection for `op`.
    pub fn get(&self, op: crate::imageproc::Op) -> Option<Sel> {
        match op {
            crate::imageproc::Op::LutAlpha => self.lut_alpha,
            crate::imageproc::Op::Boost => self.boost,
            crate::imageproc::Op::Details => self.details,
        }
    }

    /// Set the selection for `op`.
    pub fn set(&mut self, op: crate::imageproc::Op, sel: Option<Sel>) {
        match op {
            crate::imageproc::Op::LutAlpha => self.lut_alpha = sel,
            crate::imageproc::Op::Boost => self.boost = sel,
            crate::imageproc::Op::Details => self.details = sel,
        }
    }
}

/// `values` by parameter key, each flat (for user presets and the view
/// command; the count is the length over the parameter's width).
pub fn to_keys(schema: &Schema, values: &Values) -> BTreeMap<String, Vec<f64>> {
    schema
        .params
        .iter()
        .zip(values)
        .map(|(p, v)| (p.key.clone(), v.clone()))
        .collect()
}

/// Values from values by key: a missing key (or one that isn't a whole number
/// of elements) takes the library default's value, an unknown key is dropped,
/// and the result is [`normalize`](Schema::normalize)d — counts and numbers
/// brought within their bounds, a driven count following its driver.
pub fn from_keys(schema: &Schema, keyed: &BTreeMap<String, Vec<f64>>) -> Values {
    from_keys_over(schema, schema.default_values().clone(), keyed)
}

/// [`from_keys`] over `base` (a named preset's values) instead of the library
/// default: the keys given replace its values, the rest keep them.
pub fn from_keys_over(
    schema: &Schema,
    mut base: Values,
    keyed: &BTreeMap<String, Vec<f64>>,
) -> Values {
    for (p, slot) in schema.params.iter().zip(&mut base) {
        if let Some(v) = keyed.get(&p.key).filter(|v| v.len() % p.width == 0) {
            *slot = v.clone();
        }
    }
    schema.normalize(base)
}

/// The view command's text for `values`: the parameters that differ from the
/// library default, `KEY=v/v/v` (flat — an element of width 2 is two numbers)
/// joined by `,`. Empty when nothing differs.
pub fn to_token(schema: &Schema, values: &Values) -> String {
    to_token_from(schema, values, schema.default_values())
}

/// [`to_token`] against `base` (a named preset's values) instead of the
/// library default: only what was changed from it.
pub fn to_token_from(schema: &Schema, values: &Values, base: &Values) -> String {
    schema
        .params
        .iter()
        .zip(values.iter().zip(base))
        .filter(|(_, (v, d))| v != d)
        .map(|(p, (v, _))| {
            let v: Vec<String> = v.iter().map(|x| x.to_string()).collect();
            format!("{}={}", p.key, v.join("/"))
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// One `--op-params` value after its `N=`: the operator's id, the preset it
/// starts from by name (`OP[NAME]`, else the library default) and the
/// parameters changed from it (`:KEY=v,…`, may be absent).
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub op: String,
    pub preset: Option<String>,
    pub params: BTreeMap<String, Vec<f64>>,
}

impl Spec {
    /// The text [`Self::parse`] reads back.
    pub fn text(op: &str, preset: Option<&str>, token: &str) -> String {
        let mut s = op.to_string();
        if let Some(name) = preset {
            s.push('[');
            s.push_str(name);
            s.push(']');
        }
        if !token.is_empty() || preset.is_none() {
            s.push(':');
            s.push_str(token);
        }
        s
    }

    /// Parse `OP:TOKEN`, `OP[NAME]` or `OP[NAME]:TOKEN`. A preset name may
    /// hold anything but a `]` followed by `:` — the token never has a `]`,
    /// so the last `]:` is the one that ends the name.
    pub fn parse(s: &str) -> Result<Spec, String> {
        let bracket = s.find('[').filter(|&b| s.find(':').is_none_or(|c| b < c));
        let (op, preset, token) = match bracket {
            Some(b) => {
                let (name, token) = match s.rfind("]:").filter(|&k| k > b) {
                    Some(k) => (&s[b + 1..k], &s[k + 2..]),
                    None if s.ends_with(']') => (&s[b + 1..s.len() - 1], ""),
                    None => return Err(format!("unclosed preset name in {s:?}")),
                };
                (&s[..b], Some(name.to_string()), token)
            }
            None => {
                let (op, token) = s
                    .split_once(':')
                    .ok_or_else(|| format!("expected OP:PARAMS or OP[PRESET], got {s:?}"))?;
                (op, None, token)
            }
        };
        Ok(Spec {
            op: op.trim().to_string(),
            preset,
            params: parse_token(token)?,
        })
    }
}

/// Parse [`to_token`]'s text into values by key (resolved against a schema
/// later, by [`from_keys`], since the CLI parses before any library loads).
pub fn parse_token(s: &str) -> Result<BTreeMap<String, Vec<f64>>, String> {
    let mut out = BTreeMap::new();
    for part in s.split(',').filter(|p| !p.trim().is_empty()) {
        let (k, v) = part
            .split_once('=')
            .ok_or_else(|| format!("expected KEY=VALUE, got {part:?}"))?;
        // An empty value is a parameter with no elements.
        let vals = v
            .split('/')
            .filter(|x| !x.trim().is_empty())
            .map(|x| {
                x.trim()
                    .parse::<f64>()
                    .map_err(|_| format!("bad number {x:?}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        out.insert(k.trim().to_string(), vals);
    }
    Ok(out)
}

/// One user preset: a stable id (so a rename keeps a pane's origin), a name and
/// the values by key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserPreset {
    pub id: u64,
    pub name: String,
    pub params: BTreeMap<String, Vec<f64>>,
}

/// The user's presets, per operator id (`lut_alpha`, `boost`, `details` — stable ids, never
/// the proprietary names). Saved as `op_presets.json` beside the config.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UserPresets {
    #[serde(flatten)]
    pub ops: BTreeMap<String, Vec<UserPreset>>,
}

impl UserPresets {
    fn path() -> Option<PathBuf> {
        Some(crate::settings::config_dir()?.join("op_presets.json"))
    }

    /// Load the saved presets (none when there is no file or it doesn't parse).
    pub fn load() -> Self {
        Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Write the presets; `Err` carries the reason for the status line.
    pub fn save(&self) -> Result<(), String> {
        let path = Self::path().ok_or_else(|| "no config directory".to_string())?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let s = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path, s).map_err(|e| e.to_string())
    }

    /// The presets of operator `op`.
    pub fn of(&self, op: &str) -> &[UserPreset] {
        self.ops.get(op).map(Vec::as_slice).unwrap_or(&[])
    }

    /// The preset of `op` with `id`.
    pub fn find(&self, op: &str, id: u64) -> Option<&UserPreset> {
        self.of(op).iter().find(|p| p.id == id)
    }

    /// Add a preset to `op`, returning its new id (one past the largest in use).
    pub fn add(&mut self, op: &str, name: String, params: BTreeMap<String, Vec<f64>>) -> u64 {
        let id = self
            .ops
            .values()
            .flatten()
            .map(|p| p.id)
            .max()
            .map_or(1, |m| m + 1);
        self.ops
            .entry(op.to_string())
            .or_default()
            .push(UserPreset { id, name, params });
        id
    }

    /// Rename preset `id` of `op`.
    pub fn rename(&mut self, op: &str, id: u64, name: String) {
        if let Some(p) = self
            .ops
            .get_mut(op)
            .and_then(|v| v.iter_mut().find(|p| p.id == id))
        {
            p.name = name;
        }
    }

    /// Delete preset `id` of `op`.
    pub fn delete(&mut self, op: &str, id: u64) {
        if let Some(v) = self.ops.get_mut(op) {
            v.retain(|p| p.id != id);
            if v.is_empty() {
                self.ops.remove(op);
            }
        }
    }
}

/// A plain parameter for the tests: `width` 1 in one row, exactly `len`
/// numbers when `len` is given, else any number of them.
#[cfg(test)]
pub fn test_param(key: &str, int: bool, len: Option<usize>, min: f64, max: f64) -> ParamInfo {
    ParamInfo {
        key: key.into(),
        int,
        shape: Shape::List,
        width: 1,
        min_count: len.unwrap_or(0),
        max_count: len,
        count_from: None,
        min,
        max,
        col_names: Vec::new(),
    }
}

/// `gamma` (float scalar), `output` (two ints), `window_count` (int scalar)
/// and `windows` (`[lig col]` rows, as many as `window_count`).
#[cfg(test)]
pub fn test_schema() -> Schema {
    let windows = ParamInfo {
        shape: Shape::Rows,
        width: 2,
        min_count: 0,
        max_count: Some(8),
        count_from: Some(2),
        col_names: vec!["lig".into(), "col".into()],
        ..test_param("windows", true, None, 0.0, 4096.0)
    };
    Schema::new(
        vec![
            test_param("gamma", false, Some(1), 0.1, 10.0),
            test_param("output", true, Some(2), 0.0, 65535.0),
            test_param("window_count", true, Some(1), 0.0, 8.0),
            windows,
        ],
        vec![
            Preset {
                name: "Standard".into(),
                values: vec![vec![1.0], vec![0.0, 65535.0], vec![1.0], vec![16.0, 16.0]],
            },
            Preset {
                name: "Bright".into(),
                values: vec![
                    vec![0.6],
                    vec![0.0, 65535.0],
                    vec![2.0],
                    vec![8.0, 8.0, 32.0, 32.0],
                ],
            },
        ],
        0,
    )
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A selection from a named preset is written as the name and only what
    /// was changed from it, and reads back to the same values.
    #[test]
    fn a_named_preset_writes_only_its_changes() {
        let s = test_schema();
        let bright = s.presets[1].values.clone();
        // Untouched: the name alone.
        assert_eq!(to_token_from(&s, &bright, &bright), "");
        let text = Spec::text("lut_alpha", Some("Bright"), "");
        assert_eq!(text, "lut_alpha[Bright]");
        let spec = Spec::parse(&text).unwrap();
        assert_eq!(from_keys_over(&s, bright.clone(), &spec.params), bright);
        // One parameter changed: just that one.
        let mut changed = bright.clone();
        changed[0] = vec![2.5];
        let tok = to_token_from(&s, &changed, &bright);
        assert_eq!(tok, "gamma=2.5");
        let spec = Spec::parse(&Spec::text("lut_alpha", Some("Bright"), &tok)).unwrap();
        assert_eq!(spec.preset.as_deref(), Some("Bright"));
        assert_eq!(from_keys_over(&s, bright.clone(), &spec.params), changed);
        // From the default: unnamed, the difference from it, as before.
        let spec = Spec::parse(&Spec::text("lut_alpha", None, &to_token(&s, &changed))).unwrap();
        assert_eq!(spec.preset, None);
        assert_eq!(from_keys(&s, &spec.params), changed);
    }

    #[test]
    fn equal_values_intern_to_one_reference() {
        let a = intern(&vec![vec![1.0], vec![2.0]]);
        let b = intern(&vec![vec![1.0], vec![2.0]]);
        let c = intern(&vec![vec![1.0], vec![2.5]]);
        // Same numbers, split differently between parameters: not the same set.
        let d = intern(&vec![vec![1.0, 2.0], vec![]]);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
        assert_eq!(*get(a).unwrap(), vec![vec![1.0], vec![2.0]]);
    }

    #[test]
    fn schema_refuses_inconsistent_parameters_and_presets() {
        let s = test_schema();
        assert!(s.fits(s.default_values()));
        let preset = |values| Preset {
            name: "x".into(),
            values,
        };
        let one = |p: ParamInfo, values| Schema::new(vec![p], vec![preset(values)], 0);
        // A fixed-length list given the wrong count.
        assert!(one(
            test_param("g", false, Some(2), f64::NAN, f64::NAN),
            vec![vec![1.0]]
        )
        .is_none());
        // A list wider than one number per element.
        let wide = ParamInfo {
            width: 2,
            ..test_param("g", false, None, f64::NAN, f64::NAN)
        };
        assert!(one(wide.clone(), vec![vec![1.0, 2.0]]).is_none());
        // A rows parameter whose numbers aren't a whole number of elements.
        let rows = ParamInfo {
            shape: Shape::Rows,
            ..wide
        };
        assert!(one(rows.clone(), vec![vec![1.0, 2.0, 3.0]]).is_none());
        assert!(one(rows, vec![vec![1.0, 2.0, 3.0, 4.0]]).is_some());
        // A preset whose driven count disagrees with its driver.
        let mut bad = test_schema();
        bad.presets[1].values[2] = vec![3.0];
        assert!(Schema::new(bad.params.clone(), bad.presets, 0).is_none());
        // A count driver that isn't an int scalar.
        let mut params = test_schema().params;
        params[3].count_from = Some(0); // `gamma`: a float
        assert!(Schema::new(params, test_schema().presets, 0).is_none());
        assert!(Schema::new(vec![], vec![], 0).is_none());
    }

    /// The driver sizes the driven parameter: raising it adds elements (the
    /// default's, else copies of the last), lowering it drops trailing ones, and
    /// a driver past its dependent's bounds is pulled back to them.
    #[test]
    fn a_driven_count_follows_its_driver() {
        let s = test_schema();
        let mut v = s.presets[1].values.clone();
        v[2] = vec![4.0];
        let up = s.normalize(v);
        assert_eq!(up[3], vec![8.0, 8.0, 32.0, 32.0, 32.0, 32.0, 32.0, 32.0]);
        assert!(s.fits(&up));
        let mut v = up;
        v[2] = vec![1.0];
        assert_eq!(s.normalize(v)[3], vec![8.0, 8.0]);
        // From nothing, a new element is the default preset's.
        let mut v = s.default_values().clone();
        v[2] = vec![0.0];
        let none = s.normalize(v);
        assert!(none[3].is_empty() && s.fits(&none));
        let mut v = none;
        v[2] = vec![1.0];
        assert_eq!(s.normalize(v)[3], vec![16.0, 16.0]);
        // Numbers are clamped, ints rounded.
        let mut v = s.default_values().clone();
        v[3] = vec![-5.0, 9999.4];
        assert_eq!(s.normalize(v)[3], vec![0.0, 4096.0]);
    }

    #[test]
    fn values_round_trip_by_key_with_missing_and_unknown_keys() {
        let s = test_schema();
        let v = s.presets[1].values.clone();
        assert_eq!(from_keys(&s, &to_keys(&s, &v)), v);
        // A missing key takes the default; an unknown key is dropped; values are
        // clamped and ints rounded; numbers that aren't whole elements are refused.
        let mut partial = BTreeMap::new();
        partial.insert("gamma".to_string(), vec![50.0]);
        partial.insert("nope".to_string(), vec![1.0]);
        assert_eq!(from_keys(&s, &partial)[0], vec![10.0]);
        partial.insert("output".to_string(), vec![1.4, 2.6]);
        assert_eq!(from_keys(&s, &partial)[1], vec![1.0, 3.0]);
        partial.insert("windows".to_string(), vec![1.0, 2.0, 3.0]);
        assert_eq!(from_keys(&s, &partial)[3], vec![16.0, 16.0]);
        // A count read by key follows the driver, not the list's own length.
        partial.insert("window_count".to_string(), vec![2.0]);
        partial.insert("windows".to_string(), vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        assert_eq!(from_keys(&s, &partial)[3], vec![1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn token_names_only_what_differs_and_parses_back() {
        let s = test_schema();
        assert_eq!(to_token(&s, s.default_values()), "");
        let v = s.presets[1].values.clone();
        let tok = to_token(&s, &v);
        assert_eq!(tok, "gamma=0.6,window_count=2,windows=8/8/32/32");
        assert_eq!(from_keys(&s, &parse_token(&tok).unwrap()), v);
        assert!(parse_token("gamma").is_err());
        assert!(parse_token("gamma=x").is_err());
        assert_eq!(
            parse_token("windows=").unwrap()["windows"],
            Vec::<f64>::new()
        );
    }

    #[test]
    fn flatten_gives_the_counts_beside_the_numbers() {
        let s = test_schema();
        let (counts, flat) = flatten(&s, &s.presets[1].values);
        assert_eq!(counts, vec![1, 2, 1, 2]);
        assert_eq!(flat, vec![0.6, 0.0, 65535.0, 2.0, 8.0, 8.0, 32.0, 32.0]);
    }

    #[test]
    fn user_presets_add_rename_delete_and_serialise() {
        let mut u = UserPresets::default();
        let s = test_schema();
        let a = u.add("lut_alpha", "mine".into(), to_keys(&s, s.default_values()));
        let b = u.add("lut_alpha", "other".into(), BTreeMap::new());
        assert_ne!(a, b);
        u.rename("lut_alpha", a, "renamed".into());
        assert_eq!(u.find("lut_alpha", a).unwrap().name, "renamed");
        let json = serde_json::to_string(&u).unwrap();
        let back: UserPresets = serde_json::from_str(&json).unwrap();
        assert_eq!(back, u);
        u.delete("lut_alpha", a);
        u.delete("lut_alpha", b);
        assert!(u.of("lut_alpha").is_empty());
        assert!(u.ops.is_empty());
        // A new id never reuses one that's still in use.
        let c = u.add("boost", "x".into(), BTreeMap::new());
        let d = u.add("lut_alpha", "y".into(), BTreeMap::new());
        assert_ne!(c, d);
    }
}
