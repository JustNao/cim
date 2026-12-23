//! The background workers and the UI-side record of what each has in flight.
//!
//! Every pool here reports back by pane `id` and wakes the UI when a job lands.
//! Grouped so the "a pane's contents changed" teardown lives in one place
//! ([`Workers::forget_pane`]): a stranded in-flight guard blocks that pane's
//! next job forever, and with renders gating the lock-step commit that stalls
//! the whole timeline.

use std::collections::{HashMap, HashSet};

use eframe::egui;

use super::roi;
use crate::decoder::BackgroundDecoder;

pub(super) struct Workers {
    pub decoder: BackgroundDecoder,
    /// `(pane id, frame)` decodes and probes queued on `decoder`.
    pub inflight: HashSet<(u64, usize)>,
    /// One render thread per pane (see [`crate::renderer`]).
    pub renderer: crate::renderer::RenderPool,
    /// The renders each pane has queued on its worker, oldest first (see
    /// [`Flight`]). At most one is for what the pane shows next (`!ahead`), so
    /// rapid tone / frame changes coalesce; the rest render ahead of playback.
    flights: HashMap<u64, Vec<Flight>>,
    /// The tag the next render request is filed under.
    next_tag: u64,
    /// Frames rendered ahead of playback, landed but not uploaded yet: they
    /// wait here as CPU images so a burst of them (the queue refilling after
    /// a seek or a start) is spread over several paints instead of stalling
    /// one (`CimApp::drain_uploads`). Oldest — nearest — first.
    pub uploads: std::collections::VecDeque<(Flown, crate::renderer::RenderDone)>,
    /// Finished adaptive-render regions, LRU'd across panes (see [`roi`]).
    pub regions: roi::RegionCache,
    /// Page counts of fast-scannable sequences, measured off the UI thread.
    pub scanner: crate::offsets::OffsetScanner,
    /// Source-file signatures for auto-reload.
    pub watcher: crate::watcher::FileWatcher,
    /// Rate limit on signing requests, independent of the repaint rate.
    pub watch_polled_at: f64,
    /// DAI files found and parsed beside opened media.
    pub dai: crate::dai::DaiLoader,
    /// Each DAI lookup in flight's progress, by pane id, and whether its
    /// partial results are shown (`CimApp::pump_dai`). Dropping one abandons
    /// its lookup.
    pub dai_progress: HashMap<u64, (std::sync::Arc<crate::dai::Progress>, bool)>,
    /// Panes whose DAI is another's lookup (follower id → that pane's id): a
    /// replica (`-r`), or any pane of the same files and named DAI, asked
    /// while that lookup runs. They take what it reads, as it reads it.
    pub dai_follow: HashMap<u64, u64>,
    /// Which frames pass the DAI filter (`CimApp::refresh_dai_filter`), by
    /// pane id.
    pub dai_filter: crate::worker::KeyedWorker<super::dai_filter::Job, super::dai_filter::Done>,
    /// Layer files read for the panes (§19, `CimApp::request_layers`).
    pub layers: crate::worker::KeyedWorker<crate::layers::Job, crate::layers::Done>,
    /// The plugins' layers loaded and drawn (§20.4, `CimApp::stage_plugin_layers`).
    pub plugin_layers: crate::worker::KeyedWorker<
        super::plugin_layers::Job,
        super::plugin_layers::Done,
        super::plugin_layers::Key,
    >,
    /// The panes' layer files signed, for their re-reading (§19 phase 4,
    /// `CimApp::poll_layer_watches`): every file a layer reads, found on the
    /// worker (a folder's csv, a list's lines).
    pub layer_watch: crate::watcher::FileWatcher,
    /// IFD offsets of the pages the panes show, for the View command window's
    /// *Add offsets* (`CimApp::drive_viewcmd_offsets`): header walks, file I/O.
    pub page_offsets: crate::worker::KeyedWorker<super::OffsetAsk, Result<u64, String>>,
    /// Integer frames' level counts for the Global statistics clip
    /// (`CimApp::drive_global_clips`), by pane id: whole-image scans.
    pub counts: crate::worker::KeyedWorker<Vec<std::sync::Arc<crate::media::FrameData>>, ()>,
    /// Timeline hover-preview thumbnails. A pool of its own because the
    /// per-pane renderer's results gate the lock-step commit.
    pub thumbs: crate::thumbs::ThumbPool,
    pub thumb_cache: crate::thumbs::ThumbCache,
    /// Every Compute result — reductions, generated frames, Surface grids and
    /// cells — computed off the UI thread, by `(pane id, job)`.
    pub compute: crate::worker::KeyedWorker<
        super::compute::ComputeJob,
        super::compute::ComputeDone,
        (u64, super::compute::JobKey),
    >,
    /// The statistics panes show of their frames (zone chip, zone and frame
    /// histograms, Bits), by `(pane id, which)`.
    pub stats: crate::worker::KeyedWorker<
        super::stats::Job,
        super::stats::Done,
        (u64, super::stats::Kind),
    >,
    /// The Measure window's frame statistics, by `(pane id, frame)`.
    pub measure: super::measure::MeasureWorker,
    /// The same, by a plugin (§20.5).
    pub plugin_measure: super::measure::MeasureWorker,
    /// The plugins' measurements of the frames shown, and which there are.
    pub plugin_readings: super::plugin_measures::Worker,
}

impl Workers {
    pub fn new(decode_threads: usize, ctx: &egui::Context) -> Self {
        Self {
            decoder: BackgroundDecoder::new(decode_threads, ctx.clone()),
            inflight: HashSet::new(),
            renderer: crate::renderer::RenderPool::new(ctx.clone()),
            flights: HashMap::new(),
            next_tag: 0,
            uploads: std::collections::VecDeque::new(),
            regions: roi::RegionCache::default(),
            scanner: crate::offsets::scanner(ctx.clone()),
            watcher: crate::watcher::watcher(ctx.clone()),
            watch_polled_at: f64::NEG_INFINITY,
            dai: crate::dai::loader(ctx.clone()),
            dai_progress: HashMap::new(),
            dai_follow: HashMap::new(),
            dai_filter: crate::worker::KeyedWorker::new(ctx.clone(), super::dai_filter::run),
            layers: crate::layers::loader(ctx.clone()),
            // As the decode pool: as much file I/O as computing.
            plugin_layers: crate::worker::KeyedWorker::pool(
                ctx.clone(),
                decode_threads.min(4),
                super::plugin_layers::run,
            ),
            layer_watch: crate::worker::KeyedWorker::new(
                ctx.clone(),
                |paths: Vec<std::path::PathBuf>| {
                    crate::watcher::sign_paths(&crate::layers::watched_files(&paths))
                },
            ),
            page_offsets: crate::worker::KeyedWorker::new(ctx.clone(), |ask: super::OffsetAsk| {
                crate::media::page_offset(&ask.path, ask.origin, ask.page)
            }),
            counts: crate::worker::KeyedWorker::new(
                ctx.clone(),
                |frames: Vec<std::sync::Arc<crate::media::FrameData>>| {
                    crate::cpu::install(|| {
                        for f in frames {
                            f.level_counts();
                        }
                    })
                },
            ),
            thumbs: crate::thumbs::ThumbPool::new(ctx.clone()),
            thumb_cache: crate::thumbs::ThumbCache::default(),
            compute: crate::worker::KeyedWorker::new(ctx.clone(), super::compute::run_compute),
            stats: crate::worker::KeyedWorker::new(ctx.clone(), super::stats::run),
            measure: crate::worker::KeyedWorker::new(ctx.clone(), super::measure::run_measure),
            plugin_measure: crate::worker::KeyedWorker::pool(
                ctx.clone(),
                decode_threads.min(4),
                super::measure::run_measure,
            ),
            plugin_readings: crate::worker::KeyedWorker::new(
                ctx.clone(),
                super::plugin_measures::run,
            ),
        }
    }

    /// Replace the decode pool (a CPU budget change). Jobs queued on the old
    /// pool never land on the new one, so they are forgotten to be re-requested.
    pub fn rebuild_decoder(&mut self, threads: usize, ctx: &egui::Context) {
        self.decoder = BackgroundDecoder::new(threads, ctx.clone());
        self.inflight.clear();
    }

    /// Drop everything held for pane `id`, because it was closed or its frames
    /// changed (reload, new Scale target): its persistent readers, its render
    /// thread and operator instances, its in-flight guards, and the regions and
    /// thumbnails rendered from the old frames.
    pub fn forget_pane(&mut self, id: u64) {
        self.decoder.forget(id);
        self.inflight.retain(|(pid, _)| *pid != id);
        self.renderer.forget(id);
        self.flights.remove(&id);
        self.uploads.retain(|(_, d)| d.id != id);
        self.regions.forget_pane(id);
        self.thumb_cache.forget_pane(id);
    }

    /// Stop waiting on the per-pane workers for a pane that is gone. (Not part
    /// of `forget_pane`: a Scale change forgets the pane's work too, and must
    /// not drop the length or DAI lookups still due for its files.)
    pub fn forget_closed(&mut self, id: u64) {
        self.scanner.cancel(id);
        self.watcher.cancel(id);
        self.dai.cancel(id);
        self.dai_progress.remove(&id);
        self.dai_follow.remove(&id);
        self.dai_filter.cancel(id);
        self.layers.cancel(id);
        self.plugin_layers.cancel_where(|&(p, _, _)| p == id);
        self.layer_watch.cancel(id);
        self.page_offsets.cancel(id);
        self.counts.cancel(id);
        self.compute.cancel_where(|&(p, _)| p == id);
        self.stats.cancel_where(|&(p, _)| p == id);
        self.measure.cancel_where(|&(p, _, _)| p == id);
        self.plugin_measure.cancel_where(|&(p, _, _)| p == id);
        self.plugin_readings
            .cancel_where(|k| matches!(k, super::plugin_measures::Key::Reading(p, _) if *p == id));
    }

    /// Forget every render queued, in flight or waiting to upload: their
    /// results are dropped when they land (`land` no longer knows them). For a
    /// change that makes every render stale without changing its identity.
    pub fn drop_renders(&mut self) {
        self.flights.clear();
        self.uploads.clear();
    }

    /// Whether a decode or a render is still due to land.
    pub fn busy(&self) -> bool {
        !self.inflight.is_empty() || self.flights.values().any(|f| !f.is_empty())
    }

    /// Queue `job` on its pane's worker, filed as `what` — a base texture
    /// identity or a region key — and as rendered ahead of playback or not.
    pub fn render(&mut self, mut job: crate::renderer::RenderJob, what: Flown, ahead: bool) {
        job.tag = self.next_tag;
        self.next_tag += 1;
        self.flights.entry(job.id).or_default().push(Flight {
            tag: job.tag,
            what,
            ahead,
        });
        self.renderer.request(job);
    }

    /// Whether pane `id` has a render queued for `what`.
    pub fn in_flight(&self, id: u64, what: &Flown) -> bool {
        self.flights
            .get(&id)
            .is_some_and(|f| f.iter().any(|f| f.what == *what))
    }

    /// Whether pane `id` has a render of the given kind (base or region)
    /// queued for what it shows next — at most one each, so a tone being
    /// dragged doesn't queue a render per update.
    pub fn next_busy(&self, id: u64, region: bool) -> bool {
        self.flights.get(&id).is_some_and(|f| {
            f.iter()
                .any(|f| !f.ahead && matches!(f.what, Flown::Region(_)) == region)
        })
    }

    /// How many renders pane `id` has queued ahead of playback.
    pub fn ahead(&self, id: u64) -> usize {
        self.flights
            .get(&id)
            .map_or(0, |f| f.iter().filter(|f| f.ahead).count())
    }

    /// Take the record of the job `d` answers: what it lands as, and whether
    /// it was rendered ahead of playback. `None` when it isn't one this pane
    /// has queued any more — the pane was closed, reloaded or changed since,
    /// and the result describes frames it no longer has.
    pub fn land(&mut self, d: &crate::renderer::RenderDone) -> Option<(Flown, bool)> {
        let flights = self.flights.get_mut(&d.id)?;
        let at = flights.iter().position(|f| f.tag == d.tag)?;
        let f = flights.remove(at);
        Some((f.what, f.ahead))
    }

    /// Whether pane `id`'s render of `what` has landed and waits to upload.
    pub fn queued(&self, id: u64, what: &Flown) -> bool {
        self.uploads.iter().any(|(w, d)| d.id == id && w == what)
    }

    /// How many base textures of pane `id` have landed and wait to upload.
    pub fn queued_bases(&self, id: u64) -> usize {
        self.uploads
            .iter()
            .filter(|(w, d)| d.id == id && matches!(w, Flown::Base(_)))
            .count()
    }

    /// Take pane `id`'s landed render of `what` out of the upload queue — it
    /// is needed now, ahead of its turn.
    pub fn take_queued(&mut self, id: u64, what: &Flown) -> Option<crate::renderer::RenderDone> {
        let at = self
            .uploads
            .iter()
            .position(|(w, d)| d.id == id && w == what)?;
        self.uploads.remove(at).map(|(_, d)| d)
    }
}

/// One render queued on a pane's worker.
struct Flight {
    tag: u64,
    what: Flown,
    /// Rendered ahead of playback (`CimApp::render_ahead`) rather than for
    /// what the pane shows next.
    ahead: bool,
}

/// What a queued render will land as.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Flown {
    /// A base texture of this identity (`TexKey`).
    Base(super::TexKey),
    /// A viewport region, filed under this key in the region cache.
    Region(roi::RegionKey),
}
