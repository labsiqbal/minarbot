CREATE TABLE IF NOT EXISTS turn_feedback(
    turn TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
    rating INTEGER NOT NULL CHECK(rating IN (-1, 1)),
    note TEXT NOT NULL DEFAULT '',
    updated INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS learning_weights(
    id INTEGER PRIMARY KEY CHECK(id=1),
    outcome INTEGER NOT NULL DEFAULT 40 CHECK(outcome BETWEEN 0 AND 100),
    interventions INTEGER NOT NULL DEFAULT 25 CHECK(interventions BETWEEN 0 AND 100),
    efficiency INTEGER NOT NULL DEFAULT 20 CHECK(efficiency BETWEEN 0 AND 100),
    quality INTEGER NOT NULL DEFAULT 15 CHECK(quality BETWEEN 0 AND 100),
    revision INTEGER NOT NULL DEFAULT 1,
    CHECK(outcome + interventions + efficiency + quality = 100)
) STRICT;

INSERT OR IGNORE INTO learning_weights(id,outcome,interventions,efficiency,quality,revision) VALUES(1,40,25,20,15,1);

CREATE TABLE IF NOT EXISTS run_scores(
    turn TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
    agent TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    total INTEGER NOT NULL CHECK(total BETWEEN 0 AND 100),
    outcome INTEGER NOT NULL CHECK(outcome BETWEEN 0 AND 100),
    interventions INTEGER NOT NULL CHECK(interventions BETWEEN 0 AND 100),
    efficiency INTEGER NOT NULL CHECK(efficiency BETWEEN 0 AND 100),
    quality INTEGER NOT NULL CHECK(quality BETWEEN 0 AND 100),
    breakdown_json TEXT NOT NULL,
    created INTEGER NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS run_scores_agent_created ON run_scores(agent, created DESC);

CREATE TABLE IF NOT EXISTS skill_proposals(
    id TEXT PRIMARY KEY,
    agent TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK(kind IN ('new_skill','update_skill','instruction_diff')),
    skill_id TEXT,
    title TEXT NOT NULL,
    description TEXT NOT NULL,
    proposed_content TEXT NOT NULL,
    diff_preview TEXT NOT NULL,
    evidence_turns TEXT NOT NULL DEFAULT '[]',
    pattern_count INTEGER NOT NULL DEFAULT 1,
    source TEXT NOT NULL DEFAULT 'learning_loop' CHECK(source IN ('learning_loop','agent_tool')),
    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','approved','rejected','reverted')),
    baseline_score INTEGER,
    applied_skill_id TEXT,
    applied_revision INTEGER,
    previous_instructions TEXT,
    created INTEGER NOT NULL,
    resolved_at INTEGER
) STRICT;

CREATE INDEX IF NOT EXISTS skill_proposals_agent_status ON skill_proposals(agent, status, created DESC);

CREATE TABLE IF NOT EXISTS learning_runs(
    agent TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
    last_run_at INTEGER NOT NULL,
    scored_count INTEGER NOT NULL DEFAULT 0,
    proposals_created INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE TABLE IF NOT EXISTS skill_proposal_installations(
    proposal TEXT PRIMARY KEY REFERENCES skill_proposals(id) ON DELETE CASCADE,
    library_revision INTEGER NOT NULL,
    install_revision INTEGER NOT NULL,
    prior_version INTEGER,
    prior_enabled INTEGER,
    applied_install_revision INTEGER
) STRICT;
