//! A media's DAI put together by a plugin (§20.6), as one more [`Table`].

use std::ffi::c_void;
use std::path::PathBuf;

use cim_plugin::abi;
use rust_i18n::t;

use super::{all, answer, Plugin};
use crate::dai::{Table, Value};

/// The table the first plugin that wants this media gives, and why those that
/// failed did. `named` are the user's (`--dai`), empty when cim is looking.
pub fn dai_table(
    files: &[PathBuf],
    named: &[PathBuf],
    sequence: bool,
) -> (Option<Table>, Vec<String>) {
    let mut errors = Vec::new();
    for p in all() {
        if !p.usable() || !p.manifest.dai {
            continue;
        }
        match ask(p, files, named, sequence) {
            Ok(None) => {}
            Ok(Some(t)) => return (Some(t), errors),
            Err(why) => {
                errors.push(t!("plugins.failed", plugin = p.name(), why = why).into_owned())
            }
        }
    }
    (None, errors)
}

/// What the plugin gives, as it comes.
#[derive(Default)]
struct Given {
    columns: Vec<(String, Vec<(Value, bool)>)>,
    time: Option<(String, f64)>,
}

/// `p`'s table for the media made of `files`, `None` when it declines.
pub(super) fn ask(
    p: &'static Plugin,
    files: &[PathBuf],
    named: &[PathBuf],
    sequence: bool,
) -> Result<Option<Table>, String> {
    let load = p
        .api()?
        .dai
        .and_then(|a| a.load)
        .ok_or_else(|| t!("plugins.no_dai").into_owned())?;
    let strs = |l: &[PathBuf]| -> Vec<abi::Str> { l.iter().map(|f| abi::Str::path(f)).collect() };
    let (files, named) = (strs(files), strs(named));
    let request = abi::DaiRequest {
        size: std::mem::size_of::<abi::DaiRequest>(),
        files: files.as_ptr(),
        n_files: files.len(),
        named: named.as_ptr(),
        n_named: named.len(),
        flags: if sequence { abi::DAI_SEQUENCE } else { 0 },
        reserved: 0,
    };
    let mut given = Given::default();
    let out = abi::DaiOut {
        size: std::mem::size_of::<abi::DaiOut>(),
        ctx: &mut given as *mut Given as *mut c_void,
        column: Some(put_column),
        time: Some(put_time),
    };
    let mut why = String::new();
    // SAFETY: the ABI's call, its arguments alive until it returns.
    let code = unsafe { load(&request, &out, abi::TextOut::into(&mut why)) };
    if answer(code, (), why)?.is_none() {
        return Ok(None);
    }
    let rows = given.columns.iter().map(|(_, c)| c.len()).max();
    let Some(n) = rows.filter(|&n| n > 0) else {
        return Err(t!("plugins.empty_table").into_owned());
    };
    let width = given.columns.len();
    let mut rows = vec![Vec::with_capacity(width); n];
    let mut filled = Vec::new();
    let mut names = Vec::with_capacity(width);
    for (c, (name, cells)) in given.columns.into_iter().enumerate() {
        names.push(name);
        let mut cells = cells.into_iter();
        for (r, row) in rows.iter_mut().enumerate() {
            let (value, worked_out) = cells.next().unwrap_or((Value::Empty, false));
            row.push(value);
            if worked_out {
                filled.resize(n * width, false);
                filled[r * width + c] = true;
            }
        }
    }
    // Its files are its own business: the table goes by the plugin's folder.
    let mut table = Table::joined(p.dir.clone(), names, rows, filled);
    if let Some((name, ns)) = given.time.filter(|(_, ns)| ns.is_finite() && *ns > 0.0) {
        table.time = (table.columns.iter().position(|c| *c == name)).map(|c| (c, ns));
    }
    Ok(Some(table))
}

unsafe extern "C" fn put_column(
    ctx: *mut c_void,
    name: abi::Str,
    cells: *const abi::Cell,
    n: usize,
) {
    // SAFETY: `ctx` is the `Given` of the running call; the rest is the plugin's,
    // valid for this one.
    let (given, name, cells) = unsafe {
        let cells = match cells.is_null() || n == 0 {
            true => &[],
            false => std::slice::from_raw_parts(cells, n),
        };
        (&mut *(ctx as *mut Given), name.text(), cells)
    };
    let value = |c: &abi::Cell| match c.kind {
        abi::CELL_INT => Value::Int(c.int),
        abi::CELL_FLOAT => Value::Float(c.float),
        // SAFETY: as above.
        abi::CELL_TEXT => Value::Text(unsafe { c.text.text() }),
        _ => Value::Empty,
    };
    let cells = cells
        .iter()
        .map(|c| (value(c), c.flags & abi::CELL_FILLED != 0))
        .collect();
    given.columns.push((name, cells));
}

unsafe extern "C" fn put_time(ctx: *mut c_void, name: abi::Str, ns: f64) {
    // SAFETY: as in `put_column`.
    unsafe { (*(ctx as *mut Given)).time = Some((name.text(), ns)) }
}
