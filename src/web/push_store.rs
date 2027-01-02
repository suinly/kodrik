use crate::agent::{
    message::Message,
    run_state::{RunPhase, RunRecord},
    session::Session,
};
use rusqlite::{Connection, OptionalExtension, params};

pub(crate) fn migrate(db: &Connection) -> anyhow::Result<()> {
    db.execute_batch(
        "CREATE TABLE web_push_subscriptions(
            endpoint TEXT PRIMARY KEY, session_hash TEXT NOT NULL,
            subscription BLOB NOT NULL, locale TEXT NOT NULL);
         CREATE TABLE web_push_presence(
            endpoint TEXT NOT NULL REFERENCES web_push_subscriptions(endpoint) ON DELETE CASCADE,
            tab_id TEXT NOT NULL, session_id TEXT NOT NULL, updated_at INTEGER NOT NULL,
            PRIMARY KEY(endpoint,tab_id));
         CREATE TABLE web_push_queue(
            event_id TEXT NOT NULL,
            endpoint TEXT NOT NULL REFERENCES web_push_subscriptions(endpoint) ON DELETE CASCADE,
            session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
            attempts INTEGER NOT NULL DEFAULT 0, next_attempt INTEGER NOT NULL,
            created_at INTEGER NOT NULL, PRIMARY KEY(event_id,endpoint));
         CREATE INDEX web_push_due ON web_push_queue(next_attempt);
         CREATE TABLE web_push_bindings(endpoint TEXT PRIMARY KEY,session_hash TEXT NOT NULL);
         PRAGMA user_version=7;",
    )?;
    Ok(())
}

pub(crate) fn enqueue(db: &Connection, id: &str, session: &Session) -> anyhow::Result<()> {
    if !super::chat::personal_session(session)
        || session.webhook_instruction.is_some() && !id.starts_with("approval:")
    {
        return Ok(());
    }
    db.execute(
        "INSERT OR IGNORE INTO web_push_queue(event_id,endpoint,session_id,next_attempt,created_at)
         SELECT ?1,endpoint,?2,?3,?3 FROM web_push_subscriptions",
        params![id, session.id().as_str(), chrono::Utc::now().timestamp()],
    )?;
    Ok(())
}

pub(crate) fn migrate_presence(db: &Connection) -> anyhow::Result<()> {
    // Presence expires in 45 seconds; durable subscriptions and queued jobs stay intact.
    db.execute_batch(
        "DROP TABLE web_push_presence;
         CREATE TABLE web_push_presence(
            session_hash TEXT NOT NULL, tab_id TEXT NOT NULL,
            session_id TEXT NOT NULL, updated_at INTEGER NOT NULL,
            PRIMARY KEY(session_hash,tab_id));
         PRAGMA user_version=8;",
    )?;
    Ok(())
}

pub(crate) fn checkpoint(
    db: &Connection,
    run: &RunRecord,
    session: &Session,
) -> anyhow::Result<()> {
    if run.wakeup_history_start.is_none()
        && matches!(run.phase, RunPhase::Completed)
        && matches!(session.messages().last(), Some(Message::Assistant(_)))
        && session
            .message_time(session.messages().len() - 1)
            .is_some_and(|time| time >= run.started_at)
    {
        if let Some(id) = run.submission_ids.last() {
            // Use the latest input, not the session or attached environment: channels can switch.
            let suppress_push = db
                .query_row(
                    "SELECT coalesce(json_extract(payload,'$.request.message.from_tui'),0)=1
                    OR json_extract(payload,'$.request.message.source.interface')='cli'
                    OR json_extract(payload,'$.request.message.source.interface') GLOB 'telegram:*'
                 FROM submissions WHERE id=?1",
                    [id],
                    |row| row.get::<_, bool>(0),
                )
                .optional()?
                .unwrap_or(false);
            if suppress_push || horizon_telegram_input(db, id)? {
                return Ok(());
            }
        }
        enqueue(db, &run.id, session)?;
    }
    Ok(())
}

// Horizon submits both channels through the web worker. A delegated task
// only stores its assignment, so check the originating request as well.
fn horizon_telegram_input(db: &Connection, submission: &str) -> anyhow::Result<bool> {
    if !db.table_exists(None, "horizon_requests")? {
        return Ok(false);
    }
    let Some((request, telegram)) = db.query_row(
        "SELECT h.request_id, (CASE WHEN json_valid(h.input) THEN json_extract(h.input,'$.telegram') END) IS NOT NULL
         FROM submissions s JOIN horizon_requests h ON h.request_id=s.request_id AND h.session_id=s.conversation_id
         WHERE s.id=?1",
        [submission], |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
    ).optional()? else { return Ok(false) };
    if telegram || !db.table_exists(None, "horizon_returns")? {
        return Ok(telegram);
    }
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM horizon_returns r JOIN horizon_requests p ON p.request_id=r.parent
         WHERE r.task=?1 AND CASE WHEN json_valid(p.input) THEN json_extract(p.input,'$.telegram') END IS NOT NULL)",
        [request], |row| row.get(0),
    )?)
}
