use super::app::{App, AppMessage, AppMessageRole, Status, ToolState};
use crate::agent::Image;
use chrono::Datelike;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::collections::HashMap;

type Timestamp = chrono::DateTime<chrono::Utc>;

fn call_count(count: usize, language: crate::i18n::Language) -> String {
    let unit = match count % 100 {
        11..=14 => "вызовов",
        _ => match count % 10 {
            1 => "вызов",
            2..=4 => "вызова",
            _ => "вызовов",
        },
    };
    format!(
        "{count} {}",
        language.pick(if count == 1 { "call" } else { "calls" }, unit)
    )
}

fn finished_duration(seconds: i64, language: crate::i18n::Language) -> String {
    let seconds = seconds.max(0);
    let parts = [
        (seconds / 3600, language.pick("hr", "ч")),
        (seconds / 60 % 60, language.pick("min", "мин")),
        (seconds % 60, language.pick("sec", "с")),
    ];
    parts
        .into_iter()
        .enumerate()
        .filter(|&(index, (value, _))| value > 0 || (seconds == 0 && index == 2))
        .map(|(_, (value, unit))| format!("{value} {unit}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn finished_time(time: Timestamp, language: crate::i18n::Language) -> String {
    let local = time.with_timezone(&chrono::Local);
    match language {
        crate::i18n::Language::En => local.format("%B %-d, %Y at %H:%M").to_string(),
        crate::i18n::Language::Ru => {
            let months = [
                "января",
                "февраля",
                "марта",
                "апреля",
                "мая",
                "июня",
                "июля",
                "августа",
                "сентября",
                "октября",
                "ноября",
                "декабря",
            ];
            format!(
                "{} {} {} в {}",
                local.day(),
                months[local.month0() as usize],
                local.year(),
                local.format("%H:%M")
            )
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct CompletedWork {
    pub stopped: bool,
    pub start: Timestamp,
    pub finish: Timestamp,
    pub first: usize,
    pub last: usize,
}

pub(super) type WorkKey = (Timestamp, Option<usize>);

#[derive(Clone, Copy)]
enum WorkState {
    Earlier(usize),
    Working,
    Finished(Timestamp),
    Stopped(Timestamp),
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct ToolRow {
    pub leading_gap: bool,
    pub hidden: bool,
    pub trailing_work: bool,
    pub after_comment: bool,
    pub work: Option<(String, Option<(bool, WorkKey)>)>,
    pub working: bool,
    pub stopped: bool,
    pub summary: Option<(ToolState, String, bool)>,
    pub details: bool,
    pub nested: bool,
}

fn call_summary(content: &str, tool: &str) -> String {
    let mut lines = content.lines();
    let header = lines.next().unwrap_or_default();
    let Some(arg) = lines
        .next()
        .filter(|line| line.starts_with("$ ") || line.starts_with(super::tool_argument_icon(tool)))
    else {
        return header.to_owned();
    };
    let (origin, status) = header.rsplit_once(" — ").unwrap_or((header, ""));
    let device = origin.split(" — ").next().unwrap_or_default();
    format!(
        "{}{} — {status}",
        super::short(arg, 100),
        &device[tool.len()..]
    )
}

pub(super) fn same_images(a: &HashMap<usize, Vec<Image>>, b: &HashMap<usize, Vec<Image>>) -> bool {
    a.len() == b.len()
        && a.iter().all(|(index, images)| {
            b.get(index).is_some_and(|other| {
                images.len() == other.len()
                    && images.iter().zip(other).all(|(a, b)| {
                        a.width == b.width && a.height == b.height && a.data_url == b.data_url
                    })
            })
        })
}

pub(super) fn remove_row<T>(map: &mut HashMap<usize, T>, index: usize) {
    *map = std::mem::take(map)
        .into_iter()
        .filter_map(|(i, value)| match i.cmp(&index) {
            std::cmp::Ordering::Less => Some((i, value)),
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Greater => Some((i - 1, value)),
        })
        .collect();
}

pub(super) fn keep_suffix<T>(map: &mut HashMap<usize, T>, boundary: usize) {
    *map = std::mem::take(map)
        .into_iter()
        .filter_map(|(i, value)| i.checked_sub(boundary).map(|i| (i, value)))
        .collect();
}

pub(super) fn expand_hint(language: crate::i18n::Language) -> &'static str {
    language.pick("Ctrl+T to expand", "Ctrl+T — развернуть")
}

pub(super) fn hidden_lines(hidden: usize, language: crate::i18n::Language) -> String {
    let en = if hidden == 1 { "line" } else { "lines" };
    let ru = match (hidden % 10, hidden % 100) {
        (_, 11..=14) => "строк",
        (1, _) => "строка",
        (2..=4, _) => "строки",
        _ => "строк",
    };
    format!(
        "+ {hidden} {} ({})",
        language.pick(en, ru),
        expand_hint(language)
    )
}

pub(super) fn is_hidden_line_hint(line: &str) -> bool {
    line.starts_with("+ ")
        && line.strip_suffix(')').is_some_and(|line| {
            [crate::i18n::Language::En, crate::i18n::Language::Ru]
                .into_iter()
                .any(|language| line.ends_with(expand_hint(language)))
        })
}

// Keep multiline text readable, while retaining all other metadata (including truncation and paths).
pub fn payload(value: &serde_json::Value) -> String {
    if let Some(text) = value.as_str() {
        return text.to_owned();
    }
    let mut metadata = value.clone();
    let mut text = String::new();
    for key in ["cmd", "stdout", "stderr", "error"] {
        if let Some(raw) = value.get(key).and_then(serde_json::Value::as_str) {
            text.push_str(&format!("{key}:\n{raw}\n"));
            if let Some(object) = metadata.as_object_mut() {
                object.remove(key);
            }
        }
    }
    text.push_str(&serde_json::to_string_pretty(&metadata).unwrap_or_default());
    text
}

pub(super) fn result_payload(value: &serde_json::Value, failed: bool) -> String {
    // Display multiline result text as actual lines, without dropping accompanying fields.
    let fields = if failed {
        &["error"][..]
    } else {
        &["text", "content"]
    };
    if let Some((key, raw)) = fields
        .iter()
        .find_map(|&key| Some((key, value[key].as_str()?)))
        && let Some(mut metadata) = value.as_object().cloned()
    {
        metadata.remove(key);
        if metadata.is_empty() {
            return raw.to_owned();
        }
        let mut text = raw.to_owned();
        super::append_tool_details(&mut text, &payload(&metadata.into()));
        return text;
    }
    payload(value)
}

pub(super) fn expanded_result(text: &str) -> String {
    let mut result = String::new();
    for line in text.split_inclusive('\n') {
        result.push_str("│ ");
        result.push_str(line);
    }
    result
}

pub(super) fn result_preview(text: &str, language: crate::i18n::Language) -> String {
    preview_lines(text.lines(), language, false)
}

fn preview_lines<'a>(
    mut lines: impl Iterator<Item = &'a str>,
    language: crate::i18n::Language,
    reversed: bool,
) -> String {
    let mut preview = lines
        .by_ref()
        .take(4)
        .map(|line| format!("│ {}", super::short(line, 160)))
        .collect::<Vec<_>>();
    let hidden = lines.count();
    if hidden > 0 {
        preview.push(hidden_lines(hidden, language));
    }
    if reversed {
        preview.reverse();
    }
    preview.join("\n")
}

pub(super) fn merge_job_updates(
    jobs: &mut HashMap<uuid::Uuid, serde_json::Value>,
    updates: impl IntoIterator<Item = (uuid::Uuid, serde_json::Value)>,
) -> bool {
    let mut changed = false;
    for (id, output) in updates {
        if jobs.get(&id).is_some_and(|old| {
            old == &output || (old["status"] != "stopping" && output["status"] == "stopping")
        }) {
            continue;
        }
        jobs.insert(id, output);
        changed = true;
    }
    changed
}

impl super::app::TranscriptState {
    pub(super) fn note_reasoning(&mut self, language: crate::i18n::Language) {
        if self.streaming_message.is_none()
            && !self
                .messages
                .last()
                .is_some_and(|row| row.role == AppMessageRole::Reasoning)
        {
            self.messages.push(AppMessage {
                role: AppMessageRole::Reasoning,
                content: language.pick("Reasoning", "Рассуждение").into(),
            });
        }
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    fn remove_metadata(&mut self, index: usize) {
        remove_row(&mut self.full_tools, index);
        remove_row(&mut self.job_rows, index);
        remove_row(&mut self.live_tools, index);
        remove_row(&mut self.history_images, index);
    }

    fn remove_stream_row(&mut self, index: usize) {
        self.messages.remove(index);
        self.remove_metadata(index);
        for pending in self.pending_tools.values_mut() {
            if *pending > index {
                *pending -= 1;
            }
        }
    }

    pub(super) fn keep_session_suffix(&mut self, boundary: usize) {
        self.messages = self.messages.split_off(boundary);
        keep_suffix(&mut self.full_tools, boundary);
        keep_suffix(&mut self.job_rows, boundary);
        keep_suffix(&mut self.history_images, boundary);
        self.streaming_message = None;
        self.pending_tools.clear();
        self.live_tools.clear();
    }

    pub(super) fn append_delta(&mut self, delta: &str) {
        let index = match self.streaming_message {
            Some(index) => index,
            None => {
                let index = self.messages.len();
                self.push_kodrik_message(String::new());
                self.streaming_message = Some(index);
                index
            }
        };
        self.messages[index].content.push_str(delta);
    }
}

impl App {
    pub(super) fn remember_completed_work(&mut self) {
        let stopped = matches!(self.status, Status::Stopped);
        if !stopped && !matches!(self.status, Status::Done) {
            return;
        }
        let Some((start, finish)) = self.task_started_at.zip(self.task_finished_at) else {
            return;
        };
        if self
            .view
            .completed_work
            .iter()
            .any(|work| work.finish == finish)
        {
            return;
        }
        let Some(last) = self.transcript.messages.len().checked_sub(1) else {
            return;
        };
        if !stopped && self.transcript.messages[last].role != AppMessageRole::Kodrik {
            return;
        }
        let first = self.work_start();
        if first <= last {
            self.view.completed_work.push(CompletedWork {
                start,
                finish,
                first,
                last,
                stopped,
            });
        }
    }

    pub(super) fn has_stopped_work(&self) -> bool {
        matches!(self.status, Status::Stopped)
            && self.view.completed_work.iter().any(|work| {
                work.stopped
                    && Some(work.finish) == self.task_finished_at
                    && work.last < self.transcript.messages.len()
            })
    }

    fn work_start(&self) -> usize {
        let after_completed = self
            .view
            .completed_work
            .last()
            .map_or(0, |work| work.last + 1);
        self.task_first_row
            .unwrap_or_else(|| {
                self.transcript
                    .messages
                    .get(after_completed..)
                    .unwrap_or_default()
                    .iter()
                    .rposition(|row| row.role == AppMessageRole::User)
                    .map_or(after_completed, |index| after_completed + index + 1)
            })
            .max(after_completed)
            .min(self.transcript.messages.len())
    }

    fn fold_earlier_work(
        &self,
        messages: &mut Vec<AppMessage>,
        tool_rows: &mut HashMap<usize, ToolRow>,
        range: std::ops::Range<usize>,
        start: Timestamp,
    ) -> usize {
        let mut first = range.start;
        for index in range {
            if self.transcript.messages[index].role == AppMessageRole::User {
                if first < index {
                    self.fold_work_range(
                        messages,
                        tool_rows,
                        first..index,
                        start,
                        WorkState::Earlier(index),
                    );
                }
                first = index + 1;
            }
        }
        first
    }

    pub(super) fn fold_work(
        &self,
        messages: &mut Vec<AppMessage>,
        tool_rows: &mut HashMap<usize, ToolRow>,
    ) -> bool {
        let end = self.transcript.messages.len();
        for work in &self.view.completed_work {
            if work.last < messages.len() && work.last < end {
                let first = self.fold_earlier_work(
                    messages,
                    tool_rows,
                    work.first..work.last + 1,
                    work.start,
                );
                let state = if work.stopped {
                    WorkState::Stopped(work.finish)
                } else {
                    WorkState::Finished(work.finish)
                };
                self.fold_work_range(messages, tool_rows, first..work.last + 1, work.start, state);
            }
        }
        let Some(start) = self.task_started_at.filter(|_| {
            matches!(self.status, Status::Working | Status::Stopping)
                && self.task_finished_at.is_none()
                && self.navigation.editing.is_none()
        }) else {
            return false;
        };
        let first = self.fold_earlier_work(messages, tool_rows, self.work_start()..end, start);
        if messages
            .get(end)
            .is_some_and(|row| row.role == AppMessageRole::PendingUser)
            && self.transcript.messages[first..]
                .last()
                .is_none_or(|row| row.role == AppMessageRole::Kodrik)
            && self.transcript.streaming_message.is_none()
        {
            self.fold_work_range(messages, tool_rows, end..end, start, WorkState::Working);
        } else if !self.transcript.messages.is_empty() {
            self.fold_work_range(messages, tool_rows, first..end, start, WorkState::Working);
        } else {
            return false;
        }
        true
    }

    fn fold_work_range(
        &self,
        messages: &mut Vec<AppMessage>,
        tool_rows: &mut HashMap<usize, ToolRow>,
        range: std::ops::Range<usize>,
        start: Timestamp,
        state: WorkState,
    ) {
        let Some(source) = self.transcript.messages.get(range.clone()) else {
            return;
        };
        let lang = self.language;
        let calls = source
            .iter()
            .filter(|row| matches!(row.role, AppMessageRole::Tool(_)))
            .count();
        let earlier = match state {
            WorkState::Earlier(index) => Some(index),
            _ => None,
        };
        let key = (start, earlier);
        let working = matches!(state, WorkState::Working);
        let finish = match state {
            WorkState::Finished(time) | WorkState::Stopped(time) => Some(time),
            _ => None,
        };
        let seconds = (finish.unwrap_or_else(chrono::Utc::now) - start).num_seconds();
        let duration = finished_duration(seconds, lang);
        let mut label = match state {
            WorkState::Earlier(_) => format!(
                "{} {}",
                lang.pick("Ran", "Выполнено:"),
                call_count(calls, lang)
            ),
            WorkState::Working => format!("{} · {duration}", lang.pick("Working", "Работаю")),
            WorkState::Stopped(_) => {
                format!("{} · {duration}", lang.pick("Stopped", "Остановлено"))
            }
            WorkState::Finished(_) => {
                format!("{} · {duration}", lang.pick("Finished", "Завершено"))
            }
        };
        if earlier.is_none() {
            if calls > 0 {
                label.push_str(" · ");
                label.push_str(&call_count(calls, lang));
            }
            if let Some(finish) = finish {
                label.push_str(" · ");
                label.push_str(&finished_time(finish, lang));
                let failed = source
                    .iter()
                    .filter(|row| row.role == AppMessageRole::Tool(ToolState::Failed))
                    .count();
                if failed > 0 && !matches!(state, WorkState::Stopped(_)) {
                    label.push_str(&format!(" · {failed} {}", lang.pick("failed", "с ошибкой")));
                }
            }
        }
        if working
            && let Some(&index) = self
                .transcript
                .pending_tools
                .values()
                .filter(|index| range.contains(index))
                .max()
        {
            let content = &self.transcript.messages[index].content;
            let tool = super::tool_call_name(content);
            label.push_str(&format!(" · {tool}"));
            if let Some(arg) = content
                .lines()
                .nth(1)
                .and_then(|line| line.strip_prefix(super::tool_argument_icon(tool)))
            {
                label.push_str(": ");
                label.push_str(arg.trim());
            }
        }
        let opened = self.tools_expanded || self.view.open_work.contains(&key);
        let mut first_activity = None;
        let completed = matches!(state, WorkState::Finished(_));
        let mut last_reply = None;
        let mut has_activity = false;
        for (index, row) in range.clone().zip(source) {
            if row.role == AppMessageRole::Kodrik
                && Some(index) != self.transcript.streaming_message
            {
                last_reply = Some(index);
                if working {
                    first_activity = None;
                } else if completed && index + 1 < range.end {
                    has_activity = true;
                    if !opened {
                        tool_rows.entry(index).or_default().hidden = true;
                    }
                }
            }
            if !matches!(
                row.role,
                AppMessageRole::Tool(_) | AppMessageRole::Reasoning
            ) {
                continue;
            }
            has_activity = true;
            first_activity.get_or_insert(index);
            if opened {
                tool_rows
                    .entry(index)
                    .or_insert_with(|| ToolRow {
                        details: true,
                        ..Default::default()
                    })
                    .nested = true;
            } else {
                messages[index].content.clear();
                tool_rows.insert(index, ToolRow::default());
            }
        }
        if earlier.is_some() && first_activity.is_none() {
            return;
        }
        let trailing = working
            && first_activity.is_none()
            && self.transcript.streaming_message.is_none()
            && last_reply.is_some();
        let index = if completed {
            range.start
        } else if trailing {
            last_reply.unwrap_or(range.end)
        } else {
            first_activity.unwrap_or_else(|| {
                if working
                    && range.is_empty()
                    && messages
                        .get(range.end)
                        .is_some_and(|row| row.role == AppMessageRole::PendingUser)
                {
                    return range.end + 1;
                }
                if working
                    && let Some(stream) = self
                        .transcript
                        .streaming_message
                        .filter(|i| range.contains(i))
                {
                    return stream;
                }
                source
                    .iter()
                    .position(|row| row.role == AppMessageRole::Kodrik)
                    .map_or(range.end, |offset| range.start + offset)
            })
        };
        if index == messages.len() {
            messages.push(AppMessage {
                role: AppMessageRole::Reasoning,
                content: String::new(),
            });
        }
        let row = tool_rows.entry(index).or_default();
        row.trailing_work = trailing;
        row.stopped = matches!(state, WorkState::Stopped(_));
        row.working = working;
        row.work = Some((label, (working || has_activity).then_some((opened, key))));
    }

    pub fn remove_full_tool(&mut self, index: usize) {
        self.transcript.remove_metadata(index);
        remove_row(&mut self.view.tool_overrides, index);
        remove_row(&mut self.view.tool_groups, index);
    }

    pub(super) fn discard_stream(&mut self) -> bool {
        let Some(index) = self.transcript.streaming_message.take() else {
            return false;
        };
        self.transcript.remove_stream_row(index);
        remove_row(&mut self.view.tool_overrides, index);
        remove_row(&mut self.view.tool_groups, index);
        true
    }

    pub(super) fn merge_job_updates(
        &mut self,
        updates: impl IntoIterator<Item = (uuid::Uuid, serde_json::Value)>,
    ) -> bool {
        merge_job_updates(&mut self.job_updates, updates)
    }

    pub fn tool_details_key(&mut self, key: KeyEvent) -> bool {
        if key.kind != KeyEventKind::Release
            && matches!(key.code, KeyCode::Char('t' | 'T' | 'е' | 'Е'))
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT)
        {
            self.tools_expanded = !self.tools_expanded;
            self.view.tool_overrides.clear();
            self.view.tool_groups.clear();
            self.view.clear_selection();
            return true;
        }
        false
    }

    fn tool_expanded(&self, index: usize) -> bool {
        self.tools_expanded ^ self.view.tool_overrides.contains_key(&index)
    }

    pub(super) fn compact_tools(&self, messages: &mut [AppMessage]) -> HashMap<usize, ToolRow> {
        let mut rows = HashMap::new();
        if self.tools_expanded {
            return rows;
        }
        let name = |index: usize| {
            let message = self.transcript.messages.get(index)?;
            let header = message.content.lines().next()?;
            let tool = super::tool_call_name(header);
            (matches!(message.role, AppMessageRole::Tool(_))
                && header.contains(" — ")
                && !tool.is_empty())
            .then_some(tool)
        };
        let lang = self.language;
        let mut start = 0;
        while start < messages.len() {
            let Some(tool) = name(start) else {
                start += 1;
                continue;
            };
            let nested = self
                .view
                .completed_work
                .iter()
                .any(|work| !work.stopped && (work.first..work.last).contains(&start));
            let end = (start + 1..messages.len())
                .find(|&index| {
                    if nested {
                        name(index).is_none()
                    } else {
                        name(index) != Some(tool)
                    }
                })
                .unwrap_or(messages.len());
            let calls = &mut messages[start..end];
            let opened = self.view.tool_groups.contains_key(&start);
            let failed = calls
                .iter()
                .filter(|m| m.role == AppMessageRole::Tool(ToolState::Failed))
                .count();
            let running = calls
                .iter()
                .filter(|m| m.role == AppMessageRole::Tool(ToolState::Running))
                .count();
            let mut label = if nested && (start + 1..end).any(|i| name(i) != Some(tool)) {
                let last = &self.transcript.messages[end - 1].content;
                let name = super::tool_call_name(last);
                let mut label = format!("{} · {name}", call_count(calls.len(), lang));
                if let Some(arg) = last
                    .lines()
                    .nth(1)
                    .and_then(|line| line.strip_prefix(super::tool_argument_icon(name)))
                {
                    label.push_str(": ");
                    label.push_str(&super::short(arg, 100));
                }
                label
            } else {
                format!("{tool}  ×{}", calls.len())
            };
            if failed > 0 {
                label.push_str(&format!(" — {failed} {}", lang.pick("failed", "с ошибкой")));
            }
            if running > 0 {
                label.push_str(&format!(
                    " {} {running} {}",
                    if failed == 0 { "—" } else { "·" },
                    lang.pick("running", "в работе")
                ));
            }
            let state = if failed > 0 {
                ToolState::Failed
            } else if running > 0 {
                ToolState::Running
            } else {
                ToolState::Success
            };
            let mut summary = Some((state, label, opened));
            for (index, message) in (start..end).zip(calls) {
                let details = opened && self.tool_expanded(index);
                if !opened {
                    message.content.clear();
                } else if !details {
                    message.content =
                        call_summary(&message.content, super::tool_call_name(&message.content));
                }
                rows.insert(
                    index,
                    ToolRow {
                        summary: summary.take(),
                        details,
                        ..Default::default()
                    },
                );
            }
            start = end;
        }
        rows
    }

    pub fn display_messages(&self) -> Vec<AppMessage> {
        let end = self
            .navigation
            .editing
            .as_ref()
            .and_then(|edit| {
                self.transcript
                    .messages
                    .iter()
                    .enumerate()
                    .filter(|(_, message)| message.role == super::app::AppMessageRole::User)
                    .nth(edit.user_turn)
                    .map(|(index, _)| index)
            })
            .unwrap_or(self.transcript.messages.len());
        let mut messages: Vec<_> = self
            .transcript
            .messages
            .iter()
            .take(end)
            .enumerate()
            .map(|(index, message)| {
                let expanded = self.tool_expanded(index);
                let mut message = message.clone();
                if let Some(full) = self.transcript.full_tools.get(&index) {
                    let (header, compact) = message
                        .content
                        .split_once('\n')
                        .unwrap_or((&message.content, ""));
                    if expanded && !full.is_empty() {
                        message.content = format!("{header}\n{full}");
                    } else if !full.is_empty()
                        && super::tool_call_name(header) != "exec_command"
                        && full.strip_suffix('\n').unwrap_or(full) != compact
                        && !compact.lines().next_back().is_some_and(is_hidden_line_hint)
                    {
                        message.content.push('\n');
                        message.content.push_str(expand_hint(self.language));
                    }
                }
                if let Some(output) = self
                    .transcript
                    .job_rows
                    .get(&index)
                    .and_then(|id| self.job_updates.get(id))
                {
                    let (state, label) = super::job_display(output, self.language);
                    message.role = super::AppMessageRole::Tool(state);
                    let end = message.content.find('\n').unwrap_or(message.content.len());
                    if let Some((header, _)) = message.content[..end].rsplit_once(" — ") {
                        message
                            .content
                            .replace_range(header.len()..end, &format!(" — {label}"));
                    }
                    let details = if expanded {
                        super::expanded_job_output(output, self.language)
                    } else {
                        super::preview_job_output(output, self.language)
                    };
                    super::append_tool_details(&mut message.content, &details);
                }
                if let Some(output) = self.transcript.live_tools.get(&index) {
                    for (stream, text) in [("stdout", &output.stdout), ("stderr", &output.stderr)] {
                        if text.is_empty() {
                            continue;
                        }
                        // Treat command output as text, never as terminal escape sequences.
                        let text: String = text
                            .chars()
                            .filter(|c| !c.is_control() || matches!(*c, '\n' | '\t'))
                            .collect();
                        if text.is_empty() {
                            continue;
                        }
                        super::append_tool_details(&mut message.content, &format!("│ {stream}"));
                        let shown = if expanded {
                            expanded_result(&text)
                        } else {
                            preview_lines(text.lines().rev(), self.language, true)
                        };
                        super::append_tool_details(&mut message.content, &shown);
                    }
                }
                message
            })
            .collect();
        // The report belongs to this TUI, not the saved or streamed model transcript.
        if self.navigation.editing.is_none()
            && let Some(content) = &self.stats_report
        {
            messages.push(AppMessage {
                role: super::app::AppMessageRole::Kodrik,
                content: content.clone(),
            });
        }
        messages
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn consuming_stream_reindexes_later_tool_rows() {
        let mut app = App::default();
        app.transcript.append_delta("partial");
        app.transcript.push_tool_message("running".into());
        app.transcript.pending_tools.insert("call".into(), 1);
        app.transcript.full_tools.insert(1, "arguments".into());
        app.transcript.history_images.insert(1, vec![]);
        app.transcript.job_rows.insert(1, uuid::Uuid::nil());
        app.transcript.live_tools.insert(1, Default::default());
        app.view.tool_groups.insert(1, ());
        app.view.tool_overrides.insert(1, ());
        assert!(app.discard_stream());
        assert!(!app.discard_stream());
        assert_eq!(app.transcript.messages[0].content, "running");
        assert_eq!(app.transcript.pending_tools["call"], 0);
        assert_eq!(app.transcript.full_tools[&0], "arguments");
        assert!(app.transcript.history_images.contains_key(&0));
        assert!(app.transcript.job_rows.contains_key(&0));
        assert!(app.transcript.live_tools.contains_key(&0));
        assert!(app.view.tool_groups.contains_key(&0));
        assert!(app.view.tool_overrides.contains_key(&0));
        app.transcript.clear();
        assert!(app.transcript.messages.is_empty());
        assert!(app.transcript.pending_tools.is_empty());
        assert!(app.transcript.live_tools.is_empty());
    }

    use super::*;
    #[test]
    fn editing_hides_the_selected_turn_and_suffix_until_cancelled() {
        for expanded in [false, true] {
            let mut app = App {
                tools_expanded: expanded,
                ..Default::default()
            };
            app.push_user_message("first".into());
            app.push_kodrik_message("first answer".into());
            app.push_user_message("second".into());
            app.transcript.push_tool_message("later tool".into());
            app.transcript
                .full_tools
                .insert(3, "full later tool".into());
            app.push_kodrik_message("later answer".into());
            app.composer.input = "draft".into();
            app.composer.input_cursor = 5;
            app.select_user_turn(1);
            assert_eq!(
                app.display_messages().len(),
                5,
                "selection still previews history"
            );
            app.update_message_navigation(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            assert_eq!(app.display_messages().len(), 2);
            assert_eq!(
                app.transcript.messages.len(),
                5,
                "saved history must stay intact"
            );
            app.cancel_message_navigation();
            assert_eq!(app.display_messages().len(), 5);
            assert_eq!(app.composer.input, "draft");
            app.select_user_turn(0);
            app.update_message_navigation(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            assert!(app.display_messages().is_empty());
        }
    }

    #[test]
    fn ctrl_t_in_russian_layout_toggles_details_without_changing_text_input() {
        let mut app = App::default();
        app.update(KeyEvent::new(KeyCode::Char('е'), KeyModifiers::NONE));
        assert_eq!(app.composer.input, "е");
        app.update(KeyEvent::new(KeyCode::Char('е'), KeyModifiers::CONTROL));
        assert!(app.tools_expanded);
        assert_eq!(app.composer.input, "е");
    }

    #[test]
    fn inline_toggle_preserves_draft_and_keeps_editing() {
        let mut app = App {
            composer: crate::commands::tui::app::ComposerState {
                input: "draft".into(),
                input_cursor: 5,
                ..Default::default()
            },
            scroll: 42,
            ..Default::default()
        };
        app.transcript.push_tool_message("compact".into());
        app.transcript
            .full_tools
            .insert(0, "complete payload".into());
        app.transcript.push_tool_message("no details".into());
        assert_eq!(
            app.display_messages()[0].content,
            "compact\nCtrl+T to expand"
        );
        assert_eq!(app.display_messages()[1].content, "no details");
        app.update(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
        assert!(app.tools_expanded);
        assert_eq!(app.composer.input, "draft");
        assert_eq!(app.scroll, 42);
        assert!(
            app.display_messages()[0]
                .content
                .contains("complete payload")
        );
        assert_eq!(app.transcript.messages[0].content, "compact");
        app.update(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert_eq!(app.composer.input, "draftx");
        app.update(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.tools_expanded, "Escape must retain its normal meaning");
        app.update(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
        assert!(!app.tools_expanded);
        app.language = crate::i18n::Language::Ru;
        assert_eq!(
            app.display_messages()[0].content,
            "compact\nCtrl+T — развернуть"
        );
    }

    #[test]
    fn payload_keeps_all_available_data() {
        let error = "failure\n".repeat(500);
        assert!(payload(&serde_json::json!({"error":error})).contains(&error));
        let text = "generic ".repeat(500);
        assert!(payload(&serde_json::json!({"value":text})).contains(&text));
    }

    #[test]
    fn result_payload_keeps_multiline_text_and_metadata() {
        use crate::i18n::Language;
        use serde_json::json;

        for (value, failed) in [
            (
                json!({"content":"one\n\nthree\nfour\nfive", "count":5}),
                false,
            ),
            (json!({"error":"one\n\nthree\nfour\nfive", "count":5}), true),
        ] {
            let result = result_payload(&value, failed);
            assert_eq!(
                result_preview(&result, Language::Ru),
                "│ one\n│ \n│ three\n│ four\n+ 4 строки (Ctrl+T — развернуть)"
            );
            assert_eq!(
                expanded_result(&result),
                "│ one\n│ \n│ three\n│ four\n│ five\n│ {\n│   \"count\": 5\n│ }"
            );
        }
        assert_eq!(result_payload(&serde_json::Value::Null, false), "null");
    }
}
