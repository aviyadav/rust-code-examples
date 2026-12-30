//! A terminal viewer for live `tracing` events and spans.
//!
//! Events are a stream: they cross a bounded channel, and are
//! dropped and counted when the viewer falls behind.
//! Spans are state: a shared map holds only the open ones.

mod app;
mod demo;
mod subscriber;
mod ui;

use std::io;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};
use std::thread;

use demo::{flood, worker};
use subscriber::{Spans, TuiSubscriber, QUEUE};
use ui::view;

fn main() -> io::Result<()> {
    let (sender, events) = sync_channel(QUEUE);
    let spans = Arc::new(Mutex::new(Spans::new()));
    let dropped = Arc::new(AtomicU64::new(0));
    let subscriber = TuiSubscriber::new(
        sender,
        Arc::clone(&spans),
        Arc::clone(&dropped),
    );
    tracing::subscriber::set_global_default(subscriber)
        .expect("no other subscriber is installed");
    if std::env::args().any(|arg| arg == "--flood") {
        flood(&events, &dropped);
        return Ok(());
    }
    for id in 1..=3 {
        thread::spawn(move || worker(id));
    }
    view(&events, &spans, &dropped)
}
