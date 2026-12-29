use crate::{agent::inbox::BusyMode, i18n::Language};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{style::Style, text::Span};
use std::collections::HashMap;
use std::ops::Range;

#[derive(Default)]
pub(super) struct ComposerState {
    pub input: String,
    pub input_images: Vec<crate::agent::Image>,
    pub(super) image_markers: Vec<(Range<usize>, Option<String>)>,
    pub(super) next_image_id: usize,
    pub input_cursor: usize,
    pub input_width: usize,
    pub commands_dismissed: bool,
    pub command_index: usize,
    pub(super) file_search: super::file_search::FileSearch,
    pub(super) recallable: Vec<QueuedDraft>,
}

impl ComposerState {
    pub(super) fn clear_input_images(&mut self) {
        self.input_images.clear();
        self.image_markers.clear();
        self.next_image_id = 0;
    }

    pub(super) fn snap_image_cursor(&mut self, forward: bool) {
        for (range, _) in &self.image_markers {
            if range.start < self.input_cursor && self.input_cursor < range.end {
                self.input_cursor = if forward { range.end } else { range.start };
                break;
            }
        }
    }

    fn line_start(&self) -> usize {
        self.input[..self.input_cursor]
            .rfind('\n')
            .map_or(0, |index| index + 1)
    }

    fn line_end(&self) -> usize {
        self.input[self.input_cursor..]
            .find('\n')
            .map_or(self.input.len(), |index| self.input_cursor + index)
    }

    fn move_vertical(&mut self, up: bool) {
        let width = if self.input_width == 0 {
            usize::MAX
        } else {
            self.input_width
        };
        let (rows, (column, row)) = self.input_layout(width);
        let target = if up {
            row.saturating_sub(1)
        } else {
            (row + 1).min(rows.len() - 1)
        };
        if target == row {
            return;
        }
        let range = &rows[target];
        let line = Span::raw(&self.input[range.clone()]);
        let mut cells = 0;
        self.input_cursor = range.start;
        for grapheme in line.styled_graphemes(Style::default()) {
            cells += super::wrap::cell_width(&grapheme);
            if cells > column || cells >= width {
                break;
            }
            let end = self.input_cursor
                + self.input[self.input_cursor..range.end]
                    .find(grapheme.symbol)
                    .unwrap()
                + grapheme.symbol.len();
            if end == range.end && rows.get(target + 1).is_some_and(|next| next.start == end) {
                break;
            }
            self.input_cursor = end;
        }
    }

    pub fn input_layout(&self, width: usize) -> (Vec<Range<usize>>, (usize, usize)) {
        let width = width.max(1);
        let mut rows = Vec::new();
        let mut offset = 0;
        let mut cursor = (0, 0);
        for line in self.input.split('\n') {
            let end = offset + line.len();
            let span = Span::raw(line);
            let graphemes: Vec<_> = span.styled_graphemes(Style::default()).collect();
            let mut offsets = vec![offset];
            for grapheme in &graphemes {
                // Control characters are omitted by ratatui's grapheme iterator.
                offset +=
                    self.input[offset..end].find(grapheme.symbol).unwrap() + grapheme.symbol.len();
                offsets.push(offset);
            }
            *offsets.last_mut().unwrap() = end;
            let mut wrapped = super::wrap::rows(&graphemes, width, width).peekable();
            while let Some(range) = wrapped.next() {
                let start = offsets[range.start];
                let next = wrapped.peek().map_or(end + 1, |row| offsets[row.start]);
                if (start..next).contains(&self.input_cursor) {
                    let column = graphemes[range.clone()]
                        .iter()
                        .zip(&offsets[range.start + 1..=range.end])
                        .take_while(|&(_, &end)| end <= self.input_cursor)
                        .map(|(grapheme, _)| super::wrap::cell_width(grapheme))
                        .sum::<usize>();
                    if column >= width && wrapped.peek().is_none() {
                        rows.push(start..offsets[range.end]);
                        rows.push(end..end);
                        cursor = (0, rows.len() - 1);
                        break;
                    }
                    cursor = (column.min(width - 1), rows.len());
                }
                rows.push(start..offsets[range.end]);
            }
            offset = end + 1;
        }
        (rows, cursor)
    }
}

#[derive(Default)]
pub(super) enum Overlay {
    #[default]
    None,
    Models(super::models::ModelPicker),
    Skills(super::skill_picker::SkillPicker),
    Language(usize),
    Sessions(super::session_picker::Rows),
    Audit(super::approvals::AuditPicker),
}

impl Overlay {
    pub(super) fn is_open(&self) -> bool {
        !matches!(self, Self::None)
    }

    pub(super) fn models(&self) -> Option<&super::models::ModelPicker> {
        match self {
            Self::Models(value) => Some(value),
            _ => None,
        }
    }

    pub(super) fn models_mut(&mut self) -> Option<&mut super::models::ModelPicker> {
        match self {
            Self::Models(value) => Some(value),
            _ => None,
        }
    }

    pub(super) fn take_models(&mut self) -> Option<super::models::ModelPicker> {
        match std::mem::take(self) {
            Self::Models(value) => Some(value),
            other => {
                *self = other;
                None
            }
        }
    }

    pub(super) fn skills(&self) -> Option<&super::skill_picker::SkillPicker> {
        match self {
            Self::Skills(value) => Some(value),
            _ => None,
        }
    }

    pub(super) fn skills_mut(&mut self) -> Option<&mut super::skill_picker::SkillPicker> {
        match self {
            Self::Skills(value) => Some(value),
            _ => None,
        }
    }

    pub(super) fn language(&self) -> Option<usize> {
        match self {
            Self::Language(value) => Some(*value),
            _ => None,
        }
    }

    pub(super) fn take_language(&mut self) -> Option<usize> {
        match std::mem::take(self) {
            Self::Language(value) => Some(value),
            other => {
                *self = other;
                None
            }
        }
    }

    pub(super) fn sessions(&self) -> Option<&super::session_picker::Rows> {
        match self {
            Self::Sessions(value) => Some(value),
            _ => None,
        }
    }

    pub(super) fn sessions_mut(&mut self) -> Option<&mut super::session_picker::Rows> {
        match self {
            Self::Sessions(value) => Some(value),
            _ => None,
        }
    }

    pub(super) fn audit(&self) -> Option<&super::approvals::AuditPicker> {
        match self {
            Self::Audit(value) => Some(value),
            _ => None,
        }
    }

    pub(super) fn audit_mut(&mut self) -> Option<&mut super::approvals::AuditPicker> {
        match self {
            Self::Audit(value) => Some(value),
            _ => None,
        }
    }

    pub(super) fn take_audit(&mut self) -> Option<super::approvals::AuditPicker> {
        match std::mem::take(self) {
            Self::Audit(value) => Some(value),
            other => {
                *self = other;
                None
            }
        }
    }
}

#[derive(Default)]
pub struct App {
    pub language: Language,
    pub should_quit: bool,
    pub model: String,
    pub model_override: Option<String>,
    pub(super) overlay: Overlay,
    pub remote_environment: Option<String>,
    pub(super) remote_server: Option<String>,
    pub remote_connection: Option<&'static str>,
    pub remote_grant: Option<RemoteGrant>,
    pub remote_grant_scroll: usize,
    pub context_tokens: Option<u64>,
    pub(super) context_limit: Option<u64>,
    pub(super) context_compaction_threshold: Option<u64>,
    pub session_cost: Option<(f64, bool)>,
    pub(super) wakeup_countdown: Option<String>,
    pub(super) background_jobs: usize,
    pub(super) job_updates: HashMap<uuid::Uuid, serde_json::Value>,
    pub(super) session_generation: String,
    pub(super) stats_report: Option<String>,
    pub compacting: bool,
    pub compaction_progress: Option<crate::agent::CompactionProgress>,
    pub(super) composer: ComposerState,
    pub(super) recent: Option<super::session_picker::Rows>,
    pub sessions_loading: bool,
    pub sessions_error: Option<String>,
    pub sessions_more: bool,
    pub sessions_query: String,
    pub sessions_offset: usize,
    pub session_index: usize,
    pub session: Option<crate::agent::session::SessionId>,
    pub(super) session_title: Option<String>,
    pub versions: HashMap<usize, crate::agent::session::branches::MessageVersions>,
    pub navigation: super::navigation::Navigation,
    pub(super) transcript: TranscriptState,
    pub tools_expanded: bool,
    pub plan: Option<String>,
    pub plan_details: String,
    pub waiting_messages: Vec<String>,
    pub(super) question_picker: super::question_picker::Picker,
    pub(super) async_questions: Vec<crate::agent::tools::ask_user::VisibleQuestion>,
    pub(super) async_question_open: bool,
    pub(super) async_question_index: usize,
    pub(super) shown_async_answers: usize,
    pub(super) pending_question: Option<crate::agent::tools::ask_user::VisibleQuestion>,
    pub plan_completed: bool,
    pub generation_preview: String,
    pub shown_approvals: HashMap<String, String>,
    pub approval_session: Option<crate::agent::session::SessionId>,
    pub approval: Option<crate::agent::command_audit::CommandApproval>,
    pub approval_choice: Option<usize>,
    pub audit_mode: crate::agent::command_audit::CommandAuditMode,
    pub audit_session: Option<crate::agent::session::SessionId>,
    pub scroll: usize,
    pub view: super::view::View,
    pub copy_notice: Option<(String, std::time::Instant)>,
    pub animation_frame: usize,
    pub status: Status,
    pub task_started_at: Option<chrono::DateTime<chrono::Utc>>,
    pub(super) task_first_row: Option<usize>,
    pub task_finished_at: Option<chrono::DateTime<chrono::Utc>>,
}

pub struct RemoteGrant {
    pub details: String,
    pub choice: usize,
}

#[derive(Default)]
pub enum Status {
    #[default]
    Ready,
    Recovering,
    Working,
    Stopping,
    Stopped,
    Done,
    Error,
}

pub(super) struct QueuedDraft {
    request_id: uuid::Uuid,
    text: String,
    images: Vec<crate::agent::Image>,
    markers: Vec<(Range<usize>, Option<String>)>,
    next_image_id: usize,
}

#[derive(Default)]
pub(super) struct TranscriptState {
    pub messages: Vec<AppMessage>,
    /// Images in confirmed transcript rows, keyed by index in `messages`.
    pub history_images: HashMap<usize, Vec<crate::agent::Image>>,
    pub full_tools: HashMap<usize, String>,
    pub(super) job_rows: HashMap<usize, uuid::Uuid>,
    /// Ephemeral output for running tool rows, keyed by index in `messages`.
    pub(super) live_tools: HashMap<usize, crate::agent::tools::exec_command::LiveOutput>,
    pub streaming_message: Option<usize>,
    pub pending_tools: HashMap<String, usize>,
}

impl TranscriptState {
    pub fn finish_stream(&mut self, content: String) {
        if let Some(index) = self.streaming_message.take() {
            self.messages[index].content = content;
        } else {
            self.push_kodrik_message(content);
        }
    }

    pub fn push_kodrik_message(&mut self, content: String) {
        self.messages.push(AppMessage {
            role: AppMessageRole::Kodrik,
            content,
        });
    }

    pub fn push_tool_message(&mut self, content: String) {
        self.messages.push(AppMessage {
            role: AppMessageRole::Tool(ToolState::Running),
            content,
        });
    }

    pub(super) fn push_user(&mut self, content: String, images: Vec<crate::agent::Image>) {
        let index = self.messages.len();
        self.messages.push(AppMessage {
            role: AppMessageRole::User,
            content,
        });
        if !images.is_empty() {
            self.history_images.insert(index, images);
        }
    }

    pub(super) fn push_user_with_images(&mut self, text: &str, images: Vec<crate::agent::Image>) {
        self.push_user(super::waiting_summary(text, images.len()), images);
    }
}

pub(super) fn format_plan(
    language: Language,
    plan: crate::agent::tools::TaskPlan,
    plan_details: &mut String,
) -> (Option<String>, bool) {
    let completed = plan.is_completed();
    if plan.plan.is_empty() {
        return (None, completed);
    }
    use crate::agent::tools::StepStatus;
    let current = plan
        .plan
        .iter()
        .enumerate()
        .find(|(_, step)| step.status == StepStatus::InProgress)
        .or_else(|| {
            plan.plan
                .iter()
                .enumerate()
                .find(|(_, step)| step.status == StepStatus::Pending)
        })
        .unwrap_or((plan.plan.len() - 1, plan.plan.last().unwrap()));
    let marker = if completed { "✓" } else { "→" };
    let content = format!(
        "{} · {}/{} · {marker} {}",
        language.pick("Plan", "План"),
        current.0 + 1,
        plan.plan.len(),
        current
            .1
            .step
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    );
    let mut details = Vec::new();
    if let Some(explanation) = plan.explanation {
        details.push(explanation);
    }
    details.extend(plan.plan.iter().map(|step| {
        let marker = match step.status {
            StepStatus::Completed => "✓",
            StepStatus::InProgress => "→",
            StepStatus::Pending => "○",
        };
        format!("{marker} {}", step.step)
    }));
    *plan_details = details.join("\n");
    (Some(content), completed)
}

impl App {
    pub(super) fn recall_queue_key(&self, key: KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char('u' | 'U' | 'г' | 'Г'))
            && key.modifiers == KeyModifiers::CONTROL
            && key.kind == KeyEventKind::Press
            && !self.composer_has_overlay()
    }

    pub(super) fn remember_queued_draft(&mut self, request_id: uuid::Uuid, text: String) {
        // The inbox limits the number of waiting submissions. Keep no more drafts than that.
        if self.composer.recallable.len() == crate::agent::inbox::MAX_QUEUED_SUBMISSIONS {
            self.composer.recallable.remove(0);
        }
        self.composer.recallable.push(QueuedDraft {
            request_id,
            text,
            images: std::mem::take(&mut self.composer.input_images),
            markers: std::mem::take(&mut self.composer.image_markers),
            next_image_id: std::mem::take(&mut self.composer.next_image_id),
        });
    }

    pub(super) fn clear_queue_drafts(&mut self) {
        self.composer.recallable.clear();
    }

    pub(super) fn can_show_recall_hint(&self) -> bool {
        !self.composer_has_overlay()
            && self.composer.input.is_empty()
            && self.composer.input_images.is_empty()
            && !self.composer.recallable.is_empty()
            && !self.waiting_messages.is_empty()
    }

    pub(super) fn queued_draft_to_recall(&mut self) -> Option<uuid::Uuid> {
        let id = self.composer.recallable.last()?.request_id;
        if !self.composer.input.is_empty() || !self.composer.input_images.is_empty() {
            self.set_copy_notice(
                self.language
                    .pick(
                        "Clear the draft before recalling",
                        "Сначала очистите поле ввода",
                    )
                    .into(),
            );
            return None;
        }
        Some(id)
    }

    pub(super) fn finish_queue_recall(&mut self, recalled: bool) {
        if !recalled {
            self.clear_queue_drafts();
            self.set_copy_notice(
                self.language
                    .pick(
                        "Message already left the queue",
                        "Сообщение уже вышло из очереди",
                    )
                    .into(),
            );
            return;
        }
        let Some(draft) = self.composer.recallable.pop() else {
            return;
        };
        self.composer.input = draft.text;
        self.composer.input_cursor = self.composer.input.len();
        self.composer.input_images = draft.images;
        self.composer.image_markers = draft.markers;
        self.composer.next_image_id = draft.next_image_id;
        self.navigation.clear_history();
        self.composer.commands_dismissed = true;
        self.composer.command_index = 0;
        self.set_copy_notice(
            self.language
                .pick("Returned to draft", "Возвращено в поле ввода")
                .into(),
        );
    }

    pub(super) fn update_wakeup(
        &mut self,
        due: Option<chrono::DateTime<chrono::Utc>>,
        now: chrono::DateTime<chrono::Utc>,
    ) -> bool {
        let language = self.language;
        let next = due.map(|due| {
            let seconds = (due - now).num_seconds();
            if seconds <= 0 {
                return language.pick("Wakeup due", "Пробуждение сейчас").into();
            }
            let (amount, unit) = match seconds {
                86400.. => (seconds / 86400, language.pick("d", " д")),
                3600.. => (seconds / 3600, language.pick("h", " ч")),
                60.. => (seconds / 60, language.pick("m", " мин")),
                _ => (seconds, language.pick("s", " с")),
            };
            format!(
                "{} {amount}{unit}",
                language.pick("Wakeup in", "Пробуждение через")
            )
        });
        if self.wakeup_countdown == next {
            return false;
        }
        self.wakeup_countdown = next;
        true
    }

    pub(super) fn start_session_picker(&mut self) {
        self.sessions_query.clear();
        self.reset_session_results();
    }

    fn reset_session_results(&mut self) {
        self.overlay = Overlay::Sessions(Vec::new());
        self.session_index = 0;
        self.sessions_offset = 0;
        self.sessions_more = true;
        self.sessions_loading = false;
        self.sessions_error = None;
    }

    pub(super) fn append_session_query(&mut self, text: &str) {
        use crate::agent::session::picker::MAX_QUERY;
        let previous = self.sessions_query.len();
        for c in text.chars().filter(|c| !c.is_control()) {
            if self.sessions_query.len() + c.len_utf8() > MAX_QUERY {
                break;
            }
            self.sessions_query.push(c);
        }
        if self.sessions_query.len() != previous {
            self.reset_session_results();
        }
    }
    pub fn set_copy_notice(&mut self, text: String) {
        self.copy_notice = Some((
            text,
            std::time::Instant::now() + std::time::Duration::from_secs(3),
        ));
    }
    pub fn expire_copy_notice(&mut self, now: std::time::Instant) -> bool {
        if self
            .copy_notice
            .as_ref()
            .is_some_and(|(_, until)| now >= *until)
        {
            self.copy_notice = None;
            return true;
        }
        false
    }

    fn composer_has_overlay(&self) -> bool {
        self.remote_grant.is_some()
            || self.approval.is_some()
            || self.overlay.is_open()
            || self.navigation.selected.is_some()
            || self.navigation.editing.is_some()
    }

    fn file_token(&self) -> Option<(Range<usize>, &str)> {
        if self.composer_has_overlay()
            || self.composer.commands_dismissed
            || !self.composer.file_search.enabled()
        {
            return None;
        }
        let mut start = 0;
        let mut end = self.composer.input.len();
        for (marker, _) in &self.composer.image_markers {
            if marker.end <= self.composer.input_cursor {
                start = start.max(marker.end);
            } else if marker.start >= self.composer.input_cursor {
                end = end.min(marker.start);
            } else {
                return None;
            }
        }
        let (range, query) = super::file_search::token(
            &self.composer.input[start..end],
            self.composer.input_cursor - start,
        )?;
        Some((range.start + start..range.end + start, query))
    }

    pub(super) fn file_suggestions(
        &self,
    ) -> Option<(Option<super::file_search::Matches<'_>>, usize)> {
        let (_, query) = self.file_token()?;
        let matches = self.composer.file_search.matches(query);
        let index = matches.as_ref().map_or(0, |paths| {
            self.composer
                .command_index
                .min(paths.len().saturating_sub(1))
        });
        Some((matches, index))
    }

    pub(super) async fn refresh_file_search(&mut self) -> bool {
        let open = self.file_token().is_some();
        self.composer.file_search.refresh(open).await
    }

    pub(super) fn has_composer_suggestions(&self) -> bool {
        self.file_token().is_some() || self.command_suggestion().is_some()
    }

    #[cfg(test)]
    pub(super) fn enable_file_search_from(&mut self, files: Vec<String>) {
        self.composer.file_search = super::file_search::FileSearch::from_files(files);
    }

    fn update_file_search(&mut self, key: KeyEvent) -> bool {
        if !key.modifiers.is_empty()
            || !matches!(
                key.code,
                KeyCode::Esc | KeyCode::Tab | KeyCode::Enter | KeyCode::Up | KeyCode::Down
            )
        {
            return false;
        }
        let Some((range, query)) = self.file_token() else {
            return false;
        };
        if key.code == KeyCode::Esc {
            self.composer.commands_dismissed = true;
            self.composer.command_index = 0;
            self.navigation.escape = None;
            return true;
        }
        let Some(paths) = self.composer.file_search.matches(query) else {
            return true;
        };
        if paths.is_empty() {
            return true;
        }
        let index = self.composer.command_index.min(paths.len() - 1);
        match key.code {
            KeyCode::Tab | KeyCode::Enter => {
                let mut replacement = paths.path(index).to_owned();
                if !self.composer.input[range.end..].starts_with(char::is_whitespace) {
                    replacement.push(' ');
                }
                self.replace_input_range(range, &replacement);
                self.composer.commands_dismissed = true;
                self.composer.command_index = 0;
            }
            KeyCode::Up => self.composer.command_index = (index + paths.len() - 1) % paths.len(),
            KeyCode::Down => self.composer.command_index = (index + 1) % paths.len(),
            _ => unreachable!(),
        }
        true
    }

    pub fn command_suggestions(&self) -> Vec<(&'static str, &'static str)> {
        if self.composer_has_overlay() {
            return Vec::new();
        }
        let mut commands = vec![
            (
                "/new",
                self.language
                    .pick("Start a new session", "Начать новый сеанс"),
            ),
            (
                "/sessions",
                self.language.pick("Select a session", "Выбрать сеанс"),
            ),
            (
                "/models",
                self.language
                    .pick("Choose session model", "Выбрать модель сеанса"),
            ),
            (
                "/stats",
                self.language
                    .pick("Show session token usage", "Показать статистику токенов"),
            ),
            (
                "/language",
                self.language
                    .pick("Interface language: en|ru", "Язык интерфейса: en|ru"),
            ),
            (
                "/approvals",
                self.language.pick(
                    "Show pending tool calls: /approvals [SESSION_ID]",
                    "Ожидающие действия: /approvals [SESSION_ID]",
                ),
            ),
            (
                "/approve",
                self.language.pick(
                    "Allow one tool call: /approve ID",
                    "Разрешить одно действие: /approve ID",
                ),
            ),
            (
                "/deny",
                self.language.pick(
                    "Reject a tool call: /deny ID",
                    "Отклонить действие: /deny ID",
                ),
            ),
            (
                "/audit",
                self.language.pick(
                    "Choose tool mode: /audit [allow-all|review|ask|read-only|status] [SESSION_ID]",
                    "Выбор режима: /audit [allow-all|review|ask|read-only|status] [SESSION_ID]",
                ),
            ),
            (
                "/stop-job",
                self.language.pick(
                    "Stop a background command: /stop-job JOB_ID",
                    "Остановить фоновую команду: /stop-job JOB_ID",
                ),
            ),
            (
                "/skills",
                self.language
                    .pick("Select local skills", "Выбрать локальные скиллы"),
            ),
        ];
        if self.remote_environment.is_some() {
            commands.extend([
                (
                    "/attach",
                    self.language.pick(
                        "Connect local environment",
                        "Подключить локальное окружение",
                    ),
                ),
                (
                    "/detach",
                    self.language.pick(
                        "Disconnect local environment",
                        "Отключить локальное окружение",
                    ),
                ),
                (
                    "/worktree",
                    self.language.pick(
                        "Select this conversation's Git worktree",
                        "Выбрать Git worktree для этого диалога",
                    ),
                ),
                (
                    "/older",
                    self.language
                        .pick("Load older messages", "Загрузить предыдущие сообщения"),
                ),
                (
                    "/retry",
                    self.language
                        .pick("Retry the last request", "Повторить последний запрос"),
                ),
            ]);
        }
        let Some(query) = self
            .composer
            .input
            .strip_prefix('/')
            .filter(|_| !self.composer.commands_dismissed)
        else {
            return Vec::new();
        };
        let query = query.to_lowercase();
        let by_name = |name: &str| name[1..].starts_with(&query);
        let prefix = commands.iter().any(|(name, _)| by_name(name));
        commands.retain(|(name, description)| {
            if prefix {
                by_name(name)
            } else {
                query.chars().count() >= 2
                    && !query.contains(char::is_whitespace)
                    && description
                        .split(':')
                        .next()
                        .unwrap_or_default()
                        .to_lowercase()
                        .contains(&query)
            }
        });
        commands
    }

    pub fn command_suggestion(&self) -> Option<(&'static str, &'static str)> {
        let commands = self.command_suggestions();
        commands
            .get(
                self.composer
                    .command_index
                    .min(commands.len().saturating_sub(1)),
            )
            .copied()
    }

    fn replace_input_range(&mut self, mut range: Range<usize>, text: &str) {
        for (marker, _) in &self.composer.image_markers {
            if marker.start < range.end && range.start < marker.end {
                range.start = range.start.min(marker.start);
                range.end = range.end.max(marker.end);
            }
        }
        for index in (0..self.composer.image_markers.len()).rev() {
            let marker = &self.composer.image_markers[index].0;
            if marker.start < range.end && range.start < marker.end {
                self.composer.image_markers.remove(index);
                self.composer.input_images.remove(index);
            }
        }
        let removed = range.end - range.start;
        for (marker, _) in &mut self.composer.image_markers {
            if marker.start >= range.end {
                marker.start = marker.start - removed + text.len();
                marker.end = marker.end - removed + text.len();
            }
        }
        self.stats_report = None;
        self.composer.input.replace_range(range.clone(), text);
        self.composer.input_cursor = range.start + text.len();
    }

    pub fn insert_input(&mut self, text: &str) {
        if self.remote_grant.is_some()
            || self.approval.is_some()
            || self.overlay.audit().is_some()
            || self.overlay.models().is_some()
            || self.overlay.language().is_some()
            || self.navigation.selected.is_some()
        {
            return;
        }
        self.composer.commands_dismissed = false;
        self.composer.command_index = 0;
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        self.composer.snap_image_cursor(true);
        self.replace_input_range(
            self.composer.input_cursor..self.composer.input_cursor,
            &text,
        );
    }

    pub fn consume_pending_inputs(&mut self) -> bool {
        let pending = std::mem::take(&mut self.waiting_messages);
        let changed = !pending.is_empty();
        for content in pending {
            self.push_user_message(content);
        }
        changed
    }

    pub fn discard_pending_input(&mut self, text: &str, images: usize) {
        let summary = super::waiting_summary(text, images);
        if self.waiting_messages.last() == Some(&summary) {
            self.waiting_messages.pop();
        }
    }

    pub(super) fn start_pending_input(&mut self, input: &str) {
        if self.plan_completed {
            self.plan = None;
            self.plan_completed = false;
        }
        self.waiting_messages.push(super::waiting_summary(
            input,
            self.composer.input_images.len(),
        ));
        if !matches!(self.status, Status::Working) {
            self.task_started_at = Some(chrono::Utc::now());
            self.task_finished_at = None;
            self.task_first_row = Some(self.transcript.messages.len());
        }
        self.status = Status::Working;
        self.animation_frame = 0;
    }

    fn clear_completed_plan(&mut self) {
        if self.plan_completed {
            self.plan = None;
            self.plan_completed = false;
        }
    }

    pub fn push_user_message(&mut self, content: String) {
        self.clear_completed_plan();
        self.transcript.push_user(content, Vec::new());
    }

    pub(super) fn push_user_with_images(&mut self, text: &str, images: Vec<crate::agent::Image>) {
        self.clear_completed_plan();
        self.transcript.push_user_with_images(text, images);
    }

    pub fn update_plan(&mut self, plan: crate::agent::tools::TaskPlan) {
        (self.plan, self.plan_completed) = format_plan(self.language, plan, &mut self.plan_details);
    }

    pub fn push_kodrik_message(&mut self, content: String) {
        self.transcript.push_kodrik_message(content);
    }

    fn update_remote_grant(&mut self, key: KeyEvent) -> Option<String> {
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c' | 'C' | 'с' | 'С'))
        {
            self.should_quit = true;
            return None;
        }
        if !key.modifiers.is_empty() {
            return None;
        }
        let grant = self.remote_grant.as_mut()?;
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => grant.choice = grant.choice.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                grant.choice = grant.choice.saturating_add(1).min(1)
            }
            KeyCode::PageUp => {
                self.remote_grant_scroll = self.remote_grant_scroll.saturating_sub(10)
            }
            KeyCode::PageDown => {
                self.remote_grant_scroll = self.remote_grant_scroll.saturating_add(10)
            }
            KeyCode::Enter | KeyCode::Esc => {
                let allow = key.code == KeyCode::Enter && grant.choice == 0;
                self.remote_grant = None;
                self.remote_grant_scroll = 0;
                return Some(
                    if allow {
                        "/attach allow"
                    } else {
                        "/attach deny"
                    }
                    .into(),
                );
            }
            _ => {}
        }
        None
    }

    pub(super) fn update_with_mode(&mut self, key: KeyEvent) -> Option<(String, BusyMode)> {
        self.update_input_with_mode(key, true)
    }

    pub(super) fn update_input_with_mode(
        &mut self,
        key: KeyEvent,
        optimistic: bool,
    ) -> Option<(String, BusyMode)> {
        let mode = if key.code == KeyCode::Tab && matches!(self.status, Status::Working) {
            BusyMode::FollowUp
        } else {
            BusyMode::Steer
        };
        self.update_input(key, optimistic)
            .map(|input| (input, mode))
    }

    pub fn update(&mut self, key: KeyEvent) -> Option<String> {
        self.update_input(key, true)
    }

    fn update_input(&mut self, key: KeyEvent, optimistic: bool) -> Option<String> {
        if self.tool_details_key(key) {
            return None;
        }
        if matches!(key.code, KeyCode::Enter | KeyCode::Tab | KeyCode::Esc)
            && key.kind != KeyEventKind::Press
        {
            return None;
        }
        if self.remote_grant.is_some() {
            self.navigation.escape = None;
            return self.update_remote_grant(key);
        }
        if key.code != KeyCode::Esc
            || self.overlay.sessions().is_some()
            || self.overlay.audit().is_some()
            || self.overlay.models().is_some()
            || self.overlay.language().is_some()
            || self.approval.is_some()
        {
            self.navigation.escape = None;
        }
        if self.overlay.models().is_some() {
            return super::models::update_model_picker(self, key);
        }
        if self.overlay.audit().is_some() {
            return super::approvals::update_audit_picker(self, key);
        }
        if self.overlay.language().is_some() {
            if key.modifiers.contains(KeyModifiers::CONTROL)
                && matches!(key.code, KeyCode::Char('c' | 'C' | 'с' | 'С'))
            {
                self.should_quit = true;
            } else if key.modifiers.is_empty() {
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => self.overlay = Overlay::Language(0),
                    KeyCode::Down | KeyCode::Char('j') => self.overlay = Overlay::Language(1),
                    KeyCode::Esc => {
                        if self.overlay.language().is_some() {
                            self.overlay = Overlay::None;
                        }
                    }
                    KeyCode::Enter => {
                        let choice = self.overlay.take_language()?;
                        return Some(format!(
                            "/language {}",
                            if choice == 0 { "en" } else { "ru" }
                        ));
                    }
                    _ => {}
                }
            }
            return None;
        }
        if self.approval.is_some() {
            return super::approvals::update(self, key);
        }
        if let Some(sessions) = self.overlay.sessions() {
            let length = sessions.len();
            let control = key.modifiers.contains(KeyModifiers::CONTROL);
            let shortcut = control && !key.modifiers.contains(KeyModifiers::ALT);
            match key.code {
                KeyCode::Up if key.modifiers.is_empty() => {
                    self.session_index = self.session_index.saturating_sub(1)
                }
                KeyCode::Down if key.modifiers.is_empty() => {
                    self.session_index = (self.session_index + 1).min(length.saturating_sub(1))
                }
                KeyCode::Char('r' | 'R' | 'к' | 'К')
                    if shortcut
                        && key.kind == KeyEventKind::Press
                        && self.sessions_error.is_some() =>
                {
                    self.sessions_error = None;
                }
                KeyCode::Char('c' | 'C' | 'с' | 'С') if control => self.should_quit = true,
                KeyCode::Char('u' | 'U' | 'г' | 'Г')
                    if shortcut && !self.sessions_query.is_empty() =>
                {
                    self.sessions_query.clear();
                    self.reset_session_results();
                }
                KeyCode::Backspace if self.sessions_query.pop().is_some() => {
                    self.reset_session_results();
                }
                KeyCode::Char(c) if !control && !key.modifiers.contains(KeyModifiers::ALT) => {
                    self.append_session_query(&c.to_string());
                }
                KeyCode::Esc => {
                    if self.overlay.sessions().is_some() {
                        self.overlay = Overlay::None;
                    };
                    self.sessions_query.clear();
                    self.sessions_loading = false;
                    self.sessions_error = None;
                    self.sessions_more = false;
                }
                _ => {}
            }
            return None;
        }
        if self.update_file_search(key) {
            return None;
        }
        if let Some((command, _)) = self.command_suggestion()
            && self.navigation.editing.is_none()
            && key.modifiers.is_empty()
        {
            match key.code {
                KeyCode::Esc => {
                    self.composer.commands_dismissed = true;
                    return None;
                }
                KeyCode::Tab | KeyCode::Enter => {
                    if !self.composer.input_images.is_empty() {
                        return None;
                    }
                    self.composer.input = command.to_owned();
                    self.composer.input_cursor = self.composer.input.len();
                    self.composer.commands_dismissed = true;
                    if key.code == KeyCode::Tab {
                        return None;
                    }
                }
                KeyCode::Up | KeyCode::Down => {
                    let count = self.command_suggestions().len();
                    self.composer.command_index = if key.code == KeyCode::Down {
                        (self.composer.command_index + 1) % count
                    } else {
                        (self.composer.command_index + count - 1) % count
                    };
                    return None;
                }
                _ => {}
            }
        }
        if self.update_message_navigation(key) {
            return None;
        }
        if key.code == KeyCode::Tab
            && (!key.modifiers.is_empty()
                || self.navigation.editing.is_some()
                || self.composer.input.trim_start().starts_with('/'))
        {
            return None;
        }
        if matches!(key.code, KeyCode::Up | KeyCode::Down)
            && key.modifiers.is_empty()
            && self.navigation.editing.is_none()
        {
            let (rows, (_, row)) = self.composer.input_layout(self.composer.input_width.max(1));
            let previous = key.code == KeyCode::Up;
            if ((previous && row == 0) || (!previous && row + 1 == rows.len()))
                && self.recall_input(previous)
            {
                return None;
            }
        }
        match key.code {
            KeyCode::Char('c' | 'C' | 'с' | 'С')
                if key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                if self.composer.input.is_empty() && self.composer.input_images.is_empty() {
                    self.should_quit = true;
                } else {
                    self.navigation.clear_history();
                    self.composer.commands_dismissed = false;
                    self.composer.command_index = 0;
                    self.composer.input.clear();
                    self.composer.clear_input_images();
                    self.composer.input_cursor = 0;
                }
            }
            KeyCode::Enter
                if key
                    .modifiers
                    .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) =>
            {
                self.insert_input("\n");
            }
            KeyCode::Char('j' | 'J' | 'о' | 'О')
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                self.insert_input("\n");
            }
            KeyCode::Enter | KeyCode::Tab
                if (!matches!(self.status, Status::Recovering | Status::Stopping)
                    || super::approvals::is_command(&self.composer.input)
                    || super::is_stop_job(&self.composer.input))
                    && (!self.composer.input.trim().is_empty()
                        || !self.composer.input_images.is_empty()) =>
            {
                if !self.composer.input_images.is_empty()
                    && (matches!(
                        self.composer.input.split_whitespace().next(),
                        Some(
                            "/new"
                                | "/sessions"
                                | "/language"
                                | "/models"
                                | "/model"
                                | "/attach"
                                | "/detach"
                                | "/worktree"
                                | "/skills"
                                | "/stop-job"
                                | "/older"
                                | "/retry"
                        )
                    ) || self.composer.input.trim() == "/stats"
                        || super::approvals::is_command(self.composer.input.trim()))
                {
                    self.set_copy_notice(
                        self.language
                            .pick(
                                "Send or clear images before running a command",
                                "Отправьте или удалите изображения перед командой",
                            )
                            .into(),
                    );
                    return None;
                }
                if matches!(self.status, Status::Working)
                    && matches!(self.composer.input.trim(), "/new" | "/sessions")
                {
                    return None;
                }
                if self.navigation.editing.is_some()
                    && matches!(
                        self.composer.input.split_whitespace().next(),
                        Some("/models" | "/model")
                    )
                {
                    return None;
                }
                if self.navigation.editing.is_some() {
                    self.composer.input_cursor = 0;
                    return Some(std::mem::take(&mut self.composer.input));
                }
                self.stats_report = None;
                self.navigation.clear_history();
                let input = std::mem::take(&mut self.composer.input);
                self.composer.input_cursor = 0;
                let command = input.trim();
                if command == "/language" {
                    self.overlay = Overlay::Language(usize::from(self.language == Language::Ru));
                    return None;
                }
                if matches!(command, "/approve" | "/deny") {
                    return Some("/approvals".into());
                }
                if matches!(command, "/new" | "/sessions" | "/skills" | "/stats")
                    || (self.remote_environment.is_some()
                        && matches!(
                            command.split_whitespace().next(),
                            Some("/attach" | "/detach" | "/worktree" | "/older" | "/retry")
                        ))
                    || matches!(
                        command.split_whitespace().next(),
                        Some("/language" | "/models" | "/model")
                    )
                    || super::approvals::is_command(command)
                    || super::is_stop_job(command)
                {
                    return Some(command.to_owned());
                }
                if optimistic {
                    self.start_pending_input(&input);
                }
                return Some(input);
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.composer.commands_dismissed = false;
                self.composer.command_index = 0;
                self.insert_input(&c.to_string());
            }
            KeyCode::Backspace => {
                self.composer.commands_dismissed = false;
                self.composer.command_index = 0;
                if let Some(c) = self.composer.input[..self.composer.input_cursor]
                    .chars()
                    .next_back()
                {
                    self.replace_input_range(
                        self.composer.input_cursor - c.len_utf8()..self.composer.input_cursor,
                        "",
                    );
                }
            }
            KeyCode::Delete if self.composer.input_cursor < self.composer.input.len() => {
                self.composer.commands_dismissed = false;
                self.composer.command_index = 0;
                let end = self.composer.input_cursor
                    + self.composer.input[self.composer.input_cursor..]
                        .chars()
                        .next()
                        .unwrap()
                        .len_utf8();
                self.replace_input_range(self.composer.input_cursor..end, "");
            }
            KeyCode::Left => {
                if let Some(c) = self.composer.input[..self.composer.input_cursor]
                    .chars()
                    .next_back()
                {
                    self.composer.input_cursor -= c.len_utf8();
                }
            }
            KeyCode::Right => {
                if let Some(c) = self.composer.input[self.composer.input_cursor..]
                    .chars()
                    .next()
                {
                    self.composer.input_cursor += c.len_utf8();
                }
            }
            KeyCode::Home => self.composer.input_cursor = self.composer.line_start(),
            KeyCode::End => self.composer.input_cursor = self.composer.line_end(),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_add(10),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::Up | KeyCode::Down if !self.composer.input.is_empty() => {
                self.composer.move_vertical(key.code == KeyCode::Up);
            }
            KeyCode::Up => self.scroll = self.scroll.saturating_add(1),
            KeyCode::Down => self.scroll = self.scroll.saturating_sub(1),
            _ => {}
        }
        self.composer.snap_image_cursor(!matches!(
            key.code,
            KeyCode::Left | KeyCode::Home | KeyCode::Up
        ));
        None
    }
}

#[derive(Clone)]
pub struct AppMessage {
    pub role: AppMessageRole,
    pub content: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AppMessageRole {
    Kodrik,
    User,
    PendingUser,
    QuestionReply,
    Approval,
    Reasoning,
    Tool(ToolState),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToolState {
    Running,
    Success,
    Failed,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_pickers_replaces_the_previous_one() {
        let mut app = App {
            overlay: Overlay::Language(1),
            ..Default::default()
        };
        app.start_session_picker();
        assert_eq!(app.overlay.take_language(), None);
        assert!(app.overlay.sessions().unwrap().is_empty());
        key(&mut app, KeyCode::Esc);
        assert!(!app.overlay.is_open());
    }

    #[test]
    fn ctrl_u_recalls_latest_without_overwriting_a_draft() {
        let mut app = App::default();
        for letter in ['u', 'г'] {
            assert!(
                app.recall_queue_key(KeyEvent::new(KeyCode::Char(letter), KeyModifiers::CONTROL))
            );
        }
        assert!(!app.recall_queue_key(KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL)));
        assert!(!app.recall_queue_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE)));
        let first = uuid::Uuid::new_v4();
        let latest = uuid::Uuid::new_v4();
        app.remember_queued_draft(first, "first".into());
        app.remember_queued_draft(latest, "latest".into());
        app.insert_input("existing draft");
        assert_eq!(app.queued_draft_to_recall(), None);
        assert_eq!(app.composer.input, "existing draft");
        app.composer.input.clear();
        app.composer.input_cursor = 0;
        assert_eq!(app.queued_draft_to_recall(), Some(latest));
        app.finish_queue_recall(true);
        assert_eq!(app.composer.input, "latest");
        assert_eq!(app.composer.input_cursor, app.composer.input.len());
        app.composer.input.clear();
        assert_eq!(app.queued_draft_to_recall(), Some(first));
        app.finish_queue_recall(false);
        assert!(app.composer.input.is_empty());
    }

    #[test]
    fn tab_submits_a_draft_as_a_follow_up_only_while_working() {
        for (status, code, expected) in [
            (Status::Ready, KeyCode::Tab, BusyMode::Steer),
            (Status::Working, KeyCode::Tab, BusyMode::FollowUp),
            (Status::Working, KeyCode::Enter, BusyMode::Steer),
        ] {
            let mut app = App {
                status,
                ..Default::default()
            };
            app.insert_input("next message");
            assert_eq!(
                app.update_with_mode(KeyEvent::new(code, KeyModifiers::NONE)),
                Some(("next message".into(), expected))
            );
            assert!(app.composer.input.is_empty());
            assert_eq!(app.waiting_messages, ["next message"]);
        }
    }

    #[test]
    fn model_commands_cannot_replace_an_edited_message() {
        let mut app = App::default();
        app.navigation.editing = Some(super::super::navigation::Edit {
            source: None,
            user_turn: 0,
        });
        app.composer.input = "/models".into();
        assert_eq!(
            app.update(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            None
        );
        assert_eq!(app.composer.input, "/models");
    }

    #[test]
    fn models_command_does_not_enqueue_a_user_message() {
        let mut app = App::default();
        app.insert_input("/models");
        assert_eq!(
            app.update(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
                .as_deref(),
            Some("/models")
        );
        assert!(app.waiting_messages.is_empty());
        assert!(matches!(app.status, Status::Ready));
    }

    #[test]
    fn failed_submission_removes_only_its_own_pending_input() {
        let mut app = App::default();
        app.waiting_messages = vec!["earlier".into(), "failed\n[Images: 1]".into()];
        app.discard_pending_input("failed", 1);
        assert_eq!(app.waiting_messages, ["earlier"]);
        app.discard_pending_input("unrelated", 0);
        assert_eq!(app.waiting_messages, ["earlier"]);
        app.waiting_messages.push("earlier".into());
        app.discard_pending_input("earlier", 0);
        assert_eq!(app.waiting_messages, ["earlier"]);
    }

    #[test]
    fn copy_notice_expires_and_replacement_gets_its_own_deadline() {
        let mut app = App::default();
        app.set_copy_notice("First copy".into());
        let first_deadline = app.copy_notice.as_ref().unwrap().1;
        assert!(!app.expire_copy_notice(first_deadline - std::time::Duration::from_millis(1)));
        assert!(app.copy_notice.is_some());
        app.set_copy_notice("Second copy".into());
        assert!(!app.expire_copy_notice(first_deadline));
        let second_deadline = app.copy_notice.as_ref().unwrap().1;
        assert_eq!(app.copy_notice.as_ref().unwrap().0, "Second copy");
        assert!(app.expire_copy_notice(second_deadline));
        assert!(app.copy_notice.is_none());
        assert!(!app.expire_copy_notice(second_deadline));
    }

    #[test]
    fn file_search_completes_at_caret_without_submitting() {
        for accept in [KeyCode::Tab, KeyCode::Enter] {
            let mut app = App::default();
            app.enable_file_search_from(vec!["docs/ответ.md".into(), "src/ответ.rs".into()]);
            app.insert_input("Проверь @отвZZ пожалуйста");
            app.composer.input_cursor = "Проверь @отв".len();
            assert_eq!(key(&mut app, KeyCode::Down), None);
            assert_eq!(key(&mut app, accept), None);
            assert_eq!(app.composer.input, "Проверь src/ответ.rs пожалуйста");
            assert!(app.waiting_messages.is_empty());
            assert!(app.file_suggestions().is_none());
        }
    }

    #[test]
    fn file_search_escape_preserves_working_draft_and_email_is_not_a_query() {
        let mut app = App {
            status: Status::Working,
            ..App::default()
        };
        app.enable_file_search_from(vec!["src/mail.rs".into()]);
        app.insert_input("user@mail");
        assert!(app.file_suggestions().is_none());
        app.insert_input(" @mail");
        assert!(app.file_suggestions().is_some());
        assert_eq!(key(&mut app, KeyCode::Esc), None);
        assert_eq!(app.composer.input, "user@mail @mail");
        assert!(matches!(app.status, Status::Working));
        assert!(app.file_suggestions().is_none());
        key(&mut app, KeyCode::Backspace);
        assert!(app.file_suggestions().is_some());
    }

    #[test]
    fn file_search_enter_does_not_send_when_there_are_no_matches() {
        let mut app = App::default();
        app.enable_file_search_from(vec![]);
        app.insert_input("@missing");
        assert_eq!(key(&mut app, KeyCode::Enter), None);
        assert_eq!(app.composer.input, "@missing");
        key(&mut app, KeyCode::Esc);
        assert_eq!(key(&mut app, KeyCode::Enter).as_deref(), Some("@missing"));
    }

    fn key(app: &mut App, code: KeyCode) -> Option<String> {
        app.update(KeyEvent::new(code, KeyModifiers::NONE))
    }

    #[test]
    fn remote_grant_denies_by_default_and_keeps_chat_input_untouched() {
        let mut app = App {
            remote_grant: Some(RemoteGrant {
                details: "manifest".into(),
                choice: 1,
            }),
            composer: crate::commands::tui::app::ComposerState {
                input: "/audit trusted".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        app.insert_input("pasted");
        key(&mut app, KeyCode::Char('x'));
        assert_eq!(app.composer.input, "/audit trusted");
        assert!(app.command_suggestions().is_empty());
        assert_eq!(
            key(&mut app, KeyCode::Enter).as_deref(),
            Some("/attach deny")
        );
        assert!(app.remote_grant.is_none());
        assert!(app.transcript.messages.is_empty());
        assert_eq!(
            app.audit_mode,
            crate::agent::command_audit::CommandAuditMode::default()
        );
    }

    #[test]
    fn remote_grant_keyboard_choices_scroll_and_escape_are_local() {
        for up in [KeyCode::Up, KeyCode::Char('k')] {
            let mut app = App {
                remote_grant: Some(RemoteGrant {
                    details: "manifest".into(),
                    choice: 1,
                }),
                overlay: Overlay::Audit(super::super::approvals::AuditPicker {
                    session: None,
                    choice: 0,
                }),
                ..Default::default()
            };
            key(&mut app, up);
            assert_eq!(app.remote_grant.as_ref().unwrap().choice, 0);
            key(&mut app, KeyCode::PageDown);
            assert_eq!(app.remote_grant_scroll, 10);
            key(&mut app, KeyCode::PageUp);
            assert_eq!(app.remote_grant_scroll, 0);
            assert_eq!(
                key(&mut app, KeyCode::Enter).as_deref(),
                Some("/attach allow")
            );
            assert!(app.overlay.audit().is_some());
        }
        for down in [KeyCode::Down, KeyCode::Char('j'), KeyCode::Esc] {
            let mut app = App {
                remote_grant: Some(RemoteGrant {
                    details: "manifest".into(),
                    choice: 0,
                }),
                ..Default::default()
            };
            key(&mut app, down);
            if down != KeyCode::Esc {
                assert_eq!(
                    key(&mut app, KeyCode::Enter).as_deref(),
                    Some("/attach deny")
                );
            } else {
                assert!(app.remote_grant.is_none());
            }
        }
        let mut app = App {
            remote_grant: Some(RemoteGrant {
                details: "manifest".into(),
                choice: 1,
            }),
            ..Default::default()
        };
        assert!(
            app.update(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL))
                .is_none()
        );
        assert!(app.should_quit);
    }

    #[test]
    fn sending_pasted_text_keeps_whitespace_but_local_commands_are_normalized() {
        let pasted = "    first line\n\tsecond line\n\n  third line  \n";
        let mut app = App::default();
        app.insert_input(pasted);
        assert_eq!(key(&mut app, KeyCode::Enter).as_deref(), Some(pasted));
        assert_eq!(app.waiting_messages.last().unwrap(), pasted);
        app.insert_input("  /audit ask  ");
        assert_eq!(key(&mut app, KeyCode::Enter).as_deref(), Some("/audit ask"));
    }

    #[test]
    fn sending_a_request_clears_only_completed_plans() {
        for (status, expected) in [
            ("pending", Some("Plan · 1/1 · → Inspect")),
            ("in_progress", Some("Plan · 1/1 · → Inspect")),
            ("completed", None),
        ] {
            let mut app = App::default();
            app.update_plan(
                crate::agent::tools::TaskPlan::parse(serde_json::json!({
                    "plan": [{"step": "Inspect", "status": status}]
                }))
                .unwrap(),
            );
            app.insert_input("next request");
            assert_eq!(
                key(&mut app, KeyCode::Enter).as_deref(),
                Some("next request")
            );
            assert_eq!(app.plan.as_deref(), expected, "{status}");
            assert_eq!(app.waiting_messages.last().unwrap(), "next request");
        }
    }

    #[test]
    fn local_commands_and_unsent_input_keep_completed_plans() {
        for input in ["/language ru", "/audit status", "/sessions", "   "] {
            let mut app = App::default();
            app.update_plan(
                crate::agent::tools::TaskPlan::parse(serde_json::json!({
                    "plan": [{"step": "Inspect", "status": "completed"}]
                }))
                .unwrap(),
            );
            app.insert_input(input);
            assert_eq!(app.plan.as_deref(), Some("Plan · 1/1 · ✓ Inspect"));
            key(&mut app, KeyCode::Enter);
            assert_eq!(app.plan.as_deref(), Some("Plan · 1/1 · ✓ Inspect"));
            assert!(app.transcript.messages.is_empty());
        }
    }

    #[test]
    fn recall_only_replaces_multiline_input_at_its_outer_rows() {
        let mut app = App {
            composer: crate::commands::tui::app::ComposerState {
                input_width: 80,
                ..Default::default()
            },
            ..Default::default()
        };
        app.push_user_message("earlier".into());
        app.insert_input("top\nbottom");
        key(&mut app, KeyCode::Up);
        assert_eq!(app.composer.input, "top\nbottom");
        assert!(app.composer.input_cursor <= 3);
        let cursor = app.composer.input_cursor;
        key(&mut app, KeyCode::Up);
        assert_eq!(app.composer.input, "earlier");
        key(&mut app, KeyCode::Down);
        assert_eq!(app.composer.input, "top\nbottom");
        assert_eq!(app.composer.input_cursor, cursor);
    }

    #[test]
    fn double_escape_ignores_repeats_and_an_expired_first_press() {
        let mut app = App::default();
        app.push_user_message("earlier".into());
        key(&mut app, KeyCode::Esc);
        app.update(KeyEvent::new_with_kind(
            KeyCode::Esc,
            KeyModifiers::NONE,
            KeyEventKind::Repeat,
        ));
        assert!(app.navigation.selected.is_none());
        app.navigation.escape = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        key(&mut app, KeyCode::Esc);
        assert!(app.navigation.selected.is_none());
        key(&mut app, KeyCode::Char('x'));
        key(&mut app, KeyCode::Esc);
        assert!(app.navigation.selected.is_none());
        key(&mut app, KeyCode::Esc);
        assert!(app.navigation.selected.is_some());
    }

    #[test]
    fn history_recall_restores_the_draft_and_does_not_change_messages() {
        let mut app = App {
            composer: crate::commands::tui::app::ComposerState {
                input_width: 80,
                ..Default::default()
            },
            ..Default::default()
        };
        app.push_user_message("first".into());
        app.push_kodrik_message("answer".into());
        app.push_user_message("second".into());
        app.insert_input("draft");
        app.composer.input_cursor = 2;
        key(&mut app, KeyCode::Up);
        assert_eq!(app.composer.input, "second");
        key(&mut app, KeyCode::Up);
        assert_eq!(app.composer.input, "first");
        key(&mut app, KeyCode::Up);
        assert_eq!(app.composer.input, "first");
        key(&mut app, KeyCode::Down);
        assert_eq!(app.composer.input, "second");
        key(&mut app, KeyCode::Down);
        assert_eq!(app.composer.input, "draft");
        assert_eq!(app.composer.input_cursor, 2);
        assert_eq!(app.transcript.messages.len(), 3);
        assert_eq!(app.transcript.messages[0].content, "first");
    }

    #[test]
    fn double_escape_selects_a_user_turn_and_enter_opens_it_for_editing() {
        let mut app = App {
            composer: crate::commands::tui::app::ComposerState {
                input_width: 80,
                ..Default::default()
            },
            ..Default::default()
        };
        app.push_user_message("first".into());
        app.push_kodrik_message("answer".into());
        app.push_user_message("second".into());
        app.insert_input("draft");
        key(&mut app, KeyCode::Esc);
        key(&mut app, KeyCode::Esc);
        key(&mut app, KeyCode::Char('k'));
        key(&mut app, KeyCode::Char('j'));
        key(&mut app, KeyCode::Up);
        assert_eq!(key(&mut app, KeyCode::Enter), None);
        assert_eq!(app.composer.input, "first");
        assert_eq!(app.transcript.messages.len(), 3);
        app.insert_input(" edited");
        key(&mut app, KeyCode::Esc);
        assert_eq!(app.composer.input, "draft");
        assert_eq!(app.composer.input_cursor, 5);
        key(&mut app, KeyCode::Esc);
        key(&mut app, KeyCode::Esc);
        assert_eq!(key(&mut app, KeyCode::Enter), None);
        app.insert_input(" edited");
        assert_eq!(
            key(&mut app, KeyCode::Enter).as_deref(),
            Some("second edited")
        );
        assert_eq!(
            app.transcript.messages.len(),
            3,
            "edits are displayed only after durable admission"
        );
    }

    #[test]
    fn jk_remains_text_in_the_composer_and_session_search() {
        let mut app = App::default();
        key(&mut app, KeyCode::Char('j'));
        key(&mut app, KeyCode::Char('k'));
        app.update(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL));
        assert_eq!(app.composer.input, "jk\n");
        app.overlay = Overlay::Sessions(vec![
            (
                crate::agent::session::SessionId::new("one"),
                crate::commands::tui::session_picker::Entry::new("one".into(), None, false),
            ),
            (
                crate::agent::session::SessionId::new("two"),
                crate::commands::tui::session_picker::Entry::new("two".into(), None, false),
            ),
        ]);
        key(&mut app, KeyCode::Down);
        assert_eq!(app.session_index, 1);
        key(&mut app, KeyCode::Char('j'));
        key(&mut app, KeyCode::Char('k'));
        assert_eq!(app.session_index, 0);
        assert_eq!(app.sessions_query, "jk");
        assert_eq!(app.composer.input, "jk\n");
    }

    #[test]
    fn f2_leaves_the_composer_active() {
        let mut app = App::default();
        app.insert_input("draft");
        app.composer.input_cursor = 2;
        app.scroll = 7;
        assert_eq!(key(&mut app, KeyCode::F(2)), None);
        app.insert_input("x");
        assert_eq!(app.composer.input, "drxaft");
        assert_eq!(app.composer.input_cursor, 3);
        assert_eq!(app.scroll, 7);
    }

    #[test]
    fn language_commands_are_local_even_while_working() {
        for input in ["/language ru", "/language en", "/language de"] {
            let mut app = App {
                language: Language::Ru,
                status: Status::Working,
                ..Default::default()
            };
            app.insert_input(input);
            assert_eq!(key(&mut app, KeyCode::Enter).as_deref(), Some(input));
            assert!(app.transcript.messages.is_empty());
            assert!(matches!(app.status, Status::Working));
            assert!(app.composer.input.is_empty());
        }
        let mut app = App {
            language: Language::Ru,
            ..Default::default()
        };
        app.insert_input("/l");
        assert_eq!(
            app.command_suggestion(),
            Some(("/language", "Язык интерфейса: en|ru"))
        );
        assert!(key(&mut app, KeyCode::Enter).is_none());
        assert!(app.composer.input.is_empty());
        key(&mut app, KeyCode::Up);
        assert_eq!(
            key(&mut app, KeyCode::Enter).as_deref(),
            Some("/language en")
        );
    }

    #[test]
    fn slash_enter_executes_selected_command_in_one_press_without_chat_submission() {
        for (input, expected) in [
            ("/n", "/new"),
            ("/ses", "/sessions"),
            ("/sta", "/stats"),
            ("/stats", "/stats"),
            ("/aud", "/audit"),
            ("/approvals", "/approvals"),
            ("/approve", "/approvals"),
            ("/deny", "/approvals"),
            ("/approve request-id", "/approve request-id"),
            ("/deny request-id", "/deny request-id"),
        ] {
            let mut app = App::default();
            app.insert_input(input);
            assert_eq!(
                key(&mut app, KeyCode::Enter).as_deref(),
                Some(expected),
                "{input}"
            );
            assert!(app.composer.input.is_empty());
            assert!(app.transcript.messages.is_empty());
            assert!(matches!(app.status, Status::Ready));
            assert!(
                app.update(KeyEvent::new_with_kind(
                    KeyCode::Enter,
                    KeyModifiers::NONE,
                    KeyEventKind::Repeat
                ))
                .is_none()
            );
        }
    }

    #[test]
    fn language_picker_requires_separate_press_and_supports_cancel() {
        let mut app = App::default();
        app.insert_input("/lang");
        assert!(key(&mut app, KeyCode::Enter).is_none());
        assert!(app.composer.input.is_empty());
        app.insert_input("ignored paste");
        assert!(app.composer.input.is_empty());
        assert!(
            app.update(KeyEvent::new_with_kind(
                KeyCode::Enter,
                KeyModifiers::NONE,
                KeyEventKind::Repeat
            ))
            .is_none()
        );
        key(&mut app, KeyCode::Down);
        assert_eq!(
            key(&mut app, KeyCode::Enter).as_deref(),
            Some("/language ru")
        );
        app.insert_input("/language");
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Esc);
        assert!(key(&mut app, KeyCode::Enter).is_none());
        assert!(app.transcript.messages.is_empty());
    }

    #[test]
    fn russian_ctrl_shortcuts_retry_clear_and_insert_newline() {
        let mut app = App {
            overlay: Overlay::Sessions(vec![]),
            sessions_error: Some("offline".into()),
            sessions_query: "запрос".into(),
            ..Default::default()
        };
        app.update(KeyEvent::new(KeyCode::Char('к'), KeyModifiers::CONTROL));
        assert!(app.sessions_error.is_none());
        app.update(KeyEvent::new(KeyCode::Char('г'), KeyModifiers::CONTROL));
        assert!(app.sessions_query.is_empty());
        key(&mut app, KeyCode::Esc);
        app.insert_input("текст");
        app.update(KeyEvent::new(KeyCode::Char('о'), KeyModifiers::CONTROL));
        assert_eq!(app.composer.input, "текст\n");
    }

    #[test]
    fn session_picker_retry_and_cancel_do_not_change_chat_status() {
        let mut app = App {
            overlay: Overlay::Sessions(vec![]),
            sessions_loading: true,
            sessions_error: Some("offline".into()),
            sessions_more: true,
            status: Status::Working,
            ..Default::default()
        };
        app.update(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
        assert!(app.sessions_error.is_none());
        assert!(matches!(app.status, Status::Working));
        assert!(app.transcript.messages.is_empty());
        key(&mut app, KeyCode::Esc);
        assert!(app.overlay.sessions().is_none());
        assert!(!app.sessions_loading);
        assert!(app.sessions_error.is_none());
        assert!(!app.sessions_more);
    }

    #[test]
    fn remote_commands_are_suggested_and_execute_only_in_remote_mode() {
        for command in ["/attach", "/detach", "/older", "/retry"] {
            let mut app = App::default();
            app.insert_input(command);
            assert!(app.command_suggestions().is_empty());
            app.remote_environment = Some("laptop".into());
            assert_eq!(app.command_suggestion().unwrap().0, command);
            assert_eq!(key(&mut app, KeyCode::Enter).as_deref(), Some(command));
            assert!(app.transcript.messages.is_empty());
            assert!(matches!(app.status, Status::Ready));
        }
    }

    #[test]
    fn slash_suggestions_do_not_consume_typed_letters() {
        for remote_environment in [None, Some("laptop".into())] {
            let mut app = App {
                remote_environment,
                ..Default::default()
            };
            for c in "/sk".chars() {
                key(&mut app, KeyCode::Char(c));
            }
            assert_eq!(app.composer.input, "/sk");
            assert_eq!(
                app.command_suggestion().map(|(name, _)| name),
                Some("/skills")
            );
        }
        let mut app = App::default();
        for c in "/sj".chars() {
            key(&mut app, KeyCode::Char(c));
        }
        assert_eq!(app.composer.input, "/sj");
    }

    #[test]
    fn sessions_command_and_picker_navigation() {
        let mut app = App::default();
        app.insert_input("/");
        assert_eq!(app.command_suggestions().len(), 11);
        key(&mut app, KeyCode::Down);
        assert_eq!(app.command_suggestion().unwrap().0, "/sessions");
        key(&mut app, KeyCode::Up);
        assert_eq!(app.command_suggestion().unwrap().0, "/new");
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Tab);
        assert_eq!(key(&mut app, KeyCode::Enter).as_deref(), Some("/sessions"));
        assert!(app.transcript.messages.is_empty());
        assert!(matches!(app.status, Status::Ready));
        app.insert_input("/s");
        assert_eq!(
            app.command_suggestions(),
            vec![
                ("/sessions", "Select a session"),
                ("/stats", "Show session token usage"),
                ("/stop-job", "Stop a background command: /stop-job JOB_ID"),
                ("/skills", "Select local skills")
            ]
        );
        assert_eq!(key(&mut app, KeyCode::Enter).as_deref(), Some("/sessions"));
        app.status = Status::Working;
        app.insert_input("/ses");
        assert!(key(&mut app, KeyCode::Enter).is_none());
        assert_eq!(app.composer.input, "/sessions");
        app.status = Status::Ready;
        app.overlay = Overlay::Sessions(vec![
            (
                crate::agent::session::SessionId::new("one"),
                crate::commands::tui::session_picker::Entry::new("First".into(), None, false),
            ),
            (
                crate::agent::session::SessionId::new("two"),
                crate::commands::tui::session_picker::Entry::new("Second".into(), None, false),
            ),
        ]);
        key(&mut app, KeyCode::Up);
        assert_eq!(app.session_index, 0);
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Down);
        assert_eq!(app.session_index, 1);
        key(&mut app, KeyCode::Char('x'));
        assert_eq!(app.composer.input, "/sessions");
        key(&mut app, KeyCode::Esc);
        assert!(app.overlay.sessions().is_none());
        app.overlay = Overlay::Sessions(vec![]);
        app.session_index = 0;
        key(&mut app, KeyCode::Down);
        assert_eq!(app.session_index, 0);
        key(&mut app, KeyCode::Esc);
        assert!(app.overlay.sessions().is_none());
    }

    #[test]
    fn stop_job_is_a_tui_command_not_a_queued_message() {
        let mut app = App {
            status: Status::Working,
            ..Default::default()
        };
        let input = format!("/stop-job {}", uuid::Uuid::new_v4());
        app.insert_input(&input);
        assert_eq!(
            key(&mut app, KeyCode::Enter).as_deref(),
            Some(input.as_str())
        );
        assert!(app.waiting_messages.is_empty());
        assert!(matches!(app.status, Status::Working));
    }

    #[test]
    fn slash_menu_filters_completes_dismisses_and_preserves_busy_guard() {
        for input in ["", "hello/", " /", "/unknown", "/new argument", "/n\n"] {
            let mut app = App::default();
            app.insert_input(input);
            assert!(app.command_suggestion().is_none(), "{input:?}");
        }
        for accept in [KeyCode::Tab] {
            let mut app = App::default();
            key(&mut app, KeyCode::Char('/'));
            assert_eq!(app.command_suggestion().unwrap().0, "/new");
            key(&mut app, KeyCode::Down);
            key(&mut app, KeyCode::Up);
            assert_eq!(app.composer.input_cursor, 1);
            key(&mut app, KeyCode::Char('n'));
            assert!(key(&mut app, accept).is_none());
            assert_eq!(app.composer.input, "/new");
            assert_eq!(app.composer.input_cursor, 4);
            assert!(app.transcript.messages.is_empty());
            assert!(app.command_suggestion().is_none());
            app.status = Status::Working;
            assert!(key(&mut app, KeyCode::Enter).is_none());
            assert_eq!(app.composer.input, "/new");
            app.status = Status::Ready;
            assert_eq!(key(&mut app, KeyCode::Enter).as_deref(), Some("/new"));
            key(&mut app, KeyCode::Char('/'));
            assert!(app.command_suggestion().is_some());
            key(&mut app, KeyCode::Esc);
            assert!(app.command_suggestion().is_none());
            assert_eq!(app.composer.input, "/");
            key(&mut app, KeyCode::Char('n'));
            assert!(app.command_suggestion().is_some());
        }
    }

    #[test]
    fn command_approval_input_is_local_even_during_recovery() {
        for status in [Status::Ready, Status::Working, Status::Recovering] {
            let mut app = App {
                status,
                ..Default::default()
            };
            for input in [
                "/approve request-id",
                "/deny request-id",
                "/approvals",
                "/audit off",
                "/audit on",
                "/audit status",
            ] {
                app.insert_input(input);
                assert_eq!(key(&mut app, KeyCode::Enter).as_deref(), Some(input));
                assert!(
                    app.transcript.messages.is_empty(),
                    "approval controls must not become model input"
                );
            }
        }
    }

    #[test]
    fn ctrl_c_clears_nonempty_input_then_quits() {
        for c in ['c', 'C', 'с', 'С'] {
            for text in ["Привет\nмир", " \n "] {
                let mut app = App::default();
                app.status = Status::Working;
                app.insert_input(text);
                key(&mut app, KeyCode::Left);
                let ctrl_c = KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
                assert!(app.update(ctrl_c).is_none());
                assert!(app.composer.input.is_empty());
                assert_eq!(app.composer.input_cursor, 0);
                assert!(!app.should_quit);
                assert!(matches!(app.status, Status::Working));
                assert!(app.update(ctrl_c).is_none());
                assert!(app.should_quit);
            }
        }
    }

    #[test]
    fn visual_wrap_preserves_text_and_maps_cursor_and_navigation() {
        for (text, width, expected, cursor) in [
            ("abcdef", 4, vec!["abcd", "ef"], (2, 1)),
            ("abcd", 4, vec!["abcd", ""], (0, 1)),
            ("ab\n", 4, vec!["ab", ""], (0, 1)),
            ("abcd\nx", 4, vec!["abcd", "x"], (1, 1)),
            ("я界🙂!", 4, vec!["я界", "🙂!"], (3, 1)),
            ("a👩‍💻bc", 4, vec!["a👩‍💻b", "c"], (1, 1)),
            ("a  bc", 3, vec!["a  ", "bc"], (2, 1)),
            ("да слово!", 8, vec!["да ", "слово!"], (6, 1)),
            ("abcd efgh", 4, vec!["abcd", "efgh", ""], (0, 2)),
            ("ok abcdefgh", 6, vec!["ok ", "abcdef", "gh"], (2, 2)),
            ("да\u{a0}слово!", 8, vec!["да\u{a0}слово", "!"], (1, 1)),
        ] {
            let mut app = App::default();
            app.insert_input(text);
            let (rows, position) = app.composer.input_layout(width);
            assert_eq!(
                rows.iter()
                    .map(|r| &app.composer.input[r.clone()])
                    .collect::<Vec<_>>(),
                expected
            );
            assert_eq!(position, cursor);
            assert_eq!(app.composer.input, text);
        }
        let mut app = App::default();
        app.composer.input_width = 4;
        app.insert_input("abcdefghij");
        key(&mut app, KeyCode::Up);
        assert_eq!(app.composer.input_cursor, 6);
        key(&mut app, KeyCode::Up);
        assert_eq!(app.composer.input_cursor, 2);
        key(&mut app, KeyCode::Down);
        assert_eq!(app.composer.input_cursor, 6);
        key(&mut app, KeyCode::Char('!'));
        assert_eq!(app.composer.input, "abcdef!ghij");
        app.composer.input_cursor = 4;
        assert_eq!(app.composer.input_layout(4).1, (0, 1));
        assert_eq!(app.composer.input_layout(8).1, (4, 0));
    }

    #[test]
    fn up_from_a_wrapped_word_moves_to_the_shorter_row() {
        let mut app = App {
            composer: crate::commands::tui::app::ComposerState {
                input_width: 8,
                ..Default::default()
            },
            ..Default::default()
        };
        app.insert_input("да слово!");
        key(&mut app, KeyCode::Up);
        assert_eq!(app.composer.input_layout(8).1, (2, 0));
        key(&mut app, KeyCode::Down);
        assert_eq!(app.composer.input_layout(8).1, (2, 1));
    }

    #[test]
    fn edit_unicode_at_cursor_and_submit_multiline_input() {
        let mut app = App::default();
        app.insert_input("Привет🙂");
        key(&mut app, KeyCode::Left);
        key(&mut app, KeyCode::Backspace);
        key(&mut app, KeyCode::Char('т'));
        key(&mut app, KeyCode::Delete);
        assert_eq!(app.composer.input, "Привет");
        app.update(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
        app.insert_input("мир\r\n三\r!");
        assert_eq!(app.composer.input, "Привет\nмир\n三\n!");
        key(&mut app, KeyCode::Home);
        app.insert_input("новый ");
        key(&mut app, KeyCode::End);
        let expected = "Привет\nмир\n三\nновый !";
        assert_eq!(key(&mut app, KeyCode::Enter).as_deref(), Some(expected));
        assert!(app.transcript.messages.is_empty());
        assert_eq!(app.waiting_messages, [expected]);
        assert!(app.composer.input.is_empty());
        assert_eq!(app.composer.input_cursor, 0);
        assert!(matches!(app.status, Status::Working));
    }

    #[test]
    fn navigation_and_deletion_across_line_boundaries() {
        let mut app = App::default();
        app.insert_input("абв\nx\n🙂yz");
        key(&mut app, KeyCode::Home);
        key(&mut app, KeyCode::Right);
        key(&mut app, KeyCode::Up);
        assert_eq!(&app.composer.input[..app.composer.input_cursor], "абв\nx");
        key(&mut app, KeyCode::Up);
        assert_eq!(&app.composer.input[..app.composer.input_cursor], "а");
        key(&mut app, KeyCode::Up);
        assert_eq!(&app.composer.input[..app.composer.input_cursor], "а");
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Home);
        key(&mut app, KeyCode::Backspace);
        assert_eq!(app.composer.input, "абвx\n🙂yz");
        key(&mut app, KeyCode::End);
        key(&mut app, KeyCode::Delete);
        assert_eq!(app.composer.input, "абвx🙂yz");
        key(&mut app, KeyCode::Home);
        key(&mut app, KeyCode::Left);
        key(&mut app, KeyCode::Backspace);
        assert_eq!(app.composer.input_cursor, 0);
        key(&mut app, KeyCode::End);
        key(&mut app, KeyCode::Right);
        key(&mut app, KeyCode::Delete);
        assert_eq!(app.composer.input_cursor, app.composer.input.len());
        assert_eq!(app.scroll, 0);
        key(&mut app, KeyCode::PageUp);
        assert_eq!(app.scroll, 10);
    }

    #[test]
    fn stopping_and_busy_new_session_preserve_the_draft() {
        for (status, text) in [(Status::Stopping, "correction"), (Status::Working, "/new")] {
            let mut app = App {
                status,
                ..Default::default()
            };
            app.insert_input(text);
            assert!(key(&mut app, KeyCode::Enter).is_none());
            assert_eq!(app.composer.input, text);
            assert!(app.transcript.messages.is_empty());
        }
    }

    #[test]
    fn newline_shortcut_works_while_busy_and_new_resets_cursor() {
        let mut app = App::default();
        app.status = Status::Working;
        app.insert_input("draft");
        assert_eq!(key(&mut app, KeyCode::Enter).as_deref(), Some("draft"));
        app.insert_input("draft");
        app.update(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL));
        assert_eq!(app.composer.input, "draft\n");
        app.status = Status::Ready;
        key(&mut app, KeyCode::Enter);
        app.status = Status::Ready;
        app.insert_input("/new");
        assert_eq!(key(&mut app, KeyCode::Enter).as_deref(), Some("/new"));
        assert_eq!(app.composer.input_cursor, 0);
    }
}
