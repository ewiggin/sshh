//! TUI: `sshh` without arguments (connection list + embedded ssh sessions),
//! and the wizard for new connections.

mod app;
mod form;
mod session;
mod term;
mod ui;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use ratatui::layout::{Constraint, Layout, Position};
use ratatui::style::Stylize;
use ratatui::text::Line;

use crate::db::{self, Db};
use crate::model::{Host, HostData};
use crate::{config, connect, include, keys, theme};
use app::{
    App, External, Focus, Mode, Outcome, Request, SessionKey, SessionKind, SessionState, SortOrder,
};
use form::{Form, FormEvent, FormKind};
use session::{CopyAction, Session};

/// Embedded sessions (ssh and sftp) by connection and kind.
type Sessions = HashMap<SessionKey, Session>;

pub fn run() -> Result<()> {
    let mut db = Db::open_default()?;
    let mut app = App::new(db.list_hosts()?);
    app.set_layouts(db.list_layouts()?, None);
    let (theme, warning) = theme::current();
    app.theme = theme;
    if let Some(warning) = warning {
        app.error(warning);
    }
    let config = config::load().unwrap_or_else(|e| {
        app.error(format!("{e:#}"));
        config::Config::default()
    });
    let restore_panes = config.restore_panes;
    if let Some(name) = &config.sort {
        match SortOrder::from_name(name) {
            Some(sort) => app.set_sort(sort),
            None => {
                let names: Vec<_> = SortOrder::ALL
                    .iter()
                    .map(|s| format!("'{}'", s.name()))
                    .collect();
                app.error(format!(
                    "Unknown sort '{name}' in config.toml (use {})",
                    names.join(", ")
                ));
            }
        }
    }
    let (keymap, warnings) = keys::Keymap::from_config(&config.keys);
    app.keymap = keymap;
    if !warnings.is_empty() {
        app.error(warnings.join("; "));
    }
    // Opened after the first draw, when the screen size is known.
    let startup = db.startup_layout(restore_panes).unwrap_or_else(|e| {
        app.error(format!("Could not restore the panes: {e:#}"));
        None
    });
    let mut sessions = Sessions::new();
    let mut terminal = term::init()?;
    let outcome = event_loop(&mut terminal, &mut db, &mut app, &mut sessions, startup);
    term::restore();
    if outcome.is_ok()
        && let Err(e) = db.save_last_panes(app.pane_layout())
    {
        eprintln!("sshh: could not save the open panes: {e:#}");
    }
    // Dropping the sessions hangs up the ssh processes still running.
    drop(sessions);
    match outcome? {
        Outcome::Quit => Ok(()),
    }
}

fn event_loop(
    terminal: &mut DefaultTerminal,
    db: &mut Db,
    app: &mut App,
    sessions: &mut Sessions,
    mut startup: Option<db::Layout>,
) -> Result<Outcome> {
    // Set by the session reader threads when new output arrives.
    let dirty = Arc::new(AtomicBool::new(false));
    let mut redraw = true;
    load_history(db, app)?;
    loop {
        if redraw || dirty.swap(false, Ordering::AcqRel) {
            sync_sessions(sessions, app);
            terminal.draw(|frame| ui::draw(frame, app, sessions))?;
            redraw = resize_columns(sessions, app);
            if let Some(layout) = startup.take() {
                app.restore_layout(&layout);
                redraw = true;
            }
        }
        let timeout = if sessions.is_empty() {
            Duration::from_secs(1)
        } else {
            Duration::from_millis(15)
        };
        if !event::poll(timeout)? {
            continue;
        }
        match event::read()? {
            Event::Key(key) if key.kind == KeyEventKind::Press => app.on_key(key),
            Event::Mouse(mouse) => app.on_mouse(mouse),
            Event::Paste(text) => app.on_paste(&text),
            _ => {}
        }
        redraw = true;
        if let Some(request) = app.request.take() {
            handle_request(terminal, db, app, sessions, &dirty, request)?;
        }
        if let Some(outcome) = app.outcome.take() {
            return Ok(outcome);
        }
        load_history(db, app)?;
    }
}

/// Detects finished sessions and publishes the session states to the app.
fn sync_sessions(sessions: &mut Sessions, app: &mut App) {
    for (key, session) in sessions.iter_mut() {
        if session.poll_exit()
            && let Some(host) = app.hosts.iter().find(|h| h.id == key.host)
        {
            let (alias, kind) = (&host.data.alias, key.kind.label());
            app.info(format!(
                "Session '{alias}' ({kind}): {}",
                session.exit().unwrap_or_default()
            ));
        }
    }
    app.mouse_sessions = sessions
        .iter()
        .filter(|(_, s)| s.exit().is_none() && s.wants_mouse())
        .map(|(id, _)| *id)
        .collect();
    app.history_sessions = sessions
        .iter()
        .filter(|(_, s)| s.copy_mode().is_some())
        .map(|(id, _)| *id)
        .collect();
    app.sessions = sessions
        .iter()
        .map(|(id, s)| {
            (
                *id,
                if s.exit().is_none() {
                    SessionState::Alive
                } else {
                    SessionState::Ended
                },
            )
        })
        .collect();
    if app.columns.is_empty() {
        app.broadcast = false;
        if app.focus == Focus::Terminal {
            app.focus = Focus::List;
        }
    }
}

/// Fits every visible session to its pane. Returns true if any changed.
fn resize_columns(sessions: &mut Sessions, app: &App) -> bool {
    let mut changed = false;
    for ((column, row), area) in &app.pane_areas {
        let key = app.columns.get(*column).and_then(|panes| panes.get(*row));
        let Some(session) = key.and_then(|key| sessions.get_mut(key)) else {
            continue;
        };
        let before = session.parser().screen().size();
        session.resize(area.height, area.width);
        changed |= before != session.parser().screen().size();
    }
    changed
}

/// Loads the history of the selected connection if it changed.
fn load_history(db: &Db, app: &mut App) -> Result<()> {
    let selected = app.selected_host().map(|h| h.id);
    if selected != app.history_for {
        app.history = match selected {
            Some(id) => db.history(Some(id), 5)?,
            None => Vec::new(),
        };
        app.history_for = selected;
    }
    Ok(())
}

/// Reloads the list after a connection was used (last use, use count).
fn reload_hosts(db: &Db, app: &mut App) -> Result<()> {
    let selected = app.selected_host().map(|h| h.id);
    app.set_hosts(db.list_hosts()?, selected);
    app.history_for = None;
    Ok(())
}

fn open_session(
    db: &Db,
    app: &mut App,
    sessions: &mut Sessions,
    dirty: &Arc<AtomicBool>,
    host: &Host,
    kind: SessionKind,
) -> Result<()> {
    // Approximate size; the first draw fits it to its column.
    let area = app.columns_area;
    let columns = app.columns.len().max(1) as u16;
    let (rows, cols) = (
        area.height.saturating_sub(2),
        (area.width / columns).saturating_sub(2),
    );
    let command = match kind {
        SessionKind::Ssh => connect::session_command(db, host),
        SessionKind::Sftp => Ok(("sftp".into(), connect::tool_args(host))),
    };
    let spawned = command.and_then(|(bin, args)| {
        Session::spawn(&bin, &args, rows.max(10), cols.max(20), Arc::clone(dirty))
    });
    let key = SessionKey {
        host: host.id,
        kind,
    };
    match spawned {
        Ok(session) => {
            // Replaces a finished session of the same kind, if any.
            sessions.insert(key, session);
            reload_hosts(db, app)?;
        }
        Err(e) => {
            if !sessions.contains_key(&key) {
                app.remove_column_of(key);
            }
            app.focus = Focus::List;
            app.error(format!("Could not open a session: {e:#}"));
        }
    }
    Ok(())
}

/// Runs ssh-copy-id or a full-screen ssh, then comes back to the TUI.
fn run_external(
    terminal: &mut DefaultTerminal,
    db: &Db,
    app: &mut App,
    program: External,
    host: &Host,
) -> Result<()> {
    let (bin, args) = match program {
        External::Ssh => match connect::session_command(db, host) {
            Ok((ssh, args)) => (ssh.into_os_string(), args),
            Err(e) => {
                app.error(format!("{e:#}"));
                return Ok(());
            }
        },
        External::SshCopyId => {
            let mut args = Vec::new();
            if let Some(identity) = &host.data.identity_file {
                // ssh-copy-id doesn't expand `~` (ssh does for IdentityFile).
                let identity = crate::ssh_config::expand_home(identity);
                args.extend(["-i".to_string(), identity.to_string_lossy().into_owned()]);
            }
            args.extend(connect::tool_args(host));
            ("ssh-copy-id".into(), args)
        }
    };
    let name = bin
        .to_string_lossy()
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_string();
    match term::run_external(terminal, &bin, &args) {
        Ok(status) if status.success() => app.info(format!("{name} finished")),
        Ok(status) => app.error(format!("{name} exited with {status}")),
        Err(e) => app.error(format!("{e:#}")),
    }
    if program == External::Ssh {
        reload_hosts(db, app)?;
    }
    Ok(())
}

fn handle_request(
    terminal: &mut DefaultTerminal,
    db: &mut Db,
    app: &mut App,
    sessions: &mut Sessions,
    dirty: &Arc<AtomicBool>,
    request: Request,
) -> Result<()> {
    match request {
        Request::Save { id, data } => {
            let saved = match id {
                Some(id) => db.update_host(id, &data).map(|()| id),
                None => db.insert_host(&data),
            };
            let result = saved.and_then(|id| Ok((id, db.list_hosts()?)));
            let ok = result.is_ok();
            app.on_saved(result.map_err(|e| format!("{e:#}")));
            if ok {
                refresh_include(db, app);
            }
        }
        Request::Delete { alias } => {
            let id = app
                .hosts
                .iter()
                .find(|h| h.data.alias == alias)
                .map(|h| h.id);
            match db.delete_by_alias(&alias) {
                Ok(_) => {
                    if let Some(id) = id {
                        sessions.retain(|key, _| key.host != id);
                    }
                    app.set_hosts(db.list_hosts()?, None);
                    // Its panes are gone from the layouts.
                    app.set_layouts(db.list_layouts()?, None);
                    app.info(format!("Connection '{alias}' deleted"));
                    refresh_include(db, app);
                }
                Err(e) => app.error(format!("Could not delete: {e:#}")),
            }
        }
        Request::Copy(data) => {
            let cmd = connect::ssh_command(&data);
            match term::copy(&cmd) {
                Ok(()) => app.info(format!("Copied: {cmd}")),
                Err(e) => app.error(format!("Could not copy: {e:#}")),
            }
        }
        Request::Editor => {
            if let Mode::Form(form) = &mut app.mode {
                edit_focused(terminal, form);
            }
        }
        Request::Reload => {
            reload_hosts(db, app)?;
            app.info("List reloaded");
        }
        Request::SaveLayout(layout) => match db.save_layout(&layout) {
            Ok(replaced) => {
                app.set_layouts(db.list_layouts()?, Some(&layout.name));
                let what = if replaced { "updated" } else { "saved" };
                app.info(format!("Layout '{}' {what}", layout.name));
            }
            Err(e) => app.error(format!("Could not save the layout: {e:#}")),
        },
        Request::DefaultLayout(name) => match db.set_default_layout(name.as_deref()) {
            Ok(()) => {
                let selected = app.selected_layout().map(|l| l.name.clone());
                app.set_layouts(db.list_layouts()?, selected.as_deref());
                match name {
                    Some(name) => app.info(format!("Layout '{name}' opens when sshh starts")),
                    None => app.info("No layout opens when sshh starts"),
                }
            }
            Err(e) => app.error(format!("Could not change the default layout: {e:#}")),
        },
        Request::RenameLayout { from, to } => match db.rename_layout(&from, &to) {
            Ok(()) => {
                app.set_layouts(db.list_layouts()?, Some(&to));
                app.info(format!("Layout '{from}' renamed to '{to}'"));
            }
            Err(e) => app.error(format!("Could not rename the layout: {e:#}")),
        },
        Request::DeleteLayout(name) => match db.delete_layout(&name) {
            Ok(_) => {
                app.set_layouts(db.list_layouts()?, None);
                app.info(format!("Layout '{name}' deleted"));
            }
            Err(e) => app.error(format!("Could not delete the layout: {e:#}")),
        },
        Request::OpenSession(host, kind) => open_session(db, app, sessions, dirty, &host, kind)?,
        Request::OpenSessions(hosts) => {
            for (host, kind) in &hosts {
                open_session(db, app, sessions, dirty, host, *kind)?;
            }
        }
        Request::CloseSessions(id) => {
            let before = sessions.len();
            sessions.retain(|key, _| key.host != id);
            match before - sessions.len() {
                0 => {}
                1 => app.info("Session closed"),
                n => app.info(format!("{n} sessions closed")),
            }
        }
        Request::CloseAllSessions => {
            let closed = sessions.len();
            sessions.clear();
            match closed {
                0 => app.info("Panes closed"),
                1 => app.info("Session closed"),
                n => app.info(format!("{n} sessions closed")),
            }
        }
        Request::Input(id, key) => {
            for id in app.input_targets(id) {
                if let Some(session) = sessions.get_mut(&id) {
                    session.send_key(key);
                }
            }
        }
        Request::Paste(id, text) => {
            for id in app.input_targets(id) {
                if let Some(session) = sessions.get_mut(&id) {
                    session.paste(&text);
                }
            }
        }
        Request::StartHistory(id) => {
            if let Some(session) = sessions.get_mut(&id) {
                session.start_copy_mode();
            }
        }
        Request::HistoryKey(id, key) => {
            let action = sessions.get_mut(&id).map(|s| s.copy_key(key));
            if let Some(CopyAction::Copy(text)) = action {
                let lines = text.lines().count().max(1);
                match term::copy(&text) {
                    Ok(()) => app.info(format!("Copied {lines} line(s)")),
                    Err(e) => app.error(format!("Could not copy: {e:#}")),
                }
            }
        }
        Request::CopySelection(id, start, end) => {
            let text = sessions
                .get(&id)
                .map(|s| s.text_between(start, end))
                .unwrap_or_default();
            if !text.is_empty() {
                match term::copy(&text) {
                    Ok(()) => app.info(format!("Copied {} characters", text.chars().count())),
                    Err(e) => app.error(format!("Could not copy: {e:#}")),
                }
            }
        }
        Request::Mouse(id, event) => {
            if let Some(session) = sessions.get_mut(&id) {
                session.send_mouse(event);
            }
        }
        Request::Scroll(id, delta) => {
            if let Some(session) = sessions.get_mut(&id) {
                session.scroll(delta);
            }
        }
        Request::External { program, host } => run_external(terminal, db, app, program, &host)?,
        Request::Themes => open_themes(app),
        Request::SaveTheme(name) => match theme::save(&name) {
            Ok(path) => {
                let mut text = format!("Theme '{name}' saved in {}", path.display());
                if std::env::var("SSHH_THEME").is_ok_and(|t| !t.is_empty()) {
                    text.push_str(" ($SSHH_THEME overrides it)");
                }
                app.info(text);
            }
            Err(e) => app.error(format!("Could not save the theme: {e:#}")),
        },
        Request::SaveSort(sort) => {
            if let Err(e) = config::save_key("sort", sort.name()) {
                app.error(format!("Could not save the sort: {e:#}"));
            }
        }
        Request::Pin { id, pinned } => match db.set_pinned(id, pinned) {
            Ok(()) => {
                app.set_hosts(db.list_hosts()?, Some(id));
                let alias = app
                    .selected_host()
                    .map(|h| h.data.alias.clone())
                    .unwrap_or_default();
                app.info(if pinned {
                    format!("Pinned '{alias}'")
                } else {
                    format!("Unpinned '{alias}'")
                });
            }
            Err(e) => app.error(format!("Could not pin the connection: {e:#}")),
        },
    }
    Ok(())
}

/// Loads every theme for the picker; those that fail are left out and reported.
fn open_themes(app: &mut App) {
    let list = match theme::list() {
        Ok(list) => list,
        Err(e) => {
            app.error(format!("{e:#}"));
            return;
        }
    };
    let depth = theme::Depth::detect();
    let mut themes = Vec::new();
    let mut failed = Vec::new();
    for (name, source) in &list {
        match theme::from_source(name, source, depth) {
            Ok(theme) => themes.push((theme, matches!(source, theme::Source::User { .. }))),
            Err(e) => failed.push(format!("{e:#}")),
        }
    }
    app.open_themes(themes);
    if !failed.is_empty() {
        app.error(format!("Skipped: {}", failed.join("; ")));
    }
}

fn refresh_include(db: &Db, app: &mut App) {
    if let Err(e) = include::refresh(db) {
        app.error(format!("Could not update ~/.ssh/config.d/sshh.conf: {e:#}"));
    }
}

fn edit_focused(terminal: &mut DefaultTerminal, form: &mut Form) {
    let text = form.focused().value.clone();
    match term::edit_external(terminal, &text) {
        Ok(new) => form.set_focused_value(new.trim_end().to_string()),
        Err(e) => form.error = Some(format!("{e:#}")),
    }
}

pub enum WizardOutcome {
    Saved(i64),
    /// Connect without saving.
    Skipped,
    /// Ctrl-n: connect without saving and don't ask again.
    Ignored,
    /// Ctrl-c: don't connect.
    Aborted,
}

/// Form to save a new connection before connecting.
pub fn wizard(db: &mut Db, prefill: &HostData, destination: &str) -> Result<WizardOutcome> {
    let mut form = Form::new(FormKind::Wizard, prefill);
    let header = Line::from(vec![
        " sshh: ".bold(),
        destination.to_string().fg(ui::ACCENT).bold(),
        " is not saved. Save it before connecting?".into(),
    ]);
    let mut terminal = term::init()?;
    let end = form_loop(&mut terminal, db, &mut form, Some(header));
    term::restore();
    Ok(match end? {
        FormEnd::Saved(id, _) => WizardOutcome::Saved(id),
        FormEnd::Cancelled => WizardOutcome::Skipped,
        FormEnd::Ignored => WizardOutcome::Ignored,
        FormEnd::Aborted => WizardOutcome::Aborted,
    })
}

/// The add form on its own, for `sshh add` without a destination. Returns what
/// was saved, or `None` if it was cancelled.
pub fn add_form(db: &mut Db, prefill: &HostData) -> Result<Option<HostData>> {
    let focus = if prefill.alias.is_empty() {
        form::ALIAS
    } else {
        form::HOSTNAME
    };
    let mut form = Form::new(FormKind::Add, prefill).focus(focus);
    let mut terminal = term::init()?;
    let end = form_loop(&mut terminal, db, &mut form, None);
    term::restore();
    Ok(match end? {
        FormEnd::Saved(_, data) => Some(*data),
        FormEnd::Cancelled | FormEnd::Ignored | FormEnd::Aborted => None,
    })
}

enum FormEnd {
    Saved(i64, Box<HostData>),
    /// Esc.
    Cancelled,
    /// Ctrl-n in the wizard.
    Ignored,
    /// Ctrl-c.
    Aborted,
}

/// Runs a standalone form (outside the TUI) until it is saved or cancelled,
/// with an optional header line above it.
fn form_loop(
    terminal: &mut DefaultTerminal,
    db: &mut Db,
    form: &mut Form,
    header: Option<Line>,
) -> Result<FormEnd> {
    let (theme, _) = theme::current();
    loop {
        terminal.draw(|frame| {
            if let Some(header) = &header {
                let [area, _] = Layout::vertical([Constraint::Length(2), Constraint::Fill(1)])
                    .areas(frame.area());
                frame.render_widget(header, area);
            }
            form.render(frame);
            theme.apply(frame.buffer_mut());
        })?;
        match event::read()? {
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
                    return Ok(FormEnd::Aborted);
                }
                match form.on_key(key) {
                    FormEvent::None => {}
                    FormEvent::Cancel => return Ok(FormEnd::Cancelled),
                    FormEvent::Ignore => return Ok(FormEnd::Ignored),
                    FormEvent::Editor => edit_focused(terminal, form),
                    FormEvent::Submit => {
                        if let Some(data) = form.submit() {
                            match db.insert_host(&data) {
                                Ok(id) => return Ok(FormEnd::Saved(id, Box::new(data))),
                                Err(e) => form.error = Some(format!("{e:#}")),
                            }
                        }
                    }
                }
            }
            Event::Mouse(mouse) if mouse.kind == MouseEventKind::Down(MouseButton::Left) => {
                form.on_click(Position::new(mouse.column, mouse.row));
            }
            _ => {}
        }
    }
}
