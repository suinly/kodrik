use super::{Extension, IntoResponse, Json, Response, Value, WebState, internal, json};
use rusqlite::{Connection, OptionalExtension};

// One timeline per personal database. Never derive membership from existing sessions.
fn timeline(db: &Connection) -> anyhow::Result<Option<String>> {
    if !db.table_exists(None, "horizon_timeline")? {
        return Ok(None);
    }
    Ok(db
        .query_row(
            "SELECT id FROM horizon_timeline WHERE singleton=1",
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
        "INSERT INTO horizon_timeline VALUES(1,?1,?2) ON CONFLICT(singleton) DO NOTHING",
        rusqlite::params![
            uuid::Uuid::new_v4().to_string(),
            chrono::Utc::now().timestamp_millis()
        ],
    )?;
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
    Ok(Json(json!({"timeline_id":id})))
}

pub(super) async fn enroll(Extension(state): Extension<WebState>) -> Result<Json<Value>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let id = chat
        .sessions
        .with_connection(enable)
        .await
        .map_err(internal)?;
    Ok(Json(json!({"timeline_id":id})))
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
