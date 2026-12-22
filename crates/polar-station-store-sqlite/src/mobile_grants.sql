CREATE TABLE station_mobile_grant (
    offer_id TEXT PRIMARY KEY,
    device_node_id TEXT NOT NULL,
    certificate_fingerprint TEXT NOT NULL UNIQUE,
    authorization TEXT NOT NULL,
    consent TEXT NOT NULL,
    activate_by_ms INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL CHECK (expires_at_ms > activate_by_ms),
    activated_at_ms INTEGER,
    revoked INTEGER NOT NULL DEFAULT 0 CHECK (revoked IN (0, 1)),
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision > 0)
) STRICT;
