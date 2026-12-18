//! One background thread answering per-pane requests, newest wins.
//!
//! The offset scanner, the auto-reload file signer and the DAI loader all have
//! the same shape: a job about one pane's *files* (never its `Media`, which
//! stays on the UI thread) goes to a single worker thread, which posts the
//! result back and wakes the UI. And they share the same hazard: pane ids are
//! stable across a reload, so a result still in flight when the pane's
//! contents change describes the old contents. [`KeyedWorker`] owns that
//! bookkeeping — each request is stamped with a generation, and only the
//! answer to a pane's latest request is ever handed back.
//!
//! The Compute panes run on one too (`Workers::compute`), keyed by pane *and*
//! job — a reduction, one frame of a generated sequence, a Surface build — so
//! a pane has several jobs at once; what is on screen jumps the queue
//! ([`KeyedWorker::request_urgent`] / [`KeyedWorker::promote`]).

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

/// The jobs waiting for the thread, front first. `closed` once the worker is
/// dropped, which ends the thread.
struct Queue<K, J> {
    jobs: VecDeque<(K, u64, J)>,
    closed: bool,
}

type Shared<K, J> = Arc<(Mutex<Queue<K, J>>, Condvar)>;

/// Keyed by `K` — a pane id (`u64`, the default) or a pane id plus which of its
/// jobs (the Compute worker's `(pane id, JobKey)`, several jobs a pane).
pub struct KeyedWorker<J, T, K = u64> {
    queue: Shared<K, J>,
    done_rx: Receiver<(K, u64, T)>,
    gen: u64,
    /// Key → the generation of its request still awaited. A result is
    /// delivered only when it matches, which also removes the entry.
    latest: HashMap<K, u64>,
}

impl<J: Send + 'static, T: Send + 'static, K: Copy + Eq + Hash + Send + 'static>
    KeyedWorker<J, T, K>
{
    /// Start the thread, which runs `work` on each job in queue order. `ctx` is
    /// woken when a result lands, so the UI drains it on the next update.
    pub fn new(ctx: eframe::egui::Context, work: impl Fn(J) -> T + Send + 'static) -> Self {
        // One thread: the lock is never contended, and makes `work` shareable.
        let work = Mutex::new(work);
        Self::pool(ctx, 1, move |job| (work.lock().unwrap())(job))
    }

    /// [`Self::new`] with `threads` threads taking the jobs from the one
    /// queue, so as many keys are worked on at once — for jobs that wait on
    /// I/O more than they compute (the DAI lookups of several media).
    pub fn pool(
        ctx: eframe::egui::Context,
        threads: usize,
        work: impl Fn(J) -> T + Send + Sync + 'static,
    ) -> Self {
        let queue: Shared<K, J> = Arc::new((
            Mutex::new(Queue {
                jobs: VecDeque::new(),
                closed: false,
            }),
            Condvar::new(),
        ));
        let (done_tx, done_rx) = channel();
        let work = Arc::new(work);
        for _ in 0..threads.max(1) {
            let (q, done_tx, ctx, work) = (
                Arc::clone(&queue),
                done_tx.clone(),
                ctx.clone(),
                Arc::clone(&work),
            );
            Self::spawn(q, done_tx, ctx, work);
        }
        Self {
            queue,
            done_rx,
            gen: 0,
            latest: HashMap::new(),
        }
    }

    /// One thread of the worker: runs the queue's jobs until it closes.
    fn spawn(
        q: Shared<K, J>,
        done_tx: std::sync::mpsc::Sender<(K, u64, T)>,
        ctx: eframe::egui::Context,
        work: Arc<impl Fn(J) -> T + Send + Sync + 'static>,
    ) {
        thread::spawn(move || loop {
            let (key, gen, job) = {
                let (lock, cv) = &*q;
                let mut g = lock.lock().unwrap();
                loop {
                    if g.closed {
                        return;
                    }
                    if let Some(j) = g.jobs.pop_front() {
                        break j;
                    }
                    g = cv.wait(g).unwrap();
                }
            };
            if done_tx.send((key, gen, work(job))).is_err() {
                return; // receiver dropped: the app is shutting down
            }
            ctx.request_repaint();
        });
    }

    fn push(&mut self, key: K, job: J, front: bool) {
        self.gen += 1;
        self.latest.insert(key, self.gen);
        let (lock, cv) = &*self.queue;
        let mut g = lock.lock().unwrap();
        // A queued job of the same key is superseded: never run it.
        g.jobs.retain(|(k, ..)| *k != key);
        if front {
            g.jobs.push_front((key, self.gen, job));
        } else {
            g.jobs.push_back((key, self.gen, job));
        }
        cv.notify_one();
    }

    /// Queue `job` under `key`, superseding whatever it still has in flight.
    pub fn request(&mut self, key: K, job: J) {
        self.push(key, job, false);
    }

    /// [`Self::request`], ahead of every job waiting — for what is on screen.
    pub fn request_urgent(&mut self, key: K, job: J) {
        self.push(key, job, true);
    }

    /// Move `key`'s job, if it is still waiting, to the front of the queue.
    pub fn promote(&mut self, key: K) {
        let (lock, _) = &*self.queue;
        let mut g = lock.lock().unwrap();
        if let Some(at) = g.jobs.iter().position(|(k, ..)| *k == key) {
            let j = g.jobs.remove(at).unwrap();
            g.jobs.push_front(j);
        }
    }

    /// Whether `key` has a request whose answer hasn't been drained yet.
    pub fn in_flight(&self, key: K) -> bool {
        self.latest.contains_key(&key)
    }

    /// How many keys matching `pred` await their answer.
    pub fn in_flight_where(&self, pred: impl Fn(&K) -> bool) -> usize {
        self.latest.keys().filter(|k| pred(k)).count()
    }

    /// Whether no request is awaiting its answer.
    pub fn idle(&self) -> bool {
        self.latest.is_empty()
    }

    /// Stop waiting for `key`'s request: its answer, when it comes, is dropped
    /// (the pane closed, or what it would measure is already stale), and it
    /// is not run at all if it is still queued.
    pub fn cancel(&mut self, key: K) {
        self.cancel_where(|k| *k == key);
    }

    /// [`Self::cancel`] every key matching `pred`.
    pub fn cancel_where(&mut self, pred: impl Fn(&K) -> bool) {
        self.latest.retain(|k, _| !pred(k));
        let (lock, _) = &*self.queue;
        lock.lock().unwrap().jobs.retain(|(k, ..)| !pred(k));
    }

    /// Every finished answer to a key's latest request, as `(key, result)`
    /// (non-blocking). Superseded and cancelled ones are dropped here.
    pub fn drain(&mut self) -> Vec<(K, T)> {
        let mut out = Vec::new();
        for (key, gen, result) in self.done_rx.try_iter() {
            if self.latest.get(&key) == Some(&gen) {
                self.latest.remove(&key);
                out.push((key, result));
            }
        }
        out
    }

    /// Mark `key` as awaiting an answer that never comes — for tests of
    /// what the UI does while a job runs.
    #[cfg(test)]
    pub fn hold(&mut self, key: K) {
        self.gen += 1;
        self.latest.insert(key, self.gen);
    }
}

impl<J, T, K> Drop for KeyedWorker<J, T, K> {
    /// End the thread once it finishes the job it is on.
    fn drop(&mut self) {
        let (lock, cv) = &*self.queue;
        if let Ok(mut g) = lock.lock() {
            g.closed = true;
            g.jobs.clear();
        }
        cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn drain_until(w: &mut KeyedWorker<u32, u32>, n: usize) -> Vec<(u64, u32)> {
        let from = Instant::now();
        let mut out = Vec::new();
        while out.len() < n && from.elapsed() < Duration::from_secs(5) {
            out.extend(w.drain());
            std::thread::sleep(Duration::from_millis(1));
        }
        out
    }

    /// Only a pane's latest request is answered; a cancelled one never is.
    #[test]
    fn only_the_latest_request_is_answered() {
        let mut w = KeyedWorker::new(eframe::egui::Context::default(), |j: u32| j * 10);
        w.request(1, 1);
        w.request(1, 2); // supersedes the first
        w.request(2, 3);
        w.request(3, 4);
        w.cancel(3);
        assert!(w.in_flight(1) && w.in_flight(2) && !w.in_flight(3));
        let mut got = drain_until(&mut w, 2);
        std::thread::sleep(Duration::from_millis(20));
        got.extend(w.drain()); // nothing more may arrive
        got.sort();
        assert_eq!(got, vec![(1, 20), (2, 30)]);
        assert!(!w.in_flight(1) && !w.in_flight(2));
    }

    /// A pool works on several keys at once: two jobs that each wait for the
    /// other to have started both finish (one thread would run them in turn,
    /// and the first would give up waiting).
    #[test]
    fn a_pool_runs_its_jobs_at_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let started = Arc::new(AtomicUsize::new(0));
        let s = Arc::clone(&started);
        let mut w = KeyedWorker::pool(eframe::egui::Context::default(), 2, move |j: u32| {
            s.fetch_add(1, Ordering::SeqCst);
            let from = Instant::now();
            while s.load(Ordering::SeqCst) < 2 {
                if from.elapsed() > Duration::from_secs(2) {
                    return 0; // alone: the other never started
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            j
        });
        w.request(1, 1);
        w.request(2, 2);
        let mut got = drain_until(&mut w, 2);
        got.sort();
        assert_eq!(got, vec![(1, 1), (2, 2)]);
    }

    /// Urgent jobs run first; a cancelled queued job never runs.
    #[test]
    fn urgent_jobs_jump_the_queue() {
        use std::sync::{Arc, Mutex};
        let order = Arc::new(Mutex::new(Vec::new()));
        let gate = Arc::new(Mutex::new(()));
        let held = gate.lock().unwrap();
        let (o, g) = (order.clone(), gate.clone());
        let mut w: KeyedWorker<u32, u32, (u64, u8)> =
            KeyedWorker::new(eframe::egui::Context::default(), move |j: u32| {
                drop(g.lock().unwrap()); // the first job waits for the gate
                o.lock().unwrap().push(j);
                j
            });
        w.request((1, 0), 0);
        std::thread::sleep(Duration::from_millis(20)); // the thread takes job 0
        w.request((1, 1), 1);
        w.request((1, 2), 2);
        w.request((2, 0), 3);
        w.request_urgent((1, 3), 4);
        w.promote((2, 0));
        w.cancel_where(|k| *k == (1, 2));
        assert_eq!(w.in_flight_where(|k| k.0 == 1), 3);
        drop(held);
        let from = Instant::now();
        let mut got = Vec::new();
        while got.len() < 4 && from.elapsed() < Duration::from_secs(5) {
            got.extend(w.drain());
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(*order.lock().unwrap(), vec![0, 3, 4, 1]);
    }
}
