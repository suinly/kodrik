//! Kodrik services bound to the current durable run, not part of checkpoint persistence.
use super::{Checkpoint, RunPhase, Session, SqliteSessionStore, ToolExecution};
use crate::agent::{
    AgentEvent, inbox::SubmissionRecord, llm::charge::Charge, message::Message, run_view,
    session::MAX_ASYNC_QUESTIONS, tools::telegram_reply::REPLY_CONTEXT,
};
use tokio::sync::mpsc;

impl Checkpoint {
    pub(crate) async fn pending_inputs(&self) -> anyhow::Result<Vec<SubmissionRecord>> {
        self.store.steering(&self.record).await
    }

    // Async answers stay queued but do not invalidate an in-flight generation.
    pub(crate) async fn has_interrupting_input(&self) -> anyhow::Result<bool> {
        Ok(self
            .pending_inputs()
            .await?
            .iter()
            .any(|input| input.request.message.async_answer_generation.is_none()))
    }

    pub(crate) async fn interrupted_intent(&self, call: &str) -> anyhow::Result<ToolExecution> {
        self.store
            .tool_execution(&self.record.id, call)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Missing interrupted tool intent"))
    }

    pub(crate) async fn handoff_title(&self, session: &Session, creating: bool) -> Option<String> {
        if creating {
            None
        } else {
            Some(self.store.session_title(session).await)
        }
    }

    pub(crate) async fn persisted_model(
        &self,
        session: &Session,
    ) -> anyhow::Result<Option<String>> {
        self.store.session_model(session.id()).await
    }

    pub(crate) fn charge_for(&self, session: &Session, kind: &'static str) -> Charge {
        Charge::new(&self.store, session, Some(&self.record.id), kind)
    }

    pub(crate) async fn persist_draft(&mut self, session: &Session) -> anyhow::Result<()> {
        if self.store.is_draft(session.id().as_str()).await? {
            self.save(session, RunPhase::NeedModel, None).await?;
        }
        Ok(())
    }

    pub(crate) async fn begin_model_attempt(
        &mut self,
        session: &mut Session,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.record
                .model_limit
                .is_none_or(|limit| self.record.model_attempts < limit),
            "Wakeup request budget exhausted"
        );
        let evidence = self.store.remote_reconciliation(session).await?;
        session.record_remote_reconciliation(evidence);
        self.record.model_attempts += 1;
        self.save(session, RunPhase::NeedModel, None).await
    }

    pub(crate) async fn questions_full(
        &self,
        session: &Session,
        recipient: &str,
    ) -> anyhow::Result<bool> {
        Ok(self.store.async_questions(session, recipient).await?.len() >= MAX_ASYNC_QUESTIONS)
    }

    pub(crate) async fn hold_final_delivery(&self) -> anyhow::Result<()> {
        if let Ok(reply) = REPLY_CONTEXT.try_with(Clone::clone) {
            reply
                .hold_final_delivery(&self.store, &self.record.id)
                .await?;
        }
        Ok(())
    }

    pub(crate) fn delivery_context(&self) -> (SqliteSessionStore, String, String) {
        (
            self.store.clone(),
            self.record.id.clone(),
            self.record.conversation_id.clone(),
        )
    }

    pub(crate) async fn clear_live(&self) -> anyhow::Result<()> {
        self.store.clear_live(&self.record.id).await
    }

    pub(crate) async fn horizon_cues(&self) -> anyhow::Result<bool> {
        if !self.record.web_chat {
            return Ok(false);
        }
        let id = self.record.id.clone();
        self.store.with_connection(move |db| {
            if !db.table_exists(None, "horizon_requests")? { return Ok(false); }
            Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM submissions b JOIN horizon_requests h ON h.request_id=b.request_id AND h.session_id=b.session_id WHERE b.run_id=?1)", [id], |r|r.get(0))?)
        }).await
    }

    pub(crate) fn collect_generation<F, U>(
        &self,
        progress: Option<&mpsc::Sender<AgentEvent>>,
        events: mpsc::Receiver<AgentEvent>,
        cues: bool,
        work: F,
    ) -> impl Future<Output = anyhow::Result<(Vec<Message>, U)>>
    where
        F: Future<Output = anyhow::Result<(Vec<Message>, U)>>,
    {
        run_view::collect_generation(&self.store, &self.record, progress, events, cues, work)
    }
}
