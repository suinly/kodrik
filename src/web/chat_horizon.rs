use super::{Extension, IntoResponse, Json, Response, Value, WebState, internal, json};
use rusqlite::{Connection, OptionalExtension};

// One timeline per personal database. Never derive membership from existing sessions.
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

pub(super) async fn import_messages(
    Extension(state): Extension<WebState>,
    Json(setting): Json<TelegramSetting>,
) -> Result<Json<Value>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let key = chat
        .link_key()
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
    let _guard = chat.horizon_link.lock().await;
    let enabled = setting.enabled;
    let found=chat.sessions.with_connection(move |db| {
        let tx=db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if timeline(&tx)?.is_none(){return Ok(false)}
        tx.execute_batch(include_str!("horizon.sql"))?;
        if enabled {
            tx.execute("INSERT INTO horizon_import SELECT 1,?1,?2,coalesce(max(seq),0) FROM horizon_events WHERE true
            ON CONFLICT(singleton) DO UPDATE SET recipient=excluded.recipient,since=excluded.since,after_seq=excluded.after_seq WHERE recipient<>excluded.recipient",rusqlite::params![key,chrono::Utc::now().timestamp_millis()])?;
        }else{tx.execute("DELETE FROM horizon_import",[])?;}
        tx.commit()?;
        Ok(true)
    }).await.map_err(internal)?;
    if !found {
        return Err(StatusCode::NOT_FOUND.into_response());
    }
    Ok(Json(json!({"telegram_messages":enabled})))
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

use axum::{extract::Query, http::StatusCode};
use uuid::Uuid;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FeedQuery {
    thread: Option<Uuid>,
    after: Option<Uuid>,
}

// Only private Telegram projections have no thread and no Web admission.
const IMPORTED: &str = "e.thread_id IS NULL AND e.kind IN ('user','assistant') AND NOT EXISTS(
    SELECT 1 FROM horizon_requests q WHERE q.message_id=e.id OR q.outcome_id=e.id)";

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
            Ok(json!({"events":[],"has_more":false,"cursor":null}))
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
            "s.status IS 'Cancelled', CASE WHEN s.status='Done' THEN json_extract(run.live,'$.current.emotion') END,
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
        CASE WHEN json_valid(req.input) THEN json_extract(req.input,'$.text') END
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
        if row.get::<_,bool>(7)? {event["source"]=json!("telegram");}
        if let Some(id) = row.get::<_,Option<String>>(8)? {
            event["reply"] = json!({"id":id,"kind":row.get::<_,String>(9)?,"body":row.get::<_,String>(10)?});
        }
        if row.get::<_,bool>(11)? {event["stopped"]=json!(true);}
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
    image_previews(db, &space, &mut events)?;
    let cursor = events
        .last()
        .map(|event| event["id"].clone())
        .unwrap_or_else(|| json!(query.after));
    let questions = questions(db, &space, thread.as_deref(), None)?
        .into_iter()
        .map(|(_, q)| q)
        .collect::<Vec<_>>();
    Ok(Ok(
        json!({"events":events,"has_more":more,"cursor":cursor,"questions":questions,"active_runs":super::horizon_control::active_runs(db,&space)?,"unread":unread(db,&space)?}),
    ))
}

pub(super) async fn feed(
    Extension(state): Extension<WebState>,
    Query(query): Query<FeedQuery>,
) -> Result<Json<Value>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    chat.sessions
        .with_connection(move |db| page(db, query, 50))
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
    let text = m.text.trim().to_lowercase();
    // Conservative initial routing: ambiguous continuations require an explicit reply.
    if !create
        && matches!(
            text.trim_end_matches(['.', '!', '?']),
            "продолжай" | "дальше" | "продолжи" | "continue" | "resume" | "да" | "yes"
        )
        && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM horizon_threads WHERE timeline_id=?1)",
            [space],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Ok(Err(StatusCode::CONFLICT));
    }
    if create
        || [
            "подключи ",
            "настрой ",
            "реализуй ",
            "разработай ",
            "исследуй ",
            "задача:",
            "connect ",
            "implement ",
            "configure ",
            "research ",
            "task:",
        ]
        .iter()
        .any(|prefix| text.starts_with(prefix))
    {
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
    use crate::agent::inbox::{
        AdmissionRejected, BusyMode, SubmissionRequest, SubmissionStatus, admit_submission,
    };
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
    tokio::spawn(async move {
        let directory=chat.attachment_directory.clone();
        let mut runs=chat.runs.lock().await;
        let active=runs.clone();
        let runner=chat.runner.clone();
        let (session,target,message_id,record)=chat.sessions.with_connection(move |db|{
            let tx=db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let Some(space)=timeline(&tx)? else{return Ok(Err(StatusCode::NOT_FOUND))};
            if !tx.table_exists(None,"horizon_requests")? {tx.execute_batch(include_str!("horizon.sql"))?;}
            tx.execute_batch(include_str!("horizon_finish.sql"))?;
            let request=m.request_id.to_string();
            // File content participates in the existing submission hash, not the event journal.
            let mut uploads=Some(uploads);
            let mut saved=None;
            let mut body=m.text.clone();
            let payload=serde_json::to_string(&m)?;
            let old=tx.query_row("SELECT q.session_id,r.target,q.message_id,q.input FROM horizon_requests q JOIN horizon_routes r USING(session_id) WHERE q.request_id=?1 AND r.timeline_id=?2",[&request,&space],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?))).optional()?;
            let replay = old.is_some();
            let (session,target,message_id)=if let Some((session,target,id,saved))=old {
                if payload!=saved{return Ok(Err(StatusCode::CONFLICT))}
                (session,target,id)
            }else{
                let target=match resolve(&tx,&space,&m)? {Ok(t)=>t,Err(e)=>return Ok(Err(e))};
                // Retain the old route as a deduplication tombstone, never reuse deleted state.
                tx.execute("UPDATE horizon_routes SET target='deleted:'||session_id WHERE timeline_id=?1 AND target=?2 AND NOT EXISTS (SELECT 1 FROM active_sessions a WHERE a.session_id=horizon_routes.session_id AND a.conversation_id=a.session_id)",[&space,&target])?;
                let session=if let Some(id)=tx.query_row("SELECT session_id FROM horizon_routes WHERE timeline_id=?1 AND target=?2",[&space,&target],|r|r.get::<_,String>(0)).optional()?{id}else{
                    let id=Uuid::new_v4().to_string();
                    crate::agent::session::save_in_transaction(&tx, &super::Session::new(super::web_conversation(&id)))?;
                    tx.execute("INSERT INTO active_sessions(conversation_id,session_id) VALUES(?1,?1)",[&id])?;
                    tx.execute("INSERT INTO horizon_routes VALUES(?1,?2,?3)",[&space,&target,&id])?;id
                };
                if active.len()>=4 && !active.contains(&session){return Ok(Err(StatusCode::TOO_MANY_REQUESTS))}
                let files=match chat_upload::Attachments::save(&directory.join(&session),uploads.take().unwrap()) {Ok(v)=>v,Err(_)=>return Ok(Err(StatusCode::BAD_REQUEST))};
                for file in &files.files {body.push_str(&format!("\n📎 {}",file.filename));}
                for _ in &files.images {body.push_str("\n📷 Изображение");}
                saved=Some(files);
                let id=Uuid::new_v4().to_string();
                let accepted=(!target.is_empty()).then(||Uuid::new_v4().to_string());
                tx.execute("INSERT INTO horizon_requests VALUES(?1,?2,?3,?4,?5,?6)",rusqlite::params![request,session,payload,id,Uuid::new_v4().to_string(),accepted])?;
                for (event,kind) in [(Some(&id),"user"),(accepted.as_ref(),"accepted")] {
                    if let Some(event)=event {tx.execute("INSERT INTO horizon_events(timeline_id,id,thread_id,kind,body) VALUES(?1,?2,nullif(?3,''),?4,?5)",rusqlite::params![space,event,target,kind,if kind=="user"{body.as_str()}else{"Принято"}])?;}
                }
                (session,target,id)
            };
            if !tx.query_row("SELECT EXISTS(SELECT 1 FROM active_sessions WHERE conversation_id=?1 AND session_id=?1)",[&session],|r|r.get::<_,bool>(0))? {return Ok(Err(StatusCode::NOT_FOUND))}
            let mut text=m.text.clone();
            if let Some(reply)=m.reply_to && let Some(quote)=tx.query_row(&format!("SELECT e.body FROM horizon_events e WHERE e.timeline_id=?1 AND e.id=?2 AND {IMPORTED}"),[&space,&reply.to_string()],|r|r.get::<_,String>(0)).optional()? {
                text=format!("Цитата из Telegram: {}\n\nОтвет пользователя: {}",serde_json::to_string(&quote)?,text);
            }
            let mut input=crate::gateway::IncomingMessage::new(crate::gateway::InterfaceId("web".into()),&session,&text);
            let mut files=match saved { Some(files)=>files,None=>match chat_upload::Attachments::save(&directory.join(&session),uploads.unwrap()){Ok(v)=>v,Err(_)=>return Ok(Err(StatusCode::BAD_REQUEST))} };
            input.files=files.files.clone();
            input.images=std::mem::take(&mut files.images);
            input.request_id=request;
            let mut submission=SubmissionRequest::new(&super::web_conversation(&session),input,BusyMode::FollowUp);
            runner.prepare_submission(&mut submission);
            let hash=submission.hash()?;
            let record=admit_submission(&tx,submission,hash,Some(&session))?;
            // Never repair a partial journal by scheduling the original action again.
            if record.duplicate != replay || replay && !tx.query_row("SELECT EXISTS(SELECT 1 FROM horizon_events WHERE id=?1)",[&message_id],|r|r.get::<_,bool>(0))? {return Ok(Err(StatusCode::CONFLICT))}
            tx.commit()?;
            files.retain_accepted(&record.request.message.files);
            Ok(Ok((session,target,message_id,record)))
        }).await.map_err(|e|if e.is::<AdmissionRejected>(){StatusCode::CONFLICT.into_response()}else{internal(e)})?.map_err(|status|super::error(status,"Проверьте адресата и ответьте на конкретное сообщение"))?;
        if record.status==SubmissionStatus::Queued && runs.insert(session.clone()) {
            let worker=chat.clone();let id=super::web_conversation(&session);tokio::spawn(async move{worker.work(id,false).await;});
        }
        Ok(Json(json!({"session_id":session,"thread_id":(!target.is_empty()).then_some(target),"message_id":message_id,"request_id":record.request.request_id,"run_id":record.run_id})))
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

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TelegramSetting {
    enabled: bool,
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
    if let Some(key) = chat.link_key() {
        state["telegram_available"] = json!(true);
        let recipient = key.clone();
        state["telegram_messages"] = json!(
            chat.sessions
                .with_connection(move |db| Ok(db.table_exists(None, "horizon_import")?
                    && db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM horizon_import WHERE recipient=?1)",
                        [recipient],
                        |row| row.get::<_, bool>(0)
                    )?))
                .await
                .map_err(internal)?
        );
        state["telegram_questions"] = json!(
            chat.sessions
                .with_connection(move |db| linked(db, &key))
                .await
                .map_err(internal)?
        );
    }
    Ok(Json(state))
}

pub(super) async fn telegram(
    Extension(state): Extension<WebState>,
    Json(setting): Json<TelegramSetting>,
) -> Result<Json<Value>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let key = chat
        .link_key()
        .ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
    let _guard = chat.horizon_link.lock().await;
    let enabled = setting.enabled;
    let found = chat
        .sessions
        .with_connection(move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if timeline(&tx)?.is_none() {
                return Ok(false);
            }
            tx.execute_batch(include_str!("horizon_link.sql"))?;
            if !enabled || !linked(&tx, &key)? {
                tx.execute("DELETE FROM horizon_notifications", [])?;
                tx.execute("DELETE FROM horizon_link", [])?;
                if enabled {
                    tx.execute("INSERT INTO horizon_link VALUES(?1)", [key])?;
                }
            }
            tx.commit()?;
            Ok(true)
        })
        .await
        .map_err(internal)?;
    if !found {
        return Err(StatusCode::NOT_FOUND.into_response());
    }
    Ok(Json(json!({"telegram_questions":enabled})))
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
    Ok(db.query_row("SELECT count(*) FROM horizon_events WHERE timeline_id=?1 AND in_feed AND seq>?2 AND kind NOT IN ('user','accepted')",rusqlite::params![space,watermark],|r|r.get(0))?)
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
        let event = &page["events"][0];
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
