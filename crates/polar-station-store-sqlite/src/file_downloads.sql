CREATE TABLE station_file_download (
    download_id TEXT PRIMARY KEY NOT NULL,
    created_unix_ms INTEGER NOT NULL CHECK (created_unix_ms >= 0),
    target_id TEXT NOT NULL,
    account TEXT NOT NULL,
    system_identity TEXT,
    remote_path TEXT NOT NULL,
    local_path TEXT NOT NULL,
    size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
    sha256 BLOB NOT NULL CHECK (length(sha256) = 32),
    codex_owner_host_id TEXT,
    codex_endpoint_id TEXT,
    codex_session_id TEXT,
    CHECK ((codex_owner_host_id IS NULL AND codex_endpoint_id IS NULL AND codex_session_id IS NULL)
        OR (codex_owner_host_id IS NOT NULL AND codex_endpoint_id IS NOT NULL AND codex_session_id IS NOT NULL))
);

CREATE INDEX station_file_download_recent
    ON station_file_download (created_unix_ms DESC, download_id DESC);
