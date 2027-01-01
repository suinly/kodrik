CREATE TABLE IF NOT EXISTS horizon_link(recipient TEXT PRIMARY KEY NOT NULL);
CREATE TABLE IF NOT EXISTS horizon_notifications(
    question_id TEXT PRIMARY KEY NOT NULL REFERENCES async_questions(id) ON DELETE CASCADE,
    recipient TEXT NOT NULL REFERENCES horizon_link(recipient) ON DELETE CASCADE,
    message_id INTEGER,
    UNIQUE(recipient,message_id)
);
-- Only the originating request may authorize Telegram delivery.
DROP TRIGGER IF EXISTS horizon_notify;
CREATE TRIGGER horizon_notify AFTER INSERT ON async_questions
WHEN NEW.recipient='web'
BEGIN
    INSERT INTO horizon_notifications(question_id,recipient)
    SELECT NEW.id,l.recipient FROM horizon_link l
    JOIN submissions s ON s.run_id=NEW.run_id AND s.conversation_id=NEW.session_id
    JOIN horizon_requests h ON h.request_id=s.request_id AND h.session_id=NEW.session_id
    WHERE json_extract(h.input,'$.telegram')=l.recipient ORDER BY s.sequence LIMIT 1;
END;
