-- Project the durable answer in the same commit, including after recovery.
DROP TRIGGER IF EXISTS horizon_finish;
CREATE TRIGGER horizon_finish AFTER UPDATE OF status ON submissions
WHEN NEW.status IN ('Done','Cancelled','Unanswered') AND OLD.status<>NEW.status
BEGIN
    INSERT INTO horizon_events(timeline_id,id,thread_id,kind,body)
    SELECT r.timeline_id,q.outcome_id,nullif(r.target,''),
        CASE WHEN r.target='' THEN 'assistant' ELSE 'outcome' END,
        CASE NEW.status WHEN 'Cancelled' THEN coalesce((
            -- Committed text belongs to history (e.g. commentary before a tool).
            SELECT json_extract(live,'$.current.text') FROM runs
            WHERE id=NEW.run_id AND conversation_id=NEW.conversation_id
              AND json_extract(live,'$.current.status') IS NOT 'Committed'
              AND trim(json_extract(live,'$.current.text'),char(9,10,13,32))<>''
        ),'Остановлено')
        WHEN 'Unanswered' THEN 'Нет ответа. Проверьте состояние задачи.'
        ELSE coalesce(nullif(json_extract(NEW.payload,'$.answer.content'),''),'Завершено') END
    FROM horizon_requests q JOIN horizon_routes r USING(session_id)
    WHERE q.request_id=NEW.request_id AND q.session_id=NEW.conversation_id
    ON CONFLICT(id) DO NOTHING;
END;
