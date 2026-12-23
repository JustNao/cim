//! An example DAI source: a camera records a csv line per frame, and other sensors
//! their own csv at their own rate. All have a time column; the sensors' values are
//! brought onto the frames by it.
//!
//! It takes the files named by hand (`--dai frames.csv --dai gps.csv`), the first
//! having a line per frame, or finds them by name: `flight.csv` beside `flight.tif`
//! for the frames, and `flight_sensors.csv` to join.
//!
//! Settings, in cim's `proprietary.yaml` under `plugins: dai-join:`, so that a
//! company's column names stay out of this source:
//! - `time`: the time columns' names, the first a file has being its own
//! - `unit`: what they count in, `s` (as without it), `ms`, `us` or `ns`
//! - `offset`: added to the sensors' times, in the same unit
//! - `gap`: the longest hole between two sensor lines to fill, in the same unit
//! - `angles`: the columns that are angles, in degrees

use std::path::{Path, PathBuf};

use cim_plugin::{host, Dai, Join, Request, Result, Rule, Table, Unit};

struct Sensors;

impl Dai for Sensors {
    fn load(request: &Request) -> Result<Option<Table>> {
        // Asked for every media: say no before reading anything.
        let Some((frames, sensors)) = files(request) else {
            return Ok(None);
        };
        let mut table = read(&frames)?;
        let time = time_of(&table, &frames)?;
        for path in sensors {
            let other = read(&path)?;
            join(&time, &time_of(&other, &path)?)?
                .onto(&mut table, &other)
                .map_err(|e| format!("{}: {e}", path.display()))?;
        }
        let unit = setting("unit").unwrap_or("s".into());
        let unit = Unit::parse(&unit).ok_or_else(|| format!("unknown unit {unit:?}"))?;
        table.time = Some((time, unit));
        Ok(Some(table))
    }
}

/// The csv with a line per frame, and those to join onto it.
fn files(request: &Request) -> Option<(PathBuf, Vec<PathBuf>)> {
    let csv = |p: &Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("csv"));
    if !request.named.is_empty() {
        // Alone, or another kind: cim reads it as well.
        let ours = request.named.len() > 1 && request.named.iter().all(|p| csv(p));
        return ours.then(|| (request.named[0].clone(), request.named[1..].to_vec()));
    }
    let [media] = &request.files[..] else {
        return None;
    };
    let stem = media.file_stem()?.to_str()?;
    let frames = media.with_file_name(format!("{stem}.csv"));
    let sensors = media.with_file_name(format!("{stem}_sensors.csv"));
    (sensors.is_file() && frames.is_file()).then(|| (frames, vec![sensors]))
}

fn read(path: &Path) -> Result<Table> {
    let text = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Table::parse_csv(&String::from_utf8_lossy(&text), ';')
        .map_err(|e| format!("{}: {e}", path.display()).into())
}

fn setting(key: &str) -> Option<String> {
    host()?.setting(key)
}

/// A setting that is a number.
fn number(key: &str) -> Result<Option<f64>> {
    let Some(text) = setting(key) else {
        return Ok(None);
    };
    match text.trim().parse() {
        Ok(v) => Ok(Some(v)),
        Err(_) => Err(format!("the setting {key} isn't a number: {text:?}").into()),
    }
}

/// The name of `table`'s time column.
fn time_of(table: &Table, path: &Path) -> Result<String> {
    let mut names = host().map(|h| h.settings("time")).unwrap_or_default();
    if names.is_empty() {
        names = vec!["time".into(), "timestamp".into()];
    }
    let found = names.iter().find(|n| table.column(n).is_some()).cloned();
    found.ok_or_else(|| {
        let names = names.join(", ");
        format!("{}: no time column (looked for {names})", path.display()).into()
    })
}

fn join(base: &str, other: &str) -> Result<Join> {
    let mut join = Join::by_key(base, other);
    if let Some(offset) = number("offset")? {
        join = join.offset(offset);
    }
    if let Some(gap) = number("gap")? {
        join = join.gap(gap);
    }
    for column in host().map(|h| h.settings("angles")).unwrap_or_default() {
        join = join.rule(&column, Rule::Angle(360.0));
    }
    Ok(join)
}

cim_plugin::export_plugin! { dai: Sensors }
