use super::{Session, SessionId, SqliteSessionStore};
use crate::agent::{
    run_state::{Checkpoint, RunPhase, RunRecord, ToolExecution},
    tools::ask_user::{Answer, PendingQuestion},
};
use crate::gateway::{IncomingMessage, InterfaceId};
use crate::platform::OpenOptions;
use agent_runtime::ExecutionOwnership;
use anyhow::{Context, ensure};
use rusqlite::OptionalExtension;
use sha2::{Digest, Sha256};
use std::sync::Arc;

impl crate::agent::run_state::CheckpointStore<Session, RunRecord, ToolExecution>
    for SqliteSessionStore
{
    async fn guard_compaction_storage(&self, run: &str) -> anyhow::Result<()> {
        self.guard_compaction_storage(run).await
    }
    async fn commit_owned_step(
        &self,
        expected_revision: i64,
        session: &Session,
        run: &RunRecord,
        tool: Option<&ToolExecution>,
        ownership: Option<Arc<ExecutionOwnership>>,
    ) -> anyhow::Result<()> {
        self.commit_owned_step(expected_revision, session, run, tool, ownership)
            .await
    }
    async fn load_run(&self, id: &str) -> anyhow::Result<Option<(RunRecord, Session)>> {
        self.load_run(id).await
    }
    async fn audit_run(&self, run: &RunRecord, category: &'static str) -> anyhow::Result<()> {
        self.audit_run(run, category).await
    }
}

impl crate::agent::recovery::RecoveryStore for SqliteSessionStore {
    async fn lock_scan(&self) -> anyhow::Result<Arc<ExecutionOwnership>> {
        self.execution_lock("recovery", "scan").await
    }
    async fn unfinished_runs(&self) -> anyhow::Result<Vec<RunRecord>> {
        self.unfinished_runs().await
    }
    async fn has_pending_remote(&self, run: &RunRecord) -> anyhow::Result<bool> {
        Ok(self.pending_remote_target(run).await?.is_some())
    }
    async fn claim_execution(
        &self,
        conversation: &str,
        session: &str,
    ) -> anyhow::Result<Arc<ExecutionOwnership>> {
        self.claim_execution(conversation, session).await
    }
    async fn cancellation_requested(&self, id: &str) -> anyhow::Result<bool> {
        self.cancellation_requested(id).await
    }
}

impl SqliteSessionStore {
    pub(crate) async fn execution_lock(
        &self,
        namespace: &str,
        id: &str,
    ) -> anyhow::Result<Arc<ExecutionOwnership>> {
        self.lock_file(namespace, id, namespace == "recovery").await
    }

    async fn lock_file(
        &self,
        namespace: &str,
        id: &str,
        wait: bool,
    ) -> anyhow::Result<Arc<ExecutionOwnership>> {
        let dir = self.directory.clone();
        let store = self.clone();
        let key = format!("{namespace}:{id}");
        tokio::task::spawn_blocking(move || {
            let dir = dir.join("execution-locks");
            crate::platform::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)?;
            ensure!(
                std::fs::symlink_metadata(&dir)?.is_dir(),
                "Invalid execution lock directory"
            );
            let file = OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .mode(0o600)
                .no_follow()
                .open(dir.join(format!("{:x}.lock", Sha256::digest(key.as_bytes()))))?;
            if wait {
                file.lock().context("Cannot acquire store lock")?;
            } else {
                file.try_lock()
                    .context("Execution is owned by another Kodrik worker")?;
            }
            // Drop the file lock before releasing the store that owns its directory.
            Ok(ExecutionOwnership::hold((file, store)))
        })
        .await?
    }
    pub(crate) async fn claim_execution(
        &self,
        conversation: &str,
        session: &str,
    ) -> anyhow::Result<Arc<ExecutionOwnership>> {
        let conversation = self.execution_lock("conversation", conversation).await?;
        let session = self.execution_lock("session", session).await?;
        Ok(ExecutionOwnership::join(vec![conversation, session]))
    }
    pub(crate) async fn unfinished_runs(&self) -> anyhow::Result<Vec<RunRecord>> {
        self.with_connection(|db| {
            let mut stmt = db.prepare("SELECT payload,EXISTS(SELECT 1 FROM run_controls c WHERE c.run_id=runs.id) FROM runs WHERE terminal=0 ORDER BY id")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, Vec<u8>>(0)?,r.get::<_,bool>(1)?)))?;
            rows.map(|r| {let (payload,cancelled)=r?;let mut run:RunRecord=serde_json::from_slice(&payload)?;run.cancel_requested|=cancelled;Ok(run)}).collect()
        })
        .await
    }
    pub(crate) async fn load_run(&self, id: &str) -> anyhow::Result<Option<(RunRecord, Session)>> {
        let id = id.to_owned();
        self.with_connection(move |db| {
   let row:Option<(Vec<u8>,Vec<u8>)>=db.query_row("SELECT r.payload,s.payload FROM runs r JOIN sessions s ON s.id=r.session_id WHERE r.id=?1",[&id],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
   row.map(|(run,session)|{let mut run:RunRecord=serde_json::from_slice(&run)?;let session:Session=serde_json::from_slice(&session)?;
    ensure!(run.id==id && run.session_id==session.id().as_str() && run.schema_version==1,"Invalid saved run binding or version");
    run.cancel_requested |= db.query_row("SELECT EXISTS(SELECT 1 FROM run_controls WHERE run_id=?1)",[&id],|r|r.get::<_,bool>(0))?;
    Ok((run,session))}).transpose()
  }).await
    }
    pub(crate) async fn tool_execution(
        &self,
        id: &str,
        call: &str,
    ) -> anyhow::Result<Option<ToolExecution>> {
        let (id, call) = (id.to_owned(), call.to_owned());
        self.with_connection(move |db| {
            let data: Option<Vec<u8>> = db
                .query_row(
                    "SELECT payload FROM tool_executions WHERE run_id=?1 AND call_id=?2",
                    rusqlite::params![id, call],
                    |r| r.get(0),
                )
                .optional()?;
            data.map(|data| Ok(serde_json::from_slice(&data)?))
                .transpose()
        })
        .await
    }
    pub(crate) async fn request_cancel(&self, id: &str) -> anyhow::Result<()> {
        let id = id.to_owned();
        // A checkpoint can finish between the caller's lookup and this write.
        self.with_connection(move |db| {
            db.execute(
                "INSERT OR IGNORE INTO run_controls(run_id,cancel_reason)
                 SELECT id,'user' FROM runs WHERE id=?1 AND terminal=0",
                [id],
            )?;
            Ok(())
        })
        .await
    }
    pub(crate) async fn cancellation_requested(&self, id: &str) -> anyhow::Result<bool> {
        let id = id.to_owned();
        self.with_connection(move |db| {
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM run_controls WHERE run_id=?1)",
                [id],
                |r| r.get(0),
            )?)
        })
        .await
    }
}

impl SqliteSessionStore {
    pub(crate) async fn audit_run(
        &self,
        run: &RunRecord,
        category: &'static str,
    ) -> anyhow::Result<()> {
        crate::audit::Journal::new(self.directory.join("recovery-audit"))
            .run_transition(&run.id, &run.session_id, category, run.recovery_attempts)
            .await
    }
    pub(crate) async fn answer_question(
        &self,
        run_id: &str,
        session_id: &super::SessionId,
        question_id: uuid::Uuid,
        recipient: &str,
        answer: Answer,
    ) -> anyhow::Result<bool> {
        if recipient.starts_with("telegram:") {
            return Ok(false);
        }
        self.commit_question_answer(run_id, session_id, question_id, recipient, None, answer)
            .await
    }

    async fn telegram_pending_question(
        &self,
        conversation: &super::SessionId,
    ) -> anyhow::Result<Option<(RunRecord, PendingQuestion)>> {
        let conversation = conversation.as_str().to_owned();
        self.with_connection(move |db| {
            let payload: Option<Vec<u8>> = db
                .query_row(
                    "SELECT payload FROM runs r WHERE conversation_id=?1 AND terminal=0
                 AND NOT EXISTS(SELECT 1 FROM run_controls WHERE run_id=r.id)",
                    [&conversation],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(payload) = payload else {
                return Ok(None);
            };
            let run: RunRecord = serde_json::from_slice(&payload)?;
            let RunPhase::AwaitingAnswer { question } = &run.phase else {
                return Ok(None);
            };
            if run.cancel_requested
                || !telegram_question_belongs_to(&question.recipient, &conversation)
            {
                return Ok(None);
            }
            let question = question.as_ref().clone();
            Ok(Some((run, question)))
        })
        .await
    }

    /// Serialize legacy publication with answer commits and run recovery.
    pub(crate) async fn publish_legacy_telegram_question<F, Fut>(
        &self,
        conversation: &super::SessionId,
        send: F,
    ) -> anyhow::Result<()>
    where
        F: FnOnce(PendingQuestion) -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<i32>>,
    {
        let Some((run, question)) = self.telegram_pending_question(conversation).await? else {
            return Ok(());
        };
        if question.telegram_message_id.is_some() {
            return Ok(());
        }
        let lock = match self
            .claim_execution(&run.conversation_id, &run.session_id)
            .await
        {
            Ok(lock) => lock,
            Err(error)
                if matches!(
                    error.downcast_ref::<std::fs::TryLockError>(),
                    Some(std::fs::TryLockError::WouldBlock)
                ) =>
            {
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let Some((mut run, session)) = self.load_run(&run.id).await? else {
            return Ok(());
        };
        let RunPhase::AwaitingAnswer { question: pending } = &mut run.phase else {
            return Ok(());
        };
        if run.cancel_requested
            || pending.id != question.id
            || pending.generation != session.generation()
            || pending.telegram_message_id.is_some()
        {
            return Ok(());
        }
        let message_id = send(question).await?;
        ensure!(message_id > 0, "Invalid Telegram question message ID");
        pending.telegram_message_id = Some(message_id);
        Checkpoint::resume(self, run, lock)
            .persist(&session, None)
            .await
    }

    pub(crate) async fn answer_telegram_question(
        &self,
        conversation: &super::SessionId,
        recipient: &str,
        message_id: i32,
        question_id: Option<uuid::Uuid>,
        answer: Answer,
    ) -> anyhow::Result<bool> {
        let Some((run, question)) = self.telegram_pending_question(conversation).await? else {
            return Ok(false);
        };
        if message_id <= 0 || question_id.is_some_and(|id| id != question.id) {
            return Ok(false);
        }
        if question.question.resolve(answer.clone()).is_err() {
            return Ok(false);
        }
        self.commit_question_answer(
            &run.id,
            &super::SessionId::new(run.session_id),
            question.id,
            recipient,
            Some(message_id),
            answer,
        )
        .await
    }

    async fn commit_question_answer(
        &self,
        run_id: &str,
        session_id: &super::SessionId,
        question_id: uuid::Uuid,
        recipient: &str,
        telegram_message_id: Option<i32>,
        answer: Answer,
    ) -> anyhow::Result<bool> {
        use crate::agent::{
            message::{Message, ToolResult},
            tools::ReplayPolicy,
        };
        let matches_question = |run: &RunRecord, session: &Session| {
            !run.cancel_requested
                && session.id() == session_id
                && matches!(&run.phase,
                RunPhase::AwaitingAnswer { question } if question.id == question_id
                    && question.recipient == recipient && question.generation == session.generation()
                    && question.telegram_message_id == telegram_message_id)
        };
        let Some((run, session)) = self.load_run(run_id).await? else {
            return Ok(false);
        };
        if !matches_question(&run, &session) {
            return Ok(false);
        }
        let lock = self
            .claim_execution(&run.conversation_id, &run.session_id)
            .await?;
        let Some((run, mut session)) = self.load_run(run_id).await? else {
            return Ok(false);
        };
        if !matches_question(&run, &session) {
            return Ok(false);
        }
        let RunPhase::AwaitingAnswer { question } = &run.phase else {
            unreachable!()
        };
        let call = run
            .pending_calls
            .first()
            .filter(|call| call.name == "ask_user" && call.call_id == question.call_id)
            .context("Pending question call does not match checkpoint")?
            .clone();
        let output: crate::agent::message::ToolOutput = question.question.resolve(answer)?.into();
        session.push(Message::ToolResult(ToolResult {
            call_id: call.call_id.clone(),
            content: output.clone(),
        }));
        let mut cp = Checkpoint::resume(self, run, lock);
        cp.record.pending_calls.remove(0);
        cp.record.phase = cp
            .record
            .pending_calls
            .first()
            .map_or(RunPhase::NeedModel, |next| RunPhase::NeedTool {
                call_id: next.call_id.clone(),
            });
        cp.record.history_len = Some(session.messages().len());
        cp.record.attempt_active = false;
        cp.record.recovery_attempts = 0;
        cp.record.manual_retry = true;
        cp.persist(
            &session,
            Some(ToolExecution {
                call,
                replay: ReplayPolicy::Never,
                result: Some(output),
            }),
        )
        .await?;
        Ok(true)
    }

    pub(crate) async fn retry_parked(&self, id: &str) -> anyhow::Result<()> {
        use crate::agent::run_state::{Checkpoint, RunPhase};
        let (run, _) = self
            .load_run(id)
            .await?
            .context("Run not found in selected store")?;
        let lock = self
            .claim_execution(&run.conversation_id, &run.session_id)
            .await?;
        let (run, session) = self.load_run(id).await?.context("Run not found")?;
        ensure!(
            !run.cancel_requested && matches!(run.phase, RunPhase::Parked { .. }),
            "Only parked, non-cancelled runs may be retried"
        );
        let mut cp = Checkpoint::resume(self, run, lock);
        let phase = cp
            .record
            .interrupted_phase
            .take()
            .context("Parked run has no interrupted phase")?;
        ensure!(
            !phase.terminal() && !matches!(phase, RunPhase::Parked { .. }),
            "Invalid interrupted phase"
        );
        cp.record.phase = phase;
        cp.record.recovery_attempts = 0;
        cp.record.attempt_active = false;
        cp.record.manual_retry = true;
        cp.persist(&session, None).await?;
        self.audit_run(&cp.record, "retry").await
    }
    pub(crate) async fn cancel_run(&self, id: &str) -> anyhow::Result<()> {
        use crate::agent::run_state::{Checkpoint, RunPhase};
        let (run, _) = self
            .load_run(id)
            .await?
            .context("Run not found in selected store")?;
        if run.phase.terminal() {
            return Ok(());
        }
        if !run.cancel_requested {
            self.request_cancel(id).await?;
        }
        let lock = match self
            .claim_execution(&run.conversation_id, &run.session_id)
            .await
        {
            Ok(lock) => lock,
            Err(error)
                if matches!(
                    error.downcast_ref::<std::fs::TryLockError>(),
                    Some(std::fs::TryLockError::WouldBlock)
                ) =>
            {
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let (run, mut session) = self.load_run(id).await?.context("Run not found")?;
        if run.phase.terminal() {
            return Ok(());
        }
        let mut cp = Checkpoint::resume(self, run, lock);
        session.finish_interrupted_tools();
        cp.save(&session, RunPhase::Cancelled, None).await
    }
}

fn telegram_question_belongs_to(recipient: &str, conversation: &str) -> bool {
    conversation.starts_with("telegram:")
        && recipient.rsplit_once(':').is_some_and(|(address, sender)| {
            address == conversation && sender.parse::<u64>().is_ok_and(|id| id > 0)
        })
}

impl SqliteSessionStore {
    pub(crate) async fn run_diagnostics(
        &self,
        id: Option<&str>,
    ) -> anyhow::Result<Vec<serde_json::Value>> {
        let id = id.map(str::to_owned);
        self.with_connection(move|db|{
            let mut stmt=db.prepare("SELECT id,conversation_id,session_id,payload FROM runs WHERE (?1 IS NULL OR id=?1) ORDER BY id")?;
            let rows=stmt.query_map([id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,Vec<u8>>(3)?)))?;
            let mut output=vec![];
            for row in rows {
                let (id,source,session,bytes)=row?;
                let parsed=serde_json::from_slice::<RunRecord>(&bytes);
                let valid=parsed.as_ref().ok().filter(|run|run.schema_version==1 && run.id==id && run.session_id==session && run.conversation_id==source);
                let Some(run)=valid else {
                    let reason=if parsed.as_ref().is_ok_and(|run|run.schema_version!=1){"unsupported_run_version"}else{"invalid_run_checkpoint"};
                    output.push(serde_json::json!({"id":id,"session":session,"source":source,"phase":"Blocked","reason":reason}));continue;
                };
                use crate::agent::run_state::RunPhase;
                let (phase,reason)=match &run.phase {
                    RunPhase::NeedModel=>("NeedModel",None),RunPhase::NeedTool{..}=>("NeedTool",None),RunPhase::ExecutingTool{..}=>("ExecutingTool",None),
                    RunPhase::Completed=>("Completed",None),RunPhase::Cancelled=>("Cancelled",None),RunPhase::Failed{..}=>("Failed",Some("execution_failed")),
                    RunPhase::Parked{reason}=>("Parked",Some(if reason=="automatic_recovery_disabled"{"automatic_recovery_disabled"}else{"crash_limit"})),
                    RunPhase::EnvironmentPaused{..}=>("EnvironmentPaused",Some("environment_unavailable")),
                    RunPhase::AwaitingAnswer{..}=>("AwaitingAnswer",None),
                };
                let cancelled:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM run_controls WHERE run_id=?1)",[&id],|r|r.get(0))?;
                let confirmed:Option<String>=db.query_row("SELECT call_id FROM tool_executions WHERE run_id=?1 AND json_extract(payload,'$.result') IS NOT NULL ORDER BY rowid DESC LIMIT 1",[&id],|r|r.get(0)).optional()?;
                output.push(serde_json::json!({"id":id,"session":session,"source":source,"phase":phase,"reason":reason,"attempts":run.recovery_attempts,"model_attempts":run.model_attempts,"deadline":run.deadline_at,"last_confirmed_action":confirmed,"cancel_requested":run.cancel_requested || cancelled}));
            }
            Ok(output)
        }).await
    }
}

pub(super) fn checkpoint_async_questions(
    tx: &rusqlite::Transaction<'_>,
    run: &RunRecord,
    session: &Session,
    tool: Option<&ToolExecution>,
) -> anyhow::Result<()> {
    if matches!(run.phase, RunPhase::Cancelled | RunPhase::Failed { .. }) {
        tx.execute("DELETE FROM async_questions WHERE run_id=?1", [&run.id])?;
    }
    let Some(tool) = tool.filter(|tool| tool.call.name == "ask_user") else {
        return Ok(());
    };
    let Some(out) = tool
        .result
        .as_ref()
        .map(|result| &result.output)
        .filter(|out| out["status"] == "pending")
    else {
        return Ok(());
    };
    let recipient = run
        .question_recipient
        .as_deref()
        .context("Missing question recipient")?;
    let question = PendingQuestion {
        id: serde_json::from_value(out["question_id"].clone())?,
        call_id: tool.call.call_id.clone(),
        generation: session.generation().into(),
        recipient: recipient.into(),
        telegram_message_id: None,
        question: crate::agent::tools::ask_user::Question::parse(tool.call.arguments.clone())?,
    };
    tx.execute("DELETE FROM async_questions WHERE session_id=?1 AND json_extract(payload,'$.generation')<>?2", rusqlite::params![run.session_id, session.generation()])?;
    let count: i64 = tx.query_row(
        "SELECT count(*) FROM async_questions WHERE session_id=?1 AND recipient=?2",
        rusqlite::params![run.session_id, recipient],
        |r| r.get(0),
    )?;
    // The core checks the same limit before issuing a receipt; the run has exclusive session ownership.
    ensure!(
        count < MAX_ASYNC_QUESTIONS as i64,
        "Too many pending questions"
    );
    tx.execute(
        "INSERT INTO async_questions VALUES (?1,?2,?3,?4,?5)",
        rusqlite::params![
            question.id.to_string(),
            run.id,
            run.session_id,
            recipient,
            serde_json::to_vec(&question)?
        ],
    )?;
    Ok(())
}

pub(crate) const MAX_ASYNC_QUESTIONS: usize = 8;

pub(crate) fn read_async_questions(
    db: &rusqlite::Connection,
    session: &Session,
    recipient: &str,
) -> anyhow::Result<Vec<crate::agent::tools::ask_user::VisibleQuestion>> {
    let mut stmt = db.prepare(
        "SELECT q.payload FROM async_questions q WHERE q.session_id=?1 AND q.recipient=?2 AND NOT EXISTS(SELECT 1 FROM run_controls WHERE run_id=q.run_id) ORDER BY q.rowid",
    )?;
    let mut visible = Vec::new();
    for payload in stmt.query_map(rusqlite::params![session.id().as_str(), recipient], |row| {
        row.get::<_, Vec<u8>>(0)
    })? {
        let question: PendingQuestion = serde_json::from_slice(&payload?)?;
        if question.generation == session.generation() {
            visible.push(crate::agent::tools::ask_user::VisibleQuestion {
                id: question.id,
                prompt: question.question.prompt,
                options: question.question.options,
            });
        }
    }
    Ok(visible)
}

impl SqliteSessionStore {
    pub(crate) async fn unpublished_telegram_question_conversations(
        &self,
    ) -> anyhow::Result<Vec<SessionId>> {
        self.with_connection(|db| {
            let mut query = db.prepare("SELECT DISTINCT r.conversation_id FROM async_questions q JOIN runs r ON r.id=q.run_id WHERE q.recipient GLOB 'telegram:*' AND json_extract(q.payload,'$.telegram_message_id') IS NULL AND NOT EXISTS(SELECT 1 FROM run_controls WHERE run_id=r.id)")?;
            Ok(query.query_map([], |row| row.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?.into_iter().map(SessionId::new).collect())
        }).await
    }

    pub(crate) async fn publish_telegram_questions<F, Fut>(
        &self,
        conversation: &SessionId,
        send: F,
    ) -> anyhow::Result<()>
    where
        F: Fn(PendingQuestion) -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<i32>>,
    {
        let _publication = match self
            .execution_lock("telegram-question", conversation.as_str())
            .await
        {
            Ok(lock) => lock,
            Err(error)
                if matches!(
                    error.downcast_ref::<std::fs::TryLockError>(),
                    Some(std::fs::TryLockError::WouldBlock)
                ) =>
            {
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let key = conversation.as_str().to_owned();
        let questions = self.with_connection(move |db| {
            let mut query = db.prepare("SELECT q.session_id,q.payload FROM async_questions q JOIN runs r ON r.id=q.run_id WHERE r.conversation_id=?1 AND q.recipient GLOB 'telegram:*' AND json_extract(q.payload,'$.telegram_message_id') IS NULL AND NOT EXISTS(SELECT 1 FROM run_controls WHERE run_id=r.id) ORDER BY q.rowid")?;
            let mut questions = Vec::new();
            for row in query.query_map([&key], |r| Ok((r.get::<_,String>(0)?,r.get::<_,Vec<u8>>(1)?)))? {
                let (session_id, payload) = row?;
                let question: PendingQuestion = serde_json::from_slice(&payload)?;
                if telegram_question_belongs_to(&question.recipient, &key)
                    && super::sqlite::load(db, &session_id)?.is_some_and(|s| s.generation() == question.generation)
                {
                    questions.push(question);
                }
            }
            Ok(questions)
        }).await?;
        for mut question in questions {
            let message_id = send(question.clone()).await?;
            ensure!(message_id > 0, "Invalid Telegram question message ID");
            question.telegram_message_id = Some(message_id);
            self.with_connection(move |db| {
                db.execute(
                    "UPDATE async_questions SET payload=?2 WHERE id=?1",
                    rusqlite::params![question.id.to_string(), serde_json::to_vec(&question)?],
                )?;
                Ok(())
            })
            .await?;
        }
        Ok(())
    }

    pub(crate) async fn answer_telegram_async_question(
        &self,
        conversation: &SessionId,
        recipient: &str,
        message_id: i32,
        question_id: Option<uuid::Uuid>,
        answer: Answer,
        incoming: &IncomingMessage,
    ) -> anyhow::Result<bool> {
        if message_id <= 0 || !telegram_question_belongs_to(recipient, conversation.as_str()) {
            return Ok(false);
        }
        let _publication = self
            .lock_file("telegram-question", conversation.as_str(), true)
            .await?;
        let (conversation, recipient, incoming) =
            (conversation.clone(), recipient.to_owned(), incoming.clone());
        self.with_connection(move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let row = tx.query_row("SELECT q.session_id,q.payload,json_extract(r.payload,'$.isolated') FROM async_questions q JOIN runs r ON r.id=q.run_id WHERE r.conversation_id=?1 AND q.recipient=?2 AND json_extract(q.payload,'$.telegram_message_id')=?3 AND (?4 IS NULL OR q.id=?4) AND NOT EXISTS(SELECT 1 FROM run_controls WHERE run_id=r.id)", rusqlite::params![conversation.as_str(), recipient, message_id, question_id.map(|id| id.to_string())], |r| Ok((r.get::<_, String>(0)?, r.get::<_,Vec<u8>>(1)?, r.get::<_,Option<bool>>(2)?))).optional()?;
            let Some((session_id, payload, isolated)) = row else {return Ok(false)};
            let pending: PendingQuestion = serde_json::from_slice(&payload)?;
            if !super::sqlite::load(&tx, &session_id)?.is_some_and(|s| s.generation() == pending.generation) {return Ok(false)};
            let Ok(resolved) = pending.question.resolve(answer) else {return Ok(false)};
            let mut message = IncomingMessage::new(incoming.source.interface, incoming.source.conversation_id, String::new());
            message.is_group = incoming.is_group;
            message.telegram_sender_id = incoming.telegram_sender_id;
            message.telegram_group = incoming.telegram_group;
            enqueue_async_answer(&tx, &conversation, &session_id, pending, resolved, message, isolated.unwrap_or(false))?;
            tx.commit()?;
            Ok(true)
        }).await
    }

    pub(crate) async fn async_questions(
        &self,
        session: &Session,
        recipient: &str,
    ) -> anyhow::Result<Vec<crate::agent::tools::ask_user::VisibleQuestion>> {
        let (session, recipient) = (session.clone(), recipient.to_owned());
        self.with_connection(move |db| read_async_questions(db, &session, &recipient))
            .await
    }

    pub(crate) async fn answer_async_question(
        &self,
        conversation: &super::SessionId,
        session: &super::SessionId,
        id: uuid::Uuid,
        recipient: &str,
        answer: Answer,
        isolated: bool,
    ) -> anyhow::Result<Option<crate::gateway::IncomingMessage>> {
        let (conversation, session, recipient) =
            (conversation.clone(), session.clone(), recipient.to_owned());
        self.with_connection(move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let payload: Option<Vec<u8>> = tx.query_row("SELECT q.payload FROM async_questions q JOIN runs r ON r.id=q.run_id WHERE q.id=?1 AND q.session_id=?2 AND q.recipient=?3 AND r.conversation_id=?4 AND NOT EXISTS(SELECT 1 FROM run_controls WHERE run_id=r.id)", rusqlite::params![id.to_string(),session.as_str(),recipient,conversation.as_str()], |r|r.get(0)).optional()?;
            let Some(payload) = payload else {return Ok(None)};
            let pending: PendingQuestion = serde_json::from_slice(&payload)?;
            let saved = super::sqlite::load(&tx,session.as_str())?.context("Question session missing")?;
            if pending.generation != saved.generation() {return Ok(None)}
            let resolved = pending.question.resolve(answer)?;
            let mut message = IncomingMessage::new(InterfaceId(if recipient == "local_tui" {"cli"} else {"web"}.into()), session.as_str(), String::new());
            message.from_tui = matches!(recipient.as_str(), "local_tui" | "remote_tui");
            message.tui_directory = saved.tui_directory.clone().filter(|_| message.from_tui);
            let message = enqueue_async_answer(&tx, &conversation, session.as_str(), pending, resolved, message, isolated)?;
            tx.commit()?;
            Ok(Some(message))
        }).await
    }
}

fn enqueue_async_answer(
    tx: &rusqlite::Transaction<'_>,
    conversation: &SessionId,
    session: &str,
    pending: PendingQuestion,
    resolved: serde_json::Value,
    mut message: IncomingMessage,
    isolated: bool,
) -> anyhow::Result<IncomingMessage> {
    use crate::agent::inbox::{BusyMode, SubmissionRequest, admit_submission};
    let id = pending.id;
    message.text = format!(
        "{}{}",
        crate::agent::tools::ask_user::ASYNC_ANSWER_PREFIX,
        serde_json::json!({"question_id":id,"question":pending.question.prompt,"answer":resolved})
    );
    message.request_id = id.to_string();
    message.async_answer_generation = Some(pending.generation);
    let mut request = SubmissionRequest::new(conversation, message.clone(), BusyMode::Steer);
    request.isolated = isolated;
    admit_submission(tx, request.clone(), request.hash()?, Some(session))?;
    if pending.recipient == "web" && tx.table_exists(None, "horizon_requests")? {
        let message_id = uuid::Uuid::new_v4().to_string();
        let inserted=tx.execute("INSERT INTO horizon_requests(request_id,session_id,input,message_id,outcome_id)
            SELECT ?1,q.session_id,json_set(?2,'$.telegram',(
                SELECT json_extract(h.input,'$.telegram') FROM submissions s JOIN horizon_requests h
                ON h.request_id=s.request_id AND h.session_id=q.session_id WHERE s.run_id=q.run_id
                AND s.conversation_id=q.session_id ORDER BY s.sequence LIMIT 1)),?3,?4 FROM async_questions q
            WHERE q.id=?1 AND q.session_id=?5 AND EXISTS(
                SELECT 1 FROM submissions b JOIN horizon_requests m ON m.request_id=b.request_id
                WHERE b.run_id=q.run_id AND b.conversation_id=q.session_id AND m.session_id=q.session_id)",
            rusqlite::params![id.to_string(),resolved.to_string(),message_id,uuid::Uuid::new_v4().to_string(),session])?;
        if inserted == 1 {
            tx.execute("INSERT INTO horizon_events(timeline_id,id,thread_id,kind,body)
                SELECT timeline_id,?1,nullif(target,''),'user',?2 FROM horizon_routes WHERE session_id=?3",
                rusqlite::params![message_id,resolved["text"].as_str().context("Missing answer text")?,session])?;
        }
    }
    tx.execute("DELETE FROM async_questions WHERE id=?1", [id.to_string()])?;
    tx.execute(
        "UPDATE schema_meta SET value=CAST(value AS INTEGER)+1 WHERE key='run_view_revision'",
        [],
    )?;
    Ok(message)
}
