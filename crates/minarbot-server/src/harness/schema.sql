CREATE TABLE IF NOT EXISTS harness_catalog(runtime TEXT PRIMARY KEY,models TEXT NOT NULL) STRICT;
DROP TABLE IF EXISTS harness_models;
CREATE TABLE IF NOT EXISTS harness_sessions(agent TEXT NOT NULL REFERENCES agents(id),conversation TEXT NOT NULL,runtime TEXT NOT NULL,workspace TEXT NOT NULL,session TEXT NOT NULL,PRIMARY KEY(agent,conversation,runtime,workspace)) STRICT;
CREATE TABLE IF NOT EXISTS harness_session_context(session TEXT NOT NULL,key TEXT NOT NULL,PRIMARY KEY(session,key)) STRICT;
CREATE TABLE IF NOT EXISTS harness_card_time(turn TEXT PRIMARY KEY REFERENCES turns(id) ON DELETE CASCADE,active_ms INTEGER NOT NULL CHECK(active_ms>=0),idle_remaining_ms INTEGER NOT NULL CHECK(idle_remaining_ms>=0)) STRICT;
CREATE TABLE IF NOT EXISTS agent_isolation(agent TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,mode TEXT NOT NULL DEFAULT 'personal' CHECK(mode IN('personal','sandboxed'))) STRICT;
CREATE TABLE IF NOT EXISTS agent_host_shell(agent TEXT PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,enabled INTEGER NOT NULL DEFAULT 0 CHECK(enabled IN(0,1))) STRICT;

CREATE TABLE IF NOT EXISTS background_model_settings(id INTEGER PRIMARY KEY CHECK(id=1),enabled INTEGER NOT NULL DEFAULT 0 CHECK(enabled IN(0,1)),provider_instance TEXT NOT NULL DEFAULT '',model TEXT NOT NULL DEFAULT '',revision INTEGER NOT NULL DEFAULT 1 CHECK(revision>0)) STRICT;
