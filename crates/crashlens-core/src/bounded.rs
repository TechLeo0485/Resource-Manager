//! Bounded, non-blocking queue with drop accounting.
//!
//! Producers (samplers, event callbacks) must never block on, or grow memory
//! because of, a slow database writer. When the queue is full the item is
//! dropped and counted, and the count is reported in `resource_usage`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::Arc;

#[derive(Debug)]
pub struct QueueStats {
    capacity: usize,
    enqueued: AtomicU64,
    dropped: AtomicU64,
}

impl QueueStats {
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn enqueued(&self) -> u64 {
        self.enqueued.load(Ordering::Relaxed)
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// A rejected push. The item is handed back so the caller can decide what
/// to do with it (for example, preserve a critical record elsewhere).
#[derive(Debug, PartialEq, Eq)]
pub enum PushError<T> {
    Full(T),
    Disconnected(T),
}

impl<T> PushError<T> {
    pub fn into_inner(self) -> T {
        match self {
            Self::Full(item) | Self::Disconnected(item) => item,
        }
    }
}

pub struct BoundedSender<T> {
    inner: SyncSender<T>,
    stats: Arc<QueueStats>,
}

impl<T> Clone for BoundedSender<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            stats: Arc::clone(&self.stats),
        }
    }
}

impl<T> BoundedSender<T> {
    /// Enqueues without blocking. When the queue is full or disconnected,
    /// the push is counted as dropped and the item is returned in the error.
    pub fn try_push(&self, item: T) -> Result<(), PushError<T>> {
        match self.inner.try_send(item) {
            Ok(()) => {
                self.stats.enqueued.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            Err(TrySendError::Full(item)) => {
                self.stats.dropped.fetch_add(1, Ordering::Relaxed);
                Err(PushError::Full(item))
            }
            Err(TrySendError::Disconnected(item)) => {
                self.stats.dropped.fetch_add(1, Ordering::Relaxed);
                Err(PushError::Disconnected(item))
            }
        }
    }

    pub fn stats(&self) -> &Arc<QueueStats> {
        &self.stats
    }
}

/// Creates a queue holding at most `capacity` items (minimum 1).
pub fn bounded<T>(capacity: usize) -> (BoundedSender<T>, Receiver<T>, Arc<QueueStats>) {
    let capacity = capacity.max(1);
    let (tx, rx) = mpsc::sync_channel(capacity);
    let stats = Arc::new(QueueStats {
        capacity,
        enqueued: AtomicU64::new(0),
        dropped: AtomicU64::new(0),
    });
    let sender = BoundedSender {
        inner: tx,
        stats: Arc::clone(&stats),
    };
    (sender, rx, stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflow_drops_and_counts_without_blocking() {
        let (tx, rx, stats) = bounded::<u32>(2);
        assert_eq!(tx.try_push(1), Ok(()));
        assert_eq!(tx.try_push(2), Ok(()));
        assert_eq!(tx.try_push(3), Err(PushError::Full(3)));
        assert_eq!(stats.enqueued(), 2);
        assert_eq!(stats.dropped(), 1);
        assert_eq!(rx.try_recv().unwrap(), 1);
        assert_eq!(tx.try_push(4), Ok(()));
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [2, 4]);
    }

    #[test]
    fn disconnected_receiver_is_counted_and_returns_the_item() {
        let (tx, rx, stats) = bounded::<u32>(4);
        drop(rx);
        let err = tx.try_push(7).unwrap_err();
        assert_eq!(err, PushError::Disconnected(7));
        assert_eq!(err.into_inner(), 7);
        assert_eq!(stats.dropped(), 1);
    }

    #[test]
    fn zero_capacity_is_raised_to_one() {
        let (tx, _rx, stats) = bounded::<u32>(0);
        assert_eq!(stats.capacity(), 1);
        assert_eq!(tx.try_push(1), Ok(()));
        assert_eq!(tx.try_push(2), Err(PushError::Full(2)));
    }
}
