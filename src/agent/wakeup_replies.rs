use anyhow::{Context, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{
    AgentRunner, AssistantMessage,
    inbox::SubmissionRequest,
    message::Message,
    session::{Session, SqliteSessionStore, save_in_transaction},
};
use crate::MessageId;

impl AgentRunner {
    /// Append a confirmed Telegram wakeup and record its reply key in one commit.
    /// Caller holds the source session's execution lock. Does not select the session.
    pub(crate) async fn record_wakeup_delivery(
        &self,
        interface: &str,
        chat: &str,
        message_id: &MessageId,
        source: &mut Session,
        text: &str,
    ) -> anyhow::Result<()> {
        let Some(store) = self.sqlite_store() else {
            return self.record_sent_message(source, text).await;
        };
        let interface = interface.to_owned();
        let chat = chat.parse::<i64>().context("Invalid Telegram chat ID")?;
        let message = message_id
            .0
            .parse::<i32>()
            .context("Invalid Telegram message ID")?;
        ensure!(
            telegram_key(&interface, chat, message),
            "Invalid Telegram reply key"
        );
        let session = source.id().as_str().to_owned();
        let generation = source.generation().to_owned();
        let content = text.to_owned();
        *source = store
            .with_connection(move |db| {
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let mut current = SqliteSessionStore::load_in_transaction(&tx, &session)?
                    .context("Wakeup source session no longer exists")?;
                ensure!(current.generation() == generation, "Wakeup source session was reset");
                let inserted = tx.execute(
                    "INSERT INTO telegram_wakeup_replies(interface, chat, message_id, session_id, generation)
                     VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(interface, chat, message_id) DO NOTHING",
                    params![interface, chat, message, session, generation],
                )?;
                if inserted == 0 {
                    let (id, mapped_generation): (String, String) = tx.query_row(
                        "SELECT session_id, generation FROM telegram_wakeup_replies
                         WHERE interface=?1 AND chat=?2 AND message_id=?3",
                        params![interface, chat, message],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )?;
                    ensure!(
                        id == session && mapped_generation == generation,
                        "Telegram message is already mapped to a different wakeup session"
                    );
                } else {
                    current.push(Message::Assistant(AssistantMessage { phase: None, content }));
                    save_in_transaction(&tx, &current)?;
                }
                tx.commit()?;
                Ok(current)
            })
            .await?;
        Ok(())
    }
}

fn telegram_key(interface: &str, chat: i64, message: i32) -> bool {
    interface
        .strip_prefix("telegram:")
        .is_some_and(|tag| !tag.is_empty())
        && chat != 0
        && message > 0
}

fn lookup(
    db: &Connection,
    interface: &str,
    chat: i64,
    message: i32,
) -> anyhow::Result<Option<(String, String)>> {
    Ok(db
        .query_row(
            "SELECT r.session_id, r.generation FROM telegram_wakeup_replies r
         JOIN sessions s ON s.id=r.session_id
         WHERE r.interface=?1 AND r.chat=?2 AND r.message_id=?3
           AND r.generation=coalesce(json_extract(CAST(s.payload AS TEXT),'$.generation'),'')",
            params![interface, chat, message],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// Resolve at inbox admission, in the same transaction that persists the bound session.
pub(super) fn target(
    db: &Connection,
    request: &SubmissionRequest,
) -> anyhow::Result<Option<(String, String)>> {
    let message = &request.message;
    let Some(reply) = message.telegram_reply_to else {
        return Ok(None);
    };
    let Ok(chat) = message.source.conversation_id.parse::<i64>() else {
        return Ok(None);
    };
    let interface = &message.source.interface.0;
    if message.guest_query_id.is_some()
        || message.callback.is_some()
        || !telegram_key(interface, chat, reply)
        || request.conversation_id != message.session_id().as_str()
    {
        return Ok(None);
    }
    lookup(db, interface, chat, reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agent::{
            Agent, AgentEvent, AssistantMessage, ContextBuilder, LlmContext,
            inbox::BusyMode,
            llm::LlmProvider,
            message::Message,
            run_state::{Checkpoint, RunPhase},
            session::{Session, SessionId, SessionStore, SqliteSessionStore},
            tools::{Tool, ToolRegistry},
        },
        gateway::{IncomingMessage, InterfaceId},
    };
    use std::sync::Arc;

    struct Model;

    #[async_trait::async_trait]
    impl LlmProvider<crate::agent::llm::Kodrik> for Model {
        async fn generate(
            &self,
            _: &LlmContext<'_>,
            _: &[&dyn Tool],
            _: Option<&tokio::sync::mpsc::Sender<AgentEvent>>,
        ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
            Ok((
                vec![Message::Assistant(AssistantMessage {
                    phase: None,
                    content: "answer".into(),
                })],
                None,
            ))
        }
    }

    fn runner(store: &SqliteSessionStore) -> AgentRunner {
        AgentRunner::new(
            Arc::new(Agent::new(
                Arc::new(Model),
                ToolRegistry::default(),
                ContextBuilder::new("test"),
            )),
            Arc::new(store.clone()),
        )
    }

    fn input(interface: &str, chat: &str, message: Option<i32>) -> SubmissionRequest {
        let mut incoming = IncomingMessage::new(InterfaceId(interface.into()), chat, "question");
        incoming.telegram_reply_to = message;
        incoming.is_group = chat.starts_with('-');
        SubmissionRequest::new(&incoming.session_id(), incoming, BusyMode::Steer)
    }

    #[tokio::test]
    async fn wakeup_reply_resumes_original_group_history_after_reopen_without_selecting_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open_async(dir.path().into())
            .await
            .unwrap();
        let original = SessionId::new("original");
        let active = SessionId::new("current");
        let chat = SessionId::new("telegram:bot:-42");
        store.save(&Session::new(original.clone())).await.unwrap();
        store.save(&Session::new(active.clone())).await.unwrap();
        store.select(&chat, &active).await.unwrap();
        let receipt = MessageId("80".into());
        let wakeups = runner(&store);
        let mut source = store.load(&original).await.unwrap().unwrap();
        let mut current = store.load(&active).await.unwrap().unwrap();
        for _ in 0..2 {
            wakeups
                .record_wakeup_delivery("telegram:bot", "-42", &receipt, &mut source, "wakeup")
                .await
                .unwrap();
        }
        assert_eq!(source.messages().len(), 1);
        assert!(
            wakeups
                .record_wakeup_delivery("telegram:bot", "-42", &receipt, &mut current, "wakeup")
                .await
                .is_err()
        );
        assert_eq!(store.active_id(&chat).await.unwrap(), active);
        drop(wakeups);
        drop(store);

        let store = SqliteSessionStore::open_async(dir.path().into())
            .await
            .unwrap();
        for (interface, chat, id) in [
            ("telegram:bot", "-42", None),
            ("telegram:bot", "-42", Some(81)),
            ("telegram:bot", "-43", Some(80)),
            ("telegram:other", "-42", Some(80)),
        ] {
            let request = input(interface, chat, id);
            assert!(
                store
                    .with_connection(move |db| target(db, &request))
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        let request = input("telegram:bot", "-42", Some(80));
        let record = store.submit(request.clone()).await.unwrap();
        assert_eq!(record.session_id.as_deref(), Some(original.as_str()));
        assert_eq!(
            record.telegram_wakeup_generation.as_deref(),
            Some(source.generation())
        );
        // Even a group with no participation decider answers this explicit directed reply.
        runner(&store)
            .run(chat.clone(), request.message, None)
            .await
            .unwrap();
        let original_history = store.load(&original).await.unwrap().unwrap();
        assert!(
            matches!(original_history.messages().first(), Some(Message::Assistant(m)) if m.content == "wakeup")
        );
        assert!(
            original_history
                .messages()
                .iter()
                .any(|message| matches!(message, Message::User(m) if m.content == "question"))
        );
        assert!(
            store
                .load(&active)
                .await
                .unwrap()
                .unwrap()
                .messages()
                .is_empty()
        );
        assert_eq!(store.active_id(&chat).await.unwrap(), active);

        store.delete(&original).await.unwrap();
        let request = input("telegram:bot", "-42", Some(80));
        let record = store.submit(request).await.unwrap();
        assert!(record.telegram_wakeup_generation.is_none());
        assert!(record.session_id.is_none());
    }

    #[tokio::test]
    async fn wakeup_reply_is_not_consumed_as_steering_for_active_run() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open_async(dir.path().into())
            .await
            .unwrap();
        let chat = SessionId::new("telegram:bot:42");
        let mut original = Session::new(SessionId::new("original"));
        let active = Session::new(chat.clone());
        store.save(&original).await.unwrap();
        runner(&store)
            .record_wakeup_delivery(
                "telegram:bot",
                "42",
                &MessageId("80".into()),
                &mut original,
                "wakeup",
            )
            .await
            .unwrap();
        let mut checkpoint = Checkpoint::new(&store, &chat, &active);
        checkpoint
            .save(&active, RunPhase::NeedModel, None)
            .await
            .unwrap();
        let record = store
            .submit(input("telegram:bot", "42", Some(80)))
            .await
            .unwrap();
        assert!(record.run_id.is_none());
        assert_eq!(record.session_id.as_deref(), Some(original.id().as_str()));
        assert!(store.steering(&checkpoint.record).await.unwrap().is_empty());
        // Under the directed run, an unbound message still belongs to the active chat session.
        runner(&store)
            .cancel_queued_input(&chat, &record.request.request_id)
            .await
            .unwrap();
        checkpoint
            .save(&active, RunPhase::Completed, None)
            .await
            .unwrap();
        store
            .submit(input("telegram:bot", "42", None))
            .await
            .unwrap();
        let directed = Checkpoint::new(&store, &chat, &original);
        assert!(store.steering(&directed.record).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn wakeup_reply_rolls_back_with_history_and_does_not_cross_reset() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open_async(dir.path().into())
            .await
            .unwrap();
        let mut source = Session::new(SessionId::new("original"));
        store.save(&source).await.unwrap();
        store
            .with_connection(|db| {
                db.execute_batch(
                    "CREATE TRIGGER reject_history BEFORE UPDATE ON sessions BEGIN
                SELECT RAISE(ABORT, 'simulated history failure'); END;",
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let runner = runner(&store);
        let receipt = MessageId("80".into());
        assert!(
            runner
                .record_wakeup_delivery("telegram:bot", "42", &receipt, &mut source, "wakeup")
                .await
                .is_err()
        );
        assert!(source.messages().is_empty());
        store
            .with_connection(|db| {
                assert!(lookup(db, "telegram:bot", 42, 80)?.is_none());
                db.execute_batch("DROP TRIGGER reject_history")?;
                Ok(())
            })
            .await
            .unwrap();
        runner
            .record_wakeup_delivery("telegram:bot", "42", &receipt, &mut source, "wakeup")
            .await
            .unwrap();
        let request = input("telegram:bot", "42", Some(80));
        let queued = store.submit(request.clone()).await.unwrap();
        assert!(queued.telegram_wakeup_generation.is_some());

        let reset = Session::new(source.id().clone());
        store.save(&reset).await.unwrap();
        assert!(
            store
                .with_connection(|db| lookup(db, "telegram:bot", 42, 80))
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            runner
                .run(
                    SessionId::new(&request.conversation_id),
                    request.message,
                    None
                )
                .await
                .is_err()
        );
        assert!(
            runner
                .record_wakeup_delivery(
                    "telegram:bot",
                    "42",
                    &MessageId("81".into()),
                    &mut source,
                    "stale"
                )
                .await
                .is_err()
        );
        assert!(
            store
                .load(reset.id())
                .await
                .unwrap()
                .unwrap()
                .messages()
                .is_empty()
        );
    }
}
