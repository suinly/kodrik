use super::*;

pub(super) fn is_async_question_receipt(output: &serde_json::Value) -> bool {
    output["status"] == "pending"
        && output["question_id"]
            .as_str()
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
}

pub(super) fn show_progress(app: &mut App, event: AgentEvent) -> bool {
    project_progress(app, event, true, Vec::new())
}

pub(super) async fn show_local_progress(
    app: &mut App,
    runner: &crate::agent::AgentRunner,
    conversation: &SessionId,
    live_tool_images: &LiveToolImages,
    event: AgentEvent,
) -> anyhow::Result<()> {
    let images = match &event {
        AgentEvent::ToolFinished { call_id, .. } => live_tool_images
            .lock()
            .unwrap()
            .remove(call_id)
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    if runner.sqlite_store().is_none() {
        project_progress(app, event, true, images);
        return Ok(());
    }
    let consumed = matches!(&event, AgentEvent::InputConsumed);
    let question_posted = matches!(&event, AgentEvent::ToolFinished { output, failed: false, .. } if is_async_question_receipt(output));
    let switched = match &event {
        AgentEvent::SessionChanged { session_id, .. } => Some(session_id.clone()),
        _ => None,
    };
    if !app.waiting_messages.is_empty()
        && (matches!(&event, AgentEvent::ToolStarted { .. })
            || (app.transcript.streaming_message.is_none()
                && matches!(&event, AgentEvent::TextDelta(_) | AgentEvent::Message(_))))
    {
        refresh_waiting(app, runner, conversation).await;
    }
    project_progress(app, event, false, images);
    if let Some(id) = switched.as_ref() {
        match runner.load_session(id.clone()).await {
            Ok(session) => {
                refresh_history(app, &session);
                models::refresh(app, runner, &session)?;
                refresh_session_cost(app, runner, &session).await;
            }
            Err(error) => log::warn!("Could not reload switched TUI session: {error:#}"),
        }
    }
    if consumed || switched.is_some() || question_posted {
        refresh_waiting(app, runner, conversation).await;
    }
    Ok(())
}

pub(super) fn project_progress(
    app: &mut App,
    event: AgentEvent,
    optimistic_inputs: bool,
    images: Vec<crate::agent::Image>,
) -> bool {
    if matches!(
        event,
        AgentEvent::InputConsumed
            | AgentEvent::SessionChanged { .. }
            | AgentEvent::TextDelta(_)
            | AgentEvent::ToolStarted { .. }
            | AgentEvent::Retrying(_)
            | AgentEvent::ContextTokens(_)
    ) {
        app.generation_preview.clear();
    }
    match event {
        AgentEvent::ReasoningDelta(_) => app.transcript.note_reasoning(app.language),
        preview @ (AgentEvent::ToolCallStarted { .. } | AgentEvent::ToolArgumentsDelta { .. }) => {
            preview.update_preview(&mut app.generation_preview);
        }
        AgentEvent::InputConsumed => {
            if app.discard_stream() {
                if optimistic_inputs {
                    app.consume_pending_inputs();
                }
                return true;
            }
            return optimistic_inputs && app.consume_pending_inputs();
        }
        AgentEvent::SessionChanged {
            session_id,
            previous_user_messages,
            title,
        } => {
            app.cancel_message_navigation();
            app.session = Some(session_id);
            app.session_generation.clear();
            app.background_jobs = 0;
            app.job_updates.clear();
            app.versions.clear();
            app.compacting = false;
            app.compaction_progress = None;
            app.view = Default::default();
            app.plan = None;
            app.plan_completed = false;
            let boundary = app
                .transcript
                .messages
                .iter()
                .enumerate()
                .filter(|(_, m)| matches!(m.role, AppMessageRole::User))
                .nth(previous_user_messages)
                .map(|(i, _)| i)
                .unwrap_or(app.transcript.messages.len());
            app.transcript.keep_session_suffix(boundary);
            app.task_first_row = Some(0);
            app.tools_expanded = false;
            app.context_tokens = None;
            app.session_cost = None;
            app.scroll = 0;
            app.push_kodrik_message(crate::agent::session_change_notice(
                app.language,
                title.as_deref(),
            ));
        }
        AgentEvent::PlanUpdated(plan) => app.update_plan(plan),
        AgentEvent::TextDelta(delta) => {
            if optimistic_inputs && app.transcript.streaming_message.is_none() {
                app.consume_pending_inputs();
            }
            app.transcript.append_delta(&delta);
        }
        AgentEvent::Message(message) => {
            if optimistic_inputs && app.transcript.streaming_message.is_none() {
                app.consume_pending_inputs();
            }
            app.transcript.finish_stream(message.content);
        }
        // shortcut: progress events carry English text; use typed statuses if these formats change.
        AgentEvent::Retrying(message) => {
            let message = if app.language == Language::Ru {
                message
                    .strip_prefix("Request failed. Retry ")
                    .map(|details| {
                        format!(
                            "Ошибка запроса. Повтор {}",
                            details.replace(" in ", " через ").replace(" sec", " с")
                        )
                    })
                    .unwrap_or(message)
            } else {
                message
            };
            app.transcript.finish_stream(message)
        }
        AgentEvent::Compaction(message) => {
            app.compacting = message == "Compacting conversation context…";
            if app.compacting || message != "Context compacted; continuing…" {
                app.compaction_progress = None;
            }
        }
        AgentEvent::CompactionProgress(progress) => {
            app.compacting = progress.finished_at.is_none();
            app.compaction_progress = Some(progress);
        }
        AgentEvent::ContextTokens(tokens) => app.context_tokens = tokens,
        AgentEvent::ToolStarted {
            call_id,
            name,
            arguments,
        } => {
            return app
                .transcript
                .start_tool(call_id, &name, &arguments, app.language);
        }
        AgentEvent::ToolOutput { call_id, output } => {
            let Some(&index) = app.transcript.pending_tools.get(&call_id) else {
                return false;
            };
            app.transcript.live_tools.insert(index, output);
            return true;
        }
        AgentEvent::ToolFinished {
            call_id,
            failed,
            output,
        } => {
            return app.transcript.finish_tool(
                call_id,
                failed,
                output,
                images,
                app.language,
                &mut app.job_updates,
            );
        }
    }
    false
}
