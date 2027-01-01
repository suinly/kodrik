-- Project the durable answer in the same commit, including after recovery.
DROP TRIGGER IF EXISTS horizon_finish;
CREATE TRIGGER horizon_finish AFTER UPDATE OF status ON submissions
WHEN NEW.status IN ('Done','Cancelled','Unanswered') AND OLD.status<>NEW.status
BEGIN
    INSERT INTO horizon_events(timeline_id,id,thread_id,kind,body)
    SELECT r.timeline_id,q.outcome_id,coalesce(nullif(r.target,''),src.thread_id),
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
    LEFT JOIN horizon_events src ON src.id=q.message_id AND src.timeline_id=r.timeline_id
    WHERE q.request_id=NEW.request_id AND q.session_id=NEW.conversation_id
      -- Steering submissions share the first submission's answer.
      AND NOT EXISTS (
          SELECT 1 FROM submissions prior JOIN horizon_requests p
            ON p.request_id=prior.request_id AND p.session_id=prior.conversation_id
          JOIN horizon_events published ON published.id=p.outcome_id
          WHERE prior.run_id=NEW.run_id AND prior.conversation_id=NEW.conversation_id
            AND prior.request_id<>NEW.request_id AND r.target<>''
      )
    ON CONFLICT(id) DO NOTHING;
END;
