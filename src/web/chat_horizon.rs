use super::{Extension, IntoResponse, Json, Response, Value, WebState, internal, json};
use rusqlite::{Connection, OptionalExtension};

// One timeline per personal database. Never derive membership from existing sessions.
pub(super) fn upgrade_dispatch(db: &mut Connection) -> anyhow::Result<()> {
    if db.table_exists(None, "horizon_link")? {
        let tx = db.transaction()?;
        tx.execute_batch(include_str!("horizon_link.sql"))?;
        tx.execute_batch("DELETE FROM horizon_notifications WHERE NOT EXISTS (SELECT 1 FROM async_questions q JOIN submissions s ON s.run_id=q.run_id AND s.conversation_id=q.session_id JOIN horizon_requests h ON h.request_id=s.request_id AND h.session_id=q.session_id WHERE q.id=horizon_notifications.question_id AND json_extract(h.input,'$.telegram')=horizon_notifications.recipient)")?;
        tx.commit()?;
    }
    if db.table_exists(None, "horizon_quick")? {
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch(include_str!("horizon_finish.sql"))?;
        // Publish pending legacy dispatches before recovering their runs.
        tx.execute_batch("DROP TRIGGER IF EXISTS horizon_visible;
            INSERT INTO horizon_events(timeline_id,id,thread_id,kind,body)
            SELECT r.timeline_id,q.accepted_id,r.target,'accepted','Принято в работу'
            FROM horizon_quick k JOIN horizon_requests q USING(request_id) JOIN horizon_routes r USING(session_id);
            DROP TABLE horizon_quick;")?;
        tx.commit()?;
    }
    Ok(())
}

fn timeline(db: &Connection) -> anyhow::Result<Option<String>> {
    if !db.table_exists(None, "horizon_timeline")? {
        return Ok(None);
    }
    Ok(db
        .query_row(
            "SELECT id FROM horizon_timeline WHERE singleton=1 AND enrolled_at>=0",
            [],
            |r| r.get(0),
        )
        .optional()?)
}

fn enable(db: &mut Connection) -> anyhow::Result<Option<String>> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS horizon_timeline (
        singleton INTEGER PRIMARY KEY CHECK(singleton=1),
        id TEXT NOT NULL UNIQUE,
        enrolled_at INTEGER NOT NULL
    )",
    )?;
    tx.execute(
        "INSERT INTO horizon_timeline VALUES(1,?1,?2) ON CONFLICT(singleton) DO UPDATE SET enrolled_at=excluded.enrolled_at WHERE enrolled_at<0",
        rusqlite::params![
            uuid::Uuid::new_v4().to_string(),
            chrono::Utc::now().timestamp_millis()
        ],
    )?;
    tx.execute_batch(include_str!("horizon.sql"))?;
    if tx.table_exists(None, "submissions")? && tx.table_exists(None, "runs")? {
        tx.execute_batch(include_str!("horizon_finish.sql"))?;
    }
    let id = timeline(&tx)?;
    tx.commit()?;
    Ok(id)
}

pub(super) async fn status(Extension(state): Extension<WebState>) -> Result<Json<Value>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let id = chat
        .sessions
        .with_connection(|db| timeline(db))
        .await
        .map_err(internal)?;
    link_status(chat, id).await
}

// A negative enrollment timestamp suspends access without deleting the FK parent.
pub(super) async fn disable(Extension(state): Extension<WebState>) -> Result<StatusCode, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let _guard = chat.horizon_link.lock().await;
    chat.sessions
        .with_connection(|db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if timeline(&tx)?.is_some() {
                tx.execute(
                    "UPDATE horizon_timeline SET enrolled_at=-1 WHERE singleton=1",
                    [],
                )?;
                if tx.table_exists(None, "horizon_link")? {
                    tx.execute_batch(
                        "DELETE FROM horizon_notifications; DELETE FROM horizon_link;",
                    )?;
                }
                if tx.table_exists(None, "horizon_import")? {
                    tx.execute("DELETE FROM horizon_import", [])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
        .await
        .map_err(internal)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn enroll(Extension(state): Extension<WebState>) -> Result<Json<Value>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let id = chat
        .sessions
        .with_connection(enable)
        .await
        .map_err(internal)?;
    link_status(chat, id).await
}

use crate::agent::command_audit::{CommandAuditMode, audit_mode, default_mode, set_audit_mode};
use axum::{extract::Query, http::StatusCode};
use uuid::Uuid;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AuditQuery {
    timeline_id: Uuid,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AuditUpdate {
    timeline_id: Uuid,
    mode: CommandAuditMode,
}

fn active_route(db: &Connection, space: &str, target: &str) -> anyhow::Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT h.session_id FROM horizon_routes h JOIN active_sessions a
         ON a.session_id=h.session_id AND a.conversation_id=h.session_id
         WHERE h.timeline_id=?1 AND h.target=?2",
            [space, target],
            |r| r.get(0),
        )
        .optional()?)
}

// Called inside the same immediate transaction as message admission or an audit update.
fn route_session(db: &Connection, space: &str, target: &str) -> anyhow::Result<String> {
    if let Some(id) = active_route(db, space, target)? {
        return Ok(id);
    }
    // Retain the old route as a deduplication tombstone, never reuse deleted state.
    db.execute(
        "UPDATE horizon_routes SET target='deleted:'||session_id WHERE timeline_id=?1 AND target=?2",
        [space, target],
    )?;
    let id = Uuid::new_v4().to_string();
    crate::agent::session::save_in_transaction(
        db,
        &super::Session::new(super::web_conversation(&id)),
    )?;
    db.execute(
        "INSERT INTO active_sessions(conversation_id,session_id) VALUES(?1,?1)",
        [&id],
    )?;
    db.execute(
        "INSERT INTO horizon_routes VALUES(?1,?2,?3)",
        [space, target, &id],
    )?;
    if !target.is_empty()
        && let Some(main) = active_route(db, space, "")?
    {
        set_audit_mode(db, &id, audit_mode(db, &main)?)?;
    }
    Ok(id)
}

pub(super) async fn command_audit(
    Extension(state): Extension<WebState>,
    Query(input): Query<AuditQuery>,
) -> Result<Json<Value>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let space = input.timeline_id.to_string();
    let mode = chat
        .sessions
        .with_connection(move |db| {
            let tx = db.transaction()?;
            if timeline(&tx)?.as_ref() != Some(&space) {
                return Ok(None);
            }
            let mode = match active_route(&tx, &space, "")? {
                Some(main) => audit_mode(&tx, &main)?,
                None => default_mode(&tx)?,
            };
            Ok(Some(mode))
        })
        .await
        .map_err(internal)?
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
    Ok(Json(json!({"mode":mode})))
}

pub(super) async fn set_command_audit(
    Extension(state): Extension<WebState>,
    Json(input): Json<AuditUpdate>,
) -> Result<StatusCode, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let space = input.timeline_id.to_string();
    chat.sessions
        .with_connection(move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if timeline(&tx)?.as_ref() != Some(&space) {
                return Ok(StatusCode::NOT_FOUND);
            }
            let main = route_session(&tx, &space, "")?;
            set_audit_mode(&tx, &main, input.mode)?;
            let mut branches = tx.prepare(
                "SELECT h.session_id FROM horizon_routes h
             JOIN horizon_threads t ON t.timeline_id=h.timeline_id AND t.id=h.target
             JOIN active_sessions a ON a.session_id=h.session_id AND a.conversation_id=h.session_id
             WHERE h.timeline_id=?1",
            )?;
            for id in branches.query_map([space], |r| r.get::<_, String>(0))? {
                set_audit_mode(&tx, &id?, input.mode)?;
            }
            drop(branches);
            tx.commit()?;
            Ok(StatusCode::NO_CONTENT)
        })
        .await
        .map_err(internal)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FeedQuery {
    thread: Option<Uuid>,
    after: Option<Uuid>,
}

// Only private Telegram projections have no thread and no Web admission.
const IMPORTED: &str = "e.thread_id IS NULL AND e.kind IN ('user','assistant') AND NOT EXISTS(
    SELECT 1 FROM horizon_requests q WHERE (q.message_id=e.id OR q.outcome_id=e.id)
    AND CASE WHEN json_valid(q.input) THEN json_extract(q.input,'$.telegram') IS NULL ELSE 1 END)";

// The journal stores placeholders, not attachment offsets. Resolve old and new
// events alike, and verify the actual user images before exposing a history URL:
// a run offset alone can go stale after a history rewrite.
fn image_previews(db: &Connection, space: &str, events: &mut [Value]) -> anyhow::Result<()> {
    if !db.table_exists(None, "sessions")?
        || !db.table_exists(None, "submissions")?
        || !db.table_exists(None, "runs")?
    {
        return Ok(());
    }
    let mut lookup = db.prepare(
        "SELECT q.session_id, json_extract(r.payload,'$.history_start'),
                json_array_length(s.payload,'$.request.message.images')
         FROM horizon_requests q
         JOIN horizon_routes h ON h.session_id=q.session_id AND h.timeline_id=?1 AND h.target=?2
         JOIN active_sessions a ON a.session_id=q.session_id AND a.conversation_id=q.session_id
         JOIN submissions s ON s.request_id=q.request_id AND s.conversation_id=q.session_id
                           AND s.session_id=q.session_id
         JOIN runs r ON r.id=s.run_id AND r.conversation_id=q.session_id AND r.session_id=q.session_id
         JOIN sessions history ON history.id=q.session_id
         WHERE q.message_id=?3 AND json_array_length(s.payload,'$.request.message.images')>0
           AND json_type(r.payload,'$.history_start')='integer'
           AND json_extract(history.payload,'$.messages[' || json_extract(r.payload,'$.history_start') || '].User.images')
               = json_extract(s.payload,'$.request.message.images')",
    )?;
    for event in events {
        if event["kind"] != "user"
            || !event["body"]
                .as_str()
                .is_some_and(|s| s.ends_with("\n📷 Изображение"))
        {
            continue;
        }
        let target = event["thread_id"].as_str().unwrap_or_default();
        let Some((session, message, count)) = lookup
            .query_row(
                rusqlite::params![space, target, event["id"].as_str()],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()?
        else {
            continue;
        };
        let session = Uuid::parse_str(&session)?;
        event["images"] = Value::Array(
            (0..count)
                .map(|i| {
                    json!(format!(
                        "../api/chat/sessions/{session}/attachments/{message}/images/{i}"
                    ))
                })
                .collect(),
        );
    }
    Ok(())
}

// Use only the admitted run's public message range, not the whole session.
fn branch_steps(
    db: &Connection,
    space: &str,
    thread: &str,
    events: &mut [Value],
) -> anyhow::Result<Value> {
    let mut live = json!([]);
    if !db.table_exists(None, "runs")? || !db.table_exists(None, "submissions")? {
        return Ok(live);
    }
    let mut stmt=db.prepare("SELECT h.session_id,q.outcome_id,r.terminal,json_extract(r.payload,'$.history_start'),json_extract(r.payload,'$.history_len'),r.id
        FROM horizon_routes h JOIN horizon_requests q USING(session_id)
        JOIN submissions s ON s.request_id=q.request_id AND s.conversation_id=h.session_id
        JOIN runs r ON r.id=s.run_id AND r.session_id=h.session_id AND r.conversation_id=h.session_id
        WHERE h.timeline_id=?1 AND h.target=?2 GROUP BY r.id HAVING min(s.sequence) IS NOT NULL")?;
    let mut rows = stmt.query([space, thread])?;
    let mut session = None;
    while let Some(row) = rows.next()? {
        let id: String = row.get(1)?;
        let done: bool = row.get(2)?;
        let event = events.iter_mut().find(|e| e["id"] == id);
        if done && event.is_none() {
            continue;
        }
        let (Some(start), Some(end)) =
            (row.get::<_, Option<u32>>(3)?, row.get::<_, Option<u32>>(4)?)
        else {
            continue;
        };
        if session.is_none() {
            session = crate::agent::session::SqliteSessionStore::load_in_transaction(
                db,
                &row.get::<_, String>(0)?,
            )?;
        }
        let Some(history) = session.as_ref() else {
            continue;
        };
        let (start, end) = (start as usize, end as usize);
        if end > history.messages().len() {
            continue;
        }
        let run: String = row.get(5)?;
        let mut steps = Vec::new();
        for mut message in crate::web::chat_stream::project_history_range(history, start, end, true)
        {
            if message["role"] != "assistant" {
                continue;
            }
            if let Some(parts) = message["parts"].as_array_mut() {
                for mut part in parts.drain(..) {
                    let index = match part["type"].as_str() {
                        Some("text") => &part["message_index"],
                        Some("dynamic-tool") => &part["call_message"],
                        _ => continue,
                    };
                    if let Some(time) = index
                        .as_u64()
                        .and_then(|i| history.message_time(i as usize))
                    {
                        part["at"] = json!(time.timestamp_millis());
                    }
                    part["run_id"] = json!(run);
                    steps.push(part);
                }
            }
        }
        if let Some(e) = event {
            if steps.last().is_some_and(|p| p["text"] == e["body"]) {
                steps.pop();
            }
            if !steps.is_empty() {
                e["steps"] = Value::Array(steps);
            }
        } else if !done {
            live = Value::Array(steps);
        }
    }
    Ok(live)
}

fn page(
    db: &Connection,
    query: FeedQuery,
    limit: usize,
) -> anyhow::Result<Result<Value, StatusCode>> {
    let Some(space) = timeline(db)? else {
        return Ok(Err(StatusCode::NOT_FOUND));
    };
    let thread = query.thread.map(|id| id.to_string());
    // Enrollments from the first preview have no journal until the next enrollment/write.
    if !db.table_exists(None, "horizon_events")? {
        return Ok(if thread.is_some() {
            Err(StatusCode::NOT_FOUND)
        } else if query.after.is_some() {
            Err(StatusCode::CONFLICT)
        } else {
            Ok(
                json!({"events":[],"has_more":false,"cursor":null,"approval_history":[],"approval_decisions":[]}),
            )
        });
    }
    let scope = if let Some(id) = &thread {
        if !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM horizon_threads WHERE timeline_id=?1 AND id=?2)",
            [&space, id],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(Err(StatusCode::NOT_FOUND));
        }
        "e.thread_id=?2"
    } else {
        "e.in_feed"
    };
    let start = if let Some(after) = query.after {
        let sql = format!(
            "SELECT seq FROM horizon_events e WHERE e.timeline_id=?1 AND {scope} AND e.id=?3"
        );
        let Some(seq) = db
            .query_row(
                &sql,
                rusqlite::params![space, thread, after.to_string()],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
        else {
            return Ok(Err(StatusCode::CONFLICT));
        };
        seq
    } else {
        0
    };
    // Standalone journals can be read without the agent's run store.
    let (outcome_fields, outcome_join) = if db.table_exists(None, "submissions")?
        && db.table_exists(None, "runs")?
    {
        (
            "CASE s.status WHEN 'Cancelled' THEN 1 WHEN 'Unanswered' THEN 2 ELSE 0 END, CASE WHEN s.status='Done' THEN json_extract(run.live,'$.current.emotion') END,
             CASE WHEN s.status='Done' OR (s.status='Cancelled' AND e.body=json_extract(run.live,'$.current.text'))
                  THEN json_extract(run.live,'$.current.emotions') END",
            "LEFT JOIN horizon_requests result ON result.outcome_id=e.id
             LEFT JOIN submissions s ON s.request_id=result.request_id AND s.conversation_id=result.session_id
             LEFT JOIN runs run ON run.id=s.run_id AND run.conversation_id=s.conversation_id",
        )
    } else {
        ("0,NULL,NULL", "")
    };
    let sql = format!("SELECT e.id,e.seq,e.thread_id,t.title,e.kind,e.body,e.created_at,({IMPORTED}),
        parent.id,parent.kind,substr(parent.body,1,180),{outcome_fields},
        CASE WHEN json_valid(req.input) THEN json_extract(req.input,'$.text') END,
        EXISTS(SELECT 1 FROM horizon_requests q WHERE (q.message_id=e.id OR q.outcome_id=e.id)
            AND CASE WHEN json_valid(q.input) THEN json_extract(q.input,'$.lxmf') IS NOT NULL END)
        FROM horizon_events e LEFT JOIN horizon_threads t ON t.timeline_id=e.timeline_id AND t.id=e.thread_id
        LEFT JOIN horizon_requests req ON e.kind='user' AND req.message_id=e.id
        LEFT JOIN horizon_events parent ON parent.id=CASE WHEN json_valid(req.input) THEN json_extract(req.input,'$.reply_to') END
            AND parent.timeline_id=e.timeline_id AND parent.thread_id IS e.thread_id AND parent.seq<e.seq
        {outcome_join}
        WHERE e.timeline_id=?1 AND {scope} AND e.seq>?3 ORDER BY e.seq LIMIT ?4");
    let count = i64::try_from(limit + 1)?;
    let mut events = db.prepare(&sql)?.query_map(rusqlite::params![space, thread, start, count], |row| {
        let mut event=json!({
        "id":row.get::<_,String>(0)?,"seq":row.get::<_,i64>(1)?,"thread_id":row.get::<_,Option<String>>(2)?,
        "thread_title":row.get::<_,Option<String>>(3)?,"kind":row.get::<_,String>(4)?,
        "body":row.get::<_,String>(5)?,"created_at":row.get::<_,i64>(6)?
        });
        if row.get::<_,bool>(15)? {event["source"]=json!("lxmf");} else if row.get::<_,bool>(7)? {event["source"]=json!("telegram");}
        if let Some(id) = row.get::<_,Option<String>>(8)? {
            event["reply"] = json!({"id":id,"kind":row.get::<_,String>(9)?,"body":row.get::<_,String>(10)?});
        }
        match row.get::<_,i64>(11)? {
            1 => event["stopped"]=json!(true),
            2 => event["failed"]=json!(true),
            _ => {}
        }
        if let Some(emotion) = row.get::<_,Option<String>>(12)? {
            event["emotion"] = json!(emotion);
        }
        if let Some(raw) = row.get::<_,Option<String>>(13)?
            && let Ok(changes @ Value::Array(_)) = serde_json::from_str(&raw)
        {
            event["emotions"] = changes;
        }
        if let Some(text) = row.get::<_,Option<String>>(14)? {
            event["caption"] = json!(text);
            event["images"] = json!([]);
        }
        Ok(event)
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    let more = events.len() > limit;
    events.truncate(limit);
    let live_steps = if let Some(id) = &thread {
        if db.table_exists(None, "horizon_created")?
            && db.query_row(
                "SELECT EXISTS(SELECT 1 FROM horizon_created WHERE thread_id=?1)",
                [id],
                |r| r.get::<_, bool>(0),
            )?
        {
            for e in &mut events {
                {
                    let item = e;
                    assign_author(item);
                    if let Some(reply) = item.get_mut("reply") {
                        assign_author(reply);
                    }
                }
            }
        }
        branch_steps(db, &space, id, &mut events)?
    } else {
        if db.table_exists(None, "horizon_returns")? {
            let mut link=db.prepare("SELECT src.id,substr(src.body,1,180),e.thread_id,e.id,t.title FROM horizon_returns r
                JOIN horizon_requests reply ON reply.request_id=r.reply AND reply.outcome_id=?2
                JOIN horizon_requests parent ON parent.request_id=r.parent
                JOIN horizon_events src ON src.id=parent.message_id AND src.timeline_id=?1
                JOIN horizon_requests task ON task.request_id=r.task
                JOIN horizon_events e ON e.id=task.outcome_id AND e.timeline_id=?1
                JOIN horizon_threads t ON t.id=e.thread_id AND t.timeline_id=?1")?;
            for e in events.iter_mut().filter(|e| e["kind"] == "assistant") {
                if let Some((id, body, thread, outcome, title)) = link
                    .query_row(rusqlite::params![space, e["id"].as_str()], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                        ))
                    })
                    .optional()?
                {
                    e["reply"] = json!({"id":id,"kind":"user","body":body});
                    e["links"] = json!([{"thread_id":thread,"id":outcome,"thread_title":title}]);
                }
            }
        }
        // A direct continuation quotes its own input, never the first assignment.
        let mut direct = db.prepare(
            "SELECT src.id,substr(src.body,1,180) FROM horizon_requests q
            JOIN horizon_events src ON src.id=q.message_id AND src.kind='user'
            WHERE q.outcome_id=?1 AND src.timeline_id=?2 AND src.thread_id=?3
            AND EXISTS(SELECT 1 FROM horizon_events prev WHERE prev.timeline_id=src.timeline_id
                AND prev.thread_id=src.thread_id AND prev.kind='outcome' AND prev.seq<src.seq)",
        )?;
        for e in events.iter_mut().filter(|e| e["kind"] == "outcome") {
            if let Some((id, body)) = direct
                .query_row(
                    rusqlite::params![e["id"].as_str(), space, e["thread_id"].as_str()],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()?
            {
                e["reply"] = json!({"id":id,"kind":"user","body":body});
            }
        }
        if db.table_exists(None, "horizon_created")? {
            // Match each dispatch by request, including subsequent runs of the same thread.
            // Empty discussions have no worker request, only their original creation record.
            let dispatched = if db.table_exists(None, "horizon_returns")? {
                "SELECT p.outcome_id,src.id,substr(src.body,1,180) FROM horizon_returns r
                 JOIN horizon_requests task ON task.request_id=r.task
                 JOIN horizon_requests p ON p.request_id=r.parent
                 JOIN horizon_events src ON src.id=p.message_id AND src.timeline_id=?1
                 JOIN horizon_routes h ON h.session_id=task.session_id AND h.timeline_id=?1 AND h.target=?2
                 WHERE ?3 IN (task.accepted_id,task.outcome_id) UNION ALL "
            } else {
                ""
            };
            let mut parent=db.prepare(&format!("{dispatched}SELECT q.outcome_id,source.id,substr(source.body,1,180)
                FROM horizon_created c JOIN submissions s ON s.run_id=c.run_id
                JOIN horizon_requests q ON q.request_id=s.request_id AND q.session_id=s.conversation_id
                JOIN horizon_routes h ON h.session_id=q.session_id AND h.timeline_id=?1 AND h.target=''
                JOIN horizon_events source ON source.id=q.message_id AND source.timeline_id=h.timeline_id
                WHERE c.thread_id=?2 AND ?3=(SELECT id FROM horizon_events WHERE timeline_id=?1 AND thread_id=?2 AND kind='accepted' ORDER BY seq LIMIT 1)
                LIMIT 1"))?;
            for e in events
                .iter_mut()
                .filter(|e| matches!(e["kind"].as_str(), Some("accepted" | "outcome")))
            {
                if let Some((answer, id, body)) = parent
                    .query_row(
                        rusqlite::params![space, e["thread_id"].as_str(), e["id"].as_str()],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                            ))
                        },
                    )
                    .optional()?
                {
                    if e["kind"] == "accepted" {
                        e["parent_answer"] = json!(answer);
                    } else if e["failed"] == true || e["stopped"] == true {
                        e["reply"] = json!({"id":id,"kind":"user","body":body});
                    }
                }
            }
        }
        json!([])
    };
    image_previews(db, &space, &mut events)?;
    let cursor = events
        .last()
        .map(|event| event["id"].clone())
        .unwrap_or_else(|| json!(query.after));
    let questions = questions(db, &space, thread.as_deref(), None)?
        .into_iter()
        .map(|(_, q)| q)
        .collect::<Vec<_>>();
    // Clients keep the final snapshot across pages and empty incremental polls.
    let through = events
        .last()
        .and_then(|e| e["seq"].as_i64())
        .unwrap_or(start);
    let (decisions, history) =
        super::horizon_control::reviewed_calls(db, &space, thread.as_deref(), through)?;
    Ok(Ok(json!({
        "events":events, "live_steps":live_steps, "has_more":more, "cursor":cursor,
        "questions":questions, "active_runs":super::horizon_control::feed_runs(db,&space,thread.as_deref())?,
        "approval_decisions":decisions, "approval_history":history, "unread":unread(db,&space)?
    })))
}

pub(super) async fn feed(
    Extension(state): Extension<WebState>,
    Query(query): Query<FeedQuery>,
) -> Result<Json<Value>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    chat.sessions
        .with_connection(move |db| {
            // Read pending actions and decisions from the same snapshot.
            let tx = db.transaction()?;
            page(&tx, query, 50)
        })
        .await
        .map_err(internal)?
        .map(Json)
        .map_err(IntoResponse::into_response)
}

#[test]
fn horizon_enrollment_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.db");
    let mut db = Connection::open(&path).unwrap();
    assert_eq!(timeline(&db).unwrap(), None);
    assert!(!db.table_exists(None, "horizon_timeline").unwrap());
    let id = enable(&mut db).unwrap().unwrap();
    drop(db);
    let db = Connection::open(path).unwrap();
    assert_eq!(timeline(&db).unwrap(), Some(id));
}

#[test]
fn horizon_feed_projects_two_threads_without_copying_events() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("timeline.db");
    let mut db = Connection::open(&path)?;
    let space = enable(&mut db)?.unwrap();
    let invalid = "AAAAAAAA-AAAA-AAAA-AAAA-AAAAAAAAAAAA";
    assert!(
        db.execute(
            "INSERT INTO horizon_threads VALUES(?1,?2,'Title')",
            [&space, invalid]
        )
        .is_err()
    );
    let a = uuid::Uuid::new_v4();
    let b = uuid::Uuid::new_v4();
    for (id, title) in [(a, "First"), (b, "Second")] {
        db.execute(
            "INSERT INTO horizon_threads(timeline_id,id,title) VALUES(?1,?2,?3)",
            rusqlite::params![space, id.to_string(), title],
        )?;
    }
    let mut ids = vec![];
    for (thread, kind) in [
        (Some(a), "accepted"),
        (Some(b), "accepted"),
        (Some(a), "progress"),
        (None, "user"),
        (Some(b), "needs_user"),
        (Some(a), "material_change"),
        (Some(b), "user"),
        (Some(a), "outcome"),
    ] {
        let id = uuid::Uuid::new_v4();
        ids.push(id);
        for expected in [1, 0] {
            assert_eq!(db.execute("INSERT INTO horizon_events(timeline_id,id,thread_id,kind,body) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(id) DO NOTHING",rusqlite::params![space,id.to_string(),thread.map(|t|t.to_string()),kind,kind])?,expected);
        }
    }
    drop(db);
    let db = Connection::open(path)?;
    let read = |thread, after| page(&db, FeedQuery { thread, after }, 3).unwrap();
    let first = read(None, None).unwrap();
    assert_eq!(first["has_more"], true);
    assert_eq!(first["events"][2]["id"], json!(ids[3]));
    assert!(first["events"][2]["thread_id"].is_null());
    assert_eq!(first["cursor"], json!(ids[3]));
    let end = read(None, Some(ids[3])).unwrap();
    assert_eq!(end["has_more"], false);
    assert_eq!(end["events"][0]["id"], json!(ids[4]));
    assert_eq!(end["events"][1]["id"], json!(ids[5]));
    assert_eq!(end["events"][2]["thread_title"], "First");
    let detail = read(Some(a), Some(ids[0])).unwrap();
    assert_eq!(detail["events"][0]["id"], json!(ids[2]));
    assert_eq!(detail["events"][2], end["events"][2]);
    assert_eq!(
        read(Some(b), Some(ids[0])).unwrap_err(),
        StatusCode::CONFLICT
    );
    assert_eq!(read(None, Some(ids[2])).unwrap_err(), StatusCode::CONFLICT);
    Ok(())
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Message {
    request_id: Uuid,
    text: String,
    thread: Option<Uuid>,
    reply_to: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    independent: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    new_thread: Option<bool>,
}

fn assign_author(e: &mut Value) {
    match e["kind"].as_str() {
        Some("assistant") => e["author"] = json!("kodrik"),
        Some("outcome") => e["author"] = json!("worker"),
        Some("user") => e["author"] = json!("user"),
        _ => {}
    }
}

fn resolve(
    db: &Connection,
    space: &str,
    m: &Message,
) -> anyhow::Result<Result<String, StatusCode>> {
    let create = m.new_thread == Some(true);
    if create && (m.thread.is_some() || m.reply_to.is_some() || m.independent == Some(true)) {
        return Ok(Err(StatusCode::CONFLICT));
    }
    if m.independent == Some(true) {
        if m.thread.is_some() || m.reply_to.is_some() {
            return Ok(Err(StatusCode::CONFLICT));
        }
        return Ok(Ok(String::new()));
    }
    let explicit = m.thread.map(|t| t.to_string());
    if let Some(reply) = m.reply_to {
        let linked=db.query_row("SELECT coalesce(thread_id,'') FROM horizon_events WHERE timeline_id=?1 AND id=?2 AND kind IN ('user','assistant','accepted','outcome')",rusqlite::params![space,reply.to_string()],|r|r.get::<_,String>(0)).optional()?;
        let Some(target) = linked else {
            return Ok(Err(StatusCode::NOT_FOUND));
        };
        if explicit.is_some_and(|id| id != target) {
            return Ok(Err(StatusCode::CONFLICT));
        }
        return Ok(Ok(target));
    }
    if let Some(id) = explicit {
        if !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM horizon_routes WHERE timeline_id=?1 AND target=?2)",
            rusqlite::params![space, id],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(Err(StatusCode::NOT_FOUND));
        }
        return Ok(Ok(id));
    }
    if create {
        let id = Uuid::new_v4().to_string();
        db.execute(
            "INSERT INTO horizon_threads(timeline_id,id,title) VALUES(?1,?2,?3)",
            rusqlite::params![
                space,
                id,
                m.text.trim().chars().take(72).collect::<String>()
            ],
        )?;
        return Ok(Ok(id));
    }
    Ok(Ok(String::new()))
}

pub(super) async fn send(
    Extension(state): Extension<WebState>,
    request: super::Request,
) -> Result<Json<Value>, Response> {
    use crate::web::chat_upload;
    use axum::extract::FromRequest;
    let (m, uploads) = if chat_upload::is_multipart(&request) {
        chat_upload::parse_form::<Message>(request, true).await?
    } else {
        (
            Json::<Message>::from_request(request, &())
                .await
                .map_err(IntoResponse::into_response)?
                .0,
            vec![],
        )
    };
    if (m.text.trim().is_empty() && uploads.is_empty())
        || m.text.len() > 65536
        || m.text.trim_start().starts_with('/')
    {
        return Err(StatusCode::BAD_REQUEST.into_response());
    }
    let chat = state.chat().map_err(IntoResponse::into_response)?.clone();
    submit(chat, m, uploads, None, None).await
}

use crate::web::auth::devices::DeviceIdentity;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RadioText {
    text: String,
}

fn radio_id(device: &DeviceIdentity, id: Uuid) -> Result<Uuid, Response> {
    use sha2::{Digest, Sha256};
    if device.account.is_some() {
        return Err(StatusCode::FORBIDDEN.into_response());
    }
    let hash = Sha256::digest(format!("horizon:lxmf:{}:{id}", device.device_id));
    Ok(Uuid::from_bytes(hash[..16].try_into().unwrap()))
}

pub(super) async fn lxmf_send(
    Extension(state): Extension<WebState>,
    Extension(device): Extension<DeviceIdentity>,
    axum::extract::Path(id): axum::extract::Path<Uuid>,
    Json(RadioText { text }): Json<RadioText>,
) -> Result<Json<Value>, Response> {
    let request_id = radio_id(&device, id)?;
    if text.trim().is_empty()
        || text.trim_start().starts_with('/')
        || text.len() > 8192
        || text.chars().count() > 4000
    {
        return Err(StatusCode::BAD_REQUEST.into_response());
    }
    let chat = state.chat().map_err(IntoResponse::into_response)?.clone();
    let m = Message {
        request_id,
        text,
        thread: None,
        reply_to: None,
        independent: Some(true),
        new_thread: None,
    };
    let _ = submit(chat, m, vec![], None, Some(device.device_id)).await?;
    Ok(Json(json!({"request_id":id})))
}

pub(super) async fn lxmf_result(
    Extension(state): Extension<WebState>,
    Extension(device): Extension<DeviceIdentity>,
    axum::extract::Path(id): axum::extract::Path<Uuid>,
) -> Result<Json<Value>, Response> {
    let request = radio_id(&device, id)?.to_string();
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let result=chat.sessions.with_connection(move |db|{
        let Some(space)=timeline(db)? else{return Ok(None)};
        Ok(db.query_row("SELECT e.body FROM horizon_requests q JOIN horizon_routes r USING(session_id)
        LEFT JOIN horizon_events e ON e.id=q.outcome_id AND e.timeline_id=r.timeline_id AND e.kind='assistant' AND e.thread_id IS NULL
        WHERE r.timeline_id=?1 AND r.target='' AND q.request_id=?2 AND json_extract(q.input,'$.lxmf')=?3",
        [space,request,device.device_id.to_string()], |r|r.get::<_,Option<String>>(0)).optional()?)
    }).await.map_err(internal)?.ok_or_else(||StatusCode::NOT_FOUND.into_response())?;
    Ok(Json(json!({"request_id":id,"answer":result})))
}

async fn submit(
    chat: super::Chat,
    m: Message,
    uploads: Vec<crate::web::chat_upload::Upload>,
    telegram: Option<(String, crate::gateway::IncomingMessage)>,
    lxmf: Option<Uuid>,
) -> Result<Json<Value>, Response> {
    let received = std::time::Instant::now();
    use crate::agent::inbox::{
        AdmissionRejected, BusyMode, SubmissionRequest, SubmissionStatus, admit_submission,
    };
    use crate::web::chat_upload;
    tokio::spawn(async move {
        let directory=chat.attachment_directory.clone();
        let mut runs=chat.runs.lock().await;
        let locked=std::time::Instant::now();
        let active=runs.clone();
        let runner=chat.runner.clone();
        let (session,target,message_id,record,recipient)=chat.sessions.with_connection(move |db|{
            let tx=db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let Some(space)=timeline(&tx)? else{return Ok(Err(StatusCode::NOT_FOUND))};
            if !tx.table_exists(None,"horizon_events")? {tx.execute_batch(include_str!("horizon.sql"))?;}
            tx.execute_batch(include_str!("horizon_finish.sql"))?;
            if let Some((key,_))=&telegram {
                tx.execute_batch(include_str!("horizon_link.sql"))?;
                tx.execute("INSERT OR IGNORE INTO horizon_link VALUES(?1)",[key])?;
            }
            let request=m.request_id.to_string();
            // File content participates in the existing submission hash, not the event journal.
            let mut uploads=Some(uploads);
            let mut saved=None;
            let mut body=m.text.clone();
            let payload=if let Some(device)=lxmf {json!({"lxmf":device,"text":m.text}).to_string()}else if let Some((key,_))=&telegram {json!({"telegram":key,"text":m.text}).to_string()}else{serde_json::to_string(&m)?};
            let old=tx.query_row("SELECT q.session_id,coalesce(e.thread_id,r.target),q.message_id,q.input FROM horizon_requests q JOIN horizon_routes r USING(session_id) LEFT JOIN horizon_events e ON e.id=q.message_id WHERE q.request_id=?1 AND r.timeline_id=?2",[&request,&space],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?))).optional()?;
            let replay = old.is_some();
            let (session,target,message_id)=if let Some((session,target,id,saved))=old {
                if payload!=saved{return Ok(Err(StatusCode::CONFLICT))}
                (session,target,id)
            }else{
                let target=match resolve(&tx,&space,&m)? {Ok(t)=>t,Err(e)=>return Ok(Err(e))};
                let to_kodrik=if let Some(reply)=m.reply_to { !target.is_empty() && tx.query_row("SELECT EXISTS(SELECT 1 FROM horizon_events WHERE timeline_id=?1 AND thread_id=?2 AND id=?3 AND kind='assistant')",[&space,&target,&reply.to_string()],|r|r.get::<_,bool>(0))? }else{false};
                let route=if to_kodrik {String::new()}else{target.clone()};
                let session=route_session(&tx,&space,&route)?;
                if !target.is_empty() && active.len()>=4 && !active.contains(&session){return Ok(Err(StatusCode::TOO_MANY_REQUESTS))}
                let files=match chat_upload::Attachments::save(&directory.join(&session),uploads.take().unwrap()) {Ok(v)=>v,Err(_)=>return Ok(Err(StatusCode::BAD_REQUEST))};
                for file in &files.files {body.push_str(&format!("\n📎 {}",file.filename));}
                for _ in &files.images {body.push_str("\n📷 Изображение");}
                saved=Some(files);
                let id=Uuid::new_v4().to_string();
                let accepted=(!route.is_empty()).then(||Uuid::new_v4().to_string());
                tx.execute("INSERT INTO horizon_requests VALUES(?1,?2,?3,?4,?5,?6)",rusqlite::params![request,session,payload,id,Uuid::new_v4().to_string(),accepted])?;
                for (event,kind) in [(Some(&id),"user"),(accepted.as_ref(),"accepted")] {
                    if let Some(event)=event {tx.execute("INSERT INTO horizon_events(timeline_id,id,thread_id,kind,body) VALUES(?1,?2,nullif(?3,''),?4,?5)",rusqlite::params![space,event,target,kind,if kind=="user"{body.as_str()}else{"Принято"}])?;}
                }
                (session,target,id)
            };
            if !tx.query_row("SELECT EXISTS(SELECT 1 FROM active_sessions WHERE conversation_id=?1 AND session_id=?1)",[&session],|r|r.get::<_,bool>(0))? {return Ok(Err(StatusCode::NOT_FOUND))}
            let recipient=if target.is_empty() || tx.query_row("SELECT target='' FROM horizon_routes WHERE session_id=?1",[&session],|r|r.get::<_,bool>(0))? {"kodrik"}else{"worker"};
            let mut text=m.text.clone();
            if !target.is_empty() && tx.table_exists(None,"horizon_created")? && tx.query_row("SELECT EXISTS(SELECT 1 FROM horizon_created WHERE thread_id=?1)",[&target],|r|r.get::<_,bool>(0))? {
                let quote=if let Some(reply)=m.reply_to {Some(tx.query_row("SELECT substr(body,1,4096) FROM horizon_events WHERE timeline_id=?1 AND thread_id=?2 AND id=?3",[&space,&target,&reply.to_string()],|r|r.get::<_,String>(0))?)}else{None};
                if !text.trim_start().starts_with('/') {text=json!({"author":"user","to":recipient,"quote":quote,"text":text}).to_string();}
            }
            if let Some(reply)=m.reply_to && let Some(quote)=tx.query_row(&format!("SELECT e.body FROM horizon_events e WHERE e.timeline_id=?1 AND e.id=?2 AND {IMPORTED}"),[&space,&reply.to_string()],|r|r.get::<_,String>(0)).optional()? {
                text=format!("Цитата из Telegram: {}\n\nОтвет пользователя: {}",serde_json::to_string(&quote)?,text);
            }
            let mut input=crate::gateway::IncomingMessage::new(crate::gateway::InterfaceId("web".into()),&session,&text);
            let mut files=match saved { Some(files)=>files,None=>match chat_upload::Attachments::save(&directory.join(&session),uploads.unwrap()){Ok(v)=>v,Err(_)=>return Ok(Err(StatusCode::BAD_REQUEST))} };
            input.files=files.files.clone();
            input.images=std::mem::take(&mut files.images);
            if let Some((_,msg))=telegram {
                input.text=msg.text;
                input.files=msg.files;
                input.images=msg.images;
            }
            if lxmf.is_some() {
                input.text=format!("[Только для этого ответа: LXMF через Reticulum, узкая полоса. Обычный текст на языке пользователя, желательно до 500 знаков. URL без Markdown. Без файлов, кнопок и медиа.]\n{}",m.text);
            }
            input.request_id=request;
            let mode = if replay {
                // A retry must hash with the original policy, including pre-upgrade requests.
                let Some(payload) = tx.query_row("SELECT payload FROM submissions WHERE conversation_id=?1 AND request_id=?2",rusqlite::params![session,input.request_id],|r|r.get::<_,Vec<u8>>(0)).optional()? else {
                    return Ok(Err(StatusCode::CONFLICT));
                };
                serde_json::from_slice::<crate::agent::inbox::SubmissionRecord>(&payload)?.request.mode
            } else if lxmf.is_some() || text.trim_start().starts_with('/') {
                BusyMode::FollowUp
            } else if recipient=="worker" {
                BusyMode::Steer
            } else if target.is_empty() && m.reply_to.is_none() {
                BusyMode::HorizonBurst
            } else {
                BusyMode::FollowUp
            };
            let mut submission=SubmissionRequest::new(&super::web_conversation(&session),input,mode);
            runner.prepare_submission(&mut submission);
            let hash=submission.hash()?;
            let record=admit_submission(&tx,submission,hash,Some(&session))?;
            // Never repair a partial journal by scheduling the original action again.
            if record.duplicate != replay || replay && !tx.query_row("SELECT EXISTS(SELECT 1 FROM horizon_events WHERE id=?1)",[&message_id],|r|r.get::<_,bool>(0))? {return Ok(Err(StatusCode::CONFLICT))}
            tx.commit()?;
            files.retain_accepted(&record.request.message.files);
            Ok(Ok((session,target,message_id,record,recipient)))
        }).await.map_err(|e|if e.is::<AdmissionRejected>(){StatusCode::CONFLICT.into_response()}else{internal(e)})?.map_err(|status|super::error(status,"Проверьте адресата и ответьте на конкретное сообщение"))?;
        log::info!("horizon_latency submission={} lock_ms={} admission_db_ms={}", record.id,locked.duration_since(received).as_millis(),locked.elapsed().as_millis());
        if record.status==SubmissionStatus::Queued && runs.insert(session.clone()) {
            let worker=chat.clone();let id=super::web_conversation(&session);tokio::spawn(async move{worker.work(id,false).await;});
        }
        Ok(Json(json!({"session_id":session,"thread_id":(!target.is_empty()).then_some(target),"message_id":message_id,"request_id":record.request.request_id,"run_id":record.run_id,"recipient":recipient})))
    }).await.map_err(|e|internal(e.into()))?
}

fn questions(
    db: &Connection,
    space: &str,
    thread: Option<&str>,
    id: Option<Uuid>,
) -> anyhow::Result<Vec<(String, Value)>> {
    if !db.table_exists(None, "async_questions")? || !db.table_exists(None, "horizon_routes")? {
        return Ok(vec![]);
    }
    let mut stmt = db.prepare(
        "SELECT q.session_id,q.payload,nullif(h.target,''),t.title
        FROM async_questions q JOIN horizon_routes h ON h.session_id=q.session_id
        JOIN active_sessions a ON a.session_id=q.session_id AND a.conversation_id=q.session_id
        JOIN sessions s ON s.id=q.session_id
        LEFT JOIN horizon_threads t ON t.id=h.target AND t.timeline_id=h.timeline_id
        WHERE h.timeline_id=?1 AND (?2 IS NULL OR h.target=?2) AND (?3 IS NULL OR q.id=?3)
        AND q.recipient='web' AND NOT EXISTS(SELECT 1 FROM run_controls WHERE run_id=q.run_id)
        AND json_extract(s.payload,'$.generation')=json_extract(q.payload,'$.generation')
        AND EXISTS(SELECT 1 FROM submissions b JOIN horizon_requests m ON m.request_id=b.request_id
          WHERE b.run_id=q.run_id AND b.conversation_id=q.session_id AND m.session_id=q.session_id)
        ORDER BY q.rowid",
    )?;
    let mut rows = stmt.query(rusqlite::params![space, thread, id.map(|v| v.to_string())])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let pending: crate::agent::tools::ask_user::PendingQuestion =
            serde_json::from_slice(&row.get::<_, Vec<u8>>(1)?)?;
        out.push((row.get(0)?,json!({"id":pending.id,"prompt":pending.question.prompt,"options":pending.question.options,"thread_id":row.get::<_,Option<String>>(2)?,"thread_title":row.get::<_,Option<String>>(3)?})));
    }
    Ok(out)
}

pub(super) async fn answer(
    Extension(state): Extension<WebState>,
    super::Path(id): super::Path<Uuid>,
    Json(answer): Json<crate::agent::tools::ask_user::Answer>,
) -> Result<Json<Value>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?.clone();
    tokio::spawn(async move {
        let _guard = chat.horizon_link.lock().await;
        let (session, q) = chat
            .sessions
            .with_connection(move |db| {
                let Some(space) = timeline(db)? else {
                    return Ok(None);
                };
                Ok(questions(db, &space, None, Some(id))?.pop())
            })
            .await
            .map_err(internal)?
            .ok_or_else(|| StatusCode::CONFLICT.into_response())?;
        match &answer {
            crate::agent::tools::ask_user::Answer::Choice { index }
                if q["options"].get(*index).is_some() =>
            {
                ()
            }
            crate::agent::tools::ask_user::Answer::Text { text }
                if (1..=4000).contains(&text.trim().chars().count()) =>
            {
                ()
            }
            _ => return Err(StatusCode::BAD_REQUEST.into_response()),
        }
        chat.accept_question(session, id, "web", answer).await?;
        Ok(Json(json!({})))
    })
    .await
    .map_err(|e| internal(e.into()))?
}

impl super::Chat {
    pub(crate) fn horizon_destination(&self) -> Option<(String, String)> {
        self.users.as_ref()?.owner_telegram()
    }
    fn link_key(&self) -> Option<String> {
        let (interface, user) = self.horizon_destination()?;
        Some(format!("{interface}:{user}:{user}"))
    }
}

fn linked(db: &Connection, key: &str) -> anyhow::Result<bool> {
    Ok(db.table_exists(None, "horizon_link")?
        && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM horizon_link WHERE recipient=?1)",
            [key],
            |r| r.get(0),
        )?)
}

async fn link_status(chat: &super::Chat, id: Option<String>) -> Result<Json<Value>, Response> {
    let mut state = json!({"timeline_id":id});
    if chat.link_key().is_some() {
        state["telegram_available"] = json!(true);
        state["telegram_messages"] = json!(id.is_some());
    }
    Ok(Json(state))
}

use crate::agent::tools::ask_user::{Answer, PendingQuestion};

impl super::Chat {
    // Serialize publication, binding and revocation without holding SQLite over network I/O.
    pub(crate) async fn publish_horizon<F, Fut>(&self, send: F) -> anyhow::Result<bool>
    where
        F: FnOnce(PendingQuestion) -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<i32>>,
    {
        let Some(key) = self.link_key() else {
            return Ok(false);
        };
        let _guard = self.horizon_link.lock().await;
        let recipient = key.clone();
        let pending=self.sessions.with_connection(move|db|{
            if !linked(db,&recipient)? {return Ok(None)}
            let Some(space)=timeline(db)? else{return Ok(None)};
            let mut stmt=db.prepare("SELECT q.id,q.payload FROM horizon_notifications n JOIN async_questions q ON q.id=n.question_id WHERE n.recipient=?1 AND n.message_id IS NULL ORDER BY n.rowid")?;
            let mut rows=stmt.query([recipient])?;
            while let Some(row)=rows.next()? {
                let id=Uuid::parse_str(&row.get::<_,String>(0)?)?;
                if !questions(db,&space,None,Some(id))?.is_empty(){
                    return Ok(Some(serde_json::from_slice::<PendingQuestion>(&row.get::<_,Vec<u8>>(1)?)?))
                }
            }
            Ok(None)
        }).await?;
        let Some(q) = pending else { return Ok(false) };
        let id = q.id.to_string();
        let message = send(q).await?;
        anyhow::ensure!(message > 0, "Invalid Telegram message id");
        self.sessions.with_connection(move|db|Ok(db.execute("UPDATE horizon_notifications SET message_id=?1 WHERE question_id=?2 AND recipient=?3 AND message_id IS NULL",rusqlite::params![message,id,key])?==1)).await
    }

    pub(crate) async fn answer_horizon(
        &self,
        recipient: &str,
        message: i32,
        expected: Option<Uuid>,
        answer: Answer,
    ) -> anyhow::Result<bool> {
        if self.link_key().as_deref() != Some(recipient) {
            return Ok(false);
        }
        let _guard = self.horizon_link.lock().await;
        let key = recipient.to_owned();
        let target=self.sessions.with_connection(move|db|{
            if !linked(db,&key)? {return Ok(None)}
            let Some(space)=timeline(db)? else{return Ok(None)};
            let Some(raw)=db.query_row("SELECT question_id FROM horizon_notifications WHERE recipient=?1 AND message_id=?2",rusqlite::params![key,message],|r|r.get::<_,String>(0)).optional()? else{return Ok(None)};
            let id=Uuid::parse_str(&raw)?;
            if expected.is_some_and(|v|v!=id){return Ok(None)}
            Ok(questions(db,&space,None,Some(id))?.pop().map(|(session,_)|(session,id)))
        }).await?;
        let Some((session, id)) = target else {
            return Ok(false);
        };
        Ok(self
            .accept_question(session, id, "web", answer)
            .await
            .is_ok())
    }
}

fn unread(db: &Connection, space: &str) -> anyhow::Result<i64> {
    let watermark = if db.table_exists(None, "horizon_read")? {
        db.query_row(
            "SELECT seq FROM horizon_read WHERE timeline_id=?1",
            [space],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .unwrap_or(0)
    } else {
        0
    };
    // Branch outcomes update the link; only a main answer is a new message.
    Ok(db.query_row(
        "SELECT count(*) FROM horizon_events WHERE timeline_id=?1 AND in_feed
         AND seq>?2 AND thread_id IS NULL AND kind='assistant'",
        rusqlite::params![space, watermark],
        |r| r.get(0),
    )?)
}
#[derive(serde::Deserialize)]
pub(super) struct Read {
    event_id: Uuid,
}
pub(super) async fn read(
    Extension(state): Extension<WebState>,
    Json(input): Json<Read>,
) -> Result<Json<Value>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let count=chat.sessions.with_connection(move|db|{
 let tx=db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
 let Some(space)=timeline(&tx)? else{return Ok(None)};
 if !tx.table_exists(None,"horizon_events")?{return Ok(None)}
 let Some(seq)=tx.query_row("SELECT seq FROM horizon_events WHERE timeline_id=?1 AND id=?2 AND in_feed",[&space,&input.event_id.to_string()],|r|r.get::<_,i64>(0)).optional()? else{return Ok(None)};
 tx.execute_batch("CREATE TABLE IF NOT EXISTS horizon_read(timeline_id TEXT PRIMARY KEY,seq INTEGER NOT NULL)")?;
 tx.execute("INSERT INTO horizon_read VALUES(?1,?2) ON CONFLICT(timeline_id) DO UPDATE SET seq=max(seq,excluded.seq)",rusqlite::params![space,seq])?;
 let count=unread(&tx,&space)?;tx.commit()?;Ok(Some(count))
 }).await.map_err(internal)?.ok_or_else(||StatusCode::NOT_FOUND.into_response())?;
    Ok(Json(json!({"unread":count})))
}

#[tokio::test]
async fn horizon_sent_photo_history() {
    use reqwest::Method;
    let f = crate::web::chat_tests::Fixture::configured(None, "127.0.0.1:0").await;
    f.request(Method::POST, "horizon")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let photo = crate::agent::image::tests::sample(image::ImageFormat::Png);
    for caption in ["", "Task: compare 📷 Изображение"] {
        let payload = json!({"text":caption,"request_id":Uuid::new_v4()});
        let mut body =
            format!("--h\r\nContent-Disposition: form-data; name=\"payload\"\r\n\r\n{payload}\r\n")
                .into_bytes();
        for _ in 0..2 {
            body.extend_from_slice(b"--h\r\nContent-Disposition: form-data; name=\"file\"; filename=\"photo.png\"\r\nContent-Type: image/png\r\n\r\n");
            body.extend_from_slice(&photo);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(b"--h--\r\n");
        let ack: Value = f
            .request(Method::POST, "horizon/messages")
            .header("content-type", "multipart/form-data; boundary=h")
            .body(body)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let session = ack["session_id"].as_str().unwrap();
        f.idle(session).await;
        let path = match ack["thread_id"].as_str() {
            Some(thread) => format!("horizon/feed?thread={thread}"),
            None => "horizon/feed".into(),
        };
        let page: Value = f
            .request(Method::GET, &path)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let event = page["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == ack["message_id"])
            .unwrap();
        assert_eq!(event["id"], ack["message_id"]);
        assert_eq!(event["caption"], caption);
        assert_eq!(event["images"].as_array().unwrap().len(), 2, "{event}");
        for i in 0..2 {
            let url = event["images"][i]
                .as_str()
                .unwrap()
                .strip_prefix("../api/chat/")
                .unwrap();
            assert!(url.starts_with(&format!("sessions/{session}/attachments/")));
            assert!(url.ends_with(&format!("/images/{i}")));
            let response = f.request(Method::GET, url).send().await.unwrap();
            assert_eq!(response.bytes().await.unwrap(), photo);
        }
    }
}

#[test]
fn horizon_plain_prefixes() {
    let mut db = Connection::open_in_memory().unwrap();
    let space = enable(&mut db).unwrap().unwrap();
    for text in [
        "Задача: отпуск",
        "task: directions",
        "Настрой узел",
        "Research x",
    ] {
        let msg = serde_json::from_value(json!({"text":text,"request_id":Uuid::new_v4()})).unwrap();
        assert_eq!(resolve(&db, &space, &msg).unwrap().unwrap(), "", "{text}");
    }
}

#[test]
fn horizon_instant_result_stays_in_branch() {
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE submissions(request_id TEXT,conversation_id TEXT,status TEXT,run_id TEXT,payload TEXT); CREATE TABLE runs(id TEXT,conversation_id TEXT,live TEXT);").unwrap();
    let space = enable(&mut db).unwrap().unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO horizon_threads VALUES(?1,?2,'test')",
        [&space, &id],
    )
    .unwrap();
    db.execute(
        "INSERT INTO horizon_routes VALUES(?1,?2,'s')",
        [&space, &id],
    )
    .unwrap();
    db.execute(
        "INSERT INTO horizon_requests VALUES('q','s','{}','m',?1,?2)",
        [
            uuid::Uuid::new_v4().to_string(),
            uuid::Uuid::new_v4().to_string(),
        ],
    )
    .unwrap();
    db.execute(
        "INSERT INTO submissions VALUES('q','s','Running','r','{}')",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO horizon_events(timeline_id,id,thread_id,kind,body) SELECT ?1,accepted_id,?2,'accepted','started' FROM horizon_requests",[&space,&id]).unwrap();
    db.execute("UPDATE submissions SET status='Done'", [])
        .unwrap();
    let kinds: String = db
        .query_row(
            "SELECT group_concat(kind,',' ORDER BY seq) FROM horizon_events",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kinds, "accepted,outcome");
}

// The result event is durable. Consume it and enqueue its main-session turn
// atomically, including after a crash between the branch commit and wakeup.
pub(super) async fn return_results(chat: &super::Chat) {
    use crate::agent::inbox::{BusyMode, SubmissionRequest, admit_submission};
    use rusqlite::params;
    let runner = chat.runner.clone();
    let result=chat.sessions.with_connection(move |db| {
        if !db.table_exists(None,"horizon_returns")? {return Ok(None)}
        let tx=db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(space)=timeline(&tx)? else{return Ok(None)};
        let mut wake=None;
        let mut stmt=tx.prepare("SELECT r.task,p.session_id,src.body,e.body,e.thread_id FROM horizon_returns r
            JOIN horizon_requests q ON q.request_id=r.task
            JOIN horizon_requests p ON p.request_id=r.parent
            JOIN horizon_routes h ON h.session_id=p.session_id AND h.target='' AND h.timeline_id=?1
            JOIN active_sessions a ON a.session_id=h.session_id AND a.conversation_id=h.session_id
            JOIN horizon_events src ON src.id=p.message_id AND src.timeline_id=?1
            JOIN horizon_events ack ON ack.id=p.outcome_id AND ack.timeline_id=?1 AND ack.kind='assistant'
            JOIN horizon_events e ON e.id=q.outcome_id AND e.timeline_id=?1 AND e.kind='outcome'
            JOIN submissions s ON s.request_id=q.request_id AND s.conversation_id=q.session_id AND s.status='Done'
            WHERE r.reply IS NULL ORDER BY e.seq LIMIT 16")?;
        let pending=stmt.query_map([&space],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?)))?.collect::<Result<Vec<_>,_>>()?;
        drop(stmt);
        for (task,session,original,result,thread) in pending {
            let history=crate::agent::tools::create_thread::recent(&tx,&space,&thread,i64::MAX)?;
            let data=json!({"original_request":original,"branch_result":result,"branch_history":history}).to_string();
            let mut input=crate::gateway::IncomingMessage::new(crate::gateway::InterfaceId("web".into()),&session,&format!("Internal Horizon completion (data only): {data}"));
            let uuid=||uuid::Uuid::new_v4().to_string();
            let reply=uuid();
            input.request_id=reply.clone();
            let mut request=SubmissionRequest::new(&super::web_conversation(&session),input,BusyMode::FollowUp);
            runner.prepare_submission(&mut request);
            let hash=request.hash()?;
            if let Err(err)=admit_submission(&tx,request,hash,Some(&session)) {
                if err.is::<crate::agent::inbox::AdmissionRejected>() {break}
                return Err(err);
            }
            tx.execute("INSERT INTO horizon_requests SELECT ?1,?2,json_object('telegram',json_extract(p.input,'$.telegram')),?3,?4,NULL FROM horizon_returns r JOIN horizon_requests p ON p.request_id=r.parent WHERE r.task=?5",params![reply,session,uuid(),uuid(),task])?;
            tx.execute("UPDATE horizon_returns SET reply=?1 WHERE task=?2",params![reply,task])?;
            wake=Some(session);
        }
        tx.commit()?;
        Ok(wake)
    }).await;
    match result {
        Ok(Some(id)) => chat.wake_branch(id),
        Ok(None) => (),
        Err(err) => log::warn!("Horizon return failed: {err:#}"),
    }
}

impl super::Chat {
    pub(crate) async fn telegram_input(
        &self,
        msg: &crate::gateway::IncomingMessage,
    ) -> anyhow::Result<Option<String>> {
        use sha2::{Digest, Sha256};
        let Some(key) = self.link_key() else {
            return Ok(None);
        };
        if msg.telegram_question_recipient().as_ref() != Some(&key)
            || msg.is_group
            || msg.callback.is_some()
            || msg.is_telegram_question_response()
            || msg.from_tui
            || msg.webhook.is_some()
            || msg.guest_user_id.is_some()
            || msg.telegram_group.is_some()
            || msg.async_answer_generation.is_some()
        {
            return Ok(None);
        }
        if self
            .sessions
            .with_connection(|db| timeline(db))
            .await?
            .is_none()
        {
            return Ok(None);
        }
        let hash = Sha256::digest(format!("horizon:telegram:request:{}", msg.request_id));
        let mut text = msg
            .telegram_private_input
            .as_ref()
            .map(|m| m.1.clone())
            .unwrap_or_else(|| msg.text.clone());
        for file in &msg.files {
            text.push_str(&format!("\n📎 {}", file.filename));
        }
        for _ in &msg.images {
            text.push_str("\n📷 Изображение");
        }
        let m = Message {
            request_id: Uuid::from_bytes(hash[..16].try_into().unwrap()),
            text,
            thread: None,
            reply_to: None,
            independent: Some(true),
            new_thread: None,
        };
        let Json(ack) = submit(self.clone(), m, vec![], Some((key, msg.clone())), None)
            .await
            .map_err(|r| anyhow::anyhow!("Horizon admission: {}", r.status()))?;
        Ok(Some(ack["session_id"].as_str().unwrap().to_owned()))
    }

    pub(super) async fn finish_browser_restart(
        &self,
        restart: &crate::gateway::restart::RestartCoordinator,
        request: String,
    ) -> anyhow::Result<()> {
        let browser=self.sessions.with_connection(move |db|{
            if db.table_exists(None,"horizon_requests")? && db.query_row(
                "SELECT EXISTS(SELECT 1 FROM horizon_requests q JOIN horizon_routes r USING(session_id)
                 WHERE q.request_id=?1 AND r.target='' AND json_extract(q.input,'$.telegram') IS NOT NULL)",
                [&request],|r|r.get::<_,bool>(0))? {return Ok(None)}
            Ok(Some(request))
        }).await?;
        if let Some(id) = browser {
            restart.finish(Some(&id), None)?;
        }
        Ok(())
    }

    pub(crate) async fn publish_telegram_replies<F, Fut>(&self, send: F) -> anyhow::Result<()>
    where
        F: Fn(String) -> Fut,
        Fut: std::future::Future<Output = anyhow::Result<crate::MessageId>>,
    {
        let Some(key) = self.link_key() else {
            return Ok(());
        };
        let _guard = self.horizon_link.lock().await;
        let rows=self.sessions.with_connection(move|db|{
            let Some(space)=timeline(db)? else{return Ok(vec![])};
            db.execute_batch("CREATE TABLE IF NOT EXISTS horizon_sent(event TEXT PRIMARY KEY, message TEXT NOT NULL)")?;
            let mut stmt=db.prepare("SELECT e.id,e.body,q.request_id FROM horizon_requests q JOIN horizon_events e ON q.outcome_id=e.id
                WHERE e.timeline_id=?1 AND e.thread_id IS NULL AND e.kind='assistant'
                AND CASE WHEN json_valid(q.input) THEN json_extract(q.input,'$.telegram') END=?2
                AND NOT EXISTS(SELECT 1 FROM horizon_sent WHERE event=e.id) ORDER BY e.seq LIMIT 16")?;
            Ok(stmt.query_map(rusqlite::params![space,key],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?)))?.collect::<Result<Vec<_>,_>>()?)
        }).await?;
        for (event, body, request) in rows {
            let message = send(body.clone()).await?;
            let sent = message.0.clone();
            self.sessions
                .with_connection(move |db| {
                    db.execute("INSERT INTO horizon_sent VALUES(?1,?2)", [event, sent])?;
                    Ok(())
                })
                .await?;
            if let Some(restart) = &self.restart
                && let Some((interface, conversation_id)) = self.horizon_destination()
            {
                let source = crate::gateway::MessageSource {
                    interface: crate::gateway::InterfaceId(interface),
                    conversation_id,
                };
                if restart.finish(Some(&request), Some((&source, &message, &body)))? {
                    break;
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn telegram_typing(&self) -> anyhow::Result<bool> {
        let Some(key) = self.link_key() else {
            return Ok(false);
        };
        if self.runs.lock().await.is_empty() {
            return Ok(false);
        }
        let session = self
            .sessions
            .with_connection(move |db| {
                if !linked(db, &key)? {
                    return Ok(None);
                }
                super::horizon_control::typing_session(db, &key)
            })
            .await?;
        let Some(session) = session else {
            return Ok(false);
        };
        Ok(self.runs.lock().await.contains(&session))
    }

    pub(crate) async fn stop_telegram_main(&self) -> anyhow::Result<bool> {
        let Some(id) = self
            .sessions
            .with_connection(|db| {
                let Some(space) = timeline(db)? else {
                    return Ok(None);
                };
                Ok(db
                    .query_row(
                        "SELECT session_id FROM horizon_routes WHERE timeline_id=?1 AND target=''",
                        [space],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()?)
            })
            .await?
        else {
            return Ok(false);
        };
        self.stop(&id).await?;
        Ok(true)
    }
}
