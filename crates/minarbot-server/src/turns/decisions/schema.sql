CREATE TABLE IF NOT EXISTS decision_settings(
    id INTEGER PRIMARY KEY CHECK(id=1),
    enabled INTEGER NOT NULL CHECK(enabled IN(0,1)),
    memory INTEGER NOT NULL CHECK(memory IN(0,1)),
    routing INTEGER NOT NULL CHECK(routing IN(0,1)),
    provider TEXT NOT NULL CHECK(provider IN('auto','typesafe','openrouter')),
    model TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision>0)
) STRICT;
