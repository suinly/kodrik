use super::{SessionId, SqliteSessionStore, branches};
use rusqlite::{functions::FunctionFlags, params};

pub(crate) const MAX_PAGE: usize = 100;
pub(crate) const MAX_QUERY: usize = 512;

pub(crate) enum Scope {
    Local(String),
    Remote {
        device: uuid::Uuid,
        directory: String,
    },
    RemoteWorktrees {
        device: uuid::Uuid,
        directories: Vec<String>,
    },
    Unfiltered,
}

pub(crate) struct Row {
    pub id: SessionId,
    pub root: String,
    pub title: Option<String>,
    pub pinned: bool,
    pub updated_at: Option<String>,
}

// Keep the history lookup out of the no-query statement entirely.
const SEARCH: &str = "WHERE picker_contains(t.title,?3) OR picker_contains(e.id,?3)
    OR EXISTS(SELECT 1 FROM sessions history,json_each(history.payload,'$.messages') m
        WHERE history.id=e.id AND picker_contains(coalesce(json_extract(m.value,'$.User.content'),
            json_extract(m.value,'$.Assistant.content')),?3))";

fn picker_sql(search: bool) -> String {
    let search = if search { SEARCH } else { "" };
    // Drive the projection join from the covering index, not from the large sessions table.
    format!(
        "WITH eligible AS MATERIALIZED (
        SELECT s.id,coalesce(b.root_id,s.id) AS root,s.updated_at,
            json_extract(a.listing_payload,'$.last_message_at') AS last_message_at,
            json_extract(a.listing_payload,'$.messages[0].User.content') AS fallback_title
        FROM sessions s INDEXED BY sessions_recent
        CROSS JOIN web_chat_activity a ON a.session_id=s.id
        LEFT JOIN web_chat_branches b ON b.session_id=s.id
        WHERE s.id NOT GLOB 'companion:*' AND s.id NOT GLOB '*:guest'
            AND NOT (s.id GLOB 'telegram:*' AND
                substr(s.id,length(rtrim(s.id,replace(s.id,':','')))+1,1)='-')
            AND json_extract(a.listing_payload,'$.picker_eligible')=1
            AND (?1 IS NULL OR CASE WHEN ?2 IS NULL
                THEN json_extract(a.listing_payload,'$.tui_directory')=?1
                ELSE s.id IN (SELECT rb.session_id FROM remote_bindings rb
                    WHERE rb.device_id=?2 AND (json_extract(rb.manifest,'$.project_root')=?1
                        OR json_extract(rb.manifest,'$.project_root') IN (SELECT value FROM json_each(?6))))
            END)
    ), ranked AS (
        SELECT e.*,t.title,p.root_id IS NOT NULL AS pinned,
            max(e.updated_at) OVER (PARTITION BY e.root) AS activity,
            max(e.last_message_at) OVER (PARTITION BY e.root) AS last_activity,
            row_number() OVER (PARTITION BY e.root ORDER BY
                (e.id=coalesce(selection.session_id,e.root)) DESC,e.updated_at DESC,e.id) AS rank
        FROM eligible e
        LEFT JOIN web_chat_titles t ON t.conversation_id=e.root
        LEFT JOIN web_chat_pins p ON p.root_id=e.root
        LEFT JOIN web_chat_selection selection ON selection.root_id=e.root
        {search}
    )
    SELECT id,root,coalesce(title,fallback_title),pinned,last_activity FROM ranked
    WHERE rank=1 ORDER BY pinned DESC,activity DESC,root LIMIT ?4 OFFSET ?5"
    )
}

impl SqliteSessionStore {
    pub(crate) async fn picker_page(
        &self,
        scope: Scope,
        query: String,
        limit: usize,
        offset: usize,
    ) -> anyhow::Result<Vec<Row>> {
        self.init_titles().await?;
        let query = query.trim().to_lowercase();
        self.with_connection(move |db| {
            branches::init_branches(db)?;
            if !query.is_empty() {
                // SQLite's built-in lower() only handles ASCII.
                db.create_scalar_function(
                    "picker_contains",
                    2,
                    FunctionFlags::SQLITE_DETERMINISTIC,
                    |ctx| {
                        Ok(ctx.get::<Option<String>>(0)?.is_some_and(|text| {
                            text.to_lowercase()
                                .contains(ctx.get_raw(1).as_str().unwrap_or_default())
                        }))
                    },
                )?;
            }
            let (device, directory, worktrees) = match scope {
                Scope::Local(directory) => (None, Some(directory), None),
                Scope::Remote { device, directory } => {
                    (Some(device.to_string()), Some(directory), None)
                }
                Scope::RemoteWorktrees {
                    device,
                    directories,
                } => (
                    Some(device.to_string()),
                    Some(String::new()),
                    Some(serde_json::to_string(&directories)?),
                ),
                Scope::Unfiltered => (None, None, None),
            };
            let mut statement = db.prepare(&picker_sql(!query.is_empty()))?;
            Ok(statement
                .query_map(
                    params![
                        directory,
                        device,
                        query,
                        limit as i64,
                        offset as i64,
                        worktrees
                    ],
                    |row| {
                        Ok(Row {
                            id: SessionId::new(row.get::<_, String>(0)?),
                            root: row.get(1)?,
                            title: row.get(2)?,
                            pinned: row.get(3)?,
                            updated_at: row.get(4)?,
                        })
                    },
                )?
                .collect::<rusqlite::Result<_>>()?)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{
        AssistantMessage, UserMessage,
        message::Message,
        session::{Session, SessionStore},
    };

    #[tokio::test]
    async fn empty_picker_query_uses_only_compact_metadata_in_every_scope() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open(dir.path().into()).unwrap();
        let mut session = Session::new(SessionId::new("pick-me"));
        session.tui_directory = Some("/project".into());
        session.push(Message::User(UserMessage {
            content: "  First\u{2003}line\n🌍  ".into(),
            browser_client_id: None,
            browser_context: None,
            files: vec![],
            images: vec![],
        }));
        session.push(Message::Assistant(AssistantMessage {
            phase: None,
            content: "Привет из истории".into(),
        }));
        let timestamp = serde_json::to_value(&session).unwrap()["last_message_at"]
            .as_str()
            .unwrap()
            .to_owned();
        store.save(&session).await.unwrap();
        let device = uuid::Uuid::new_v4();
        store.with_connection(move |db| {
            db.execute("INSERT INTO remote_bindings VALUES('binding','profile',?1,'pick-me','{\"project_root\":\"/remote\"}')", [device.to_string()])?;
            Ok(())
        }).await.unwrap();
        let remote = || Scope::Remote {
            device,
            directory: "/remote".into(),
        };
        assert_eq!(
            store
                .picker_page(remote(), "  ПРИВЕТ  ".into(), 1, 0)
                .await
                .unwrap()[0]
                .id
                .as_str(),
            "pick-me"
        );

        store
            .with_connection(|db| {
                let sql = format!("EXPLAIN QUERY PLAN {}", picker_sql(false));
                let mut plan = db.prepare(&sql)?;
                for (directory, device) in [
                    (None, None),
                    (Some("/project"), None),
                    (Some("/remote"), Some("device")),
                ] {
                    let steps = plan
                        .query_map(
                            params![directory, device, "", 1, 0, None::<String>],
                            |row| row.get::<_, String>(3),
                        )?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    assert!(
                        steps
                            .iter()
                            .any(|step| step.contains("s USING COVERING INDEX sessions_recent")),
                        "{steps:?}"
                    );
                }
                // Drop the column entirely: even preparing a statement that refers to it must fail.
                db.execute_batch("ALTER TABLE sessions DROP COLUMN payload")?;
                Ok(())
            })
            .await
            .unwrap();
        for scope in [
            Scope::Unfiltered,
            Scope::Local("/project".into()),
            remote(),
            Scope::RemoteWorktrees {
                device,
                directories: vec!["/launch".into(), "/remote".into()],
            },
        ] {
            let rows = store.picker_page(scope, " \n ".into(), 1, 0).await.unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].id.as_str(), "pick-me");
            assert_eq!(rows[0].title.as_deref(), Some("First line 🌍"));
            assert_eq!(rows[0].updated_at.as_deref(), Some(timestamp.as_str()));
        }
        for scope in [
            Scope::Local("/remote".into()),
            Scope::Remote {
                device,
                directory: "/project".into(),
            },
            Scope::Remote {
                device: uuid::Uuid::new_v4(),
                directory: "/remote".into(),
            },
        ] {
            assert!(
                store
                    .picker_page(scope, String::new(), 100, 0)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }
}
