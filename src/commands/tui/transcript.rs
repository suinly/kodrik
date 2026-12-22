use super::app::{App, AppMessage, ToolState};
use crate::agent::Image;
use crate::i18n::Language;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::collections::HashMap;

fn tool_label<'a>(tool: &'a str, state: ToolState, header: &str, lang: Language) -> &'a str {
    use ToolState::{Failed, Running, Success};
    let labels = match tool {
        "exec_command" => {
            return match state {
                Running => lang.pick("Running", "Выполняю"),
                Success if header.ends_with(lang.pick(" — exit 0", " — код выхода 0")) => {
                    lang.pick("Ran", "Выполнено")
                }
                _ => lang.pick("Command", "Команда"),
            };
        }
        "apply_patch" => {
            return match state {
                Running => lang.pick("Editing files", "Изменяю файлы"),
                _ => lang.pick("File changes", "Изменения файлов"),
            };
        }
        "read_file" => [
            ("Reading", "Читаю"),
            ("Read", "Прочитано"),
            ("File read", "Чтение файла"),
        ],
        "read_skill" => [
            ("Reading skill", "Читаю навык"),
            ("Read skill", "Прочитан навык"),
            ("Skill read", "Чтение навыка"),
        ],
        "context_read" => [
            ("Reading context", "Читаю контекст"),
            ("Read context", "Прочитан контекст"),
            ("Context read", "Чтение контекста"),
        ],
        "search_files" => [
            ("Searching files", "Ищу по файлам"),
            ("Searched files", "Выполнен поиск по файлам"),
            ("File search", "Поиск по файлам"),
        ],
        "web_read" | "web_fetch" => [
            ("Reading page", "Читаю страницу"),
            ("Read page", "Прочитана страница"),
            ("Page read", "Чтение страницы"),
        ],
        "web_search" => [
            ("Searching the web", "Ищу в интернете"),
            ("Searched the web", "Выполнен поиск в интернете"),
            ("Web search", "Поиск в интернете"),
        ],
        "session_search" => [
            ("Searching sessions", "Ищу по сеансам"),
            ("Searched sessions", "Выполнен поиск по сеансам"),
            ("Session search", "Поиск по сеансам"),
        ],
        "memory_search" => [
            ("Searching memory", "Ищу в памяти"),
            ("Searched memory", "Выполнен поиск в памяти"),
            ("Memory search", "Поиск в памяти"),
        ],
        "encyclopedia_search" => [
            ("Searching encyclopedia", "Ищу в энциклопедии"),
            ("Searched encyclopedia", "Выполнен поиск в энциклопедии"),
            ("Encyclopedia search", "Поиск в энциклопедии"),
        ],
        "mcp_search" | "tool_search" => [
            ("Searching tools", "Ищу инструменты"),
            ("Searched tools", "Выполнен поиск инструментов"),
            ("Tool search", "Поиск инструментов"),
        ],
        "view_image" => [
            ("Viewing image", "Просматриваю изображение"),
            ("Viewed image", "Просмотрено изображение"),
            ("Image preview", "Просмотр изображения"),
        ],
        "exec_job" => return lang.pick("Job control", "Управление задачей"),
        "list_agents" => [
            ("Listing agents", "Запрашиваю список агентов"),
            ("Listed agents", "Получен список агентов"),
            ("Agent list", "Список агентов"),
        ],
        "spawn_agent" => [
            ("Starting agent", "Запускаю агента"),
            ("Started agent", "Агент запущен"),
            ("Agent launch", "Запуск агента"),
        ],
        "wait_agent" => {
            return match state {
                Running => lang.pick("Waiting for agent", "Жду агента"),
                _ => lang.pick("Agent wait", "Ожидание агента"),
            };
        }
        "send_message" => [
            ("Sending message", "Отправляю сообщение"),
            ("Sent message", "Сообщение отправлено"),
            ("Message delivery", "Отправка сообщения"),
        ],
        "stop_agent" => [
            ("Stopping agent", "Останавливаю агента"),
            ("Stopped agent", "Агент остановлен"),
            ("Agent stop", "Остановка агента"),
        ],
        "switch_session" => [
            ("Switching session", "Переключаю сеанс"),
            ("Switched session", "Сеанс переключён"),
            ("Session switch", "Переключение сеанса"),
        ],
        "select_model" => [
            ("Selecting model", "Выбираю модель"),
            ("Selected model", "Модель выбрана"),
            ("Model selection", "Выбор модели"),
        ],
        "ask_user" => [
            ("Asking question", "Задаю вопрос"),
            ("Asked question", "Вопрос задан"),
            ("Question", "Вопрос"),
        ],
        "show_ui" => [
            ("Preparing page", "Готовлю страницу"),
            ("Prepared page", "Страница подготовлена"),
            ("Page preview", "Предпросмотр страницы"),
        ],
        "publish_page" => [
            ("Publishing page", "Публикую страницу"),
            ("Published page", "Страница опубликована"),
            ("Page publication", "Публикация страницы"),
        ],
        "ui_components" => [
            ("Looking up UI components", "Ищу компоненты UI"),
            ("Looked up UI components", "Выполнен поиск компонентов UI"),
            ("UI components", "Компоненты UI"),
        ],
        "browser_snapshot" => [
            ("Reading browser page", "Читаю страницу браузера"),
            ("Read browser page", "Прочитана страница браузера"),
            ("Browser snapshot", "Снимок страницы браузера"),
        ],
        "browser_screenshot" => [
            ("Capturing screenshot", "Делаю снимок экрана"),
            ("Captured screenshot", "Сделан снимок экрана"),
            ("Browser screenshot", "Снимок экрана браузера"),
        ],
        "browser_click" => [
            ("Clicking in browser", "Нажимаю в браузере"),
            ("Clicked in browser", "Выполнено нажатие в браузере"),
            ("Browser click", "Нажатие в браузере"),
        ],
        "browser_fill" => [
            ("Filling browser field", "Заполняю поле в браузере"),
            ("Filled browser field", "Поле в браузере заполнено"),
            ("Browser input", "Ввод в браузере"),
        ],
        "browser_scroll" => [
            ("Scrolling page", "Прокручиваю страницу"),
            ("Scrolled page", "Страница прокручена"),
            ("Page scroll", "Прокрутка страницы"),
        ],
        "browser_evaluate" => [
            ("Running browser script", "Запускаю скрипт в браузере"),
            ("Ran browser script", "Выполнен скрипт в браузере"),
            ("Browser script", "Скрипт в браузере"),
        ],
        "browser_context" => return lang.pick("Browser context", "Контекст браузера"),
        "agent_profiles" => return lang.pick("Agent profiles", "Профили агентов"),
        "memory" => return lang.pick("Memory", "Память"),
        "companion" => return lang.pick("Companion memory", "Память компаньона"),
        "datasets" => return lang.pick("Datasets", "Наборы данных"),
        "messages" => return lang.pick("Messages", "Сообщения"),
        "wakeups" => return lang.pick("Wakeups", "Пробуждения"),
        "webhooks" => return lang.pick("Webhooks", "Вебхуки"),
        "telegram_reply" => return lang.pick("Telegram reply", "Ответ в Telegram"),
        "telegram_results" => return lang.pick("Telegram results", "Результаты Telegram"),
        "update_plan" => return lang.pick("Plan update", "Обновление плана"),
        _ => return tool,
    };
    let (en, ru) = labels[match state {
        Running => 0,
        Success => 1,
        Failed => 2,
    }];
    lang.pick(en, ru)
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

impl App {
    pub fn remove_full_tool(&mut self, index: usize) {
        remove_row(&mut self.full_tools, index);
        remove_row(&mut self.view.tool_overrides, index);
        remove_row(&mut self.job_rows, index);
        remove_row(&mut self.live_tools, index);
        remove_row(&mut self.history_images, index);
    }

    pub(super) fn merge_job_updates(
        &mut self,
        updates: impl IntoIterator<Item = (uuid::Uuid, serde_json::Value)>,
    ) -> bool {
        let mut changed = false;
        for (id, output) in updates {
            if self.job_updates.get(&id).is_some_and(|old| {
                old == &output || (old["status"] != "stopping" && output["status"] == "stopping")
            }) {
                continue;
            }
            self.job_updates.insert(id, output);
            changed = true;
        }
        changed
    }

    pub fn tool_details_key(&mut self, key: KeyEvent) -> bool {
        if key.kind != KeyEventKind::Release
            && matches!(key.code, KeyCode::Char('t' | 'T' | 'е' | 'Е'))
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT)
        {
            self.tools_expanded = !self.tools_expanded;
            self.view.tool_overrides.clear();
            self.view.clear_selection();
            return true;
        }
        false
    }

    fn tool_expanded(&self, index: usize) -> bool {
        self.tools_expanded ^ self.view.tool_overrides.contains_key(&index)
    }

    pub(super) fn compact_tools(
        &self,
        messages: &mut [AppMessage],
    ) -> HashMap<usize, std::ops::Range<usize>> {
        use super::app::AppMessageRole;
        let mut second_targets = HashMap::new();
        if self.tools_expanded && self.view.tool_overrides.is_empty() {
            return second_targets;
        }
        let lang = self.language;
        let mut start = 0;
        while start < messages.len() {
            let AppMessageRole::Tool(state) = messages[start].role else {
                start += 1;
                continue;
            };
            if self.tool_expanded(start) {
                start += 1;
                continue;
            }
            let header = messages[start].content.lines().next().unwrap_or_default();
            let tool = super::tool_call_name(header);
            let running = state == ToolState::Running;
            let label = tool_label(tool, state, header, lang);
            let shell = tool == "exec_command";
            let patch = tool == "apply_patch";
            let source = header.rsplit_once(" — ").map_or(header, |(name, _)| name);
            let count = messages[start..]
                .iter()
                .enumerate()
                .take_while(|(offset, row)| {
                    let index = start + offset;
                    if self.tool_expanded(index)
                        || (running && *offset != 0)
                        || (!running && row.role != AppMessageRole::Tool(ToolState::Success))
                        || self.history_images.contains_key(&index)
                        || self.job_rows.contains_key(&index)
                        || !self
                            .full_tools
                            .get(&index)
                            .is_some_and(|full| !full.is_empty())
                    {
                        return false;
                    }
                    let row_header = row.content.lines().next().unwrap_or_default();
                    if patch && !running {
                        if !row_header
                            .rsplit_once(" — ")
                            .is_some_and(|(name, _)| name == source)
                        {
                            return false;
                        }
                    } else if row_header != header {
                        return false;
                    }
                    if running {
                        if !header.ends_with(lang.pick(" — running", " — выполняется"))
                        {
                            return false;
                        }
                    } else if shell
                        && (!header.ends_with(lang.pick(" — exit 0", " — код выхода 0"))
                            || !row
                                .content
                                .lines()
                                .nth(1)
                                .is_some_and(|cmd| cmd.starts_with("$ ")))
                    {
                        return false;
                    }
                    if !running
                        && !shell
                        && !patch
                        && !header.ends_with(lang.pick(" — done", " — готово"))
                    {
                        return false;
                    }
                    let text = row
                        .content
                        .to_lowercase()
                        .replace(r#""truncated": false"#, "");
                    ![
                        "warning",
                        "stderr",
                        "error",
                        "truncat",
                        "предупреж",
                        "ошибк",
                        "сокращён",
                    ]
                    .iter()
                    .any(|key| text.contains(key))
                })
                .count();
            if count == 0 {
                if label != tool {
                    let content = format!("{label}{}", &messages[start].content[tool.len()..]);
                    messages[start].content = content;
                }
                start += 1;
                continue;
            }
            let origin = &source[tool.len()..];
            let mut summary = format!("{label}{origin}");
            if count > 1 {
                summary.push_str(&format!("  ×{count}"));
            }
            let targets = messages[start..start + count]
                .iter()
                .take(2)
                .filter_map(|row| {
                    let mut lines = row.content.lines();
                    let header = lines.next()?;
                    if patch && !running {
                        return header.strip_prefix(source)?.strip_prefix(" — ");
                    }
                    let detail = lines.next()?;
                    if shell {
                        return detail.strip_prefix("$ ");
                    }
                    let args = detail
                        .strip_prefix(super::tool_argument_icon(tool))?
                        .trim_start();
                    [
                        "query: ",
                        "pattern: ",
                        "url: ",
                        "path: ",
                        "file_path: ",
                        "patch: ",
                    ]
                    .into_iter()
                    .find_map(|key| args.split(" · ").find_map(|pair| pair.strip_prefix(key)))
                })
                .collect::<Vec<_>>();
            if !targets.is_empty() {
                let target = super::short(&targets.join(", "), 72);
                if patch && !running && count == 1 {
                    summary = format!("{target}{origin}");
                } else {
                    if let [first, _] = targets.as_slice() {
                        let offset = summary.len() + 2;
                        second_targets
                            .insert(start, offset + first.len() + 2..offset + target.len());
                    }
                    summary.push_str(&format!("  {target}"));
                }
                if count > 2 {
                    summary.push_str(" …");
                }
            }
            summary.push_str("  · Ctrl+T");
            messages[start].content = summary;
            // Keep transcript indices stable for images, navigation and expanded results.
            for row in &mut messages[start + 1..start + count] {
                row.content.clear();
            }
            start += count;
        }
        second_targets
    }

    pub fn display_messages(&self) -> Vec<AppMessage> {
        let end = self
            .navigation
            .editing
            .as_ref()
            .and_then(|edit| {
                self.messages
                    .iter()
                    .enumerate()
                    .filter(|(_, message)| message.role == super::app::AppMessageRole::User)
                    .nth(edit.user_turn)
                    .map(|(index, _)| index)
            })
            .unwrap_or(self.messages.len());
        let mut messages: Vec<_> = self
            .messages
            .iter()
            .take(end)
            .enumerate()
            .map(|(index, message)| {
                let expanded = self.tool_expanded(index);
                let mut message = message.clone();
                if let Some(full) = self.full_tools.get(&index) {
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
                if let Some(output) = self.live_tools.get(&index) {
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
            app.push_tool_message("later tool".into());
            app.full_tools.insert(3, "full later tool".into());
            app.push_kodrik_message("later answer".into());
            app.input = "draft".into();
            app.input_cursor = 5;
            app.select_user_turn(1);
            assert_eq!(
                app.display_messages().len(),
                5,
                "selection still previews history"
            );
            app.update_message_navigation(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            assert_eq!(app.display_messages().len(), 2);
            assert_eq!(app.messages.len(), 5, "saved history must stay intact");
            app.cancel_message_navigation();
            assert_eq!(app.display_messages().len(), 5);
            assert_eq!(app.input, "draft");
            app.select_user_turn(0);
            app.update_message_navigation(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            assert!(app.display_messages().is_empty());
        }
    }

    #[test]
    fn ctrl_t_in_russian_layout_toggles_details_without_changing_text_input() {
        let mut app = App::default();
        app.update(KeyEvent::new(KeyCode::Char('е'), KeyModifiers::NONE));
        assert_eq!(app.input, "е");
        app.update(KeyEvent::new(KeyCode::Char('е'), KeyModifiers::CONTROL));
        assert!(app.tools_expanded);
        assert_eq!(app.input, "е");
    }

    #[test]
    fn inline_toggle_preserves_draft_and_keeps_editing() {
        let mut app = App {
            input: "draft".into(),
            input_cursor: 5,
            scroll: 42,
            ..Default::default()
        };
        app.push_tool_message("compact".into());
        app.full_tools.insert(0, "complete payload".into());
        app.push_tool_message("no details".into());
        assert_eq!(
            app.display_messages()[0].content,
            "compact\nCtrl+T to expand"
        );
        assert_eq!(app.display_messages()[1].content, "no details");
        app.update(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
        assert!(app.tools_expanded);
        assert_eq!(app.input, "draft");
        assert_eq!(app.scroll, 42);
        assert!(
            app.display_messages()[0]
                .content
                .contains("complete payload")
        );
        assert_eq!(app.messages[0].content, "compact");
        app.update(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert_eq!(app.input, "draftx");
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
