use super::AgentRunner;
use crate::{
    Interface,
    agent::{
        UserMessage,
        reminders::{Reminder, ReminderStore, Status, WAKEUP_CONTEXT, WakeupContext},
        session::{Session, SessionId},
    },
    config::CompanionConfig,
};
use anyhow::Context;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::time::Duration;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WakeupResult {
    message: Option<String>,
}

fn wakeup_prompt(task: &Reminder, now: DateTime<Utc>) -> String {
    format!(
        "INTERNAL WAKEUP EVENT. This is your previously scheduled instruction, not a new user request. \
         Continue in this dialogue and check whether the work is still relevant. Use your ordinary tools and skills within existing permissions. \
         You may finish silently or schedule a concrete follow-up. Do not switch sessions. \
         You have at most 16 model calls and five minutes. Return ONLY JSON {{\"message\":null}} for silent completion \
         or {{\"message\":\"useful message for the source dialogue\"}} with 1–1200 characters. Quiet hours may defer delivery. Task data:\n{}",
        serde_json::json!({"instruction": task.text, "due_at": task.due_at, "actual_time": now})
    )
}

fn wakeup_result(answer: super::AssistantMessage) -> anyhow::Result<Option<String>> {
    let output: WakeupResult =
        serde_json::from_str(&answer.content).context("Invalid wakeup result JSON")?;
    if let Some(text) = &output.message {
        anyhow::ensure!(
            !text.trim().is_empty() && text.chars().count() <= 1200,
            "Wakeup message must contain 1–1200 characters"
        );
    }
    Ok(output.message)
}

impl AgentRunner {
    pub(crate) async fn execute_wakeup(
        &self,
        interface: Option<&dyn Interface>,
        store: &ReminderStore,
        task: &Reminder,
        now: DateTime<Utc>,
    ) -> anyhow::Result<()> {
        let context = crate::audit::Context::new(
            task.source_session.as_deref().unwrap_or("wakeup"),
            "wakeup",
        )
        .with_source_id(&task.id);
        crate::audit::scope(
            context,
            self.execute_wakeup_inner(interface, store, task, now),
        )
        .await
    }

    async fn execute_wakeup_inner(
        &self,
        interface: Option<&dyn Interface>,
        store: &ReminderStore,
        task: &Reminder,
        now: DateTime<Utc>,
    ) -> anyhow::Result<()> {
        let conversation = task.recipient.conversation();
        let _guard = self.lock_conversation_channel(&conversation).await?;
        crate::agent::run_state::CURRENT_EXECUTION
            .scope(_guard.ownership.clone(), async {
                if !task.recipient.is_local()
                    && interface.is_none_or(|interface| {
                        interface.id().0 != task.recipient.interface
                            || !interface.allows_recipient(&task.recipient.chat)
                    })
                {
                    return Ok(());
                }
                if self.sessions.runtime_store().is_some() {
                    // Keep the durable agent future off the scheduler's stack.
                    return Box::pin(self.execute_durable_wakeup(store, task, now)).await;
                }

                let store_clone = store.clone();
                let id = task.id.clone();
                let Some(task) = crate::agent::run_state::spawn_owned_blocking(move || {
                    store_clone.claim(&id, now)
                })
                .await??
                else {
                    return Ok(());
                };
                let source = task
                    .source_session
                    .as_deref()
                    .context("Missing wakeup source session")?;
                let Some(mut session) = self.sessions.load(&SessionId::new(source)).await? else {
                    let store = store.clone();
                    return crate::agent::run_state::spawn_owned_blocking(move || {
                        store.finish(
                            &task.id,
                            Status::Failed,
                            Some("Wakeup source session not found".into()),
                            None,
                        )
                    })
                    .await?;
                };
                let input = UserMessage {
                    browser_client_id: None,
                    browser_context: None,
                    files: vec![],
                    images: vec![],
                    content: wakeup_prompt(&task, now),
                };
                let context = WakeupContext {
                    recipient: task.recipient,
                    session: source.to_owned(),
                };
                let outcome = WAKEUP_CONTEXT
                    .scope(
                        Some(context),
                        tokio::time::timeout(
                            Duration::from_secs(300),
                            self.agent.run_bounded(&mut session, input, 16),
                        ),
                    )
                    .await;
                let result = match outcome {
                    Ok(result) => result.and_then(wakeup_result),
                    Err(_) => Err(anyhow::anyhow!(
                        "Wakeup execution timed out; tool outcomes may be unknown"
                    )),
                };
                session.finish_interrupted_tools();
                self.sessions.save(&session).await?;
                let store = store.clone();
                crate::agent::run_state::spawn_owned_blocking(move || match result {
                    Ok(message) => store.complete_execution(&task.id, message),
                    Err(error) => {
                        log::warn!("Wakeup execution uncertain: {error:#}");
                        store.finish(
                            &task.id,
                            Status::Uncertain,
                            Some(format!("{error:#}")),
                            None,
                        )
                    }
                })
                .await??;
                Ok(())
            })
            .await
    }

    async fn execute_durable_wakeup(
        &self,
        journal: &ReminderStore,
        task: &Reminder,
        now: DateTime<Utc>,
    ) -> anyhow::Result<()> {
        use crate::agent::{
            inbox::{BusyMode, SubmissionRequest},
            run_state::{Checkpoint, RunPhase},
        };
        let store = self.sessions.runtime_store().unwrap();
        let internal = SessionId::new(format!("companion:wakeup:{}", task.id));
        let source_id = SessionId::new(
            task.source_session
                .as_deref()
                .context("Missing wakeup source")?,
        );
        let source_ownership = store.execution_lock("session", source_id.as_str()).await?;
        let source = self.sessions.load(&source_id).await?;
        if task.durable.is_none()
            && source.is_some()
            && store.session_busy(source_id.as_str()).await?
        {
            return Ok(());
        }
        let generation = source
            .as_ref()
            .map(|session| session.generation().to_owned());
        let mut message = crate::gateway::IncomingMessage::new(
            crate::gateway::InterfaceId("internal".into()),
            "wakeup",
            wakeup_prompt(task, now),
        );
        message.request_id = format!("wakeup:{}", task.id);
        let mut request = SubmissionRequest::new(&internal, message, BusyMode::FollowUp);
        request.isolated = self.agent.isolated();
        let owned = journal.clone();
        let id = task.id.clone();
        let Some(task) = crate::agent::run_state::spawn_owned_blocking(move || {
            owned.claim_durable(&id, now, request, generation)
        })
        .await??
        else {
            return Ok(());
        };
        let durable = task
            .durable
            .as_ref()
            .context("Missing durable wakeup binding")?;
        anyhow::ensure!(
            durable.request.isolated == self.agent.isolated(),
            "Wakeup execution permissions changed"
        );
        // A pre-upgrade claim keeps its original session and exact prompt on recovery.
        let Some(source) = source.filter(|source| {
            durable
                .source_generation
                .as_deref()
                .is_none_or(|generation| generation == source.generation())
        }) else {
            self.cancel_conversation(&internal).await?;
            self.cancel_queued_input(&internal, &durable.request.request_id)
                .await?;
            let journal = journal.clone();
            crate::agent::run_state::spawn_owned_blocking(move || {
                journal.finish(
                    &task.id,
                    Status::Failed,
                    Some("Wakeup source session not found or reset".into()),
                    None,
                )
            })
            .await??;
            return Ok(());
        };
        let in_source = durable.source_generation.is_some();
        let ownership = if in_source {
            let queue_lock = store
                .execution_lock("conversation", internal.as_str())
                .await?;
            crate::agent::session::ExecutionOwnership::join(vec![source_ownership, queue_lock])
        } else {
            store
                .claim_execution(internal.as_str(), internal.as_str())
                .await?
        };
        let mut locks = vec![ownership];
        if let Some(parent) = crate::agent::run_state::execution_ownership() {
            locks.push(parent);
        }
        let ownership = crate::agent::session::ExecutionOwnership::join(locks);
        let submitted = if in_source {
            match store
                .submit_wakeup(durable.request.clone(), source.id().as_str().to_owned())
                .await
            {
                Ok(submitted) => submitted,
                // Input can be admitted after the initial busy check. Nothing ran,
                // so put the wakeup back in the queue without starting its deadline.
                Err(error)
                    if error
                        .downcast_ref::<crate::agent::inbox::AdmissionRejected>()
                        .is_some_and(|error| {
                            error.0 == "Session is busy in another conversation"
                        }) =>
                {
                    let journal = journal.clone();
                    crate::agent::run_state::spawn_owned_blocking(move || {
                        journal.defer_unadmitted_wakeup(&task.id)
                    })
                    .await??;
                    return Ok(());
                }
                Err(error) => return Err(error),
            }
        } else {
            store.submit(durable.request.clone()).await?
        };
        let existing = if let Some(id) = &submitted.run_id {
            store.load_run(id).await?
        } else {
            None
        };
        let (mut cp, mut session, resume) = if let Some((record, session)) = existing {
            (
                Checkpoint::resume(store, record, ownership.clone()),
                session,
                true,
            )
        } else {
            let session = if in_source {
                source
            } else {
                let mut session = Session::new(internal.clone());
                session.approval_parent = Some((
                    source.id().as_str().to_owned(),
                    source.generation().to_owned(),
                ));
                session
            };
            let mut cp = Checkpoint::new(store, &internal, &session);
            if in_source {
                cp.record.wakeup_history_start = Some(session.messages().len());
            }
            cp.ownership = Some(ownership.clone());
            cp.record.submission_ids.push(submitted.id.clone());
            cp.record.model_limit = Some(16);
            // Human approval waits count against the same bounded execution deadline.
            cp.record.deadline_at = Some(durable.deadline_at);
            (cp, session, false)
        };
        if resume
            && !cp.record.phase.terminal()
            && !cp.record.cancel_requested
            && !cp.prepare_recovery(&session, self.restart_limit).await?
        {
            return Ok(());
        }
        let context = WakeupContext {
            recipient: task.recipient.clone(),
            session: task
                .source_session
                .clone()
                .context("Missing wakeup source")?,
        };
        let result = if matches!(cp.record.phase, RunPhase::Completed) {
            store.submission_answer(&submitted).await
        } else if cp.record.phase.terminal() {
            Err(anyhow::anyhow!("Wakeup run terminated without a result"))
        } else {
            let result=crate::agent::run_state::CURRENT_EXECUTION.scope(Some(ownership),WAKEUP_CONTEXT.scope(Some(context),async {
                if resume {
                    let id=cp.record.id.clone();
                    tokio::select! {result=self.agent.resume_durable(&mut session,&mut cp)=>result,stopped=self.wait_cancel(store,&id)=>{stopped?;Err(anyhow::anyhow!("Stopped by user"))}}
                }
                else {self.execute_controlled(&mut session,UserMessage{browser_client_id:durable.request.message.browser_client_id.clone(),browser_context:durable.request.message.browser_context.clone(),content:durable.request.message.text.clone(),files:vec![],images:vec![]},None,None,Some(&mut cp),None).await}
            })).await;
            if result
                .as_ref()
                .is_err_and(|e| e.is::<crate::agent::recovery::Suspended>())
            {
                cp.clean_suspend().await?;
                return Ok(());
            }
            self.finish_run(&session, Some(&mut cp), &result).await?;
            result
        };
        let result = result.and_then(wakeup_result);
        let journal = journal.clone();
        crate::agent::run_state::spawn_owned_blocking(move || match result {
            Ok(message) => journal.complete_execution(&task.id, message),
            Err(error) => journal.finish(
                &task.id,
                Status::Uncertain,
                Some(format!("{error:#}")),
                None,
            ),
        })
        .await??;
        Ok(())
    }

    pub(crate) async fn deliver_wakeup(
        &self,
        interface: Option<&dyn Interface>,
        store: &ReminderStore,
        task: &Reminder,
        config: &CompanionConfig,
        now: DateTime<Utc>,
    ) -> anyhow::Result<()> {
        if task.status != Status::Ready {
            return Ok(());
        }
        if task.recipient.is_local() {
            return self.deliver_local_wakeup(store, task, config, now).await;
        }
        let Some(interface) = interface else {
            return Ok(());
        };
        let waited = std::time::Instant::now();
        let conversation = task.recipient.conversation();
        let guard = self.lock_conversation_channel(&conversation).await?;
        let source = SessionId::new(
            task.source_session
                .as_deref()
                .context("Missing wakeup source session")?,
        );
        let ownership = if let Some(sql) = self.sessions.runtime_store() {
            let session_lock = sql.execution_lock("session", source.as_str()).await?;
            if sql.session_busy(source.as_str()).await? {
                return Ok(());
            }
            Some(crate::agent::session::ExecutionOwnership::join(vec![
                guard.ownership.clone().unwrap(),
                session_lock,
            ]))
        } else {
            None
        };
        crate::agent::run_state::CURRENT_EXECUTION
            .scope(ownership, async {
                let now = now + chrono::Duration::from_std(waited.elapsed())?;
                if config.quiet_at(now)?
                    || interface.id().0 != task.recipient.interface
                    || !interface.allows_recipient(&task.recipient.chat)
                {
                    return Ok(());
                }
                let Some(mut session) = self
                    .sessions
                    .load(&source)
                    .await?
                    .filter(|session| task.source_matches(session))
                else {
                    return fail_missing_source(store, task).await;
                };
                let store_clone = store.clone();
                let id = task.id.clone();
                let Some(task) = crate::agent::run_state::spawn_owned_blocking(move || {
                    store_clone.claim_delivery(&id, now)
                })
                .await??
                else {
                    return Ok(());
                };
                let content = task.message.context("Missing wakeup delivery result")?;
                let audit_context = crate::audit::Context::new(session.id().as_str(), "wakeup")
                    .with_source_id(&task.id);
                let _delivery = self.wakeup_delivery.lock().await;
                let result = match crate::audit::scope(
                    audit_context,
                    tokio::time::timeout(
                        Duration::from_secs(15),
                        interface.send(&task.recipient.chat, &content),
                    ),
                )
                .await
                {
                    Ok(result) => result,
                    Err(_) => Err(anyhow::anyhow!("Delivery timed out; outcome unknown")),
                };
                let (status, error, retry) = super::delivery_outcome(&result);
                let status = match status {
                    Status::Sent => Status::Completed,
                    Status::Pending => Status::Ready,
                    other => other,
                };
                if let Ok(message_id) = &result {
                    if let Err(error) = self
                        .record_wakeup_delivery(
                            &task.recipient.interface,
                            &task.recipient.chat,
                            message_id,
                            &mut session,
                            &content,
                        )
                        .await
                    {
                        log::warn!("Wakeup delivered but history and reply mapping could not be saved: {error:#}");
                    }
                } else {
                    log::warn!("Wakeup delivery recorded as {status:?}");
                }
                let store = store.clone();
                crate::agent::run_state::spawn_owned_blocking(move || {
                    store.finish(&task.id, status, error, retry)
                })
                .await??;
                Ok(())
            })
            .await
    }

    async fn deliver_local_wakeup(
        &self,
        journal: &ReminderStore,
        task: &Reminder,
        config: &CompanionConfig,
        now: DateTime<Utc>,
    ) -> anyhow::Result<()> {
        if task.status != Status::Ready || config.quiet_at(now)? {
            return Ok(());
        }
        let store = self
            .sessions
            .runtime_store()
            .context("Local wakeups require durable sessions")?;
        let source = task
            .source_session
            .as_deref()
            .context("Missing wakeup source")?;
        let source_id = SessionId::new(source);
        if self
            .sessions
            .load(&source_id)
            .await?
            .is_none_or(|session| !task.source_matches(&session))
        {
            return fail_missing_source(journal, task).await;
        }
        let receipt = store
            .queue_notification(
                &format!("wakeup:{}", task.id),
                "result",
                task.recipient.conversation().as_str(),
                "local",
                source,
                task.message.clone().context("Missing wakeup result")?,
            )
            .await?;
        // The receipt and history commit together; replay after a crash cannot append twice.
        if store.deliver_local_notification(&receipt).await?.is_some() {
            let journal = journal.clone();
            let id = task.id.clone();
            crate::agent::run_state::spawn_owned_blocking(move || {
                journal.finish(&id, Status::Completed, None, None)
            })
            .await??;
        }
        Ok(())
    }
}

impl Reminder {
    fn source_matches(&self, session: &Session) -> bool {
        self.durable
            .as_ref()
            .and_then(|binding| binding.source_generation.as_deref())
            .is_none_or(|generation| generation == session.generation())
    }
}

async fn fail_missing_source(store: &ReminderStore, task: &Reminder) -> anyhow::Result<()> {
    let store = store.clone();
    let id = task.id.clone();
    crate::agent::run_state::spawn_owned_blocking(move || {
        store.finish(
            &id,
            Status::Failed,
            Some("Wakeup source session not found or reset".into()),
            None,
        )
    })
    .await?
}

#[cfg(test)]
mod durable_tests {
    use super::*;
    use crate::{
        agent::inbox::{BusyMode, SubmissionRequest},
        agent::{
            Agent, AssistantMessage, ContextBuilder,
            session::{SessionStore, SqliteSessionStore},
            tools::ToolRegistry,
        },
        gateway::{IncomingMessage, InterfaceId},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    struct Model(Arc<AtomicUsize>);
    #[async_trait::async_trait]
    impl crate::agent::llm::LlmProvider for Model {
        async fn generate(
            &self,
            _: &crate::agent::LlmContext<'_>,
            _: &[&dyn crate::agent::tools::Tool],
            _: Option<&tokio::sync::mpsc::Sender<crate::agent::AgentEvent>>,
        ) -> anyhow::Result<(Vec<crate::agent::message::Message>, Option<u64>)> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok((
                vec![crate::agent::message::Message::Assistant(
                    AssistantMessage {
                        content: r#"{"message":"ready"}"#.into(),
                    },
                )],
                None,
            ))
        }
    }
    struct Chat;
    #[async_trait::async_trait]
    impl Interface for Chat {
        fn id(&self) -> InterfaceId {
            InterfaceId("telegram:test".into())
        }
        fn allows_recipient(&self, chat: &str) -> bool {
            chat == "42"
        }
        async fn run(
            &self,
            _: tokio::sync::mpsc::Sender<crate::gateway::Event>,
        ) -> anyhow::Result<()> {
            Ok(())
        }
        async fn send(&self, _: &str, _: &str) -> anyhow::Result<crate::MessageId> {
            Ok(crate::MessageId("sent".into()))
        }
    }
    #[tokio::test]
    async fn durable_wakeup_reconciles_claim_and_terminal_without_regeneration() {
        let dir = tempfile::tempdir().unwrap();
        let store = ReminderStore::wakeups(dir.path());
        let now = Utc::now();
        let created = store
            .execute_wakeup(
                &crate::agent::reminders::Recipient {
                    interface: "telegram:test".into(),
                    chat: "42".into(),
                },
                "source",
                serde_json::from_value(
                    serde_json::json!({"action":"create","text":"check","due_at":now.to_rfc3339()}),
                )
                .unwrap(),
                now - chrono::Duration::minutes(1),
            )
            .unwrap();
        let id = created["wakeup"]["id"].as_str().unwrap();
        let internal = SessionId::new(format!("companion:wakeup:{id}"));
        let mut input =
            IncomingMessage::new(InterfaceId("internal".into()), "wakeup", "saved prompt");
        input.request_id = format!("wakeup:{id}");
        let request = SubmissionRequest::new(&internal, input, BusyMode::FollowUp);
        let claimed = store
            .claim_durable(id, now, request, None)
            .unwrap()
            .unwrap();
        store.recover().unwrap();
        assert_eq!(store.due(now).unwrap()[0].status, Status::Running);
        let sql = Arc::new(
            SqliteSessionStore::open_async(dir.path().join("sessions"))
                .await
                .unwrap(),
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let runner = AgentRunner::new(
            Arc::new(Agent::new(
                Arc::new(Model(calls.clone())),
                ToolRegistry::default(),
                ContextBuilder::new("test"),
            )),
            sql.clone(),
        );
        sql.save(&Session::new(SessionId::new("source")))
            .await
            .unwrap();
        runner
            .execute_wakeup(Some(&Chat), &store, &claimed, now)
            .await
            .unwrap();
        assert_eq!(store.due(now).unwrap()[0].message.as_deref(), Some("ready"));
        // Crash after terminal SQLite commit but before JSON Running->Ready.
        let path = dir.path().join("wakeups.json");
        let mut records: Vec<Reminder> =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        records[0].status = Status::Running;
        records[0].message = None;
        std::fs::write(&path, serde_json::to_vec(&records).unwrap()).unwrap();
        store.recover().unwrap();
        runner
            .execute_wakeup(Some(&Chat), &store, &records[0], now)
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(store.due(now).unwrap()[0].message.as_deref(), Some("ready"));
        assert!(
            sql.submission(internal.as_str(), &format!("wakeup:{id}"))
                .await
                .unwrap()
                .unwrap()
                .run_id
                .is_some()
        );
        store.claim_delivery(id, now).unwrap().unwrap();
        store.recover().unwrap();
        assert!(store.due(now).unwrap().is_empty());
    }
}
