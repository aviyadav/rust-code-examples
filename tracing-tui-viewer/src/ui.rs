//! Rendering and the terminal event loop.

use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Mutex;
use std::time::Duration;

use ratatui::Frame;
use ratatui::crossterm::event::{
    self, Event as Input, KeyEventKind,
};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span as Text};
use ratatui::widgets::{
    Block, Paragraph, Row, Table, TableState,
};
use tracing::Level;

use crate::app::{App, View, HISTORY};
use crate::subscriber::{
    lock, LiveSpan, Spans, StoredEvent, QUEUE,
};

/// Lists open spans depth first, each with its tree prefix.
pub(crate) fn tree(
    spans: &Spans,
) -> Vec<(String, &LiveSpan)> {
    let mut children: BTreeMap<Option<u64>, Vec<u64>> =
        BTreeMap::new();
    for (id, span) in spans {
        // A child can outlive its parent; show it as a root.
        let parent =
            span.parent.filter(|p| spans.contains_key(p));
        children.entry(parent).or_default().push(*id);
    }
    let mut rows = Vec::new();
    for root in children.get(&None).into_iter().flatten() {
        rows.push((String::new(), &spans[root]));
        branch(spans, &children, *root, "", &mut rows);
    }
    rows
}

fn branch<'a>(
    spans: &'a Spans,
    children: &BTreeMap<Option<u64>, Vec<u64>>,
    parent: u64,
    indent: &str,
    rows: &mut Vec<(String, &'a LiveSpan)>,
) {
    let Some(ids) = children.get(&Some(parent)) else {
        return;
    };
    for (i, id) in ids.iter().enumerate() {
        let last = i + 1 == ids.len();
        let (fork, bar) = if last {
            ("└─ ", "   ")
        } else {
            ("├─ ", "│  ")
        };
        rows.push((format!("{indent}{fork}"), &spans[id]));
        branch(
            spans,
            children,
            *id,
            &format!("{indent}{bar}"),
            rows,
        );
    }
}

fn level_style(level: Level) -> Style {
    let color = match level {
        Level::ERROR => Color::Red,
        Level::WARN => Color::Yellow,
        Level::INFO => Color::Green,
        Level::DEBUG => Color::Cyan,
        Level::TRACE => Color::DarkGray,
    };
    Style::new().fg(color)
}

fn draw(
    frame: &mut Frame,
    app: &App,
    spans: &Spans,
    dropped: u64,
) {
    let [main, footer] = Layout::vertical([
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    match app.view {
        View::Logs => draw_logs(frame, main, app),
        View::Spans => draw_spans(frame, main, spans),
    }
    let status = if app.typing {
        format!(
            " /{}_   Enter: keep   Esc: clear",
            app.query
        )
    } else {
        let mode = if app.anchor.is_none() {
            "FOLLOW"
        } else {
            "PAUSED"
        };
        format!(
            " {mode}  level {}  filter '{}'  kept {}  dropped {dropped}  Tab / q",
            app.level,
            app.query,
            app.events.len(),
        )
    };
    let bar = Style::new().add_modifier(Modifier::REVERSED);
    frame.render_widget(
        Paragraph::new(status).style(bar),
        footer,
    );
}

fn draw_logs(frame: &mut Frame, area: Rect, app: &App) {
    let visible = app.visible();
    let rows = visible.iter().map(|e| {
        Row::new([
            Line::from(format!(
                "{:8.3}",
                e.at.as_secs_f64()
            )),
            Line::styled(
                e.level.as_str(),
                level_style(e.level),
            ),
            Line::from(e.path.as_str()),
            Line::from(format!(
                "{} {}",
                e.message, e.fields
            )),
        ])
    });
    let widths = [
        Constraint::Length(8),
        Constraint::Length(5),
        Constraint::Length(18),
        Constraint::Min(20),
    ];
    let title = format!(" Events: {} ", visible.len());
    let table = Table::new(rows, widths)
        .header(Row::new([
            "Seconds", "Level", "Span", "Message",
        ]))
        .row_highlight_style(
            Style::new().add_modifier(Modifier::REVERSED),
        )
        .block(Block::bordered().title(title));
    let mut state = TableState::new()
        .with_selected(app.selected(&visible));
    frame.render_stateful_widget(table, area, &mut state);
}

fn draw_spans(
    frame: &mut Frame,
    area: Rect,
    spans: &Spans,
) {
    let rows = tree(spans);
    let title = format!(" Open spans: {} ", rows.len());
    let lines: Vec<Line> = rows
        .into_iter()
        .map(|(prefix, span)| {
            let (dot, color) = if span.entered > 0 {
                ("● ", Color::Green)
            } else {
                ("○ ", Color::DarkGray)
            };
            let age = span.opened.elapsed().as_millis();
            Line::from(vec![
                Text::raw(prefix),
                Text::styled(dot, color),
                Text::raw(format!(
                    "{} {}{age} ms",
                    span.name, span.fields
                )),
            ])
        })
        .collect();
    let block = Block::bordered().title(title);
    frame.render_widget(
        Paragraph::new(lines).block(block),
        area,
    );
}

/// Runs the viewer until the user quits.
pub(crate) fn view(
    events: &Receiver<StoredEvent>,
    spans: &Mutex<Spans>,
    dropped: &AtomicU64,
) -> io::Result<()> {
    let mut app = App::new(HISTORY);
    ratatui::run(|terminal| {
        loop {
            for event in events.try_iter().take(QUEUE) {
                app.events.push(event);
            }
            let open = lock(spans).clone();
            let lost = dropped.load(Ordering::Relaxed);
            terminal.draw(|frame| {
                draw(frame, &app, &open, lost);
            })?;
            if event::poll(Duration::from_millis(50))?
                && let Input::Key(key) = event::read()?
                && key.kind == KeyEventKind::Press
                && app.key(key)
            {
                return Ok(());
            }
        }
    })
}
