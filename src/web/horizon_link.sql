CREATE TABLE IF NOT EXISTS horizon_link(recipient TEXT PRIMARY KEY NOT NULL);
CREATE TABLE IF NOT EXISTS horizon_notifications(
    question_id TEXT PRIMARY KEY NOT NULL REFERENCES async_questions(id) ON DELETE CASCADE,
    recipient TEXT NOT NULL REFERENCES horizon_link(recipient) ON DELETE CASCADE,
    message_id INTEGER,
    UNIQUE(recipient,message_id)
);
-- Only questions created after explicit consent, never the existing backlog.
CREATE TRIGGER IF NOT EXISTS horizon_notify AFTER INSERT ON async_questions
WHEN NEW.recipient='web'
BEGIN
    INSERT INTO horizon_notifications(question_id,recipient)
    SELECT NEW.id,l.recipient FROM horizon_link l
    WHERE EXISTS(SELECT 1 FROM horizon_routes h JOIN horizon_timeline t ON t.id=h.timeline_id
                 WHERE h.session_id=NEW.session_id);
END;
