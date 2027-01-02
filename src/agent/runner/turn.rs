use super::{
    AgentEvent, AgentRunner, AssistantMessage, IncomingMessage, Session, SessionId, UserMessage,
};
use crate::agent::{
    associative_memory::RecallHit,
    associative_turn::{self, AssociativeTurns},
    inbox::{self, SubmissionRecord},
    llm::charge::Charge,
    recovery, reminders,
    run_state::{self, Checkpoint},
    session::{ExecutionOwnership, SessionStore, SqliteSessionStore},
    tools::ask_user,
};
use anyhow::Context;
use tokio::sync::{mpsc, oneshot};

struct Turn<'a> {
    session: Session,
    input: UserMessage,
    initial_messages: usize,
    checkpoint: Option<Checkpoint>,
    associations: Option<(&'a AssociativeTurns, SqliteSessionStore)>,
    recalled: Vec<RecallHit>,
}

impl AgentRunner {
    pub(super) async fn run_single_with_cancel(
        &self,
        session_id: SessionId,
        message: IncomingMessage,
        progress: Option<mpsc::Sender<AgentEvent>>,
        cancel: Option<oneshot::Receiver<()>>,
        mut incoming: Option<&mut mpsc::UnboundedReceiver<UserMessage>>,
        submission: Option<SubmissionRecord>,
    ) -> anyhow::Result<AssistantMessage> {
        let bound = submission.as_ref().and_then(|r| r.session_id.as_deref());
        let mut guard = if let Some(bound) = bound {
            self.conversations.bound(&session_id, bound).await?
        } else {
            self.conversations.active(&session_id).await?
        };
        if let Some(parent) = run_state::execution_ownership() {
            let mut owners: Vec<_> = guard.ownership.iter().cloned().collect();
            owners.push(parent);
            guard.ownership = Some(ExecutionOwnership::join(owners));
        }
        run_state::CURRENT_EXECUTION
            .scope(guard.ownership.clone(), async {
                if let Some(record) = &submission {
                    let store = self
                        .sessions
                        .runtime_store()
                        .context("Queued submission requires durable storage")?;
                    let current = store
                        .submission_by_id(&record.id)
                        .await?
                        .ok_or_else(|| anyhow::anyhow!("Submission missing"))?;
                    if current.status != inbox::SubmissionStatus::Queued {
                        return store.submission_answer(&current).await;
                    }
                }

                let (mut turn, wakeup_context) = self
                    .prepare_turn(session_id, message, submission.as_ref())
                    .await?;
                let response = self
                    .execute_turn(
                        &mut turn,
                        wakeup_context,
                        progress.as_ref(),
                        incoming.as_deref_mut(),
                        cancel,
                    )
                    .await;
                self.complete_turn(turn, response, incoming).await
            })
            .await
    }

    async fn prepare_turn(
        &self,
        session_id: SessionId,
        message: IncomingMessage,
        submission: Option<&SubmissionRecord>,
    ) -> anyhow::Result<(Turn<'_>, Option<reminders::WakeupContext>)> {
        let bound = submission.and_then(|r| r.session_id.as_deref());
        let mut session = if let Some(bound) = bound {
            let store = self
                .sessions
                .runtime_store()
                .context("Bound session requires durable storage")?;
            store
                .load(&SessionId::new(bound))
                .await?
                .ok_or_else(|| anyhow::anyhow!("Bound submission session missing"))?
        } else {
            self.load_session(session_id.clone()).await?
        };
        if let Some(generation) = submission.and_then(|r| r.telegram_wakeup_generation.as_deref())
            && session.generation() != generation
        {
            self.cancel_queued_input(&session_id, &message.request_id)
                .await?;
            anyhow::bail!("Wakeup reply session was reset");
        }
        if message
            .async_answer_generation
            .as_deref()
            .is_some_and(|generation| generation != session.generation())
        {
            self.cancel_queued_input(&session_id, &message.request_id)
                .await?;
            anyhow::bail!("Question session was reset");
        }
        session.merge_telegram_group(message.telegram_group.as_ref());
        let mut wakeup_context =
            reminders::WakeupContext::for_message(&session_id, session.id(), &message);
        let web_chat = message.is_web_chat();
        let associative = self.associations.as_deref().filter(|_| {
            !message.is_group
                && message.guest_query_id.is_none()
                && message.guest_user_id.is_none()
                && message.webhook.is_none()
                && message.async_answer_generation.is_none()
                && !message.is_telegram_question_response()
                && session.telegram_group().is_none()
                && session.child_policy.is_none()
                && !session.id().as_str().starts_with("companion:")
        });
        let question_recipient = if web_chat {
            Some("web".to_owned())
        } else if message.from_tui && message.source.interface.0 == "web" {
            Some("remote_tui".to_owned())
        } else if message.tui_directory.is_some() && message.source.interface.0 == "cli" {
            Some("local_tui".to_owned())
        } else if message.interactive_cli {
            Some("cli".to_owned())
        } else {
            message.telegram_question_recipient()
        };
        if let Some(directory) = message.tui_directory {
            session.tui_directory.get_or_insert(directory);
        }
        let webhook_source = message.webhook;

        let input = UserMessage {
            browser_client_id: message.browser_client_id,
            browser_context: message.browser_context,
            files: message.files,
            content: message.text,
            images: message.images,
        };

        if let Some(source) = webhook_source {
            session.record_webhook_message(*source);
        }
        let initial_messages = session.messages().len();
        if let Some(context) = wakeup_context.as_mut() {
            context.session = session.id().as_str().to_owned();
        }
        let mut checkpoint = self
            .sessions
            .runtime_store()
            .map(|store| Checkpoint::new(store, &session_id, &session));
        if let Some(cp) = checkpoint.as_mut() {
            cp.ownership = run_state::execution_ownership();
            cp.record.web_chat = web_chat;
            cp.record.question_recipient = question_recipient;
            if let Some(record) = submission {
                cp.record.submission_ids.push(record.id.clone());
            }
        }
        let store = associative.and_then(|_| self.sqlite_store());
        let recall_start = std::time::Instant::now();
        let recalled = if let (Some(service), Some(store)) = (associative, store.as_ref()) {
            tokio::time::timeout(
                std::time::Duration::from_millis(350),
                service.index.recall(store, &session, &input.content, &[]),
            )
            .await
            .unwrap_or_default()
        } else {
            Vec::new()
        };

        if let (Some(cp), Some(record)) = (&checkpoint, submission) {
            log::info!(
                "turn_latency run={} submission={} accepted_to_checkpoint_ms={} recall_ms={}",
                cp.record.id,
                record.id,
                (cp.record.started_at - record.accepted_at).num_milliseconds(),
                recall_start.elapsed().as_millis()
            );
        }
        Ok((
            Turn {
                session,
                input,
                initial_messages,
                checkpoint,
                associations: associative.zip(store),
                recalled,
            },
            wakeup_context,
        ))
    }

    async fn execute_turn(
        &self,
        turn: &mut Turn<'_>,
        wakeup_context: Option<reminders::WakeupContext>,
        progress: Option<&mpsc::Sender<AgentEvent>>,
        incoming: Option<&mut mpsc::UnboundedReceiver<UserMessage>>,
        cancel: Option<oneshot::Receiver<()>>,
    ) -> anyhow::Result<AssistantMessage> {
        let Turn {
            session,
            input,
            checkpoint,
            recalled,
            ..
        } = turn;
        let recall = associative_turn::Recall::new(session, &input.content, recalled);
        associative_turn::CURRENT
            .scope(
                recall,
                reminders::WAKEUP_CONTEXT.scope(wakeup_context, async {
                    self.execute_controlled(
                        session,
                        input.clone(),
                        progress,
                        incoming,
                        checkpoint.as_mut(),
                        cancel,
                    )
                    .await
                }),
            )
            .await
    }

    async fn complete_turn(
        &self,
        turn: Turn<'_>,
        response: anyhow::Result<AssistantMessage>,
        mut incoming: Option<&mut mpsc::UnboundedReceiver<UserMessage>>,
    ) -> anyhow::Result<AssistantMessage> {
        let Turn {
            mut session,
            mut checkpoint,
            input,
            initial_messages,
            associations,
            recalled,
        } = turn;
        if response
            .as_ref()
            .is_err_and(|e| e.is::<recovery::Suspended>())
        {
            if let Some(cp) = checkpoint.as_mut() {
                cp.clean_suspend().await?;
            }
            return response;
        }
        if let Some(cp) = checkpoint.as_mut()
            && cp.store.cancellation_requested(&cp.record.id).await?
        {
            self.finish_cancelled(cp, &mut session, incoming.as_deref_mut())
                .await?;
            return Err(anyhow::anyhow!("Stopped by user"));
        }
        if checkpoint
            .as_ref()
            .is_some_and(|cp| cp.commit_guard.is_uncertain())
        {
            return response.and_then(|_| {
                Err(anyhow::anyhow!(
                    "Durable commit unconfirmed; recovery required"
                ))
            });
        }
        if let Err(error) = &response
            && !error.is::<ask_user::Waiting>()
        {
            if session.messages().len() == initial_messages {
                session.push(crate::agent::message::Message::User(input.clone()));
            }
            if !error.is::<crate::remote::tools::EnvironmentUnavailable>() {
                session.finish_interrupted_tools();
            }
            // Preserve accepted corrections even if generation fails or is stopped.
            if let Some(incoming) = incoming {
                while let Ok(input) = incoming.try_recv() {
                    session.push(crate::agent::message::Message::User(input));
                }
            }
        }
        self.finish_run(&session, checkpoint.as_mut(), &response)
            .await?;

        let answer = response?;
        let session = &session;
        if let Some((service, store)) = associations {
            service.index.schedule(store.clone());
            if associative_turn::same_input(session, initial_messages, &input.content) {
                let charge = Charge::new(
                    &store,
                    session,
                    checkpoint.as_ref().map(|cp| cp.record.id.as_str()),
                    "associative_followup",
                );
                service.shadow(
                    store,
                    session,
                    &input.content,
                    &answer.content,
                    recalled,
                    charge,
                );
            }
        }

        if let Some(learning) = &self.learning {
            let charge = self.sqlite_store().map(|store| {
                Charge::new(
                    &store,
                    session,
                    checkpoint.as_ref().map(|cp| cp.record.id.as_str()),
                    "learning",
                )
            });
            learning.schedule(session, initial_messages, charge);
        }

        Ok(answer)
    }
}
