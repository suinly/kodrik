use super::{Session, SqliteSessionStore};
use crate::agent::message::Message;
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};

// A blocked queued item still marks its row busy, but doesn't keep the activity indicator busy.
const BUSY_SQL: &str = "WITH busy(id, active) AS (
        SELECT value,1 FROM json_each(?1)
        UNION ALL SELECT session_id,1 FROM runs WHERE terminal=0
        UNION ALL SELECT coalesce(s.session_id,active.session_id,s.conversation_id),
            NOT EXISTS(SELECT 1 FROM inbox_controls c WHERE c.conversation_id=s.conversation_id)
            FROM submissions s LEFT JOIN active_sessions active ON active.conversation_id=s.conversation_id
            WHERE s.status='Queued'
        UNION ALL SELECT r.session_id,1 FROM deliveries d JOIN runs r ON r.id=d.run_id
            WHERE json_extract(d.payload,'$.status') IN ('Pending','Sending')
    ) SELECT busy.id,max(busy.active) FROM busy
      JOIN web_chat_activity a ON a.session_id=busy.id WHERE a.listed=1 GROUP BY busy.id ORDER BY busy.id";

fn busy_rows(db: &Connection, running: Vec<String>) -> anyhow::Result<Vec<(String, bool)>> {
    Ok(db
        .prepare_cached(BUSY_SQL)?
        .query_map([serde_json::to_string(&running)?], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn init_sidebar_revision(db: &Connection) -> anyhow::Result<()> {
    db.execute_batch(
        "INSERT OR IGNORE INTO schema_meta VALUES('web_sidebar_revision','0');
         CREATE INDEX IF NOT EXISTS web_sidebar_pending_delivery ON deliveries(run_id)
             WHERE json_extract(payload,'$.status') IN ('Pending','Sending');",
    )?;
    for (table, insert, update, delete) in [
        ("web_chat_activity", "NEW.listed=1", "(OLD.listed=1 OR NEW.listed=1) AND
            (OLD.listed IS NOT NEW.listed OR OLD.revision IS NOT NEW.revision OR
             OLD.read_revision IS NOT NEW.read_revision OR OLD.webhook_event IS NOT NEW.webhook_event OR
             OLD.listing_payload IS NOT NEW.listing_payload)", "OLD.listed=1"),
        ("web_chat_branches", "1", "1", "1"),
        ("web_chat_selection", "1", "OLD.session_id IS NOT NEW.session_id", "1"),
    ] {
        for (action, condition) in [("INSERT", insert), ("UPDATE", update), ("DELETE", delete)] {
            db.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS sidebar_{table}_{action}
                AFTER {action} ON {table} WHEN {condition} BEGIN
                UPDATE schema_meta SET value=CAST(value AS INTEGER)+1 WHERE key='web_sidebar_revision'; END;"))?;
        }
    }
    Ok(())
}

#[derive(Clone)]
pub(crate) struct SidebarSample {
    pub revision: (i64, i64),
    pub busy_rows: Vec<(String, bool)>,
    pub unread: (i64, i64),
}

// Only committed assistant text changes the read token; user messages and live deltas do not.
pub(crate) fn read_revision(session: &Session) -> String {
    let messages: Vec<_> = session
        .messages()
        .iter()
        .enumerate()
        .filter_map(|(index, message)| match message {
            Message::Assistant(message) if !message.content.is_empty() => {
                Some((index, &message.content))
            }
            _ => None,
        })
        .collect();
    if messages.is_empty() {
        return String::new();
    }
    format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(&(session.id(), session.generation(), messages))
                .expect("Assistant text is serializable")
        )
    )
}

fn capture_activity(db: &Connection, session: &Session) -> anyhow::Result<()> {
    db.execute(
        "INSERT INTO web_chat_activity(session_id,revision,listed) VALUES(?1,?2,?3)
        ON CONFLICT(session_id) DO UPDATE SET revision=excluded.revision,listed=excluded.listed",
        params![
            session.id().as_str(),
            read_revision(session),
            crate::web::chat::listed_session(session)
        ],
    )?;
    Ok(())
}

fn picker_fallback_title(content: &str) -> Option<String> {
    if crate::agent::message::is_wakeup_event(content) {
        return None;
    }
    let title: String = content
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(80)
        .collect();
    (!title.is_empty()).then_some(title)
}

// A Session-shaped projection lets the sidebar reuse selection/branch semantics without history.
fn listing_payload(session: &Session) -> anyhow::Result<String> {
    let title = session.messages().iter().find_map(|message| match message {
        Message::User(user) => picker_fallback_title(&user.content),
        _ => None,
    });
    let messages: Vec<Message> = title
        .into_iter()
        .map(|content| {
            Message::User(crate::agent::message::UserMessage {
                browser_client_id: None,
                browser_context: None,
                content,
                images: vec![],
                files: vec![],
            })
        })
        .collect();
    // Only the recorded source line is used by webhook_source; never cache instructions.
    let webhook =
        session.webhook_instruction.as_deref().map(|instruction| {
            instruction.strip_prefix("## Recorded delivery source\n")
            .and_then(|rest| rest.lines().next())
            .and_then(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .map(|source| format!("## Recorded delivery source\n{}", serde_json::json!({
                "webhook_id": source["webhook_id"], "webhook_name": source["webhook_name"]
            }))).unwrap_or_default()
        });
    Ok(serde_json::to_string(&serde_json::json!({
        "id":session.id(), "messages":messages, "last_message_at":session.last_message_at(),
        "webhook_instruction":webhook, "tui_directory":session.tui_directory,
        "picker_eligible":session.telegram_group().is_none() && session.webhook_instruction.is_none()
    }))?)
}

pub(super) fn capture(db: &Connection, session: &Session) -> anyhow::Result<()> {
    capture_activity(db, session)?;
    db.execute(
        "UPDATE web_chat_activity SET webhook_event=?2,listing_payload=?3 WHERE session_id=?1",
        params![
            session.id().as_str(),
            session.webhook_instruction.is_some(),
            listing_payload(session)?
        ],
    )?;
    Ok(())
}

pub(super) fn migrate_listing(db: &Connection) -> anyhow::Result<()> {
    for (column, declaration) in [
        ("webhook_event", "INTEGER NOT NULL DEFAULT 0"),
        ("listing_payload", "TEXT NOT NULL DEFAULT '{}'"),
    ] {
        let exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('web_chat_activity') WHERE name=?1)",
            [column],
            |row| row.get(0),
        )?;
        if !exists {
            db.execute_batch(&format!(
                "ALTER TABLE web_chat_activity ADD COLUMN {column} {declaration};"
            ))?;
        }
    }
    let mut statement = db.prepare("SELECT payload FROM sessions")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let session: Session = serde_json::from_slice(&row.get::<_, Vec<u8>>(0)?)?;
        capture(db, &session)?;
    }
    db.execute_batch("PRAGMA user_version=16;")?;
    Ok(())
}

pub(crate) fn migrate_picker_listing(db: &Connection) -> anyhow::Result<()> {
    db.create_scalar_function(
        "picker_fallback_title",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| Ok(picker_fallback_title(ctx.get_raw(0).as_str()?)),
    )?;
    // Reuse the old projection wherever it exists; only recover titles from history for missing projections.
    // Preserve unread tokens and keep damaged histories out of the picker without blocking startup.
    db.execute_batch(
        "INSERT INTO web_chat_activity(session_id,revision,listed,webhook_event,listing_payload)
         SELECT s.id,'',0,json_extract(CAST(s.payload AS TEXT),'$.webhook_instruction') IS NOT NULL,
            json_set(
                CASE WHEN json_type(a.listing_payload,'$.id')='text' THEN a.listing_payload
                     ELSE json_object('id',s.id,'messages',json(coalesce((
                         SELECT json_array(json_object('User',json_object('content',title)))
                         FROM (
                             SELECT picker_fallback_title(json_extract(m.value,'$.User.content')) AS title
                             FROM json_each(CAST(s.payload AS TEXT),'$.messages') m
                             WHERE json_type(m.value,'$.User.content')='text'
                             ORDER BY CAST(m.key AS INTEGER)
                         ) WHERE title IS NOT NULL LIMIT 1
                     ),json_array()))) END,
                '$.tui_directory',json_extract(CAST(s.payload AS TEXT),'$.tui_directory'),
                '$.last_message_at',json_extract(CAST(s.payload AS TEXT),'$.last_message_at'),
                '$.picker_eligible',json_extract(CAST(s.payload AS TEXT),'$.telegram_group') IS NULL
                                AND json_extract(CAST(s.payload AS TEXT),'$.webhook_instruction') IS NULL)
         FROM sessions s LEFT JOIN web_chat_activity a ON a.session_id=s.id
         WHERE json_type(a.listing_payload,'$.picker_eligible') IS NULL
           AND json_valid(CAST(s.payload AS TEXT))
         ON CONFLICT(session_id) DO UPDATE SET listing_payload=excluded.listing_payload;",
    )?;
    Ok(())
}

pub(super) fn migrate(db: &Connection) -> anyhow::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS web_chat_activity(
        session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
        revision TEXT NOT NULL, read_revision TEXT NOT NULL DEFAULT '', listed INTEGER NOT NULL);
        PRAGMA user_version=14;",
    )?;
    let sessions = db
        .prepare("SELECT s.payload FROM sessions s LEFT JOIN web_chat_activity a ON a.session_id=s.id WHERE a.session_id IS NULL")?
        .query_map([], |row| row.get::<_, Vec<u8>>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for payload in sessions {
        let session: Session = serde_json::from_slice(&payload)?;
        capture_activity(db, &session)?;
        // Baseline only newly imported history; existing unread markers must survive retries.
        db.execute(
            "UPDATE web_chat_activity SET read_revision=revision WHERE session_id=?1",
            [session.id().as_str()],
        )?;
    }
    Ok(())
}

fn unread_counts(db: &Connection) -> anyhow::Result<(i64, i64)> {
    // Filter the activity index first; only unread sessions need category lookup.
    Ok(db.query_row(
        "WITH unread AS MATERIALIZED (
                    SELECT session_id FROM web_chat_activity
                    WHERE listed=1 AND session_id NOT GLOB 'companion:subagent:*'
                    AND revision!='' AND revision!=read_revision
                ), categorized AS (
                    SELECT coalesce(b.root_id,u.session_id) AS root_id,
                        a.webhook_event AS event
                    FROM unread u JOIN web_chat_activity a ON a.session_id=u.session_id
                    LEFT JOIN web_chat_branches b ON b.session_id=u.session_id
                )
                SELECT count(DISTINCT CASE WHEN NOT event THEN root_id END),
                    count(DISTINCT CASE WHEN event THEN root_id END) FROM categorized",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

impl SqliteSessionStore {
    pub(crate) async fn chat_sidebar_sample(
        &self,
        running: Vec<String>,
        previous: Option<std::sync::Arc<SidebarSample>>,
    ) -> anyhow::Result<SidebarSample> {
        self.with_connection(move |db| {
            let tx = db.transaction()?;
            let revision = tx.query_row(
                "SELECT CAST(sidebar.value AS INTEGER), CAST(titles.value AS INTEGER)
                 FROM schema_meta sidebar, schema_meta titles
                 WHERE sidebar.key='web_sidebar_revision' AND titles.key='web_titles_revision'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let unread = match previous {
                Some(last) if last.revision.0 == revision.0 => last.unread,
                _ => unread_counts(&tx)?,
            };
            let busy_rows = busy_rows(&tx, running)?;
            tx.commit()?;
            Ok(SidebarSample {
                revision,
                busy_rows,
                unread,
            })
        })
        .await
    }

    pub(crate) async fn mark_chat_read(&self, id: &str, revision: &str) -> anyhow::Result<bool> {
        let (id, revision) = (id.to_owned(), revision.to_owned());
        self.with_connection(move |db| {
            // A stale browser must not acknowledge an answer that arrived after its snapshot.
            Ok(db.execute(
                "UPDATE web_chat_activity SET read_revision=?2
                WHERE session_id=?1 AND revision=?2 AND listed=1",
                params![id, revision],
            )? != 0)
        })
        .await
    }

    pub(crate) async fn mark_all_chat_read(&self, webhooks: bool) -> anyhow::Result<()> {
        self.with_connection(move |db| {
            db.execute(
                "UPDATE web_chat_activity SET read_revision=revision
                WHERE webhook_event=?1 AND listed=1 AND session_id NOT GLOB 'companion:subagent:*'
                AND revision!='' AND revision!=read_revision",
                [webhooks],
            )?;
            Ok(())
        })
        .await
    }

    #[cfg(test)]
    pub(crate) async fn chat_activity(&self, running: Vec<String>) -> anyhow::Result<(bool, bool)> {
        self.with_connection(move |db| {
            let busy = busy_rows(db, running)?.iter().any(|(_, active)| *active);
            let unread = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM web_chat_activity
                WHERE listed=1 AND session_id NOT GLOB 'companion:subagent:*'
                AND revision!='' AND revision!=read_revision)",
                [],
                |row| row.get(0),
            )?;
            Ok((busy, unread))
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{
        AssistantMessage,
        session::{SessionId, SessionStore},
    };

    #[tokio::test]
    async fn picker_backfill_preserves_read_tokens_and_excludes_private_sessions() {
        use super::super::picker::Scope;

        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open(dir.path().into()).unwrap();
        store.with_connection(|db| {
            for (id, fields) in [
                ("old", serde_json::json!({"telegram_group":null,"webhook_instruction":null})),
                ("missing-projection", serde_json::json!({"messages":[
                    {"ToolResult":{"invalid":"history"}}, {"User":{"content":"\u{2003}"}},
                    {"User":{"content":"  Legacy\n🌍 ","images":"invalid attachment"}}
                ]})),
                ("metadata-group", serde_json::json!({"telegram_group":{}})),
                ("telegram:owner:-42", serde_json::json!({})),
                ("webhook", serde_json::json!({"webhook_instruction":""})),
                ("owner:guest", serde_json::json!({})),
                ("companion:subagent:private", serde_json::json!({})),
            ] {
                let mut payload = serde_json::json!({"id":id,"tui_directory":"/p","last_message_at":"2026-01-01T00:00:00Z"});
                payload.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
                db.execute("INSERT INTO sessions VALUES(?1,?2,1)", params![id,serde_json::to_vec(&payload)?])?;
                if id != "missing-projection" {
                    let projection = serde_json::json!({"id":id,"messages":[{"User":{"content":"Old title"}}],"last_message_at":"2026-01-01T00:00:00Z"});
                    db.execute("INSERT INTO web_chat_activity VALUES(?1,'new','seen',1,?2,?3)", params![id,id=="webhook",projection.to_string()])?;
                }
            }
            db.execute("INSERT INTO sessions VALUES('invalid-json',x'00',1)", [])?;
            migrate_picker_listing(db)?;
            migrate_picker_listing(db)?;
            let intact: bool = db.query_row("SELECT payload=x'00' FROM sessions WHERE id='invalid-json'", [], |row| row.get(0))?;
            assert!(intact);
            let tokens: (String, String, bool) = db.query_row(
                "SELECT revision,read_revision,listed FROM web_chat_activity WHERE session_id='old'",
                [], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)))?;
            assert_eq!(tokens, ("new".into(),"seen".into(),true));
            Ok(())
        }).await.unwrap();

        for scope in [Scope::Unfiltered, Scope::Local("/p".into())] {
            let rows = store
                .picker_page(scope, String::new(), 100, 0)
                .await
                .unwrap();
            assert_eq!(
                rows.iter()
                    .map(|row| (row.id.as_str(), row.title.as_deref()))
                    .collect::<Vec<_>>(),
                [
                    ("missing-projection", Some("Legacy 🌍")),
                    ("old", Some("Old title"))
                ]
            );
            assert!(
                rows.iter()
                    .all(|row| row.updated_at.as_deref() == Some("2026-01-01T00:00:00Z"))
            );
        }
    }

    #[tokio::test]
    async fn listing_migration_backfills_version15_and_preserves_unread() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open(dir.path().into()).unwrap();
        for id in ["cli:seen", "cli:unseen"] {
            let mut session = Session::new(SessionId::new(id));
            session.push(Message::Assistant(AssistantMessage {
                phase: None,
                content: "answer".into(),
            }));
            store.save(&session).await.unwrap();
            if id == "cli:seen" {
                store
                    .mark_chat_read(id, &read_revision(&session))
                    .await
                    .unwrap();
            }
        }
        store
            .with_connection(|db| {
                db.execute_batch(
                    "ALTER TABLE web_chat_activity DROP COLUMN webhook_event;
                ALTER TABLE web_chat_activity DROP COLUMN listing_payload;
                PRAGMA user_version=15;",
                )?;
                Ok(())
            })
            .await
            .unwrap();
        drop(store);
        let store = SqliteSessionStore::open(dir.path().into()).unwrap();
        store.with_connection(|db| {
            assert_eq!(db.pragma_query_value::<i64,_>(None,"user_version",|r|r.get(0))?,super::super::sqlite::VERSION);
            let states = db.prepare("SELECT session_id,revision=read_revision,listing_payload FROM web_chat_activity ORDER BY session_id")?
                .query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,bool>(1)?,r.get::<_,String>(2)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            assert_eq!(states.iter().map(|(id,seen,_)|(id.as_str(),*seen)).collect::<Vec<_>>(),
                vec![("cli:seen",true),("cli:unseen",false)]);
            for (id,_,payload) in states {
                let projected: Session = serde_json::from_str(&payload)?;
                assert_eq!(projected.id().as_str(), id);
                assert!(projected.messages().is_empty());
            }
            Ok(())
        }).await.unwrap();
    }

    #[tokio::test]
    async fn activity_checks_history_once_instead_of_once_per_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open(dir.path().into()).unwrap();
        for i in 0..100 {
            store
                .save(&Session::new(SessionId::new(format!("cli:{i}"))))
                .await
                .unwrap();
        }
        store.with_connection(|db| {
            db.execute_batch("WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<99)
                INSERT INTO runs(id,conversation_id,session_id,payload,terminal,revision) SELECT 'run:'||i,'cli:'||i,'cli:'||i,'{}',1,1 FROM n;
                INSERT INTO deliveries SELECT id,id,conversation_id,'{\"status\":\"Delivered\"}' FROM runs;
                INSERT INTO submissions(id,conversation_id,request_id,payload_hash,sequence,payload,status)
                    SELECT id,conversation_id,id,'hash',1,zeroblob(65536),'Done' FROM runs;")?;
            let mut query = db.prepare(BUSY_SQL)?;
            assert!(query.query(["[]"])?.next()?.is_none());
            let steps = query.get_status(rusqlite::StatementStatus::VmStep);
            assert!(steps < 50_000, "Activity must not repeatedly scan historical runs: {steps} VM steps");
            Ok(())
        }).await.unwrap();
    }

    #[tokio::test]
    async fn activity_migration_is_idempotent_and_preserves_unread_markers() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open(dir.path().into()).unwrap();
        for id in ["cli:seen", "cli:unseen", "cli:missing"] {
            let mut session = Session::new(SessionId::new(id));
            session.push(Message::Assistant(AssistantMessage {
                phase: None,
                content: id.into(),
            }));
            store.save(&session).await.unwrap();
            if id == "cli:seen" {
                store
                    .mark_chat_read(id, &read_revision(&session))
                    .await
                    .unwrap();
            }
        }
        store
            .with_connection(|db| {
                db.execute(
                    "DELETE FROM web_chat_activity WHERE session_id='cli:missing'",
                    [],
                )?;
                db.execute_batch("PRAGMA user_version=13;")?;
                Ok(())
            })
            .await
            .unwrap();
        drop(store);
        let store = SqliteSessionStore::open(dir.path().into()).unwrap();
        let states = store.with_connection(|db| {
            migrate(db)?;
            Ok(db.prepare("SELECT session_id,revision=read_revision FROM web_chat_activity ORDER BY session_id")?
                .query_map([], |row| Ok((row.get::<_,String>(0)?,row.get::<_,bool>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        }).await.unwrap();
        assert_eq!(
            states,
            vec![
                ("cli:missing".into(), true),
                ("cli:seen".into(), true),
                ("cli:unseen".into(), false)
            ]
        );
    }

    #[tokio::test]
    async fn activity_ignores_blocked_queue_but_not_running_work() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open(dir.path().into()).unwrap();
        store
            .save(&Session::new(SessionId::new("cli:queued")))
            .await
            .unwrap();
        store.with_connection(|db| {
            db.execute_batch("INSERT INTO submissions(id,conversation_id,request_id,payload_hash,sequence,payload,status,session_id)
                VALUES('input','cli:queued','request','hash',1,'{}','Queued','cli:queued');")?;
            Ok(())
        }).await.unwrap();
        assert_eq!(store.chat_activity(vec![]).await.unwrap(), (true, false));
        store
            .with_connection(|db| {
                db.execute(
                    "INSERT INTO inbox_controls VALUES('cli:queued','Stopped')",
                    [],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(store.chat_activity(vec![]).await.unwrap(), (false, false));
        assert_eq!(
            store
                .chat_activity(vec!["cli:queued".into()])
                .await
                .unwrap(),
            (true, false)
        );
    }

    #[tokio::test]
    async fn migration_baselines_old_history_but_new_answers_are_unread() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open(dir.path().into()).unwrap();
        let mut session = Session::new(SessionId::new("cli:old"));
        session.push(Message::Assistant(AssistantMessage {
            phase: None,
            content: "Old answer".into(),
        }));
        store.save(&session).await.unwrap();
        store
            .with_connection(|db| {
                db.execute_batch("DROP TABLE web_chat_activity; PRAGMA user_version=13;")?;
                Ok(())
            })
            .await
            .unwrap();
        drop(store);
        let store = SqliteSessionStore::open(dir.path().into()).unwrap();
        assert_eq!(store.chat_activity(vec![]).await.unwrap(), (false, false));
        session.push(Message::Assistant(AssistantMessage {
            phase: None,
            content: "New answer".into(),
        }));
        store.save(&session).await.unwrap();
        assert_eq!(store.chat_activity(vec![]).await.unwrap(), (false, true));
    }
}
