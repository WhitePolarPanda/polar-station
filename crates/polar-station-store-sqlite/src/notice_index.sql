-- Scope and ordering keys only. The existing Inbox owns the sole payload.
CREATE TABLE station_notice_epoch (
    singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
    revision INTEGER NOT NULL
);
INSERT INTO station_notice_epoch VALUES(1, 1);
CREATE TABLE station_notice_key (
    id TEXT PRIMARY KEY, created_at_ms INTEGER NOT NULL,
    target TEXT NOT NULL, owner TEXT NOT NULL
) WITHOUT ROWID;
CREATE INDEX station_notice_recent ON station_notice_key(created_at_ms DESC,id DESC,target,owner);
CREATE INDEX station_notice_target ON station_notice_key(target,owner,created_at_ms DESC,id DESC);

CREATE VIEW station_notice_source AS
SELECT id, created_at_ms, json_extract(payload_json,'$.origin.execution_target_id') AS target,
       CASE record_kind WHEN 'terminal' THEN '' ELSE json_extract(payload_json,'$.origin.owner_host_id') END AS owner
FROM station_inbox_message
WHERE (record_kind='terminal' OR (record_kind='codex_completion'
       AND json_extract(payload_json,'$.source_verified')=1
       AND length(json_extract(payload_json,'$.origin.owner_host_id'))>0))
  AND length(json_extract(payload_json,'$.origin.execution_target_id'))>0;

-- A one-time migration of the unexpired window. No repeated startup backfill.
INSERT INTO station_notice_key SELECT * FROM station_notice_source
WHERE created_at_ms >= (unixepoch()-604800)*1000;

CREATE TRIGGER station_notice_insert AFTER INSERT ON station_inbox_message BEGIN
    INSERT INTO station_notice_key SELECT * FROM station_notice_source WHERE id=NEW.id;
    UPDATE station_notice_epoch SET revision=revision+1;
END;
CREATE TRIGGER station_notice_update AFTER UPDATE ON station_inbox_message BEGIN
    DELETE FROM station_notice_key WHERE id=OLD.id;
    INSERT INTO station_notice_key SELECT * FROM station_notice_source WHERE id=NEW.id;
    UPDATE station_notice_epoch SET revision=revision+1;
END;
CREATE TRIGGER station_notice_delete AFTER DELETE ON station_inbox_message BEGIN
    DELETE FROM station_notice_key WHERE id=OLD.id;
    UPDATE station_notice_epoch SET revision=revision+1;
END;
