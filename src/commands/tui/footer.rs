use super::{app::App, theme, ui::literal_text};
use crate::agent::command_audit::CommandAuditMode;
use ratatui::{
    Frame,
    layout::Rect,
    style::Color,
    text::{Line, Span},
};

impl App {
    pub(super) fn near_compaction(&self) -> bool {
        !self.compacting
            && self
                .context_tokens
                .zip(self.context_compaction_threshold)
                .is_some_and(|(tokens, threshold)| {
                    threshold > 0 && tokens >= threshold - threshold / 10
                })
    }
}
fn format_session_cost((usd, partial): (f64, bool)) -> String {
    let bound = if partial { "≥" } else { "" };
    format!("{bound}${usd:.2}")
}

pub fn render(app: &App, frame: &mut Frame, area: Rect, scroll_hint: Option<&str>) {
    if area.is_empty() {
        return;
    }
    let lang = app.language;
    let (icon, color) = match app.audit_mode {
        CommandAuditMode::Trusted => ("◈", Color::Yellow),
        CommandAuditMode::Review => ("◇", Color::Cyan),
        CommandAuditMode::Ask => ("◆", Color::Green),
        CommandAuditMode::ReadOnly => ("▪", Color::Blue),
    };
    let connection = match app.remote_connection {
        None | Some("connected") => "",
        Some("disconnected") => lang.pick("disconnected", "нет связи"),
        Some("detached") => lang.pick("detached", "отключено"),
        Some(other) => other,
    };
    let mut left = Line::from(Span::styled(
        format!("{icon} {}", app.audit_mode.label(lang)),
        color,
    ));
    let width = usize::from(area.width);
    if !connection.is_empty() {
        if left.width() + 3 + Span::raw(connection).width() > width {
            left = Line::from(Span::styled(icon, color));
        }
        left.push_span(Span::styled(format!(" · {connection}"), Color::Yellow));
    }
    let mut right = Line::default();
    let mut remaining = width.saturating_sub(left.width() + 1);
    let muted = theme::muted();
    let context = app
        .context_tokens
        .zip(app.context_limit.filter(|&n| n > 0))
        .map(|(used, limit)| {
            let percent = (used as f64 * 100.0 / limit as f64).round();
            if percent >= 80. && width >= 70 {
                let filled = ((percent / 10.).round() as usize).min(10);
                format!(
                    "{}{} {percent:.0}%",
                    "▰".repeat(filled),
                    "▱".repeat(10 - filled)
                )
            } else {
                format!("{percent:.0}%")
            }
        });
    let model = app.model.strip_prefix("openai:").unwrap_or(&app.model);
    let notice = app.copy_notice.as_ref().map(|(s, _)| literal_text(s));
    let notice = notice.filter(|text| Span::raw(text).width() <= remaining);
    if let Some(text) = &notice {
        remaining = remaining.saturating_sub(Span::raw(text).width() + 3);
    }
    let scroll_hint = scroll_hint.filter(|text| Span::raw(*text).width() <= remaining);
    if let Some(text) = scroll_hint {
        remaining = remaining.saturating_sub(Span::raw(text).width() + 3);
    }
    for (text, color, on_left) in [
        (
            app.remote_environment
                .as_deref()
                .filter(|name| !name.is_empty())
                .map(|name| format!("↗ {}", literal_text(name))),
            theme::accent(),
            false,
        ),
        (app.wakeup_countdown.clone(), muted, false),
        (
            context,
            if app.near_compaction() {
                Color::Yellow
            } else {
                muted
            },
            false,
        ),
        (
            (!model.is_empty()).then(|| literal_text(model)),
            muted,
            true,
        ),
        (app.session_cost.map(format_session_cost), muted, false),
        (
            (app.messages.is_empty()
                && app.waiting_messages.is_empty()
                && app.input.is_empty()
                && notice.is_none()
                && app.approval.is_none()
                && app.remote_grant.is_none())
            .then(|| {
                lang.pick("/ commands  @ files", "/ команды  @ файлы")
                    .into()
            }),
            muted,
            false,
        ),
    ] {
        let Some(text) = text else { continue };
        let line = if on_left { &mut left } else { &mut right };
        let span = Span::styled(
            if line.width() == 0 {
                text
            } else {
                format!(" · {text}")
            },
            color,
        );
        if span.width() <= remaining {
            remaining -= span.width();
            line.push_span(span);
        }
    }
    if let Some(text) = notice {
        if right.width() > 0 {
            right.push_span("   ");
        }
        right.push_span(Span::styled(text, theme::accent()));
    }
    if let Some(text) = scroll_hint {
        if right.width() > 0 {
            right.push_span(" · ");
        }
        right.push_span(Span::styled(text, muted));
    }
    frame.render_widget(left, area);
    frame.render_widget(right.right_aligned(), area);
}
