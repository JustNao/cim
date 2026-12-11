//! Background offset scanner.
//!
//! The **fast** offset discovery (`media::fastscan`) finds a regular TIFF
//! sequence's whole length by binary-searching each file's page count — a
//! handful of tiny header reads per file, but still **file I/O**, which we don't
//! want on the UI thread now that it runs automatically as soon as a media opens
//! (a many-file concatenation would hitch the paint).
//!
//! So it runs here instead: a single dedicated worker thread ([`KeyedWorker`]) pulls scan jobs
//! off a queue, measures the page counts (never touching the pane's `Media` — it's
//! handed only the file paths), and posts the result back for the UI thread to
//! apply (`media::apply_offset_counts`). One thread is plenty: scans are cheap
//! and infrequent, and keeping it off the decode pool means an open's offset scan
//! never occupies a worker that should be decoding the first frame the user is
//! waiting to see. Results are keyed by pane `id` **and a generation**: the id is
//! stable across reload, so a scan still in flight when a pane is reloaded would
//! otherwise stamp stale counts onto the fresh media — the UI only applies a
//! result whose generation still matches the pane's latest request.

use std::path::PathBuf;

use crate::worker::KeyedWorker;

/// A scan: the sequence's files, and how to measure them.
pub struct ScanJob {
    pub paths: Vec<PathBuf>,
    /// `None`: the scan on open — every file from the first, by stride
    /// prediction only. `Some(k)`: one chunk of a **walk** (the IFD chains,
    /// whatever the layout) over the files `paths[k..]` — what a sequence with
    /// DAI is discovered by, so every DAI row finds its frame
    /// (`CimApp::walk_for_dai`).
    pub walk_from: Option<usize>,
}

/// What a scan measured: the job's `walk_from`, and the per-file page counts
/// — those of the leading files that measured — or why not even the first did
/// (the caller then leaves the sequence to discover its length lazily).
pub type ScanDone = (Option<usize>, Result<Vec<usize>, String>);

/// The scanner: a file list in, the measured per-file page counts out.
pub type OffsetScanner = KeyedWorker<ScanJob, ScanDone>;

/// Start the scanner thread; `ctx` is woken when a scan lands.
pub fn scanner(ctx: eframe::egui::Context) -> OffsetScanner {
    KeyedWorker::new(ctx, |job: ScanJob| match job.walk_from {
        None => (None, crate::media::scan_offset_counts(&job.paths)),
        Some(k) => (
            Some(k),
            Ok(crate::media::walk_offset_counts(
                &job.paths[k.min(job.paths.len())..],
            )),
        ),
    })
}
