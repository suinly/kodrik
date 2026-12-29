use super::*;

impl app::TranscriptState {
    pub(super) fn start_tool(
        &mut self,
        call_id: String,
        name: &str,
        arguments: &serde_json::Value,
        language: Language,
    ) -> bool {
        if name == "update_plan" {
            return true;
        }
        let (header, arguments_full) = tool_call_display(name, arguments, language);
        self.full_tools.insert(self.messages.len(), arguments_full);
        self.pending_tools.insert(call_id, self.messages.len());
        self.push_tool_message(header);
        false
    }

    pub(super) fn finish_tool(
        &mut self,
        call_id: String,
        failed: bool,
        output: serde_json::Value,
        images: Vec<crate::agent::Image>,
        language: Language,
        jobs: &mut HashMap<uuid::Uuid, serde_json::Value>,
    ) -> bool {
        let question_posted = !failed && is_async_question_receipt(&output);
        if question_posted && !self.pending_tools.contains_key(&call_id) {
            // Progress events are best effort; recovery renders the saved call by name.
            return false;
        }
        if images.is_empty()
            && !failed
            && output == "Plan updated"
            && !self.pending_tools.contains_key(&call_id)
        {
            return false;
        }
        let full_index = self
            .pending_tools
            .get(&call_id)
            .copied()
            .unwrap_or(self.messages.len());
        let tool = self
            .messages
            .get(full_index)
            .map(|message| tool_call_name(&message.content))
            .unwrap_or_default();
        let waiting = tool == "wait_agent";
        let shell = tool == "exec_command";
        let unknown = tool.is_empty();
        let patch = tool == "apply_patch";
        let job = (shell || tool == "exec_job")
            .then(|| output["job_id"].as_str().zip(output["status"].as_str()))
            .flatten();
        let launch = shell
            && self.messages.get(full_index).is_some_and(|row| {
                row.content.lines().next().is_some_and(|header| {
                    header.rsplit_once(" — ").is_some_and(|(header, _)| {
                        header.ends_with(language.pick(" — background", " — в фоне"))
                    })
                })
            });
        if let Some((id, status)) = job
            && let Ok(id) = uuid::Uuid::parse_str(id)
        {
            if launch && matches!(status, "running" | "stopping") {
                self.job_rows.insert(full_index, id);
            } else if !launch && status != "running" {
                transcript::merge_job_updates(jobs, [(id, output.clone())]);
            }
        }
        let job_snapshot = job.is_some() && !launch;
        let command_result = (shell || unknown)
            .then(|| output.get("exit_code"))
            .flatten()
            .filter(|_| !failed);
        let files = (patch && !failed)
            .then(|| output["changed_files"].as_array())
            .flatten();
        let full = self.full_tools.entry(full_index).or_default();
        let result = if command_result.is_some() || job.is_some() || question_posted {
            String::new()
        } else {
            transcript::result_payload(&output, failed)
        };
        let preview = || transcript::result_preview(&result, language);
        let (failed, status, mut details) = if let Some((id, _)) = job {
            let (state, label) = job_display(&output, language);
            let mut details = String::new();
            if !full.ends_with(&format!(" · job_id: {}", short(id, 80))) {
                let row = format!("│ job_id: {}", short(id, 80));
                append_tool_details(full, &row);
                details = row;
            }
            if job_snapshot {
                let snapshot = format!("│ {}: {label}", language.pick("Job", "Задача"));
                append_tool_details(full, &snapshot);
                append_tool_details(&mut details, &snapshot);
            }
            append_tool_details(&mut details, &preview_job_output(&output, language));
            if job_snapshot {
                (false, language.pick("done", "готово").into(), details)
            } else {
                (failed || state == ToolState::Failed, label, details)
            }
        } else if failed {
            (true, language.pick("failed", "ошибка").into(), preview())
        } else if let Some(code) = command_result {
            let timed_out = output["timed_out"] == true;
            let status = if timed_out {
                language.pick("timed out", "время ожидания истекло").into()
            } else if let Some(code) = code.as_i64() {
                format!("{} {code}", language.pick("exit", "код выхода"))
            } else {
                language.pick("failed", "ошибка").into()
            };
            let details = command_output(&output, language);
            (timed_out || code.as_i64() != Some(0), status, details)
        } else if let Some(files) = files {
            let (status, details, expanded) = patch_summary(files, full, language);
            // Keep the argument summary and the readable diff, not the raw patch envelope.
            *full = self.messages[full_index]
                .content
                .split_once('\n')
                .map_or_else(String::new, |(_, arguments)| arguments.to_owned());
            append_tool_details(full, &expanded);
            (false, status, details)
        } else if question_posted {
            (
                false,
                language.pick("question sent", "вопрос отправлен").into(),
                String::new(),
            )
        } else if waiting {
            let (status, label) = match output["status"].as_str() {
                Some("running") => ("running", language.pick("running", "выполняется")),
                Some("stopped") => ("stopped", language.pick("stopped", "остановлен")),
                Some("failed") => ("failed", language.pick("failed", "ошибка")),
                _ => ("completed", language.pick("completed", "завершён")),
            };
            (status == "failed", label.into(), preview())
        } else {
            (false, language.pick("done", "готово").into(), preview())
        };
        let state = if failed {
            ToolState::Failed
        } else if (waiting && output["status"] == "running")
            || (launch && job.is_some_and(|(_, status)| matches!(status, "running" | "stopping")))
        {
            ToolState::Running
        } else {
            ToolState::Success
        };
        let expanded = if job.is_some() {
            expanded_job_output(&output, language)
        } else if command_result.is_some() {
            expanded_command_output(&output, language)
        } else if files.is_some() {
            let mut extra = output;
            if let Some(fields) = extra.as_object_mut() {
                fields.remove("changed_files");
            }
            if extra.as_object().is_some_and(|fields| fields.is_empty()) {
                String::new()
            } else {
                transcript::expanded_result(&transcript::result_payload(&extra, false))
            }
        } else {
            transcript::expanded_result(&result)
        };
        append_tool_details(full, &expanded);
        if !images.is_empty() {
            let fallback = format!("[Images: {}]", images.len());
            if !details
                .lines()
                .any(|line| line.trim_start_matches("│ ") == fallback)
            {
                append_tool_details(&mut details, &fallback);
            }
            if !full
                .lines()
                .any(|line| line.trim_start_matches("│ ") == fallback)
            {
                append_tool_details(full, &fallback);
            }
            self.history_images.insert(full_index, images);
        }
        if let Some(index) = self.pending_tools.remove(&call_id) {
            self.live_tools.remove(&index);
            let message = &mut self.messages[index];
            message.role = AppMessageRole::Tool(state);
            let header_end = message.content.find('\n').unwrap_or(message.content.len());
            if let Some((header, _)) = message.content[..header_end].rsplit_once(" — ") {
                message
                    .content
                    .replace_range(header.len()..header_end, &format!(" — {status}"));
            }
            append_tool_details(&mut message.content, &details);
            return true;
        }
        self.push_tool_message(if details.is_empty() {
            status
        } else {
            format!("{status}\n{details}")
        });
        self.messages.last_mut().unwrap().role = AppMessageRole::Tool(state);
        true
    }
}

pub(super) fn job_display(output: &serde_json::Value, language: Language) -> (ToolState, String) {
    let status = output["status"].as_str().unwrap_or_default();
    let active = matches!(status, "running" | "stopping");
    let code = output["exit_code"].as_i64();
    let label = match status {
        "running" => language.pick("running", "выполняется").into(),
        "stopping" => language.pick("stopping", "останавливается").into(),
        "stopped" => language.pick("stopped", "остановлен").into(),
        "timed_out" => language.pick("timed out", "время ожидания истекло").into(),
        "exited" if let Some(code) = code => {
            format!("{} {code}", language.pick("exit", "код выхода"))
        }
        _ => language.pick("failed", "ошибка").into(),
    };
    let state = if active {
        ToolState::Running
    } else if status == "stopped" || (status == "exited" && code == Some(0)) {
        ToolState::Success
    } else {
        ToolState::Failed
    };
    (state, label)
}

pub(super) fn preview_job_output(output: &serde_json::Value, language: Language) -> String {
    output["error"].as_str().map_or_else(
        || command_output(output, language),
        |error| transcript::result_preview(error, language),
    )
}

pub(super) fn expanded_job_output(output: &serde_json::Value, language: Language) -> String {
    output["error"].as_str().map_or_else(
        || expanded_command_output(output, language),
        transcript::expanded_result,
    )
}

pub(super) fn tool_call_name(content: &str) -> &str {
    content
        .lines()
        .next()
        .unwrap_or_default()
        .split(" — ")
        .next()
        .unwrap_or_default()
        .split(" · ")
        .next()
        .unwrap_or_default()
}

pub(super) fn append_tool_details(content: &mut String, details: &str) {
    if !details.is_empty() {
        if !content.is_empty() && !content.ends_with('\n') {
            content.push('\n');
        }
        content.push_str(details);
    }
}

pub(super) fn tool_argument_icon(tool: &str) -> char {
    match tool {
        "exec_command" => '$',
        "apply_patch" => 'Δ',
        "read_file" | "context_read" | "web_fetch" | "web_read" => '≡',
        "view_image" => '◉',
        "list_agents" | "spawn_agent" | "send_message" | "wait_agent" | "stop_agent" => '↳',
        "show_ui" | "publish_page" | "ui_components" => '▣',
        "wakeups" => '◷',
        tool if tool.ends_with("_search") => '⌕',
        _ => '›',
    }
}

pub(super) fn tool_call_display(
    name: &str,
    args: &serde_json::Value,
    language: Language,
) -> (String, String) {
    use serde_json::Value;

    let tool = tool_call_name(name);
    let mut header = name.to_owned();
    let shell = tool == "exec_command";
    let patch = tool == "apply_patch";
    let workdir = args["workdir"]
        .as_str()
        .filter(|dir| !dir.trim().is_empty());
    let duration = |ms| {
        if ms % 1000 == 0 {
            format!("{}s", ms / 1000)
        } else {
            format!("{ms}ms")
        }
    };
    if (shell || patch)
        && let Some(dir) = workdir
    {
        header.push_str(&format!(" — {}", short(dir, 160)));
    }
    if shell && let Some(ms) = args["timeout_ms"].as_u64() {
        header.push_str(&format!(" — {}", duration(ms)));
    }
    if shell && args["background"] == true {
        header.push_str(language.pick(" — background", " — в фоне"));
    }
    header.push_str(language.pick(" — running", " — выполняется"));

    let full = if (shell || tool == "exec_job")
        && args["cmd"].is_null()
        && let (Some(action @ ("status" | "wait" | "stop")), Some(id)) =
            (args["action"].as_str(), args["job_id"].as_str())
    {
        let line = format!("$ {action} · job_id: {}", short(id, 80));
        header.push('\n');
        header.push_str(&line);
        line
    } else if shell && let Some(cmd) = args["cmd"].as_str() {
        let mut chars = cmd.trim().chars();
        let preview: String = chars.by_ref().take(120).collect();
        header.push_str(&format!(
            "\n$ {}{}",
            preview,
            if chars.next().is_some() { "…" } else { "" }
        ));
        let mut full = format!("$ {cmd}");
        // The recognized options are already in the header; retain any other supplied options.
        if let Some(mut extra) = args.as_object().cloned() {
            for key in ["cmd", "workdir", "timeout_ms", "background"] {
                extra.remove(key);
            }
            extra.retain(|_, value| !value.is_null());
            if !extra.is_empty() {
                append_tool_details(&mut full, &transcript::payload(&Value::Object(extra)));
            }
        }
        full
    } else {
        let pairs = args
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| {
                if (shell || patch) && key == "workdir" && workdir.is_some()
                    || shell && key == "timeout_ms" && value.is_u64()
                {
                    return None;
                }
                let (key, text) = match value {
                    Value::Null => return None,
                    Value::String(text) if patch && key == "patch" => {
                        let mut paths = text.lines().filter_map(|line| {
                            [
                                "*** Add File: ",
                                "*** Delete File: ",
                                "*** Update File: ",
                                "*** Move to: ",
                            ]
                            .into_iter()
                            .find_map(|prefix| line.strip_prefix(prefix))
                        });
                        let mut preview = paths
                            .by_ref()
                            .take(3)
                            .map(|path| short(path, 48))
                            .collect::<Vec<_>>();
                        if paths.next().is_some() {
                            preview.push("…".into());
                        }
                        (
                            "patch",
                            if preview.is_empty() {
                                "…".into()
                            } else {
                                preview.join(", ")
                            },
                        )
                    }
                    Value::Number(_)
                        if tool == "wait_agent" && key == "timeout_ms" && value.is_u64() =>
                    {
                        ("timeout", duration(value.as_u64()?))
                    }
                    Value::String(text) => (key.as_str(), short(text, 80)),
                    Value::Array(_) => (key.as_str(), "[…]".into()),
                    Value::Object(_) => (key.as_str(), "{…}".into()),
                    _ => (key.as_str(), value.to_string()),
                };
                Some(format!("{}: {text}", short(key, 40)))
            });
        let mut pairs = pairs.peekable();
        if pairs.peek().is_some() {
            let preview = pairs.by_ref().take(4).collect::<Vec<_>>().join(" · ");
            header.push_str(&format!(
                "\n{} {}{}",
                tool_argument_icon(tool),
                short(&preview, 160),
                if pairs.next().is_some() {
                    " · …"
                } else {
                    ""
                }
            ));
        } else if !args.is_null() && !args.is_object() {
            header.push_str(&format!("\n{} …", tool_argument_icon(tool)));
        }
        if patch && let Some(text) = args["patch"].as_str() {
            text.to_owned()
        } else if args.is_null() || args.as_object().is_some_and(|map| map.is_empty()) {
            String::new()
        } else {
            transcript::payload(args)
        }
    };
    (header, full)
}

pub(super) fn short(text: &str, limit: usize) -> String {
    let clean = text.trim().replace(['\n', '\r', '\t'], " ");
    let mut chars = clean.chars();
    let result: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        format!("{result}…")
    } else {
        result
    }
}

pub(super) fn patch_summary(
    files: &[serde_json::Value],
    patch: &str,
    language: Language,
) -> (String, String, String) {
    if files.is_empty() {
        return (
            language.pick("No changes", "Без изменений").into(),
            String::new(),
            String::new(),
        );
    }
    let counts =
        |file: &serde_json::Value| Some((file["added"].as_u64()?, file["removed"].as_u64()?));
    let mut status = if let [file] = files {
        let action = match file["action"].as_str() {
            Some("added" | "add") => language.pick("Added", "Добавлен"),
            Some("deleted" | "delete") => language.pick("Deleted", "Удалён"),
            _ => language.pick("Edited", "Изменён"),
        };
        format!(
            "{action} {}",
            short(file["path"].as_str().unwrap_or("?"), 120)
        )
    } else if language == Language::Ru {
        format!("Изменено файлов: {}", files.len())
    } else {
        format!("Edited {} files", files.len())
    };
    if let Some((added, removed)) = files
        .iter()
        .try_fold((0u64, 0u64), |(added, removed), file| {
            let (a, r) = counts(file)?;
            Some((added.checked_add(a)?, removed.checked_add(r)?))
        })
    {
        status.push_str(&format!(" (+{added} -{removed})"));
    }
    let file_rows = (files.len() > 1)
        .then_some(files)
        .unwrap_or_default()
        .iter()
        .map(|file| {
            let path = short(file["path"].as_str().unwrap_or("?"), 120);
            match counts(file) {
                Some((a, r)) => format!("│ {path}  +{a} -{r}"),
                None => format!("│ {path}"),
            }
        });
    let mut rows: Vec<_> = file_rows.clone().take(6).collect();
    let mut expanded: Vec<_> = file_rows.collect();
    let mut hidden = expanded.len() - rows.len();
    let mut lines = patch.trim().lines();
    if lines.next() == Some("*** Begin Patch") && lines.next_back() == Some("*** End Patch") {
        expanded.extend(lines.clone().map(|line| format!("│ {line}")));
        rows.extend(lines.by_ref().take(6).map(|line| {
            let mut chars = line.chars();
            let text: String = chars.by_ref().take(160).collect();
            format!("│ {text}{}", if chars.next().is_some() { "…" } else { "" })
        }));
        hidden += lines.count();
    }
    if hidden > 0 {
        rows.push(transcript::hidden_lines(hidden, language));
    }
    (status, rows.join("\n"), expanded.join("\n"))
}

pub(super) fn selected_command_stream(output: &serde_json::Value) -> Option<(&'static str, &str)> {
    let streams = if output["exit_code"].as_i64() == Some(0) && output["timed_out"] != true
        || matches!(
            output["status"].as_str(),
            Some("running" | "stopping" | "stopped")
        ) {
        ["stdout", "stderr"]
    } else {
        ["stderr", "stdout"]
    };
    streams
        .into_iter()
        .filter_map(|stream| Some((stream, output[stream].as_str()?)))
        .find(|(_, text)| !text.trim().is_empty())
}

pub(super) fn expanded_command_output(output: &serde_json::Value, language: Language) -> String {
    let Some((stream, text)) = selected_command_stream(output) else {
        return String::new();
    };
    let (truncated, path) = if stream == "stdout" {
        ("stdout_truncated", "stdout_path")
    } else {
        ("stderr_truncated", "stderr_path")
    };
    let mut result = transcript::expanded_result(text);
    if output[truncated] != true {
        return result;
    }
    if !result.ends_with('\n') {
        result.push('\n');
    }
    result.push_str("│ ");
    result.push_str(language.pick("Output truncated", "Вывод сокращён"));
    if let Some(path) = output[path].as_str() {
        let label = language.pick("Full output", "Полный вывод");
        result.push_str(&format!(" · {label}: {path}"));
    }
    result
}

pub(super) fn command_output(
    output: &serde_json::Value,
    language: crate::i18n::Language,
) -> String {
    let Some((_, text)) = selected_command_stream(output) else {
        return String::new();
    };

    transcript::result_preview(text, language)
}
