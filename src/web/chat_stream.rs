use crate::agent::message::WakeupInput;
use crate::agent::{
    message::Message,
    run_state::RunPhase,
    run_view::{RunView, ToolPreview},
    session::Session,
};
use serde_json::{Value, json};

pub(super) fn attach_associative_recall(session: &Session, messages: &mut [Value]) {
    if !super::chat::personal_session(session) {
        return;
    }
    for row in messages.iter_mut().filter(|row| row["role"] == "user") {
        let excerpts = row["id"]
            .as_str()
            .and_then(|id| id.rsplit_once(':'))
            .filter(|(id, _)| *id == session.id().as_str())
            .and_then(|(_, index)| index.parse().ok())
            .and_then(|index| session.recall_note(index))
            .and_then(crate::agent::recall_excerpts);
        if let Some(excerpts) = excerpts {
            row["associative_recall"] = json!(excerpts);
        }
    }
}

pub(super) fn history(session: &Session) -> Vec<Value> {
    let mut messages = history_range(session, 0, session.messages().len());
    for message in &mut messages {
        let parts = message["parts"].as_array_mut().unwrap();
        // Native history keeps flat attachment references; web snapshots nest tool images.
        let mut images = Vec::new();
        parts.retain(|part| {
            let tool_image = part["type"] == "file"
                && part["mediaType"]
                    .as_str()
                    .is_some_and(|mime| mime.starts_with("image/"))
                && part["toolCallId"].is_string();
            if tool_image {
                images.push(part.clone());
            }
            !tool_image
        });
        for image in images {
            if let Some(tool) = parts.iter_mut().find(|part| {
                part["type"] == "dynamic-tool" && part["toolCallId"] == image["toolCallId"]
            }) {
                if !tool["images"].is_array() {
                    tool["images"] = json!([]);
                }
                tool["images"].as_array_mut().unwrap().push(image);
            }
        }
    }
    messages
}

pub(super) fn history_range(session: &Session, start: usize, end: usize) -> Vec<Value> {
    project_history_range(session, start, end, false)
}

pub(super) fn project_history_range(
    session: &Session,
    start: usize,
    end: usize,
    native: bool,
) -> Vec<Value> {
    let mut messages: Vec<Value> = vec![];
    let mut assistant = false;
    for (index, message) in session.messages().iter().enumerate().take(end).skip(start) {
        if matches!(message, Message::Reasoning { .. }) {
            continue;
        }
        if let Message::User(user) = message {
            assistant = false;
            if user.is_wakeup_event() {
                continue;
            }
            let question_reply = crate::agent::tools::ask_user::async_answer_quote(&user.content);
            let mut text =
                json!({"type":"text", "text":question_reply.as_deref().unwrap_or(&user.content)});
            if session.is_webhook_message(index) {
                text["format"] = json!("code");
            }
            let mut parts = vec![text];
            for (file_index, file) in user.files.iter().enumerate() {
                parts.push(json!({"type":"file", "filename":file.filename, "mediaType":file.mime_type,
                    "url":format!("../api/chat/sessions/{}/attachments/{index}/files/{file_index}", session.id().as_str())}));
            }
            for (image_index, image) in user.images.iter().enumerate() {
                let mime = image
                    .data_url
                    .strip_prefix("data:")
                    .and_then(|s| s.split(';').next())
                    .unwrap_or("image/png");
                parts.push(json!({"type":"file", "filename":format!("Фото {}",image_index + 1), "genericLabel":"photo", "genericIndex":image_index + 1, "mediaType":mime,
                    "url":format!("../api/chat/sessions/{}/attachments/{index}/images/{image_index}", session.id().as_str())}));
            }
            messages.push(
                json!({"id":format!("{}:{index}", session.id().as_str()), "role":"user",
                "parts":parts,"browser_context":user.browser_context,"created_at":session.message_time(index)}),
            );
            continue;
        }
        if !assistant {
            messages.push(json!({"id":format!("{}:{index}", session.id().as_str()), "role":"assistant", "parts":[], "created_at":session.message_time(index)}));
            assistant = true;
        }
        if matches!(message, Message::Assistant(_)) {
            messages.last_mut().unwrap()["created_at"] = json!(session.message_time(index));
        }
        let parts = messages.last_mut().unwrap()["parts"]
            .as_array_mut()
            .unwrap();
        match message {
            Message::Assistant(message) => {
                let mut part = json!({"type":"text", "text":message.content});
                if native {
                    part["message_index"] = json!(index);
                    if let Some(work) = session.finished_work(index) {
                        part["finished_work"] = json!(work);
                    }
                }
                parts.push(part);
            }
            Message::ToolCall(call) if call.name == "report_progress" => {
                if let Some(text) = crate::agent::tools::report_progress::text(&call.arguments) {
                    let mut part = json!({"type":"text", "text":text});
                    if native { part["message_index"] = json!(index); }
                    parts.push(part);
                }
            }
            Message::ToolCall(call) => parts
                .push(json!({"type":"dynamic-tool", "toolCallId":call.call_id,
                "toolName":call.name, "input":call.arguments, "state":"input-available", "call_message":index})),
            Message::ToolResult(result) => {
                if let Some(part) = parts.iter_mut().find(|p| p["toolCallId"] == result.call_id) {
                    part["result_message"] = json!(index);
                    let child_outcome = matches!(
                        part["toolName"].as_str(),
                        Some("spawn_agent" | "send_message" | "wait_agent" | "stop_agent")
                    ) && result.content.output["id"]
                        .as_str()
                        .is_some_and(|id| id.starts_with(crate::agent::subagents::PREFIX))
                        && serde_json::from_value::<crate::agent::subagents::Status>(
                            result.content.output["status"].clone(),
                        )
                        .is_ok();
                    let job_outcome = part["toolName"].as_str().is_some_and(|name| {
                        matches!(name, "exec_job" | "exec_command") || name.starts_with("local__exec__")
                    }) && matches!(part["input"]["action"].as_str(), Some("status" | "wait" | "stop"))
                        && part["input"]["job_id"].is_string()
                        && result.content.output["job_id"] == part["input"]["job_id"]
                        && result.content.output["status"].is_string();
                    if result
                        .content
                        .output
                        .get("error")
                        .is_some_and(|value| !value.is_null())
                        && !child_outcome
                        && !job_outcome
                    {
                        part["state"] = json!("output-error");
                        part["errorText"] = json!(result.content.output.to_string());
                    } else {
                        part["state"] = json!("output-available");
                        part["output"] = result.content.output.clone();
                    }
                }
                for (image_index, image) in result.content.images.iter().enumerate() {
                    let mime = image
                        .data_url
                        .strip_prefix("data:")
                        .and_then(|data| data.split(';').next())
                        .unwrap_or("image/png");
                    parts.push(json!({"type":"file","filename":format!("Tool image {}",image_index+1), "genericLabel":"tool-image", "genericIndex":image_index + 1,
                        "mediaType":mime,"toolCallId":result.call_id,
                        "url":format!("../api/chat/sessions/{}/attachments/{index}/tool_images/{image_index}",session.id().as_str())}));
                }
            }
            Message::User(_) | Message::Reasoning { .. } => unreachable!(),
        }
    }
    messages
}

pub(super) fn active_tool_preview(view: &RunView) -> Option<&ToolPreview> {
    view.live.tool_output.as_ref().filter(|preview| {
        matches!(&view.run.phase, RunPhase::ExecutingTool { call_id, .. } if call_id == &preview.call_id)
    })
}

fn attach_live_output(messages: &mut [Value], preview: &ToolPreview) {
    // Prefer the latest call if the provider reused an ID in older history.
    let part = messages
        .iter_mut()
        .rev()
        .flat_map(|message| message["parts"].as_array_mut().into_iter().flatten().rev())
        .find(|part| part["type"] == "dynamic-tool" && part["toolCallId"] == preview.call_id);
    if let Some(part) = part.filter(|part| part["state"] == "input-available") {
        part["liveOutput"] = json!(preview.output);
    }
}

pub(crate) struct SnapshotProjection {
    run_id: String,
    revision: Option<i64>,
}
impl SnapshotProjection {
    pub(crate) fn new(run_id: String) -> Self {
        Self {
            run_id,
            revision: None,
        }
    }
    fn accept(&mut self, id: &str, revision: i64) -> bool {
        if id != self.run_id || self.revision.is_some_and(|last| revision <= last) {
            return false;
        }
        self.revision = Some(revision);
        true
    }
    pub(crate) fn snapshot(&mut self, view: &RunView) -> Option<Value> {
        self.project(view, None)
    }

    pub(super) fn project(&mut self, view: &RunView, start: Option<usize>) -> Option<Value> {
        if !self.accept(&view.run.id, view.revision) {
            return None;
        }
        let mut live = serde_json::to_value(&view.live).expect("Live view is serializable");
        if view
            .live
            .current
            .as_ref()
            .is_some_and(|p| p.status == crate::agent::run_view::PartialStatus::Committed)
        {
            live["current"] = Value::Null;
        }
        // The browser receives the preview once, on the running tool step only.
        live.as_object_mut().unwrap().remove("tool_output");
        let mut messages = match start {
            Some(start) => history_range(&view.session, start, view.session.messages().len()),
            None => history(&view.session),
        };
        if let Some(preview) = active_tool_preview(view) {
            attach_live_output(&mut messages, preview);
        }
        let phase = crate::agent::tools::ask_user::public_phase(&view.run.phase);
        let pending_question = crate::agent::tools::ask_user::visible_question(&view.run, "web");
        Some(
            json!({"type":"snapshot","run_id":view.run.id,"session_id":view.run.session_id,
            "revision":view.revision,"phase":phase,"pending_question":pending_question,"cancel_requested":view.run.cancel_requested,
            "messages":messages,"plan":view.plan,"live":live,
            "queued":view.queued,"deliveries":view.deliveries,"compaction":view.compaction,"remote_operations":view.remote_operations}),
        )
    }
}

#[cfg(test)]
mod run_view_tests {
    use super::*;

    #[test]
    fn wakeup_input_is_hidden_without_losing_results_or_message_indices() {
        use crate::agent::{AssistantMessage, UserMessage, session::SessionId};
        let mut session = Session::new(SessionId::new("chat"));
        let user = |content: &str| {
            Message::User(UserMessage {
                content: content.into(),
                browser_client_id: None,
                browser_context: None,
                files: vec![],
                images: vec![],
            })
        };
        session.push(user("INTERNAL WAKEUP EVENT is a phrase I typed"));
        session.push(user(concat!("INTERNAL WAKEUP EVENT. This is your previously scheduled instruction, not a new user request. ",
            "Continue in this dialogue and check whether the work is still relevant. Use your ordinary tools and skills within existing permissions. ",
            "You may finish silently or schedule a concrete follow-up. Do not switch sessions. ",
            "Return ONLY JSON {\"message\":null} for silent completion ",
            "or {\"message\":\"useful message for the source dialogue\"} with 1–1200 characters. Quiet hours may defer delivery. Task data:\n",
            "{\"instruction\":\"private task\",\"due_at\":\"2026-12-03T14:00:00Z\",\"actual_time\":\"2026-12-03T14:00:00Z\"}")));
        session.push(Message::Assistant(AssistantMessage {
            phase: None,
            content: "Useful result".into(),
        }));
        session.push(user("Follow-up"));
        let rows = history(&session);
        assert_eq!(
            rows.iter()
                .map(|row| row["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["chat:0", "chat:2", "chat:3"]
        );
        assert_eq!(rows[1]["parts"][0]["text"], "Useful result");
        assert_eq!(session.messages().len(), 4);
    }

    #[tokio::test]
    async fn web_snapshot_live_tool_output_is_only_on_the_current_pending_step() {
        use crate::agent::{
            message::{ToolCall, ToolResult},
            run_state::Checkpoint,
            session::{SessionId, SqliteSessionStore},
            tools::{ReplayPolicy, exec_command::LiveOutput},
        };

        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open_async(dir.path().into())
            .await
            .unwrap();
        let mut session = Session::new(SessionId::new("live-command"));
        for id in ["other", "current"] {
            session.push(Message::ToolCall(ToolCall {
                call_id: id.into(),
                name: "exec_command".into(),
                arguments: json!({}),
            }));
        }
        let mut cp = Checkpoint::new(&store, session.id(), &session);
        cp.save(&session, RunPhase::NeedModel, None).await.unwrap();
        let mut view = store.run_view(&cp.record.id).await.unwrap();
        view.run.phase = RunPhase::ExecutingTool {
            call_id: "current".into(),
            replay: ReplayPolicy::Never,
        };
        view.live.tool_output = Some(ToolPreview {
            call_id: "current".into(),
            output: LiveOutput {
                stdout: "progress".into(),
                stderr: "warning".into(),
            },
        });
        let mut projection = SnapshotProjection::new(cp.record.id.clone());
        let live = projection.snapshot(&view).unwrap();
        assert!(live["messages"][0]["parts"][0].get("liveOutput").is_none());
        assert_eq!(
            live["messages"][0]["parts"][1]["liveOutput"],
            json!({"stdout":"progress","stderr":"warning"})
        );
        assert!(live["live"].get("tool_output").is_none());
        assert!(history(&session)[0]["parts"][1].get("liveOutput").is_none());

        view.live.tool_output.as_mut().unwrap().call_id = "other".into();
        view.revision += 1;
        assert_eq!(
            projection.snapshot(&view).unwrap()["messages"],
            json!(history(&session))
        );
        view.live.tool_output.as_mut().unwrap().call_id = "current".into();

        // A stale preview cannot appear on a finished step, even with an executing phase.
        view.session.push(Message::ToolResult(ToolResult {
            call_id: "current".into(),
            content: json!({"stdout":"final"}).into(),
        }));
        view.revision += 1;
        let finished = projection.snapshot(&view).unwrap();
        assert_eq!(finished["messages"], json!(history(&view.session)));
        assert_eq!(
            finished["messages"][0]["parts"][1]["output"]["stdout"],
            "final"
        );
    }

    #[test]
    fn tool_images_stay_inside_web_tool_results_after_reload() {
        use crate::agent::{
            Image,
            message::{ToolCall, ToolOutput, ToolResult},
            session::SessionId,
        };
        let mut session = Session::new(SessionId::new("pictures"));
        for (id, name, output) in [
            ("shot", "browser_screenshot", json!({"ok":true})),
            ("view", "view_image", json!({"error":"partial result"})),
        ] {
            session.push(Message::ToolCall(ToolCall {
                call_id: id.into(),
                name: name.into(),
                arguments: json!({}),
            }));
            session.push(Message::ToolResult(ToolResult {
                call_id: id.into(),
                content: ToolOutput {
                    output,
                    images: vec![
                        Image {
                            data_url: "data:image/png;base64,aW1hZ2U=".into(),
                            width: 1,
                            height: 1
                        };
                        2
                    ],
                },
            }));
        }
        let restored: Session =
            serde_json::from_value(serde_json::to_value(&session).unwrap()).unwrap();
        for session in [&session, &restored] {
            let shown = history(session);
            let parts = shown[0]["parts"].as_array().unwrap();
            assert_eq!(
                parts.len(),
                2,
                "tool images must not become standalone chat parts"
            );
            for (part, result_index) in parts.iter().zip([1, 3]) {
                let images = part["images"]
                    .as_array()
                    .expect("images belong to their tool result");
                assert_eq!(images.len(), 2);
                assert_eq!(images[0]["type"], "file");
                assert_eq!(images[0]["mediaType"], "image/png");
                assert_eq!(images[0]["genericLabel"], "tool-image");
                assert_eq!(images[1]["genericIndex"], 2);
                assert_eq!(
                    images[1]["url"],
                    format!(
                        "../api/chat/sessions/pictures/attachments/{result_index}/tool_images/1"
                    )
                );
            }
            assert_eq!(parts[1]["state"], "output-error");
        }
        assert_eq!(
            history_range(&session, 0, 4)[0]["parts"]
                .as_array()
                .unwrap()
                .len(),
            6,
            "native history retains flat attachment references"
        );
    }

    #[test]
    fn child_outcomes_are_preserved_and_null_errors_do_not_fail_tools() {
        use crate::agent::{
            message::{ToolCall, ToolResult},
            session::SessionId,
        };
        let mut session = Session::new(SessionId::new("parent"));
        for (index, output) in [
            json!({"id":"companion:subagent:one","status":"running","result":null,"error":null}),
            json!({"id":"companion:subagent:two","status":"failed","result":null,"error":"Child request budget exhausted"}),
            json!({"error":"Unknown child agent"}),
        ].into_iter().enumerate() {
            session.push(Message::ToolCall(ToolCall {call_id:index.to_string(),name:"wait_agent".into(),arguments:json!({})}));
            session.push(Message::ToolResult(ToolResult {call_id:index.to_string(),content:output.into()}));
        }
        let parts = history(&session)[0]["parts"].as_array().unwrap().clone();
        assert_eq!(parts[0]["state"], "output-available");
        assert_eq!(parts[0]["output"]["status"], "running");
        assert_eq!(parts[1]["state"], "output-available");
        assert_eq!(parts[1]["output"]["status"], "failed");
        assert_eq!(parts[2]["state"], "output-error");
    }
    #[test]
    fn message_timestamps_survive_reload_edits_and_legacy_history() {
        use crate::agent::{AssistantMessage, UserMessage, session::SessionId};
        let mut session = Session::new(SessionId::new("timestamps"));
        session.push(Message::User(UserMessage {
            browser_client_id: None,
            browser_context: None,
            content: "question".into(),
            images: vec![],
            files: vec![],
        }));
        session.push(Message::Assistant(AssistantMessage {
            phase: None,
            content: "answer".into(),
        }));
        let shown = history(&session);
        assert!(shown[0]["created_at"].is_string());
        assert!(shown[1]["created_at"].is_string());
        let mut saved = serde_json::to_value(&session).unwrap();
        let restored: Session = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(history(&restored), shown);
        let mut branch = restored.fork_before(SessionId::new("branch"), 0).unwrap();
        assert!(branch.message_time(0).is_none());
        branch.push(Message::User(UserMessage {
            browser_client_id: None,
            browser_context: None,
            content: "edited".into(),
            images: vec![],
            files: vec![],
        }));
        assert!(history(&branch)[0]["created_at"].is_string());
        let mut truncated = restored.clone();
        truncated.truncate_view(1).unwrap();
        assert!(truncated.message_time(1).is_none());
        assert_eq!(history(&truncated)[0], shown[0]);
        saved.as_object_mut().unwrap().remove("message_times");
        let mut legacy: Session = serde_json::from_value(saved).unwrap();
        legacy.push(Message::User(UserMessage {
            browser_client_id: None,
            browser_context: None,
            content: "new question".into(),
            images: vec![],
            files: vec![],
        }));
        let shown = history(&legacy);
        assert!(shown[0]["created_at"].is_null());
        assert!(shown[1]["created_at"].is_null());
        assert!(shown[2]["created_at"].is_string());
    }

    #[test]
    fn chat_stream_snapshot_revision_rejects_duplicates_and_old_frames() {
        let mut projection = SnapshotProjection::new("run".into());
        assert!(projection.accept("run", 5));
        assert!(!projection.accept("run", 5));
        assert!(!projection.accept("run", 4));
        assert!(!projection.accept("other", 100));
        assert!(projection.accept("run", 6));
    }
    #[tokio::test]
    async fn chat_stream_snapshot_terminal_uses_canonical_history() {
        use crate::agent::{
            run_state::{Checkpoint, RunPhase},
            run_view::PartialStatus,
            session::{Session, SessionId, SqliteSessionStore},
        };
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open_async(dir.path().into())
            .await
            .unwrap();
        let mut session = Session::new(SessionId::new("cli:view"));
        let mut cp = Checkpoint::new(&store, session.id(), &session);
        cp.record.model_attempts = 1;
        cp.save(&session, RunPhase::NeedModel, None).await.unwrap();
        store
            .save_live(&cp.record.id, 1, "partial".into(), PartialStatus::Committed)
            .await
            .unwrap();
        session.push(Message::Assistant(crate::agent::AssistantMessage {
            phase: None,
            content: "final".into(),
        }));
        cp.save(&session, RunPhase::Completed, None).await.unwrap();
        let view = store.run_view(&cp.record.id).await.unwrap();
        let mut projection = SnapshotProjection::new(cp.record.id.clone());
        let snapshot = projection.snapshot(&view).unwrap();
        assert_eq!(snapshot["messages"], json!(history(&session)));
        assert!(snapshot["live"]["current"].is_null());
    }
}
