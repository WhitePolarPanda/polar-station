CREATE TABLE station_file_transfer (
    id TEXT PRIMARY KEY NOT NULL,
    payload TEXT NOT NULL CHECK (json_valid(payload)),
    phase TEXT NOT NULL CHECK (phase IN ('copying','verifying','paused','waiting','attention','publishing','check_result')),
    message TEXT
);
