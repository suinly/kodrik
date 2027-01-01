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

pub(crate) fn active_runs(db: &Connection, space: &str) -> anyhow::Result<Value> {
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
            if crate::agent::command_audit::pending(db, session)?
                .iter()
                .any(|approval| run["run_id"] == approval.run_id)
            {
                run["approval_required"] = json!(true);
            }
        }
    }
    Ok(Value::Array(runs))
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
