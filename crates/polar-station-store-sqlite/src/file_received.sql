CREATE TABLE station_file_received (
    receipt_id TEXT PRIMARY KEY NOT NULL,
    created_unix_ms INTEGER NOT NULL CHECK (created_unix_ms >= 0),
    device_id TEXT NOT NULL,
    device_name TEXT NOT NULL,
    platform TEXT NOT NULL CHECK (platform IN ('ios','android')),
    local_path TEXT NOT NULL,
    size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
    sha256 BLOB NOT NULL CHECK (length(sha256) = 32)
);
CREATE INDEX station_file_received_recent
    ON station_file_received (created_unix_ms DESC, receipt_id DESC);
