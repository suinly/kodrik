use super::{Extension, IntoResponse, Path, Response, StatusCode, WebState, internal};
use rusqlite::Connection;
use serde_json::{Value, json};
use uuid::Uuid;

// A web session can also receive non-Horizon input. Only expose runs backed by
// a Horizon admission, and use precisely the same predicate for the write.
const ACTIVE: &str = "SELECT t.id AS thread_id,r.id AS run_id,t.title,h.timeline_id,h.session_id
    FROM horizon_timeline l JOIN horizon_routes h ON h.timeline_id=l.id
    LEFT JOIN horizon_threads t ON t.timeline_id=h.timeline_id AND t.id=h.target
    JOIN active_sessions a ON a.session_id=h.session_id AND a.conversation_id=h.session_id
    JOIN runs r ON r.conversation_id=h.session_id AND r.session_id=h.session_id
    WHERE (h.target='' OR t.id IS NOT NULL) AND l.singleton=1 AND l.enrolled_at>=0 AND r.terminal=0
    AND NOT EXISTS(SELECT 1 FROM run_controls WHERE run_id=r.id)
    AND EXISTS(SELECT 1 FROM submissions b JOIN horizon_requests m ON m.request_id=b.request_id
        WHERE b.run_id=r.id AND b.conversation_id=h.session_id AND m.session_id=h.session_id
        AND NOT (h.target='' AND EXISTS(SELECT 1 FROM horizon_events e WHERE e.id=m.message_id AND e.thread_id IS NOT NULL)))";

pub(super) fn typing_session(db: &Connection, recipient: &str) -> anyhow::Result<Option<String>> {
    use rusqlite::OptionalExtension;
    // A worker can inherit Telegram delivery metadata. Only the main run speaks for Kodrik.
    let sql = format!("{ACTIVE} AND h.target='' AND EXISTS (
        SELECT 1 FROM submissions s JOIN horizon_requests q ON q.request_id=s.request_id
        WHERE s.run_id=r.id AND q.session_id=h.session_id AND json_extract(q.input,'$.telegram')=?1)
        AND (json_extract(r.payload,'$.phase')='NeedModel' OR json_type(r.payload,'$.phase.NeedTool') IS NOT NULL
          OR (json_type(r.payload,'$.phase.ExecutingTool') IS NOT NULL AND NOT EXISTS (
            SELECT 1 FROM tool_executions x WHERE x.run_id=r.id
            AND x.call_id=json_extract(r.payload,'$.phase.ExecutingTool.call_id')
            AND json_extract(x.payload,'$.call.name')='wait_agent')))");
    let Some((session, run)) = db
        .query_row(&sql, [recipient], |row| {
            Ok((row.get::<_, String>(4)?, row.get::<_, String>(1)?))
        })
        .optional()?
    else {
        return Ok(None);
    };
    if db.table_exists(None, "command_audits")?
        && crate::agent::command_audit::pending(db, &session)?
            .iter()
            .any(|a| a.run_id == run)
    {
        return Ok(None);
    }
    Ok(Some(session))
}

pub(crate) fn active_runs(db: &Connection, space: &str) -> anyhow::Result<Value> {
    runs_for(db, space, None)
}

// The status tool must never receive invocation arguments or approval IDs.
pub(super) fn feed_runs(
    db: &Connection,
    space: &str,
    thread: Option<&str>,
) -> anyhow::Result<Value> {
    runs_for(db, space, Some(thread.unwrap_or_default()))
}

fn runs_for(db: &Connection, space: &str, review: Option<&str>) -> anyhow::Result<Value> {
    if !db.table_exists(None, "horizon_routes")? || !db.table_exists(None, "runs")? {
        return Ok(json!([]));
    }
    let mut stmt = db.prepare(&format!("{ACTIVE} AND h.timeline_id=?1 ORDER BY t.id"))?;
    let rows = stmt.query_map([space], |row| {
        Ok(json!({"session_id":row.get::<_,String>(4)?,"thread_id":row.get::<_,Option<String>>(0)?,"run_id":row.get::<_,String>(1)?,"title":row.get::<_,Option<String>>(2)?}))
    })?;
    let mut runs = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    if !runs.is_empty() && db.table_exists(None, "command_audits")? {
        for run in &mut runs {
            let session = run["session_id"].as_str().unwrap();
            let mut pending = crate::agent::command_audit::pending(db, session)?;
            pending.retain(|a| run["run_id"] == a.run_id);
            if !pending.is_empty() {
                run["approval_required"] = json!(true);
                if review.is_some_and(|t| t.is_empty() || run["thread_id"] == t) {
                    run["approvals"] = json!(pending);
                }
            }
        }
    }
    Ok(Value::Array(runs))
}

// Read only the public approval fields and exact invocation, not the audit metadata.
#[derive(serde::Deserialize)]
struct ReviewedCall {
    approval: crate::agent::command_audit::CommandApproval,
    arguments: Value,
}

pub(super) fn reviewed_calls(
    db: &Connection,
    space: &str,
    thread: Option<&str>,
    through: i64,
) -> anyhow::Result<(Vec<Value>, Vec<Value>)> {
    let mut decisions = Vec::new();
    let mut history = Vec::new();
    if !db.table_exists(None, "command_audits")? || !db.table_exists(None, "horizon_routes")? {
        return Ok((decisions, history));
    }
    // Steering can attach multiple submissions to one run. Resolve its first
    // outcome once, and never project a branch-private main-session message.
    let mut stmt = db.prepare(
        "WITH admitted AS (
            SELECT h.session_id,s.run_id,t.id AS thread_id,t.title,min(o.seq) AS outcome
            FROM horizon_routes h
            JOIN active_sessions x ON x.session_id=h.session_id AND x.conversation_id=h.session_id
            LEFT JOIN horizon_threads t ON t.timeline_id=h.timeline_id AND t.id=h.target
            JOIN horizon_requests q ON q.session_id=h.session_id
            JOIN submissions s ON s.request_id=q.request_id AND s.conversation_id=h.session_id
            JOIN runs r ON r.id=s.run_id AND r.conversation_id=h.session_id AND r.session_id=h.session_id
            LEFT JOIN horizon_events m ON m.id=q.message_id
            LEFT JOIN horizon_events o ON o.id=q.outcome_id
            WHERE h.timeline_id=?1 AND (h.target='' OR t.id IS NOT NULL)
                AND (?2 IS NULL OR t.id=?2)
            GROUP BY h.session_id,s.run_id
            HAVING count(*)=sum((m.id IS NULL OR (m.timeline_id=?1 AND m.thread_id IS t.id))
                AND (o.id IS NULL OR (o.timeline_id=?1 AND o.thread_id IS t.id)))
        )
        SELECT a.id,a.session_id,a.run_id,h.thread_id,h.title,a.payload,
            json_extract(CAST(a.payload AS TEXT),'$.decision') AS verdict,
            (SELECT max(e.seq) FROM horizon_events e
             WHERE e.timeline_id=?1 AND ((?2 IS NULL AND e.in_feed) OR e.thread_id=?2)
                AND (h.outcome IS NULL OR e.seq<h.outcome)
                AND e.created_at<=coalesce(json_extract(CAST(a.payload AS TEXT),'$.approval.created_at'),e.created_at)) AS anchor
        FROM admitted h JOIN command_audits a ON a.session_id=h.session_id AND a.run_id=h.run_id
        WHERE verdict IN ('Approved','Denied') ORDER BY a.rowid DESC",
    )?;
    let mut rows = stmt.query(rusqlite::params![space, thread])?;
    while let Some(row) = rows.next()? {
        let id = row.get::<_, String>(0)?;
        let approve = row.get::<_, String>(6)? == "Approved";
        // Preserve the lightweight recent-decision list for older clients.
        if decisions.len() < 32 {
            decisions.push(json!({"id":id,"approve":approve}));
        }
        let Some(seq) = row.get::<_, Option<i64>>(7)? else {
            continue;
        };
        if seq > through {
            continue;
        }
        let ReviewedCall {
            mut approval,
            arguments,
        } = serde_json::from_slice(row.get_ref(5)?.as_blob()?)?;
        let run = row.get::<_, String>(2)?;
        if approval.id != id || approval.run_id != run {
            continue;
        }
        approval.arguments_json = Some(serde_json::to_string_pretty(&arguments)?);
        history.push(json!({
            "approval":approval, "approve":approve, "seq":seq,
            "session_id":row.get::<_, String>(1)?, "run_id":run,
            "thread_id":row.get::<_, Option<String>>(3)?, "title":row.get::<_, Option<String>>(4)?
        }));
    }
    history.reverse();
    Ok((decisions, history))
}

pub(super) async fn stop(
    Extension(state): Extension<WebState>,
    Path((thread, run)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, Response> {
    let sessions = state
        .chat()
        .map_err(IntoResponse::into_response)?
        .sessions
        .clone();
    tokio::spawn(async move {
        let id = run.to_string();
        let accepted = sessions
            .with_connection(move |db| {
                if !db.table_exists(None, "horizon_routes")? {
                    return Ok(false);
                }
                // Linearize against terminal checkpoints and concurrent stop requests.
                let sql = format!(
                    "INSERT INTO run_controls(run_id,cancel_reason)
                SELECT run_id,'user' FROM ({ACTIVE}) WHERE thread_id=?1 AND run_id=?2"
                );
                Ok(db.execute(&sql, [thread.to_string(), id])? == 1)
            })
            .await
            .map_err(internal)?;
        if !accepted {
            return Err(StatusCode::CONFLICT.into_response());
        }
        // Live workers observe run_controls; finalize unowned checkpoints too.
        sessions
            .cancel_run(&run.to_string())
            .await
            .map_err(internal)?;
        Ok(StatusCode::ACCEPTED)
    })
    .await
    .map_err(|e| internal(e.into()))?
}
