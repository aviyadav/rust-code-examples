# tracing-tui-viewer

A terminal viewer for live [`tracing`](https://docs.rs/tracing) events and
spans, built with [`ratatui`](https://ratatui.rs). It shows incoming log
events as a scrollable, filterable table alongside the spans that are open
right now, rendered as a tree.

The whole program is a single binary crate, organized into modules
under [`src/`](src/main.rs): `subscriber` (capture), `app` (state and
filtering), `ui` (rendering and the event loop), `demo` (fake traffic),
wired together in `main`. It is a demo/example application, not a
library crate: nothing is exported for use as a dependency yet (see
[Using it in your own application](#using-it-in-your-own-application)).

## Features

- **Live event stream** — events formatted (timestamp, level, span path,
  message, fields) at capture time and shown in a table.
- **Open-span tree** — currently open spans nested depth-first with
  `├─` / `└─` prefixes, an entered/not-entered indicator, recorded
  fields, and age in milliseconds.
- **Level filter** — show only `ERROR`, or `WARN` and above, etc.
- **Text search** — case-insensitive substring search over message,
  fields, span path, and target.
- **Follow / pause scrolling** — by default the view follows the newest
  event; scrolling up pauses following and the selection (anchored by
  event sequence number) survives the oldest events being evicted and
  filter changes.
- **Never blocks the application** — events cross a bounded channel with
  `try_send`; when the viewer falls behind, events are dropped and
  counted (`dropped` in the status bar) instead of slowing the producer
  down. This is demonstrated by the `--flood` mode.

## Requirements

- Rust with edition 2024 support (1.85 or newer).
- An interactive terminal for the default mode (the TUI cannot start
  headless, e.g. in a pipe or CI log — it panics in terminal init).
  `--flood` mode needs no terminal.

## Quick start

```sh
cargo run            # demo mode: TUI + 3 built-in worker threads
cargo run -- --flood # non-TUI mode: log flat-out for 2s, print stats
cargo test           # run the 4 unit tests
cargo build --release
./target/release/tracing-tui-viewer
```

In demo mode the three worker threads pretend to serve requests forever:
each logs `accepted`, runs nested `query` / `render` spans, and ends with
`request served` (INFO), occasionally `slow response` (WARN, every 9th
request) or `request failed` (ERROR, every 9th). That gives you something
realistic to scroll, filter, and inspect immediately.

`--flood` spawns one thread logging `tick` events as fast as it can for
two seconds while the main thread drains the channel, then prints how many
were sent, kept, and dropped. Example (machine-dependent):

```
sent 3199891, kept 40960, dropped 3158931
```

There is no argument parser: `--flood` anywhere in the arguments selects
flood mode, and any other argument (including `--help`) is ignored and the
TUI starts. There are no config files or environment variables.

## Controls

| Key | Action |
| --- | --- |
| `q` or `Ctrl-C` | Quit (while typing a search, `q` types `q`; `Ctrl-C` still quits) |
| `Tab` | Switch between Logs and Spans views |
| `↑` / `k`, `↓` / `j` | Move selection up/down (switches FOLLOW → PAUSED) |
| `g` | Jump to the oldest visible event |
| `G` | Resume following the newest event |
| `e` / `w` / `i` / `d` / `a` | Level filter: ERROR / WARN+ / INFO+ / DEBUG+ / all (TRACE) |
| `/` | Start typing a search query |
| `Enter` (while typing) | Keep the query and stop typing |
| `Esc` (while typing) | Clear the query and stop typing |
| `Esc` (normal mode) | Clear the query and reset the level filter to TRACE/all |

The status bar at the bottom shows the mode (`FOLLOW` or `PAUSED`), the
active level filter, the current search query, how many events are kept
in history, and how many were dropped because the queue was full.

Levels are colour-coded in the logs table: ERROR red, WARN yellow,
INFO green, DEBUG cyan, TRACE dark gray. The timestamps are seconds since
the subscriber started.

### Views

- **Logs** (`Tab` to leave) — a bordered table with `Seconds`, `Level`,
  `Span`, and `Message` columns; the selected row is highlighted. The
  level/text filters apply here. The title shows the visible event count.
- **Spans** — the tree of currently open spans. `●` (green) means the span
  is currently entered on some thread, `○` (dark gray) means it exists but
  is not entered. Spans disappear when their last handle closes. Filters
  do not apply to this view, and scrolling/selection keys have no effect
  here (the list is drawn top-to-bottom as a paragraph).

## How it works

```
 worker threads ──tracing macros──▶ TuiSubscriber (tracing::Subscriber)
                                          │  events: try_send, drop+count if full
                                          ▼
                                 sync_channel (capacity 1,024)
                                          │
   UI thread: view() loop (polls input every 50 ms, drains up to 1,024
   events per frame, clones the open-span map, redraws)
                                          │
                          EventBuffer (ring, capacity 10,000)
                                          ▼
                              App (filter + selection) ──▶ ratatui draw
```

Key design points in the code:

- **Events are a stream, spans are state.** Events are pushed through a
  bounded `std::sync::mpsc` channel (`QUEUE = 1_024`). Spans live in a
  shared `Arc<Mutex<BTreeMap<u64, LiveSpan>>>` holding only the *open*
  ones; `try_close` removes a span when its handle count reaches zero
  (`clone_span` increments it), so short-lived spans never accumulate.
- **Non-blocking producer.** `TuiSubscriber::event` uses `try_send` and
  increments an `AtomicU64` drop counter on failure. The application
  thread is never slowed down by a slow terminal.
- **Pre-formatted events.** A `tracing::field::Visit` implementation
  (`Fields`) splits the `message` field from the remaining fields and
  formats everything to `String`s inside the subscriber, so rendering on
  the UI thread is just layout. `record_follows_from` is a no-op.
- **Span paths.** Each event/span records its parent chain (joined with
  ` > `) using a thread-local stack of entered spans (`STACK`), which
  handles contextual parenting (`info_span!(parent: ...)` / `.entered()`)
  correctly per thread.
- **Poison-tolerant locking.** The span map is locked via a helper that
  recovers the inner data if a thread panicked while holding the lock.
- **Selection by sequence number.** Every stored event gets a monotonic
  `seq` from `EventBuffer`; `App::anchor` stores a `seq`, not a row index,
  so the highlighted event stays put when old events are evicted from the
  10,000-event history or filtered out.
- **Demo producers.** `worker()` generates the fake-request traffic;
  `flood()` exists purely to demonstrate the drop-and-count behaviour.

### Code map

| Part | File | What it does |
| --- | --- | --- |
| `StoredEvent`, `LiveSpan` | `subscriber.rs` | Pre-formatted event / open-span records |
| `Fields` | `subscriber.rs` | `Visit` impl separating `message` from other fields |
| `TuiSubscriber` | `subscriber.rs` | The `tracing::Subscriber`: channel sender + span map + drop counter |
| `EventBuffer` | `app.rs` | Bounded ring of recent events with sequence numbers |
| `App` | `app.rs` | UI state: view, level filter, search query, selection anchor, key handling |
| `tree()` / `branch()` | `ui.rs` | Depth-first span tree with `├─`/`└─` prefixes (orphans shown as roots) |
| `draw()` / `draw_logs()` / `draw_spans()` | `ui.rs` | ratatui rendering, including the status bar |
| `view()` | `ui.rs` | The TUI event loop (50 ms poll) |
| `worker()` / `flood()` | `demo.rs` | Built-in demo traffic generators |
| `main()` | `main.rs` | Wires the subscriber in as the global default and picks the mode |

Constants: `QUEUE = 1_024` (channel capacity, in `subscriber.rs`),
`HISTORY = 10_000` (events kept for scrolling; oldest are evicted,
in `app.rs`).

## Using it in your own application

This crate is currently a standalone binary with everything private to
its binary modules, so you cannot add it as a dependency and import the
viewer. To adapt it, copy the plumbing into your own binary:

1. Copy `TuiSubscriber`, `StoredEvent`, `LiveSpan`, `Fields`, and the
   helpers (`lock`, `innermost`, `path`, `STACK`) — all in
   `src/subscriber.rs` — into your crate.
2. In `main`, create the bounded `sync_channel(QUEUE)`, the shared span
   map, and the drop counter, then install the subscriber with
   `tracing::subscriber::set_global_default(...)` (exactly as `main`
   does here). Only one global subscriber can be installed.
3. Emit events with the usual `tracing` macros (`info!`, `debug!`,
   `info_span!(...).entered()`, etc.) from your real code instead of
   `worker()`.
4. Run the `view()` loop in `src/ui.rs` (or your own drain + draw loop)
   to consume the channel receiver and render with ratatui.

Popular layers such as `tracing-subscriber`'s fmt layer are not used;
`TuiSubscriber` *is* the global subscriber while the program runs.

## Tests

```sh
cargo test
```

Four unit tests cover the load-bearing behaviours:

- `a_full_queue_drops_and_counts` — a full queue drops and counts instead
  of blocking.
- `spans_nest_and_disappear_when_closed` — span parenting, tree order,
  and removal when the last handle drops.
- `selection_survives_eviction_and_filters` — the sequence-number anchor.
- `slash_types_a_filter` — `/` search keyboard handling.

## Dependencies

Defined in `Cargo.toml`: `ratatui 0.30.2` (TUI, including crossterm input)
and `tracing 0.1.45`.

## Limitations

- Demo binary, not a library; no crates.io release, no license file.
- Needs a real TTY for the TUI; no mouse support, export, or persistence.
- Only *open* spans are retained — closed spans are gone (their names
  still appear in the recorded path of past events).
- When the producer outruns the viewer, events are lost (counted in the
  status bar and in `--flood` output) rather than back-pressuring the app.
- No scrolling in the Spans view yet.

Skipped: screenshots (none exist) and a `--help` flag (the program has no
arg parser). Risk: behaviour beyond the tested Linux/terminal environment
(Windows, exotic terminals) is unverified.
