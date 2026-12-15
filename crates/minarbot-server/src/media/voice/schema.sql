CREATE TABLE IF NOT EXISTS voice_settings(
    id INTEGER PRIMARY KEY CHECK(id=1),
    revision TEXT NOT NULL,
    settings TEXT NOT NULL CHECK(json_valid(settings)),
    api_key TEXT,
    custom_key TEXT
) STRICT;
