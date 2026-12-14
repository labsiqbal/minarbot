CREATE TABLE IF NOT EXISTS swarm_runs(
    id TEXT PRIMARY KEY,
    parent_turn TEXT NOT NULL,
    agent TEXT NOT NULL,
    thread TEXT,
    channel TEXT,
    title TEXT NOT NULL,
    goal TEXT NOT NULL,
    workspace_root TEXT NOT NULL DEFAULT '',
    max_parallel INTEGER NOT NULL DEFAULT 6,
    state TEXT NOT NULL DEFAULT 'running',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS swarm_runs_parent_turn ON swarm_runs(parent_turn);
CREATE INDEX IF NOT EXISTS swarm_runs_agent ON swarm_runs(agent);
CREATE INDEX IF NOT EXISTS swarm_runs_thread ON swarm_runs(thread);
CREATE INDEX IF NOT EXISTS swarm_runs_channel ON swarm_runs(channel);

CREATE TABLE IF NOT EXISTS swarm_workers(
    id TEXT PRIMARY KEY,
    swarm_id TEXT NOT NULL REFERENCES swarm_runs(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT '',
    brief TEXT NOT NULL,
    provider_instance TEXT NOT NULL,
    runtime TEXT NOT NULL DEFAULT '',
    model TEXT NOT NULL,
    effort TEXT NOT NULL DEFAULT '',
    model_options TEXT NOT NULL DEFAULT '{}',
    isolation TEXT NOT NULL DEFAULT 'shared',
    worktree_path TEXT NOT NULL DEFAULT '',
    branch_name TEXT NOT NULL DEFAULT '',
    read_only INTEGER NOT NULL DEFAULT 0,
    spawned_by TEXT NOT NULL DEFAULT 'coordinator',
    depth INTEGER NOT NULL DEFAULT 1,
    worker_thread TEXT NOT NULL DEFAULT '',
    wake_count INTEGER NOT NULL DEFAULT 0,
    state TEXT NOT NULL DEFAULT 'working',
    worker_turn TEXT,
    last_read_seq INTEGER NOT NULL DEFAULT 0,
    last_post_seq INTEGER NOT NULL DEFAULT 0,
    files_json TEXT NOT NULL DEFAULT '[]',
    error TEXT NOT NULL DEFAULT '',
    reported INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE(swarm_id, name)
) STRICT;

CREATE INDEX IF NOT EXISTS swarm_workers_swarm ON swarm_workers(swarm_id);
CREATE INDEX IF NOT EXISTS swarm_workers_turn ON swarm_workers(worker_turn);

CREATE TABLE IF NOT EXISTS swarm_events(
    swarm_id TEXT NOT NULL REFERENCES swarm_runs(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    sender TEXT NOT NULL,
    kind TEXT NOT NULL DEFAULT 'post',
    text TEXT NOT NULL,
    mentions_json TEXT NOT NULL DEFAULT '[]',
    broadcast INTEGER NOT NULL DEFAULT 0,
    files_json TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL,
    PRIMARY KEY(swarm_id, seq)
) STRICT;
