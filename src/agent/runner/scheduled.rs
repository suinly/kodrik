use super::{AgentRunner, AssistantMessage, Session, SessionId};
use crate::agent::reminders;

impl AgentRunner {
    pub(crate) async fn deliver_proactive(
        &self,
        interface: &dyn crate::Interface,
        chat: &str,
        content: &str,
        activity: &std::sync::atomic::AtomicU64,
        expected: u64,
    ) -> anyhow::Result<bool> {
        let id = SessionId::new(format!("{}:{chat}", interface.id()));
        let _guard = self.conversations.active(&id).await?;
        crate::agent::run_state::CURRENT_EXECUTION
            .scope(_guard.ownership.clone(), async {
                if activity.load(std::sync::atomic::Ordering::SeqCst) != expected {
                    return Ok(false);
                }
                let mut session = self.load_session(id).await?;
                let audit_context = crate::audit::Context::new(session.id().as_str(), "proactive");
                crate::audit::scope(
                    audit_context,
                    tokio::time::timeout(
                        std::time::Duration::from_secs(15),
                        interface.send(chat, content),
                    ),
                )
                .await??;
                self.record_sent_message(&mut session, content).await?;
                Ok(true)
            })
            .await
    }

    pub(in crate::agent) async fn record_sent_message(
        &self,
        session: &mut Session,
        content: &str,
    ) -> anyhow::Result<()> {
        session.push(crate::agent::message::Message::Assistant(
            AssistantMessage {
                phase: None,
                content: content.into(),
            },
        ));
        self.sessions.save(session).await
    }

    pub(crate) async fn deliver_reminder(
        &self,
        interface: &dyn crate::Interface,
        store: &reminders::ReminderStore,
        reminder: &reminders::Reminder,
    ) -> anyhow::Result<()> {
        use chrono::Utc;
        let chat = &reminder.recipient.chat;
        let id = SessionId::new(format!("{}:{chat}", interface.id()));
        let _guard = self.conversations.active(&id).await?;
        crate::agent::run_state::CURRENT_EXECUTION
            .scope(_guard.ownership.clone(), async {
                let mut session = self.load_session(id).await?;
                if interface.id().0 != reminder.recipient.interface
                    || !interface.allows_recipient(chat)
                {
                    return Ok(());
                }
                let claimed = {
                    let store = store.clone();
                    let id = reminder.id.clone();
                    crate::agent::run_state::spawn_owned_blocking(move || {
                        store.claim(&id, Utc::now())
                    })
                    .await??
                };
                let Some(claimed) = claimed else {
                    return Ok(());
                };
                anyhow::ensure!(
                    claimed.recipient == reminder.recipient,
                    "Reminder recipient changed during delivery"
                );
                let delay = (Utc::now() - claimed.due_at).num_seconds();
                let mut content = format!("⏰ {}", claimed.text);
                if delay > 5 {
                    content.push_str(&format!("\n\n⏱ +{delay}s"));
                }
                let audit_context = crate::audit::Context::new(session.id().as_str(), "reminder")
                    .with_source_id(&claimed.id);
                let outcome = crate::audit::scope(
                    audit_context,
                    tokio::time::timeout(
                        std::time::Duration::from_secs(15),
                        interface.send(chat, &content),
                    ),
                )
                .await;
                let result = match outcome {
                    Ok(result) => result,
                    Err(_) => Err(anyhow::anyhow!("Delivery timed out; outcome unknown")),
                };
                let (status, error, retry_at) = delivery_outcome(&result);
                let store = store.clone();
                let id = claimed.id;
                // Persist delivery outcome before history: a history error must never resend.
                crate::agent::run_state::spawn_owned_blocking(move || {
                    store.finish(&id, status, error, retry_at)
                })
                .await??;
                if result.is_ok() {
                    if let Err(error) = self.record_sent_message(&mut session, &content).await {
                        log::warn!("Reminder delivered but history could not be saved: {error:#}");
                    }
                } else {
                    log::warn!("Reminder delivery recorded as {status:?}");
                }
                Ok(())
            })
            .await
    }
}

pub(super) fn delivery_outcome(
    result: &anyhow::Result<crate::MessageId>,
) -> (
    reminders::Status,
    Option<String>,
    Option<chrono::DateTime<chrono::Utc>>,
) {
    use chrono::{Duration, Utc};
    use reminders::Status;
    match result {
        Ok(_) => (Status::Sent, None, None),
        Err(error) => {
            let (status, retry) =
                if let Some(rejection) = error.downcast_ref::<crate::interfaces::SendRejection>() {
                    match rejection.retry_after {
                        Some(seconds) => {
                            let retry = i64::try_from(seconds.max(60))
                                .ok()
                                .and_then(Duration::try_seconds)
                                .and_then(|delay| Utc::now().checked_add_signed(delay));
                            if retry.is_some() {
                                (Status::Pending, retry)
                            } else {
                                (Status::Failed, None)
                            }
                        }
                        None => (Status::Failed, None),
                    }
                } else {
                    (Status::Uncertain, None)
                };
            (status, Some(format!("{error:#}")), retry)
        }
    }
}
