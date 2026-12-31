CREATE TABLE IF NOT EXISTS horizon_threads (
    timeline_id TEXT NOT NULL REFERENCES horizon_timeline(id),
    id TEXT NOT NULL CHECK(length(id)=36 AND id GLOB '????????-????-????-????-????????????'
        AND length(replace(id,'-',''))=32 AND id NOT GLOB '*[^0-9a-f-]*'),
    title TEXT NOT NULL CHECK(length(trim(title)) > 0),
    PRIMARY KEY(timeline_id, id)
);

-- Append only. A projection shares the original event, including its cursor.
CREATE TABLE IF NOT EXISTS horizon_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    timeline_id TEXT NOT NULL REFERENCES horizon_timeline(id),
    id TEXT NOT NULL UNIQUE CHECK(length(id)=36 AND id GLOB '????????-????-????-????-????????????'
        AND length(replace(id,'-',''))=32 AND id NOT GLOB '*[^0-9a-f-]*'),
    thread_id TEXT,
    kind TEXT NOT NULL CHECK(kind IN ('user','assistant') OR
        (thread_id IS NOT NULL AND kind IN ('accepted','needs_user','material_change','outcome','progress'))),
    body TEXT NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec') * 1000 AS INTEGER)),
    in_feed INTEGER GENERATED ALWAYS AS (thread_id IS NULL OR kind IN
        ('accepted','needs_user','material_change','outcome')) VIRTUAL,
    FOREIGN KEY(timeline_id, thread_id) REFERENCES horizon_threads(timeline_id, id)
);
CREATE INDEX IF NOT EXISTS horizon_thread_order ON horizon_events(timeline_id,thread_id,seq);
CREATE INDEX IF NOT EXISTS horizon_feed_order ON horizon_events(timeline_id,seq) WHERE in_feed;

CREATE TABLE IF NOT EXISTS horizon_routes (
    timeline_id TEXT NOT NULL REFERENCES horizon_timeline(id),
    target TEXT NOT NULL,
    session_id TEXT NOT NULL UNIQUE,
    PRIMARY KEY(timeline_id,target)
);
CREATE TABLE IF NOT EXISTS horizon_requests (
    request_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES horizon_routes(session_id),
    input TEXT NOT NULL,
    message_id TEXT NOT NULL UNIQUE,
    outcome_id TEXT NOT NULL UNIQUE,
    accepted_id TEXT UNIQUE
);

CREATE TABLE IF NOT EXISTS horizon_import (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    recipient TEXT NOT NULL,
    since INTEGER NOT NULL,
    after_seq INTEGER NOT NULL
);
