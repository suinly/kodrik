use super::{app::App, theme, ui::literal_text};
use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::{Block, Paragraph},
};

pub fn editor(frame: &mut Frame, area: Rect) {
    frame.render_widget(Block::new().style(theme::panel()), area);
    if area.height > 2 {
        frame.render_widget(
            Paragraph::new(" ❯").style(Style::default().fg(theme::accent()).bold()),
            Rect::new(area.x, area.y + 1, area.width.min(3), 1),
        );
    }
}

pub fn suggestions(app: &App, area: Rect) -> Vec<Line<'static>> {
    let lang = app.language;
    let files = app.file_suggestions();
    let commands = app.command_suggestions();
    let (label, selected, count, hint) = match &files {
        Some((None, _)) => {
            return vec![Line::raw(
                lang.pick("   Searching project files…", "   Поиск файлов проекта…"),
            )];
        }
        Some((Some(paths), _)) if paths.is_empty() => {
            return vec![Line::raw(
                lang.pick("   No matching files", "   Файлы не найдены"),
            )];
        }
        Some((Some(paths), index)) => (
            lang.pick("Files", "Файлы"),
            *index,
            paths.len(),
            lang.pick("Enter/Tab — insert path", "Enter/Tab — вставить путь"),
        ),
        None if commands.is_empty() => return Vec::new(),
        None => (
            lang.pick("Commands", "Команды"),
            app.composer.command_index.min(commands.len() - 1),
            commands.len(),
            lang.pick(
                "Enter — run · Tab — complete",
                "Enter — запуск · Tab — дополнить",
            ),
        ),
    };
    let limit = usize::from(area.height.saturating_sub(9).clamp(1, 6)).min(count);
    let start = selected.saturating_sub(limit / 2).min(count - limit);
    let mut title = format!(" {label}  {}/{}", selected + 1, count);
    if let Some((_, description)) = commands.get(selected)
        && let Some((_, usage)) = description.split_once(": ")
    {
        if title.chars().count() + 3 + usage.chars().count() <= usize::from(area.width) {
            title.push_str("   ");
            title.push_str(usage);
        }
    }
    let panel = if files.is_some() {
        Style::default()
    } else {
        theme::panel()
    };
    let heading = if files.is_some() {
        panel.fg(theme::muted())
    } else {
        panel.bold()
    };
    let mut lines = vec![Line::styled(title, heading)];
    for index in start..start + limit {
        let active = index == selected;
        let mut spans = vec![Span::raw(if active { " ❯ " } else { "   " })];
        if let Some((Some(paths), _)) = &files {
            spans.push(Span::raw(literal_text(paths.path(index))));
        } else {
            let (command, description) = commands[index];
            let mut description = description.split(':').next().unwrap_or_default();
            if area.width < 54 {
                description = match command {
                    "/stats" => lang.pick("Token usage", "Статистика токенов"),
                    "/approvals" => lang.pick("Pending actions", "Ожидающие действия"),
                    "/approve" => lang.pick("Allow action", "Разрешить действие"),
                    "/stop-job" => lang.pick("Stop job", "Остановить задачу"),
                    "/skills" => lang.pick("Local skills", "Локальные навыки"),
                    "/attach" => lang.pick("Connect device", "Подключить устройство"),
                    "/detach" => lang.pick("Disconnect device", "Отключить устройство"),
                    "/worktree" => lang.pick("Git worktree", "Рабочее дерево Git"),
                    "/older" => lang.pick("Older messages", "Ранние сообщения"),
                    "/retry" => lang.pick("Retry request", "Повторить запрос"),
                    _ => description,
                };
            }
            let width = if area.width < 54 { 12 } else { 14 };
            spans.push(Span::raw(format!("{command:<width$}")));
            spans.push(if active {
                Span::raw(description)
            } else {
                Span::styled(description, theme::muted())
            });
        }
        let style = match (active, files.is_some()) {
            (true, false) => theme::command_selected(),
            (true, true) => theme::selected(),
            (false, _) => panel,
        };
        lines.push(Line::from(spans).style(style));
    }
    let hint = if area.width < 54 {
        if files.is_some() {
            lang.pick(" ↑↓  Enter/Tab insert  Esc", " ↑↓  Enter/Tab вставить  Esc")
        } else {
            lang.pick(
                " ↑↓  Enter run  Tab complete  Esc",
                " ↑↓  Enter запуск  Tab дополнить  Esc",
            )
        }
        .to_owned()
    } else {
        format!(" ↑↓ · {hint} · Esc {}", lang.pick("close", "закрыть"))
    };
    lines.push(Line::styled(hint, panel.fg(theme::muted())));
    for line in lines.iter_mut().filter(|line| line.style.bg.is_some()) {
        let padding = usize::from(area.width).saturating_sub(line.width());
        line.push_span(" ".repeat(padding));
    }
    lines
}
