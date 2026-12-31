//! Best-effort projection only. Neither enroll nor migrate an owner here.
use super::*;
use crate::gateway::MessageSource;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

impl GatewayRunner {
    fn horizon_owner(&self, runner: &AgentRunner, source: &MessageSource) -> Option<(u64, String)> {
        let spaces = self.telegram_spaces.as_ref()?;
        let owner = spaces.config.owner.as_ref()?;
        let user = owner.user_id.get();
        (spaces.users.is_owner(user)
            && std::ptr::eq(runner, self.agent_runner.as_ref())
            && source.interface.0 == format!("telegram:{}", owner.interface)
            && source.conversation_id == user.to_string())
        .then(|| (user, format!("{}:{user}:{user}", source.interface)))
    }

    pub(super) async fn project_telegram_input(&self, runner: &AgentRunner, msg: &IncomingMessage) {
        let Some((owner, recipient)) = self.horizon_owner(runner, &msg.source) else {
            return;
        };
        let Some((date, body)) = msg.telegram_private_input.as_deref() else {
            return;
        };
        if msg.telegram_sender_id != Some(owner)
            || msg.is_group
            || msg.telegram_group.is_some()
            || msg.guest_query_id.is_some()
            || msg.guest_user_id.is_some()
            || msg.callback.is_some()
            || msg.is_telegram_question_response()
            || msg.async_answer_generation.is_some()
            || msg.from_tui
            || msg.webhook.is_some()
        {
            return;
        }
        let Some(store) = runner.sqlite_store() else {
            return;
        };
        let (request, date, body) = (msg.request_id.clone(), *date, body.clone());
        if store
            .with_connection(move |db| append(db, &recipient, &request, Some(date), &body))
            .await
            .is_err()
        {
            warn!("Could not project Telegram input to Horizon");
        }
    }

    pub(super) async fn project_telegram_final(
        &self,
        runner: &AgentRunner,
        source: &MessageSource,
        id: &MessageId,
    ) {
        let Some((_, recipient)) = self.horizon_owner(runner, source) else {
            return;
        };
        let Some(store) = runner.sqlite_store() else {
            return;
        };
        let conversation = format!("{}:{}", source.interface, source.conversation_id);
        let id = id.0.clone();
        if store
            .with_connection(move |db| {
                if !db.table_exists(None, "horizon_import")?
                    || !db.table_exists(None, "horizon_events")?
                {
                    return Ok(());
                }
                // checkpoint_final uses run.id as receipt id. Never use session history,
                // explicit tool output or a steering message as proof of the original request.
                let receipt: Option<(String, String)> = db
                    .query_row(
                        "SELECT s.request_id, json_extract(d.payload,'$.payload.Text')
                 FROM deliveries d JOIN runs r ON r.id=d.id AND r.conversation_id=d.conversation_id
                 JOIN submissions s ON s.id=json_extract(r.payload,'$.submission_ids[0]')
                    AND s.run_id=r.id AND s.conversation_id=r.conversation_id
                 WHERE d.conversation_id=?1 AND d.id=d.run_id AND s.status='Done'
                   AND json_extract(d.payload,'$.message_id')=?2
                   AND json_extract(d.payload,'$.status')='Sent'
                   AND coalesce(json_extract(d.payload,'$.notification'),0)=0
                   AND json_extract(r.payload,'$.wakeup_history_start') IS NULL
                 ORDER BY d.rowid DESC LIMIT 1",
                        params![conversation, id],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?;
                if let Some((request, body)) = receipt
                    && !body.trim().is_empty()
                {
                    append(db, &recipient, &request, None, &body)?;
                }
                Ok(())
            })
            .await
            .is_err()
        {
            warn!("Could not project Telegram final to Horizon");
        }
    }
}

fn event_id(request: &str, kind: &str) -> String {
    let hash = Sha256::digest(format!("horizon:telegram:{kind}:{request}"));
    uuid::Uuid::from_bytes(hash[..16].try_into().unwrap()).to_string()
}

fn append(
    db: &Connection,
    recipient: &str,
    request: &str,
    sent_at: Option<i64>,
    body: &str,
) -> anyhow::Result<()> {
    if !db.table_exists(None, "horizon_import")?
        || !db.table_exists(None, "horizon_events")?
        || !db.table_exists(None, "horizon_timeline")?
    {
        return Ok(());
    }
    let kind = if sent_at.is_some() {
        "user"
    } else {
        "assistant"
    };
    // Check consent in the write itself. Re-enabling starts a new window for
    // both delayed Telegram updates and replies to previously projected inputs.
    db.execute(
        "INSERT INTO horizon_events(timeline_id,id,kind,body)
         SELECT t.id,?1,?2,?3 FROM horizon_timeline t
         JOIN horizon_import i ON i.singleton=t.singleton
         WHERE t.singleton=1 AND i.recipient=?6 AND (
             (?4 IS NOT NULL AND ?4 > t.enrolled_at AND ?4 > i.since)
             OR (?4 IS NULL AND EXISTS (
                 SELECT 1 FROM horizon_events e
                 WHERE e.timeline_id=t.id AND e.id=?5 AND e.kind='user'
                   AND e.thread_id IS NULL AND e.seq > i.after_seq)))
         ON CONFLICT(id) DO NOTHING",
        params![
            event_id(request, kind),
            kind,
            body,
            sent_at,
            event_id(request, "user"),
            recipient
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: &str = "telegram:main:42:42";

    fn activate(db: &Connection, since: i64) -> anyhow::Result<()> {
        db.execute(
            "INSERT INTO horizon_import(singleton,recipient,since,after_seq)
             SELECT 1,?1,?2,coalesce(max(seq),0) FROM horizon_events",
            params![OWNER, since],
        )?;
        Ok(())
    }

    fn enrolled() -> anyhow::Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE horizon_timeline(singleton INTEGER,id TEXT UNIQUE,enrolled_at INTEGER);
             INSERT INTO horizon_timeline VALUES(1,'owner',1000);",
        )?;
        db.execute_batch(include_str!("../web/horizon.sql"))?;
        Ok(db)
    }

    fn bodies(db: &Connection) -> anyhow::Result<Vec<String>> {
        let mut stmt = db.prepare("SELECT body FROM horizon_events ORDER BY seq")?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?)
    }

    #[test]
    fn enrollment_alone_never_enables_import() -> anyhow::Result<()> {
        let db = Connection::open_in_memory()?;
        append(&db, OWNER, "before", Some(500), "not enrolled")?;
        assert!(!db.table_exists(None, "horizon_timeline")?);
        let db = enrolled()?;
        append(&db, OWNER, "off", Some(2000), "no consent")?;
        assert!(bodies(&db)?.is_empty());
        db.execute_batch("DROP TABLE horizon_import")?;
        append(&db, OWNER, "legacy", Some(3000), "missing table")?;
        assert!(!db.table_exists(None, "horizon_import")?);
        assert!(bodies(&db)?.is_empty());
        Ok(())
    }

    #[test]
    fn exact_recipient_and_strict_activation_boundary() -> anyhow::Result<()> {
        let db = enrolled()?;
        activate(&db, 2000)?;
        append(&db, OWNER, "old", Some(2000), "delayed")?;
        append(&db, OWNER, "old", None, "orphan")?;
        append(&db, OWNER, "new", Some(3000), "hello")?;
        for other in [
            "telegram:other:42:42",
            "telegram:main:42:7",
            "telegram:main:42",
        ] {
            append(&db, other, "other", Some(3000), "wrong recipient")?;
            append(&db, other, "new", None, "wrong reply")?;
        }
        append(&db, OWNER, "new", Some(3000), "duplicate")?;
        append(&db, OWNER, "new", None, "done")?;
        append(&db, OWNER, "new", None, "duplicate")?;
        assert_eq!(bodies(&db)?, ["hello", "done"]);
        Ok(())
    }

    #[test]
    fn revocation_and_reenable_exclude_gap_and_prior_replies() -> anyhow::Result<()> {
        let db = enrolled()?;
        activate(&db, 2000)?;
        append(&db, OWNER, "first", Some(3000), "first")?;
        db.execute("DELETE FROM horizon_import", [])?;
        append(&db, OWNER, "first", None, "revoked reply")?;
        append(&db, OWNER, "gap", Some(4000), "revoked input")?;
        assert_eq!(bodies(&db)?, ["first"]);
        activate(&db, 5000)?;
        append(&db, OWNER, "gap", Some(4000), "late input")?;
        append(&db, OWNER, "first", None, "late reply")?;
        append(&db, OWNER, "second", Some(6000), "second")?;
        append(&db, OWNER, "second", None, "done")?;
        assert_eq!(bodies(&db)?, ["first", "second", "done"]);
        Ok(())
    }
}
