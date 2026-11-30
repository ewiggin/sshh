//! The connection list: filtering (`#tag` words + fuzzy search), the
//! selection and the search box.

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Matcher, Utf32Str};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::{App, Mode};
use crate::model::Host;

/// Visible row after filtering, with the positions (in chars) matching the
/// search so they can be highlighted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub index: usize,
    pub alias_hl: Vec<usize>,
    pub name_hl: Vec<usize>,
}

impl App {
    pub(super) fn select(&mut self, index: usize) {
        let selected = self
            .entries
            .len()
            .checked_sub(1)
            .map(|last| index.min(last));
        if selected != self.table.selected() {
            self.detail_scroll = 0;
        }
        self.table.select(selected);
    }

    /// Recomputes the visible rows. `#tag` words filter by tag (prefix match)
    /// and the rest is fuzzy searched.
    pub(super) fn refilter(&mut self) {
        let (tags, words) = parse_query(&self.query);
        let pattern = Pattern::parse(&words, CaseMatching::Smart, Normalization::Smart);

        let mut order: Vec<usize> = (0..self.hosts.len()).collect();
        let now = crate::db::now();
        order.sort_by(|&a, &b| self.sort.compare(&self.hosts[a], &self.hosts[b], now));

        let mut search = Search {
            pattern,
            matcher: &mut self.matcher,
            buf: Vec::new(),
            indices: Vec::new(),
        };
        let mut scored: Vec<(u32, Entry)> = order
            .into_iter()
            .filter(|&index| has_tags(&self.hosts[index], &tags))
            .filter_map(|index| search.matches(&self.hosts[index], index))
            .collect();
        if !words.trim().is_empty() {
            // Stable: equal scores keep the chosen order.
            scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        }
        self.entries = scored.into_iter().map(|(_, e)| e).collect();
        self.refresh_tags();
    }

    /// After the query changes, the best result is selected.
    pub(super) fn query_changed(&mut self) {
        self.refilter();
        self.select(0);
        *self.table.offset_mut() = 0;
    }

    pub(super) fn move_by(&mut self, delta: isize) {
        let current = self.table.selected().unwrap_or(0) as isize;
        self.select(current.saturating_add(delta).max(0) as usize);
    }

    pub(super) fn scroll_detail(&mut self, delta: isize) {
        self.detail_scroll =
            (self.detail_scroll as isize + delta).clamp(0, u16::MAX as isize) as u16;
    }

    pub(super) fn page(&self) -> isize {
        self.rows_area.height.max(1) as isize
    }

    pub(super) fn on_search_key(&mut self, key: KeyEvent, ctrl: bool) {
        match key.code {
            // The list is filtered while typing; Enter / Esc go back to it.
            KeyCode::Esc | KeyCode::Enter => self.mode = Mode::Normal,
            KeyCode::Down => self.move_by(1),
            KeyCode::Up => self.move_by(-1),
            KeyCode::Char('n' | 'j') if ctrl => self.move_by(1),
            KeyCode::Char('p' | 'k') if ctrl => self.move_by(-1),
            KeyCode::Char('u') if ctrl => {
                self.query.clear();
                self.query_changed();
            }
            KeyCode::Char('w') if ctrl => {
                let trimmed = self.query.trim_end();
                let cut = trimmed.rfind(char::is_whitespace).map_or(0, |i| i + 1);
                self.query.truncate(cut);
                self.query_changed();
            }
            KeyCode::Backspace => {
                self.query.pop();
                self.query_changed();
            }
            KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                self.query.push(c);
                self.query_changed();
            }
            _ => {}
        }
    }
}

/// Splits a query into its `#tag` prefixes (lowercase, empty ones dropped)
/// and the words to fuzzy search.
fn parse_query(query: &str) -> (Vec<String>, String) {
    let (tags, words): (Vec<&str>, Vec<&str>) =
        query.split_whitespace().partition(|w| w.starts_with('#'));
    let tags = tags
        .iter()
        .map(|t| t[1..].to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    (tags, words.join(" "))
}

/// Whether `host` has, for each of `tags`, a tag starting with it.
fn has_tags(host: &Host, tags: &[String]) -> bool {
    tags.iter().all(|t| {
        host.data
            .tags
            .iter()
            .any(|ht| ht.to_lowercase().starts_with(t.as_str()))
    })
}

/// Fuzzy search of the list, with its buffers reused between connections.
struct Search<'a> {
    pattern: Pattern,
    matcher: &'a mut Matcher,
    buf: Vec<char>,
    indices: Vec<u32>,
}

impl Search<'_> {
    /// Score and row of `host` (at `index` in the hosts) if it matches, with
    /// the matched chars of its alias and name.
    fn matches(&mut self, host: &Host, index: usize) -> Option<(u32, Entry)> {
        let d = &host.data;
        let alias_len = d.alias.chars().count();
        let name = d.name.as_deref().unwrap_or_default();
        let name_start = alias_len + 1;
        let name_end = name_start + name.chars().count();
        // The first two fields must be alias and name (see name_start).
        let haystack = [
            d.alias.as_str(),
            name,
            d.user.as_deref().unwrap_or_default(),
            &d.hostname,
            d.description.as_deref().unwrap_or_default(),
            &d.tags.join(" "),
        ]
        .join(" ");
        self.indices.clear();
        let score = self.pattern.indices(
            Utf32Str::new(&haystack, &mut self.buf),
            self.matcher,
            &mut self.indices,
        )?;
        self.indices.sort_unstable();
        self.indices.dedup();
        let pos = self.indices.iter().map(|&i| i as usize);
        let entry = Entry {
            index,
            alias_hl: pos.clone().filter(|&i| i < alias_len).collect(),
            name_hl: pos
                .filter(|&i| (name_start..name_end).contains(&i))
                .map(|i| i - name_start)
                .collect(),
        };
        Some((score, entry))
    }
}

#[cfg(test)]
mod tests {
    use ratatui::crossterm::event::KeyCode;

    use super::*;
    use crate::tui::app::test_support::*;
    use crate::tui::app::{Focus, Request, SessionKind};

    #[test]
    fn parse_query_splits_tags_and_words() {
        assert_eq!(
            parse_query("#Prod web  # #db 1"),
            (
                vec!["prod".to_string(), "db".to_string()],
                "web 1".to_string()
            )
        );
        assert_eq!(parse_query(""), (vec![], String::new()));
    }

    #[test]
    fn empty_query_keeps_order() {
        assert_eq!(aliases(&app()), ["web1", "db1", "dev"]);
    }

    #[test]
    fn fuzzy_search_and_highlight() {
        let mut app = app();
        type_query(&mut app, "dat");
        assert_eq!(aliases(&app)[0], "db1");
        assert_eq!(app.entries[0].name_hl, [0, 1, 2]);
        assert!(app.entries[0].alias_hl.is_empty());
    }

    #[test]
    fn tag_filter() {
        let mut app = app();
        type_query(&mut app, "#pro");
        assert_eq!(aliases(&app), ["web1", "db1"]);
        type_query(&mut app, " db");
        // Fuzzy: web1 matches too ("proDuction … weB1"), but scores lower.
        assert_eq!(aliases(&app)[0], "db1");
        type_query(&mut app, " #db");
        assert_eq!(aliases(&app), ["db1"]);
    }

    #[test]
    fn search_filters_while_typing_and_space_connects() {
        let mut app = app();
        type_query(&mut app, "#prod");
        assert_eq!(aliases(&app), ["web1", "db1"]);
        // In the search box Space is part of the query.
        app.on_key(ch(' '));
        assert_eq!(app.query, "#prod ");
        app.on_key(ctrl('j'));
        app.on_key(key(KeyCode::Enter));
        assert!(matches!(app.mode, Mode::Normal));
        assert_eq!(app.query, "#prod ");
        assert_eq!(app.request, None);
        app.on_key(ch(' '));
        assert!(
            matches!(&app.request, Some(Request::OpenSession(h, SessionKind::Ssh)) if h.data.alias == "db1")
        );
        assert_eq!(app.focus, Focus::Terminal);
    }
}
