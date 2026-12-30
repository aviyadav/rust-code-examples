//! Capture side: a `tracing::Subscriber` that feeds the viewer
//! without ever blocking the application, and tracks open spans.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt::{Debug, Write as _};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Record};
use tracing::{Event, Id, Level, Metadata, Subscriber};

/// Events waiting between the application and the viewer.
pub(crate) const QUEUE: usize = 1_024;

/// An event, already formatted for display.
#[derive(Clone, Debug)]
pub(crate) struct StoredEvent {
    pub(crate) seq: u64,
    pub(crate) at: Duration,
    pub(crate) level: Level,
    pub(crate) target: &'static str,
    pub(crate) message: String,
    pub(crate) fields: String,
    pub(crate) path: String,
}

/// A span that is open right now.
#[derive(Clone, Debug)]
pub(crate) struct LiveSpan {
    pub(crate) name: &'static str,
    pub(crate) parent: Option<u64>,
    pub(crate) fields: String,
    pub(crate) opened: Instant,
    pub(crate) entered: u32,
    pub(crate) handles: u32,
}

pub(crate) type Spans = BTreeMap<u64, LiveSpan>;

thread_local! {
    /// Spans entered on this thread, innermost last.
    static STACK: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

/// Formats fields, keeping the message apart.
#[derive(Debug, Default)]
struct Fields {
    message: String,
    rest: String,
}

impl Visit for Fields {
    fn record_debug(
        &mut self,
        field: &Field,
        value: &dyn Debug,
    ) {
        // Writing to a String cannot fail.
        let _ = if field.name() == "message" {
            write!(self.message, "{value:?}")
        } else {
            write!(self.rest, "{}={value:?} ", field.name())
        };
    }
}

/// Feeds the viewer without ever blocking the application.
#[derive(Debug)]
pub(crate) struct TuiSubscriber {
    events: SyncSender<StoredEvent>,
    spans: Arc<Mutex<Spans>>,
    dropped: Arc<AtomicU64>,
    next_id: AtomicU64,
    start: Instant,
}

impl TuiSubscriber {
    pub(crate) fn new(
        events: SyncSender<StoredEvent>,
        spans: Arc<Mutex<Spans>>,
        dropped: Arc<AtomicU64>,
    ) -> Self {
        Self {
            events,
            spans,
            dropped,
            next_id: AtomicU64::new(1),
            start: Instant::now(),
        }
    }
}

/// Locks the map, even if a thread panicked holding it.
pub(crate) fn lock(
    spans: &Mutex<Spans>,
) -> MutexGuard<'_, Spans> {
    spans.lock().unwrap_or_else(PoisonError::into_inner)
}

fn innermost() -> Option<u64> {
    STACK.with_borrow(|stack| stack.last().copied())
}

/// Joins span names from the root down to `id`.
fn path(spans: &Spans, mut id: Option<u64>) -> String {
    let mut names = Vec::new();
    while let Some(span) = id.and_then(|id| spans.get(&id))
    {
        names.push(span.name);
        id = span.parent;
    }
    names.reverse();
    names.join(" > ")
}

impl Subscriber for TuiSubscriber {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, attrs: &Attributes<'_>) -> Id {
        let id =
            self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut fields = Fields::default();
        attrs.record(&mut fields);
        let parent = if attrs.is_contextual() {
            innermost()
        } else {
            attrs.parent().map(Id::into_u64)
        };
        let span = LiveSpan {
            name: attrs.metadata().name(),
            parent,
            fields: fields.rest,
            opened: Instant::now(),
            entered: 0,
            handles: 1,
        };
        lock(&self.spans).insert(id, span);
        Id::from_u64(id)
    }

    fn record(&self, id: &Id, values: &Record<'_>) {
        let mut fields = Fields::default();
        values.record(&mut fields);
        if let Some(span) =
            lock(&self.spans).get_mut(&id.into_u64())
        {
            span.fields.push_str(&fields.rest);
        }
    }

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        let parent = if event.is_contextual() {
            innermost()
        } else {
            event.parent().map(Id::into_u64)
        };
        let path = path(&lock(&self.spans), parent);
        let stored = StoredEvent {
            seq: 0,
            at: self.start.elapsed(),
            level: *event.metadata().level(),
            target: event.metadata().target(),
            message: fields.message,
            fields: fields.rest,
            path,
        };
        if self.events.try_send(stored).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn enter(&self, id: &Id) {
        let id = id.into_u64();
        STACK.with_borrow_mut(|stack| stack.push(id));
        if let Some(span) = lock(&self.spans).get_mut(&id) {
            span.entered += 1;
        }
    }

    fn exit(&self, id: &Id) {
        let id = id.into_u64();
        STACK.with_borrow_mut(|stack| {
            if let Some(at) =
                stack.iter().rposition(|s| *s == id)
            {
                stack.remove(at);
            }
        });
        if let Some(span) = lock(&self.spans).get_mut(&id) {
            span.entered = span.entered.saturating_sub(1);
        }
    }

    fn clone_span(&self, id: &Id) -> Id {
        if let Some(span) =
            lock(&self.spans).get_mut(&id.into_u64())
        {
            span.handles += 1;
        }
        id.clone()
    }

    fn try_close(&self, id: Id) -> bool {
        let id = id.into_u64();
        let mut spans = lock(&self.spans);
        let Some(span) = spans.get_mut(&id) else {
            return false;
        };
        span.handles -= 1;
        let last = span.handles == 0;
        if last {
            spans.remove(&id);
        }
        last
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, sync_channel};

    use tracing::{info, info_span};

    use crate::ui::tree;

    type Parts = (
        TuiSubscriber,
        Receiver<StoredEvent>,
        Arc<Mutex<Spans>>,
        Arc<AtomicU64>,
    );

    fn parts(queue: usize) -> Parts {
        let (sender, events) = sync_channel(queue);
        let spans = Arc::new(Mutex::new(Spans::new()));
        let dropped = Arc::new(AtomicU64::new(0));
        let subscriber = TuiSubscriber::new(
            sender,
            Arc::clone(&spans),
            Arc::clone(&dropped),
        );
        (subscriber, events, spans, dropped)
    }

    #[test]
    fn a_full_queue_drops_and_counts() {
        let (subscriber, events, _, dropped) = parts(4);
        tracing::subscriber::with_default(
            subscriber,
            || {
                for n in 0..10 {
                    info!(n, "tick");
                }
            },
        );
        assert_eq!(events.try_iter().count(), 4);
        assert_eq!(dropped.load(Ordering::Relaxed), 6);
    }

    #[test]
    fn spans_nest_and_disappear_when_closed() {
        let (subscriber, events, spans, _) = parts(16);
        tracing::subscriber::with_default(
            subscriber,
            || {
                let outer = info_span!("outer").entered();
                let first = info_span!("first").entered();
                info!("inside");
                drop(first);
                let second = info_span!("second");
                let copy = second.clone();
                {
                    let open = lock(&spans);
                    let rows: Vec<_> = tree(&open)
                        .into_iter()
                        .map(|(prefix, span)| {
                            format!("{prefix}{}", span.name)
                        })
                        .collect();
                    assert_eq!(
                        rows,
                        ["outer", "└─ second"]
                    );
                }
                drop(second);
                assert_eq!(lock(&spans).len(), 2);
                drop(copy);
                drop(outer);
                assert!(lock(&spans).is_empty());
            },
        );
        let event = events.recv().unwrap();
        assert_eq!(event.path, "outer > first");
        assert_eq!(event.message, "inside");
    }
}
