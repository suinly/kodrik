use crate::platform::OpenOptions;
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, UNIX_EPOCH},
};

use anyhow::{Context, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{Session, SessionId, SessionStore};

pub(crate) const VERSION: i64 = 25;
pub(crate) const DATABASE: &str = "state.sqlite3";

#[derive(Clone)]
pub struct SqliteSessionStore {
    pub(super) connection: Arc<Mutex<Connection>>,
    _ownership: Arc<File>,
    pub(super) directory: PathBuf,
    pub(crate) compaction_running: Arc<Mutex<std::collections::HashSet<String>>>,
    pub(crate) compaction_errors: Arc<Mutex<std::collections::HashMap<String, String>>>,
}

pub(crate) struct SearchSessions {
    pub sessions: Vec<Session>,
    pub scanned: usize,
    pub skipped: usize,
    pub truncated: bool,
}

impl SqliteSessionStore {
    pub async fn set_session_model(&self, id: &str, model: Option<String>) -> anyhow::Result<()> {
        valid_id(id)?;
        if let Some(model) = &model {
            ensure!(
                !model.is_empty() && model.len() <= 512 && !model.chars().any(char::is_control),
                "Invalid model ID"
            );
        }
        let id = id.to_owned();
        self.with_connection(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let updated = tx.execute(
                "UPDATE sessions SET payload=CAST(CASE WHEN ?2 IS NULL THEN json_remove(CAST(payload AS TEXT),'$.model_override')
                    ELSE json_set(CAST(payload AS TEXT),'$.model_override',?2) END AS BLOB) WHERE id=?1",
                params![id, model],
            )?;
            if updated == 0 {
                ensure!(session_model(&tx, &id)?.is_some(), "Session not found");
                if let Some(model) = model {
                    tx.execute("INSERT INTO draft_models(session_id,model) VALUES (?1,?2) ON CONFLICT(session_id) DO UPDATE SET model=excluded.model", params![id, model])?;
                } else {
                    tx.execute("DELETE FROM draft_models WHERE session_id=?1", [&id])?;
                }
            }
            tx.execute("UPDATE schema_meta SET value=CAST(value AS INTEGER)+1 WHERE key='run_view_revision'", [])?;
            tx.commit()?;
            Ok(())
        }).await
    }

    pub(crate) async fn session_model(&self, id: &SessionId) -> anyhow::Result<Option<String>> {
        let id = id.clone();
        self.with_connection(move |db| Ok(session_model(db, id.as_str())?.flatten()))
            .await
    }

    pub(crate) fn load_in_transaction(
        db: &Connection,
        id: &str,
    ) -> anyhow::Result<Option<Session>> {
        load(db, id)
    }

    pub(crate) fn load_history(db: &Connection, id: &str) -> anyhow::Result<Option<Session>> {
        let mut session = load(db, id)?;
        if let Some(session) = &mut session {
            restore_finished_work(db, session)?;
        }
        Ok(session)
    }

    pub(crate) async fn is_draft(&self, id: &str) -> anyhow::Result<bool> {
        let id = id.to_owned();
        self.with_connection(move |db| {
            Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM active_sessions WHERE conversation_id=?1 AND session_id=?1) AND NOT EXISTS(SELECT 1 FROM sessions WHERE id=?1)", [&id], |r| r.get(0))?)
        }).await
    }

    pub(crate) async fn select_idle_session(
        &self,
        conversation: &SessionId,
        id: &SessionId,
    ) -> anyhow::Result<Session> {
        let (conversation, id) = (conversation.clone(), id.clone());
        self.with_connection(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let session = Self::load_history(&tx, id.as_str())?.context("Session not found")?;
            let current = crate::agent::inbox::active_session(&tx, conversation.as_str())?;
            let source_pending: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM runs WHERE conversation_id=?1 AND terminal=0)
                 OR EXISTS(SELECT 1 FROM submissions WHERE conversation_id=?1 AND status='Queued')",
                [conversation.as_str()],
                |r| r.get(0),
            )?;
            ensure!(
                !source_pending
                    && !crate::agent::inbox::session_busy_in(&tx, &current)?
                    && !crate::agent::inbox::session_busy_in(&tx, id.as_str())?,
                crate::agent::inbox::AdmissionRejected("Session is busy")
            );
            super::branches::init_branches(&tx)?;
            select(&tx, conversation.as_str(), id.as_str())?;
            let root = super::branches::root(&tx, id.as_str())?;
            super::branches::select_branch(&tx, &root, id.as_str())?;
            tx.commit()?;
            Ok(session)
        })
        .await
    }

    /// Blocking initialization; async callers must use `open_async`.
    pub fn open(directory: PathBuf) -> anyhow::Result<Self> {
        crate::platform::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&directory)?;
        ensure!(
            fs::symlink_metadata(&directory)?.is_dir(),
            "Session directory is not a regular directory"
        );
        crate::platform::set_private(&directory, 0o700)?;
        let ownership = ownership_lock(&directory, false)?;
        // journal_mode cannot reliably upgrade concurrently even with busy_timeout.
        // Serialize initialization/import, not ordinary operations on open stores.
        let initialization = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .no_follow()
            .open(directory.join("init.lock"))?;
        initialization.lock()?;
        let path = directory.join(DATABASE);
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .no_follow()
            .open(&path)?;
        ensure!(
            file.metadata()?.is_file(),
            "Session database is not a regular file"
        );
        crate::platform::set_file_private(&file, 0o600)?;
        for name in ["state.sqlite3-wal", "state.sqlite3-shm"] {
            let sidecar = directory.join(name);
            match OpenOptions::new()
                .read(true)
                .write(true)
                .no_follow()
                .open(&sidecar)
            {
                Ok(file) => {
                    ensure!(
                        file.metadata()?.is_file(),
                        "Invalid SQLite sidecar {}",
                        sidecar.display()
                    );
                    // The last connection can unlink its sidecars while a new store opens.
                    // Set permissions through the handle, not a now-stale pathname.
                    crate::platform::set_file_private(&file, 0o600)?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        let mut db = Connection::open(&path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(
            version <= VERSION,
            "Unsupported session schema version {version}; expected at most {VERSION}"
        );
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "FULL")?;
        db.pragma_update(None, "foreign_keys", "ON")?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(
            version <= VERSION,
            "Unsupported session schema version {version}"
        );
        if version == 0 {
            let count: i64 = tx.query_row(
                "SELECT count(*) FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'",
                [],
                |r| r.get(0),
            )?;
            ensure!(count == 0, "Unrecognized unversioned session database");
            tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY, payload BLOB NOT NULL, updated_at INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS sessions_recent ON sessions(updated_at DESC, id);
             CREATE TABLE IF NOT EXISTS active_sessions (
                conversation_id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE);
             CREATE TABLE IF NOT EXISTS runs (
                id TEXT PRIMARY KEY, conversation_id TEXT NOT NULL,
                session_id TEXT NOT NULL REFERENCES sessions(id), revision INTEGER NOT NULL,
                terminal INTEGER NOT NULL CHECK(terminal IN (0,1)), payload BLOB NOT NULL);
             CREATE UNIQUE INDEX IF NOT EXISTS one_live_run ON runs(conversation_id) WHERE terminal=0;
             CREATE TABLE IF NOT EXISTS tool_executions (
                run_id TEXT NOT NULL REFERENCES runs(id), call_id TEXT NOT NULL,
                payload BLOB NOT NULL, PRIMARY KEY(run_id, call_id));
             CREATE TABLE IF NOT EXISTS submissions (
                id TEXT PRIMARY KEY, conversation_id TEXT NOT NULL, request_id TEXT NOT NULL,
                payload_hash TEXT NOT NULL, sequence INTEGER NOT NULL, payload BLOB NOT NULL,
                UNIQUE(conversation_id, request_id), UNIQUE(conversation_id, sequence));
             CREATE TABLE IF NOT EXISTS schema_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             PRAGMA user_version=1;"
        )?;
        }
        if version < 2 {
            tx.execute_batch("CREATE TABLE run_controls (run_id TEXT PRIMARY KEY, cancel_reason TEXT NOT NULL); PRAGMA user_version=2;")?;
        }
        if version < 3 {
            tx.execute_batch(
                "ALTER TABLE submissions ADD COLUMN status TEXT NOT NULL DEFAULT 'Queued';
                ALTER TABLE submissions ADD COLUMN run_id TEXT;
                ALTER TABLE submissions ADD COLUMN session_id TEXT;
                CREATE INDEX submissions_pending ON submissions(conversation_id,status,sequence);
                CREATE TABLE inbox_controls(conversation_id TEXT PRIMARY KEY,reason TEXT NOT NULL);
                PRAGMA user_version=3;",
            )?;
        }
        if version < 4 {
            tx.execute_batch("CREATE TABLE deliveries(id TEXT PRIMARY KEY,run_id TEXT NOT NULL,conversation_id TEXT NOT NULL,payload BLOB NOT NULL); CREATE INDEX deliveries_conversation ON deliveries(conversation_id); PRAGMA user_version=4;")?;
        }
        if version < 5 {
            crate::agent::run_view::migrate(&tx)?;
        }
        if version < 6 {
            crate::agent::compact::migrate(&tx)?;
        }
        if version < 7 {
            crate::web::push_store::migrate(&tx)?;
        }
        if version < 8 {
            crate::web::push_store::migrate_presence(&tx)?;
        }
        if version < 9 {
            crate::agent::command_audit::migrate(&tx)?;
        }
        if version < 10 {
            crate::agent::command_audit::migrate_settings(&tx)?;
        }
        if version < 11 {
            crate::agent::command_audit::migrate_modes(&tx, version >= 9)?;
        }
        if version < 12 {
            crate::remote::store::migrate(&tx)?;
        }
        if version < 13 {
            crate::remote::store::migrate_attachments(&tx)?;
        }
        if version < 14 {
            super::activity::migrate(&tx)?;
        }
        if version < 15 {
            tx.execute_batch(
                "DROP TRIGGER IF EXISTS delete_active_session;
                 CREATE TABLE active_sessions_draft (
                    conversation_id TEXT PRIMARY KEY, session_id TEXT NOT NULL);
                 INSERT INTO active_sessions_draft SELECT * FROM active_sessions;
                 DROP TABLE active_sessions;
                 ALTER TABLE active_sessions_draft RENAME TO active_sessions;
                 CREATE TRIGGER delete_active_session AFTER DELETE ON sessions BEGIN
                    DELETE FROM active_sessions WHERE session_id=OLD.id;
                 END;
                 PRAGMA user_version=15;",
            )?;
        }
        if version < 16 {
            super::activity::migrate_listing(&tx)?;
        }
        if version < 17 {
            tx.execute_batch("CREATE TABLE IF NOT EXISTS draft_models(session_id TEXT PRIMARY KEY, model TEXT NOT NULL); PRAGMA user_version=17;")?;
        }
        if version < 18 {
            crate::billing::migrate(&tx)?;
        }
        if version < 19 {
            crate::billing::migrate_child_origin(&tx)?;
        }
        if version < 20 {
            crate::billing::migrate_call_dates(&tx)?;
        }
        if version < 21 {
            super::activity::migrate_picker_listing(&tx)?;
            // Reverse scan gives terminal ASC and implicit rowid DESC for the latest run.
            tx.execute_batch(
                "CREATE INDEX IF NOT EXISTS runs_session_terminal ON runs(session_id, terminal DESC);
                 CREATE INDEX IF NOT EXISTS remote_operations_call ON remote_operations(call_id);
                 PRAGMA user_version=21;",
            )?;
        }
        if version < 22 {
            crate::agent::command_audit::migrate_read_only_mode(&tx)?;
            tx.pragma_update(None, "user_version", 22)?;
        }
        if version < 23 {
            crate::agent::command_audit::migrate_mode_changes(&tx)?;
            tx.pragma_update(None, "user_version", 23)?;
        }
        if version < 24 {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS telegram_wakeup_replies (
                    interface TEXT NOT NULL, chat INTEGER NOT NULL, message_id INTEGER NOT NULL,
                    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                    generation TEXT NOT NULL,
                    PRIMARY KEY(interface, chat, message_id)
                 );
                 CREATE INDEX IF NOT EXISTS telegram_wakeup_replies_session ON telegram_wakeup_replies(session_id);
                 PRAGMA user_version=24;",
            )?;
        }
        if version < 25 {
            tx.execute_batch("CREATE TABLE IF NOT EXISTS async_questions (id TEXT PRIMARY KEY, run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE, session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE, recipient TEXT NOT NULL, payload BLOB NOT NULL); CREATE INDEX IF NOT EXISTS async_questions_session ON async_questions(session_id, recipient); PRAGMA user_version=25;")?;
        }
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS web_sidebar_queued ON submissions(conversation_id)
             WHERE status='Queued';",
        )?;
        super::branches::init_branches(&tx)?;
        tx.commit()?;
        import_legacy(&mut db, &directory)?;
        // SQLite derives sidecar permissions from the already-private main database.
        crate::platform::sync_directory(&directory)?;
        Ok(Self {
            connection: Arc::new(Mutex::new(db)),
            compaction_errors: Default::default(),
            compaction_running: Default::default(),
            _ownership: Arc::new(ownership),
            directory,
        })
    }

    pub async fn open_async(directory: PathBuf) -> anyhow::Result<Self> {
        tokio::task::spawn_blocking(move || Self::open(directory)).await?
    }

    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    pub(crate) fn attachment_directory(&self) -> PathBuf {
        self.directory.join("attachments")
    }

    pub(crate) async fn with_connection<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Connection) -> anyhow::Result<T> + Send + 'static,
    ) -> anyhow::Result<T> {
        let store = self.clone();
        crate::agent::run_state::spawn_owned_blocking(move || {
            let mut db = store
                .connection
                .lock()
                .map_err(|_| anyhow::anyhow!("Session database lock poisoned"))?;
            let result = operation(&mut db);
            drop(db);
            // Retain the complete store (including migration ownership) even
            // when the async caller is cancelled before this worker finishes.
            drop(store);
            result
        })
        .await?
    }

    /// Select bounded payloads in a read transaction; never materialize the whole history.
    pub(crate) async fn search_sessions(
        &self,
        id: Option<String>,
    ) -> anyhow::Result<SearchSessions> {
        self.with_connection(move |db| {
            const MAX_SESSION: u64 = 16 * 1024 * 1024;
            const MAX_TOTAL: u64 = 64 * 1024 * 1024;
            const MAX_COUNT: usize = 1000;
            let tx = db.transaction()?;
            let mut query = tx.prepare(
                "SELECT id, length(payload) FROM sessions
                 WHERE (?1 IS NULL OR id=?1) AND substr(id,1,10) != 'companion:'
                 ORDER BY updated_at DESC, id LIMIT 1001",
            )?;
            let candidates = query
                .query_map([id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut result = SearchSessions {
                sessions: Vec::new(),
                scanned: 0,
                skipped: 0,
                truncated: candidates.len() > MAX_COUNT,
            };
            let mut bytes = 0;
            for (id, size) in candidates.into_iter().take(MAX_COUNT) {
                if bytes >= MAX_TOTAL {
                    result.truncated = true;
                    break;
                }
                result.scanned += 1;
                if size > MAX_SESSION {
                    result.skipped += 1;
                    continue;
                }
                if size > MAX_TOTAL - bytes {
                    result.skipped += 1;
                    result.truncated = true;
                    continue;
                }
                let payload: Vec<u8> =
                    tx.query_row("SELECT payload FROM sessions WHERE id=?1", [&id], |r| {
                        r.get(0)
                    })?;
                bytes += payload.len() as u64;
                match decode(&id, &payload) {
                    Ok(session) => result.sessions.push(session),
                    Err(error) => {
                        result.skipped += 1;
                        log::warn!("Skipping invalid session {id}: {error}");
                    }
                }
            }
            Ok(result)
        })
        .await
    }
}

fn valid_id(id: &str) -> anyhow::Result<()> {
    ensure!(
        !id.is_empty()
            && id != "."
            && id != ".."
            && !id.contains(['/', '\\'])
            && !id.chars().any(char::is_control),
        "Invalid session ID"
    );
    Ok(())
}

pub(crate) fn ownership_lock(directory: &Path, exclusive: bool) -> anyhow::Result<File> {
    crate::platform::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .no_follow()
        .open(directory.join("store.lock"))?;
    let result = if exclusive {
        lock.try_lock()
    } else {
        lock.try_lock_shared()
    };
    result.with_context(|| format!("Session store {} is in use or migrating; stop other Kodrik processes before owner migration", directory.display()))?;
    Ok(lock)
}

fn decode(id: &str, bytes: &[u8]) -> anyhow::Result<Session> {
    let session: Session = serde_json::from_slice(bytes)?;
    ensure!(session.id().as_str() == id, "Session ID mismatch");
    Ok(session)
}

pub(super) fn load(db: &Connection, id: &str) -> anyhow::Result<Option<Session>> {
    valid_id(id)?;
    let bytes: Option<Vec<u8>> = db
        .query_row("SELECT payload FROM sessions WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .optional()?;
    if let Some(bytes) = bytes {
        return Ok(Some(decode(id, &bytes)?));
    }
    let model: Option<String> = db.query_row(
        "SELECT model FROM draft_models WHERE session_id=?1 AND EXISTS(SELECT 1 FROM active_sessions WHERE session_id=?1)",
        [id], |r| r.get(0),
    ).optional()?;
    Ok(model.map(|model| {
        let mut session = Session::new(SessionId::new(id));
        session.set_model_override(Some(model));
        session
    }))
}

fn restore_finished_work(db: &Connection, session: &mut Session) -> anyhow::Result<()> {
    use crate::agent::run_state::RunRecord;

    let mut stmt = db.prepare_cached(
        "SELECT payload FROM runs WHERE session_id=?1 AND terminal=1
         AND json_extract(payload,'$.phase')='Completed' ORDER BY rowid DESC",
    )?;
    let mut rows = stmt.query([session.id().as_str()])?;
    while let Some(row) = rows.next()? {
        let payload: Vec<u8> = row.get(0)?;
        let run: RunRecord = serde_json::from_slice(&payload)?;
        let Some((last, finished_at)) = run
            .history_len
            .and_then(|len| len.checked_sub(1))
            .zip(run.finished_at)
        else {
            continue;
        };
        if session.finished_work(last).is_some()
            || !session.message_time(last).is_some_and(|time| {
                (run.started_at..=finished_at).contains(&time)
            })
        {
            continue;
        }
        // Check timestamps too: a historical length alone can point at a replaced answer.
        let first = run.history_start.unwrap_or_else(|| {
            (0..last)
                .rev()
                .take_while(|&index| {
                    session.message_time(index).is_some_and(|time| time >= run.started_at)
                })
                .last()
                .unwrap_or(last)
        });
        session.record_finished_work(
            last,
            super::FinishedWork {
                first,
                started_at: run.started_at,
                finished_at,
            },
        );
    }
    Ok(())
}

// Distinguish a stored default from a new session whose initial selection comes from its parent.
fn session_model(db: &Connection, id: &str) -> anyhow::Result<Option<Option<String>>> {
    Ok(db.query_row(
        "SELECT json_extract(CAST(payload AS TEXT),'$.model_override') FROM sessions WHERE id=?1
         UNION ALL SELECT (SELECT model FROM draft_models WHERE session_id=?1)
         WHERE EXISTS(SELECT 1 FROM active_sessions WHERE session_id=?1) LIMIT 1",
        [id], |r| r.get(0),
    ).optional()?)
}

pub(crate) fn save(db: &Connection, session: &Session) -> anyhow::Result<()> {
    valid_id(session.id().as_str())?;
    let mut session = std::borrow::Cow::Borrowed(session);
    // A live run can checkpoint an older in-memory copy after a user changes the selection.
    if let Some(model) = session_model(db, session.id().as_str())?
        && model.as_deref() != session.model_override()
    {
        session.to_mut().set_model_override(model);
    }
    db.execute(
        "INSERT INTO sessions(id,payload,updated_at) VALUES (?1,?2,?3)
         ON CONFLICT(id) DO UPDATE SET payload=excluded.payload, updated_at=excluded.updated_at",
        params![
            session.id().as_str(),
            serde_json::to_vec(session.as_ref())?,
            chrono::Utc::now()
                .timestamp_nanos_opt()
                .context("Session timestamp overflow")?
        ],
    )?;
    db.execute(
        "DELETE FROM draft_models WHERE session_id=?1",
        [session.id().as_str()],
    )?;
    super::activity::capture(db, &session)?;
    crate::agent::command_audit::capture_mode(db, &session)
}

pub(crate) fn select(db: &Connection, conversation: &str, id: &str) -> anyhow::Result<()> {
    valid_id(conversation)?;
    let old: Option<String> = db
        .query_row(
            "SELECT session_id FROM active_sessions WHERE conversation_id=?1",
            [conversation],
            |r| r.get(0),
        )
        .optional()?;
    if old.as_deref().unwrap_or(conversation) != id {
        db.execute("UPDATE compaction_jobs SET status='stale',payload=CAST(json_set(payload,'$.status','stale') AS BLOB) WHERE session_id IN (?1,?2) AND status IN ('preparing','ready')",params![old.as_deref().unwrap_or(conversation),id])?;
    }
    db.execute("INSERT INTO active_sessions VALUES (?1,?2) ON CONFLICT(conversation_id) DO UPDATE SET session_id=excluded.session_id", [conversation, id])?;
    Ok(())
}

fn json_files(directory: &Path) -> anyhow::Result<Vec<PathBuf>> {
    match fs::symlink_metadata(directory) {
        Ok(metadata) => ensure!(
            metadata.is_dir(),
            "Legacy session directory is not a regular directory: {}",
            directory.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    }
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.path().extension().is_some_and(|ext| ext == "json") {
            ensure!(
                entry.file_type()?.is_file(),
                "Legacy session is not a regular file: {}",
                entry.path().display()
            );
            paths.push(entry.path());
        }
    }
    paths.sort();
    Ok(paths)
}

fn import_legacy(db: &mut Connection, directory: &Path) -> anyhow::Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if tx
        .query_row(
            "SELECT value FROM schema_meta WHERE key='legacy_imported'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .is_some()
    {
        return Ok(());
    }
    import_files(&tx, directory)?;
    tx.execute("INSERT INTO schema_meta VALUES ('legacy_imported','1')", [])?;
    tx.commit()?;
    Ok(())
}

pub(super) fn import_files(tx: &Connection, directory: &Path) -> anyhow::Result<()> {
    for path in json_files(directory)? {
        (|| -> anyhow::Result<()> {
            let session: Session = serde_json::from_slice(&fs::read(&path)?)?;
            valid_id(session.id().as_str())?;
            let payload = serde_json::to_vec(&session)?;
            let previous: Option<Vec<u8>> = tx
                .query_row(
                    "SELECT payload FROM sessions WHERE id=?1",
                    [session.id().as_str()],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(previous) = previous {
                ensure!(
                    previous == payload,
                    "Conflicting legacy session ID {}",
                    session.id().as_str()
                );
            } else {
                let modified = fs::metadata(&path)?
                    .modified()?
                    .duration_since(UNIX_EPOCH)?
                    .as_nanos();
                tx.execute(
                    "INSERT INTO sessions VALUES (?1,?2,?3)",
                    params![session.id().as_str(), payload, i64::try_from(modified)?],
                )?;
                super::activity::capture(tx, &session)?;
                tx.execute(
                    "UPDATE web_chat_activity SET read_revision=revision WHERE session_id=?1",
                    [session.id().as_str()],
                )?;
                tx.execute(
                    "INSERT INTO command_audit_modes VALUES (?1,?2,'trusted')",
                    params![session.id().as_str(), session.generation()],
                )?;
            }
            Ok(())
        })()
        .with_context(|| format!("Cannot import legacy session {}", path.display()))?;
    }
    for path in json_files(&directory.join("active"))? {
        (|| -> anyhow::Result<()> {
            let conversation = path
                .file_stem()
                .and_then(|name| name.to_str())
                .context("Invalid active mapping filename")?;
            let id: SessionId = serde_json::from_slice(&fs::read(&path)?)?;
            valid_id(id.as_str())?;
            ensure!(
                load(tx, id.as_str())?.is_some(),
                "Active mapping refers to missing session {}",
                id.as_str()
            );
            let existing: Option<String> = tx
                .query_row(
                    "SELECT session_id FROM active_sessions WHERE conversation_id=?1",
                    [conversation],
                    |r| r.get(0),
                )
                .optional()?;
            ensure!(
                existing.is_none_or(|old| old == id.as_str()),
                "Conflicting active mapping for {conversation}"
            );
            select(tx, conversation, id.as_str())
        })()
        .with_context(|| format!("Cannot import active mapping {}", path.display()))?;
    }
    Ok(())
}

#[async_trait::async_trait]
impl SessionStore for SqliteSessionStore {
    fn runtime_store(&self) -> Option<&Self> {
        Some(self)
    }
    async fn active_id(&self, conversation: &SessionId) -> anyhow::Result<SessionId> {
        let conversation = conversation.clone();
        self.with_connection(move |db| {
            valid_id(conversation.as_str())?;
            let id: Option<String> = db
                .query_row(
                    "SELECT session_id FROM active_sessions WHERE conversation_id=?1",
                    [conversation.as_str()],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(id.map(SessionId::new).unwrap_or(conversation))
        })
        .await
    }

    async fn new_session(&self, conversation: &SessionId) -> anyhow::Result<Session> {
        let conversation = conversation.clone();
        self.with_connection(move |db| {
            let session = Session::new(SessionId::new(uuid::Uuid::new_v4().to_string()));
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            save(&tx, &session)?;
            select(&tx, conversation.as_str(), session.id().as_str())?;
            tx.commit()?;
            Ok(session)
        })
        .await
    }

    async fn prepare_session(&self, conversation: &SessionId) -> anyhow::Result<Session> {
        let conversation = conversation.clone();
        self.with_connection(move |db| {
            let session = Session::new(SessionId::new(uuid::Uuid::new_v4().to_string()));
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            select(&tx, conversation.as_str(), session.id().as_str())?;
            tx.commit()?;
            Ok(session)
        })
        .await
    }

    async fn list(&self) -> anyhow::Result<Vec<Session>> {
        self.with_connection(|db| {
            let mut query =
                db.prepare("SELECT id,payload FROM sessions ORDER BY updated_at DESC,id")?;
            let mut rows = query.query([])?;
            let mut sessions = Vec::new();
            while let Some(row) = rows.next()? {
                sessions.push(decode(
                    &row.get::<_, String>(0)?,
                    &row.get::<_, Vec<u8>>(1)?,
                )?);
            }
            Ok(sessions)
        })
        .await
    }

    async fn select(&self, conversation: &SessionId, id: &SessionId) -> anyhow::Result<Session> {
        let (conversation, id) = (conversation.clone(), id.clone());
        self.with_connection(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let session = load(&tx, id.as_str())?.context("Session not found")?;
            select(&tx, conversation.as_str(), id.as_str())?;
            tx.commit()?;
            Ok(session)
        })
        .await
    }

    async fn load(&self, id: &SessionId) -> anyhow::Result<Option<Session>> {
        let id = id.clone();
        self.with_connection(move |db| {
            let tx = db.transaction()?;
            Self::load_history(&tx, id.as_str())
        })
        .await
    }

    async fn save(&self, session: &Session) -> anyhow::Result<()> {
        let session = session.clone();
        self.with_connection(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            save(&tx, &session)?;
            tx.commit()?;
            Ok(())
        })
        .await
    }

    async fn delete(&self, id: &SessionId) -> anyhow::Result<()> {
        let id = id.clone();
        self.with_connection(move |db| {
            valid_id(id.as_str())?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for id in crate::agent::subagents::with_children(&tx, vec![id.0])? {
                ensure!(!crate::agent::inbox::session_busy_in(&tx, &id)?, "Session has unfinished work; stop or recover before deletion");
                tx.execute("DELETE FROM tool_executions WHERE run_id IN (SELECT id FROM runs WHERE session_id=?1)", [&id])?;
                tx.execute("DELETE FROM run_controls WHERE run_id IN (SELECT id FROM runs WHERE session_id=?1)", [&id])?;
                tx.execute("DELETE FROM deliveries WHERE run_id IN (SELECT id FROM runs WHERE session_id=?1)", [&id])?;
                tx.execute("DELETE FROM submissions WHERE session_id=?1 OR conversation_id=?1 OR run_id IN (SELECT id FROM runs WHERE session_id=?1)", [&id])?;
                tx.execute("DELETE FROM inbox_controls WHERE conversation_id=?1", [&id])?;
                tx.execute("DELETE FROM runs WHERE session_id=?1", [&id])?;
                tx.execute("DELETE FROM compaction_jobs WHERE session_id=?1", [&id])?;
                tx.execute("DELETE FROM sessions WHERE id=?1", [&id])?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }
}

impl SqliteSessionStore {
    #[cfg(test)]
    pub(crate) async fn commit_step(
        &self,
        expected_revision: i64,
        session: &Session,
        run: &crate::agent::run_state::RunRecord,
        tool: Option<&crate::agent::run_state::ToolExecution>,
    ) -> anyhow::Result<()> {
        self.commit_owned_step(expected_revision, session, run, tool, None)
            .await
    }

    pub(crate) async fn commit_owned_step(
        &self,
        expected_revision: i64,
        session: &Session,
        run: &crate::agent::run_state::RunRecord,
        tool: Option<&crate::agent::run_state::ToolExecution>,
        ownership: Option<Arc<super::ExecutionOwnership>>,
    ) -> anyhow::Result<()> {
        let (mut session, mut run, tool) = (session.clone(), run.clone(), tool.cloned());
        self.with_connection(move |db| {
            let _ownership = ownership;
            ensure!(run.schema_version == 1 && run.revision == expected_revision + 1, "Invalid run revision");
            ensure!(run.session_id == session.id().as_str(), "Run session binding changed");
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let cancelled: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM run_controls WHERE run_id=?1)", [&run.id], |r|r.get(0))?;
            ensure!(!cancelled || matches!(run.phase, crate::agent::run_state::RunPhase::Cancelled), "Run cancellation requested");
            run.cancel_requested |= cancelled;
            let previous: Option<(i64, Vec<u8>)> = tx.query_row(
                "SELECT revision,payload FROM runs WHERE id=?1", [&run.id], |r| Ok((r.get(0)?,r.get(1)?)),
            ).optional()?;
            if matches!(run.phase,crate::agent::run_state::RunPhase::EnvironmentPaused{..}) {
                crate::remote::store::prepare_environment_pause(&tx,&mut run,&mut session)?;
            }
            if matches!(run.phase, crate::agent::run_state::RunPhase::Completed)
                && let (Some(first), Some(finished_at), Some(last)) =
                    (run.history_start, run.finished_at, session.messages().len().checked_sub(1))
            {
                session.record_finished_work(last, super::FinishedWork {
                    first, started_at: run.started_at, finished_at,
                });
            }
            let payload = serde_json::to_vec(&run)?;
            let mut history_advanced=false;
            let mut interrupted_attempt=!run.attempt_active && !run.phase.terminal();
            if let Some((revision, previous)) = &previous {
                // Retrying an identical transaction after an unknown commit outcome is harmless.
                if *revision == run.revision && *previous == payload {
                    let mut saved = load(&tx, &run.session_id)?.context("Run session missing")?;
                    saved.set_model_override(session.model_override().map(str::to_owned));
                    ensure!(serde_json::to_vec(&saved)? == serde_json::to_vec(&session)?, "Duplicate checkpoint session conflict");
                    if let Some(tool) = &tool {
                        let saved: Vec<u8> = tx.query_row("SELECT payload FROM tool_executions WHERE run_id=?1 AND call_id=?2", params![run.id,tool.call.call_id], |r|r.get(0))?;
                        ensure!(saved == serde_json::to_vec(tool)?, "Duplicate checkpoint tool conflict");
                    }
                    return Ok(());
                }
                let old: crate::agent::run_state::RunRecord = serde_json::from_slice(previous)?;
                history_advanced=run.history_len>old.history_len;
                interrupted_attempt |= run.recovery_attempts>old.recovery_attempts;
                ensure!(*revision == expected_revision && !old.phase.terminal(), "Stale or terminal run checkpoint");
                ensure!(old.session_id == run.session_id && old.conversation_id == run.conversation_id, "Run binding changed");
            } else {
                ensure!(expected_revision == 0, "Run checkpoint missing");
                // Terminal preflight failures must not bypass live-run admission either.
                let live: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM runs WHERE terminal=0 AND (conversation_id=?1 OR session_id=?2))",
                    params![run.conversation_id, run.session_id], |r| r.get(0),
                )?;
                ensure!(!live, "Unfinished run owns this conversation or session; recovery required");
                let active: Option<String> = tx.query_row("SELECT session_id FROM active_sessions WHERE conversation_id=?1", [&run.conversation_id], |r|r.get(0)).optional()?;
                if run.routing_from.is_some() {
                    ensure!(!crate::agent::inbox::session_busy_in(&tx, &run.session_id)?, "Routing target is busy");
                }
                let expected_active=run.routing_from.as_deref().unwrap_or(&run.session_id);
                let prebound=if let Some(id)=run.submission_ids.first() {crate::agent::inbox::read_record(&tx,id)?.and_then(|r|r.session_id).is_some_and(|id|id==run.session_id)} else {false};
                ensure!(prebound || active.as_deref().unwrap_or(&run.conversation_id) == expected_active, "Active session changed before run");
                if let Some(id)=run.submission_ids.first() {
                    // A persisted Stop must also fence a worker that has not written its first checkpoint.
                    let stopped:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM inbox_controls WHERE conversation_id=?1) OR EXISTS(SELECT 1 FROM submissions WHERE conversation_id=?1 AND status='Queued' AND json_extract(payload,'$.request.control')=1)",[&run.conversation_id],|r|r.get(0))?;
                    ensure!(!stopped,"Inbox stopped before run admission");
                    let first:String=tx.query_row("SELECT id FROM submissions WHERE conversation_id=?1 AND status='Queued' AND json_extract(payload,'$.request.control')=0 ORDER BY sequence LIMIT 1",[&run.conversation_id],|r|r.get(0))?;
                    ensure!(*id==first,"Submission is not at the head of the inbox");
                }


            }
            if matches!(run.phase,crate::agent::run_state::RunPhase::Cancelled|crate::agent::run_state::RunPhase::Failed{..}|crate::agent::run_state::RunPhase::EnvironmentPaused{..}) {
                tx.execute("UPDATE compaction_jobs SET status='cancelled',payload=CAST(json_set(payload,'$.status','cancelled') AS BLOB) WHERE run_id=?1 AND status IN ('preparing','ready')",[&run.id])?;
            }
            if run.command_audit && let Some(tool) = &tool
                && tool.result.is_none() {
                crate::agent::command_audit::check_execution(&tx, &run, &tool.call)?;
            }
            save(&tx, &session)?;
            if previous.is_none() && run.routing_from.is_some(){
                select(&tx,&run.conversation_id,&run.session_id)?;
                super::branches::init_branches(&tx)?;
                let root = super::branches::root(&tx, &run.session_id)?;
                super::branches::select_branch(&tx, &root, &run.session_id)?;
            }
            tx.execute("INSERT INTO runs(id,conversation_id,session_id,revision,terminal,payload) VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(id) DO UPDATE SET revision=excluded.revision,terminal=excluded.terminal,payload=excluded.payload",
                params![run.id,run.conversation_id,run.session_id,run.revision,run.phase.terminal(),payload])?;
            if let Some(tool) = &tool {
                let existing: Option<Vec<u8>> = tx.query_row("SELECT payload FROM tool_executions WHERE run_id=?1 AND call_id=?2", params![run.id,tool.call.call_id], |r|r.get(0)).optional()?;
                if let Some(existing) = existing {
                    let old: crate::agent::run_state::ToolExecution = serde_json::from_slice(&existing)?;
                    ensure!(serde_json::to_vec(&old.call)? == serde_json::to_vec(&tool.call)? && old.replay == tool.replay, "Tool identity changed");
                    ensure!(old.result.is_none() || serde_json::to_vec(&old.result)? == serde_json::to_vec(&tool.result)?, "Tool result already committed");
                }
                let count = session.messages().iter().filter(|m| matches!(m, crate::agent::message::Message::ToolResult(r) if r.call_id==tool.call.call_id)).count();
                ensure!(count == usize::from(tool.result.is_some()), "Duplicate or missing tool result in session");
                tx.execute("INSERT INTO tool_executions(run_id,call_id,payload) VALUES(?1,?2,?3) ON CONFLICT(run_id,call_id) DO UPDATE SET payload=excluded.payload", params![run.id,tool.call.call_id,serde_json::to_vec(&tool)?])?;
            }
            super::runtime::checkpoint_async_questions(&tx, &run, &session, tool.as_ref())?;
            crate::agent::inbox::checkpoint_submissions(&tx,&run,&session)?;
            crate::agent::delivery::checkpoint_final(&tx,&run,&session)?;
            crate::web::push_store::checkpoint(&tx,&run,&session)?;
            let approval_owners = tx.prepare("SELECT DISTINCT session_id FROM command_audits WHERE run_id=?1")?
                .query_map([&run.id], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for owner in approval_owners {
                crate::agent::command_audit::notify_pending_approvals(&tx, &owner)?;
            }
            crate::agent::run_view::checkpoint_live(&tx,&run,history_advanced,interrupted_attempt)?;
            #[cfg(test)]
            crate::agent::durable_fixture::checkpoint("before", &run, tool.as_ref())?;
            tx.commit()?;
            #[cfg(test)]
            crate::agent::durable_fixture::checkpoint("after", &run, tool.as_ref())?;
            Ok(())
        }).await
    }
}

impl SqliteSessionStore {
    pub(crate) async fn save_observed(
        &self,
        session: &Session,
        conversation: &SessionId,
        requests: Vec<String>,
    ) -> anyhow::Result<()> {
        let session = session.clone();
        let conversation = conversation.as_str().to_owned();
        self.with_connection(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            save(&tx, &session)?;
            for request in requests {
                let id: Option<String> = tx
                    .query_row(
                        "SELECT id FROM submissions WHERE conversation_id=?1 AND request_id=?2",
                        params![conversation, request],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(id) = id {
                    let mut record = crate::agent::inbox::read_record(&tx, &id)?.unwrap();
                    ensure!(
                        record.status == crate::agent::inbox::SubmissionStatus::Queued,
                        "Observed submission already processed"
                    );
                    record.status = crate::agent::inbox::SubmissionStatus::Done;
                    record.session_id = Some(session.id().as_str().into());
                    crate::agent::inbox::write_record(&tx, &record)?;
                }
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }
}

impl SqliteSessionStore {
    pub(crate) async fn commit_control(&self, id: &str) -> anyhow::Result<()> {
        let id = id.to_owned();
        self.with_connection(move|db| {
            let tx=db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut record=crate::agent::inbox::read_record(&tx,&id)?.context("Control submission missing")?;
            if record.status==crate::agent::inbox::SubmissionStatus::Done {return Ok(());}
            let conversation=&record.request.conversation_id;
            let live:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM runs WHERE conversation_id=?1 AND terminal=0)",[conversation],|r|r.get(0))?;
            ensure!(!live,"Control waits for active run cancellation");
            if record.request.message.text.trim()=="/new" {
                let session=Session::new(SessionId::new(uuid::Uuid::new_v4().to_string()));select(&tx,conversation,session.id().as_str())?;
                record.session_id=Some(session.id().as_str().into());
            }
            record.status=crate::agent::inbox::SubmissionStatus::Done;
            crate::agent::inbox::write_record(&tx,&record)?;
            tx.execute("INSERT INTO inbox_controls VALUES(?1,'Stopped by user; queued follow-ups require new input') ON CONFLICT(conversation_id) DO UPDATE SET reason=excluded.reason",[conversation])?;
            let removed = tx.execute("DELETE FROM async_questions WHERE run_id IN (SELECT id FROM runs WHERE conversation_id=?1)", [conversation])?;
            if removed > 0 {
                tx.execute("UPDATE schema_meta SET value=CAST(value AS INTEGER)+1 WHERE key='run_view_revision'", [])?;
            }
            // An answer may have been queued while the control was waiting to commit.
            let ids=tx.prepare("SELECT id FROM submissions WHERE conversation_id=?1 AND status='Queued' AND json_extract(payload,'$.request.mode')='Steer' AND (sequence<?2 OR json_extract(payload,'$.request.message.async_answer_generation') IS NOT NULL)")?.query_map(params![conversation,record.sequence],|r|r.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;
            for id in ids {let mut record=crate::agent::inbox::read_record(&tx,&id)?.unwrap();record.status=crate::agent::inbox::SubmissionStatus::Cancelled;crate::agent::inbox::write_record(&tx,&record)?;}
            let newer:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM submissions WHERE conversation_id=?1 AND sequence>?2 AND status='Queued' AND json_extract(payload,'$.request.control')=0)",params![conversation,record.sequence],|r|r.get(0))?;
            if newer {tx.execute("DELETE FROM inbox_controls WHERE conversation_id=?1",[conversation])?;}
            tx.commit()?;Ok(())
        }).await
    }
}
