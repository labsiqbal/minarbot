-- Connection-local workspace for the one-time project history upgrade.
CREATE TEMP TABLE memory_moves(unit INTEGER PRIMARY KEY, previous TEXT NOT NULL, bank TEXT NOT NULL);
