-- Project the durable answer in the same commit, including after recovery.
CREATE TRIGGER IF NOT EXISTS horizon_finish AFTER UPDATE OF status ON submissions
WHEN NEW.status IN ('Done','Cancelled','Unanswered') AND OLD.status<>NEW.status
BEGIN
    INSERT INTO horizon_events(timeline_id,id,thread_id,kind,body)
    SELECT r.timeline_id,q.outcome_id,nullif(r.target,''),
        CASE WHEN r.target='' THEN 'assistant' ELSE 'outcome' END,
        CASE NEW.status WHEN 'Cancelled' THEN 'Остановлено' WHEN 'Unanswered' THEN 'Нет ответа. Проверьте состояние задачи.'
        ELSE coalesce(nullif(json_extract(NEW.payload,'$.answer.content'),''),'Завершено') END
    FROM horizon_requests q JOIN horizon_routes r USING(session_id)
    WHERE q.request_id=NEW.request_id AND q.session_id=NEW.conversation_id
    ON CONFLICT(id) DO NOTHING;
END;
