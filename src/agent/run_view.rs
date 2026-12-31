// Read-only run and conversation snapshots; standalone run observers are also available.
#![allow(dead_code)]
mod emotion;
use super::{
    message::Message,
    run_state::{Checkpoint, RunPhase, RunRecord},
    session::{Session, SqliteSessionStore},
    tools::{
        TaskPlan,
        exec_command::{LIVE_OUTPUT, LiveCapture, LiveOutput},
    },
};
use anyhow::{Context, ensure};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) enum PartialStatus {
    Active,
    Ready,
    Interrupted,
    Committed,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Partial {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emotion: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emotions: Vec<(usize, String)>,
    pub attempt: u64,
    pub text: String,
    pub status: PartialStatus,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub preview: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Live {
    pub current: Option<Partial>,
    pub interrupted: Option<Partial>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_output: Option<ToolPreview>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ToolPreview {
    pub call_id: String,
    pub output: LiveOutput,
}
pub(crate) struct RunView {
    pub remote_operations: Vec<serde_json::Value>,
    pub revision: i64,
    pub run: RunRecord,
    pub session: Session,
    pub live: Live,
    pub plan: Option<TaskPlan>,
    pub queued: Vec<serde_json::Value>,
    pub deliveries: Vec<serde_json::Value>,
    pub compaction: Option<serde_json::Value>,
}

pub(crate) fn migrate(db: &Connection) -> anyhow::Result<()> {
    db.execute_batch("ALTER TABLE runs ADD COLUMN live BLOB; INSERT INTO schema_meta VALUES('run_view_revision','0');")?;
    for table in [
        "runs",
        "sessions",
        "submissions",
        "deliveries",
        "run_controls",
        "inbox_controls",
    ] {
        for action in ["INSERT", "UPDATE", "DELETE"] {
            db.execute_batch(&format!("CREATE TRIGGER view_{table}_{action} AFTER {action} ON {table} BEGIN UPDATE schema_meta SET value=CAST(value AS INTEGER)+1 WHERE key='run_view_revision'; END;"))?;
        }
    }
    db.pragma_update(None, "user_version", 5)?;
    Ok(())
}
pub(crate) fn checkpoint_live(
    db: &Connection,
    run: &RunRecord,
    history_advanced: bool,
    interrupted_attempt: bool,
) -> anyhow::Result<()> {
    let bytes: Option<Vec<u8>> =
        db.query_row("SELECT live FROM runs WHERE id=?1", [&run.id], |r| r.get(0))?;
    let Some(bytes) = bytes else {
        return Ok(());
    };
    let mut live: Live = serde_json::from_slice(&bytes)?;
    let mut changed = false;
    if live.tool_output.as_ref().is_some_and(|preview| {
        interrupted_attempt || !run.attempt_active
            || !matches!(&run.phase, RunPhase::ExecutingTool { call_id, .. } if call_id == &preview.call_id)
    }) {
        live.tool_output = None;
        changed = true;
    }
    if let Some(current) = live.current.as_mut()
        && current.status != PartialStatus::Committed
    {
        use super::run_state::RunPhase;
        let next = if interrupted_attempt
            || current.attempt != run.model_attempts
            || matches!(
                run.phase,
                RunPhase::Cancelled
                    | RunPhase::Failed { .. }
                    | RunPhase::Parked { .. }
                    | RunPhase::EnvironmentPaused { .. }
            ) {
            PartialStatus::Interrupted
        } else if history_advanced && current.status == PartialStatus::Ready {
            PartialStatus::Committed
        } else {
            current.status.clone()
        };
        if current.status != next {
            current.status = next;
            changed = true;
        }
    }
    if changed {
        db.execute(
            "UPDATE runs SET live=?2 WHERE id=?1",
            params![run.id, serde_json::to_vec(&live)?],
        )?;
    }
    Ok(())
}

pub(crate) struct ConversationView {
    pub local_questions: Vec<super::tools::ask_user::VisibleQuestion>,
    pub web_questions: Vec<super::tools::ask_user::VisibleQuestion>,
    pub remote_questions: Vec<super::tools::ask_user::VisibleQuestion>,
    pub revision: i64,
    pub session: Session,
    pub run: Option<RunView>,
    pub busy: bool,
    pub blocked_reason: Option<String>,
    pub queued: Vec<serde_json::Value>,
    pub command_audit_mode: super::command_audit::CommandAuditMode,
    pub command_audit_changes: Vec<serde_json::Value>,
}

pub(crate) const LATEST_RUN_SQL: &str =
    "SELECT id FROM runs WHERE session_id=?1 ORDER BY terminal,rowid DESC LIMIT 1";

// Sorting the small queue is cheaper than scanning all historical submissions in rowid order.
const QUEUED_PAYLOADS_SQL: &str =
    "SELECT s.payload FROM submissions s INDEXED BY web_sidebar_queued
    LEFT JOIN active_sessions a ON a.conversation_id=s.conversation_id
    WHERE s.status='Queued' AND coalesce(s.session_id,a.session_id,s.conversation_id)=?1
    ORDER BY s.rowid";

fn is_queued_wakeup(value: &serde_json::Value) -> bool {
    let message = &value["request"]["message"];
    message["source"]["interface"] == "internal" && message["source"]["conversation_id"] == "wakeup"
}

fn read_run_view(tx: &Connection, id: &str) -> anyhow::Result<RunView> {
    let (payload,history,live):(Vec<u8>,Vec<u8>,Option<Vec<u8>>)=tx.query_row("SELECT r.payload,s.payload,r.live FROM runs r JOIN sessions s ON s.id=r.session_id WHERE r.id=?1",[&id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).context("Run not found in selected store")?;
    let mut run: RunRecord = serde_json::from_slice(&payload)?;
    let mut session: Session = serde_json::from_slice(&history)?;
    ensure!(
        run.id == id && run.schema_version == 1 && run.session_id == session.id().as_str(),
        "Unsupported or invalid run view checkpoint"
    );
    if let Some(len) = run.history_len {
        session.truncate_view(len)?;
    }
    run.cancel_requested |= tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM run_controls WHERE run_id=?1)",
        [&id],
        |r| r.get::<_, bool>(0),
    )?;
    let revision = tx.query_row(
        "SELECT CAST(value AS INTEGER) FROM schema_meta WHERE key='run_view_revision'",
        [],
        |r| r.get(0),
    )?;
    let mut live: Live = live
        .map(|bytes| serde_json::from_slice(&bytes))
        .transpose()?
        .unwrap_or_default();
    if let Some(current) = live.current.as_mut()
        && matches!(current.status, PartialStatus::Active | PartialStatus::Ready)
        && (!run.attempt_active || current.attempt != run.model_attempts)
    {
        current.status = PartialStatus::Interrupted;
    }
    let plan = TaskPlan::from_history(session.messages());
    let mut queued = vec![];
    let mut stmt = tx.prepare(QUEUED_PAYLOADS_SQL)?;
    for bytes in stmt.query_map([&run.session_id], |r| r.get::<_, Vec<u8>>(0))? {
        let value: serde_json::Value = serde_json::from_slice(&bytes?)?;
        if is_queued_wakeup(&value) {
            continue;
        }
        queued.push(serde_json::json!({"id":value["id"],"browser_context":value["request"]["message"]["browser_context"],"sequence":value["sequence"],"text":value["request"]["message"]["text"],"mode":value["request"]["mode"],"webhook":value["request"]["message"]["source"]["interface"]=="webhook"}));
    }
    drop(stmt);
    let mut deliveries = vec![];
    let mut stmt = tx.prepare("SELECT payload FROM deliveries WHERE run_id=?1 ORDER BY rowid")?;
    for bytes in stmt.query_map([&id], |r| r.get::<_, Vec<u8>>(0))? {
        let value: serde_json::Value = serde_json::from_slice(&bytes?)?;
        deliveries.push(serde_json::json!({"id":value["id"],"status":value["status"],"message_id":value["message_id"]}));
    }
    drop(stmt);
    let compaction = super::compact::view(tx, session.id().as_str())?;
    let remote_operations = crate::remote::store::reconciliation(tx, session.id().as_str())?;
    Ok(RunView {
        remote_operations,
        compaction,
        revision,
        run,
        session,
        live,
        plan,
        queued,
        deliveries,
    })
}
impl SqliteSessionStore {
    pub(crate) async fn view_revision(&self) -> anyhow::Result<i64> {
        self.with_connection(|db| {
            Ok(db.query_row(
                "SELECT CAST(value AS INTEGER) FROM schema_meta WHERE key='run_view_revision'",
                [],
                |r| r.get(0),
            )?)
        })
        .await
    }
    pub(crate) async fn conversation_view(&self, id: &str) -> anyhow::Result<ConversationView> {
        let id = id.to_owned();
        self.with_connection(move |db| {
            use rusqlite::OptionalExtension;
            let tx=db.transaction()?;
            let revision=tx.query_row("SELECT CAST(value AS INTEGER) FROM schema_meta WHERE key='run_view_revision'",[],|r|r.get(0))?;
            let visible:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1) OR EXISTS(SELECT 1 FROM active_sessions WHERE conversation_id=?1 AND session_id=?1)",[&id],|r|r.get(0))?;
            ensure!(visible,"Conversation not found");
            let session:Session=if let Some(session)=Self::load_history(&tx,&id)? {
                session
            } else {
                let draft:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM active_sessions WHERE conversation_id=?1 AND session_id=?1)",[&id],|r|r.get(0))?;
                ensure!(draft,"Conversation not found");
                Session::new(super::session::SessionId::new(&id))
            };
            let run_id:Option<String>=tx.query_row(LATEST_RUN_SQL,[&id],|r|r.get(0)).optional()?;
            let run=run_id.map(|id|read_run_view(&tx,&id)).transpose()?;
            let busy=tx.query_row("SELECT EXISTS(SELECT 1 FROM runs WHERE session_id=?1 AND terminal=0) OR EXISTS(SELECT 1 FROM submissions s LEFT JOIN active_sessions a ON a.conversation_id=s.conversation_id WHERE s.status='Queued' AND coalesce(s.session_id,a.session_id,s.conversation_id)=?1 AND NOT EXISTS(SELECT 1 FROM inbox_controls c WHERE c.conversation_id=s.conversation_id))",[&id],|r|r.get(0))?;
            let blocked_reason=tx.query_row("SELECT c.reason FROM inbox_controls c LEFT JOIN active_sessions a ON a.conversation_id=c.conversation_id WHERE coalesce(a.session_id,c.conversation_id)=?1 OR EXISTS(SELECT 1 FROM submissions s WHERE s.conversation_id=c.conversation_id AND s.status='Queued' AND s.session_id=?1) ORDER BY c.rowid DESC LIMIT 1",[&id],|r|r.get(0)).optional()?;
            let mut stmt=tx.prepare(QUEUED_PAYLOADS_SQL)?;
            let mut queued=vec![];
            for bytes in stmt.query_map([&id],|r|r.get::<_,Vec<u8>>(0))? {
                let value:serde_json::Value=serde_json::from_slice(&bytes?)?;
                if is_queued_wakeup(&value) {
                    continue;
                }
                let message=&value["request"]["message"];
                let files:Vec<_>=message["files"].as_array().into_iter().flatten().filter_map(|file|file["filename"].as_str()).collect();
                let photos=message["images"].as_array().map_or(0,Vec::len);
                queued.push(serde_json::json!({"id":value["id"],"text":message["text"],"browser_context":message["browser_context"],"files":files,"photos":photos,"webhook":message["source"]["interface"]=="webhook"}));
            }
            let command_audit_mode = super::command_audit::audit_mode(&tx, &id)?;
            let command_audit_changes = super::command_audit::mode_changes(&tx, &session)?;
            let local_questions=super::session::read_async_questions(&tx,&session,"local_tui")?;
            let remote_questions=super::session::read_async_questions(&tx,&session,"remote_tui")?;
            let web_questions=super::session::read_async_questions(&tx,&session,"web")?;
            Ok(ConversationView{revision,session,run,busy,blocked_reason,queued,command_audit_mode,command_audit_changes,local_questions,remote_questions,web_questions})
        }).await
    }
    pub(crate) async fn save_live(
        &self,
        id: &str,
        attempt: u64,
        text: String,
        status: PartialStatus,
    ) -> anyhow::Result<()> {
        self.save_preview(
            id,
            Partial {
                attempt,
                text,
                status,
                preview: String::new(),
                emotion: None,
                emotions: Vec::new(),
            },
        )
        .await
    }
    pub(crate) async fn save_preview(&self, id: &str, current: Partial) -> anyhow::Result<()> {
        let attempt = current.attempt;
        let id = id.to_owned();
        self.with_connection(move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let (payload, live): (Vec<u8>, Option<Vec<u8>>) =
                tx.query_row("SELECT payload,live FROM runs WHERE id=?1", [&id], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
            let run: RunRecord = serde_json::from_slice(&payload)?;
            ensure!(
                run.schema_version == 1
                    && run.id == id
                    && run.model_attempts == attempt
                    && !run.phase.terminal(),
                "Stale live attempt"
            );
            let mut live: Live = live
                .map(|bytes| serde_json::from_slice(&bytes))
                .transpose()?
                .unwrap_or_default();
            if let Some(mut old) = live.current.take()
                && old.attempt != attempt
                && old.status != PartialStatus::Committed
                && !old.text.is_empty()
            {
                old.status = PartialStatus::Interrupted;
                live.interrupted = Some(old);
            }
            live.current = Some(current);
            tx.execute(
                "UPDATE runs SET live=?2 WHERE id=?1",
                params![id, serde_json::to_vec(&live)?],
            )?;
            tx.commit()?;
            Ok(())
        })
        .await
    }
    pub(super) async fn clear_live(&self, id: &str) -> anyhow::Result<()> {
        let id = id.to_owned();
        self.with_connection(move |db| {
            db.execute("UPDATE runs SET live=NULL WHERE id=?1", [&id])?;
            Ok(())
        })
        .await
    }
    async fn save_tool_preview(&self, id: &str, preview: ToolPreview) -> anyhow::Result<()> {
        let id = id.to_owned();
        self.with_connection(move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let (payload, live): (Vec<u8>, Option<Vec<u8>>) = tx.query_row(
                "SELECT payload,live FROM runs WHERE id=?1", [&id], |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let run: RunRecord = serde_json::from_slice(&payload)?;
            if !run.attempt_active || !matches!(&run.phase, RunPhase::ExecutingTool { call_id, .. } if call_id == &preview.call_id) {
                return Ok(());
            }
            let mut live: Live = live.map(|bytes| serde_json::from_slice(&bytes)).transpose()?.unwrap_or_default();
            live.tool_output = Some(preview);
            tx.execute("UPDATE runs SET live=?2 WHERE id=?1", params![id, serde_json::to_vec(&live)?])?;
            tx.commit()?;
            Ok(())
        }).await
    }
    pub(crate) async fn run_view(&self, id: &str) -> anyhow::Result<RunView> {
        let id = id.to_owned();
        self.with_connection(move |db| {
            // All components and the revision share one SQLite read snapshot.
            let tx = db.transaction()?;
            read_run_view(&tx, &id)
        })
        .await
    }
    pub(crate) async fn subscribe_run(&self, id: &str) -> anyhow::Result<RunObserver> {
        let initial = self.run_view(id).await?;
        Ok(RunObserver {
            store: self.clone(),
            id: id.into(),
            initial: Some(initial),
            revision: None,
        })
    }
}
// Latest-only snapshots bound observer backlog to one frame (below the 100-frame cap).
// Polling the durable revision also observes other processes, with no subscribe race.
pub(crate) struct RunObserver {
    store: SqliteSessionStore,
    id: String,
    initial: Option<RunView>,
    revision: Option<i64>,
}
impl RunObserver {
    pub(crate) async fn next(&mut self) -> anyhow::Result<RunView> {
        if let Some(initial) = self.initial.take() {
            self.revision = Some(initial.revision);
            return Ok(initial);
        }
        loop {
            let revision = self.store.view_revision().await?;
            if self.revision.is_none_or(|last| revision > last) {
                let view = self.store.run_view(&self.id).await?;
                self.revision = Some(view.revision);
                return Ok(view);
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }
}
impl super::AgentRunner {
    pub(crate) async fn run_view(&self, id: &str) -> anyhow::Result<RunView> {
        self.sessions
            .runtime_store()
            .context("Run view requires SQLite")?
            .run_view(id)
            .await
    }
    pub(crate) async fn subscribe_run(&self, id: &str) -> anyhow::Result<RunObserver> {
        self.sessions
            .runtime_store()
            .context("Run view requires SQLite")?
            .subscribe_run(id)
            .await
    }
}

pub(super) async fn collect_tool_output<T>(
    checkpoint: Option<&Checkpoint>,
    progress: Option<&tokio::sync::mpsc::Sender<super::AgentEvent>>,
    call_id: &str,
    work: impl std::future::Future<Output = T>,
) -> T {
    if checkpoint.is_none() && progress.is_none() {
        return work.await;
    }
    let capture = LiveCapture::default();
    let work = LIVE_OUTPUT.scope(capture.clone(), work);
    tokio::pin!(work);
    let interval = std::time::Duration::from_millis(200);
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let (updates, mut previews) = tokio::sync::watch::channel(None::<LiveOutput>);
    let persist = async {
        let Some(cp) = checkpoint else { return };
        while previews.changed().await.is_ok() {
            loop {
                let output = previews.borrow_and_update().clone();
                let Some(output) = output else { break };
                match cp
                    .store
                    .save_tool_preview(
                        &cp.record.id,
                        ToolPreview {
                            call_id: call_id.into(),
                            output,
                        },
                    )
                    .await
                {
                    Ok(()) => break,
                    Err(error) => log::debug!("Could not update command preview: {error:#}"),
                }
                tokio::time::sleep(interval).await;
            }
        }
    };
    tokio::pin!(persist);
    let mut pending = None;
    loop {
        tokio::select! {
            result = &mut work => return result,
            _ = &mut persist, if checkpoint.is_some() => unreachable!("preview sender is still open"),
            _ = tick.tick() => {
                if let Some(output) = capture.snapshot() {
                    updates.send_replace(Some(output.clone()));
                    pending = Some(output);
                }
                if let Some(tx) = progress
                    && pending.is_some()
                    && let Ok(event) = tx.try_reserve()
                {
                    event.send(super::AgentEvent::ToolOutput { call_id: call_id.into(), output: pending.take().unwrap() });
                }
            }
        }
    }
}

type Channel = tokio::sync::watch::Sender<Option<(String, Partial)>>;

// One latest value per active session; neither subscribers nor generations
// need to be created first. SQLite remains the reconnect fallback.
#[derive(Default)]
pub(crate) struct Previews(
    std::sync::Mutex<std::collections::HashMap<String, std::sync::Weak<Channel>>>,
);
impl Previews {
    pub(crate) fn channel(&self, session: &str) -> std::sync::Arc<Channel> {
        let mut channels = self.0.lock().unwrap();
        channels.retain(|_, c| c.strong_count() > 0);
        if let Some(channel) = channels.get(session).and_then(|c| c.upgrade()) {
            return channel;
        }
        let channel = std::sync::Arc::new(tokio::sync::watch::channel(None).0);
        channels.insert(session.to_owned(), std::sync::Arc::downgrade(&channel));
        channel
    }
}

pub(super) async fn collect_generation<F, U>(
    store: &SqliteSessionStore,
    run: &RunRecord,
    progress: Option<&tokio::sync::mpsc::Sender<super::AgentEvent>>,
    mut events: tokio::sync::mpsc::Receiver<super::AgentEvent>,
    cues: bool,
    work: F,
) -> anyhow::Result<(Vec<Message>, U)>
where
    F: std::future::Future<Output = anyhow::Result<(Vec<Message>, U)>>,
{
    store
        .save_live(
            &run.id,
            run.model_attempts,
            String::new(),
            PartialStatus::Active,
        )
        .await?;
    let channel = cues.then(|| store.previews.channel(&run.session_id));
    if let Some(ch) = &channel {
        ch.send_replace(None);
    }
    let mut parser = cues.then(emotion::Cues::default);
    let mut text = String::new();
    let mut pending = String::new();
    let mut preview = String::new();
    let mut changed = false;
    let mut tick = tokio::time::interval_at(
        tokio::time::Instant::now() + std::time::Duration::from_millis(250),
        std::time::Duration::from_millis(250),
    );
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tokio::pin!(work);
    let mut result = loop {
        tokio::select! {
            result=&mut work=>break result,
            Some(event)=events.recv()=>{
                changed |= event.update_preview(&mut preview);
                let before=text.len();
                collect_event(event,&mut parser,&mut text,&mut pending,progress);
                if let Some(ch)=&channel && text.len()!=before {
                    ch.send_replace(Some((run.id.clone(), Partial {
                        attempt: run.model_attempts, text:text.clone(), status:PartialStatus::Active,
                        preview:String::new(), emotions:parser.as_ref().map(|p|p.changes.clone()).unwrap_or_default(),
                        emotion:parser.as_ref().and_then(|p|p.emotion.clone()),
                    })));
                }
            },
            _=tick.tick()=>if changed || !pending.is_empty() {
                changed=false;
                store.save_preview(&run.id, Partial {
                    attempt: run.model_attempts, text:text.clone(), status:PartialStatus::Active,
                    preview:preview.clone(), emotions:parser.as_ref().map(|p|p.changes.clone()).unwrap_or_default(),
                        emotion:parser.as_ref().and_then(|p|p.emotion.clone()),
                }).await?;
                if pending.is_empty(){continue;}
                if let Some(tx)=progress {let _=tx.try_send(super::AgentEvent::TextDelta(std::mem::take(&mut pending)));}else{pending.clear();}
            },
        }
    };
    while let Ok(event) = events.try_recv() {
        collect_event(event, &mut parser, &mut text, &mut pending, progress);
    }
    let mut emotions = Vec::new();
    let emotion = parser.as_ref().and_then(|p| p.emotion.clone());
    if let Some(mut parser) = parser {
        emotions = std::mem::take(&mut parser.changes);
        let tail = parser.finish();
        text.push_str(&tail);
        pending.push_str(&tail);
        if let Ok((messages, _)) = &mut result {
            for message in messages {
                if let Message::Assistant(a) = message {
                    if a.is_intermediate() {
                        let mut cues = emotion::Cues::default();
                        a.content = cues.push(&a.content) + &cues.finish();
                    } else {
                        (a.content, emotions) = emotion::Cues::clean(&a.content);
                    }
                }
            }
        }
    }
    if result
        .as_ref()
        .is_err_and(|error| error.is::<super::core::GenerationSuperseded>())
    {
        store.clear_live(&run.id).await?;
        return result;
    }
    store
        .save_preview(
            &run.id,
            Partial {
                attempt: run.model_attempts,
                text,
                status: if result.is_ok() {
                    PartialStatus::Ready
                } else {
                    PartialStatus::Interrupted
                },
                preview: String::new(),
                emotion,
                emotions,
            },
        )
        .await?;
    if let Some(ch) = channel {
        ch.send_replace(None);
    }
    if !pending.is_empty()
        && let Some(tx) = progress
    {
        let _ = tx.try_send(super::AgentEvent::TextDelta(pending));
    }
    result
}
fn collect_event(
    event: super::AgentEvent,
    parser: &mut Option<emotion::Cues>,
    text: &mut String,
    pending: &mut String,
    progress: Option<&tokio::sync::mpsc::Sender<super::AgentEvent>>,
) {
    match event {
        super::AgentEvent::TextDelta(delta) => {
            let delta = if let Some(p) = parser {
                p.push(&delta)
            } else {
                delta
            };
            text.push_str(&delta);
            pending.push_str(&delta);
        }
        event => {
            if let Some(tx) = progress {
                let _ = tx.try_send(event);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{
        UserMessage,
        message::Message,
        run_state::{Checkpoint, RunPhase},
        session::{Session, SessionId, SqliteSessionStore},
    };

    #[cfg(unix)]
    #[tokio::test]
    async fn command_preview_is_visible_before_exit_and_replaced_by_final_result()
    -> anyhow::Result<()> {
        use crate::agent::{
            message::{ToolCall, ToolResult},
            run_state::ToolExecution,
            tools::{ReplayPolicy, exec_command},
        };
        let dir = tempfile::tempdir()?;
        let store = SqliteSessionStore::open_async(dir.path().into()).await?;
        let mut session = Session::new(SessionId::new("command-preview"));
        let mut cp = Checkpoint::new(&store, session.id(), &session);
        let call = ToolCall {
            call_id: "command".into(),
            name: "exec_command".into(),
            arguments: serde_json::json!({"cmd":"printf first; printf warning >&2; while [ ! -f release ]; do sleep 0.05; done; printf last", "workdir":dir.path(), "timeout_ms":10000}),
        };
        session.push(Message::ToolCall(call.clone()));
        cp.record.pending_calls = vec![call.clone()];
        cp.save(
            &session,
            RunPhase::ExecutingTool {
                call_id: call.call_id.clone(),
                replay: ReplayPolicy::Never,
            },
            Some(ToolExecution {
                call: call.clone(),
                replay: ReplayPolicy::Never,
                result: None,
            }),
        )
        .await?;
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let output = {
            let work = collect_tool_output(
                Some(&cp),
                Some(&tx),
                &call.call_id,
                exec_command::execute(call.arguments.clone(), None),
            );
            tokio::pin!(work);
            let expected = LiveOutput {
                stdout: "first".into(),
                stderr: "warning".into(),
            };
            let preview = async {
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    while let Some(super::super::AgentEvent::ToolOutput { call_id, output }) =
                        rx.recv().await
                    {
                        assert_eq!(call_id, call.call_id);
                        if output == expected {
                            return;
                        }
                    }
                    panic!("preview channel closed");
                })
                .await
                .unwrap();
                while store
                    .run_view(&cp.record.id)
                    .await
                    .unwrap()
                    .live
                    .tool_output
                    .as_ref()
                    .map(|p| &p.output)
                    != Some(&expected)
                {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            };
            tokio::select! {
                biased;
                result = &mut work => panic!("command exited before preview: {result:?}"),
                _ = preview => {}
            }
            assert_eq!(
                store
                    .run_view(&cp.record.id)
                    .await?
                    .session
                    .messages()
                    .len(),
                1
            );
            std::fs::write(dir.path().join("release"), b"")?;
            work.await?
        };
        assert_eq!(output.output["stdout"], "firstlast");
        session.push(Message::ToolResult(ToolResult {
            call_id: call.call_id.clone(),
            content: output.clone(),
        }));
        cp.record.pending_calls.clear();
        cp.save(
            &session,
            RunPhase::NeedModel,
            Some(ToolExecution {
                call,
                replay: ReplayPolicy::Never,
                result: Some(output),
            }),
        )
        .await?;
        let view = store.run_view(&cp.record.id).await?;
        assert!(view.live.tool_output.is_none());
        assert_eq!(view.session.messages().len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn snapshots_read_only_queued_submissions_in_rowid_order() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = SqliteSessionStore::open_async(dir.path().into()).await?;
        store.with_connection(|db| {
            db.execute_batch(
                "INSERT INTO active_sessions VALUES ('fallback','target');
                 WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<4096)
                 INSERT INTO submissions(id,conversation_id,request_id,payload_hash,sequence,payload,status)
                     SELECT 'done-'||x,'historical',x,'',x,zeroblob(4096),'Done' FROM n;
                 INSERT INTO submissions(id,conversation_id,request_id,payload_hash,sequence,payload,status,session_id) VALUES
                     ('a','z','a','',1,'first','Queued','target'),
                     ('b','fallback','b','',1,'second','Queued',NULL),
                     ('c','target','c','',1,'third','Queued',NULL),
                     ('d','target','d','',2,'other','Queued','other');",
            )?;
            let mut stmt = db.prepare(QUEUED_PAYLOADS_SQL)?;
            let rows = stmt.query_map(["target"], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            assert_eq!(rows, ["first", "second", "third"]);
            let steps = stmt.get_status(rusqlite::StatementStatus::VmStep);
            assert!(steps < 500, "queue looked through historical submissions: {steps} VM steps");
            Ok(())
        }).await
    }

    #[tokio::test]
    async fn completed_plan_clears_on_new_user_message_and_stays_cleared_after_reopen() {
        use crate::agent::message::{ToolCall, ToolResult};
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open_async(dir.path().into())
            .await
            .unwrap();
        for status in ["pending", "in_progress", "completed"] {
            let mut session = Session::new(SessionId::new(status));
            let mut cp = Checkpoint::new(&store, session.id(), &session);
            session.push(Message::ToolCall(ToolCall {
                call_id: "plan".into(),
                name: "update_plan".into(),
                arguments: serde_json::json!({"plan":[{"step":"Inspect","status":status}]}),
            }));
            session.push(Message::ToolResult(ToolResult {
                call_id: "plan".into(),
                content: serde_json::json!("Plan updated").into(),
            }));
            cp.save(&session, RunPhase::NeedModel, None).await.unwrap();
            assert!(store.run_view(&cp.record.id).await.unwrap().plan.is_some());
            session.push(Message::User(UserMessage {
                browser_client_id: None,
                browser_context: None,
                content: "Next request".into(),
                files: vec![],
                images: vec![],
            }));
            cp.save(&session, RunPhase::NeedModel, None).await.unwrap();
            let reopened = SqliteSessionStore::open_async(dir.path().into())
                .await
                .unwrap();
            assert_eq!(
                reopened
                    .run_view(&cp.record.id)
                    .await
                    .unwrap()
                    .plan
                    .is_none(),
                status == "completed",
                "{status}"
            );
        }
    }

    #[tokio::test]
    async fn draft_view_projects_the_first_queued_message_without_saving_history() {
        use crate::agent::inbox::{BusyMode, SubmissionRequest};
        use crate::agent::session::SessionStore;
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open_async(dir.path().into())
            .await
            .unwrap();
        let draft = SessionId::new("draft");
        store
            .with_connection(|db| {
                db.execute("INSERT INTO active_sessions VALUES('draft','draft')", [])?;
                Ok(())
            })
            .await
            .unwrap();
        let view = store.conversation_view("draft").await.unwrap();
        assert!(!view.busy);
        assert!(view.session.messages().is_empty());
        let message = crate::gateway::IncomingMessage::new(
            crate::gateway::InterfaceId("web".into()),
            "draft",
            "first message",
        );
        store
            .submit(SubmissionRequest::new(&draft, message, BusyMode::FollowUp))
            .await
            .unwrap();
        let view = store.conversation_view("draft").await.unwrap();
        assert!(view.busy);
        assert_eq!(view.queued[0]["text"], "first message");
        assert!(store.list().await.unwrap().is_empty());
        assert!(store.conversation_view("unknown").await.is_err());
    }

    #[tokio::test]
    async fn conversation_view_projects_shared_session_run_across_transports() {
        use crate::agent::session::SessionStore;
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open_async(dir.path().into())
            .await
            .unwrap();
        let mut session = Session::new(SessionId::new(uuid::Uuid::new_v4().to_string()));
        session.push(Message::User(UserMessage {
            browser_client_id: None,
            browser_context: None,
            content: "Telegram question".into(),
            files: vec![],
            images: vec![],
        }));
        let channel = SessionId::new("telegram:bot:42");
        store.save(&session).await.unwrap();
        store.select(&channel, session.id()).await.unwrap();
        let mut cp = Checkpoint::new(&store, &channel, &session);
        cp.record.model_attempts = 1;
        cp.save(&session, RunPhase::NeedModel, None).await.unwrap();
        store
            .save_live(&cp.record.id, 1, "progress".into(), PartialStatus::Active)
            .await
            .unwrap();
        let running = store
            .conversation_view(session.id().as_str())
            .await
            .unwrap();
        assert!(running.busy);
        assert_eq!(running.run.as_ref().unwrap().run.id, cp.record.id);
        assert_eq!(running.run.unwrap().live.current.unwrap().text, "progress");
        session.push(Message::Assistant(crate::agent::AssistantMessage {
            phase: None,
            content: "answer".into(),
        }));
        cp.save(&session, RunPhase::Completed, None).await.unwrap();
        let completed = store
            .conversation_view(session.id().as_str())
            .await
            .unwrap();
        assert!(!completed.busy);
        assert!(matches!(
            completed.run.unwrap().run.phase,
            RunPhase::Completed
        ));
        assert_eq!(
            serde_json::to_value(completed.session.messages()).unwrap(),
            serde_json::to_value(session.messages()).unwrap()
        );
        let request = crate::agent::inbox::SubmissionRequest::new(
            &channel,
            crate::gateway::IncomingMessage::new(
                crate::gateway::InterfaceId("telegram:bot".into()),
                "42",
                "follow up",
            ),
            crate::agent::inbox::BusyMode::FollowUp,
        );
        store.submit(request).await.unwrap();
        let queued = store
            .conversation_view(session.id().as_str())
            .await
            .unwrap();
        assert!(queued.busy);
        assert_eq!(queued.queued[0]["text"], "follow up");
        store
            .with_connection(|db| {
                db.execute(
                    "INSERT INTO inbox_controls VALUES('telegram:bot:42','paused')",
                    [],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let blocked = store
            .conversation_view(session.id().as_str())
            .await
            .unwrap();
        assert!(!blocked.busy);
        assert_eq!(blocked.blocked_reason.as_deref(), Some("paused"));
    }

    #[tokio::test]
    async fn conversation_view_never_adopts_a_selector_run_for_another_session() {
        use crate::agent::session::SessionStore;
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open_async(dir.path().into())
            .await
            .unwrap();
        let old = Session::new(SessionId::new("selector"));
        store.save(&old).await.unwrap();
        let selected = Session::new(SessionId::new("selected"));
        store.save(&selected).await.unwrap();
        store.select(old.id(), selected.id()).await.unwrap();
        let mut cp = Checkpoint::new(&store, old.id(), &selected);
        cp.save(&selected, RunPhase::NeedModel, None).await.unwrap();
        let view = store.conversation_view(old.id().as_str()).await.unwrap();
        assert!(view.run.is_none());
        assert!(!view.busy);
        assert_eq!(view.session.id(), old.id());
    }
    async fn seeded() -> (tempfile::TempDir, SqliteSessionStore, Session, Checkpoint) {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open_async(dir.path().into())
            .await
            .unwrap();
        let mut session = Session::new(SessionId::new("cli:view"));
        session.push(Message::User(UserMessage {
            browser_client_id: None,
            browser_context: None,
            content: "question".into(),
            files: vec![],
            images: vec![],
        }));
        let mut cp = Checkpoint::new(&store, session.id(), &session);
        cp.record.model_attempts = 1;
        cp.save(&session, RunPhase::NeedModel, None).await.unwrap();
        (dir, store, session, cp)
    }
    #[tokio::test]
    async fn run_view_partial_is_separate_and_attempts_never_concatenate() {
        let (_dir, store, session, mut cp) = seeded().await;
        let before = store
            .with_connection(|db| {
                Ok(db.query_row("SELECT payload FROM sessions", [], |r| {
                    r.get::<_, Vec<u8>>(0)
                })?)
            })
            .await
            .unwrap();
        store
            .save_live(&cp.record.id, 1, "first".into(), PartialStatus::Active)
            .await
            .unwrap();
        let view = store.run_view(&cp.record.id).await.unwrap();
        assert_eq!(view.live.current.unwrap().text, "first");
        assert_eq!(
            before,
            store
                .with_connection(|db| Ok(db.query_row(
                    "SELECT payload FROM sessions",
                    [],
                    |r| r.get::<_, Vec<u8>>(0)
                )?))
                .await
                .unwrap()
        );
        cp.record.model_attempts = 2;
        cp.save(&session, RunPhase::NeedModel, None).await.unwrap();
        store
            .save_live(&cp.record.id, 2, "second".into(), PartialStatus::Active)
            .await
            .unwrap();
        let view = store.run_view(&cp.record.id).await.unwrap();
        assert_eq!(view.live.current.unwrap().text, "second");
        assert_eq!(view.live.interrupted.unwrap().text, "first");
    }
    struct Streaming;
    #[async_trait::async_trait]
    impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for Streaming {
        async fn generate(
            &self,
            _: &crate::agent::LlmContext<'_>,
            _: &[&dyn crate::agent::tools::Tool],
            progress: Option<&tokio::sync::mpsc::Sender<crate::agent::AgentEvent>>,
        ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
            if let Some(tx) = progress {
                for _ in 0..150 {
                    let _ = tx
                        .send(crate::agent::AgentEvent::TextDelta("x".into()))
                        .await;
                }
            }
            Ok((
                vec![Message::Assistant(crate::agent::AssistantMessage {
                    phase: None,
                    content: "final".into(),
                })],
                None,
            ))
        }
    }
    #[tokio::test]
    async fn run_view_full_disconnected_progress_does_not_block_completion() {
        use crate::agent::{Agent, AgentRunner, ContextBuilder, tools::ToolRegistry};
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            SqliteSessionStore::open_async(dir.path().into())
                .await
                .unwrap(),
        );
        let runner = AgentRunner::new(
            std::sync::Arc::new(Agent::new(
                std::sync::Arc::new(Streaming),
                ToolRegistry::default(),
                ContextBuilder::new("test"),
            )),
            store.clone(),
        );
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        tx.send(crate::agent::AgentEvent::TextDelta("occupied".into()))
            .await
            .unwrap();
        let input = crate::gateway::IncomingMessage::new(
            crate::gateway::InterfaceId("cli".into()),
            "view",
            "question",
        );
        let answer = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            runner.run(SessionId::new("cli:view"), input, Some(tx)),
        )
        .await
        .expect("UI blocked runtime")
        .unwrap();
        drop(rx);
        assert_eq!(answer.content, "final");
        let id = store
            .with_connection(|db| {
                Ok(db.query_row("SELECT id FROM runs", [], |r| r.get::<_, String>(0))?)
            })
            .await
            .unwrap();
        let view = store.run_view(&id).await.unwrap();
        assert!(matches!(view.run.phase, RunPhase::Completed));
        assert_eq!(view.live.current.unwrap().text, "x".repeat(150));
    }
    #[tokio::test]
    async fn run_view_slow_observer_reconnect_has_latest_without_execution() {
        let (_dir, store, session, mut cp) = seeded().await;
        let mut observer = store.subscribe_run(&cp.record.id).await.unwrap();
        let first = observer.next().await.unwrap();
        for _ in 0..105 {
            cp.save(&session, RunPhase::NeedModel, None).await.unwrap();
        }
        let next = observer.next().await.unwrap();
        assert!(next.revision > first.revision);
        assert_eq!(next.run.revision, cp.record.revision);
        drop(observer);
        let mut observer = store.subscribe_run(&cp.record.id).await.unwrap();
        let same = observer.next().await.unwrap();
        assert_eq!(same.revision, next.revision);
        assert_eq!(same.run.model_attempts, 1);
    }
    #[tokio::test]
    async fn run_view_tool_plan_queue_and_uncertain_receipt_survive_reopen() {
        use crate::agent::{
            message::{ToolCall, ToolResult},
            run_state::ToolExecution,
            tools::ReplayPolicy,
        };
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open_async(dir.path().into())
            .await
            .unwrap();
        let mut session = Session::new(SessionId::new("telegram:test:42"));
        let mut cp = Checkpoint::new(&store, session.id(), &session);
        let call = ToolCall {
            call_id: "plan-call".into(),
            name: "update_plan".into(),
            arguments: serde_json::json!({"explanation":null,"plan":[{"step":"Inspect","status":"in_progress"}]}),
        };
        session.push(Message::ToolCall(call.clone()));
        cp.record.pending_calls = vec![call.clone()];
        cp.save(
            &session,
            RunPhase::ExecutingTool {
                call_id: call.call_id.clone(),
                replay: ReplayPolicy::Never,
            },
            Some(ToolExecution {
                call: call.clone(),
                replay: ReplayPolicy::Never,
                result: None,
            }),
        )
        .await
        .unwrap();
        let mut observer = store.subscribe_run(&cp.record.id).await.unwrap();
        let initial = observer.next().await.unwrap();
        assert!(matches!(initial.run.phase, RunPhase::ExecutingTool { .. }));
        assert!(initial.plan.is_none());
        let output = crate::agent::tools::ToolOutput::from(serde_json::json!("Plan updated"));
        session.push(Message::ToolResult(ToolResult {
            call_id: call.call_id.clone(),
            content: output.clone(),
        }));
        cp.record.pending_calls.clear();
        cp.save(
            &session,
            RunPhase::NeedModel,
            Some(ToolExecution {
                call,
                replay: ReplayPolicy::Never,
                result: Some(output),
            }),
        )
        .await
        .unwrap();
        let after = observer.next().await.unwrap();
        assert_eq!(after.plan.unwrap().plan[0].step, "Inspect");
        let input = crate::gateway::IncomingMessage::new(
            crate::gateway::InterfaceId("telegram:test".into()),
            "42",
            "queued",
        );
        store
            .submit(crate::agent::inbox::SubmissionRequest::new(
                session.id(),
                input,
                crate::agent::inbox::BusyMode::FollowUp,
            ))
            .await
            .unwrap();
        assert_eq!(
            store.run_view(&cp.record.id).await.unwrap().queued[0]["text"],
            "queued"
        );
        session.push(Message::Assistant(crate::agent::AssistantMessage {
            phase: None,
            content: "answer".into(),
        }));
        cp.save(&session, RunPhase::Completed, None).await.unwrap();
        store.with_connection(|db|{db.execute("UPDATE deliveries SET payload=CAST(json_set(payload,'$.status','Uncertain') AS BLOB)",[])?;Ok(())}).await.unwrap();
        let id = cp.record.id.clone();
        drop(cp);
        drop(observer);
        drop(store);
        let store = SqliteSessionStore::open_async(dir.path().into())
            .await
            .unwrap();
        let view = store.run_view(&id).await.unwrap();
        assert!(matches!(view.run.phase, RunPhase::Completed));
        assert_eq!(view.deliveries[0]["status"], "Uncertain");
        assert_eq!(
            serde_json::to_value(view.session.messages()).unwrap(),
            serde_json::to_value(session.messages()).unwrap()
        );
    }

    #[tokio::test]
    async fn completed_emotions_use_clean_final_markdown_utf16_offsets() {
        let (_dir, store, mut session, mut cp) = seeded().await;
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let (messages, ()) = collect_generation(&store, &cp.record, None, rx, true, async move {
            tx.send(crate::agent::AgentEvent::TextDelta("[emotion:happy]preview".into())).await.unwrap();
            Ok((vec![Message::Assistant(crate::agent::AssistantMessage {
                phase: None,
                content: "🚀 [emotion:happy]**да**[emotion:worried]界[emotion:neutral]![emotion:happy]".into(),
            })], ()))
        }).await.unwrap();
        for message in messages {
            let Message::Assistant(a) = &message else {
                panic!()
            };
            assert_eq!(a.content, "🚀 **да**界!");
            session.push(message);
        }
        cp.save(&session, RunPhase::Completed, None).await.unwrap();
        let current = store
            .run_view(&cp.record.id)
            .await
            .unwrap()
            .live
            .current
            .unwrap();
        assert_eq!(current.status, PartialStatus::Committed);
        assert_eq!(current.emotion.as_deref(), Some("happy"));
        assert_eq!(
            serde_json::to_value(current).unwrap()["emotions"],
            serde_json::json!([[3, "happy"], [9, "worried"], [10, "neutral"]])
        );
    }

    #[tokio::test]
    async fn run_view_coalesces_partial_and_flushes_final_tail() {
        let (_dir, store, _session, cp) = seeded().await;
        let (tx, rx) = tokio::sync::mpsc::channel(100);
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (finish_tx, finish_rx) = tokio::sync::oneshot::channel();
        let other = store.clone();
        let record = cp.record.clone();
        let task = tokio::spawn(async move {
            collect_generation(&other, &record, None, rx, false, async move {
                for _ in 0..50 {
                    tx.send(crate::agent::AgentEvent::TextDelta("x".into()))
                        .await
                        .unwrap();
                }
                started_tx.send(()).unwrap();
                finish_rx.await.unwrap();
                tx.send(crate::agent::AgentEvent::TextDelta("tail".into()))
                    .await
                    .unwrap();
                Ok((vec![], None::<u64>))
            })
            .await
            .unwrap();
        });
        started_rx.await.unwrap();
        let early = store.run_view(&cp.record.id).await.unwrap();
        assert_eq!(early.live.current.unwrap().text, "");
        let ready = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let view = store.run_view(&cp.record.id).await.unwrap();
                if view
                    .live
                    .current
                    .as_ref()
                    .is_some_and(|p| p.text.len() == 50)
                {
                    break view;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(ready.revision, early.revision + 1);
        finish_tx.send(()).unwrap();
        task.await.unwrap();
        let end = store.run_view(&cp.record.id).await.unwrap();
        let partial = end.live.current.unwrap();
        assert_eq!(partial.text, format!("{}tail", "x".repeat(50)));
        assert_eq!(partial.status, PartialStatus::Ready);
    }

    #[tokio::test]
    async fn run_view_completed_run_does_not_adopt_later_turns() {
        use crate::agent::session::SessionStore;
        let (_dir, store, mut session, mut cp) = seeded().await;
        session.push(Message::Assistant(crate::agent::AssistantMessage {
            phase: None,
            content: "first answer".into(),
        }));
        cp.save(&session, RunPhase::Completed, None).await.unwrap();
        let expected = session.messages().len();
        session.push(Message::User(UserMessage {
            browser_client_id: None,
            browser_context: None,
            content: "next turn".into(),
            files: vec![],
            images: vec![],
        }));
        store.save(&session).await.unwrap();
        let view = store.run_view(&cp.record.id).await.unwrap();
        assert_eq!(view.session.messages().len(), expected);
    }
    #[tokio::test]
    async fn run_view_model_return_is_not_a_confirmed_history_commit() {
        let (_dir, store, mut session, mut cp) = seeded().await;
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        collect_generation(&store, &cp.record, None, rx, false, async move {
            tx.send(crate::agent::AgentEvent::TextDelta("partial".into()))
                .await
                .unwrap();
            Ok((vec![], None::<u64>))
        })
        .await
        .unwrap();
        let before = store.run_view(&cp.record.id).await.unwrap();
        assert_ne!(
            before.live.current.unwrap().status,
            PartialStatus::Committed
        );
        session.push(Message::Assistant(crate::agent::AssistantMessage {
            phase: None,
            content: "confirmed".into(),
        }));
        cp.save(&session, RunPhase::Completed, None).await.unwrap();
        assert_eq!(
            store
                .run_view(&cp.record.id)
                .await
                .unwrap()
                .live
                .current
                .unwrap()
                .status,
            PartialStatus::Committed
        );
    }

    #[tokio::test]
    async fn run_view_recovery_interrupts_returned_but_uncommitted_partial() {
        let (_dir, store, session, mut cp) = seeded().await;
        store
            .save_live(
                &cp.record.id,
                1,
                "not committed".into(),
                PartialStatus::Ready,
            )
            .await
            .unwrap();
        assert!(cp.prepare_recovery(&session, 5).await.unwrap());
        assert_eq!(
            store
                .run_view(&cp.record.id)
                .await
                .unwrap()
                .live
                .current
                .unwrap()
                .status,
            PartialStatus::Interrupted
        );
    }
}
