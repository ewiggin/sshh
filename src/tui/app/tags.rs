//! Tags tab: every tag in use with its count, filtering by a tag and
//! opening its connections in panes.

use super::{App, Focus, ListTab, Mode, SessionKey};
use crate::keys::Action;

/// A tag and how many connections have it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagEntry {
    pub name: String,
    pub count: usize,
}

impl App {
    /// Recomputes the Tags tab, keeping the same tag selected if it still exists.
    pub(super) fn refresh_tags(&mut self) {
        let selected = self.selected_tag().map(|t| t.name.clone());
        let mut counts: Vec<TagEntry> = Vec::new();
        for tag in self.hosts.iter().flat_map(|h| &h.data.tags) {
            match counts.iter_mut().find(|t| t.name == *tag) {
                Some(entry) => entry.count += 1,
                None => counts.push(TagEntry {
                    name: tag.clone(),
                    count: 1,
                }),
            }
        }
        counts.sort_by_key(|t| t.name.to_lowercase());
        self.tags = counts;
        let index = selected
            .and_then(|name| self.tags.iter().position(|t| t.name == name))
            .unwrap_or_else(|| self.tag_table.selected().unwrap_or(0));
        self.select_tag(index);
    }

    pub fn selected_tag(&self) -> Option<&TagEntry> {
        self.tags.get(self.tag_table.selected()?)
    }

    pub(super) fn select_tag(&mut self, index: usize) {
        let selected = self.tags.len().checked_sub(1).map(|last| index.min(last));
        if selected != self.tag_table.selected() {
            self.detail_scroll = 0;
        }
        self.tag_table.select(selected);
    }

    /// Space on a tag: back to the connections, filtered by that tag.
    pub(super) fn apply_tag(&mut self) {
        let Some(tag) = self.selected_tag() else {
            return;
        };
        self.query = format!("#{}", tag.name);
        self.tab = ListTab::Connections;
        self.mode = Mode::Normal;
        self.focus = Focus::List;
        self.query_changed();
    }

    /// Alt-v in the Tags tab: replaces the panes with one per connection of the
    /// highlighted tag, in a grid, opening the sessions that aren't alive. The
    /// sessions of the panes it replaces keep running.
    pub(super) fn open_tag(&mut self) {
        let Some(tag) = self.selected_tag().map(|t| t.name.clone()) else {
            return;
        };
        let keys: Vec<SessionKey> = self
            .hosts
            .iter()
            .filter(|h| h.data.tags.contains(&tag))
            .map(|h| SessionKey::ssh(h.id))
            .collect();
        let total = keys.len();
        let columns = self.grid(keys);
        let shown: usize = columns.iter().map(Vec::len).sum();
        if shown == 0 {
            return;
        }
        self.show_panes(columns);
        if shown < total {
            self.error(format!(
                "'#{tag}' has {total} connections: only {shown} fit in the panes"
            ));
        } else {
            let broadcast = self.keymap.first(Action::Broadcast);
            self.info(format!(
                "'#{tag}': {total} connection(s) open ({broadcast} types in all of them)"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use ratatui::crossterm::event::KeyCode;
    use ratatui::layout::Rect;

    use super::*;
    use crate::tui::app::Request;
    use crate::tui::app::test_support::*;

    #[test]
    fn tags_tab_lists_tags_with_counts() {
        let app = app();
        let tags: Vec<(&str, usize)> = app
            .tags
            .iter()
            .map(|t| (t.name.as_str(), t.count))
            .collect();
        assert_eq!(tags, [("db", 1), ("dev", 1), ("prod", 2), ("web", 1)]);
    }

    #[test]
    fn space_on_a_tag_filters_the_connections() {
        let mut app = app();
        app.on_key(ch(']'));
        assert_eq!(app.tab, ListTab::Tags);
        app.on_key(ch('j'));
        app.on_key(ch('j'));
        assert_eq!(app.selected_tag().unwrap().name, "prod");
        app.on_key(ch(' '));
        assert_eq!(
            (app.tab, app.query.as_str()),
            (ListTab::Connections, "#prod")
        );
        assert_eq!(aliases(&app), ["web1", "db1"]);
        assert_eq!(app.request, None);
        // Esc clears the filter as usual.
        app.on_key(key(KeyCode::Esc));
        assert_eq!(aliases(&app).len(), 3);
    }

    #[test]
    fn alt_v_on_a_tag_opens_its_connections_in_panes() {
        let mut app = app_with_two_columns();
        app.on_key(alt('h'));
        app.on_key(alt('h'));
        app.on_key(ch(']'));
        app.on_key(ch('j'));
        app.on_key(ch('j'));
        app.on_key(alt('v'));
        // The panes are replaced; db1's session is alive, so only web1 opens.
        assert_eq!(columns(&app), ["web1", "db1"]);
        assert_eq!(
            (app.focus, app.active_column, app.active_row),
            (Focus::Terminal, 0, 0)
        );
        assert!(
            matches!(&app.request, Some(Request::OpenSessions(h)) if h.len() == 1 && h[0].0.id == 1)
        );
        assert!(app.status.as_ref().is_some_and(|s| !s.error));
    }

    #[test]
    fn a_tag_is_stacked_or_cut_to_what_fits() {
        let open = |area| {
            let mut app = app();
            app.columns_area = area;
            app.on_key(ch(']'));
            app.on_key(ch('j'));
            app.on_key(ch('j'));
            app.on_key(alt('v'));
            app
        };
        // One column of two panes.
        let app = open(Rect::new(0, 0, 60, 12));
        assert_eq!(columns(&app), ["web1/db1"]);
        assert!(matches!(&app.request, Some(Request::OpenSessions(h)) if h.len() == 2));
        // Room for a single pane: the rest isn't opened.
        let app = open(Rect::new(0, 0, 60, 8));
        assert_eq!(columns(&app), ["web1"]);
        assert!(matches!(&app.request, Some(Request::OpenSessions(h)) if h.len() == 1));
        assert!(app.status.as_ref().is_some_and(|s| s.error));
    }
}
