use super::*;

impl ClassicRun<'_> {
    pub(super) async fn execute_call(
        &mut self,
        context: &ToolContext,
        call: crate::agent::message::ToolCall,
    ) -> anyhow::Result<()> {
        let agent = self.agent;
        let session = &mut *self.session;
        let progress = self.progress;
        let checkpoint = &mut self.checkpoint;
        let ToolContext {
            registry,
            advertised,
            environment,
            fixed_model,
            allow_model_selection,
            spawn_charge,
            ..
        } = context;
        let allow_model_selection = *allow_model_selection;
        let tool = advertised.get(&call.name);
        use crate::agent::command_audit::Permission;
        if let Some(target) = registry.audit_target(&call.name)
            && !tool.is_some_and(|tool| tool.available())
        {
            return Err(crate::remote::tools::EnvironmentUnavailable {
                key: target.environment,
                reason: "Lease revoked before execution".into(),
            }
            .into());
        }
        let replay = registry.replay_policy(&call.name);
        let permission = context
            .authorize(agent, session, checkpoint.as_deref_mut(), &call, replay)
            .await?;
        let name = if tool.is_some() {
            call.name.as_str()
        } else {
            "unknown_tool"
        };
        if name == "ask_user"
            && matches!(permission, Permission::Allowed)
            && let Ok(question) =
                crate::agent::tools::ask_user::Question::parse(call.arguments.clone())
            && let Some(cp) = checkpoint.as_deref_mut()
            && let Some(recipient) = cp.record.question_recipient.clone()
        {
            if !crate::agent::tools::ask_user::nonblocking_recipient(Some(&recipient)) {
                cp.record.question_environment =
                    environment.as_ref().map(|scope| scope.key().clone());
                cp.save(
                    session,
                    RunPhase::AwaitingAnswer {
                        question: Box::new(crate::agent::tools::ask_user::PendingQuestion {
                            telegram_message_id: None,
                            id: uuid::Uuid::new_v4(),
                            call_id: call.call_id.clone(),
                            generation: session.generation().to_owned(),
                            recipient,
                            question,
                        }),
                    },
                    None,
                )
                .await?;
                return Err(crate::agent::tools::ask_user::Waiting.into());
            }
        }
        let span = crate::audit::Span::start(
            agent.journal.as_ref(),
            &self.audit_context,
            "tool",
            Some(&call.call_id),
            name,
            serde_json::json!({"arguments_bytes": serde_json::to_vec(&call.arguments)?.len()}),
        )
        .await?;
        if name != "report_progress"
            && let Some(tx) = progress
        {
            let _ = tx.try_send(AgentEvent::ToolStarted {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                arguments: call.arguments.clone(),
            });
        }

        let identity = checkpoint
            .as_ref()
            .map(|cp| (cp.record.id.clone(), call.call_id.clone()));
        let delivery = checkpoint.as_ref().map(|cp| cp.delivery_context());
        let fixed_for_child = if matches!(call.name.as_str(), "spawn_agent" | "send_message") {
            if !allow_model_selection && agent.model_routing.is_some() {
                Some(ModelTier::Fast.name().to_owned())
            } else {
                match checkpoint.as_ref() {
                    Some(cp) => cp.persisted_model(session).await?,
                    None => fixed_model.clone(),
                }
            }
        } else {
            None
        };
        let result = match permission {
            Permission::ToolUnavailable => {
                Err(anyhow::anyhow!("Tool is unavailable in this conversation."))
            }
            Permission::ReadOnlyBlocked => Err(anyhow::anyhow!(
                "Tool call blocked by Read only mode: it was not verified as a safe read. Do not retry or work around this restriction. If a change is needed, ask the user to switch modes."
            )),
            Permission::Denied => Err(anyhow::anyhow!(
                "Tool call was not approved. Do not retry or work around the user's decision using another tool."
            )),
            Permission::Unavailable => {
                if let Some(target) = registry.audit_target(&call.name)
                    && !tool.is_some_and(|tool| tool.available())
                {
                    Err(crate::remote::tools::EnvironmentUnavailable {
                        key: target.environment,
                        reason: "Lease revoked while awaiting approval".into(),
                    }
                    .into())
                } else {
                    Err(anyhow::anyhow!(
                        "Tool call requires human confirmation, but this run has no approval controls. Ask the user to continue in a personal Web/Telegram chat or TUI. Do not execute, retry or work around this action."
                    ))
                }
            }
            Permission::Allowed if name == "ask_user" => {
                match (
                    crate::agent::tools::ask_user::Question::parse(call.arguments.clone()),
                    checkpoint.as_deref(),
                ) {
                    (Ok(_), Some(cp))
                        if crate::agent::tools::ask_user::nonblocking_recipient(
                            cp.record.question_recipient.as_deref(),
                        ) =>
                    {
                        let recipient = cp.record.question_recipient.as_deref().unwrap();
                        if cp.questions_full(session, recipient).await? {
                            Err(anyhow::anyhow!("Too many pending questions"))
                        } else {
                            Ok(serde_json::json!({"status":"pending","question_id":uuid::Uuid::new_v4()}).into())
                        }
                    }
                    (Err(error), _) => Err(error),
                    _ => Err(anyhow::anyhow!("ask_user is not available in this context")),
                }
            }
            Permission::Allowed
                if call.name == "select_model"
                    && registry.contains("select_model")
                    && allow_model_selection =>
            {
                let current = match checkpoint.as_ref() {
                    Some(cp) => cp.persisted_model(session).await?,
                    None => session.model_override().map(str::to_owned),
                };
                if current.as_deref().is_some_and(|model| model != "auto") {
                    Err(anyhow::anyhow!(
                        "The user has fixed the model for this session"
                    ))
                } else {
                    serde_json::from_value::<Selection>(call.arguments.clone())
                        .map_err(anyhow::Error::from)
                        .and_then(|args| {
                            agent.provider_for(Some(args.model.name()))?;
                            self.turn_model = Some(args.model);
                            if let Some(cp) = checkpoint.as_deref_mut() {
                                cp.record.turn_model = self.turn_model;
                            }
                            Ok(serde_json::json!({"model":args.model.name()}).into())
                        })
                }
            }
            Permission::Allowed
                if call.name == "switch_session" && registry.contains("switch_session") =>
            {
                if agent.isolated() {
                    Err(anyhow::anyhow!("Isolated agents cannot switch sessions"))
                } else if let Some(cp) = checkpoint.as_deref_mut() {
                    match crate::agent::tools::session_switch::validate(
                        cp,
                        session,
                        call.arguments.clone(),
                    )
                    .await
                    {
                        Ok((request, output)) => {
                            cp.record.pending_handoff = Some(request);
                            Ok(output)
                        }
                        Err(error) => Err(error),
                    }
                } else {
                    Err(anyhow::anyhow!(
                        "Session switching requires durable execution"
                    ))
                }
            }
            Permission::Allowed => {
                let work = charge::scope(spawn_charge.clone(), crate::agent::run_state::CURRENT_EXECUTION
                    .scope(
                        checkpoint
                            .as_ref()
                            .and_then(|cp| cp.ownership.clone())
                            .or_else(crate::agent::run_state::execution_ownership),
                        crate::agent::delivery::CURRENT_DELIVERY.scope(
                            delivery,
                            crate::agent::run_state::CURRENT_TOOL.scope(
                                identity,
                                crate::agent::subagents::CURRENT_PARENT.scope(
                                    matches!(
                                        call.name.as_str(),
                                        "spawn_agent"
                                            | "agent_profiles"
                                            | "send_message"
                                            | "list_agents"
                                            | "wait_agent"
                                            | "stop_agent"
                                    )
                                    .then(|| crate::agent::subagents::ParentContext {
                                        session: {
                                            let mut parent = session.clone();
                                            parent.set_model_override(fixed_for_child);
                                            parent
                                        },
                                        finished: self.child_lifetime.clone(),
                                    }),
                                    crate::remote::tools::CURRENT_SCOPE.scope(
                                        environment.clone(),
                                        crate::agent::reminders::WAKEUP_CONTEXT.scope(
                                            crate::agent::reminders::WAKEUP_CONTEXT
                                                .try_with(Clone::clone)
                                                .ok()
                                                .flatten()
                                                .map(|mut context| {
                                                    // Follow-ups retain the source, never the internal wakeup transcript.
                                                    if !session
                                                        .id()
                                                        .as_str()
                                                        .starts_with(
                                                            "companion:wakeup:",
                                                        )
                                                    {
                                                        context.session = session
                                                            .id()
                                                            .as_str()
                                                            .to_owned();
                                                    }
                                                    context
                                                }),
                                            crate::agent::tools::browser_context::CURRENT_SESSION.scope(
                                                session.id().as_str().to_owned(),
                                                crate::agent::tools::browser_context::CURRENT_BROWSER_CLIENT.scope(self.browser_client_id.clone(),
                                                    crate::agent::tools::exec_jobs::CURRENT_EXEC_SCOPE.scope(
                                                        (session.id().as_str().to_owned(), session.generation().to_owned()),
                                                        registry.execute(&call.name, call.arguments.clone()),
                                                    ),
                                                ),
                                            ),
                                        ),
                                    ),
                                ),
                            ),
                        ),
                    ));
                crate::agent::run_view::collect_tool_output(
                    checkpoint.as_deref(),
                    progress,
                    &call.call_id,
                    work,
                )
                .await
            }
        };
        if result.as_ref().is_err_and(|error| {
            error.is::<crate::agent::delivery::StorageFailure>()
                || error.is::<crate::remote::tools::EnvironmentUnavailable>()
        }) {
            return Err(result.unwrap_err());
        }
        let failed = result.is_err();
        let output = match result {
            Ok(output) => output,
            Err(error) => serde_json::json!({
                "error": format!("{error:#}")
            })
            .into(),
        };

        let shell_failed = call.name == "exec_command"
            && !failed
            && if output.output["job_id"].is_string() {
                output.output["status"] == "failed"
            } else {
                output.output["timed_out"] == true || output.output["exit_code"].as_i64() != Some(0)
            };
        let details = if call.name == "exec_command" && !failed {
            serde_json::json!({
                "exit_code": output.output["exit_code"].as_i64(),
                "timed_out": output.output["timed_out"].as_bool(),
                "job_status": output.output["status"].as_str(),
                "stdout_bytes": output.output["stdout"].as_str().map(str::len),
                "stderr_bytes": output.output["stderr"].as_str().map(str::len),
            })
        } else {
            serde_json::json!({"error": failed})
        };
        // Preserve the actual tool result even if journaling fails afterwards.
        session.push(Message::ToolResult(ToolResult {
            call_id: call.call_id.clone(),
            content: output.clone(),
        }));
        if let Some(cp) = checkpoint.as_deref_mut() {
            cp.record.pending_calls.remove(0);
            let phase = cp
                .record
                .pending_calls
                .first()
                .map_or(RunPhase::NeedModel, |next| RunPhase::NeedTool {
                    call_id: next.call_id.clone(),
                });
            cp.save(
                session,
                phase,
                Some(ToolExecution {
                    call: call.clone(),
                    replay,
                    result: Some(output.clone()),
                }),
            )
            .await?;
        }
        span.finish(
            if failed || shell_failed {
                "failed"
            } else {
                "ok"
            },
            details,
        )
        .await?;

        if !failed && name == "report_progress" {
            if let Some(tx) = progress
                && let Some(text) = crate::agent::tools::report_progress::text(&call.arguments)
            {
                let _ = tx.try_send(AgentEvent::Message(AssistantMessage {
                    phase: Some(agent_messages::MessagePhase::Commentary),
                    content: text.to_owned(),
                }));
            }
            return Ok(());
        }
        if !failed
            && call.name == "update_plan"
            && let Some(tx) = progress
        {
            let plan = TaskPlan::parse(call.arguments.clone())?;
            let _ = tx.try_send(AgentEvent::PlanUpdated(plan));
        }
        if let Some(tx) = progress
            && let Ok(event) = tx.try_reserve()
        {
            if !output.images.is_empty() {
                let _ = LIVE_TOOL_IMAGES.try_with(|images| {
                    images
                        .lock()
                        .unwrap()
                        .insert(call.call_id.clone(), output.images);
                });
            }
            event.send(AgentEvent::ToolFinished {
                call_id: call.call_id.clone(),
                failed,
                output: output.output.clone(),
            });
        }
        Ok(())
    }
}
