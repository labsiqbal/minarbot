CREATE TABLE IF NOT EXISTS decision_settings(
    id INTEGER PRIMARY KEY CHECK(id=1),
    enabled INTEGER NOT NULL CHECK(enabled IN(0,1)),
    memory INTEGER NOT NULL CHECK(memory IN(0,1)),
    routing INTEGER NOT NULL CHECK(routing IN(0,1)),
    ui INTEGER NOT NULL DEFAULT 1 CHECK(ui IN(0,1)),
    provider TEXT NOT NULL CHECK(provider IN('auto','typesafe','openrouter')),
    model TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision>0)
) STRICT;
-- The reply format the decision model chose for a turn; '' when it was
-- asked but not sure enough.
CREATE TABLE IF NOT EXISTS reply_formats(
    turn TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,
    choice TEXT NOT NULL CHECK(choice IN('','text','visual','interactive'))
) STRICT;
