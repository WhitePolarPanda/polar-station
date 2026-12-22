CREATE TABLE station_mobile_snapshot (
    id TEXT PRIMARY KEY NOT NULL,
    scope TEXT NOT NULL,
    captured_at_ms INTEGER NOT NULL,
    notice TEXT UNIQUE,
    body BLOB NOT NULL
) STRICT;
CREATE INDEX station_mobile_snapshot_order
    ON station_mobile_snapshot (scope, captured_at_ms, id);
