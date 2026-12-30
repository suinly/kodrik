//! Derived, store-local index. SQLite session history remains the only source of excerpts.
use crate::agent::message::{MessageVisibility, WakeupInput};
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, ensure};
use chrono::{DateTime, Utc};
use reqwest::{Client, Url};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::config::AssociativeMemoryConfig;

use super::{
    message::{Message, is_wakeup_event},
    session::{Session, SqliteSessionStore},
};

const BATCH: usize = 8;
const MAX_DIM: usize = 8192;
const MAX_RESPONSE: usize = 4 * 1024 * 1024;
const MAX_INPUT_BYTES: usize = 6000;
const SCAN_LIMIT: usize = 2048;
const HIT_LIMIT: usize = 3;
const MAX_SOURCE_READS: usize = 48;
const MIN_SIMILARITY: f32 = 0.62;
const MAX_SCORE_GAP: f32 = 0.12;
const USER_BYTES: usize = 480;
const ASSISTANT_BYTES: usize = 800;
const MAX_VISIBLE_HITS: usize = 6;
const MAX_VISIBLE_BYTES: usize = 8192;

pub(crate) struct AssociativeMemory {
    enabled: bool,
    client: Client,
    endpoint: Url,
    model: String,
    api_key: Option<String>,
    namespace: String,
    // Values indicate another schedule arrived during the current pass.
    workers: Mutex<HashMap<PathBuf, bool>>,
    embed_worker: tokio::sync::Semaphore,
}

/// Owned so the shadow pass can carry it across tasks. Never persisted.
#[derive(Clone)]
pub(crate) struct RecallHit {
    date: chrono::NaiveDate,
    session_id: String,
    generation: String,
    message_index: usize,
    user: String,
    assistant: String,
}

impl RecallHit {
    pub(crate) fn snippet(&self) -> String {
        format!(
            "{}\nSource: {}\nUser: {}\nAssistant: {}",
            self.date,
            serde_json::json!({
                "session_id": self.session_id,
                "generation": self.generation,
                "message_index": self.message_index,
            }),
            self.user,
            self.assistant,
        )
    }
}

// The date and source vary across copies of a turn. Compare the actual rendered
// exchange, not the full (possibly clipped) source or just the user question.
fn excerpt_key(snippet: &str) -> [u8; 32] {
    exchange_key(snippet.splitn(3, '\n').nth(2).unwrap_or(snippet))
}

fn exchange_key(text: &str) -> [u8; 32] {
    let normalized = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    Sha256::digest(normalized.as_bytes()).into()
}

struct RecallBudget {
    remaining: usize,
    bytes: usize,
    seen: HashSet<[u8; 32]>,
}

impl Default for RecallBudget {
    fn default() -> Self {
        Self {
            remaining: MAX_VISIBLE_HITS,
            // Reserve the header and JSON array brackets for the next note.
            bytes: MAX_VISIBLE_BYTES - super::associative_turn::RECALL_NOTE_PREFIX.len() - 2,
            seen: HashSet::new(),
        }
    }
}

impl RecallBudget {
    fn visible(session: &Session) -> Self {
        let mut budget = Self::default();
        let through = session.compaction().map_or(0, |(through, _)| through);
        let mut reply = None;
        for (index, message) in session.messages().iter().enumerate().skip(through).rev() {
            let user = match message {
                Message::Assistant(answer) if !answer.content.trim().is_empty() => {
                    reply.get_or_insert(clip(answer.content.trim(), ASSISTANT_BYTES));
                    continue;
                }
                Message::User(user) => user,
                _ => continue,
            };
            // A copied exchange can also be present as ordinary conversation.
            if let Some(answer) = reply.take() {
                let question = clip(user.content.trim(), USER_BYTES);
                budget.seen.insert(exchange_key(&format!(
                    "User: {question}\nAssistant: {answer}"
                )));
            }
            let Some(note) = session.recall_note(index) else {
                continue;
            };
            budget.bytes = budget.bytes.saturating_sub(note.len());
            if budget.bytes == 0 {
                break;
            }
            if let Some(excerpts) = super::associative_turn::recall_excerpts(note) {
                budget.remaining = budget.remaining.saturating_sub(excerpts.len());
                budget
                    .seen
                    .extend(excerpts.iter().map(|text| excerpt_key(text)));
                if budget.remaining == 0 {
                    break;
                }
            }
        }
        budget
    }

    fn admit(&mut self, hit: &RecallHit) -> bool {
        let snippet = hit.snippet();
        // Include JSON escaping and reserve a separator, even for the first hit.
        let size = serde_json::json!(snippet).to_string().len() + 1;
        if self.remaining == 0 || size > self.bytes || !self.seen.insert(excerpt_key(&snippet)) {
            return false;
        }
        self.remaining -= 1;
        self.bytes -= size;
        true
    }
}

// Recent context can otherwise make a bare acknowledgement look highly relevant.
fn recall_query(text: &str) -> bool {
    let words = text.trim_matches(|c: char| !c.is_alphanumeric());
    !words.is_empty()
        && !matches!(
            words.to_lowercase().as_str(),
            "ok" | "okay"
                | "thanks"
                | "thank you"
                | "got it"
                | "спасибо"
                | "ок"
                | "понял"
                | "поняла"
        )
}

impl AssociativeMemory {
    pub(crate) fn new(config: &AssociativeMemoryConfig) -> anyhow::Result<Self> {
        let endpoint = embedding_endpoint(config.base_url.trim_end_matches('/'))?;
        ensure!(!config.model.trim().is_empty(), "Missing embedding model");
        let namespace = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&(
                "associative-turn-v1",
                endpoint.as_str(),
                &config.model,
            ))?)
        );
        Ok(Self {
            enabled: config.enabled,
            client: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .connect_timeout(Duration::from_secs(2))
                .timeout(Duration::from_secs(10))
                .build()?,
            endpoint,
            model: config.model.clone(),
            api_key: config.api_key.clone(),
            namespace,
            workers: Mutex::default(),
            embed_worker: tokio::sync::Semaphore::new(1),
        })
    }

    pub(crate) fn schedule(self: &Arc<Self>, store: SqliteSessionStore) {
        if !self.enabled || !personal_store(&store) {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let path = store.directory().to_owned();
        {
            let mut workers = self.workers.lock().unwrap();
            if let Some(pending) = workers.get_mut(&path) {
                *pending = true;
                return;
            }
            workers.insert(path.clone(), false);
        }
        let mut worker = Worker {
            memory: self.clone(),
            path,
            active: true,
        };
        runtime.spawn(async move {
            loop {
                if worker.memory.backfill(&store).await.is_err() {
                    // Do not log history, provider response bodies, or credentials.
                    log::debug!(
                        "Associative memory backfill stopped; will retry on a subsequent schedule"
                    );
                    break;
                }
                if !worker.take_pending() {
                    break;
                }
            }
        });
    }

    async fn backfill(&self, store: &SqliteSessionStore) -> anyhow::Result<()> {
        store.with_connection(init).await?;
        let mut before_rowid = i64::MAX;
        loop {
            let namespace = self.namespace.clone();
            let work = store
                .with_connection(move |db| next_batch(db, &namespace, before_rowid))
                .await?;
            let Some(last) = work.last() else {
                return Ok(());
            };
            before_rowid = last.rowid;
            let inputs: Vec<_> = work
                .iter()
                .filter_map(|item| item.turn.as_ref().map(Turn::input))
                .collect();
            let vectors = if inputs.is_empty() {
                Vec::new()
            } else {
                let _permit = self.embed_worker.acquire().await?;
                self.embed(&inputs).await?
            };
            let namespace = self.namespace.clone();
            store
                .with_connection(move |db| finish_batch(db, &namespace, work, vectors))
                .await?;
            tokio::task::yield_now().await;
        }
    }

    pub(crate) async fn recall(
        &self,
        store: &SqliteSessionStore,
        session: &Session,
        query: &str,
        excluded: &[RecallHit],
    ) -> Vec<RecallHit> {
        self.lookup(store, session, query, excluded, true).await
    }

    pub(super) async fn recall_cue(
        &self,
        store: &SqliteSessionStore,
        session: &Session,
        cue: &str,
        excluded: &[RecallHit],
    ) -> Vec<RecallHit> {
        self.lookup(store, session, cue, excluded, false).await
    }

    async fn lookup(
        &self,
        store: &SqliteSessionStore,
        session: &Session,
        query: &str,
        excluded: &[RecallHit],
        with_context: bool,
    ) -> Vec<RecallHit> {
        let query = query.trim();
        if !self.enabled
            || !personal_store(store)
            || !personal_session(session)
            || !recall_query(clip(query, MAX_INPUT_BYTES))
            || is_wakeup_event(query)
        {
            return Vec::new();
        }
        let mut budget = RecallBudget::visible(session);
        if budget.remaining == 0 || budget.bytes == 0 {
            return Vec::new();
        }
        budget
            .seen
            .extend(excluded.iter().map(|hit| excerpt_key(&hit.snippet())));
        let current = session.id().as_str().to_owned();
        let namespace = self.namespace.clone();
        let has_candidates = store.with_connection({
            let current = current.clone();
            let namespace = namespace.clone();
            move |db| {
                let initialized = db.query_row("SELECT 1 FROM sqlite_schema WHERE name='associative_turn_index' AND type='table'", [], |_| Ok(()))
                    .optional()?.is_some();
                Ok(initialized && db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM associative_turn_index WHERE namespace=?1 AND session_id<>?2 AND vector IS NOT NULL)",
                    params![namespace, current], |r| r.get(0),
                )?)
            }
        }).await.unwrap_or_default();
        if !has_candidates {
            return Vec::new();
        }
        let query = clip(query, MAX_INPUT_BYTES);
        let input = if with_context {
            turn_query(session, query)
        } else {
            query.to_owned()
        };
        let Ok(mut vectors) = self.embed(&[input]).await else {
            return Vec::new();
        };
        let Some(vector) = vectors.pop() else {
            return Vec::new();
        };
        store
            .with_connection(move |db| ranked_hits(db, &namespace, &current, &vector, budget))
            .await
            .unwrap_or_default()
    }

    async fn embed(&self, inputs: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
        let mut request = self
            .client
            .post(self.endpoint.clone())
            .json(&serde_json::json!({
                "model": self.model, "input": inputs, "encoding_format": "float",
            }));
        if let Some(key) = &self.api_key {
            request = request.bearer_auth(key);
        }
        let mut response = request.send().await?;
        ensure!(
            response.status().is_success(),
            "Embedding endpoint returned an unsuccessful status"
        );
        ensure!(
            response
                .content_length()
                .is_none_or(|len| len <= MAX_RESPONSE as u64),
            "Embedding response too large"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                chunk.len() <= MAX_RESPONSE - bytes.len(),
                "Embedding response too large"
            );
            bytes.extend_from_slice(&chunk);
        }
        decode_embeddings(&bytes, inputs.len())
    }
}

struct Worker {
    memory: Arc<AssociativeMemory>,
    path: PathBuf,
    active: bool,
}

impl Worker {
    fn take_pending(&mut self) -> bool {
        let mut workers = self.memory.workers.lock().unwrap();
        if workers.get_mut(&self.path).is_some_and(std::mem::take) {
            return true;
        }
        workers.remove(&self.path);
        self.active = false;
        false
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if self.active {
            self.memory.workers.lock().unwrap().remove(&self.path);
        }
    }
}

pub(crate) fn embedding_endpoint(raw: &str) -> anyhow::Result<Url> {
    let invalid = "Embedding URL must end in /v1 and use HTTP(S) with a literal loopback IP without credentials, query, or fragment";
    ensure!(
        raw.ends_with("/v1")
            && !raw.contains(['\\', '?', '#'])
            && !raw.chars().any(|c| c.is_control() || c.is_whitespace()),
        "{invalid}"
    );
    let (_, rest) = raw.split_once("://").context(invalid)?;
    let authority = rest.split('/').next().unwrap_or_default();
    ensure!(!authority.contains('@'), "{invalid}");
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split_once(']').context(invalid)?.0
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    let ip: IpAddr = host.parse().ok().context(invalid)?;
    let url = Url::parse(raw).ok().context(invalid)?;
    // Verify the raw literal *and* the client's normalized destination.
    ensure!(
        ip.is_loopback()
            && matches!(url.scheme(), "http" | "https")
            && url
                .host_str()
                .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
                == Some(ip)
            && url.path().ends_with("/v1"),
        "{invalid}"
    );
    Ok(Url::parse(&format!("{url}/embeddings"))?)
}

fn decode_embeddings(bytes: &[u8], count: usize) -> anyhow::Result<Vec<Vec<f32>>> {
    #[derive(Deserialize)]
    struct Response {
        data: Vec<Item>,
    }
    #[derive(Deserialize)]
    struct Item {
        index: usize,
        embedding: Vec<f32>,
    }
    let Response { data } = serde_json::from_slice(bytes)?;
    ensure!(
        data.len() == count && count != 0,
        "Incorrect embedding count"
    );
    let dim = data[0].embedding.len();
    ensure!((1..=MAX_DIM).contains(&dim), "Invalid embedding dimension");
    let mut ordered = vec![Vec::new(); count];
    for Item {
        index,
        mut embedding,
    } in data
    {
        ensure!(
            index < count && ordered[index].is_empty(),
            "Invalid embedding index"
        );
        ensure!(
            embedding.len() == dim && embedding.iter().all(|v| v.is_finite()),
            "Invalid embedding values or dimensions"
        );
        let norm = embedding
            .iter()
            .map(|&v| f64::from(v).powi(2))
            .sum::<f64>()
            .sqrt();
        ensure!(norm > 0.0, "Zero embedding");
        for v in &mut embedding {
            *v = (f64::from(*v) / norm) as f32;
        }
        ordered[index] = embedding;
    }
    Ok(ordered)
}

fn clip(text: &str, max_bytes: usize) -> &str {
    &text[..text.floor_char_boundary(max_bytes.min(text.len()))]
}

fn turn_query(session: &Session, query: &str) -> String {
    let through = session.compaction().map_or(0, |(through, _)| through);
    let mut reply = None;
    let mut recent = Vec::new();
    for (offset, message) in session.messages()[through..].iter().enumerate().rev() {
        match message {
            Message::Assistant(message) if !message.content.trim().is_empty() => {
                reply.get_or_insert(message.content.trim());
            }
            Message::User(user) => {
                let answer = reply.take();
                let text = user.content.trim();
                if user.is_wakeup_event()
                    || session.is_webhook_message(through + offset)
                    || text.starts_with("[Session handoff ")
                    || text.starts_with(super::tools::ask_user::ASYNC_ANSWER_PREFIX)
                    || text.is_empty()
                {
                    continue;
                }
                recent.push((text, answer));
                if recent.len() == 2 {
                    break;
                }
            }
            _ => {}
        }
    }
    const CONTEXT_HEADER: &str = "\nRecent conversation (newest first):";
    if recent.is_empty() || query.len() + CONTEXT_HEADER.len() + 16 >= MAX_INPUT_BYTES {
        return query.to_owned();
    }
    let mut result = format!("User: {query}{CONTEXT_HEADER}");
    for (text, reply) in recent {
        result.push_str("\nUser: ");
        result.push_str(clip(text, 450));
        if let Some(reply) = reply {
            result.push_str("\nAssistant: ");
            result.push_str(clip(reply, 450));
        }
    }
    clip(&result, MAX_INPUT_BYTES).to_owned()
}

fn personal_store(store: &SqliteSessionStore) -> bool {
    // Independently fence known per-group and guest stores, even when their history
    // contains UUID session IDs. Ordinary owner stores are not identified by a name.
    let parts: Vec<_> = store
        .directory()
        .components()
        .map(|p| p.as_os_str())
        .collect();
    !parts.windows(4).any(|p| {
        p[0] == "spaces" && p[1] == "telegram" && (p[3] == "groups" || p[3] == "guest-chats")
    })
}

fn personal_id(id: &str) -> bool {
    !["companion:", "internal:", "webhook:", "cli:once:"]
        .iter()
        .any(|p| id.starts_with(p))
        && !id.contains(":guest")
        && !(id.starts_with("telegram:") && id.split(':').any(|p| p.starts_with('-')))
}

fn personal_session(session: &Session) -> bool {
    personal_id(session.id().as_str())
        && session.telegram_group().is_none()
        && session.child_policy.is_none()
        && session.approval_parent.is_none()
        && session.webhook_instruction.is_none()
}

fn init(db: &mut Connection) -> anyhow::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS associative_turn_index (
            namespace TEXT NOT NULL,
            run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
            session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
            generation TEXT,
            prefix BLOB,
            finished_at INTEGER,
            vector BLOB,
            PRIMARY KEY(namespace, run_id)
         );
         CREATE INDEX IF NOT EXISTS associative_turn_rank ON associative_turn_index(namespace, finished_at DESC, run_id) WHERE vector IS NOT NULL;
         CREATE INDEX IF NOT EXISTS associative_turn_run ON associative_turn_index(run_id);
         CREATE INDEX IF NOT EXISTS associative_turn_session ON associative_turn_index(session_id);",
    )?;
    Ok(())
}

#[derive(Deserialize)]
struct SourceRun {
    id: String,
    session_id: String,
    conversation_id: String,
    history_len: Option<usize>,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    wakeup_history_start: Option<usize>,
    isolated: Option<bool>,
    #[serde(default)]
    handoff_hops: u32,
}

struct Turn {
    generation: String,
    message_index: usize,
    prefix: [u8; 32],
    finished_at: DateTime<Utc>,
    user: String,
    assistant: String,
}

impl Turn {
    fn input(&self) -> String {
        format!("User: {}\nAssistant: {}", self.user, self.assistant)
    }

    fn hit(self, session_id: String) -> RecallHit {
        RecallHit {
            date: self.finished_at.date_naive(),
            session_id,
            generation: self.generation,
            message_index: self.message_index,
            user: clip(&self.user, USER_BYTES).to_owned(),
            assistant: clip(&self.assistant, ASSISTANT_BYTES).to_owned(),
        }
    }
}

struct Work {
    rowid: i64,
    run: String,
    session: String,
    turn: Option<Turn>,
}

fn source_turn(db: &Connection, run_id: &str, session_id: &str) -> anyhow::Result<Option<Turn>> {
    if !personal_id(session_id) {
        return Ok(None);
    }
    let run: Option<Vec<u8>> = db.query_row(
        "SELECT payload FROM runs WHERE id=?1 AND session_id=?2 AND terminal=1 AND json_extract(payload,'$.phase')='Completed'",
        params![run_id, session_id], |r| r.get(0),
    ).optional()?;
    let Some(payload) = run else { return Ok(None) };
    let Ok(run) = serde_json::from_slice::<SourceRun>(&payload) else {
        return Ok(None);
    };
    if run.id != run_id
        || run.session_id != session_id
        || !personal_id(&run.conversation_id)
        || run.isolated == Some(true)
        || run.wakeup_history_start.is_some()
        || run.handoff_hops > 0
    {
        return Ok(None);
    }
    // Steering and UUID sessions can hide the channel in the session record alone.
    let restricted: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM submissions WHERE id IN (SELECT value FROM json_each(?1,'$.submission_ids')) AND (
             json_extract(payload,'$.request.message.is_group')=1 OR
             json_extract(payload,'$.request.message.guest_query_id') IS NOT NULL OR
             json_extract(payload,'$.request.message.guest_user_id') IS NOT NULL OR
             json_extract(payload,'$.request.message.async_answer_generation') IS NOT NULL OR
             json_extract(payload,'$.request.message.webhook') IS NOT NULL OR
             json_extract(payload,'$.request.message.source.interface') IN ('internal','webhook')
         ))",
        [payload], |r| r.get(0),
    )?;
    if restricted {
        return Ok(None);
    }
    let Some(session) = SqliteSessionStore::load_in_transaction(db, session_id)
        .ok()
        .flatten()
    else {
        return Ok(None);
    };
    if !personal_session(&session) || session.generation().is_empty() {
        return Ok(None);
    }
    Ok(extract_turn(&session, &run))
}

fn extract_turn(session: &Session, run: &SourceRun) -> Option<Turn> {
    let end = run.history_len?;
    let finished_at = run.finished_at?;
    let last = end.checked_sub(1)?;
    let prefix = session.messages().get(..end)?;
    let Message::Assistant(assistant) = &prefix[last] else {
        return None;
    };
    let start = prefix[..last]
        .iter()
        .rposition(|msg| matches!(msg, Message::User(_)))?;
    let user = prefix[start].visible_user()?;
    if session.is_webhook_message(start)
        || user.content.starts_with("[Session handoff ")
        || !(run.started_at..=finished_at).contains(&session.message_time(start)?)
        || !(session.message_time(start)?..=finished_at).contains(&session.message_time(last)?)
    {
        return None;
    }
    let user = user.content.trim();
    let assistant = assistant.content.trim();
    if user.is_empty() || assistant.is_empty() {
        return None;
    }
    // Hash exactly the visible text prefix (with role, position, timestamp and origin),
    // not the rest of the session blob. Appends and metadata-only compaction are safe.
    let mut hash = Sha256::new();
    for (index, msg) in prefix.iter().enumerate() {
        let (role, text) = match msg {
            Message::User(u) => (0, u.content.as_str()),
            Message::Assistant(a) => (1, a.content.as_str()),
            Message::ToolCall(_) => (2, ""),
            Message::ToolResult(_) => (3, ""),
            Message::Reasoning { .. } => (4, ""),
        };
        hash.update([role, u8::from(session.is_webhook_message(index))]);
        hash.update(
            session
                .message_time(index)
                .and_then(|time| time.timestamp_nanos_opt())
                .unwrap_or(i64::MIN)
                .to_le_bytes(),
        );
        hash.update((text.len() as u64).to_le_bytes());
        hash.update(text.as_bytes());
    }
    let user = clip(user, MAX_INPUT_BYTES / 2).to_owned();
    let assistant = clip(assistant, MAX_INPUT_BYTES / 2).to_owned();
    Some(Turn {
        generation: session.generation().to_owned(),
        message_index: start,
        prefix: hash.finalize().into(),
        finished_at,
        user,
        assistant,
    })
}

fn next_batch(
    db: &mut Connection,
    namespace: &str,
    before_rowid: i64,
) -> anyhow::Result<Vec<Work>> {
    let tx = db.transaction()?;
    let rows = tx.prepare(
        "SELECT r.rowid,r.id,r.session_id FROM runs r WHERE r.rowid<?2 AND r.terminal=1 AND json_valid(r.payload)
         AND json_extract(r.payload,'$.phase')='Completed'
         AND NOT EXISTS(SELECT 1 FROM associative_turn_index ai WHERE ai.namespace=?1 AND ai.run_id=r.id)
         ORDER BY r.rowid DESC LIMIT ?3",
    )?.query_map(params![namespace, before_rowid, BATCH as i64], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
    })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|(rowid, run, session)| {
            let turn = source_turn(&tx, &run, &session)?;
            Ok(Work {
                rowid,
                run,
                session,
                turn,
            })
        })
        .collect()
}

fn finish_batch(
    db: &mut Connection,
    namespace: &str,
    work: Vec<Work>,
    vectors: Vec<Vec<f32>>,
) -> anyhow::Result<()> {
    let mut vectors = vectors.into_iter();
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for Work {
        run, session, turn, ..
    } in work
    {
        let (generation, prefix, finished, vector) = if let Some(before) = turn {
            let vector = vectors.next().context("Embedding missing from batch")?;
            let Some(after) = source_turn(&tx, &run, &session)? else {
                continue;
            };
            if before.generation != after.generation
                || before.prefix != after.prefix
                || before.finished_at != after.finished_at
            {
                continue;
            }
            (
                Some(after.generation),
                Some(after.prefix),
                Some(after.finished_at.timestamp_micros()),
                Some(
                    vector
                        .into_iter()
                        .flat_map(f32::to_le_bytes)
                        .collect::<Vec<_>>(),
                ),
            )
        } else {
            (None, None, None, None)
        };
        tx.execute(
            "INSERT OR IGNORE INTO associative_turn_index(namespace,run_id,session_id,generation,prefix,finished_at,vector)
             SELECT ?1,?2,?3,?4,?5,?6,?7 WHERE EXISTS(SELECT 1 FROM runs WHERE id=?2 AND session_id=?3)",
            params![namespace, run, session, generation, prefix.as_ref().map(|p| &p[..]), finished, vector],
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn ranked_hits(
    db: &mut Connection,
    namespace: &str,
    current: &str,
    query: &[f32],
    mut budget: RecallBudget,
) -> anyhow::Result<Vec<RecallHit>> {
    let tx = db.transaction()?;
    // Exclude the current session and other branches of it (which share history).
    let mut stmt = tx.prepare(
        "WITH family(root) AS (SELECT coalesce((SELECT root_id FROM web_chat_branches WHERE session_id=?2),?2))
         SELECT run_id,session_id,generation,prefix,finished_at,vector FROM associative_turn_index
         WHERE namespace=?1 AND vector IS NOT NULL AND session_id<>?2
           AND session_id<>(SELECT root FROM family)
           AND session_id NOT IN (SELECT session_id FROM web_chat_branches WHERE root_id=(SELECT root FROM family))
         ORDER BY finished_at DESC,run_id LIMIT ?3",
    )?;
    let mut rows = stmt.query(params![namespace, current, SCAN_LIMIT as i64])?;
    let mut candidates = Vec::new();
    while let Some(row) = rows.next()? {
        let blob = row.get_ref(5)?.as_blob()?;
        if blob.len() != query.len() * 4 {
            continue;
        }
        let score = blob
            .chunks_exact(4)
            .zip(query)
            .map(|(bytes, q)| f32::from_le_bytes(bytes.try_into().unwrap()) * q)
            .sum::<f32>();
        if score.is_finite() && (MIN_SIMILARITY..=1.001).contains(&score) {
            candidates.push((
                score,
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Vec<u8>>(3)?,
                row.get::<_, i64>(4)?,
            ));
        }
    }
    // The scan was newest-first; ties retain that order.
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut hits = Vec::new();
    let mut floor = MIN_SIMILARITY;
    for (score, run, session, generation, prefix, finished) in
        candidates.into_iter().take(MAX_SOURCE_READS)
    {
        if score < floor {
            break;
        }
        if let Some(turn) = source_turn(&tx, &run, &session)?
            && turn.generation == generation
            && turn.prefix.as_slice() == prefix
            && turn.finished_at.timestamp_micros() == finished
        {
            // Only a validated source can set the relevance window.
            floor = floor.max(score - MAX_SCORE_GAP);
            let hit = turn.hit(session);
            if !budget.admit(&hit) {
                continue;
            }
            hits.push(hit);
            if hits.len() == HIT_LIMIT || budget.remaining == 0 {
                break;
            }
        }
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{
        AssistantMessage, UserMessage,
        run_state::{Checkpoint, RunPhase},
        session::{SessionId, SessionStore},
    };

    #[test]
    fn skips_acknowledgements_but_keeps_short_questions() {
        for query in ["Thanks!", "👍", "ОК.", "..."] {
            assert!(!recall_query(query));
        }
        for query in ["When?", "Паром?", "Thanks, when does it leave?"] {
            assert!(recall_query(query));
        }
    }

    #[test]
    fn visible_budget_counts_real_serialized_bytes_and_excerpts() {
        let mut budget = RecallBudget::default();
        let mut hit = RecallHit {
            date: Utc::now().date_naive(),
            session_id: "past".into(),
            generation: "abc".into(),
            message_index: 0,
            user: "the evening ferry".into(),
            assistant: "Seven".into(),
        };
        hit.assistant = "\u{1}".repeat(800);
        assert!(budget.admit(&hit));
        hit.user = "morning ferry".into();
        assert!(!budget.admit(&hit)); // escaped controls would overflow the total
        for i in 1..MAX_VISIBLE_HITS {
            hit.assistant = format!("Leaves at {i}");
            assert!(budget.admit(&hit));
        }
        hit.assistant = "Another time".into();
        assert!(!budget.admit(&hit));
    }

    #[test]
    fn validates_literal_loopback_and_v1() {
        assert_eq!(
            embedding_endpoint("http://127.0.0.1:8080/v1")
                .unwrap()
                .path(),
            "/v1/embeddings"
        );
        assert!(embedding_endpoint("http://[::1]:8080/v1").is_ok());
        for rejected in [
            "http://localhost/v1",
            "http://127.1/v1",
            "http://127.0.0.1/v2",
            "http://@127.0.0.1/v1",
            "http://127.0.0.1/v1?x",
            "http://127.0.0.1/v1#x",
            "http://[::2]/v1",
            "http://127.0.0.1\\@example.org/v1",
        ] {
            assert!(embedding_endpoint(rejected).is_err(), "{rejected}");
        }
    }

    #[test]
    fn embeddings_are_reordered_and_invalid_batches_rejected() {
        let values = decode_embeddings(
            br#"{"data":[{"index":1,"embedding":[0,3]},{"index":0,"embedding":[2,0]}]}"#,
            2,
        )
        .unwrap();
        assert_eq!(values, vec![vec![1.0, 0.0], vec![0.0, 1.0]]);
        for invalid in [
            r#"{"data":[{"index":1,"embedding":[1]},{"index":1,"embedding":[2]}]}"#,
            r#"{"data":[{"index":0,"embedding":[1]},{"index":2,"embedding":[2]}]}"#,
            r#"{"data":[{"index":0,"embedding":[1]},{"index":1,"embedding":[2,3]}]}"#,
            r#"{"data":[{"index":0,"embedding":[0]},{"index":1,"embedding":[1]}]}"#,
            r#"{"data":[{"index":0,"embedding":[1e99]},{"index":1,"embedding":[1]}]}"#,
            r#"{"data":[{"index":0,"embedding":[1]}]}"#,
        ] {
            assert!(
                decode_embeddings(invalid.as_bytes(), 2).is_err(),
                "{invalid}"
            );
        }
    }

    async fn save_turn(
        store: &SqliteSessionStore,
        id: &str,
        conversation: &str,
        completed: bool,
    ) -> Session {
        let mut session = Session::new(SessionId::new(id));
        let mut checkpoint = Checkpoint::new(store, &SessionId::new(conversation), &session);
        checkpoint.record.isolated = Some(false);
        store
            .with_connection({
                let id = id.to_owned();
                let conversation = conversation.to_owned();
                move |db| {
                    db.execute(
                        "INSERT INTO active_sessions VALUES(?1,?2)",
                        params![conversation, id],
                    )?;
                    Ok(())
                }
            })
            .await
            .unwrap();
        session.push(Message::User(UserMessage {
            content: "the evening ferry".into(),
            browser_client_id: None,
            browser_context: None,
            images: vec![],
            files: vec![],
        }));
        session.push(Message::Assistant(AssistantMessage {
            phase: None,
            content: "Leaves at seven.".into(),
        }));
        checkpoint
            .save(
                &session,
                if completed {
                    RunPhase::Completed
                } else {
                    RunPhase::NeedModel
                },
                None,
            )
            .await
            .unwrap();
        session
    }

    #[tokio::test]
    async fn contextual_recall_resolves_a_short_followup_without_using_webhook_payloads() {
        use axum::{Json, Router, routing::post};
        use serde_json::{Value, json};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().route(
                    "/v1/embeddings",
                    post(|Json(body): Json<Value>| async move {
                        let inputs = body["input"].as_array().unwrap();
                        let query = inputs[0].as_str().unwrap();
                        let vector = if inputs.len() == 1
                            && query.starts_with("User: When does it leave?")
                            && query.contains("User: Let's talk about the evening ferry.")
                            && query.contains("Assistant: Yes, the evening ferry.")
                            && !query.contains("unrelated webhook")
                        {
                            [1.0, 0.0]
                        } else {
                            [0.0, 1.0]
                        };
                        Json(json!({"data":[{"index":0,"embedding":vector}]}))
                    }),
                ),
            )
            .await
            .unwrap();
        });
        let root = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open(root.path().to_path_buf()).unwrap();
        let source = save_turn(&store, "past", "cli:past", true).await;
        let memory = AssociativeMemory::new(&AssociativeMemoryConfig {
            base_url,
            enabled: true,
            ..Default::default()
        })
        .unwrap();
        let namespace = memory.namespace.clone();
        store
            .with_connection(move |db| {
                init(db)?;
                let batch = next_batch(db, &namespace, i64::MAX)?;
                finish_batch(db, &namespace, batch, vec![vec![1.0, 0.0]])
            })
            .await
            .unwrap();

        let mut current = Session::new(SessionId::new("current"));
        for (text, reply, webhook) in [
            ("unrelated webhook payload", "unrelated webhook reply", true),
            (
                "Let's talk about the evening ferry.",
                "Yes, the evening ferry.",
                false,
            ),
        ] {
            if webhook {
                current.record_webhook_message(json!({}));
            }
            current.push(Message::User(UserMessage {
                content: text.into(),
                browser_client_id: None,
                browser_context: None,
                images: vec![],
                files: vec![],
            }));
            current.push(Message::Assistant(AssistantMessage {
                phase: None,
                content: reply.into(),
            }));
        }
        let hits = memory
            .recall(&store, &current, "When does it leave?", &[])
            .await;
        server.abort();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].snippet().contains("Leaves at seven."));

        use crate::agent::{
            ContextBuilder, associative_turn,
            tools::{ContextReadTool, Tool},
        };
        let recall = associative_turn::Recall::new(&current, "When does it leave?", &hits);
        let input = |text: &str| {
            Message::User(UserMessage {
                content: text.into(),
                browser_client_id: None,
                browser_context: None,
                images: vec![],
                files: vec![],
            })
        };
        current.push(input("When does it leave?"));
        let note = associative_turn::CURRENT
            .scope(recall, async { associative_turn::note(&current).unwrap() })
            .await;
        current.record_recall_note(note.clone());
        let excerpts = associative_turn::recall_excerpts(&note).unwrap();
        let reference: Value = serde_json::from_str(
            excerpts[0]
                .lines()
                .find_map(|line| line.strip_prefix("Source: "))
                .expect("missing recall source"),
        )
        .unwrap();
        assert_eq!(
            reference,
            json!({"session_id":"past", "generation":source.generation(), "message_index":0})
        );
        let original = ContextReadTool::new(root.path())
            .execute(reference)
            .await
            .unwrap();
        assert_eq!(original.output["text"], "the evening ferry");

        let builder = ContextBuilder::new("base");
        let first = builder.build(&current);
        let messages = serde_json::to_value(&first.messages).unwrap();
        let instructions = first.instructions.into_owned();
        let notes = first.turn_clocks;
        assert!(notes.contains(&(5, note)));
        current.push(Message::Assistant(AssistantMessage {
            phase: None,
            content: "Seven.".into(),
        }));
        current.push(input("Thanks!"));
        store.save(&current).await.unwrap();
        let restored = store.load(current.id()).await.unwrap().unwrap();
        let mut budget = RecallBudget::visible(&restored);
        assert_eq!(budget.remaining, MAX_VISIBLE_HITS - 1);
        assert_eq!(
            budget.bytes + restored.recall_note(4).unwrap().len(),
            RecallBudget::default().bytes
        );
        let mut copy = hits[0].clone();
        copy.session_id = "other".into();
        copy.user = "THE   evening ferry".into();
        assert!(!budget.admit(&copy));
        copy.assistant = "Leaves at eight.".into();
        assert!(budget.admit(&copy));
        copy.user = "When does it leave?".into();
        copy.assistant = "Seven.".into();
        assert!(!budget.admit(&copy));
        let mut compacted = restored.clone();
        compacted.set_compaction(6, "Older conversation".into());
        assert!(RecallBudget::visible(&compacted).admit(&hits[0]));
        let later = builder.build(&restored);
        assert_eq!(later.instructions, instructions);
        assert_eq!(
            serde_json::to_value(&later.messages[..5]).unwrap(),
            messages
        );
        assert_eq!(later.turn_clocks[..notes.len()], notes);
    }

    #[tokio::test]
    async fn paginated_backfill_excludes_restricted_or_draft_runs_and_survives_append_not_replacement()
     {
        let root = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open(root.path().join("personal")).unwrap();
        let other = SqliteSessionStore::open(root.path().join("other")).unwrap();
        let mut history = save_turn(&store, "personal", "cli:main", true).await;
        let _draft = save_turn(&store, "draft", "cli:draft", false).await;
        for n in 0..=BATCH {
            save_turn(
                &store,
                &format!("uuid-group-{n}"),
                &format!("telegram:bot:-{n}"),
                true,
            )
            .await;
        }
        store
            .with_connection(|db| {
                init(db)?;
                let first = next_batch(db, "test", i64::MAX)?;
                assert_eq!(first.len(), BATCH);
                assert!(first.iter().all(|work| work.turn.is_none()));
                let cursor = first.last().unwrap().rowid;
                finish_batch(db, "test", first, vec![])?;
                let second = next_batch(db, "test", cursor)?;
                assert_eq!(second.len(), 2);
                assert_eq!(second.iter().filter(|work| work.turn.is_some()).count(), 1);
                finish_batch(db, "test", second, vec![vec![1.0]])?;
                assert!(next_batch(db, "test", i64::MAX)?.is_empty());
                assert!(
                    ranked_hits(db, "test", "current", &[0.55], RecallBudget::default())?
                        .is_empty()
                );
                let hits = ranked_hits(db, "test", "current", &[1.0], RecallBudget::default())?;
                assert_eq!(hits.len(), 1);
                assert!(hits[0].snippet().contains("the evening ferry"));
                assert!(
                    ranked_hits(db, "test", "personal", &[1.0], RecallBudget::default())?
                        .is_empty()
                );
                let mut budget = RecallBudget::default();
                assert!(budget.admit(&hits[0]));
                assert!(ranked_hits(db, "test", "current", &[1.0], budget)?.is_empty());
                Ok(())
            })
            .await
            .unwrap();
        other
            .with_connection(|db| {
                init(db)?;
                assert!(
                    ranked_hits(db, "test", "current", &[1.0], RecallBudget::default())?.is_empty()
                );
                Ok(())
            })
            .await
            .unwrap();
        history.push(Message::Assistant(AssistantMessage {
            phase: None,
            content: "An unrelated append".into(),
        }));
        store.save(&history).await.unwrap();
        store.with_connection(|db| {
            assert_eq!(ranked_hits(db, "test", "current", &[1.0], RecallBudget::default())?.len(), 1);
            // A same-generation rewrite with unchanged timestamps must still invalidate the vector.
            db.execute("UPDATE sessions SET payload=CAST(json_set(payload,'$.messages[0].User.content','replaced') AS BLOB) WHERE id='personal'", [])?;
            assert!(ranked_hits(db, "test", "current", &[1.0], RecallBudget::default())?.is_empty());
            Ok(())
        }).await.unwrap();
        store.delete(history.id()).await.unwrap();
        store
            .with_connection(|db| {
                let retained: i64 = db.query_row(
                    "SELECT count(*) FROM associative_turn_index WHERE session_id='personal'",
                    [],
                    |row| row.get(0),
                )?;
                assert_eq!(retained, 0);
                Ok(())
            })
            .await
            .unwrap();
    }
}
