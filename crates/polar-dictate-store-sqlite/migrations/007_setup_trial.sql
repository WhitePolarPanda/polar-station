CREATE TABLE dictate_verified_setup (owner TEXT PRIMARY KEY NOT NULL);
INSERT OR IGNORE INTO dictate_verified_setup(owner)
SELECT owner FROM dictate_recording
WHERE json_extract(payload, '$.is_test') = 1 AND json_extract(payload, '$.delivery') = 'delivered';
