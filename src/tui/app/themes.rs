//! Theme picker (`T`).

use ratatui::crossterm::event::{KeyCode, KeyEvent};

use super::{App, Mode, Request};
use crate::theme::Theme;

/// Theme picker (`T`): the highlighted theme is shown while moving; Esc goes
/// back to the one in use before.
pub struct ThemePicker {
    /// Each theme and whether it comes from the user's themes folder.
    pub themes: Vec<(Theme, bool)>,
    pub selected: usize,
    pub previous: Theme,
}

impl App {
    /// Opens the theme picker on the theme in use (`themes` is never empty:
    /// it has at least `terminal`).
    pub fn open_themes(&mut self, themes: Vec<(Theme, bool)>) {
        let selected = themes
            .iter()
            .position(|(t, _)| t.name == self.theme.name)
            .unwrap_or(0);
        self.mode = Mode::Themes(ThemePicker {
            themes,
            selected,
            previous: self.theme.clone(),
        });
    }

    /// Leaves the theme picker without saving.
    fn close_themes(&mut self) {
        if let Mode::Themes(picker) = std::mem::replace(&mut self.mode, Mode::Normal) {
            self.theme = picker.previous;
        }
    }

    /// Keys in the picker: move (previewing), Enter saves, Esc/q/Ctrl-c cancel.
    pub(super) fn on_themes_key(&mut self, key: KeyEvent, ctrl: bool) {
        let Mode::Themes(picker) = &mut self.mode else {
            return;
        };
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                picker.selected = (picker.selected + 1) % picker.themes.len();
                self.theme = picker.themes[picker.selected].0.clone();
            }
            KeyCode::Char('k') | KeyCode::Up => {
                picker.selected = (picker.selected + picker.themes.len() - 1) % picker.themes.len();
                self.theme = picker.themes[picker.selected].0.clone();
            }
            KeyCode::Enter => {
                self.request = Some(Request::SaveTheme(self.theme.name.clone()));
                self.mode = Mode::Normal;
            }
            KeyCode::Esc | KeyCode::Char('q') => self.close_themes(),
            KeyCode::Char('c') if ctrl => self.close_themes(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::test_support::*;

    fn themes() -> Vec<(Theme, bool)> {
        let builtin = |name: &str| {
            let (_, source) = crate::theme::BUILTIN
                .iter()
                .find(|(n, _)| *n == name)
                .unwrap();
            (
                Theme::parse(name, source, crate::theme::Depth::TrueColor).unwrap(),
                false,
            )
        };
        vec![
            (Theme::terminal(), false),
            builtin("gruvbox-dark"),
            builtin("monokai"),
        ]
    }

    #[test]
    fn theme_picker_previews_and_saves() {
        let mut app = app();
        app.on_key(ch('T'));
        assert_eq!(app.request.take(), Some(Request::Themes));
        app.open_themes(themes());
        // Moving shows the theme right away; Enter saves it.
        app.on_key(ch('j'));
        assert_eq!(app.theme.name, "gruvbox-dark");
        app.on_key(key(KeyCode::Down));
        app.on_key(key(KeyCode::Enter));
        assert_eq!(app.theme.name, "monokai");
        assert_eq!(
            app.request.take(),
            Some(Request::SaveTheme("monokai".into()))
        );
        assert!(matches!(app.mode, Mode::Normal));
        // It opens on the theme in use; k from the top wraps around.
        app.open_themes(themes());
        assert!(matches!(&app.mode, Mode::Themes(p) if p.selected == 2));
        app.on_key(ch('j'));
        assert_eq!(app.theme.name, "terminal");
    }

    #[test]
    fn theme_picker_esc_restores_the_previous_theme() {
        let mut app = app();
        app.open_themes(themes());
        app.on_key(ch('k'));
        assert_eq!(app.theme.name, "monokai");
        app.on_key(key(KeyCode::Esc));
        assert_eq!(app.theme.name, "terminal");
        assert_eq!(app.request, None);
        assert!(matches!(app.mode, Mode::Normal));
        // Ctrl-c cancels too (it doesn't quit from the picker).
        app.open_themes(themes());
        app.on_key(ch('j'));
        app.on_key(ctrl('c'));
        assert_eq!(app.theme.name, "terminal");
        assert_eq!(app.outcome, None);
    }
}
