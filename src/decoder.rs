//! Background decode pool.
//!
//! The UI thread submits `(pane id, frame, path)` jobs and drains finished
//! frames each update — decoding never blocks painting. Panes are addressed by
//! a stable `id` (not Vec index) so results still land correctly after the user
//! reorders or closes media.
//!
//! Each TIFF file keeps persistent [`SeqReader`]s (keyed by pane id and file)
//! so seeking to a page reuses cached IFD offsets instead of re-walking the
//! file every decode — a small **pool** of them ([`IdleReaders`]): a worker takes
//! an idle one, or opens another when every one is busy, so the pages of one
//! file decode in parallel on the workers that would otherwise serve other
//! sequences. No thread is added for it; a file never has more readers than
//! there are workers, and they share the file's [`PageTable`], so each
//! reaches a page another one found without walking to it. At most
//! `IDLE_CAP` readers stay open idle across every file, so a concatenation of
//! thousands of files can't run the process out of file descriptors.
//!
//! A video can't do that — its reader is one streaming ffmpeg child — so its
//! frames serialise on it **in the order they were queued**, via a ticket per
//! job ([`Slot`]): with a plain mutex one worker can win the reader repeatedly
//! while the frame playback waits on starves (falling behind the stream costs
//! a seek).
//!
//! **Frontier probes** (metadata-only length discovery: "Load offsets", seeks,
//! lookahead) don't go through that queue. They run on a dedicated thread with
//! **their own file handles** (`spawn_probe_thread`), so a burst of probes —
//! each a small read at a scattered offset, i.e. one round trip on a network
//! mount — never sits in a file's ticket queue ahead of the frame playback is
//! waiting for, nor occupies a decode worker. The IFD offsets either side
//! learns are shared through a per-file [`PageTable`], so the decode reader
//! still jumps straight to pages the probes discovered instead of re-walking
//! the chain.
//!
//! While playing, the frontier is pushed ahead by a **header walk** instead
//! ([`BackgroundDecoder::walk`]): one message tells the probe thread to keep
//! probing page after page — rolling into a concatenation's next file as
//! discovery does — up to a target, answering each in order. Discovery then
//! runs at header-reading speed rather than a few pages per UI update. A walk
//! runs in slices of `WALK_SLICE` (30 ms), the thread serving the probes
//! waiting in between, so another pane's seek never queues behind it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard};
use std::thread;

use anyhow::Result;

use crate::media::{self, DecodeReq, FrameData, PageTable, SeqReader, VideoReader};
use crate::plugins::FormatReader;

struct Job {
    id: u64,
    frame: usize,
    req: DecodeReq,
    /// The cancellation epoch this job was queued under. A worker drops the job
    /// (without decoding) if `epoch` is older than the decoder's current epoch —
    /// how `cancel_pending` discards a whole queued backlog (e.g. the thousands
    /// of frames a "Load all" queues at once) the instant Stop is pressed.
    epoch: u64,
    /// The pane's **Scale** target when queued (`Media::scale_to`): a decoded
    /// frame is nearest-resampled to it here, on the worker, rather than on the
    /// UI thread when it lands.
    scale: Option<[usize; 2]>,
    /// The pane's data generation when queued (`Pane::render_gen`), echoed back
    /// so the UI can drop a result decoded for media it has since replaced.
    gen: u64,
    /// Whole-frame display bounds to compute once decoded (`Some(clip)`, see
    /// `tone::frame_bounds`): they are memoized in the frame, so the UI's
    /// first render of it finds them ready instead of scanning the frame.
    bounds: Option<crate::tone::Stretch>,
}

pub struct Done {
    pub id: u64,
    pub frame: usize,
    /// The Scale target the frame was resampled to (`Job::scale`). The UI drops
    /// a frame whose target no longer matches the pane's — it would be the wrong
    /// size, and resampling a resample would compound the nearest pick.
    pub scale: Option<[usize; 2]>,
    /// The pane's data generation when queued (`Job::gen`): a result from an
    /// older one (the pane reloaded, re-levelled or rescaled since) is dropped.
    pub gen: u64,
    pub result: Result<Decoded>,
    /// Wall-clock spent reading + decoding this job (for the `CIM_DEBUG` profiler).
    pub elapsed: std::time::Duration,
    /// The share of `elapsed` spent inside file `read`/`seek` calls (true I/O;
    /// the rest is CPU decompress). Only the persistent-reader TIFF path splits
    /// this out; a standalone `File` job reports zero.
    pub io: std::time::Duration,
    /// The TIFF `(file, page)` the answer is about, when it is one: a
    /// concatenation's frontier takes an answer only about the page it is at
    /// (`Media::frontier_ended_at`).
    pub at: Option<(usize, usize)>,
}

/// The outcome of a job.
pub enum Decoded {
    /// A fully decoded frame (a normal decode).
    Frame(Arc<FrameData>),
    /// A metadata-only frontier probe confirmed the page exists but did not
    /// decode it — the caller grows the known length without a resident frame.
    Exists,
    /// The page was past the sequence end (a frontier probe/decode found
    /// nothing): a TIFF's real end, or a concatenation rolls to the next file.
    End,
}

/// The persistent reader kinds a pane's file can need: a TIFF's `SeqReader`
/// (warm IFD offsets), a video's `VideoReader` (a streaming ffmpeg child) or a
/// plugin's instance (§20). A
/// key only ever maps to one kind — reload/close call `forget` first. The
/// export's panes hold one each the same way.
// Boxing the larger variant would only move a per-open-file, long-lived reader
// (already behind an `Arc<Mutex<_>>`) behind one more pointer.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Reader {
    Tiff(SeqReader),
    Video(VideoReader),
    Plugin(FormatReader),
}

/// Each video's persistent reader, keyed by `(pane id, 0)`. The map mutex is
/// held only for the lookup.
type Readers = Arc<Mutex<HashMap<(u64, usize), Arc<Slot>>>>;

/// Every TIFF file's (and plugin-read file's) **idle** readers, behind one lock held only for the
/// hand-off: a decode takes one of its file's (the most recently used, whose
/// IFD cache is nearest the pages playback asks for next) and puts it back when
/// done, or opens another when none is idle.
///
/// Each reader holds a file descriptor, and a concatenation of thousands of
/// files would otherwise keep an idle one per file per worker until the pane
/// closed — past `ulimit -n` (1024 on Linux), where an `open` error reads as the
/// end of the sequence and discovery stops silently. So at most [`IDLE_CAP`]
/// stay idle across every pane, the **least recently used** closed first:
/// playback reuses the files near the playhead, so those are the ones kept.
#[derive(Default)]
struct IdleReaders {
    /// Readers by `(pane id, file index)`, each stamped with its last use.
    by_file: HashMap<(u64, usize), Vec<(u64, Reader)>>,
    /// The same readers by last use, oldest first.
    lru: std::collections::BTreeMap<u64, (u64, usize)>,
    tick: u64,
}

/// Most idle readers kept open across all panes ([`IdleReaders`]).
const IDLE_CAP: usize = 48;

impl IdleReaders {
    /// An idle reader of `key`'s file, the most recently used.
    fn take(&mut self, key: (u64, usize)) -> Option<Reader> {
        let v = self.by_file.get_mut(&key)?;
        let (t, r) = v.pop()?;
        if v.is_empty() {
            self.by_file.remove(&key);
        }
        self.lru.remove(&t);
        Some(r)
    }

    /// Put `r` back as `key`'s, closing the least recently used past the cap.
    fn put(&mut self, key: (u64, usize), r: Reader) {
        self.tick += 1;
        self.by_file.entry(key).or_default().push((self.tick, r));
        self.lru.insert(self.tick, key);
        while self.lru.len() > IDLE_CAP {
            let Some((t, k)) = self.lru.pop_first() else {
                break;
            };
            if let Some(v) = self.by_file.get_mut(&k) {
                v.retain(|(u, _)| *u != t);
                if v.is_empty() {
                    self.by_file.remove(&k);
                }
            }
        }
    }

    /// Close every idle reader of pane `id`.
    fn forget(&mut self, id: u64) {
        self.by_file.retain(|(k, _), _| *k != id);
        self.lru.retain(|_, (k, _)| *k != id);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.lru.len()
    }
}

/// The idle readers, shared by the decode workers.
type TiffReaders = Arc<Mutex<IdleReaders>>;

/// Each TIFF file's shared IFD offsets, keyed like [`Readers`]: what lets the
/// decode reader and the probe thread's reader (separate handles) reuse each
/// other's chain walks.
type Pages = Arc<Mutex<HashMap<(u64, usize), Arc<PageTable>>>>;

fn pages_for(pages: &Pages, key: (u64, usize)) -> Arc<PageTable> {
    Arc::clone(pages.lock().unwrap().entry(key).or_default())
}

/// What the probe thread is told, in order — so a `Forget` lands after the
/// probes queued before it and before any queued after.
enum ProbeMsg {
    Probe(Job),
    Walk(Walk),
    Forget(u64),
}

/// A header walk: probe pane `id`'s pages from `start` up to global frame `to`.
struct Walk {
    id: u64,
    gen: u64,
    epoch: u64,
    scale: Option<[usize; 2]>,
    start: media::WalkStart,
    to: usize,
}

/// Most pages one walk message probes: the probe thread serves nothing else
/// meanwhile, and the UI asks again as the frontier moves.
pub const WALK_CHUNK: usize = 256;

/// One file's persistent reader, used by one job at a time **in queue order**.
///
/// Each job takes a ticket when it leaves the queue (still under the queue
/// lock, so ticket order *is* queue order) and waits for its number. Playback
/// queues frames in the order it shows them, so the reader sees them in that
/// order too, whichever worker picked each up.
struct Slot {
    /// Tickets handed out so far.
    issued: AtomicU64,
    turn: Mutex<Turn>,
    cv: Condvar,
}

struct Turn {
    /// The ticket allowed to use the reader now.
    serving: u64,
    /// Opened by the first job to need it; an open that fails is retried by the
    /// next job.
    reader: Option<Reader>,
}

impl Slot {
    /// Block until `ticket` is served, then hold the reader.
    fn wait_turn(&self, ticket: u64) -> Held<'_> {
        let mut turn = self.turn.lock().unwrap();
        while turn.serving != ticket {
            turn = self.cv.wait(turn).unwrap();
        }
        Held {
            slot: self,
            turn: Some(turn),
        }
    }
}

/// A job's turn at a [`Slot`]'s reader. Dropping it — however the job ends —
/// passes the reader to the next ticket, so one failed decode can't wedge the
/// file's queue.
struct Held<'a> {
    slot: &'a Slot,
    turn: Option<MutexGuard<'a, Turn>>,
}

impl Held<'_> {
    /// The reader, opened with `open` if this is its first use.
    fn reader(&mut self, open: impl FnOnce() -> Result<Reader>) -> Result<&mut Reader> {
        let turn = self.turn.as_mut().expect("held until dropped");
        if turn.reader.is_none() {
            turn.reader = Some(open()?);
        }
        Ok(turn.reader.as_mut().expect("just opened"))
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if let Some(mut turn) = self.turn.take() {
            turn.serving += 1;
            drop(turn);
            self.slot.cv.notify_all();
        }
    }
}

/// The ticketed reader a job decodes through — a video's, a plugin's serial
/// one — or `None` for a TIFF page or a plugin's frame (its file's [`IdleReaders`]) or a standalone file (a numbered still
/// run's frame).
fn reader_key(id: u64, req: &DecodeReq) -> Option<(u64, usize)> {
    match req {
        DecodeReq::Video { .. } | DecodeReq::Plugin { serial: true, .. } => Some((id, 0)),
        DecodeReq::Tiff { .. } | DecodeReq::Plugin { .. } | DecodeReq::File(_) => None,
    }
}

/// Take the next ticket for `key`'s reader, creating its (empty) slot on first
/// use. Called under the job-queue lock.
fn take_ticket(readers: &Readers, key: (u64, usize)) -> (Arc<Slot>, u64) {
    let slot = Arc::clone(readers.lock().unwrap().entry(key).or_insert_with(|| {
        Arc::new(Slot {
            issued: AtomicU64::new(0),
            turn: Mutex::new(Turn {
                serving: 0,
                reader: None,
            }),
            cv: Condvar::new(),
        })
    }));
    let ticket = slot.issued.fetch_add(1, Ordering::Relaxed);
    (slot, ticket)
}

pub struct BackgroundDecoder {
    job_tx: mpsc::Sender<Job>,
    probe_tx: mpsc::Sender<ProbeMsg>,
    done_rx: mpsc::Receiver<Done>,
    readers: Readers,
    tiff: TiffReaders,
    pages: Pages,
    /// Each pane's last walk asked for: its data generation and target frame,
    /// so the same walk isn't asked for again every update.
    walks: Mutex<HashMap<u64, (u64, usize)>>,
    /// Bumped by `cancel_pending`; workers skip any job queued under an older
    /// epoch. Jobs stamp the value at submit time (see `request`).
    epoch: Arc<AtomicU64>,
}

impl BackgroundDecoder {
    /// `ctx` is woken (`request_repaint`) whenever a job finishes, so a landed
    /// frame is picked up (and, during render-gated playback, committed) the
    /// instant it's ready instead of on the next paced repaint — otherwise the
    /// gate waits up to a whole frame interval and playback runs at a fraction of
    /// the requested fps.
    pub fn new(threads: usize, ctx: eframe::egui::Context) -> Self {
        let (job_tx, job_rx) = mpsc::channel::<Job>();
        let (done_tx, done_rx) = mpsc::channel::<Done>();
        let job_rx = Arc::new(Mutex::new(job_rx));
        let readers: Readers = Arc::new(Mutex::new(HashMap::new()));
        let tiff: TiffReaders = Arc::default();
        let pages: Pages = Arc::new(Mutex::new(HashMap::new()));
        let epoch = Arc::new(AtomicU64::new(0));
        let probe_tx = spawn_probe_thread(
            done_tx.clone(),
            Arc::clone(&pages),
            Arc::clone(&epoch),
            ctx.clone(),
        );

        for _ in 0..threads.max(1) {
            let job_rx = Arc::clone(&job_rx);
            let done_tx = done_tx.clone();
            let readers = Arc::clone(&readers);
            let tiff = Arc::clone(&tiff);
            let pages = Arc::clone(&pages);
            let epoch = Arc::clone(&epoch);
            let ctx = ctx.clone();
            thread::spawn(move || loop {
                // Hold the job lock only for the hand-off (and a video's ticket,
                // so its reader serves jobs in queue order), then decode unlocked
                // so other workers can pick up queued jobs in parallel.
                let (job, ticket) = {
                    let rx = job_rx.lock().unwrap();
                    let job = match rx.recv() {
                        Ok(job) => job,
                        Err(_) => break, // sender dropped: app is shutting down
                    };
                    // A cancelled backlog (Stop / new load) bumps the epoch: drop
                    // the stale job without decoding or reporting it (and before
                    // it takes a ticket, which would then have to be served). The
                    // UI clears `inflight` in step, so a still-wanted frame is
                    // simply re-queued.
                    if job.epoch < epoch.load(Ordering::Relaxed) {
                        continue;
                    }
                    let ticket = reader_key(job.id, &job.req).map(|k| take_ticket(&readers, k));
                    (job, ticket)
                };
                let slot = |t: &Option<(Arc<Slot>, u64)>| {
                    let (slot, n) = t.as_ref().expect("a reader-backed job takes a ticket");
                    (Arc::clone(slot), *n)
                };

                let mut started = std::time::Instant::now();
                let mut io = std::time::Duration::ZERO;
                let result = match &job.req {
                    // Multi-page TIFF: decode `page` through one of the file's
                    // persistent readers (keyed by pane id + file) so seeks reuse
                    // cached IFD offsets — an idle one, else a new one, so pages
                    // of one file decode side by side. Probes never come here —
                    // `request` routes them to the probe thread.
                    DecodeReq::Tiff {
                        file,
                        page,
                        path,
                        probe,
                        entry,
                    } => {
                        debug_assert!(!probe, "probes go to the probe thread");
                        let key = (job.id, *file);
                        let idle = tiff.lock().unwrap().take(key);
                        let reader = match idle {
                            Some(Reader::Tiff(r)) => Ok(r),
                            _ => SeqReader::open_entry(path, pages_for(&pages, key), *entry),
                        };
                        match reader {
                            Ok(mut reader) => {
                                reader.take_io(); // clear residue from prior reads
                                let res = reader.decode(*page).map(|f| match f {
                                    Some(f) => Decoded::Frame(Arc::new(f)),
                                    None => Decoded::End,
                                });
                                // This decode's file-I/O share.
                                io = reader.take_io();
                                // A reader that failed may be mid-chain: drop it
                                // rather than hand it to the next page.
                                if res.is_ok() {
                                    tiff.lock().unwrap().put(key, Reader::Tiff(reader));
                                }
                                res
                            }
                            Err(e) => Err(e),
                        }
                    }
                    // Video frame: decode through the file's persistent
                    // streaming ffmpeg reader (sequential requests read straight
                    // off the pipe; a jump respawns the child with a seek).
                    DecodeReq::Video { path, frame } => {
                        let (slot, n) = slot(&ticket);
                        let mut held = slot.wait_turn(n);
                        // Time the decode, not the wait for this one reader: a
                        // video decodes strictly one frame at a time, and
                        // counting the queue inflated the latency the prefetch
                        // depth is sized from.
                        started = std::time::Instant::now();
                        match held.reader(|| VideoReader::open(path).map(Reader::Video)) {
                            Ok(Reader::Video(reader)) => reader.decode(*frame).map(|f| match f {
                                Some(f) => Decoded::Frame(f),
                                None => Decoded::End,
                            }),
                            Ok(_) => Err(anyhow::anyhow!("reader kind mismatch")),
                            Err(e) => Err(e),
                        }
                    }
                    // A plugin's frame: by the pane's one instance in queue
                    // order, or by any idle one, as a TIFF page.
                    DecodeReq::Plugin {
                        plugin,
                        path,
                        frame,
                        serial,
                    } => {
                        let landed = |f: Option<FrameData>| match f {
                            Some(f) => Decoded::Frame(Arc::new(f)),
                            None => Decoded::End,
                        };
                        let open = || FormatReader::open(*plugin, path);
                        if *serial {
                            let (slot, n) = slot(&ticket);
                            let mut held = slot.wait_turn(n);
                            started = std::time::Instant::now();
                            match held.reader(|| open().map(Reader::Plugin)) {
                                Ok(Reader::Plugin(r)) => r.decode(*frame).map(landed),
                                Ok(_) => Err(anyhow::anyhow!("reader kind mismatch")),
                                Err(e) => Err(e),
                            }
                        } else {
                            let key = (job.id, 0);
                            let idle = tiff.lock().unwrap().take(key);
                            let reader = match idle {
                                Some(Reader::Plugin(r)) => Ok(r),
                                _ => open(),
                            };
                            reader.and_then(|mut r| {
                                let f = r.decode(*frame)?;
                                tiff.lock().unwrap().put(key, Reader::Plugin(r));
                                Ok(landed(f))
                            })
                        }
                    }
                    // Numbered still sequence: each frame is its own file, so
                    // decode it standalone (no persistent reader to keep warm).
                    DecodeReq::File(path) => {
                        media::decode_file(path).map(|f| Decoded::Frame(Arc::new(f)))
                    }
                };
                let result = match result {
                    Ok(Decoded::Frame(f)) => Ok(Decoded::Frame(FrameData::fitted(f, job.scale))),
                    r => r,
                };
                if let Ok(Decoded::Frame(f)) = &result {
                    crate::cpu::install(|| {
                        // The frame's sample min/max, memoized before it enters
                        // the cache: what the per-media global statistics fold.
                        f.value_extent();
                        if let Some(clip) = job.bounds {
                            crate::tone::frame_bounds(f, clip, None);
                        }
                    });
                }
                let at = match &job.req {
                    DecodeReq::Tiff { file, page, .. } => Some((*file, *page)),
                    _ => None,
                };
                if done_tx
                    .send(Done {
                        id: job.id,
                        frame: job.frame,
                        scale: job.scale,
                        gen: job.gen,
                        result,
                        elapsed: started.elapsed(),
                        io,
                        at,
                    })
                    .is_err()
                {
                    break;
                }
                // Wake the UI to drain this result promptly (see `new`).
                ctx.request_repaint();
            });
        }

        Self {
            job_tx,
            probe_tx,
            done_rx,
            readers,
            tiff,
            pages,
            walks: Mutex::new(HashMap::new()),
            epoch,
        }
    }

    /// Queue `req` for pane `id`'s `frame`; a decoded frame is resampled to
    /// `scale` (the pane's Scale target) and its `bounds` computed before it is
    /// handed back.
    pub fn request(
        &self,
        id: u64,
        frame: usize,
        req: DecodeReq,
        scale: Option<[usize; 2]>,
        gen: u64,
        bounds: Option<crate::tone::Stretch>,
    ) {
        let epoch = self.epoch.load(Ordering::Relaxed);
        let job = Job {
            id,
            frame,
            req,
            epoch,
            scale,
            gen,
            bounds,
        };
        if matches!(job.req, DecodeReq::Tiff { probe: true, .. }) {
            let _ = self.probe_tx.send(ProbeMsg::Probe(job));
        } else {
            let _ = self.job_tx.send(job);
        }
    }

    /// Discard every job queued so far (workers skip anything older than the new
    /// epoch). A job already mid-decode still lands — harmless, since a landed
    /// frame is always valid; the caller clears `inflight` so wanted frames are
    /// re-queued under the new epoch. This is how Stop halts a "Load all" whose
    /// entire backlog is already sitting in the queue.
    pub fn cancel_pending(&self) {
        self.epoch.fetch_add(1, Ordering::Relaxed);
        // A walk stops at the new epoch too: ask for it afresh.
        self.walks.lock().unwrap().clear();
    }

    /// Discover pane `id`'s pages ahead of its frontier, by headers alone, up
    /// to global frame `to` (at most [`WALK_CHUNK`] past `start.frame`), on the
    /// probe thread. Each page found lands as a probe's `Exists` would, in
    /// order, and a missing one as its `End`. Asked again only for a target
    /// past the last one (`gen` being the pane's data generation): the thread
    /// carries on from where the last walk stopped. False when nothing was sent.
    pub fn walk(
        &self,
        id: u64,
        gen: u64,
        scale: Option<[usize; 2]>,
        start: media::WalkStart,
        to: usize,
    ) -> bool {
        let to = to.min(start.frame + WALK_CHUNK);
        let mut walks = self.walks.lock().unwrap();
        if to <= start.frame || walks.get(&id).is_some_and(|&(g, t)| g == gen && t >= to) {
            return false;
        }
        walks.insert(id, (gen, to));
        let walk = Walk {
            id,
            gen,
            epoch: self.epoch.load(Ordering::Relaxed),
            scale,
            start,
            to,
        };
        self.probe_tx.send(ProbeMsg::Walk(walk)).is_ok()
    }

    /// Whether a walk asked for pane `id` may still be answering past `known`
    /// (its frontier): a decode of the frontier page then would only race it.
    pub fn walking(&self, id: u64, known: usize) -> bool {
        self.walks
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|&(_, to)| to > known)
    }

    /// Drop every persistent reader for `id` (all of a concatenation's files) so
    /// the next decode reopens them. Call when a sequence is reloaded or removed.
    pub fn forget(&self, id: u64) {
        self.readers.lock().unwrap().retain(|(k, _), _| *k != id);
        self.tiff.lock().unwrap().forget(id);
        self.pages.lock().unwrap().retain(|(k, _), _| *k != id);
        self.walks.lock().unwrap().remove(&id);
        let _ = self.probe_tx.send(ProbeMsg::Forget(id));
    }

    /// Take every finished frame available right now (non-blocking).
    pub fn drain(&self) -> Vec<Done> {
        self.done_rx.try_iter().collect()
    }
}

/// Start the frontier-probe thread: one is plenty (a probe is a header read,
/// and a file's probes are serial anyway), and being alone it needs no
/// tickets — it simply owns its readers, one per `(pane id, file)`, each on its
/// own handle. Exits when the decoder (its sender) is dropped.
fn spawn_probe_thread(
    done_tx: mpsc::Sender<Done>,
    pages: Pages,
    epoch: Arc<AtomicU64>,
    ctx: eframe::egui::Context,
) -> mpsc::Sender<ProbeMsg> {
    let (tx, rx) = mpsc::channel::<ProbeMsg>();
    thread::spawn(move || {
        let mut readers: HashMap<(u64, usize), SeqReader> = HashMap::new();
        // Where each pane's last walk stopped: (gen, file, page, frame).
        let mut walked: HashMap<u64, (u64, usize, usize, usize)> = HashMap::new();
        // Walks under way, taken a slice at a time (`WALK_SLICE`), each pane's
        // newest only: the messages waiting are served between slices, so a
        // probe for another pane never waits behind a whole walk.
        let mut walks: std::collections::VecDeque<Walk> = Default::default();
        loop {
            let msg = if walks.is_empty() {
                match rx.recv() {
                    Ok(m) => Some(m),
                    Err(_) => break,
                }
            } else {
                match rx.try_recv() {
                    Ok(m) => Some(m),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => break,
                }
            };
            let job = match msg {
                None => {
                    let w = walks.pop_front().expect("a walk under way");
                    match run_walk(
                        &w,
                        &mut readers,
                        &mut walked,
                        &pages,
                        &epoch,
                        &done_tx,
                        &ctx,
                    ) {
                        Walked::Gone => break,
                        Walked::Done => {}
                        Walked::Sliced => walks.push_back(w),
                    }
                    continue;
                }
                Some(ProbeMsg::Forget(id)) => {
                    readers.retain(|(k, _), _| *k != id);
                    walked.remove(&id);
                    walks.retain(|w| w.id != id);
                    continue;
                }
                Some(ProbeMsg::Walk(w)) => {
                    walks.retain(|o| o.id != w.id);
                    walks.push_back(w);
                    continue;
                }
                Some(ProbeMsg::Probe(job)) => job,
            };
            if job.epoch < epoch.load(Ordering::Relaxed) {
                continue; // cancelled backlog, like the decode workers
            }
            let DecodeReq::Tiff {
                file,
                page,
                path,
                entry,
                ..
            } = &job.req
            else {
                continue; // only TIFF pages are ever probed
            };
            let started = std::time::Instant::now();
            let key = (job.id, *file);
            let reader = probe_reader(&mut readers, &pages, key, path, *entry);
            let result = reader.and_then(|r| r.probe(*page)).map(|exists| {
                if exists {
                    Decoded::Exists
                } else {
                    Decoded::End
                }
            });
            let done = Done {
                id: job.id,
                frame: job.frame,
                scale: job.scale,
                gen: job.gen,
                result,
                elapsed: started.elapsed(),
                io: std::time::Duration::ZERO,
                at: Some((*file, *page)),
            };
            if done_tx.send(done).is_err() {
                break;
            }
            ctx.request_repaint();
        }
    });
    tx
}

/// The probe thread's reader for `key`'s file, opened on first use. A pane's
/// probes follow its frontier one file at a time, so opening one closes the
/// pane's reader of any other file: the thread holds **one** reader (one file
/// descriptor) per pane, however many files a concatenation spans.
fn probe_reader<'a>(
    readers: &'a mut HashMap<(u64, usize), SeqReader>,
    pages: &Pages,
    key: (u64, usize),
    path: &std::path::Path,
    entry: media::TiffEntry,
) -> Result<&'a mut SeqReader> {
    if !readers.contains_key(&key) {
        readers.retain(|&(id, _), _| id != key.0);
        let r = SeqReader::open_entry(path, pages_for(pages, key), entry)?;
        readers.insert(key, r);
    }
    Ok(readers.get_mut(&key).expect("just inserted"))
}

/// How long one slice of a walk probes before the probe thread serves what
/// else is waiting (a header read is one round trip on a network mount, so a
/// whole [`WALK_CHUNK`] could hold a seek's probe for seconds).
const WALK_SLICE: std::time::Duration = std::time::Duration::from_millis(30);

/// How a slice of a walk ended.
enum Walked {
    /// Reached its target, its last file, or a newer epoch.
    Done,
    /// Out of time: more to do, from where `walked` says it stopped.
    Sliced,
    /// The UI is gone.
    Gone,
}

/// Run one slice of a header walk on the probe thread: from where the pane's
/// last walk stopped (same data generation, further on) or else `w.start`,
/// probe page after page up to `w.to`, answering each as a probe would —
/// rolling to the next file on a miss or an unreadable page, as the frontier
/// does — for at most [`WALK_SLICE`], waking the UI once at its end. Stops
/// early at a newer epoch.
fn run_walk(
    w: &Walk,
    readers: &mut HashMap<(u64, usize), SeqReader>,
    walked: &mut HashMap<u64, (u64, usize, usize, usize)>,
    pages: &Pages,
    epoch: &AtomicU64,
    done_tx: &mpsc::Sender<Done>,
    ctx: &eframe::egui::Context,
) -> Walked {
    let s = &w.start;
    let (mut file, mut page, mut frame) = match walked.get(&w.id) {
        Some(&(g, f, p, fr)) if g == w.gen && fr > s.frame => (f, p, fr),
        _ => (s.file, s.page, s.frame),
    };
    let mut end = Walked::Done;
    let began = std::time::Instant::now();
    while frame < w.to && file < s.files.len() && epoch.load(Ordering::Relaxed) <= w.epoch {
        if began.elapsed() >= WALK_SLICE {
            end = Walked::Sliced;
            break;
        }
        let started = std::time::Instant::now();
        let key = (w.id, file);
        let reader = probe_reader(readers, pages, key, &s.files[file], s.entry);
        let result = reader.and_then(|r| r.probe(page));
        let at = Some((file, page));
        let result = match result {
            Ok(true) => {
                page += 1;
                Ok(Decoded::Exists)
            }
            r => {
                // The file ends here (or can't be read): on to the next one,
                // at the same global frame — the frontier does likewise.
                file += 1;
                page = 0;
                r.map(|_| Decoded::End)
            }
        };
        let found = matches!(result, Ok(Decoded::Exists));
        let done = Done {
            id: w.id,
            frame,
            scale: w.scale,
            gen: w.gen,
            result,
            elapsed: started.elapsed(),
            io: std::time::Duration::ZERO,
            at,
        };
        if done_tx.send(done).is_err() {
            end = Walked::Gone;
            break;
        }
        if found {
            frame += 1;
        }
    }
    walked.insert(w.id, (w.gen, file, page, frame));
    // Once per slice, not per page: the UI drains them all in one update.
    ctx.request_repaint();
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A header walk discovers a concatenation as probing does — every page,
    /// rolling across files, the real end after the last — with its answers
    /// applied as they land; and a second answer for the same frontier (the
    /// walk's and a decode's) doesn't roll it twice.
    #[test]
    fn a_walk_discovers_a_concatenation_in_order() {
        let dir = crate::testutil::fixture_dir("walk_concat");
        let files = vec![
            dir.join("w_000.tif"),
            dir.join("w_001.tif"),
            dir.join("w_002.tif"),
        ];
        crate::testutil::write_multipage_tiff_u16(&files[0], &[[16, 12]; 5]);
        crate::testutil::write_multipage_tiff_u16(&files[1], &[[16, 12]; 1]);
        crate::testutil::write_multipage_tiff_u16_lzw(&files[2], &[[16, 12]; 4]);
        let mut m = media::load_sequence(&files, "w".into()).expect("open concat");
        let dec = BackgroundDecoder::new(2, eframe::egui::Context::default());
        let from = std::time::Instant::now();
        while !m.at_end() {
            assert!(
                from.elapsed() < std::time::Duration::from_secs(20),
                "stalled"
            );
            if let Some(start) = m.walk_start() {
                dec.walk(9, 0, None, start, 3 + m.frame_count()); // small chunks
            }
            for d in dec.drain() {
                match d.result {
                    Ok(Decoded::Exists) => m.note_frontier_at(d.frame, d.at),
                    Ok(Decoded::End) => {
                        m.frontier_ended_at(d.frame, d.at);
                        // The same miss again, as a decode racing the walk
                        // would report it: the frontier has moved on.
                        m.frontier_ended_at(d.frame, d.at);
                    }
                    _ => panic!("frame {} failed", d.frame),
                }
            }
            thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(m.frame_count(), 10, "5 + 1 + 4 pages");
        let (_, map) = m.concat_layout().expect("concat layout");
        assert_eq!(map[5], (1, 0));
        assert_eq!(map[6], (2, 0));
        assert_eq!(map[9], (2, 3));
        assert!(m.walk_start().is_none());
    }

    /// The pages of one TIFF decode side by side on several workers, each
    /// through a reader of the file's pool, and every page still comes back
    /// exactly as one reader walking the file reads it — in any order asked.
    #[test]
    fn one_file_s_pages_decode_on_several_readers() {
        let dir = crate::testutil::fixture_dir("decode_pool");
        let tif = dir.join("stack.tif");
        let n = 24;
        crate::testutil::write_multipage_tiff_u16_lzw(&tif, &vec![[64, 48]; n]);
        let dec = BackgroundDecoder::new(4, eframe::egui::Context::default());
        let order: Vec<usize> = (0..n).rev().chain(0..n).collect();
        for &page in &order {
            let req = DecodeReq::Tiff {
                file: 0,
                page,
                path: tif.clone(),
                probe: false,
                entry: Default::default(),
            };
            dec.request(7, page, req, None, 0, None);
        }
        let mut got = Vec::new();
        let from = std::time::Instant::now();
        while got.len() < order.len() {
            assert!(
                from.elapsed() < std::time::Duration::from_secs(20),
                "stalled"
            );
            got.extend(dec.drain());
            thread::sleep(std::time::Duration::from_millis(1));
        }
        let readers = dec.tiff.lock().unwrap().by_file[&(7, 0)].len();
        assert!((1..=4).contains(&readers), "{readers} readers");
        let mut walk = SeqReader::open(&tif).unwrap();
        for d in got {
            let Ok(Decoded::Frame(f)) = d.result else {
                panic!("page {} didn't decode", d.frame);
            };
            let want = walk.decode(d.frame).unwrap().unwrap();
            let (media::Samples::U16(a), media::Samples::U16(b)) = (&f.samples, &want.samples)
            else {
                panic!("u16 pages");
            };
            assert_eq!(a, b, "page {}", d.frame);
        }
        dec.forget(7);
        assert_eq!(dec.tiff.lock().unwrap().len(), 0);
    }

    /// A concatenation of more files than a process may keep open (1024 on
    /// Linux) is discovered and decoded whole, and the readers left idle stay
    /// within the cap.
    #[test]
    fn a_long_concatenation_keeps_few_files_open() {
        let dir = crate::testutil::fixture_dir("many_files");
        let n = 1100;
        let files: Vec<_> = (0..n).map(|i| dir.join(format!("m_{i:05}.tif"))).collect();
        for f in &files {
            crate::testutil::write_multipage_tiff_u16(f, &[[4, 3]]);
        }
        let mut m = media::load_sequence(&files, "m".into()).expect("open concat");
        let dec = BackgroundDecoder::new(4, eframe::egui::Context::default());
        let from = std::time::Instant::now();
        while !m.at_end() {
            assert!(
                from.elapsed() < std::time::Duration::from_secs(60),
                "stalled"
            );
            if let Some(start) = m.walk_start() {
                dec.walk(3, 0, None, start, m.frame_count() + WALK_CHUNK);
            }
            for d in dec.drain() {
                match d.result {
                    Ok(Decoded::Exists) => m.note_frontier_at(d.frame, d.at),
                    Ok(Decoded::End) => m.frontier_ended_at(d.frame, d.at),
                    Ok(_) => {}
                    Err(e) => panic!("frame {}: {e}", d.frame),
                }
            }
            thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(m.frame_count(), n);
        for f in 0..n {
            let req = m.decode_job(f).expect("a TIFF page");
            dec.request(3, f, req, None, 0, None);
        }
        let mut landed = 0;
        while landed < n {
            assert!(
                from.elapsed() < std::time::Duration::from_secs(60),
                "stalled"
            );
            for d in dec.drain() {
                assert!(
                    matches!(d.result, Ok(Decoded::Frame(_))),
                    "frame {}",
                    d.frame
                );
                landed += 1;
            }
            assert!(dec.tiff.lock().unwrap().len() <= IDLE_CAP);
            thread::sleep(std::time::Duration::from_millis(1));
        }
        // Which ones are kept depends on the order the workers finished in;
        // that the least recently used go is `idle_readers_close_…`'s to show.
        assert_eq!(dec.tiff.lock().unwrap().len(), IDLE_CAP);
    }

    /// The idle readers are closed least recently used first, and forgetting a
    /// pane closes all of its own.
    #[test]
    fn idle_readers_close_the_least_recently_used() {
        let dir = crate::testutil::fixture_dir("idle_lru");
        let tif = dir.join("one.tif");
        crate::testutil::write_multipage_tiff_u16(&tif, &[[4, 3]]);
        let open = || SeqReader::open(&tif).unwrap();
        let mut idle = IdleReaders::default();
        for f in 0..IDLE_CAP + 5 {
            idle.put((1, f), Reader::Tiff(open()));
        }
        assert_eq!(idle.len(), IDLE_CAP);
        assert!(idle.take((1, 4)).is_none(), "among the oldest, closed");
        assert!(idle.take((1, 5)).is_some(), "the oldest kept");
        idle.put((2, 0), Reader::Tiff(open()));
        idle.forget(1);
        assert_eq!(idle.len(), 1);
        assert!(idle.take((2, 0)).is_some());
    }

    /// A file's jobs use its reader in ticket (= queue) order, however the
    /// workers holding them are scheduled: here every later ticket is already
    /// waiting before the first one arrives, the worst case for a plain mutex.
    #[test]
    fn a_reader_serves_jobs_in_queue_order() {
        let readers: Readers = Arc::new(Mutex::new(HashMap::new()));
        let tickets: Vec<_> = (0..8).map(|_| take_ticket(&readers, (1, 0))).collect();
        let order = Arc::new(Mutex::new(Vec::new()));
        let workers: Vec<_> = tickets
            .into_iter()
            .rev() // the last-queued job reaches the reader first
            .map(|(slot, n)| {
                let order = Arc::clone(&order);
                let w = thread::spawn(move || {
                    let _held = slot.wait_turn(n);
                    order.lock().unwrap().push(n);
                });
                thread::sleep(std::time::Duration::from_millis(5));
                w
            })
            .collect();
        for w in workers {
            w.join().unwrap();
        }
        assert_eq!(*order.lock().unwrap(), (0..8).collect::<Vec<u64>>());
        // Another file's queue is independent.
        assert_eq!(take_ticket(&readers, (1, 1)).1, 0);
    }
}
