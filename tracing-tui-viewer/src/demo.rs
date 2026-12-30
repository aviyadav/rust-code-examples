//! Demo traffic generators: pretend requests to watch,
//! and a flood mode that shows events being dropped.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::thread;
use std::time::{Duration, Instant};

use tracing::{debug, error, info, info_span, warn};

use crate::subscriber::{StoredEvent, QUEUE};

/// Serves pretend requests so there is something to watch.
pub(crate) fn worker(id: u64) {
    for n in 0..=u64::MAX {
        let request = info_span!("request", worker = id, n);
        let _request = request.enter();
        info!("accepted");
        {
            let rows = (n * 7 + id) % 50;
            let _query =
                info_span!("query", rows).entered();
            thread::sleep(Duration::from_millis(
                120 + 40 * id,
            ));
            debug!(rows, "query finished");
        }
        let _render = info_span!("render").entered();
        thread::sleep(Duration::from_millis(
            60 + 10 * (n % 7),
        ));
        match n % 9 {
            4 => warn!(ms = 180 + n, "slow response"),
            8 => error!(status = 500, "request failed"),
            _ => info!(status = 200, "request served"),
        }
    }
}

/// Logs flat out for two seconds and prints what got through.
pub(crate) fn flood(
    events: &Receiver<StoredEvent>,
    dropped: &AtomicU64,
) {
    let start = Instant::now();
    let logger = thread::spawn(move || {
        let _span = info_span!("flood").entered();
        let mut sent = 0_u64;
        while start.elapsed() < Duration::from_secs(2) {
            info!(sent, "tick");
            sent += 1;
        }
        sent
    });
    let mut kept = 0;
    while !logger.is_finished() {
        kept += events.try_iter().take(QUEUE).count();
        thread::sleep(Duration::from_millis(50));
    }
    kept += events.try_iter().count();
    let sent =
        logger.join().expect("the logger does not panic");
    let lost = dropped.load(Ordering::Relaxed);
    println!("sent {sent}, kept {kept}, dropped {lost}");
}
