//! Scheduling and selection of authenticated, protocol-owned connections.
//! Attempts are polled by their caller; dropping the race drops pending dials.
use futures_util::{future::BoxFuture, stream::FuturesUnordered, StreamExt};
use std::{
    collections::HashSet,
    future::Future,
    hash::Hash,
    num::NonZeroUsize,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};
use tokio::time::{sleep_until, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartPolicy {
    Concurrent,
    Sequential,
    Staggered {
        parallel: NonZeroUsize,
        interval: Duration,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionPolicy {
    FirstReady,
    PreferRank,
}

type Dial<'a, T, E> = Box<dyn FnOnce() -> BoxFuture<'a, Result<T, E>> + Send + 'a>;
struct Waiting<'a, K, T, E> {
    key: K,
    rank: usize,
    earliest: Instant,
    dial: Dial<'a, T, E>,
}
struct Running<'a, K, T, E> {
    key: K,
    rank: usize,
    future: BoxFuture<'a, Result<T, E>>,
}

// Only the boxed dial is pinned. Its allocation stays in place when a
// completed connection is removed or the retained futures are re-queued.
impl<K, T, E> Unpin for Running<'_, K, T, E> {}
impl<K: Clone, T, E> Future for Running<'_, K, T, E> {
    type Output = (K, usize, Result<T, E>);
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let run = self.get_mut();
        run.future
            .as_mut()
            .poll(cx)
            .map(|result| (run.key.clone(), run.rank, result))
    }
}

pub struct Race<'a, K, T, E> {
    start: StartPolicy,
    selection: SelectionPolicy,
    seen: HashSet<K>,
    queue: Vec<Waiting<'a, K, T, E>>,
    running: FuturesUnordered<Running<'a, K, T, E>>,
    offered: Option<(K, usize)>,
    best: Option<usize>,
    next_slot: Instant,
}

impl<'a, K: Clone + Eq + Hash, T, E> Race<'a, K, T, E> {
    pub fn new(start: StartPolicy, selection: SelectionPolicy) -> Self {
        Self {
            start,
            selection,
            seen: HashSet::new(),
            queue: Vec::new(),
            running: FuturesUnordered::new(),
            offered: None,
            best: None,
            next_slot: Instant::now(),
        }
    }

    /// Stable insertion order breaks ties between eligible candidates of equal rank.
    pub fn offer<F: Future<Output = Result<T, E>> + Send + 'a>(
        &mut self,
        key: K,
        rank: usize,
        earliest: Instant,
        dial: impl FnOnce() -> F + Send + 'a,
    ) {
        if self.best.is_some_and(|best| rank >= best) || !self.seen.insert(key.clone()) {
            return;
        }
        self.queue.push(Waiting {
            key,
            rank,
            earliest,
            dial: Box::new(move || Box::pin(dial())),
        });
    }

    /// Confirm publication. Until confirmation, other connections remain eligible.
    /// Calling next again instead rejects the previous offer.
    pub fn accept(&mut self, key: &K) -> bool {
        let Some((candidate, rank)) = &self.offered else {
            return false;
        };
        if candidate != key {
            return false;
        }
        let cutoff = match self.selection {
            SelectionPolicy::FirstReady => 0,
            SelectionPolicy::PreferRank => *rank,
        };
        self.best = Some(cutoff);
        self.queue.retain(|v| v.rank < cutoff);
        if cutoff == 0 {
            self.running.clear();
        } else {
            self.running = std::mem::take(&mut self.running)
                .into_iter()
                .filter(|v| v.rank < cutoff)
                .collect();
        }
        self.offered = None;
        true
    }

    pub fn is_empty(&self) -> bool {
        self.running.is_empty() && self.queue.is_empty()
    }

    /// Cancellation safe while selecting against discovery or network changes.
    pub async fn next(&mut self) -> Option<(K, Result<T, E>)> {
        self.next_by(|_, rank| rank).await
    }

    /// The adapter may choose the next eligible launch independently of the
    /// connection preference used after publication.
    pub async fn next_by<P: Ord>(
        &mut self,
        priority: impl Fn(&K, usize) -> P,
    ) -> Option<(K, Result<T, E>)> {
        self.offered = None;
        let (parallel, interval) = match self.start {
            StartPolicy::Concurrent => (usize::MAX, Duration::ZERO),
            StartPolicy::Sequential => (1, Duration::ZERO),
            StartPolicy::Staggered { parallel, interval } => (parallel.get(), interval),
        };
        loop {
            if self.is_empty() {
                return None;
            }
            let now = Instant::now();
            let slot = if self.running.is_empty() {
                now
            } else {
                self.next_slot
            };
            let mut wake = None;
            if self.running.len() < parallel {
                if now >= slot {
                    if let Some((index, _)) = self
                        .queue
                        .iter()
                        .enumerate()
                        .filter(|(_, v)| v.earliest <= now)
                        .min_by_key(|(_, v)| priority(&v.key, v.rank))
                    {
                        let v = self.queue.remove(index);
                        self.running.push(Running {
                            key: v.key,
                            rank: v.rank,
                            future: (v.dial)(),
                        });
                        self.next_slot = now + interval;
                        continue;
                    }
                }
                wake = self.queue.iter().map(|v| v.earliest.max(slot)).min();
            }
            tokio::select! {
                biased;
                Some((key,rank,result)) = self.running.next(), if !self.running.is_empty() => {
                    if result.is_ok() { self.offered = Some((key.clone(),rank)); }
                    return Some((key,result));
                }
                _=async {sleep_until(wake.expect("queued dial")).await}, if wake.is_some()=>()
            }
        }
    }
}
