use super::*;
use crate::agent::message::MessageVisibility;
use crate::{
    agent::message::Message,
    remote::protocol::{ChatCommand, RemoteChatSnapshot},
};

const HISTORY_BYTES: usize = 1024 * 1024;

fn remote_busy_mode(follow_up: bool) -> BusyMode {
    if follow_up {
        BusyMode::FollowUp
    } else {
        BusyMode::Steer
    }
}

fn queued_summaries(queued: &[Value]) -> Vec<Value> {
    let mut summaries = Vec::new();
    let mut bytes = 0;
    for row in queued {
        let mut summary = json!({"text":row["text"], "photos":row["photos"], "files":row["files"]});
        bound_control_text(&mut summary["text"]);
        if let Some(files) = summary["files"].as_array_mut() {
            files.truncate(16);
            for file in files {
                bound_control_text(file);
            }
        }
        let size = serde_json::to_vec(&summary).map_or(0, |value| value.len());
        if bytes + size > 32 * 1024 {
            summaries.push(json!({"text":format!("[{} more queued messages]", queued.len() - summaries.len())}));
            break;
        }
        bytes += size;
        summaries.push(summary);
    }
    summaries
}

#[test]
fn remote_queued_summaries_bound_text_without_losing_attachment_counts() {
    let queued = vec![
        json!({"id":"q", "text":"я".repeat(20_000), "photos":2, "files":["x".repeat(20_000)]}),
    ];
    let summary = queued_summaries(&queued);
    assert!(summary[0]["text"].as_str().unwrap().len() < 5000);
    assert_eq!(summary[0]["photos"], 2);
    assert!(summary[0]["files"][0].as_str().unwrap().len() < 5000);
    assert!(serde_json::to_vec(&summary).unwrap().len() < 16 * 1024);
}

pub(super) fn group_starts(session: &Session) -> Vec<usize> {
    use crate::agent::message::Message;
    let mut starts = Vec::new();
    let mut assistant = false;
    for (index, message) in session.messages().iter().enumerate() {
        let user = matches!(message, Message::User(_));
        if message.visible_user().is_some() || !user && !assistant {
            starts.push(index);
        }
        assistant = !user;
    }
    starts
}

#[test]
fn remote_history_skips_the_wakeup_group_and_counts_only_visible_turns() {
    use crate::agent::{
        AssistantMessage, UserMessage,
        message::{Message, WAKEUP_EVENT_HEADER},
    };
    let mut session = Session::new(SessionId::new("chat"));
    let user = |content: String| {
        Message::User(UserMessage {
            content,
            browser_client_id: None,
            browser_context: None,
            files: vec![],
            images: vec![],
        })
    };
    session.push(user("First".into()));
    for content in ["Earlier result", "Wakeup result"] {
        session.push(Message::Assistant(AssistantMessage {
            phase: None,
            content: content.into(),
        }));
        if content == "Earlier result" {
            session.push(user(format!("{WAKEUP_EVENT_HEADER}Task data:\n{{\"instruction\":\"private task\",\"due_at\":\"2026-12-03T14:00:00Z\",\"actual_time\":\"2026-12-03T14:00:00Z\"}}")));
        }
    }
    session.push(user("Second".into()));
    assert_eq!(group_starts(&session), [0, 1, 3, 4]);
    assert_eq!(
        history_group(&session, 1, 3)["parts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        history_group(&session, 3, 4)["parts"][0]["text"],
        "Wakeup result"
    );
    assert_eq!(history_group(&session, 4, 5)["user_turn"], 1);
}

pub(super) fn history_group(session: &Session, start: usize, end: usize) -> Value {
    let mut rows = super::super::chat_stream::project_history_range(session, start, end, true);
    let row = rows.first_mut().expect("Nonempty message group");
    if row["role"] == "user" {
        row["user_turn"] = json!(
            session.messages()[..start]
                .iter()
                .filter(|message| message.visible_user().is_some())
                .count()
        );
    }
    let parts = row["parts"].as_array_mut().unwrap();
    for part in parts {
        if let Some(url) = part["url"]
            .as_str()
            .and_then(|url| url.strip_prefix("../api/chat/"))
        {
            part["url"] = json!(format!("./api/remote/chat/{url}"));
        }
    }
    rows.remove(0)
}

fn bound_value(value: &mut Value, max: usize) {
    if serde_json::to_vec(value).is_ok_and(|v| v.len() > max) {
        *value = json!({"truncated":true,"message":"Full result remains in server history"});
    }
}

fn remote_live(view: &crate::agent::run_view::RunView) -> Value {
    const LIVE_BYTES: usize = 32 * 1024;
    let mut live = json!(view.live);
    live.as_object_mut().unwrap().remove("tool_output");
    // Reserve room for the preview before bounding model text (including committed text).
    // Keep the preview in run metadata, not in the incremental history frames.
    if let Some(preview) = super::super::chat_stream::active_tool_preview(view) {
        let preview = json!(preview);
        // Account for the new property and leave room for bound_value's truncation marker.
        let size = serde_json::to_vec(&preview).unwrap().len() + ",\"tool_output\":".len();
        if size <= LIVE_BYTES - 1024 {
            bound_value(&mut live, LIVE_BYTES - size);
            live["tool_output"] = preview;
            return live;
        }
    }
    bound_value(&mut live, LIVE_BYTES);
    live
}

fn bound_control_text(value: &mut Value) {
    if let Some(text) = value.as_str().filter(|text| text.len() > 4096) {
        *value = json!(format!("{}…", text.chars().take(1024).collect::<String>()));
    }
}

pub(super) fn project_group(row: &mut Value, id: &str) {
    let index = row["id"]
        .as_str()
        .and_then(|id| id.rsplit(':').next())
        .unwrap_or("0");
    let reference = format!("./api/remote/chat/sessions/{id}/history/{index}");
    if let Some(parts) = row["parts"].as_array_mut() {
        for part in parts {
            if let Some(url) = part["url"]
                .as_str()
                .and_then(|url| url.strip_prefix("../api/chat/"))
            {
                part["url"] = json!(format!("./api/remote/chat/{url}"));
            }
            if serde_json::to_vec(part).is_ok_and(|bytes| bytes.len() > 16 * 1024) {
                let mut projection = json!({"truncated":true,"reference":reference});
                if part["result_message"].is_u64() {
                    projection["result_message"] = part["result_message"].clone();
                }
                if part["call_message"].is_u64() {
                    projection["call_message"] = part["call_message"].clone();
                }
                for key in ["message_index", "finished_work"] {
                    if let Some(value) = part.get(key) {
                        projection[key] = value.clone();
                    }
                }
                if part["origin"].is_object() {
                    projection["origin"] = part["origin"].clone();
                }
                for key in [
                    "type",
                    "toolCallId",
                    "toolName",
                    "state",
                    "mediaType",
                    "filename",
                ] {
                    if let Some(value) = part
                        .get(key)
                        .filter(|value| value.as_str().is_some_and(|s| s.len() <= 256))
                    {
                        projection[key] = value.clone();
                    }
                }
                if let Some(text) = part["text"].as_str() {
                    projection["text"] = json!(text.chars().take(2048).collect::<String>());
                }
                *part = projection;
            }
        }
    }
    if serde_json::to_vec(row).is_ok_and(|bytes| bytes.len() > 64 * 1024) {
        let parts = row["parts"]
            .as_array_mut()
            .map(std::mem::take)
            .unwrap_or_default();
        row["parts"] = json!([{"type":"text","text":"Earlier message parts truncated","truncated":true,"reference":reference}]);
        row.as_object_mut().unwrap().remove("versions");
        // Keep the newest work visible instead of replacing every subsequent update with a stub.
        let mut size = serde_json::to_vec(row).unwrap().len();
        let mut keep = 0;
        for part in parts.iter().rev() {
            let bytes = serde_json::to_vec(part).unwrap().len() + 1;
            if size + bytes > 64 * 1024 {
                break;
            }
            size += bytes;
            keep += 1;
        }
        let start = parts.len() - keep;
        row["parts"]
            .as_array_mut()
            .unwrap()
            .extend(parts.into_iter().skip(start));
    }
}

impl Chat {
    pub(super) async fn decorate_origins(
        &self,
        id: &str,
        session: &Session,
        snapshot: &mut Value,
        keep_call_indices: bool,
    ) -> anyhow::Result<()> {
        let calls: Vec<_> = snapshot["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|row| row["parts"].as_array().into_iter().flatten())
            .filter(|part| {
                part["type"] == "dynamic-tool"
                    && part["toolName"]
                        .as_str()
                        .is_some_and(|name| name.starts_with("local__"))
            })
            .filter_map(|part| {
                Some((
                    part["toolCallId"].as_str()?.to_owned(),
                    part["toolName"].as_str()?.to_owned(),
                    part["call_message"]
                        .as_u64()
                        .and_then(|index| usize::try_from(index).ok()),
                ))
            })
            .collect();
        let origins = self
            .sessions
            .remote_history_origins(&SessionId::new(id), calls)
            .await?;
        for row in snapshot["messages"].as_array_mut().into_iter().flatten() {
            let mut files = Vec::new();
            for part in row["parts"].as_array_mut().into_iter().flatten() {
                // Native preview matching links an image to its call and result indices.
                if !keep_call_indices && let Some(part) = part.as_object_mut() {
                    part.remove("call_message");
                }
                if let Some(origin) = part["toolCallId"]
                    .as_str()
                    .and_then(|call| origins.get(call))
                {
                    part["origin"] = origin.clone();
                    if part["type"] == "dynamic-tool"
                        && let Some(index) = part["result_message"].as_u64()
                    {
                        let saved =
                            session
                                .messages()
                                .get(index as usize)
                                .and_then(|item| match item {
                                    crate::agent::message::Message::ToolResult(result) => {
                                        Some(result)
                                    }
                                    _ => None,
                                });
                        let call = session
                            .messages()
                            .iter()
                            .take(index as usize)
                            .rev()
                            .find_map(|item| match item {
                                crate::agent::message::Message::ToolCall(call)
                                    if part["toolCallId"] == call.call_id =>
                                {
                                    Some(call.clone())
                                }
                                _ => None,
                            });
                        if let (Some(result), Some(call)) = (saved, call)
                            && let Some(file) = self
                                .sessions
                                .remote_saved_file(
                                    &SessionId::new(id),
                                    call,
                                    result.content.output.clone(),
                                )
                                .await?
                        {
                            part["attachment_saved"] = json!(true);
                            files.push(json!({"type":"file","toolCallId":part["toolCallId"],"origin":origin,"filename":file.filename,"mediaType":file.mime_type,"url":format!("../api/chat/sessions/{id}/attachments/{index}/tool_files/0")}));
                        }
                    }
                }
            }
            if let Some(parts) = row["parts"].as_array_mut() {
                parts.extend(files)
            }
        }
        Ok(())
    }

    pub(super) async fn create_conversation(&self) -> Result<Value, Response> {
        let id = SessionId::new(uuid::Uuid::new_v4().to_string());
        let session = Session::new(id.clone());
        let id = id.as_str().to_owned();
        self.sessions
            .with_connection(move |db| {
                db.execute(
                    "INSERT INTO active_sessions(conversation_id,session_id) VALUES(?1,?1)",
                    [&id],
                )?;
                Ok(())
            })
            .await
            .map_err(internal)?;
        Ok(
            json!({"id":session.id().as_str(), "title":"Новый диалог", "title_default":true, "busy":false, "updated_at":null}),
        )
    }

    pub(super) async fn stop_conversation(&self, id: String) -> Result<(), Response> {
        let chat = self.clone();
        tokio::spawn(async move {
            let _runs = chat.runs.lock().await;
            chat.session(&id).await?;
            chat.stop(&id).await.map_err(internal)
        })
        .await
        .map_err(|e| internal(e.into()))?
    }

    pub(crate) async fn remote_snapshot(
        &self,
        id: &SessionId,
    ) -> Result<RemoteChatSnapshot, Response> {
        self.remote_page(id, None).await
    }

    pub(crate) async fn remote_complete_snapshot(
        &self,
        id: &SessionId,
    ) -> Result<RemoteChatSnapshot, Response> {
        self.remote_page_mode(id, None, true).await
    }

    pub(crate) async fn remote_history(
        &self,
        id: &SessionId,
        cursor: &str,
    ) -> Result<RemoteChatSnapshot, Response> {
        let (session, index) = cursor
            .rsplit_once(':')
            .ok_or_else(|| error(StatusCode::BAD_REQUEST, "Invalid history cursor"))?;
        if session != id.as_str() {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "Cursor belongs to another session",
            ));
        }
        let end = index
            .parse()
            .map_err(|_| error(StatusCode::BAD_REQUEST, "Invalid history cursor"))?;
        self.remote_page(id, Some(end)).await
    }

    async fn remote_page(
        &self,
        id: &SessionId,
        end: Option<usize>,
    ) -> Result<RemoteChatSnapshot, Response> {
        self.remote_page_mode(id, end, false).await
    }

    async fn remote_page_mode(
        &self,
        id: &SessionId,
        end: Option<usize>,
        complete: bool,
    ) -> Result<RemoteChatSnapshot, Response> {
        let session = self.session(id.as_str()).await?;
        if session.webhook_instruction.is_some() {
            return Err(error(StatusCode::NOT_FOUND, "Conversation not found"));
        }
        let view = self
            .conversation_view(id.as_str())
            .await
            .map_err(internal)?;
        let starts = group_starts(&view.session);
        let end = end.unwrap_or(starts.len());
        if end > starts.len() {
            return Err(error(StatusCode::BAD_REQUEST, "Invalid history cursor"));
        }
        let mut messages = Vec::new();
        let mut start = end;
        let mut remaining = HISTORY_BYTES - 64 * 1024;
        while start > 0 && (complete || messages.len() < 200) {
            let group_end = starts
                .get(start)
                .copied()
                .unwrap_or(view.session.messages().len());
            let mut row = history_group(&view.session, starts[start - 1], group_end);
            if complete {
                // A growing assistant group keeps its creation time; changing its prefix resends all parts.
                row["created_at"] = json!(view.session.message_time(starts[start - 1]));
            } else {
                project_group(&mut row, id.as_str());
            }
            let size = serde_json::to_vec(&row)
                .map_err(|e| internal(e.into()))?
                .len();
            if !complete && size + 1 > remaining {
                break;
            }
            remaining = remaining.saturating_sub(size + 1);
            messages.push(row);
            start -= 1;
        }
        messages.reverse();
        let mut decorated = json!({"messages":messages});
        self.decorate_versions(id.as_str(), &mut decorated)
            .await
            .map_err(internal)?;
        self.decorate_origins(id.as_str(), &view.session, &mut decorated, true)
            .await
            .map_err(internal)?;
        let mut messages: Vec<Value> = decorated["messages"]
            .as_array_mut()
            .unwrap()
            .drain(..)
            .collect();
        for row in &mut messages {
            if !complete {
                project_group(row, id.as_str());
            }
        }
        // Branch metadata counts against the same wire budget as message content.
        while !complete
            && serde_json::to_vec(&messages)
                .map_err(|e| internal(e.into()))?
                .len()
                > HISTORY_BYTES - 64 * 1024
        {
            messages.remove(0);
            start += 1;
        }
        let versions = Value::Null;
        let (usage, cost) = crate::billing::dialogue_usage_and_cost(&self.sessions, &view.session)
            .await
            .map_err(internal)?;
        let mut run = json!({"busy":view.busy,"blocked_reason":view.blocked_reason,
            "queued":queued_summaries(&view.queued),
            "clear_completed_plan":!view.queued.is_empty(),
            "model":self.runner.displayed_model(&view.session),
            "session_cost":cost,
            "model_override":view.session.model_override(),
            "token_usage":usage,
            "context_tokens":view.session.input_tokens,
            "context_limit":self.runner.context_window_tokens(&view.session),
            "context_compaction_threshold":self.runner.context_compaction_threshold(),
            "compaction":view.run.as_ref().and_then(|r| r.compaction.as_ref()),
            "async_questions":view.remote_questions,
            "phase":view.run.as_ref().map(|r| crate::agent::tools::ask_user::public_phase(&r.run.phase)),
            "pending_question":view.run.as_ref().and_then(|r| crate::agent::tools::ask_user::visible_question(&r.run, "remote_tui")),
            "started_at":view.run.as_ref().map(|r| r.run.started_at),
            "finished_at":view.run.as_ref().and_then(|r| r.run.finished_at),
            "live":view.run.as_ref().map(remote_live),
            "remote_operations":view.run.as_ref().map(|r| &r.remote_operations),
            "command_approvals":self.sessions.pending_command_approvals(id.as_str()).await.map_err(internal)?,
            "command_audit_mode":self.sessions.command_audit_mode(id.as_str()).await.map_err(internal)?});
        // Output budgets must never erase busy/phase or silently discard pending controls.
        if let Some(title) = self.sessions.stored_session_title(id).await {
            run["session_title"] = json!(title.chars().take(160).collect::<String>());
        }
        for field in ["remote_operations", "compaction"] {
            bound_value(&mut run[field], 32 * 1024);
        }
        for field in ["model", "blocked_reason"] {
            bound_control_text(&mut run[field]);
        }
        if let Some(phase) = run["phase"].as_object_mut() {
            for value in phase.values_mut() {
                if let Some(fields) = value.as_object_mut() {
                    for value in fields.values_mut() {
                        bound_control_text(value);
                    }
                }
            }
        }
        let approvals = run["command_approvals"].as_array_mut().unwrap();
        let count = approvals.len();
        approvals.truncate(1); // The TUI reviews one exact invocation at a time.
        let unavailable = approvals
            .first()
            .filter(|approval| {
                serde_json::to_vec(approval).is_ok_and(|bytes| bytes.len() > 512 * 1024)
            })
            .map(|approval| json!({"id":approval["id"],"tool_name":approval["tool_name"]}));
        if unavailable.is_some() {
            approvals.clear();
        }
        run["pending_approval_count"] = json!(count);
        run["approval_unavailable"] = json!(unavailable);
        let environment = match self.runner.environments() {
            Some(service) => service.status(id).await,
            None => None,
        };
        Ok(RemoteChatSnapshot {
            session_id: id.clone(),
            revision: view.revision,
            environment_revision: self.environment_revision(),
            messages,
            previous_cursor: (start > 0).then(|| format!("{}:{start}", id.as_str())),
            run: Some(run),
            versions,
            environment,
        })
    }

    pub(super) async fn remote_sessions(
        &self,
        limit: usize,
        offset: usize,
        scope: crate::agent::session::picker::Scope,
        query: String,
    ) -> Result<Value, Response> {
        use crate::agent::session::picker::{MAX_PAGE, MAX_QUERY};
        if !(1..=MAX_PAGE).contains(&limit) || offset > i64::MAX as usize || query.len() > MAX_QUERY
        {
            return Err(error(StatusCode::BAD_REQUEST, "Invalid conversation page"));
        }
        let rows = self
            .sessions
            .picker_page(scope, query, limit, offset)
            .await
            .map_err(internal)?;
        Ok(json!(rows.into_iter().map(|row| json!({
            "id":row.id, "root_id":row.root, "title":row.title.unwrap_or_else(|| "Новый диалог".into()),
            "pinned":row.pinned, "updated_at":row.updated_at
        })).collect::<Vec<_>>()))
    }

    pub(super) async fn remote_command(
        &self,
        id: &SessionId,
        command: ChatCommand,
    ) -> Result<Value, Response> {
        if !matches!(command, ChatCommand::New) {
            let session = self.session(id.as_str()).await?;
            if session.webhook_instruction.is_some() {
                return Err(error(StatusCode::NOT_FOUND, "Conversation not found"));
            }
        }
        match command {
            ChatCommand::AnswerQuestion {
                question_id,
                answer,
            } => {
                let worker = self.clone();
                let id = id.as_str().to_owned();
                tokio::spawn(async move {
                    worker
                        .accept_question(id, question_id, "remote_tui", answer)
                        .await
                })
                .await
                .map_err(|e| internal(e.into()))??;
                Ok(json!({"ok":true}))
            }
            ChatCommand::Models => self.models().await,
            ChatCommand::SetModel { model } => {
                self.set_model(id.as_str(), model).await?;
                Ok(json!({"ok":true}))
            }
            ChatCommand::SubmissionStatus { request_id } => {
                let request = request_id.to_string();
                let mut submission = self
                    .sessions
                    .submission(web_conversation(id.as_str()).as_str(), &request)
                    .await
                    .map_err(internal)?;
                if submission.is_none() {
                    let original = id.as_str().to_owned();
                    let branch = request.clone();
                    let belongs = self
                        .sessions
                        .with_connection(move |db| {
                            let root = crate::agent::session::branches::root(db, &original)?;
                            Ok(crate::agent::session::branches::read_branches(db)?
                                .iter()
                                .any(|candidate| candidate.id == branch && candidate.root == root))
                        })
                        .await
                        .map_err(internal)?;
                    if belongs {
                        submission = self
                            .sessions
                            .submission(&request, &request)
                            .await
                            .map_err(internal)?;
                    }
                }
                Ok(submission.map_or(
                    Value::Null,
                    |record| json!({"status":record.status,"session_id":record.session_id}),
                ))
            }
            ChatCommand::RecallQueued { request_id } => {
                let recalled = self
                    .runner
                    .recall_tui_follow_up(&web_conversation(id.as_str()), &request_id.to_string())
                    .await
                    .map_err(internal)?;
                Ok(json!({"recalled": recalled}))
            }
            ChatCommand::Send {
                request_id,
                text,
                follow_up,
            } => {
                let input = Input {
                    browser_client_id: None,
                    browser_context: None,
                    id: id.as_str().into(),
                    request_id: request_id.to_string(),
                    text,
                };
                tokio::spawn(admit_message(
                    self.clone(),
                    input,
                    vec![],
                    true,
                    remote_busy_mode(follow_up),
                ))
                .await
                .map_err(|e| internal(e.into()))?
            }
            ChatCommand::SendImages {
                request_id,
                text,
                images,
                follow_up,
            } => {
                let uploads = tokio::task::spawn_blocking(move || {
                    crate::web::chat_upload::image_uploads(images)
                })
                .await
                .map_err(|e| internal(e.into()))?
                .map_err(|e| error(StatusCode::BAD_REQUEST, &e.to_string()))?;
                let input = Input {
                    browser_client_id: None,
                    browser_context: None,
                    id: id.as_str().into(),
                    request_id: request_id.to_string(),
                    text,
                };
                tokio::spawn(admit_message(
                    self.clone(),
                    input,
                    uploads,
                    true,
                    remote_busy_mode(follow_up),
                ))
                .await
                .map_err(|e| internal(e.into()))?
            }
            ChatCommand::New => self.create_conversation().await,
            ChatCommand::Stop => {
                self.stop_conversation(id.as_str().into()).await?;
                Ok(Value::Null)
            }
            ChatCommand::Select { session_id } => {
                let session = self.session(session_id.as_str()).await?;
                if session.webhook_instruction.is_some() {
                    return Err(StatusCode::NOT_FOUND.into_response());
                }
                self.remember_branch(session_id.as_str()).await?;
                if session
                    .messages()
                    .iter()
                    .any(|message| matches!(message, Message::Assistant(_)))
                {
                    self.start_title(&session_id).await;
                }
                Ok(json!({"id":session_id}))
            }
            ChatCommand::SelectVersion {
                session_id,
                user_turn,
            } => {
                let session = self.session(id.as_str()).await?;
                let index = session
                    .messages()
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m.visible_user().is_some())
                    .nth(user_turn)
                    .map(|(index, _)| index)
                    .ok_or_else(|| error(StatusCode::BAD_REQUEST, "User turn not found"))?;
                let branches = self
                    .sessions
                    .with_connection(|db| crate::agent::session::branches::read_branches(db))
                    .await
                    .map_err(internal)?;
                let versions = crate::agent::session::branches::message_versions(
                    id.as_str(),
                    index,
                    &branches,
                );
                if !versions
                    .is_some_and(|v| v.ids.iter().any(|version| version == session_id.as_str()))
                {
                    return Err(error(StatusCode::BAD_REQUEST, "Version not found"));
                }
                let selected = self.session(session_id.as_str()).await?;
                if selected.webhook_instruction.is_some() {
                    return Err(StatusCode::NOT_FOUND.into_response());
                }
                self.remember_branch(session_id.as_str()).await?;
                Ok(json!({"id":session_id}))
            }
            ChatCommand::Edit {
                request_id,
                user_turn,
                text,
            } => {
                let session = self.session(id.as_str()).await?;
                let index = session
                    .messages()
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m.visible_user().is_some())
                    .nth(user_turn)
                    .map(|(i, _)| i)
                    .ok_or_else(|| error(StatusCode::BAD_REQUEST, "User turn not found"))?;
                management::edit_message(
                    self.clone(),
                    id.as_str().into(),
                    index,
                    management::Edit {
                        request_id: request_id.to_string(),
                        text,
                    },
                    false,
                )
                .await
            }
            ChatCommand::DecideApproval { approval_id, allow } => {
                self.decide_approval(id.as_str().into(), approval_id, allow)
                    .await?;
                Ok(Value::Null)
            }
            ChatCommand::TrustApproval { approval_id } => {
                self.sessions
                    .disable_command_audit_for_approval(id.as_str(), &approval_id)
                    .await
                    .map_err(internal)?;
                Ok(Value::Null)
            }
            ChatCommand::SetAuditMode { mode } => {
                let mode = serde_json::from_value(json!(mode))
                    .map_err(|_| error(StatusCode::BAD_REQUEST, "Invalid audit mode"))?;
                self.set_audit_mode(id.as_str().into(), mode).await?;
                Ok(Value::Null)
            }
        }
    }
}
