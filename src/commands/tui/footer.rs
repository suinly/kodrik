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

const SEP: &str = " · ";
const SEP_WIDTH: usize = 3;

fn fit(remaining: &mut usize, span: &Span<'_>, gap: usize) -> bool {
    let needed = span.width() + gap;
    if needed > *remaining {
        return false;
    }
    *remaining -= needed;
    true
}

fn append<'a>(line: &mut Line<'a>, remaining: &mut usize, span: Span<'a>) {
    let separated = !line.spans.is_empty();
    if fit(remaining, &span, if separated { SEP_WIDTH } else { 0 }) {
        if separated {
            line.push_span(SEP);
        }
        line.push_span(span);
    }
}

fn prepend<'a>(line: &mut Line<'a>, remaining: &mut usize, span: Span<'a>) {
    let separated = !line.spans.is_empty();
    if fit(remaining, &span, if separated { SEP_WIDTH } else { 0 }) {
        if separated {
            line.spans.insert(0, Span::raw(SEP));
        }
        line.spans.insert(0, span);
    }
}

pub(super) fn render(
    app: &App,
    frame: &mut Frame,
    area: Rect,
    esc_hint: Option<&str>,
    hints: &[&str],
    empty_hint: Option<&str>,
) {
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
    let notice = app.copy_notice.as_ref().map(|(s, _)| literal_text(s));
    let has_notice = notice.is_some();
    if let Some(text) = notice {
        append(
            &mut right,
            &mut remaining,
            Span::styled(text, theme::accent()),
        );
    }
    if let Some(text) = esc_hint {
        append(&mut right, &mut remaining, Span::styled(text, muted));
    }

    // Allocate project space before model space, even though model is drawn first.
    let model_position = left.spans.len();
    if let Some(project) = app
        .remote_environment
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        append(
            &mut left,
            &mut remaining,
            Span::styled(format!("↗ {}", literal_text(project)), theme::accent()),
        );
    }
    for text in hints {
        prepend(&mut right, &mut remaining, Span::styled(*text, muted));
    }
    let background = (app.background_jobs > 0).then(|| {
        format!(
            "{}: {}",
            lang.pick("Background", "В фоне"),
            app.background_jobs
        )
    });
    for (text, color) in [
        (
            context,
            if app.near_compaction() {
                Color::Yellow
            } else {
                muted
            },
        ),
        (app.session_cost.map(format_session_cost), muted),
        (background, muted),
    ] {
        if let Some(text) = text {
            append(&mut left, &mut remaining, Span::styled(text, color));
        }
    }
    let model = app.model.strip_prefix("openai:").unwrap_or(&app.model);
    let short_model = model.rsplit(['/', ':']).next().unwrap_or(model);
    for text in [model, short_model] {
        if text.is_empty() {
            continue;
        }
        let span = Span::styled(literal_text(text), muted);
        if fit(&mut remaining, &span, SEP_WIDTH) {
            left.spans.insert(model_position, span);
            left.spans.insert(model_position, Span::raw(SEP));
            break;
        }
    }
    if let Some(text) = &app.wakeup_countdown {
        append(&mut left, &mut remaining, Span::styled(text, muted));
    }
    if !has_notice && let Some(text) = empty_hint {
        prepend(&mut right, &mut remaining, Span::styled(text, muted));
    }
    frame.render_widget(left, area);
    frame.render_widget(right.right_aligned(), area);
}
