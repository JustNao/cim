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

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;

pub struct KeyedWorker<J, T> {
    job_tx: Sender<(u64, u64, J)>,
    done_rx: Receiver<(u64, u64, T)>,
    gen: u64,
    /// Pane id → the generation of its request still awaited. A result is
    /// delivered only when it matches, which also removes the entry.
    latest: HashMap<u64, u64>,
}

impl<J: Send + 'static, T: Send + 'static> KeyedWorker<J, T> {
    /// Start the thread, which runs `work` on each job in order. `ctx` is woken
    /// when a result lands, so the UI drains it on the next update.
    pub fn new(ctx: eframe::egui::Context, work: impl Fn(J) -> T + Send + 'static) -> Self {
        let (job_tx, job_rx) = channel::<(u64, u64, J)>();
        let (done_tx, done_rx) = channel();
        thread::spawn(move || {
            while let Ok((id, gen, job)) = job_rx.recv() {
                if done_tx.send((id, gen, work(job))).is_err() {
                    break; // receiver dropped: the app is shutting down
                }
                ctx.request_repaint();
            }
        });
        Self {
            job_tx,
            done_rx,
            gen: 0,
            latest: HashMap::new(),
        }
    }

    /// Queue `job` for pane `id`, superseding whatever it still has in flight.
    pub fn request(&mut self, id: u64, job: J) {
        self.gen += 1;
        self.latest.insert(id, self.gen);
        let _ = self.job_tx.send((id, self.gen, job));
    }

    /// Whether pane `id` has a request whose answer hasn't been drained yet.
    pub fn in_flight(&self, id: u64) -> bool {
        self.latest.contains_key(&id)
    }

    /// Whether no request is awaiting its answer.
    pub fn idle(&self) -> bool {
        self.latest.is_empty()
    }

    /// Stop waiting for pane `id`'s request: its answer, when it comes, is
    /// dropped (the pane closed, or what it would measure is already stale).
    pub fn cancel(&mut self, id: u64) {
        self.latest.remove(&id);
    }

    /// Every finished answer to a pane's latest request, as `(pane id, result)`
    /// (non-blocking). Superseded and cancelled ones are dropped here.
    pub fn drain(&mut self) -> Vec<(u64, T)> {
        let mut out = Vec::new();
        for (id, gen, result) in self.done_rx.try_iter() {
            if self.latest.get(&id) == Some(&gen) {
                self.latest.remove(&id);
                out.push((id, result));
            }
        }
        out
    }

    /// Mark pane `id` as awaiting an answer that never comes — for tests of
    /// what the UI does while a job runs.
    #[cfg(test)]
    pub fn hold(&mut self, id: u64) {
        self.gen += 1;
        self.latest.insert(id, self.gen);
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
}
