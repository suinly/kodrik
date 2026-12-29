use super::*;
#[derive(Debug, PartialEq, Eq)]
pub(super) enum SelectionCommand {
    Clear,
    Copy(String),
}

pub(super) fn complete_copy(
    app: &mut App,
    selection_id: Option<u64>,
    result: io::Result<clipboard::CopyOutcome>,
    terminal_copy: impl FnOnce(&str) -> io::Result<()>,
) {
    let outcome = result.and_then(|outcome| match outcome {
        clipboard::CopyOutcome::Confirmed => Ok(true),
        clipboard::CopyOutcome::Terminal(sequence) => terminal_copy(&sequence).map(|()| false),
    });
    match outcome {
        Ok(confirmed) => {
            app.view.clear_copied_selection(selection_id);
            app.set_copy_notice(if confirmed {
                app.language
                    .pick("Copied to clipboard", "Скопировано в буфер обмена")
                    .into()
            } else {
                app.language
                    .pick(
                        "Copy requested from terminal",
                        "Запрос копирования отправлен терминалу",
                    )
                    .into()
            });
        }
        Err(error) => app.set_copy_notice(format!(
            "{}: {error}",
            app.language.pick("Copy failed", "Не удалось скопировать")
        )),
    }
}

pub(super) fn selection_command(app: &mut App, key: KeyEvent) -> Option<SelectionCommand> {
    if key.code == KeyCode::Esc
        && key.kind == KeyEventKind::Press
        && key.modifiers.is_empty()
        && (app.scroll > 0 || app.stats_report.is_some())
        && app.chat_focused()
    {
        if app.scroll == 0 && app.view.selection_id().is_none() {
            app.stats_report = None;
        }
        app.view.clear_selection();
        app.scroll = 0;
        app.navigation.escape = None;
        return Some(SelectionCommand::Clear);
    }
    if key.code == KeyCode::Esc && app.view.clear_selection() {
        return Some(SelectionCommand::Clear);
    }
    if matches!(key.code, KeyCode::Char('c' | 'C' | 'с' | 'С'))
        && key.modifiers.contains(KeyModifiers::CONTROL)
        && let Some(text) = app.view.selected_text()
    {
        return Some(SelectionCommand::Copy(text));
    }
    app.view.clear_selection();
    None
}

impl App {
    fn mouse(&mut self, mouse: crossterm::event::MouseEvent) -> Option<String> {
        if self.remote_grant.is_some() {
            return None;
        }
        if let Some(sessions) = self.overlay.sessions()
            && matches!(
                mouse.kind,
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
            )
        {
            self.view.clear_selection();
            self.session_index = if mouse.kind == MouseEventKind::ScrollUp {
                self.session_index.saturating_sub(1)
            } else {
                (self.session_index + 1).min(sessions.len().saturating_sub(1))
            };
            return None;
        }
        self.view.mouse(mouse, &mut self.scroll)
    }
}
#[test]
fn session_wheel_stops_at_last_session_without_scrolling_history() {
    let mut app = App::default();
    app.overlay = crate::commands::tui::app::Overlay::Sessions(vec![
        (SessionId::new("one"), Default::default()),
        (SessionId::new("two"), Default::default()),
    ]);
    for _ in 0..3 {
        app.mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 2,
            row: 2,
            modifiers: KeyModifiers::NONE,
        });
    }
    assert_eq!(app.session_index, 1);
    assert_eq!(app.scroll, 0);
}

impl App {
    fn chat_focused(&self) -> bool {
        self.remote_grant.is_none()
            && !self.overlay.is_open()
            && self.approval.is_none()
            && self.navigation.selected.is_none()
            && self.navigation.editing.is_none()
            && !self.has_composer_suggestions()
    }
    pub(super) fn stop_key(&self, key: KeyEvent) -> bool {
        key.code == KeyCode::Esc
            && key.kind == KeyEventKind::Press
            && matches!(self.status, Status::Working)
            && self.chat_focused()
    }
    pub(super) async fn selection_key(
        &mut self,
        key: KeyEvent,
        copies: &mut clipboard::Copies,
    ) -> bool {
        if images::key(key) {
            images::clipboard(self).await;
            return true;
        }
        match selection_command(self, key) {
            Some(SelectionCommand::Clear) => self.navigation.escape = None,
            Some(SelectionCommand::Copy(text)) => copies.request(self.view.selection_id(), text),
            None => return false,
        }
        true
    }
    pub(super) async fn handle_surface_event(
        &mut self,
        event: Event,
        copies: &mut clipboard::Copies,
    ) -> bool {
        match event {
            Event::Paste(text) => {
                if self.remote_environment.is_none() {
                    self.view.clear_selection();
                }
                if self.overlay.sessions().is_some() && self.remote_grant.is_none() {
                    self.append_session_query(&text);
                } else {
                    images::paste(self, &text).await;
                }
            }
            Event::Mouse(mouse) => {
                if let Some(text) = self.mouse(mouse) {
                    copies.request(self.view.selection_id(), text);
                }
            }
            Event::Resize(..) | Event::FocusLost => {
                self.view.clear_selection();
                self.view.clear_pointer();
            }
            _ => return false,
        }
        true
    }
}
#[test]
fn escape_stops_only_a_focused_working_chat() {
    let mut app = App::default();
    let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
    assert!(!app.stop_key(esc));
    app.status = Status::Working;
    assert!(app.stop_key(esc));
    app.overlay = crate::commands::tui::app::Overlay::Sessions(vec![]);
    assert!(!app.stop_key(esc));
}
#[test]
fn access_prompt_blocks_wheel_on_hidden_sessions() {
    let mut app = App::default();
    app.overlay = app::Overlay::Sessions(vec![
        (SessionId::new("a"), Default::default()),
        (SessionId::new("b"), Default::default()),
    ]);
    app.remote_grant = Some(app::RemoteGrant {
        details: String::new(),
        choice: 0,
    });
    app.mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 2,
        row: 1,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.session_index, 0);
}
