-- History stays local even when an agent belongs to several projects.
DROP VIEW IF EXISTS memory_history_scope;
CREATE VIEW memory_history_scope AS
SELECT t.id, CASE
    WHEN t.channel IS NOT NULL THEN 'channels:'||t.channel
    WHEN p.thread IS NOT NULL THEN 'threads:'||t.thread
    ELSE 'agents:'||coalesce(th.agent,t.agent)
    END AS bank
FROM turns t LEFT JOIN threads th ON th.id=t.thread
LEFT JOIN local_project_threads p ON p.thread=t.thread
WHERE t.channel IS NOT NULL OR coalesce(th.agent,t.agent) IS NOT NULL;

-- Importers can create a thread and its first turn before binding it. A
-- completed, learned thread needs the full migration below instead.
CREATE TRIGGER IF NOT EXISTS memory_project_bind AFTER INSERT ON local_project_threads
WHEN EXISTS(SELECT 1 FROM turns WHERE thread=NEW.thread) BEGIN
    DELETE FROM memory_units WHERE origin IN ('prompt','reply') AND bank<>'threads:'||NEW.thread
        AND source_id IN (SELECT id FROM turns WHERE thread=NEW.thread);
    INSERT INTO memory_import SELECT h.* FROM memory_history_rows h
        JOIN turns t ON t.id=h.source_id WHERE t.thread=NEW.thread;
END;

CREATE TABLE IF NOT EXISTS project_memory_changes (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    project TEXT NOT NULL,
    note TEXT NOT NULL,
    revision INTEGER NOT NULL,
    kind TEXT NOT NULL,
    agent TEXT, channel TEXT, thread TEXT, turn TEXT,
    created INTEGER NOT NULL,
    UNIQUE(project,note,revision)
) STRICT;
CREATE INDEX IF NOT EXISTS project_memory_recent ON project_memory_changes(project,seq DESC);
CREATE TABLE IF NOT EXISTS project_memory_admissions (
    turn TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
    project TEXT NOT NULL, agent TEXT NOT NULL, conversation TEXT NOT NULL,
    through INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS project_memory_seen ON project_memory_admissions(project,agent,conversation,through DESC);
