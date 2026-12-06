//! A bounded, closable queue with timeout-aware push and pop.
//!
//! The ingestion path needs two properties std's channels do not provide
//! together: a hard capacity (backpressure) and a bounded wait so a saturated
//! service can answer 503 instead of parking request threads forever.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// Why a push failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushError {
    /// The queue stayed full for the whole timeout.
    Full,
    /// The queue was closed and accepts no more items.
    Closed,
}

struct Inner<T> {
    items: VecDeque<T>,
    closed: bool,
}

/// Multi-producer / multi-consumer bounded queue.
pub struct BoundedQueue<T> {
    capacity: usize,
    inner: Mutex<Inner<T>>,
    not_empty: Condvar,
    not_full: Condvar,
    len: AtomicUsize,
}

impl<T> BoundedQueue<T> {
    pub fn new(capacity: usize) -> BoundedQueue<T> {
        BoundedQueue {
            capacity: capacity.max(1),
            inner: Mutex::new(Inner {
                items: VecDeque::with_capacity(capacity.max(1)),
                closed: false,
            }),
            not_empty: Condvar::new(),
            not_full: Condvar::new(),
            len: AtomicUsize::new(0),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.len.load(Ordering::Relaxed)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// True once [`close`](Self::close) has been called. Buffered items may
    /// still be drained after this returns true.
    pub fn is_closed(&self) -> bool {
        self.lock().closed
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner<T>> {
        // A poisoned queue still holds valid data; recovering keeps ingest up.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Push, waiting up to `timeout` for a free slot.
    pub fn push_timeout(&self, item: T, timeout: Duration) -> Result<(), PushError> {
        let deadline = Instant::now() + timeout;
        let mut guard = self.lock();
        loop {
            if guard.closed {
                return Err(PushError::Closed);
            }
            if guard.items.len() < self.capacity {
                guard.items.push_back(item);
                self.len.store(guard.items.len(), Ordering::Relaxed);
                self.not_empty.notify_one();
                return Ok(());
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(PushError::Full);
            }
            let (next, _) = self
                .not_full
                .wait_timeout(guard, deadline - now)
                .unwrap_or_else(|e| e.into_inner());
            guard = next;
        }
    }

    /// Block until the item is accepted.
    pub fn push(&self, item: T) -> Result<(), PushError> {
        let mut guard = self.lock();
        loop {
            if guard.closed {
                return Err(PushError::Closed);
            }
            if guard.items.len() < self.capacity {
                guard.items.push_back(item);
                self.len.store(guard.items.len(), Ordering::Relaxed);
                self.not_empty.notify_one();
                return Ok(());
            }
            guard = self.not_full.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Pop one item, waiting at most `timeout`. `None` means the timeout
    /// elapsed or the queue is closed and drained.
    pub fn pop_timeout(&self, timeout: Duration) -> Option<T> {
        let deadline = Instant::now() + timeout;
        let mut guard = self.lock();
        loop {
            if let Some(item) = guard.items.pop_front() {
                self.len.store(guard.items.len(), Ordering::Relaxed);
                self.not_full.notify_one();
                return Some(item);
            }
            if guard.closed {
                return None;
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (next, _) = self
                .not_empty
                .wait_timeout(guard, deadline - now)
                .unwrap_or_else(|e| e.into_inner());
            guard = next;
        }
    }

    /// Block until an item is available or the queue is closed and empty.
    pub fn pop(&self) -> Option<T> {
        let mut guard = self.lock();
        loop {
            if let Some(item) = guard.items.pop_front() {
                self.len.store(guard.items.len(), Ordering::Relaxed);
                self.not_full.notify_one();
                return Some(item);
            }
            if guard.closed {
                return None;
            }
            guard = self
                .not_empty
                .wait(guard)
                .unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Stop accepting items and wake every waiter. Consumers drain what is
    /// already buffered.
    pub fn close(&self) {
        let mut guard = self.lock();
        guard.closed = true;
        drop(guard);
        self.not_empty.notify_all();
        self.not_full.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn push_times_out_when_full() {
        let q = BoundedQueue::new(1);
        q.push_timeout(1u32, Duration::from_millis(10)).unwrap();
        let started = Instant::now();
        assert_eq!(
            q.push_timeout(2, Duration::from_millis(30)),
            Err(PushError::Full)
        );
        assert!(started.elapsed() >= Duration::from_millis(25));
        assert_eq!(q.pop_timeout(Duration::from_millis(50)), Some(1));
    }

    #[test]
    fn concurrent_producers_and_consumer() {
        let q = Arc::new(BoundedQueue::new(4));
        let mut handles = Vec::new();
        for t in 0..4u64 {
            let q = Arc::clone(&q);
            handles.push(std::thread::spawn(move || {
                for i in 0..100 {
                    q.push_timeout(t * 1000 + i, Duration::from_secs(5))
                        .unwrap();
                }
            }));
        }
        let consumer = {
            let q = Arc::clone(&q);
            std::thread::spawn(move || {
                let mut seen = 0;
                while seen < 400 {
                    if q.pop_timeout(Duration::from_secs(5)).is_some() {
                        seen += 1;
                    }
                }
                seen
            })
        };
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(consumer.join().unwrap(), 400);
    }

    #[test]
    fn close_wakes_blocked_consumer() {
        let q = Arc::new(BoundedQueue::<u8>::new(2));
        let consumer = {
            let q = Arc::clone(&q);
            std::thread::spawn(move || q.pop())
        };
        std::thread::sleep(Duration::from_millis(20));
        q.close();
        assert_eq!(consumer.join().unwrap(), None);
    }
}
