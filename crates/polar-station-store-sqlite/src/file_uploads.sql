CREATE TABLE station_file_upload (
    upload_id TEXT PRIMARY KEY NOT NULL,
    created_unix_ms INTEGER NOT NULL CHECK (created_unix_ms >= 0),
    payload TEXT NOT NULL,
    confirmed TEXT,
    phase TEXT NOT NULL CHECK (phase IN ('prepared','uploading','published','rejected','unknown')),
    notification TEXT CHECK (notification IN ('pending','accepted','rejected','unknown')),
    message TEXT
);

CREATE INDEX station_file_upload_recent
    ON station_file_upload (created_unix_ms DESC, upload_id DESC);
