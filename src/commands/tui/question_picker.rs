use super::{app::App, ui::literal_text};
use crate::{
    agent::tools::ask_user::{Answer, VisibleQuestion},
    i18n::Language,
};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Block, List, ListItem, ListState, Paragraph, Wrap},
};
use uuid::Uuid;

pub(super) enum Action {
    Submit(Uuid, Answer),
    Cancel,
    Close,
    Exit,
    Handled,
}

#[derive(Default)]
pub(super) struct Picker {
    selected: usize,
    writing: bool,
    text: String,
    rows: Vec<(Rect, usize)>,
    pub(super) error: String,
}

impl App {
    pub(super) fn set_pending_question(&mut self, question: Option<VisibleQuestion>) -> bool {
        if self.pending_question == question {
            return false;
        }
        self.pending_question = question;
        self.question_picker = Picker::default();
        self.view.clear_selection();
        true
    }

    pub(super) fn set_async_questions(&mut self, questions: Vec<VisibleQuestion>) -> bool {
        if self.async_questions == questions {
            return false;
        }
        let previous = self
            .async_questions
            .get(self.async_question_index)
            .map(|q| q.id);
        let surviving = previous.and_then(|id| questions.iter().position(|q| q.id == id));
        self.async_question_index = surviving.unwrap_or_else(|| {
            self.async_question_index
                .min(questions.len().saturating_sub(1))
        });
        if questions.is_empty() {
            self.async_question_open = false;
        } else if previous.is_none() {
            self.async_question_open = true;
        }
        if surviving.is_none() && self.pending_question.is_none() {
            self.question_picker = Picker::default();
        }
        self.async_questions = questions;
        true
    }

    pub(super) fn async_question_position(&self) -> Option<(usize, usize)> {
        (self.pending_question.is_none() && self.async_questions.len() > 1)
            .then_some((self.async_question_index + 1, self.async_questions.len()))
    }

    pub(super) fn active_question(&self) -> Option<&VisibleQuestion> {
        self.pending_question.as_ref().or_else(|| {
            if self.async_question_open {
                self.async_questions.get(self.async_question_index)
            } else {
                None
            }
        })
    }

    pub(super) fn question_visible(&self) -> bool {
        self.active_question().is_some()
            && self.remote_grant.is_none()
            && self.skill_picker.is_none()
            && self.sessions.is_none()
            && self.approval.is_none()
            && self.audit_picker.is_none()
            && self.model_picker.is_none()
            && self.language_choice.is_none()
    }

    pub(super) fn question_event(&mut self, event: &Event) -> Option<Action> {
        if let Event::Key(key) = event
            && key.code == KeyCode::F(4)
            && key.kind == KeyEventKind::Press
            && self.pending_question.is_none()
            && !self.async_questions.is_empty()
        {
            self.async_question_open = !self.async_question_open;
            if self.question_visible() || !self.async_question_open {
                return Some(Action::Handled);
            }
            self.async_question_open = false;
        }
        if !self.question_visible() {
            return None;
        }
        match event {
            Event::Resize(..) | Event::FocusLost => {
                self.question_picker.rows.clear();
                self.view.clear_selection();
            }
            Event::Key(_) | Event::Mouse(_) | Event::Paste(_) => {}
            _ => return None,
        }
        if let Event::Key(key) = event
            && key.kind == KeyEventKind::Press
            && key.modifiers.is_empty()
            && !self.question_picker.writing
            && let Some((_, total)) = self.async_question_position()
            && matches!(key.code, KeyCode::Left | KeyCode::Right)
        {
            let step = if key.code == KeyCode::Right {
                1
            } else {
                total - 1
            };
            self.async_question_index = (self.async_question_index + step) % total;
            self.question_picker = Picker::default();
            self.view.clear_selection();
            return Some(Action::Handled);
        }
        let question = self.active_question().unwrap().clone();
        let action = self.question_picker.input(&question, self.language, event);
        if matches!(action, Action::Cancel) && self.pending_question.is_none() {
            self.async_question_open = false;
            Some(Action::Close)
        } else {
            Some(action)
        }
    }
}

impl Picker {
    fn add_text(&mut self, text: &str) {
        // Paste and typing share the server's 4000-character limit. Keep the editor single-line.
        let room = 4000usize.saturating_sub(self.text.chars().count());
        self.text.extend(
            text.chars()
                .filter_map(|ch| match ch {
                    '\r' | '\n' | '\t' => Some(' '),
                    ch if ch.is_control() => None,
                    ch => Some(ch),
                })
                .take(room),
        );
        self.error.clear();
    }

    fn choose(&mut self, question: &VisibleQuestion) -> Action {
        if self.selected < question.options.len() {
            Action::Submit(
                question.id,
                Answer::Choice {
                    index: self.selected,
                },
            )
        } else {
            self.rows.clear();
            self.writing = true;
            self.error.clear();
            Action::Handled
        }
    }

    fn input(&mut self, question: &VisibleQuestion, lang: Language, event: &Event) -> Action {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('c' | 'C' | 'с' | 'С'))
                {
                    return Action::Exit;
                }
                if key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
                {
                    return Action::Handled;
                }
                let press = key.kind == KeyEventKind::Press;
                if self.writing {
                    match key.code {
                        KeyCode::Esc if press => {
                            self.writing = false;
                            self.error.clear();
                        }
                        KeyCode::Enter if press => {
                            let text = self.text.trim();
                            if !text.is_empty() {
                                return Action::Submit(
                                    question.id,
                                    Answer::Text { text: text.into() },
                                );
                            }
                            self.error = lang
                                .pick("Enter an answer first", "Сначала введите ответ")
                                .into();
                        }
                        KeyCode::Backspace => {
                            self.text.pop();
                            self.error.clear();
                        }
                        KeyCode::Char(ch) => self.add_text(ch.encode_utf8(&mut [0; 4])),
                        _ => {}
                    }
                } else {
                    let last = question.options.len();
                    match key.code {
                        KeyCode::Up | KeyCode::BackTab | KeyCode::Char('k') => {
                            self.selected = if self.selected == 0 {
                                last
                            } else {
                                self.selected - 1
                            }
                        }
                        KeyCode::Down | KeyCode::Tab | KeyCode::Char('j') => {
                            self.selected = if self.selected == last {
                                0
                            } else {
                                self.selected + 1
                            }
                        }
                        KeyCode::Enter if press => return self.choose(question),
                        KeyCode::Esc if press => return Action::Cancel,
                        _ => {}
                    }
                }
            }
            Event::Paste(text) if self.writing => self.add_text(text),
            Event::Mouse(mouse)
                if mouse.kind == MouseEventKind::Down(MouseButton::Left) && !self.writing =>
            {
                if let Some((_, index)) = self
                    .rows
                    .iter()
                    .find(|(row, _)| row.contains(Position::new(mouse.column, mouse.row)))
                {
                    self.selected = *index;
                    return self.choose(question);
                }
            }
            _ => {}
        }
        Action::Handled
    }

    pub(super) fn input_lines(&self, question: &VisibleQuestion, width: u16) -> u16 {
        let prompt = Paragraph::new(literal_text(&question.prompt)).wrap(Wrap { trim: false });
        let choices = if self.writing {
            1
        } else {
            question.options.len() + 1
        };
        prompt
            .line_count(width.saturating_sub(2).max(1))
            .clamp(1, 5) as u16
            + choices as u16
            + 2
            + u16::from(!self.error.is_empty())
    }

    pub(super) fn render(
        &mut self,
        question: &VisibleQuestion,
        lang: Language,
        blocking: bool,
        position: Option<(usize, usize)>,
        frame: &mut Frame,
        area: Rect,
    ) {
        self.rows.clear();
        if area.width < 3 || area.height < 2 {
            return;
        }
        frame.render_widget(
            Block::new().style(Style::default().bg(super::ui::PICKER_BACKGROUND)),
            area,
        );
        let inner = Rect::new(
            area.x + 1,
            area.y + u16::from(area.height >= 4),
            area.width - 2,
            area.height - u16::from(area.height >= 4),
        );
        let prompt = Paragraph::new(literal_text(&question.prompt))
            .style(Style::default().fg(Color::White).bold())
            .wrap(Wrap { trim: false });
        let notice = u16::from(!self.error.is_empty() && inner.height >= 4);
        let prompt_rows = (prompt.line_count(inner.width).clamp(1, 5) as u16)
            .min(inner.height.saturating_sub(2 + notice));
        if prompt_rows > 0 {
            frame.render_widget(
                prompt,
                Rect {
                    height: prompt_rows,
                    ..inner
                },
            );
        }
        let remaining = inner.height - prompt_rows - 1 - notice;
        let gap = u16::from(prompt_rows > 0 && remaining >= 2);
        let body = Rect::new(
            inner.x,
            inner.y + prompt_rows + gap,
            inner.width,
            remaining - gap,
        );
        let hint = if self.writing {
            lang.pick(
                "Enter — send · Esc — back",
                "Enter — отправить · Esc — назад",
            )
        } else if !blocking {
            lang.pick(
                "↑/↓ j/k — select   Enter — confirm   Esc — close",
                "↑/↓ j/k — выбор   Enter — подтвердить   Esc — закрыть",
            )
        } else {
            lang.pick(
                "↑/↓ j/k — select   Enter — confirm   Esc — stop",
                "↑/↓ j/k — выбор   Enter — подтвердить   Esc — остановить",
            )
        };
        let hint = if let Some((current, total)) = position {
            let label = lang.pick("Question", "Вопрос");
            let navigation = if self.writing { "" } else { " ←/→ ·" };
            format!("{label} {current}/{total}{navigation}  {hint}")
        } else {
            hint.to_owned()
        };
        frame.render_widget(
            Paragraph::new(hint).style(Style::default().fg(Color::Gray)),
            Rect::new(inner.x, inner.bottom() - 1, inner.width, 1),
        );
        if notice != 0 {
            frame.render_widget(
                Paragraph::new(literal_text(&self.error)).style(Style::default().fg(Color::Yellow)),
                Rect::new(inner.x, inner.bottom() - 2, inner.width, 1),
            );
        }
        if self.writing {
            let line = Line::raw(format!("> {}", literal_text(&self.text)));
            let columns = line.width();
            let offset = columns.saturating_sub(usize::from(body.width - 1));
            frame.render_widget(Paragraph::new(line).scroll((0, offset as u16)), body);
            frame.set_cursor_position((body.x + (columns - offset) as u16, body.y));
        } else {
            let mut items = question
                .options
                .iter()
                .map(|title| ListItem::new(literal_text(title)))
                .collect::<Vec<_>>();
            items.push(
                ListItem::new(lang.pick("Your own answer…", "Свой ответ…"))
                    .style(Style::default().fg(Color::Gray)),
            );
            let count = items.len();
            let selection = Style::default().fg(Color::Yellow).bold();
            let mut state = ListState::default().with_selected(Some(self.selected));
            frame.render_stateful_widget(
                List::new(items)
                    .highlight_symbol(Span::styled("> ", selection))
                    .highlight_style(selection),
                body,
                &mut state,
            );
            self.rows.extend(
                (state.offset()..count)
                    .take(body.height as usize)
                    .enumerate()
                    .map(|(row, index)| {
                        (Rect::new(body.x, body.y + row as u16, body.width, 1), index)
                    }),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEvent, MouseEvent};
    use ratatui::{Terminal, backend::TestBackend};

    fn question() -> VisibleQuestion {
        VisibleQuestion {
            id: Uuid::new_v4(),
            prompt: "Choose a direction".into(),
            options: vec!["North".into(), "South".into()],
        }
    }

    fn key(app: &mut App, code: KeyCode) -> Action {
        app.question_event(&Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
            .unwrap()
    }

    #[test]
    fn nonblocking_picker_shows_options_immediately_and_escape_keeps_the_question() {
        let mut app = App {
            input: "unsent draft".into(),
            ..App::default()
        };
        let question = question();
        let id = question.id;
        app.set_async_questions(vec![question.clone()]);
        assert!(app.question_visible());
        let mut terminal = Terminal::new(TestBackend::new(80, 16)).unwrap();
        terminal
            .draw(|frame| super::super::ui::render(&mut app, frame))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let screen = (0..16)
            .map(|y| (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            screen.contains("Choose a direction")
                && screen.contains("North")
                && screen.contains("South"),
            "{screen}"
        );
        assert!(matches!(key(&mut app, KeyCode::Esc), Action::Close));
        assert!(!app.set_async_questions(vec![question]));
        assert!(!app.question_visible());
        assert_eq!(app.input, "unsent draft");
        key(&mut app, KeyCode::F(4));
        assert!(
            matches!(key(&mut app, KeyCode::Enter), Action::Submit(got, Answer::Choice { index: 0 }) if got == id)
        );
    }

    #[test]
    fn multiple_questions_show_position_and_submit_the_selected_question() {
        let mut app = App {
            language: Language::En,
            ..App::default()
        };
        let first = question();
        let mut second = question();
        second.prompt = "Choose a time".into();
        let third = question();
        app.set_async_questions(vec![first.clone(), second.clone()]);
        key(&mut app, KeyCode::Right);
        assert_eq!(app.active_question(), Some(&second));
        app.set_async_questions(vec![first.clone(), second.clone(), third.clone()]);
        assert_eq!(app.active_question(), Some(&second));
        let mut terminal = Terminal::new(TestBackend::new(80, 16)).unwrap();
        terminal
            .draw(|frame| super::super::ui::render(&mut app, frame))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let screen = (0..16)
            .map(|y| (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            screen.contains("Question 2/3") && screen.contains("Choose a time"),
            "{screen}"
        );
        key(&mut app, KeyCode::Left);
        assert_eq!(app.active_question(), Some(&first));
        key(&mut app, KeyCode::Right);
        assert!(
            matches!(key(&mut app, KeyCode::Enter), Action::Submit(id, Answer::Choice { index: 0 }) if id == second.id)
        );
        app.set_async_questions(vec![first, third.clone()]);
        assert_eq!(app.active_question(), Some(&third));
    }

    #[test]
    fn jk_selection_submits_the_highlighted_choice_for_this_question() {
        let mut app = App::default();
        let question = question();
        let id = question.id;
        app.set_pending_question(Some(question));
        assert!(matches!(key(&mut app, KeyCode::Char('k')), Action::Handled));
        assert!(matches!(key(&mut app, KeyCode::Char('j')), Action::Handled));
        assert!(matches!(key(&mut app, KeyCode::Char('j')), Action::Handled));
        assert!(
            matches!(key(&mut app, KeyCode::Enter), Action::Submit(got, Answer::Choice { index: 1 }) if got == id)
        );
    }

    #[test]
    fn custom_answer_is_explicit_and_does_not_change_the_chat_draft() {
        let mut app = App {
            input: "unsent chat draft".into(),
            ..App::default()
        };
        let question = question();
        let id = question.id;
        app.set_pending_question(Some(question.clone()));
        key(&mut app, KeyCode::Up);
        assert!(matches!(key(&mut app, KeyCode::Enter), Action::Handled));
        assert!(matches!(key(&mut app, KeyCode::Enter), Action::Handled));
        app.question_event(&Event::Paste("  На запад  ".into()));
        assert!(!app.set_pending_question(Some(question)));
        assert!(
            matches!(key(&mut app, KeyCode::Enter), Action::Submit(got, Answer::Text { text }) if got == id && text == "На запад")
        );
        assert_eq!(app.input, "unsent chat draft");
    }

    #[test]
    fn mouse_click_on_a_rendered_option_submits_that_option() {
        let mut app = App::default();
        let question = question();
        let id = question.id;
        app.set_pending_question(Some(question));
        let mut terminal = Terminal::new(TestBackend::new(80, 16)).unwrap();
        terminal
            .draw(|frame| super::super::ui::render(&mut app, frame))
            .unwrap();
        let buf = terminal.backend().buffer();
        let row = (0..16)
            .find(|y| {
                (0..80)
                    .map(|x| buf[(x, *y)].symbol())
                    .collect::<String>()
                    .contains("South")
            })
            .unwrap();
        let result = app.question_event(&Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 5,
            row,
            modifiers: KeyModifiers::NONE,
        }));
        assert!(
            matches!(result, Some(Action::Submit(got, Answer::Choice { index: 1 })) if got == id)
        );
    }

    #[test]
    fn replacing_the_question_discards_the_old_draft_and_mouse_targets() {
        let mut app = App::default();
        app.set_pending_question(Some(question()));
        let mut terminal = Terminal::new(TestBackend::new(8, 4)).unwrap();
        terminal
            .draw(|frame| super::super::ui::render(&mut app, frame))
            .unwrap();
        key(&mut app, KeyCode::Up);
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Char('x'));
        assert!(matches!(key(&mut app, KeyCode::Esc), Action::Handled));
        assert!(matches!(key(&mut app, KeyCode::Esc), Action::Cancel));
        app.set_pending_question(Some(question()));
        key(&mut app, KeyCode::Up);
        key(&mut app, KeyCode::Enter);
        assert!(matches!(key(&mut app, KeyCode::Enter), Action::Handled));
    }
}
