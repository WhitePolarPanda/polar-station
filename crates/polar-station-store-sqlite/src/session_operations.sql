CREATE TABLE station_session_operation (
    operation_key TEXT PRIMARY KEY NOT NULL,
    fingerprint TEXT NOT NULL,
    stage TEXT NOT NULL,
    updated_ms INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'running',
    endpoint_id TEXT,
    target_id TEXT,
    thread_id TEXT,
    terminal_id TEXT,
    response TEXT
);

INSERT INTO station_session_operation(operation_key, fingerprint, stage, updated_ms, status, response)
SELECT json_extract(item.value, '$.key'), json_extract(item.value, '$.fingerprint'),
       CASE WHEN json_extract(item.value, '$.response') IS NULL THEN 'interrupted' ELSE 'completed' END,
       0, CASE WHEN json_extract(item.value, '$.response') IS NULL THEN 'interrupted' ELSE 'completed' END, json_extract(item.value, '$.response')
FROM station_document, json_each(CAST(payload AS TEXT), '$.operation_receipts') AS item
WHERE station_document.key = 'station.session_runtime.v1';

UPDATE station_document SET payload = CAST(json_remove(CAST(payload AS TEXT), '$.operation_receipts') AS BLOB)
WHERE station_document.key = 'station.session_runtime.v1';
