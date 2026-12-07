use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Style},
    text::{Line, Span, Text},
    widgets::{Block, Clear, List, ListItem, ListState, Paragraph, Widget, Wrap},
};

use super::app::{App, AppMessage, AppMessageRole, Status, ToolState};
use crate::agent::command_audit::CommandAuditMode;

const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
pub(super) const PICKER_BACKGROUND: Color = Color::Rgb(54, 58, 79);
const USER_TEXT_COLOR: Color = Color::Reset;
pub const VIEWPORT_HEIGHT: u16 = 7;
pub(super) const VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));
const LOGO: [&str; 3] = [
    "█  ▄ ▄▄▄▄ ▄▄▄█ ▄▄▄▄ ▀ █  ▄",
    "█▄▀  █  █ █  █ █  ▀ █ █▄▀",
    "█ ▀▄ █▄▄█ █▄▄█ █    █ █ ▀▄",
];
// Pastel steps derived from Catppuccin Mocha Blue (#89b4fa).
const LOGO_COLORS: [Color; 3] = [
    Color::Rgb(194, 209, 235),
    Color::Rgb(124, 158, 212),
    Color::Rgb(78, 124, 197),
];

pub fn logo_height(width: u16) -> u16 {
    // Reserve one column on the left and one blank row above the logo.
    if width.saturating_sub(1) >= LOGO[0].chars().count() as u16 {
        LOGO.len() as u16 + 1
    } else {
        2
    }
}

pub fn render_logo(buf: &mut Buffer) {
    let area = Rect {
        x: buf.area.x.saturating_add(1),
        y: buf.area.y.saturating_add(1),
        width: buf.area.width.saturating_sub(1),
        height: buf.area.height.saturating_sub(1),
    };
    if area.is_empty() {
        return;
    }
    if area.width >= LOGO[0].chars().count() as u16 {
        let lines = LOGO
            .iter()
            .zip(LOGO_COLORS)
            .map(|(line, color)| Line::styled(*line, Style::default().fg(color).bold()))
            .collect::<Vec<_>>();
        Paragraph::new(lines).render(area, buf);
    } else {
        Paragraph::new("kodrik")
            .style(Style::default().fg(LOGO_COLORS[0]).bold())
            .render(Rect::new(area.x, area.y, area.width, 1), buf);
    }
}

pub(super) fn render_startup_line(buf: &mut Buffer, y: u16, text: &str) {
    if !text.is_empty() && buf.area.width > 1 {
        Paragraph::new(text)
            .style(Style::default().fg(Color::Gray))
            .render(Rect::new(1, y, buf.area.width - 1, 1), buf);
    }
}

pub(super) const MESSAGE_INDENT: u16 = 3;

pub(super) fn uses_user_background(role: AppMessageRole) -> bool {
    matches!(
        role,
        AppMessageRole::User | AppMessageRole::PendingUser | AppMessageRole::QuestionReply
    )
}

pub fn message_height(message: &AppMessage, paragraph: &Paragraph<'_>, width: u16) -> u16 {
    paragraph
        .line_count(width.saturating_sub(MESSAGE_INDENT).max(1))
        .saturating_add(1 + usize::from(uses_user_background(message.role)))
        .min(u16::MAX as usize) as u16
}

pub fn render_message(message: &AppMessage, paragraph: &Paragraph<'_>, buf: &mut Buffer) {
    let area = buf.area;
    let (icon, color, bg) = match message.role {
        AppMessageRole::User => (">", USER_TEXT_COLOR, Color::Rgb(54, 58, 79)),
        AppMessageRole::QuestionReply => ("?", USER_TEXT_COLOR, Color::Rgb(54, 58, 79)),
        AppMessageRole::PendingUser => ("◷", USER_TEXT_COLOR, Color::Rgb(54, 58, 79)),
        AppMessageRole::Approval => ("!", Color::Yellow, Color::default()),
        AppMessageRole::Kodrik => ("●", Color::White, Color::default()),
        AppMessageRole::Tool(ToolState::Running) => ("○", Color::Yellow, Color::default()),
        AppMessageRole::Tool(ToolState::Success) => ("●", Color::Green, Color::default()),
        AppMessageRole::Tool(ToolState::Failed) => ("●", Color::Red, Color::default()),
    };

    Block::new()
        .style(Style::default().bg(bg))
        .render(area, buf);
    Paragraph::new(format!(" {icon}"))
        .style(Style::default().fg(color).bold())
        .render(Rect::new(area.x, area.y + 1, 3, 1), buf);

    let bottom_padding = u16::from(uses_user_background(message.role));
    let indent = MESSAGE_INDENT;
    paragraph.render(
        Rect::new(
            area.x + indent,
            area.y + 1,
            area.width.saturating_sub(indent),
            area.height.saturating_sub(1 + bottom_padding),
        ),
        buf,
    );
}

pub fn render(app: &mut App, frame: &mut Frame) {
    app.view.plan_area = Rect::default();
    if app.plan.is_none() {
        app.view.plan_expanded = false;
    }
    let area = frame.area();
    let language = app.language;
    if app.remote_grant.is_some() {
        render_remote_grant(app, frame);
        return;
    }
    if let Some(picker) = &app.skill_picker {
        picker.render(frame, language);
        return;
    }
    let has_picker = app.approval.is_some()
        || app.audit_picker.is_some()
        || app.model_picker.is_some()
        || app.language_choice.is_some();
    let question_visible = app.question_visible();
    if let Some(sessions) = &app.sessions {
        app.view
            .prepare(&app.messages, area, 0, &mut app.scroll, true);
        let items = sessions
            .iter()
            .map(|(id, title)| {
                ListItem::new(format!(
                    "{}  · {}",
                    literal_text(title).replace('\n', " "),
                    literal_text(id.as_str()).replace('\n', " ")
                ))
            })
            .collect::<Vec<_>>();
        let mut block = Block::bordered().title(language.pick(
            " Sessions · ↑/↓ select · Enter open · Esc close ",
            " Сеансы · ↑/↓ выбор · Enter открыть · Esc закрыть ",
        ));
        let mut notices = Vec::new();
        if app.sessions_loading {
            notices.push(format!(
                "{} {}",
                FRAMES[app.animation_frame % FRAMES.len()],
                language.pick("Loading sessions…", "Загружаю сеансы…")
            ));
        }
        if let Some(error) = &app.sessions_error {
            notices.push(format!(
                "{} · {}: {}",
                language.pick("Could not load sessions", "Не удалось загрузить сеансы"),
                language.pick("Ctrl+R retry", "Ctrl+R повторить"),
                literal_text(error).replace('\n', " ")
            ));
        } else if app.sessions_more {
            notices.push(
                language
                    .pick("More sessions available", "Есть ещё сеансы")
                    .to_owned(),
            );
        }
        if !notices.is_empty() {
            block = block.title_bottom(format!(" {} ", notices.join(" · ")));
        }
        let mut inner = block.inner(area);
        frame.render_widget(block, area);
        if inner.height > 0 && inner.width > 0 {
            let search = Rect {
                height: super::session_picker::SEARCH_ROWS.min(inner.height),
                ..inner
            };
            let prefix = language.pick("Search: ", "Поиск: ");
            let line = Line::raw(format!("{prefix}{}", literal_text(&app.sessions_query)));
            let width = line.width();
            let scroll = width.saturating_sub(usize::from(search.width - 1));
            frame.render_widget(Paragraph::new(line).scroll((0, scroll as u16)), search);
            frame.set_cursor_position((search.x + (width - scroll) as u16, search.y));
            inner.y += search.height;
            inner.height -= search.height;
        }
        if items.is_empty() {
            frame.render_widget(
                Paragraph::new(if app.sessions_loading {
                    notices[0].as_str()
                } else if app.sessions_error.is_some() {
                    language.pick(
                        "Could not load sessions · Ctrl+R retry",
                        "Не удалось загрузить сеансы · Ctrl+R повторить",
                    )
                } else if !app.sessions_query.trim().is_empty() {
                    language.pick("No matching sessions", "Ничего не найдено")
                } else {
                    language.pick("No saved sessions", "Нет сохранённых сеансов")
                }),
                inner,
            );
        } else {
            frame.render_stateful_widget(
                List::new(items).highlight_symbol("> ").highlight_style(
                    Style::default()
                        .fg(Color::Yellow)
                        .bg(Color::Rgb(54, 58, 79)),
                ),
                inner,
                &mut ListState::default().with_selected(Some(app.session_index)),
            );
        }
        app.view.restore_footer(frame.buffer_mut());
        app.view.finish_frame(frame.buffer_mut(), None);
        return;
    }
    app.input_width = usize::from(area.width.saturating_sub(3).max(1));
    let (input_rows, (cursor_x, cursor_y)) = app.input_layout(app.input_width);
    let input_lines = if question_visible {
        app.question_picker
            .input_lines(app.active_question().unwrap(), area.width)
    } else if let Some(picker) = &app.model_picker {
        (picker.filtered(language).len().min(6) + 3) as u16
    } else if app.audit_picker.is_some() {
        super::approvals::AUDIT_MODES.len() as u16 + 2
    } else if app.language_choice.is_some() {
        2
    } else if has_picker {
        3
    } else if app.navigation.selected.is_some() {
        1
    } else {
        input_rows.len().min(6) as u16
    };
    let files = app.file_suggestions();
    let commands = app.command_suggestions();
    let suggestions = if question_visible {
        None
    } else if let Some((paths, selected)) = files {
        let lines = match paths {
            None => vec![Line::styled(
                language.pick("   Searching project files…", "   Поиск файлов проекта…"),
                Style::default().fg(Color::Gray),
            )],
            Some(paths) if paths.is_empty() => vec![Line::styled(
                language.pick("   No matching files", "   Файлы не найдены"),
                Style::default().fg(Color::Gray),
            )],
            Some(paths) => paths
                .into_iter()
                .enumerate()
                .map(|(index, path)| {
                    Line::styled(
                        format!(
                            " {} {}",
                            if index == selected { ">" } else { " " },
                            literal_text(path)
                        ),
                        Style::default().fg(if index == selected {
                            Color::Yellow
                        } else {
                            Color::White
                        }),
                    )
                })
                .collect(),
        };
        Some((
            lines,
            language.pick(
                "   ↑/↓ · Enter/Tab — insert path · Esc — close",
                "   ↑/↓ · Enter/Tab — вставить путь · Esc — закрыть",
            ),
        ))
    } else if !commands.is_empty() {
        let selected = commands[app.command_index.min(commands.len() - 1)].0;
        let lines = commands
            .iter()
            .map(|(command, description)| {
                Line::styled(
                    format!(
                        " {} {command}  {description}",
                        if *command == selected { ">" } else { " " }
                    ),
                    Style::default().fg(if *command == selected {
                        Color::Yellow
                    } else {
                        Color::White
                    }),
                )
            })
            .collect::<Vec<_>>();
        Some((
            lines,
            language.pick(
                "   ↑/↓ · Enter — run · Tab — complete · Esc — close",
                "   ↑/↓ · Enter — запуск · Tab — дополнить · Esc — закрыть",
            ),
        ))
    } else {
        None
    };
    let command_height = suggestions
        .as_ref()
        .map_or(3, |(lines, _)| lines.len() as u16 + 3);
    let footer_height = VIEWPORT_HEIGHT + input_lines - 1 + command_height - 3;
    let available_plan_height = area.height.saturating_sub(footer_height + 2);
    let summary = app.plan.as_deref().unwrap_or_default();
    let summary = if app.view.plan_expanded {
        summary.split(" · ").take(2).collect::<Vec<_>>().join(" · ")
    } else {
        summary.to_owned()
    };
    let plan = Paragraph::new(summary)
        .style(Style::default().fg(Color::Cyan))
        .wrap(Wrap { trim: false });
    let summary_height = plan
        .line_count(area.width.saturating_sub(3).max(1))
        .min(u16::MAX as usize) as u16;
    let details = Paragraph::new(app.plan_details.as_str()).wrap(Wrap { trim: false });
    let details_height = if app.view.plan_expanded {
        details
            .line_count(area.width.saturating_sub(3).max(1))
            .min(u16::MAX as usize) as u16
    } else {
        0
    };
    let plan_height = if app.plan.is_some() && available_plan_height > 0 {
        summary_height
            .saturating_add(details_height)
            .saturating_add(1)
            .min(available_plan_height)
    } else {
        0
    };
    let history_height = area.height.saturating_sub(footer_height + plan_height);
    // Pending inputs use the same layout as confirmed messages to avoid a jump on acceptance.
    let mut messages = app.display_messages();
    let history_messages = messages.len();
    messages.extend(app.waiting_messages.iter().map(|text| AppMessage {
        role: AppMessageRole::PendingUser,
        content: text.clone(),
    }));
    let history = &messages;
    app.view.preview_sizes.clear();
    if let Some(cell) = app.view.image_cell {
        for (&message, images) in &app.history_images {
            if message >= history_messages {
                continue;
            }
            let sizes = images
                .iter()
                .enumerate()
                .filter_map(|(index, image)| {
                    let (width, height) =
                        super::terminal::preview_size(image, cell, area.width, history_height)?;
                    Some((index, width, height))
                })
                .collect::<Vec<_>>();
            if !sizes.is_empty() {
                app.view.preview_sizes.insert(message, sizes);
            }
        }
    }
    app.view.startup_detail = if let Some(server) = app.remote_server.as_deref() {
        let status = match app.remote_connection {
            Some("connected") => language.pick("Connected", "Подключено"),
            Some("disconnected") => language.pick("Disconnected", "Нет связи"),
            _ => language.pick("Local access detached", "Локальный доступ отключён"),
        };
        format!(
            "{} · {status} · {}",
            language.pick("Remote", "Сервер"),
            literal_text(server)
        )
    } else {
        language.pick("Local", "Локально").into()
    };
    app.view
        .prepare(history, area, history_height, &mut app.scroll, false);
    if let Some(index) = app.navigation.focus.take() {
        app.view.focus_message(index, &mut app.scroll);
    }
    app.view
        .render_history(frame.buffer_mut(), app.navigation.selected);
    let footer = Rect::new(
        area.x,
        area.y + history_height,
        area.width,
        area.height - history_height,
    );
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints(vec![
            Constraint::Length(command_height),
            Constraint::Length(plan_height),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(footer);
    app.view.plan_area = Rect::new(
        layout[1].x,
        layout[1].y,
        layout[1].width,
        layout[1].height.saturating_sub(1),
    );
    if layout[1].height > 1 {
        frame.render_widget(
            Paragraph::new(if app.view.plan_expanded {
                " ▾"
            } else {
                " ≡"
            })
            .style(Style::default().fg(Color::Cyan).bold()),
            Rect::new(layout[1].x, layout[1].y, layout[1].width.min(3), 1),
        );
    }
    frame.render_widget(
        plan,
        Rect::new(
            layout[1].x.saturating_add(3),
            layout[1].y,
            layout[1].width.saturating_sub(3),
            summary_height.min(layout[1].height.saturating_sub(1)),
        ),
    );

    if app.view.plan_expanded {
        frame.render_widget(
            details,
            Rect::new(
                layout[1].x.saturating_add(3),
                layout[1].y.saturating_add(summary_height),
                layout[1].width.saturating_sub(3),
                layout[1]
                    .height
                    .saturating_sub(1)
                    .saturating_sub(summary_height),
            ),
        );
    }
    let layout = [layout[0], layout[2], layout[3]];

    let (input, input_color) = if app.navigation.selected.is_some() {
        (
            vec![Line::raw(language.pick(
                "Press Enter to edit the selected message",
                "Нажмите Enter для редактирования сообщения",
            ))],
            Color::DarkGray,
        )
    } else if app.input.is_empty() {
        (
            vec![Line::raw(language.pick(
                "Ask Kodrik to do anything",
                "Попросите Kodrik о чём угодно",
            ))],
            Color::DarkGray,
        )
    } else {
        (
            input_rows
                .iter()
                .map(|row| Line::raw(&app.input[row.clone()]))
                .collect(),
            USER_TEXT_COLOR,
        )
    };

    let mut working_state = language.pick("Working", "Работаю").to_owned();
    if app.compacting {
        working_state = language
            .pick("Compacting context", "Сжимаю контекст")
            .to_owned();
        if let Some(progress) = &app.compaction_progress {
            let elapsed = (chrono::Utc::now() - progress.started_at)
                .num_seconds()
                .max(0);
            working_state.push_str(&format!(
                " · {}% · {}/{} · {}:{:02}",
                progress.percent(),
                progress.completed_chunks,
                progress.total_chunks,
                elapsed / 60,
                elapsed % 60,
            ));
        }
    }
    if app.scroll == 0 {
        working_state.push_str(language.pick(" · Esc to stop", " · Esc для остановки"));
        if app.navigation.editing.is_none()
            && (!app.input.trim().is_empty() || !app.input_images.is_empty())
        {
            working_state.push_str(language.pick(" · Tab to queue", " · Tab в очередь"));
        }
    }

    let (animation_frame, state, versions) = if question_visible && app.pending_question.is_some() {
        (
            "?",
            language.pick("Waiting for an answer", "Жду ответа"),
            String::new(),
        )
    } else if app.model_picker.is_some() {
        (
            "◇",
            language.pick(
                "Model · type to search · ↑/↓ select · Enter apply · Esc close",
                "Модель · ввод для поиска · ↑/↓ выбор · Enter применить · Esc закрыть",
            ),
            String::new(),
        )
    } else if app.audit_picker.is_some() {
        (
            "◇",
            language.pick(
                "Tool mode · ↑/↓ or j/k select · Enter apply · Esc close",
                "Режим проверок · ↑/↓ или j/k выбор · Enter применить · Esc закрыть",
            ),
            String::new(),
        )
    } else if app.language_choice.is_some() {
        (
            "◇",
            language.pick(
                "Interface language · ↑/↓ select · Enter apply · Esc close",
                "Язык интерфейса · ↑/↓ выбор · Enter применить · Esc закрыть",
            ),
            String::new(),
        )
    } else if app.approval.is_some() {
        (
            "!",
            language.pick(
                "Approve command · ↑/↓ or j/k select · Enter confirm · Esc reject",
                "Подтверждение · ↑/↓ или j/k выбор · Enter подтвердить · Esc отклонить",
            ),
            String::new(),
        )
    } else if app.navigation.selected.is_some() {
        (
            "↶",
            if app.selected_versions().is_some() {
                language.pick(
                    "Message · ↑/↓ j/k · ←/→ h/l versions · Enter edit · Esc close",
                    "Сообщение · ↑/↓ j/k · ←/→ h/l версии · Enter изменить · Esc закрыть",
                )
            } else {
                language.pick(
                    "Message · ↑/↓ or j/k select · Enter edit · Esc close",
                    "Сообщение · ↑/↓ или j/k выбор · Enter изменить · Esc закрыть",
                )
            },
            app.selected_versions()
                .map_or_else(String::new, |versions| {
                    format!(" · {}/{}", versions.current + 1, versions.ids.len())
                }),
        )
    } else if app.navigation.editing.is_some() {
        (
            "✎",
            language.pick(
                "Editing message · Enter create branch · Esc cancel",
                "Редактирование · Enter создать ветвь · Esc отменить",
            ),
            String::new(),
        )
    } else {
        match &app.status {
            Status::Ready => ("○", language.pick("Ready", "Готов"), String::new()),
            Status::Recovering => (
                FRAMES[app.animation_frame % FRAMES.len()],
                if app.scroll > 0 {
                    language.pick("Recovering session", "Восстанавливаю сеанс")
                } else {
                    language.pick(
                        "Recovering session · Esc to stop",
                        "Восстанавливаю сеанс · Esc для остановки",
                    )
                },
                String::new(),
            ),
            Status::Stopping => (
                FRAMES[app.animation_frame % FRAMES.len()],
                language.pick("Stopping", "Остановка"),
                String::new(),
            ),
            Status::Stopped => ("■", language.pick("Stopped", "Остановлено"), String::new()),
            Status::Working => (
                FRAMES[app.animation_frame % FRAMES.len()],
                working_state.as_str(),
                String::new(),
            ),
            Status::Done => ("✓", language.pick("Done", "Готово"), String::new()),
            Status::Error => ("✗", language.pick("Error", "Ошибка"), String::new()),
        }
    };

    let elapsed = app
        .task_started_at
        .filter(|_| {
            !question_visible
                && !app.compacting
                && (app.task_finished_at.is_some()
                    || matches!(
                        app.status,
                        Status::Working | Status::Recovering | Status::Stopping
                    ))
        })
        .map_or_else(String::new, |start| {
            let seconds = (app.task_finished_at.unwrap_or_else(chrono::Utc::now) - start)
                .num_seconds()
                .max(0);
            format!(" · {}:{:02}", seconds / 60, seconds % 60)
        });
    let context_warning = !app.compacting
        && app
            .context_tokens
            .zip(app.context_compaction_threshold)
            .is_some_and(|(tokens, threshold)| {
                threshold > 0 && tokens >= threshold - threshold / 10
            });
    let questions = if app.async_questions.is_empty() {
        String::new()
    } else {
        format!(
            " · {}: {} (F4)",
            language.pick("Questions", "Вопросы"),
            app.async_questions.len()
        )
    };
    let background = if app.background_jobs == 0 {
        String::new()
    } else {
        format!(
            " · {}: {}",
            language.pick("Background", "В фоне"),
            app.background_jobs
        )
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::raw(format!(" {animation_frame} {state}")),
            Span::styled(
                format!(
                    "{versions}{elapsed}{background}{questions}{}{}{}{}",
                    if !question_visible && app.can_show_recall_hint() {
                        language.pick(" · Ctrl+U to recall", " · Ctrl+U вернуть из очереди")
                    } else {
                        ""
                    },
                    if question_visible || app.input_images.is_empty() {
                        String::new()
                    } else {
                        format!(" · Images: {} · Ctrl+C clear", app.input_images.len())
                    },
                    if app.scroll > 0
                        && !has_picker
                        && !question_visible
                        && app.navigation.selected.is_none()
                        && app.navigation.editing.is_none()
                    {
                        language.pick(" · Esc to latest", " · Esc в конец")
                    } else {
                        ""
                    },
                    if context_warning {
                        language.pick(" · Context nearing compaction", " · Скоро сжатие контекста")
                    } else {
                        ""
                    },
                ),
                Style::default().fg(if app.selected_versions().is_some() {
                    Color::Cyan
                } else {
                    Color::Gray
                }),
            ),
        ]))
        .style(Style::default().fg(Color::Gray)),
        Rect::new(layout[0].x, layout[0].y + 1, layout[0].width, 1),
    );

    if let Some((mut lines, hint)) = suggestions {
        lines.insert(0, Line::default());
        lines.push(Line::styled(hint, Style::default().fg(Color::Gray)));
        let height = (lines.len() as u16).min(layout[0].height.saturating_sub(1));
        frame.render_widget(Clear, layout[0]);
        frame.render_widget(
            Paragraph::new(lines).style(Style::default().bg(Color::Rgb(54, 58, 79))),
            Rect::new(
                layout[0].x,
                layout[0].bottom().saturating_sub(height),
                layout[0].width,
                height,
            ),
        );
    }

    if !has_picker && !question_visible {
        frame.render_widget(
            Paragraph::new(vec![
                Line::default(),
                Line::styled(" > ", Style::default().fg(Color::White).bold()),
            ])
            .style(Style::default().bg(Color::Rgb(54, 58, 79))),
            layout[1],
        );
    }

    let input_area = Rect::new(
        layout[1].x.saturating_add(3),
        layout[1].y.saturating_add(1),
        layout[1].width.saturating_sub(3),
        layout[1].height.saturating_sub(2),
    );
    let cursor_x = cursor_x.min(u16::MAX as usize) as u16;
    let cursor_y = cursor_y.min(u16::MAX as usize) as u16;
    let scroll_y = cursor_y.saturating_sub(input_area.height.saturating_sub(1));
    if question_visible {
        let question = app.active_question().unwrap().clone();
        let position = app.async_question_position();
        app.question_picker.render(
            &question,
            language,
            app.pending_question.is_some(),
            position,
            frame,
            layout[1],
        );
    } else if has_picker {
        frame.render_widget(
            Block::new().style(Style::default().bg(PICKER_BACKGROUND)),
            layout[1],
        );
        if let Some(picker) = &app.model_picker {
            frame.render_widget(
                Paragraph::new(format!(
                    "{}: {}",
                    language.pick("Model search", "Поиск модели"),
                    picker.query
                ))
                .style(Style::default().fg(Color::White).bold()),
                Rect::new(
                    layout[1].x.saturating_add(1),
                    layout[1].y.saturating_add(1),
                    layout[1].width.saturating_sub(1),
                    1,
                ),
            );
        }
        if app.audit_picker.is_some() {
            frame.render_widget(
                Paragraph::new(language.pick("Command review mode", "Режим проверки команд"))
                    .style(Style::default().fg(Color::White).bold()),
                Rect::new(
                    layout[1].x.saturating_add(1),
                    layout[1].y.saturating_add(1),
                    layout[1].width.saturating_sub(1),
                    1,
                ),
            );
        }
        let selection_style = Style::default().fg(Color::Yellow).bold();
        let (items, selected, highlight_style) = if let Some(picker) = &app.model_picker {
            (
                picker
                    .filtered(language)
                    .into_iter()
                    .map(|id| ListItem::new(literal_text(&picker.label(id, language))))
                    .collect::<Vec<_>>(),
                Some(picker.choice),
                selection_style,
            )
        } else if let Some(picker) = &app.audit_picker {
            let label_width = super::approvals::AUDIT_MODES
                .iter()
                .map(|mode| Span::raw(mode.label(language)).width())
                .max()
                .unwrap_or(0);
            let items = super::approvals::AUDIT_MODES
                .iter()
                .enumerate()
                .map(|(index, mode)| {
                    let description = match mode {
                        CommandAuditMode::Trusted => language.pick(
                            "Run tool calls without review",
                            "Выполнять действия без проверок",
                        ),
                        CommandAuditMode::Review => language.pick(
                            "Safe task reads/edits; ask for secrets or risks",
                            "Чтение и правки по задаче; секреты и риски — с запросом",
                        ),
                        CommandAuditMode::Ask => {
                            language.pick("Approve every tool call", "Подтверждать каждое действие")
                        }
                        CommandAuditMode::ReadOnly => language.pick(
                            "Safe reads only; switch modes to write",
                            "Только безопасное чтение; для записи смените режим",
                        ),
                    };
                    ListItem::new(Line::from(vec![
                        Span::styled(
                            format!("{:<label_width$}  ", mode.label(language)),
                            if index == picker.choice {
                                selection_style
                            } else {
                                Style::default().fg(Color::White)
                            },
                        ),
                        Span::styled(description, Style::default().fg(Color::Gray).dim()),
                    ]))
                })
                .collect::<Vec<_>>();
            (items, Some(picker.choice), Style::default())
        } else if let Some(choice) = app.language_choice {
            (
                ["English", "Русский"]
                    .into_iter()
                    .map(ListItem::new)
                    .collect(),
                Some(choice),
                selection_style,
            )
        } else {
            (
                [
                    language.pick("Allow once", "Разрешить один раз"),
                    language.pick("Reject", "Отклонить"),
                    language.pick(
                        "Allow all for this session",
                        "Разрешить всё для этого сеанса",
                    ),
                ]
                .into_iter()
                .map(ListItem::new)
                .collect(),
                app.approval_choice,
                selection_style,
            )
        };
        frame.render_stateful_widget(
            List::new(items)
                .highlight_symbol(Span::styled("> ", selection_style))
                .highlight_style(highlight_style),
            Rect::new(
                layout[1].x.saturating_add(1),
                layout[1].y.saturating_add(
                    if app.audit_picker.is_some() || app.model_picker.is_some() {
                        3
                    } else {
                        1
                    },
                ),
                layout[1].width.saturating_sub(1),
                layout[1].height.saturating_sub(
                    if app.audit_picker.is_some() || app.model_picker.is_some() {
                        4
                    } else {
                        2
                    },
                ),
            ),
            &mut ListState::default().with_selected(selected),
        );
    } else {
        frame.render_widget(
            Paragraph::new(input)
                .style(Style::default().fg(input_color))
                .scroll((scroll_y, 0)),
            input_area,
        );
    }

    let footer = Rect::new(
        layout[2].x.saturating_add(1),
        layout[2].y,
        layout[2].width.saturating_sub(1),
        layout[2].height,
    );
    render_footer(app, frame, footer);

    app.view.restore_footer(frame.buffer_mut());
    app.view.finish_frame(
        frame.buffer_mut(),
        (!has_picker && !question_visible && app.navigation.selected.is_none()).then_some(
            super::view::InputRows {
                text: &app.input,
                rows: &input_rows,
                area: input_area,
                scroll: scroll_y as usize,
            },
        ),
    );

    if !has_picker
        && !question_visible
        && app.navigation.selected.is_none()
        && input_area.width > 0
        && input_area.height > 0
    {
        frame.set_cursor_position((
            input_area.x + cursor_x.min(input_area.width - 1),
            input_area.y + cursor_y.saturating_sub(scroll_y),
        ));
    }
}

pub(super) fn literal_text(text: &str) -> String {
    text.chars()
        .flat_map(|ch| {
            if matches!(ch, '\n' | '\'' | '"' | '\\') {
                ch.to_string()
            } else {
                ch.escape_debug().to_string()
            }
            .chars()
            .collect::<Vec<_>>()
        })
        .collect()
}

fn render_remote_grant(app: &mut App, frame: &mut Frame) {
    let area = frame.area();
    app.view.clear_selection();
    app.view
        .prepare(&app.messages, area, 0, &mut app.scroll, true);
    let layout = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(4),
        Constraint::Length(1),
    ])
    .split(area);
    frame.render_widget(
        Paragraph::new(app.language.pick(
            " Local environment access · confirmation required",
            " Доступ к локальному окружению · требуется подтверждение",
        ))
        .style(Style::default().fg(Color::Yellow).bold()),
        layout[0],
    );
    let grant = app.remote_grant.as_ref().unwrap();
    let details =
        Paragraph::new(literal_text(&grant.details)).wrap(ratatui::widgets::Wrap { trim: false });
    let max_scroll = details
        .line_count(layout[1].width.max(1))
        .saturating_sub(usize::from(layout[1].height));
    app.remote_grant_scroll = app
        .remote_grant_scroll
        .min(max_scroll)
        .min(u16::MAX as usize);
    frame.render_widget(
        details.scroll((app.remote_grant_scroll as u16, 0)),
        layout[1],
    );
    frame.render_widget(
        Paragraph::new(app.language.pick(
            " ↑/↓ or j/k select · Enter confirm · Esc reject · PgUp/PgDn scroll",
            " ↑/↓ или j/k выбор · Enter подтвердить · Esc отказ · PgUp/PgDn текст",
        ))
        .style(Style::default().fg(Color::DarkGray)),
        layout[2],
    );
    let selection_style = Style::default().fg(Color::Yellow).bold();
    frame.render_widget(
        Block::new().style(Style::default().bg(Color::Rgb(54, 58, 79))),
        layout[3],
    );
    frame.render_stateful_widget(
        List::new([
            ListItem::new(app.language.pick("Allow", "Разрешить")),
            ListItem::new(app.language.pick("Reject", "Отклонить")),
        ])
        .highlight_symbol(Span::styled("> ", selection_style))
        .highlight_style(selection_style),
        Rect::new(
            layout[3].x.saturating_add(1),
            layout[3].y.saturating_add(1),
            layout[3].width.saturating_sub(1),
            layout[3].height.saturating_sub(2),
        ),
        &mut ListState::default().with_selected(Some(grant.choice.min(1))),
    );
    render_footer(
        app,
        frame,
        Rect::new(
            layout[4].x.saturating_add(1),
            layout[4].y,
            layout[4].width.saturating_sub(1),
            layout[4].height,
        ),
    );
    app.view.finish_frame(frame.buffer_mut(), None);
}

fn format_session_cost((usd, partial): (f64, bool)) -> String {
    let bound = if partial { "≥" } else { "" };
    if usd > 0.0 && usd < 0.000001 {
        return if partial { "≥$0.00" } else { "<$0.000001" }.into();
    }
    let value = format!("{usd:.6}");
    let (whole, fraction) = value.split_once('.').unwrap_or((&value, "00"));
    let significant = fraction.trim_end_matches('0');
    let cents = if significant.len() < 2 {
        &fraction[..2]
    } else {
        significant
    };
    format!("{bound}${whole}.{cents}")
}

fn render_footer(app: &App, frame: &mut Frame, footer: Rect) {
    let language = app.language;
    let (mode_icon, mode_color) = match app.audit_mode {
        CommandAuditMode::Trusted => ("◈", Color::Yellow),
        CommandAuditMode::Review => ("◇", Color::Cyan),
        CommandAuditMode::Ask => ("◆", Color::Green),
        CommandAuditMode::ReadOnly => ("▪", Color::Blue),
    };
    let mut audit = format!("{mode_icon} {}", app.audit_mode.label(language));
    let connection = match app.remote_connection {
        None | Some("connected") => "",
        Some("disconnected") => language.pick("disconnected", "нет связи"),
        Some("detached") => language.pick("detached", "отключено"),
        Some(other) => other,
    };
    let mut parts = Vec::new();
    if !connection.is_empty() {
        parts.push(Span::styled(format!(" · {connection}"), Color::Yellow));
    }
    let width = usize::from(footer.width);
    let mut left_width =
        Span::raw(audit.as_str()).width() + parts.iter().map(Span::width).sum::<usize>();
    if left_width > width {
        audit = mode_icon.into();
        left_width = 1 + parts.iter().map(Span::width).sum::<usize>();
    }
    let notice = app
        .copy_notice
        .as_ref()
        .map(|(text, _)| text.as_str())
        .filter(|text| left_width + 1 + Span::raw(*text).width() <= width);
    let left_limit = width - notice.map_or(0, |text| 1 + Span::raw(text).width());
    let model = app.model.strip_prefix("openai:").unwrap_or(&app.model);
    let context = app
        .context_tokens
        .zip(app.context_limit.filter(|limit| *limit > 0))
        .map(|(tokens, limit)| {
            let percent = (tokens as f64 / limit as f64 * 100.0).round();
            let count = if tokens < 1_000 {
                tokens.to_string()
            } else {
                format!("{:.0}K", tokens as f64 / 1_000.0)
            };
            format!("{count} · {percent:.0}%")
        });
    for text in [
        app.wakeup_countdown.clone(),
        (!model.is_empty()).then(|| literal_text(model)),
        context,
        app.remote_environment
            .as_deref()
            .filter(|name| !name.is_empty())
            .map(literal_text),
        app.session_cost.map(format_session_cost),
    ]
    .into_iter()
    .flatten()
    {
        let part = Span::styled(format!(" · {text}"), Color::Yellow);
        if left_width + part.width() <= left_limit {
            left_width += part.width();
            parts.push(part);
        }
    }
    parts.insert(0, Span::styled(audit, mode_color));
    frame.render_widget(Paragraph::new(Line::from(parts)), footer);
    if let Some(notice) = notice {
        let notice_width = Span::raw(notice).width() as u16;
        frame.render_widget(
            Paragraph::new(notice).style(Style::default().fg(Color::Gray)),
            Rect::new(
                footer.right() - notice_width,
                footer.y,
                notice_width,
                footer.height,
            ),
        );
    }
}

pub(super) fn tool_command_lines(message: &AppMessage) -> std::ops::Range<usize> {
    let mut lines = message.content.lines();
    lines.next();
    if !lines.next().is_some_and(|line| line.starts_with("$ ")) {
        return 0..0;
    }
    1..2 + lines
        .take_while(|line| {
            !line.starts_with("│ ")
                && !super::transcript::is_hidden_line_hint(line)
                && !line.starts_with("  stdout │ ")
                && !line.starts_with("  stderr │ ")
        })
        .count()
}

pub(super) const COMMAND_COLOR: Color = Color::Rgb(140, 180, 220);

// Shared by buffered short messages and unbounded semantic transcript rows.
pub(super) fn tool_line(
    message: &AppMessage,
    index: usize,
    line: &str,
    command_line: bool,
) -> Line<'static> {
    let neutral = Style::default().fg(Color::Gray);
    let dim = neutral.dim();
    if index == 0 {
        let (header, status) = line.rsplit_once(" — ").unwrap_or((line, ""));
        let (tool, metadata) = header.split_once(" — ").unwrap_or((header, ""));
        let (name, device) = tool.split_once(" · ").unwrap_or((tool, ""));
        let mut spans = vec![Span::styled(name.to_owned(), Style::default().bold())];
        if !device.is_empty() {
            spans.push(Span::styled(format!(" · {device}"), dim));
        }
        if !metadata.is_empty() {
            spans.push(Span::styled(format!(" — {metadata}"), dim));
        }
        if !status.is_empty() {
            let color = match message.role {
                AppMessageRole::Tool(ToolState::Failed) => Color::Red,
                AppMessageRole::Tool(ToolState::Running) => Color::Yellow,
                _ => Color::Green,
            };
            spans.push(Span::styled(
                format!(" — {status}"),
                Style::default().fg(color),
            ));
        }
        return Line::from(spans);
    }
    if command_line {
        return Line::from(Span::styled(
            line.to_owned(),
            Style::default().fg(COMMAND_COLOR),
        ));
    }
    if super::transcript::is_hidden_line_hint(line) {
        return Line::from(Span::styled(line.to_owned(), dim));
    }
    if matches!(line, "stdout:" | "stderr:") {
        return Line::from(Span::styled(
            line.to_owned(),
            if line == "stderr:" {
                Style::default().fg(Color::Yellow)
            } else {
                dim
            },
        ));
    }
    let mut message_lines = message.content.lines();
    let is_patch = message_lines
        .next()
        .is_some_and(|header| super::tool_call_name(header) == "apply_patch");
    if is_patch {
        let (prefix, body) = line
            .strip_prefix("│ ")
            .map_or(("", line), |body| ("│ ", body));
        let style = match body.as_bytes().first() {
            Some(b'+') if !prefix.is_empty() || message_lines.next() == Some("*** Begin Patch") => {
                Some(Style::default().fg(Color::Rgb(105, 160, 115)))
            }
            Some(b'-') => Some(Style::default().fg(Color::Rgb(180, 110, 110))),
            Some(b'@') => Some(dim),
            Some(b'*') => Some(neutral.bold()),
            _ => None,
        };
        if let Some(style) = style {
            return Line::from(vec![
                Span::styled(prefix, dim),
                Span::styled(body.to_owned(), style),
            ]);
        }
        if let Some((path, counts)) = body.rsplit_once("  +")
            && let Some((added, removed)) = counts.split_once(" -")
            && !added.is_empty()
            && added.bytes().all(|b| b.is_ascii_digit())
            && !removed.is_empty()
            && removed.bytes().all(|b| b.is_ascii_digit())
        {
            return Line::from(vec![
                Span::styled(prefix, dim),
                Span::styled(format!("{path}  "), neutral),
                Span::styled(
                    format!("+{added}"),
                    Style::default().fg(Color::Rgb(105, 160, 115)),
                ),
                Span::styled(
                    format!(" -{removed}"),
                    Style::default().fg(Color::Rgb(180, 110, 110)),
                ),
            ]);
        }
    }
    if let Some(body) = line.strip_prefix("│ ") {
        return Line::from(vec![
            Span::styled("│ ", dim),
            Span::styled(body.to_owned(), neutral),
        ]);
    }
    if let Some((label, body)) = line.split_once(" │ ") {
        return Line::from(vec![
            Span::styled(
                label.to_owned(),
                if label.trim() == "stderr" {
                    Style::default().fg(Color::Yellow)
                } else {
                    dim
                },
            ),
            Span::styled(" │ ", dim),
            Span::styled(body.to_owned(), neutral),
        ]);
    }
    Line::from(Span::styled(line.to_owned(), neutral))
}

pub(super) fn question_reply_text(message: &AppMessage, width: u16) -> Text<'static> {
    let source = message.content.replace('\t', "    ");
    let (quote, answer) = source.split_once("\n\n").unwrap_or(("", &source));
    let rows = |line: &str, prefix_width| {
        let available = usize::from(width.saturating_sub(MESSAGE_INDENT + prefix_width).max(1));
        let line = Line::raw(literal_text(line));
        let graphemes = line.styled_graphemes(Style::default()).collect::<Vec<_>>();
        super::wrap::rows(&graphemes, available, available)
            .map(|range| {
                graphemes[range]
                    .iter()
                    .map(|g| g.symbol)
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
    };
    let separator = (!quote.is_empty()).then(Line::default);
    let quote = quote
        .lines()
        .flat_map(|line| rows(line.strip_prefix("> ").unwrap_or(line), 2))
        .enumerate()
        .map(|(index, line)| {
            let marker = if index == 0 { "> " } else { "  " };
            Line::styled(format!("{marker}{line}"), Style::default().fg(Color::Gray))
        });
    let answer = answer.split('\n').map(|line| Line::raw(literal_text(line)));
    Text::from(quote.chain(separator).chain(answer).collect::<Vec<_>>())
}

pub fn message_text(message: &AppMessage) -> Text<'static> {
    let source = message.content.replace('\t', "    ");
    let source = if matches!(message.role, AppMessageRole::Tool(_)) {
        source
            .chars()
            .filter(|c| !c.is_control() || *c == '\n')
            .collect::<String>()
    } else {
        source
    };
    if matches!(message.role, AppMessageRole::Tool(_)) {
        let command_lines = tool_command_lines(message);
        Text::from(
            source
                .lines()
                .enumerate()
                .map(|(index, line)| {
                    tool_line(message, index, line, command_lines.contains(&index))
                })
                .collect::<Vec<_>>(),
        )
    } else if matches!(message.role, AppMessageRole::Approval) {
        let mut context = false;
        Text::from(
            source
                .lines()
                .enumerate()
                .map(|(index, line)| {
                    context |= index > 2 && matches!(line, "Context:" | "Контекст:");
                    let style = if index == 0 {
                        Style::default().fg(Color::Yellow).bold()
                    } else if context {
                        Style::default().fg(Color::Gray).dim()
                    } else if index == 2 || matches!(line, "Exact invocation:" | "Точный вызов:")
                    {
                        Style::default().fg(Color::White).bold()
                    } else if line.starts_with("  ") {
                        Style::default().fg(Color::White)
                    } else {
                        Style::default().fg(Color::Gray)
                    };
                    Line::styled(line.to_owned(), style)
                })
                .collect::<Vec<_>>(),
        )
    } else {
        super::markdown::render(
            &source,
            matches!(
                message.role,
                AppMessageRole::User | AppMessageRole::PendingUser
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn pending_question_offers_a_custom_answer_without_slash_commands() {
        let mut app = App::default();
        app.language = crate::i18n::Language::En;
        app.background_jobs = 1;
        app.pending_question = Some(crate::agent::tools::ask_user::VisibleQuestion {
            id: uuid::Uuid::new_v4(),
            prompt: "Choose a direction".into(),
            options: vec!["North".into(), "South".into()],
        });
        let mut terminal = Terminal::new(TestBackend::new(80, 16)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let text = screen_lines(&terminal).collect::<Vec<_>>().join("\n");
        assert!(text.contains("Your own answer"), "{text}");
        assert!(
            text.contains("Waiting for an answer · Background: 1"),
            "{text}"
        );
        assert!(!text.contains("/answer"), "{text}");
    }

    #[test]
    fn answered_question_uses_user_background_and_only_marks_the_question() {
        let mut app = App::default();
        app.messages.push(AppMessage {
            role: AppMessageRole::QuestionReply,
            content: "> Choose a direction\n\nSouth".into(),
        });
        let mut terminal = Terminal::new(TestBackend::new(80, 16)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let lines = screen_lines(&terminal).collect::<Vec<_>>();
        let quote = lines
            .iter()
            .position(|line| line.starts_with(" ? > Choose a direction"))
            .unwrap_or_else(|| panic!("{lines:?}"));
        assert!(lines[quote + 1].trim().is_empty());
        assert_eq!(lines[quote + 2].trim_end(), "   South");
        let buffer = terminal.backend().buffer();
        let user_background = Color::Rgb(54, 58, 79);
        assert_eq!(buffer[(0, quote as u16)].bg, user_background);
        assert_eq!(buffer[(0, quote as u16 + 1)].bg, user_background);
        assert_eq!(buffer[(0, quote as u16 + 2)].bg, user_background);
    }

    #[test]
    fn wrapped_question_reply_indents_continuations_without_repeating_the_marker() {
        let mut app = App::default();
        app.messages.push(AppMessage {
            role: AppMessageRole::QuestionReply,
            content: "> Choose a direction for the next part of this test.\n\nSouth, then east and back to the start.".into(),
        });
        let mut terminal = Terminal::new(TestBackend::new(32, 16)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let lines = screen_lines(&terminal).collect::<Vec<_>>();
        let quote = lines
            .iter()
            .position(|line| line.starts_with(" ? > Choose"))
            .unwrap();
        assert!(
            lines[quote + 1].starts_with("     ") && !lines[quote + 1].trim().is_empty(),
            "{lines:?}"
        );
        assert!(lines[quote + 2].trim().is_empty(), "{lines:?}");
        assert!(lines[quote + 3].starts_with("   South"), "{lines:?}");
        assert!(lines[quote + 4].starts_with("   the start."), "{lines:?}");
    }

    #[test]
    fn narrow_question_list_wraps_the_prompt_and_shows_the_selected_custom_option() {
        use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
        let mut app = App {
            language: crate::i18n::Language::En,
            ..App::default()
        };
        app.set_pending_question(Some(crate::agent::tools::ask_user::VisibleQuestion {
            id: uuid::Uuid::new_v4(),
            prompt: "Choose a direction for the next part of this test.".into(),
            options: ["North", "South", "East", "West", "Up", "Down"]
                .map(str::to_owned)
                .into(),
        }));
        app.question_event(&Event::Key(KeyEvent::new(
            KeyCode::Char('k'),
            KeyModifiers::NONE,
        )));
        let mut terminal = Terminal::new(TestBackend::new(32, 12)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let lines = screen_lines(&terminal).collect::<Vec<_>>().join("\n");
        assert!(lines.contains("part of this test."), "{lines}");
        assert!(lines.contains("> Your own answer…"), "{lines}");
    }

    #[test]
    fn forms_leave_a_blank_row_between_header_and_choices() {
        let mut app = App::default();
        app.language = crate::i18n::Language::En;
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        app.model_picker = Some(super::super::models::ModelPicker::new(
            vec!["test-model".into()],
            None,
        ));
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let lines = screen_lines(&terminal).collect::<Vec<_>>();
        let title = lines
            .iter()
            .position(|line| line.contains("Model search:"))
            .unwrap();
        assert!(lines[title + 1].trim().is_empty());
        assert!(!lines[title + 2].trim().is_empty());
        app.model_picker = None;
        app.set_pending_question(Some(crate::agent::tools::ask_user::VisibleQuestion {
            id: uuid::Uuid::new_v4(),
            prompt: "Choose a direction".into(),
            options: vec!["North".into(), "South".into()],
        }));
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let lines = screen_lines(&terminal).collect::<Vec<_>>();
        let title = lines
            .iter()
            .position(|line| line.contains("Choose a direction"))
            .unwrap();
        assert!(lines[title + 1].trim().is_empty());
        assert!(lines[title + 2].contains("North"));
    }

    fn screen_lines(terminal: &Terminal<TestBackend>) -> impl Iterator<Item = String> + '_ {
        let buffer = terminal.backend().buffer();
        buffer
            .content
            .chunks(usize::from(buffer.area.width))
            .map(|row| row.iter().map(|cell| cell.symbol()).collect())
    }

    #[test]
    fn file_search_renders_matches_next_to_the_draft() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let mut app = App::default();
        app.enable_file_search_from(vec!["docs/remote-tui.md".into(), "src/remote.rs".into()]);
        app.insert_input("See @remote");
        app.update(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        let mut terminal = Terminal::new(TestBackend::new(80, 16)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let screen = screen_lines(&terminal).collect::<Vec<_>>().join("\n");
        assert!(screen.contains("docs/remote-tui.md"), "{screen}");
        assert!(screen.contains("> src/remote.rs"), "{screen}");
        assert!(screen.contains("See @remote"), "{screen}");

        app.update(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(!screen_lines(&terminal).any(|line| line.contains("src/remote.rs")));
        assert!(screen_lines(&terminal).any(|line| line.contains("See @remote")));
    }

    #[test]
    fn update_notice_expires_in_local_and_remote_tui() {
        for connection in [None, Some("connected")] {
            let mut app = App {
                remote_connection: connection,
                model: "test-model".into(),
                ..Default::default()
            };
            let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
            let row = |terminal: &Terminal<TestBackend>| screen_lines(terminal).last().unwrap();
            super::super::update::notify(&mut app, "v1.2.3");
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            assert!(row(&terminal).ends_with("Update available: v1.2.3"));
            assert!(row(&terminal).contains("test-model"));
            assert!(
                app.expire_copy_notice(
                    std::time::Instant::now() + std::time::Duration::from_secs(4)
                )
            );
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            assert!(!row(&terminal).contains("v1.2.3"));
        }
    }

    #[test]
    fn status_warns_near_known_compaction_threshold_without_a_permanent_shortcut() {
        let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
        let mut app = App::default();
        for (tokens, threshold, compacting, warning) in [
            (9_000, None, false, false),
            (9_000, Some(0), false, false),
            (8_999, Some(10_000), false, false),
            (9_000, Some(10_000), false, true),
            (9_000, Some(10_000), true, false),
            (2_000, Some(10_000), false, false),
        ] {
            app.context_tokens = Some(tokens);
            app.context_compaction_threshold = threshold;
            app.compacting = compacting;
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let screen = screen_lines(&terminal).collect::<Vec<_>>().join("\n");
            assert_eq!(
                screen.contains("Context nearing compaction"),
                warning,
                "{screen}"
            );
            assert!(!screen.contains("Ctrl+T"), "{screen}");
        }
    }

    #[test]
    fn bilingual_remote_footer_labels_preserve_protocol_state() {
        for (language, labels) in [
            (
                crate::i18n::Language::En,
                ["connected", "disconnected", "detached"],
            ),
            (
                crate::i18n::Language::Ru,
                ["подключено", "нет связи", "отключено"],
            ),
        ] {
            for (state, label) in ["connected", "disconnected", "detached"]
                .into_iter()
                .zip(labels)
            {
                let mut app = App {
                    language,
                    remote_connection: Some(state),
                    ..Default::default()
                };
                let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
                terminal.draw(|frame| render(&mut app, frame)).unwrap();
                let row = (0..100)
                    .map(|x| terminal.backend().buffer()[(x, 23)].symbol())
                    .collect::<String>();
                assert_eq!(row.contains(label), state != "connected", "{row}");
                assert_eq!(app.remote_connection, Some(state));
            }
        }
    }

    #[test]
    fn consuming_submitted_message_keeps_history_layout_and_style() {
        for (width, text) in [
            (80, "unique newly submitted question"),
            (
                26,
                "First line\nSecond line with enough words to wrap across several rows",
            ),
        ] {
            let mut app = App::default();
            app.push_kodrik_message("Earlier answer".into());
            app.insert_input(text);
            app.update(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Enter,
                crossterm::event::KeyModifiers::NONE,
            ));
            let mut terminal = Terminal::new(TestBackend::new(width, 30)).unwrap();
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let mut before = terminal.backend().buffer().clone();
            let marker = before
                .content
                .iter()
                .position(|cell| cell.symbol() == "◷")
                .expect("pending message has a waiting icon");
            before.content[marker].set_symbol(">");
            let cursor = terminal.get_cursor_position().unwrap();
            assert!(app.consume_pending_inputs());
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            assert_eq!(terminal.backend().buffer(), &before);
            assert_eq!(terminal.get_cursor_position().unwrap(), cursor);
        }
    }

    #[test]
    fn submitted_user_is_shown_once_while_waiting_for_assistant() {
        let mut app = App::default();
        app.insert_input("unique newly submitted question");
        let submitted = app
            .update(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Enter,
                crossterm::event::KeyModifiers::NONE,
            ))
            .unwrap();
        assert_eq!(submitted, "unique newly submitted question");
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert_eq!(text.matches("unique newly submitted question").count(), 1);
    }

    #[test]
    fn long_plan_renders_every_word_without_clipping() {
        let mut app = App::default();
        app.update_plan(crate::agent::tools::TaskPlan::parse(serde_json::json!({
            "plan": [{"step": "Inspect the implementation carefully before changing behavior", "status": "in_progress"}]
        })).unwrap());
        let mut terminal = Terminal::new(TestBackend::new(26, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let rows = (0..24)
            .map(|y| (3..26).map(|x| buffer[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>();
        for word in [
            "Inspect",
            "the",
            "implementation",
            "carefully",
            "before",
            "changing",
            "behavior",
        ] {
            assert!(
                rows.iter()
                    .any(|row| row.split_whitespace().any(|part| part == word)),
                "missing or split word {word}: {rows:?}"
            );
        }
        assert!(rows.iter().any(|row| row.contains("Ready")));
    }

    #[test]
    fn queued_user_message_wraps_every_word_without_clipping() {
        let mut app = App::default();
        app.waiting_messages
            .push("alpha bravo charlie delta echo foxtrot golf hotel india juliet".into());
        let mut terminal = Terminal::new(TestBackend::new(20, 30)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let rows = (0..30)
            .map(|y| (0..20).map(|x| buffer[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>();
        for word in [
            "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india",
            "juliet",
        ] {
            assert!(
                rows.iter()
                    .any(|row| row.split_whitespace().any(|part| part == word)),
                "missing or split word {word}: {rows:?}"
            );
        }
    }

    #[test]
    fn user_and_assistant_messages_wrap_words_and_keep_the_last_line() {
        for role in [AppMessageRole::User, AppMessageRole::Kodrik] {
            let message = AppMessage {
                role,
                content: "alpha bravo charlie delta echo foxtrot golf hotel india juliet".into(),
            };
            let paragraph =
                Paragraph::new(message_text(&message)).wrap(ratatui::widgets::Wrap { trim: false });
            let height = message_height(&message, &paragraph, 20);
            let mut buffer = Buffer::empty(Rect::new(0, 0, 20, height));
            render_message(&message, &paragraph, &mut buffer);
            let rows = (0..height)
                .map(|y| (3..20).map(|x| buffer[(x, y)].symbol()).collect::<String>())
                .collect::<Vec<_>>();
            assert_eq!(
                rows.iter()
                    .flat_map(|row| row.split_whitespace())
                    .collect::<Vec<_>>(),
                [
                    "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel",
                    "india", "juliet"
                ]
            );
        }
    }

    #[test]
    fn generic_tool_result_uses_shell_row_colors_and_expands_inline() {
        use crate::agent::AgentEvent;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        use ratatui::style::Modifier;

        let mut app = App::default();
        super::super::show_progress(
            &mut app,
            AgentEvent::ToolStarted {
                call_id: "generic".into(),
                name: "example_tool".into(),
                arguments: serde_json::json!({}),
            },
        );
        super::super::show_progress(
            &mut app,
            AgentEvent::ToolFinished {
                call_id: "generic".into(),
                failed: false,
                output: serde_json::json!("first line\nsecond\nthird\nfourth\nlast line"),
            },
        );
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        for expanded in [false, true, false] {
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let buffer = terminal.backend().buffer();
            let find = |text: &str| {
                (0..24).find(|&y| {
                    (3..80)
                        .map(|x| buffer[(x, y)].symbol())
                        .collect::<String>()
                        .starts_with(text)
                })
            };
            let y = find("│ first line").unwrap();
            assert_eq!(buffer[(1, y - 1)].fg, Color::Green);
            assert_eq!(buffer[(3, y)].fg, Color::Gray);
            assert!(buffer[(3, y)].modifier.contains(Modifier::DIM));
            assert_eq!(buffer[(5, y)].fg, Color::Gray);
            assert!(!buffer[(5, y)].modifier.contains(Modifier::DIM));
            assert_eq!(find("│ last line").is_some(), expanded);
            let hidden = find("+ 1 line (Ctrl+T to expand)");
            assert_eq!(hidden.is_none(), expanded);
            if let Some(y) = hidden {
                assert!(buffer[(3, y)].modifier.contains(Modifier::DIM));
            }
            app.update(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
        }
    }

    #[test]
    fn status_and_command_output_use_readable_secondary_text() {
        let mut app = App::default();
        app.push_tool_message("exec_command: pwd\n  stdout │ /work".into());
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let buffer = terminal.backend().buffer();
        for needle in ["Ready", "stdout"] {
            let y = (0..24)
                .find(|&y| {
                    (0..80)
                        .map(|x| buffer[(x, y)].symbol())
                        .collect::<String>()
                        .contains(needle)
                })
                .unwrap();
            let row = (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>();
            let x = row[..row.find(needle).unwrap()].chars().count() as u16;
            assert_eq!(buffer[(x, y)].fg, Color::Gray, "{needle}");
        }
    }

    #[test]
    fn remote_footer_shows_full_model_id() {
        let mut app = App {
            model: "openai:cx/gpt-6.2-sol".into(),
            remote_environment: Some("kodrik".into()),
            remote_connection: Some("connected"),
            ..Default::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let row = (0..80)
            .map(|x| terminal.backend().buffer()[(x, 23)].symbol())
            .collect::<String>();
        assert!(row.contains(" · cx/gpt-6.2-sol · kodrik"), "{row}");
        assert!(!row.contains("connected"), "{row}");
    }

    #[test]
    fn agent_status_shows_live_background_count_next_to_elapsed_time() {
        let mut app = App {
            language: crate::i18n::Language::Ru,
            model: "provider/model".into(),
            status: Status::Done,
            task_started_at: Some(chrono::DateTime::UNIX_EPOCH),
            task_finished_at: Some(chrono::DateTime::UNIX_EPOCH + chrono::TimeDelta::seconds(5)),
            ..Default::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        for count in [2, 1, 0] {
            app.background_jobs = count;
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let row = (0..80)
                .map(|x| terminal.backend().buffer()[(x, 23)].symbol())
                .collect::<String>();
            assert!(row.contains("provider/model"), "{row}");
            assert!(!row.contains("В фоне"), "{row}");
            let status = terminal
                .backend()
                .buffer()
                .content
                .chunks(80)
                .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
                .find(|row| row.contains("Готово · 0:05"))
                .unwrap();
            if count > 0 {
                assert!(
                    status.contains(&format!("0:05 · В фоне: {count}")),
                    "{status}"
                );
            } else {
                assert!(!status.contains("В фоне"), "{status}");
            }
        }
    }

    #[test]
    fn footer_updates_the_wakeup_countdown_without_replacing_other_status() {
        let now = chrono::Utc::now();
        let mut app = App {
            language: crate::i18n::Language::En,
            model: "provider/model".into(),
            ..Default::default()
        };
        let due = now + chrono::TimeDelta::seconds(65);
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        for (next, offset, expected) in [
            (Some(due), 0, "Wakeup in 1m"),
            (Some(due), 10, "Wakeup in 55s"),
            (Some(due), 70, "Wakeup due"),
            (None, 71, ""),
        ] {
            assert!(app.update_wakeup(next, now + chrono::TimeDelta::seconds(offset)));
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let row = (0..80)
                .map(|x| terminal.backend().buffer()[(x, 23)].symbol())
                .collect::<String>();
            assert!(row.contains("provider/model"), "{row}");
            if expected.is_empty() {
                assert!(!row.contains("Wakeup"), "{row}");
            } else {
                assert!(row.contains(expected), "{row}");
            }
        }
    }

    #[test]
    fn startup_banner_shows_client_version_and_connection_but_footer_does_not() {
        use crate::i18n::Language::{En, Ru};
        for (language, server, connection, detail) in [
            (En, None, None, "Local"),
            (
                En,
                Some("https://example.com/"),
                Some("connected"),
                "Remote · Connected · https://example.com/",
            ),
            (
                Ru,
                Some("https://example.com/"),
                Some("connected"),
                "Сервер · Подключено · https://example.com/",
            ),
        ] {
            let mut app = App {
                language,
                remote_server: server.map(str::to_owned),
                remote_connection: connection,
                ..Default::default()
            };
            let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let rows: Vec<_> = screen_lines(&terminal).collect();
            let version = concat!("v", env!("CARGO_PKG_VERSION"));
            let logo_end = rows.iter().position(|row| row.contains(LOGO[2])).unwrap();
            assert!(rows[logo_end + 1].trim().is_empty());
            assert_eq!(rows[logo_end + 2].trim(), format!("{version} · {detail}"));
            assert_eq!(
                terminal.backend().buffer()[(1, (logo_end + 2) as u16)].fg,
                Color::Gray
            );
            assert!(!rows.last().unwrap().contains(version));
            for index in 0..20 {
                app.push_kodrik_message(format!("message {index}"));
            }
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            assert!(!screen_lines(&terminal).any(|row| row.contains(version)));
        }
    }

    #[test]
    fn local_footer_shows_session_cost_without_rounding_small_charges_to_zero() {
        let mut app = App {
            model: "provider/model".into(),
            context_tokens: Some(12_000),
            session_cost: Some((0.0000001, false)),
            ..Default::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let row = (0..80)
            .map(|x| terminal.backend().buffer()[(x, 23)].symbol())
            .collect::<String>();
        assert!(row.contains("provider/model · <$0.000001"), "{row}");
        assert!(!row.contains("12K"), "{row}");
    }

    #[test]
    fn footer_shows_compact_context_usage_only_when_usage_and_limit_are_known() {
        let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
        let mut app = App {
            language: crate::i18n::Language::Ru,
            context_compaction_threshold: Some(20_000),
            ..Default::default()
        };
        for (tokens, limit, label) in [
            (Some(0), Some(250_000), Some("0 · 0%")),
            (Some(999), Some(10_000), Some("999 · 10%")),
            (Some(25_000), Some(500_000), Some("25K · 5%")),
            (Some(12_000), Some(0), None),
            (None, Some(250_000), None),
        ] {
            app.context_tokens = tokens;
            app.context_limit = limit;
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let row = screen_lines(&terminal).last().unwrap();
            if let Some(label) = label {
                assert!(row.contains(label), "{row}");
            } else {
                assert!(!row.contains('%'), "{row}");
            }
        }
    }

    #[test]
    fn remote_footer_keeps_connection_visible_before_project_model_and_notice() {
        for connection in ["disconnected", "detached"] {
            for width in [24, 28, 40, 80] {
                let mut app = App {
                    model: "provider/an-extremely-long-model-name".into(),
                    remote_environment: Some("a-very-long-project-name".into()),
                    remote_connection: Some(connection),
                    context_tokens: Some(12_000),
                    ..Default::default()
                };
                app.set_copy_notice("Copied something very long".into());
                let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
                terminal.draw(|frame| render(&mut app, frame)).unwrap();
                let row = (0..width)
                    .map(|x| terminal.backend().buffer()[(x, 23)].symbol())
                    .collect::<String>();
                assert!(row.contains(connection), "width {width}: {row}");
            }
        }
    }

    #[test]
    fn remote_footer_reserves_copy_notice_before_optional_metadata() {
        let mut app = App {
            model: "provider/server-test-model".into(),
            remote_environment: Some("temporary-project".into()),
            remote_connection: Some("connected"),
            context_tokens: Some(12_000),
            ..Default::default()
        };
        app.set_copy_notice("Copy requested from terminal".into());
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let row = (0..80)
            .map(|x| terminal.backend().buffer()[(x, 23)].symbol())
            .collect::<String>();
        assert!(row.contains("AI review"), "{row}");
        assert!(!row.contains("connected"), "{row}");
        assert!(row.ends_with("Copy requested from terminal"), "{row}");
    }

    #[test]
    fn remote_grant_disclosure_is_literal_scrollable_and_separate_from_server_approvals() {
        let mut app = App {
            remote_grant: Some(super::super::app::RemoteGrant {
                details: format!(
                    "**literal**\nunsafe\u{1b}[31m\u{202e}\n{}\nLAST DISCLOSURE",
                    "detail\n".repeat(60)
                ),
                choice: 1,
            }),
            input: "do not show this draft".into(),
            ..Default::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(90, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(text.contains("**literal**"));
        assert!(text.contains("unsafe\\u{1b}[31m\\u{202e}"), "{text}");
        assert!(text.contains("> Reject"));
        assert!(!text.contains("do not show this draft"));
        assert!(!text.contains("Allow all for this session"));
        assert!(!terminal.backend().cursor_visible());
        for _ in 0..10 {
            app.update(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::PageDown,
                crossterm::event::KeyModifiers::NONE,
            ));
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
        }
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(text.contains("LAST DISCLOSURE"));
        for width in [1, 12, 24] {
            let mut narrow = Terminal::new(TestBackend::new(width, 8)).unwrap();
            narrow.draw(|frame| render(&mut app, frame)).unwrap();
        }
    }

    #[test]
    fn compact_logo_keeps_its_gradient_and_top_spacing() {
        let width = LOGO[0].chars().count() as u16 + 1;
        assert_eq!(logo_height(width), 4);
        let mut buffer = Buffer::empty(Rect::new(0, 0, width, logo_height(width)));
        render_logo(&mut buffer);
        assert!((0..width).all(|x| buffer[(x, 0)].symbol() == " "));
        for (y, line) in LOGO.iter().enumerate() {
            let row = y as u16 + 1;
            let actual = (0..width)
                .map(|x| buffer[(x, row)].symbol())
                .collect::<String>();
            assert_eq!(actual.trim_end(), format!(" {line}"));
            assert_eq!(buffer[(1, row)].fg, LOGO_COLORS[y]);
        }
    }

    #[test]
    fn narrow_logo_uses_only_two_rows() {
        let width = LOGO[0].chars().count() as u16;
        assert_eq!(logo_height(width), 2);
        let mut buffer = Buffer::empty(Rect::new(0, 0, width, logo_height(width)));
        render_logo(&mut buffer);
        let logo_row = (0..width)
            .map(|x| buffer[(x, 1)].symbol())
            .collect::<String>();
        assert_eq!(logo_row.trim_end(), " kodrik");
        assert!((0..width).all(|x| buffer[(x, 0)].symbol() == " "));
    }

    #[test]
    fn logo_handles_empty_and_tiny_buffers() {
        for width in 0..=2 {
            for height in 0..=2 {
                let mut buffer = Buffer::empty(Rect::new(3, 5, width, height));
                render_logo(&mut buffer);
            }
        }
    }

    #[test]
    fn tool_hierarchy_styles_header_command_and_stderr_label_only() {
        let text = message_text(&AppMessage {
            role: AppMessageRole::Tool(ToolState::Success),
            content: "exec_command · mac — exit 0\n$ echo hi\n  stdout │ hi\n  stderr │ warning"
                .into(),
        });
        assert!(
            text.lines[0].spans[0]
                .style
                .add_modifier
                .contains(ratatui::style::Modifier::BOLD)
        );
        assert_eq!(
            text.lines[1].spans[0].style.fg,
            Some(Color::Rgb(140, 180, 220))
        );
        let stderr = &text.lines[3];
        assert!(
            stderr
                .spans
                .iter()
                .any(|s| s.content.contains("stderr") && s.style.fg == Some(Color::Yellow))
        );
        assert_eq!(stderr.spans.last().unwrap().style.fg, Some(Color::Gray));
    }

    #[test]
    fn pasted_user_text_keeps_literal_indentation_and_line_breaks() {
        let message = AppMessage {
            role: AppMessageRole::User,
            content: "  first line\n    second line\n\n# literal heading\n*literal text*  \n"
                .into(),
        };
        let rendered = message_text(&message);
        assert_eq!(
            rendered
                .lines
                .iter()
                .map(|line| line
                    .spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>())
                .collect::<Vec<_>>()
                .join("\n"),
            message.content
        );
    }

    #[test]
    fn fenced_code_is_highlighted_without_fences_or_a_background() {
        let code = "fn main() {\n    let text = \"hello\"; // comment\n}";
        let luminance = |color: (u8, u8, u8)| {
            let component = |value: u8| {
                let value = f64::from(value) / 255.0;
                if value <= 0.04045 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * component(color.0) + 0.7152 * component(color.1) + 0.0722 * component(color.2)
        };
        for role in [AppMessageRole::Kodrik, AppMessageRole::User] {
            let rendered = message_text(&AppMessage {
                role,
                content: format!("```rust\n{code}\n```"),
            });
            assert_eq!(
                rendered
                    .lines
                    .iter()
                    .map(|line| line
                        .spans
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n"),
                code
            );
            let colors = rendered
                .lines
                .iter()
                .flat_map(|line| &line.spans)
                .filter_map(|span| {
                    assert!(span.style.bg.is_none_or(|color| color == Color::Reset));
                    if let Some(Color::Rgb(r, g, b)) = span.style.fg {
                        Some((r, g, b))
                    } else {
                        None
                    }
                })
                .collect::<std::collections::HashSet<_>>();
            assert!(colors.len() >= 3, "code should have distinct syntax colors");
            for color in colors {
                assert!(
                    (luminance(color) + 0.05) / (luminance((54, 58, 79)) + 0.05) >= 4.5,
                    "low-contrast syntax color: {color:?}"
                );
            }
        }
        for source in [
            "```unknown-language\n  literal text\n```",
            "```\n  literal text\n```",
            "```rust\n  literal text",
        ] {
            let text = message_text(&AppMessage {
                role: AppMessageRole::Kodrik,
                content: source.into(),
            });
            let rendered = text
                .lines
                .iter()
                .map(|line| {
                    line.spans
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n");
            assert_eq!(rendered, "  literal text");
        }
    }

    #[test]
    fn message_selection_does_not_highlight_the_separator_above_the_bubble() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut app = App::default();
        app.push_user_message("selected message".into());
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        for _ in 0..2 {
            app.update(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        }
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let y = (0..24)
            .find(|y| {
                (0..80)
                    .map(|x| buffer[(x, *y)].symbol())
                    .collect::<String>()
                    .contains("selected message")
            })
            .unwrap();
        assert_eq!(buffer[(0, y - 2)].bg, Color::Reset);
        assert_eq!(buffer[(0, y - 1)].bg, Color::Rgb(69, 71, 90));
        assert_eq!(buffer[(3, y)].bg, Color::Rgb(69, 71, 90));
    }

    #[test]
    fn message_navigation_focuses_the_selected_turn_and_hides_the_cursor() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut app = App::default();
        for index in 0..30 {
            app.push_user_message(format!("question {index:02}"));
            app.push_kodrik_message(format!("answer {index:02}"));
        }
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        for code in [KeyCode::Esc, KeyCode::Esc]
            .into_iter()
            .chain(std::iter::repeat_n(KeyCode::Char('k'), 29))
        {
            app.update(KeyEvent::new(code, KeyModifiers::NONE));
        }
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let rows: Vec<String> = (0..24)
            .map(|y| (0..80).map(|x| buffer[(x, y)].symbol()).collect())
            .collect();
        let y = rows
            .iter()
            .position(|row| row.contains("question 00"))
            .unwrap();
        assert_eq!(buffer[(3, y as u16)].bg, Color::Rgb(69, 71, 90));
        assert!(!terminal.backend().cursor_visible());
        app.update(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(terminal.backend().cursor_visible());
    }

    #[test]
    fn copy_notice_is_at_the_bottom_right_with_model_on_the_left() {
        let mut app = App {
            model: "test-model".into(),
            context_tokens: Some(12_000),
            audit_mode: crate::agent::command_audit::CommandAuditMode::Trusted,
            audit_session: Some(crate::agent::session::SessionId::new("current-session")),
            ..Default::default()
        };
        app.set_copy_notice("Copied".into());
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let row = |y| (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>();
        assert!(row(23).starts_with(" ◈ Allow all · test-model"));
        assert_eq!(buffer[(1, 23)].fg, Color::Yellow);
        assert!(row(0).trim().is_empty());
        let notice = (74..80)
            .map(|x| buffer[(x, 23)].symbol())
            .collect::<String>();
        assert_eq!(notice, "Copied");
        assert!(!row(22).contains("Copied"));
        for (mode, label, color) in [
            (
                crate::agent::command_audit::CommandAuditMode::Review,
                " ◇ AI review · test-model",
                Color::Cyan,
            ),
            (
                crate::agent::command_audit::CommandAuditMode::Ask,
                " ◆ Always ask · test-model",
                Color::Green,
            ),
        ] {
            app.audit_mode = mode;
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let buffer = terminal.backend().buffer();
            let row: String = (0..80).map(|x| buffer[(x, 23)].symbol()).collect();
            assert!(row.starts_with(label));
            assert_eq!(buffer[(1, 23)].fg, color);
        }
        for width in [1, 3, 6, 12] {
            let mut small = Terminal::new(TestBackend::new(width, 8)).unwrap();
            small.draw(|frame| render(&mut app, frame)).unwrap();
        }
    }

    #[test]
    fn history_scroll_stops_at_the_beginning() {
        let mut app = App::default();
        app.push_kodrik_message("short answer".into());
        app.scroll = usize::MAX;
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert_eq!(app.scroll, 0);
        let buffer = terminal.backend().buffer();
        let text = buffer
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(text.contains("short answer"));
    }

    #[test]
    fn reading_history_keeps_its_position_when_output_grows() {
        let mut app = App::default();
        for index in 0..40 {
            app.push_kodrik_message(format!("line {index:02}"));
        }
        let mut terminal = Terminal::new(TestBackend::new(40, 20)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        app.scroll = 20;
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let before = terminal.backend().buffer().content[..40 * 13].to_vec();
        app.push_kodrik_message("new answer".into());
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert_eq!(&terminal.backend().buffer().content[..40 * 13], before);
    }

    #[test]
    fn total_task_time_follows_each_status() {
        for (phase, busy, label) in [
            (serde_json::json!("NeedModel"), true, "Working"),
            (serde_json::json!("Completed"), false, "Done"),
            (serde_json::json!("Cancelled"), false, "Stopped"),
            (
                serde_json::json!({"Failed":{"reason":"test"}}),
                false,
                "Error",
            ),
        ] {
            let mut app = App::default();
            let start = chrono::Utc::now() - chrono::Duration::seconds(125);
            let snapshot = serde_json::from_value(serde_json::json!({
                "session_id":"timer-test","revision":1,"environment_revision":0,
                "messages":[],"versions":null,"run":{"busy":busy,"phase":phase,
                    "started_at":start,"finished_at":if busy {None} else {Some(start + chrono::Duration::seconds(125))}}
            })).unwrap();
            super::super::remote::project(&mut app, &snapshot).unwrap();
            let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let text = terminal
                .backend()
                .buffer()
                .content
                .chunks(120)
                .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
                .find(|line| line.contains(label))
                .unwrap();
            assert!(text.contains(" · 2:05"), "{text}");
            if !busy {
                assert!(text.contains(&format!("{label} · 2:05")), "{text}");
            }
        }
    }

    #[test]
    fn compaction_replaces_working_without_moving_the_input() {
        for language in [crate::i18n::Language::En, crate::i18n::Language::Ru] {
            let mut app = App {
                language,
                status: Status::Working,
                ..Default::default()
            };
            let mut terminal = Terminal::new(TestBackend::new(90, 24)).unwrap();
            let lines = |terminal: &Terminal<TestBackend>| {
                terminal
                    .backend()
                    .buffer()
                    .content
                    .chunks(90)
                    .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
                    .collect::<Vec<_>>()
            };
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let before = lines(&terminal);
            let working = language.pick("Working", "Работаю");
            let status_row = before
                .iter()
                .position(|line| line.contains(working))
                .unwrap();
            let input_row = before.iter().position(|line| line.contains(" > ")).unwrap();
            app.task_started_at = Some(chrono::Utc::now() - chrono::Duration::seconds(600));
            app.compacting = true;
            app.compaction_progress = Some(crate::agent::CompactionProgress {
                completed_tokens: 400,
                total_tokens: 1000,
                completed_chunks: 2,
                total_chunks: 5,
                model_calls: 3,
                started_at: chrono::Utc::now() - chrono::Duration::seconds(75),
                request_started_at: Some(chrono::Utc::now()),
                finished_at: None,
                background: false,
                before_tokens: 1200,
                after_tokens: None,
            });
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let after = lines(&terminal);
            let status = &after[status_row];
            assert!(
                status.contains(language.pick("Compacting context", "Сжимаю контекст")),
                "{status}"
            );
            assert!(status.contains("40%"), "{status}");
            assert!(status.contains("1:15"), "{status}");
            assert!(!status.contains("10:00"), "only one timer: {status}");
            assert!(status.contains("2/5"), "{status}");
            assert!(
                status.contains(language.pick("Esc to stop", "Esc для остановки")),
                "{status}"
            );
            assert!(status.contains(FRAMES[0]));
            assert!(!after.join("\n").contains(working));
            assert!(
                !after
                    .join("\n")
                    .contains(language.pick("model response", "ответ модели"))
            );
            assert_eq!(
                after.iter().position(|line| line.contains(" > ")),
                Some(input_row)
            );
            app.animation_frame = 1;
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            assert!(lines(&terminal)[status_row].contains(FRAMES[1]));
            app.compacting = false;
            app.compaction_progress.as_mut().unwrap().finished_at = Some(chrono::Utc::now());
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            assert!(lines(&terminal)[status_row].contains(working));
        }
    }

    #[test]
    fn tab_queue_hint_only_appears_with_a_draft_while_working() {
        let mut app = App {
            language: crate::i18n::Language::En,
            status: Status::Working,
            ..Default::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(90, 24)).unwrap();
        for (draft, expected) in [("", false), ("  ", false), ("Follow-up", true), ("", false)] {
            app.input = draft.into();
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            assert_eq!(
                screen_lines(&terminal).any(|line| line.contains("Tab to queue")),
                expected
            );
        }
    }

    #[test]
    fn russian_controls_empty_states_and_session_picker_render() {
        let mut app = App {
            language: crate::i18n::Language::Ru,
            ..Default::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(90, 24)).unwrap();
        let text = |terminal: &Terminal<TestBackend>| {
            terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
        };
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let rendered = text(&terminal);
        assert!(rendered.contains("Готов"));
        assert!(rendered.contains("Попросите Kodrik о чём угодно"));
        app.status = Status::Working;
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(text(&terminal).contains("Работаю · Esc для остановки"));
        app.compacting = true;
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(text(&terminal).contains("Сжимаю контекст · Esc для остановки"));
        app.status = Status::Stopping;
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(text(&terminal).contains("Остановка"));
        assert!(!text(&terminal).contains("Сжимаю контекст"));
        app.status = Status::Working;
        app.compacting = false;
        app.insert_input("/");
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let rendered = text(&terminal);
        for expected in [
            "Начать новый сеанс",
            "Выбрать сеанс",
            "Язык интерфейса: en|ru",
            "Enter — запуск · Tab — дополнить",
        ] {
            assert!(rendered.contains(expected), "{expected}");
        }
        app.sessions = Some(vec![]);
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let rendered = text(&terminal);
        assert!(rendered.contains("Сеансы · ↑/↓ выбор · Enter открыть · Esc закрыть"));
        assert!(rendered.contains("Нет сохранённых сеансов"));
        for (width, height) in [(1, 1), (3, 3), (8, 5)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
        }
    }

    #[test]
    fn session_picker_scrolls_to_selection_and_handles_empty_and_small_screens() {
        let mut app = App::default();
        app.sessions = Some(
            (0..30)
                .map(|i| {
                    (
                        crate::agent::session::SessionId::new(format!("session-{i}")),
                        format!("Conversation {i}"),
                    )
                })
                .collect(),
        );
        app.session_index = 29;
        let mut terminal = Terminal::new(TestBackend::new(80, 10)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(text.contains("> Conversation 29"));
        for (width, height) in [(1, 1), (3, 3), (8, 5)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
        }
        app.sessions = Some(vec![]);
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(text.contains("No saved sessions"));
    }

    #[test]
    fn session_picker_shows_loading_errors_and_more_without_hiding_rows() {
        let mut app = App {
            sessions: Some(vec![]),
            sessions_loading: true,
            ..Default::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(90, 12)).unwrap();
        let text = |terminal: &Terminal<TestBackend>| {
            terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
        };
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(text(&terminal).contains("Loading sessions…"));
        assert!(!text(&terminal).contains("No saved sessions"));
        assert!(text(&terminal).contains(FRAMES[0]));
        app.animation_frame = 1;
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(text(&terminal).contains(FRAMES[1]));
        app.sessions_loading = false;
        app.sessions = Some(vec![(
            crate::agent::session::SessionId::new("one"),
            "Saved conversation".into(),
        )]);
        app.sessions_error = Some("Connection failed".into());
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(text(&terminal).contains("Saved conversation"));
        assert!(text(&terminal).contains("Could not load sessions"));
        assert!(text(&terminal).contains("Ctrl+R retry"));
        assert!(matches!(app.status, Status::Ready));
        app.sessions_error = None;
        app.sessions_more = true;
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(text(&terminal).contains("More sessions available"));
        app.language = crate::i18n::Language::Ru;
        app.sessions = Some(vec![]);
        app.sessions_loading = true;
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(text(&terminal).contains("Загружаю сеансы…"));
        for (width, height) in [(1, 1), (3, 3), (8, 5)] {
            app.sessions_error = Some("offline".into());
            let mut small = Terminal::new(TestBackend::new(width, height)).unwrap();
            small.draw(|frame| render(&mut app, frame)).unwrap();
        }
    }

    #[test]
    fn language_picker_renders_choices_and_hides_composer_cursor() {
        let mut app = App::default();
        app.insert_input("/language");
        app.update(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Enter,
            crossterm::event::KeyModifiers::NONE,
        ));
        let mut terminal = Terminal::new(TestBackend::new(90, 20)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(text.contains("> English"));
        assert!(text.contains("Русский"));
        assert!(!terminal.backend().cursor_visible());
    }

    #[test]
    fn slash_menu_renders_description_and_disappears_on_escape() {
        let mut app = App::default();
        app.insert_input("/");
        let mut terminal = Terminal::new(TestBackend::new(64, 20)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(text.contains("/new  Start a new session"));
        let buffer = terminal.backend().buffer();
        let command_y = (0..20)
            .find(|&y| {
                (0..64)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .contains("/new")
            })
            .unwrap();
        assert!(command_y >= 2);
        for x in 0..64 {
            assert_eq!(buffer[(x, command_y - 1)].symbol(), " ");
            assert_eq!(buffer[(x, command_y - 1)].bg, Color::Rgb(54, 58, 79));
            assert_eq!(buffer[(x, command_y - 2)].symbol(), " ");
            assert_ne!(buffer[(x, command_y - 2)].bg, Color::Rgb(54, 58, 79));
        }
        assert_eq!(terminal.get_cursor_position().unwrap(), (4, 17).into());
        app.update(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Esc,
            crossterm::event::KeyModifiers::NONE,
        ));
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(!text.contains("/new"));
        app.insert_input("n");
        for (width, height) in [(1, 1), (3, 3), (8, 5)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
        }
    }

    #[test]
    fn plan_stays_between_status_and_input_when_history_grows_and_scrolls() {
        let mut app = App::default();
        app.update_plan(
            crate::agent::tools::TaskPlan::parse(serde_json::json!({
                "plan": [
                    {"step": "Inspect", "status": "completed"},
                    {"step": "Fix", "status": "in_progress"},
                    {"step": "Verify", "status": "pending"}
                ]
            }))
            .unwrap(),
        );
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        for scroll in [0, 15] {
            for index in 0..30 {
                app.push_kodrik_message(format!("Output {index}"));
            }
            app.scroll = scroll;
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let buffer = terminal.backend().buffer();
            let rows: Vec<String> = (0..24)
                .map(|y| (0..80).map(|x| buffer[(x, y)].symbol()).collect())
                .collect();
            let status = rows.iter().position(|row| row.contains("Ready")).unwrap();
            let plan = rows
                .iter()
                .position(|row| row.contains("Plan · 2/3"))
                .unwrap();
            let input = rows
                .iter()
                .position(|row| row.contains("Ask Kodrik"))
                .unwrap();
            assert!(
                status < plan && plan < input,
                "expected status, plan, input: {rows:?}"
            );
            assert_eq!(plan, status + 2, "one blank row above plan: {rows:?}");
            assert!(rows[plan - 1].trim().is_empty());
            assert!(rows[plan + 1].trim().is_empty());
            assert!(
                !rows
                    .iter()
                    .any(|row| row.contains("Inspect") || row.contains("Verify"))
            );
        }
    }

    #[test]
    fn expanded_plan_shows_current_step_only_in_details_with_blank_rows_around_it() {
        let mut app = App::default();
        app.update_plan(
            crate::agent::tools::TaskPlan::parse(serde_json::json!({
                "plan": [
                    {"step": "Inspect", "status": "completed"},
                    {"step": "Fix", "status": "in_progress"},
                    {"step": "Verify", "status": "pending"}
                ]
            }))
            .unwrap(),
        );
        app.view.plan_expanded = true;
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let rows = terminal
            .backend()
            .buffer()
            .content
            .chunks(80)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>();
        let status = rows.iter().position(|row| row.contains("Ready")).unwrap();
        let plan = rows
            .iter()
            .position(|row| row.contains("Plan · 2/3"))
            .unwrap();
        assert_eq!(rows[plan].trim(), "▾ Plan · 2/3");
        assert_eq!(rows.iter().filter(|row| row.contains("Fix")).count(), 1);
        assert_eq!(plan, status + 2, "one blank row above plan: {rows:?}");
        assert!(rows[plan - 1].trim().is_empty());
        let last_step = rows.iter().position(|row| row.contains("Verify")).unwrap();
        assert!(rows[last_step + 1].trim().is_empty());
        assert!(rows[last_step + 2].trim().is_empty());
    }

    #[test]
    fn clicking_plan_expands_and_collapses_its_steps_and_explanation() {
        use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
        let mut app = App::default();
        app.insert_input("Keep my draft");
        app.update_plan(
            crate::agent::tools::TaskPlan::parse(serde_json::json!({
                "explanation": "Check the result carefully",
                "plan": [
                    {"step": "Inspect", "status": "completed"},
                    {"step": "Fix", "status": "in_progress"},
                    {"step": "Verify", "status": "pending"}
                ]
            }))
            .unwrap(),
        );
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let cursor = terminal.get_cursor_position().unwrap();
        for expanded in [true, false] {
            let y = terminal
                .backend()
                .buffer()
                .content
                .chunks(80)
                .position(|row| {
                    row.iter()
                        .map(|cell| cell.symbol())
                        .collect::<String>()
                        .contains("Plan ·")
                })
                .unwrap() as u16;
            for kind in [
                MouseEventKind::Down(MouseButton::Left),
                MouseEventKind::Up(MouseButton::Left),
            ] {
                assert!(
                    app.view
                        .mouse(
                            MouseEvent {
                                kind,
                                column: 5,
                                row: y,
                                modifiers: KeyModifiers::NONE
                            },
                            &mut app.scroll
                        )
                        .is_none()
                );
            }
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let text = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>();
            assert_eq!(text.contains("Inspect"), expanded);
            assert_eq!(text.contains("Verify"), expanded);
            assert_eq!(text.contains("Check the result carefully"), expanded);
            assert!(text.contains("Ready"));
            assert_eq!(app.input, "Keep my draft");
            assert_eq!(terminal.get_cursor_position().unwrap(), cursor);
        }
        app.view.plan_expanded = true;
        for (width, height) in [(24, 16), (1, 1), (3, 3), (8, 5)] {
            let mut small = Terminal::new(TestBackend::new(width, height)).unwrap();
            small.draw(|frame| render(&mut app, frame)).unwrap();
            if width >= 24 {
                let text = small
                    .backend()
                    .buffer()
                    .content
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>();
                assert!(text.contains("Ready"));
                assert!(text.contains("Keep my draft"));
                assert!(text.contains("Plan ·"));
            }
        }
        app.update_plan(
            crate::agent::tools::TaskPlan::parse(serde_json::json!({"plan": []})).unwrap(),
        );
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(!app.view.plan_expanded);
        assert!(app.view.plan_area.is_empty());
    }

    #[test]
    fn waiting_messages_stay_above_compact_plan_without_moving_input() {
        let mut app = App::default();
        app.update_plan(
            crate::agent::tools::TaskPlan::parse(serde_json::json!({
                "plan":[{"step":"Current task", "status":"in_progress"}]
            }))
            .unwrap(),
        );
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let cursor = terminal.get_cursor_position().unwrap();
        app.waiting_messages = vec!["First correction".into(), "Second correction".into()];
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let rows = terminal
            .backend()
            .buffer()
            .content
            .chunks(80)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>();
        let first = rows
            .iter()
            .position(|row| row.contains("First correction"))
            .unwrap();
        let second = rows
            .iter()
            .position(|row| row.contains("Second correction"))
            .unwrap();
        let plan = rows
            .iter()
            .position(|row| row.contains("Plan · 1/1"))
            .unwrap();
        assert!(first < second && second < plan);
        assert_eq!(terminal.get_cursor_position().unwrap(), cursor);
    }

    #[test]
    fn clearing_plan_restores_history_space_without_moving_input() {
        let mut app = App::default();
        app.update_plan(
            crate::agent::tools::TaskPlan::parse(serde_json::json!({
                "plan": [{"step": "Inspect", "status": "pending"}]
            }))
            .unwrap(),
        );
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let before_cursor = terminal.get_cursor_position().unwrap();
        app.update_plan(
            crate::agent::tools::TaskPlan::parse(serde_json::json!({"plan": []})).unwrap(),
        );
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert_eq!(terminal.get_cursor_position().unwrap(), before_cursor);
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(!text.contains("Plan ·"));
        assert!(!text.contains("Inspect"));
        assert!(app.messages.is_empty());
    }

    #[test]
    fn wrapped_plan_keeps_composer_cursor_visible_without_inserting_a_newline() {
        let mut app = App::default();
        app.update_plan(
            crate::agent::tools::TaskPlan::parse(serde_json::json!({
                "plan": [{"step": "Inspect the implementation carefully", "status": "in_progress"}]
            }))
            .unwrap(),
        );
        let mut terminal = Terminal::new(TestBackend::new(24, 16)).unwrap();
        for text in ["", "hello", "one\ntwo\nthree"] {
            app.input.clear();
            app.input_cursor = 0;
            app.insert_input(text);
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            assert!(terminal.backend().cursor_visible(), "input: {text:?}");
            let cursor = terminal.get_cursor_position().unwrap();
            assert_eq!(cursor.y, 13);
            assert_eq!(cursor.x, if text.is_empty() { 3 } else { 8 });
            if !text.is_empty() {
                assert_eq!(
                    terminal.backend().buffer()[(3, cursor.y)].symbol(),
                    if text == "hello" { "h" } else { "t" }
                );
            }
            assert_eq!(app.input, text);
        }
    }

    #[test]
    fn long_plan_wraps_and_keeps_status_and_input_visible_on_small_screens() {
        let mut app = App::default();
        app.update_plan(crate::agent::tools::TaskPlan::parse(serde_json::json!({
            "plan": [{"step": "Inspect the implementation carefully", "status": "in_progress"}],
            "explanation": "A long explanation that must not displace the input or status".repeat(30)
        })).unwrap());
        for (width, height) in [(24, 16), (80, 24), (1, 1), (3, 3), (8, 5)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            if width >= 24 {
                let text = terminal
                    .backend()
                    .buffer()
                    .content
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>();
                assert!(text.contains("Ready"));
                assert!(text.contains(" > "));
                assert!(text.contains("Plan · 1/1"));
                assert!(!text.contains("A long explanation"));
            }
        }
    }

    #[test]
    fn truncated_plan_keeps_the_current_step_visible() {
        let mut app = App::default();
        app.update_plan(
            crate::agent::tools::TaskPlan::parse(serde_json::json!({
                "plan": (0..8).map(|index| serde_json::json!({
                    "step": format!("Step {index}"),
                    "status": if index == 7 { "in_progress" } else { "completed" }
                })).collect::<Vec<_>>()
            }))
            .unwrap(),
        );
        let mut terminal = Terminal::new(TestBackend::new(80, 16)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(text.contains("Plan · 8/8"));
        assert!(text.contains("→ Step 7"));
        assert!(text.contains("Ready"));
    }

    #[test]
    fn input_wraps_to_available_width_without_changing_text() {
        let mut app = App::default();
        let text = "0123456789abcdefXYZ";
        app.insert_input(text);
        for (width, expected) in [
            (11, vec!["01234567", "89abcdef", "XYZ"]),
            (20, vec!["0123456789abcdefX", "YZ"]),
        ] {
            let mut terminal = Terminal::new(TestBackend::new(width, 20)).unwrap();
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let buffer = terminal.backend().buffer();
            for (index, line) in expected.iter().enumerate() {
                let y = 18 - expected.len() as u16 + index as u16;
                let rendered = (3..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>();
                assert_eq!(rendered.trim_end(), *line);
            }
            assert_eq!(
                terminal.get_cursor_position().unwrap(),
                (3 + expected.last().unwrap().len() as u16, 17).into()
            );
            assert_eq!(app.input, text);
        }
    }

    #[test]
    fn multiline_input_scrolls_to_cursor_and_handles_small_terminals() {
        let mut app = App::default();
        app.insert_input("one\n界🙂\n");
        let mut terminal = Terminal::new(TestBackend::new(20, 20)).unwrap();
        let frame = terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert_eq!(frame.buffer[(3, 15)].symbol(), "o");
        assert_eq!(frame.buffer[(3, 16)].symbol(), "界");
        assert_eq!(terminal.get_cursor_position().unwrap(), (3, 17).into());
        app.update(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Left,
            crossterm::event::KeyModifiers::NONE,
        ));
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert_eq!(terminal.get_cursor_position().unwrap(), (7, 16).into());

        app.insert_input("\na\nb\nc\nd\ne\nf\n012345678901234567890");
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert_eq!(terminal.get_cursor_position().unwrap(), (7, 17).into());
        for (width, height) in [(1, 1), (3, 3), (8, 5)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
        }
    }

    #[test]
    fn user_message_has_space_above_not_below() {
        let mut app = App::default();
        app.push_kodrik_message("answer".into());
        app.push_user_message("question".into());
        app.push_kodrik_message("reply".into());
        let mut terminal = Terminal::new(TestBackend::new(40, 20)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let row = |y| (0..40).map(|x| buffer[(x, y)].symbol()).collect::<String>();
        assert!(row(7).trim().is_empty());
        assert!(row(9).contains("question"));
        assert!(row(10).trim().is_empty());
        assert_eq!(buffer[(0, 10)].bg, Color::Rgb(54, 58, 79));
        assert!(row(11).trim().is_empty());
        assert!(row(12).contains("reply"));
    }
}
