//! UI state: the recent-event buffer, the level/text filters,
//! the selection, and key handling. No rendering here.

use std::collections::VecDeque;

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers,
};
use tracing::Level;

use crate::subscriber::StoredEvent;

/// Events kept for scrolling back.
pub(crate) const HISTORY: usize = 10_000;

/// The most recent events, oldest first.
#[derive(Debug)]
pub(crate) struct EventBuffer {
    events: VecDeque<StoredEvent>,
    capacity: usize,
    next_seq: u64,
}

impl EventBuffer {
    fn new(capacity: usize) -> Self {
        Self {
            events: VecDeque::with_capacity(capacity),
            capacity,
            next_seq: 0,
        }
    }

    pub(crate) fn push(
        &mut self,
        mut event: StoredEvent,
    ) {
        if self.events.len() == self.capacity {
            self.events.pop_front();
        }
        event.seq = self.next_seq;
        self.next_seq += 1;
        self.events.push_back(event);
    }

    pub(crate) fn len(&self) -> usize {
        self.events.len()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum View {
    Logs,
    Spans,
}

#[derive(Debug)]
pub(crate) struct App {
    pub(crate) events: EventBuffer,
    pub(crate) view: View,
    pub(crate) level: Level,
    pub(crate) query: String,
    pub(crate) typing: bool,
    /// Selected event, or `None` to follow the newest.
    pub(crate) anchor: Option<u64>,
}

impl App {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            events: EventBuffer::new(capacity),
            view: View::Logs,
            level: Level::TRACE,
            query: String::new(),
            typing: false,
            anchor: None,
        }
    }

    /// Returns the events that pass both filters.
    pub(crate) fn visible(&self) -> Vec<&StoredEvent> {
        let query = self.query.to_lowercase();
        let hit = |text: &str| {
            text.to_lowercase().contains(&query)
        };
        self.events
            .events
            .iter()
            .filter(|e| e.level <= self.level)
            .filter(|e| {
                query.is_empty()
                    || hit(&e.message)
                    || hit(&e.fields)
                    || hit(&e.path)
                    || hit(e.target)
            })
            .collect()
    }

    /// Finds the row to highlight among the visible events.
    pub(crate) fn selected(
        &self,
        visible: &[&StoredEvent],
    ) -> Option<usize> {
        let last = visible.len().checked_sub(1)?;
        let Some(anchor) = self.anchor else {
            return Some(last);
        };
        let row =
            visible.partition_point(|e| e.seq < anchor);
        Some(row.min(last))
    }

    fn select(&mut self, step: isize) {
        let visible = self.visible();
        let Some(row) = self.selected(&visible) else {
            return;
        };
        let last = visible.len() - 1;
        let row = row.saturating_add_signed(step).min(last);
        self.anchor = Some(visible[row].seq);
    }

    /// Applies one key press; returns `true` to quit.
    pub(crate) fn key(&mut self, key: KeyEvent) -> bool {
        let ctrl =
            key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            return true;
        }
        if self.typing {
            match key.code {
                KeyCode::Char(c) => self.query.push(c),
                KeyCode::Backspace => {
                    self.query.pop();
                }
                KeyCode::Enter => self.typing = false,
                KeyCode::Esc => {
                    self.query.clear();
                    self.typing = false;
                }
                _ => {}
            }
            return false;
        }
        match key.code {
            KeyCode::Char('q') => return true,
            KeyCode::Char('/') => self.typing = true,
            KeyCode::Char('e') => self.level = Level::ERROR,
            KeyCode::Char('w') => self.level = Level::WARN,
            KeyCode::Char('i') => self.level = Level::INFO,
            KeyCode::Char('d') => self.level = Level::DEBUG,
            KeyCode::Char('a') => self.level = Level::TRACE,
            KeyCode::Up | KeyCode::Char('k') => {
                self.select(-1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.select(1);
            }
            KeyCode::Char('g') => self.anchor = Some(0),
            KeyCode::Char('G') => self.anchor = None,
            KeyCode::Esc => {
                self.query.clear();
                self.level = Level::TRACE;
            }
            KeyCode::Tab => {
                self.view = match self.view {
                    View::Logs => View::Spans,
                    View::Spans => View::Logs,
                };
            }
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn event(level: Level, message: &str) -> StoredEvent {
        StoredEvent {
            seq: 0,
            at: Duration::ZERO,
            level,
            target: "test",
            message: message.to_owned(),
            fields: String::new(),
            path: String::new(),
        }
    }

    #[test]
    fn selection_survives_eviction_and_filters() {
        let mut app = App::new(3);
        for text in ["a", "b", "c"] {
            app.events.push(event(Level::INFO, text));
        }
        app.select(-1);
        app.events.push(event(Level::ERROR, "d"));
        let visible = app.visible();
        let row = app.selected(&visible).unwrap();
        assert_eq!(visible[row].message, "b");

        app.level = Level::ERROR;
        assert_eq!(app.selected(&app.visible()), Some(0));
        app.query = "nothing".to_owned();
        assert_eq!(app.selected(&app.visible()), None);
        app.select(1);
    }

    #[test]
    fn slash_types_a_filter() {
        let mut app = App::new(3);
        app.events.push(event(Level::INFO, "Query done"));
        app.events.push(event(Level::INFO, "other"));
        for c in ['/', 'q', 'u'] {
            assert!(!app.key(KeyCode::Char(c).into()));
        }
        app.key(KeyCode::Enter.into());
        assert_eq!(app.visible().len(), 1);
    }
}
