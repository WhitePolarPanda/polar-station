-- One original conversation, independent of monitoring and terminal lifetime.
CREATE TABLE station_agent_session (
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL CHECK(kind IN ('codex','claude')),
    owner_host_id TEXT,
    endpoint_id TEXT,
    execution_target_id TEXT,
    thread_id TEXT NOT NULL CHECK(length(thread_id)>0),
    UNIQUE(id,kind),
    CHECK(CASE kind WHEN 'codex' THEN
        coalesce(length(owner_host_id),0)>0 AND coalesce(length(endpoint_id),0)>0 AND execution_target_id IS NULL
        ELSE coalesce(length(execution_target_id),0)>0 AND owner_host_id IS NULL AND endpoint_id IS NULL END)
);
CREATE UNIQUE INDEX station_codex_identity ON station_agent_session(owner_host_id,endpoint_id,thread_id)
    WHERE kind='codex';
CREATE UNIQUE INDEX station_claude_identity ON station_agent_session(execution_target_id,thread_id)
    WHERE kind='claude';

-- NULL details represent a historical candidate, never an executable recipe.
CREATE TABLE station_terminal (
    id TEXT PRIMARY KEY NOT NULL CHECK(length(id)>0),
    target_id TEXT NOT NULL CHECK(length(target_id)>0),
    agent_session_id INTEGER,
    details TEXT,
    agent_kind TEXT GENERATED ALWAYS AS (
        CASE WHEN details IS NULL THEN 'codex'
             WHEN json_extract(details,'$.launch.process.kind')='claude' THEN 'claude'
             WHEN json_extract(details,'$.launch.process.kind') IN ('codex_app_server','codex_forwarded_cli') THEN 'codex'
        END) VIRTUAL,
    FOREIGN KEY(agent_session_id,agent_kind) REFERENCES station_agent_session(id,kind) ON DELETE RESTRICT,
    CHECK(details IS NULL OR json_type(details,'$.launch.process.kind') IS 'text'),
    CHECK((agent_kind IS NOT NULL) = (agent_session_id IS NOT NULL))
);
CREATE INDEX station_agent_terminals ON station_terminal(agent_session_id,target_id);

CREATE TRIGGER station_agent_identity BEFORE UPDATE ON station_agent_session
BEGIN SELECT RAISE(ABORT,'immutable conversation identity'); END;
CREATE TRIGGER station_terminal_identity BEFORE UPDATE ON station_terminal
WHEN OLD.id<>NEW.id OR OLD.target_id<>NEW.target_id OR
    (OLD.agent_session_id IS NOT NULL AND OLD.agent_session_id IS NOT NEW.agent_session_id)
BEGIN SELECT RAISE(ABORT,'immutable terminal identity'); END;

-- Retain existing binding IDs, revisions and all receipt FKs.
INSERT INTO station_agent_session(kind,owner_host_id,endpoint_id,thread_id)
    SELECT DISTINCT 'codex',owner_host_id,endpoint_id,thread_id FROM station_codex_binding;
ALTER TABLE station_codex_binding ADD COLUMN agent_session_id INTEGER
    REFERENCES station_agent_session(id) ON DELETE RESTRICT;
UPDATE station_codex_binding AS b SET agent_session_id=(
    SELECT a.id FROM station_agent_session a WHERE a.kind='codex'
    AND a.owner_host_id=b.owner_host_id AND a.endpoint_id=b.endpoint_id AND a.thread_id=b.thread_id);
CREATE TRIGGER station_binding_registered BEFORE INSERT ON station_codex_binding
WHEN NOT EXISTS(SELECT 1 FROM station_agent_session WHERE id=NEW.agent_session_id AND kind='codex')
BEGIN SELECT RAISE(ABORT,'missing Codex identity'); END;
CREATE TRIGGER station_binding_identity BEFORE UPDATE OF agent_session_id ON station_codex_binding
WHEN OLD.agent_session_id IS NOT NEW.agent_session_id
BEGIN SELECT RAISE(ABORT,'binding identity changed'); END;

-- Keep the existing Rust record as the interchange format only. One write
-- path for migration, new launches and subsequent changed rows.
CREATE VIEW station_terminal_record AS
SELECT t.rowid AS ordinal, t.id, t.target_id,
    json_set(CASE a.kind
      WHEN 'codex' THEN json_set(t.details,
        '$.launch.process.owner_host_id',a.owner_host_id,
        '$.launch.process.endpoint_id',a.endpoint_id,
        '$.launch.process.thread_id',a.thread_id)
      WHEN 'claude' THEN json_set(t.details,'$.launch.process.session_id',a.thread_id)
      ELSE t.details END, '$.id',t.id,'$.execution_target_id',t.target_id) AS record
FROM station_terminal t LEFT JOIN station_agent_session a ON t.agent_session_id=a.id
WHERE t.details IS NOT NULL;

CREATE TRIGGER station_terminal_write INSTEAD OF INSERT ON station_terminal_record
BEGIN
    INSERT INTO station_agent_session(kind,owner_host_id,endpoint_id,thread_id)
    SELECT 'codex',json_extract(NEW.record,'$.launch.process.owner_host_id'),
        json_extract(NEW.record,'$.launch.process.endpoint_id'),json_extract(NEW.record,'$.launch.process.thread_id')
    WHERE json_extract(NEW.record,'$.launch.process.kind') IN ('codex_app_server','codex_forwarded_cli')
    ON CONFLICT DO NOTHING;

    INSERT INTO station_agent_session(kind,execution_target_id,thread_id)
    SELECT 'claude',json_extract(NEW.record,'$.execution_target_id'),json_extract(NEW.record,'$.launch.process.session_id')
    WHERE json_extract(NEW.record,'$.launch.process.kind')='claude'
    ON CONFLICT DO NOTHING;

    INSERT INTO station_terminal(id,target_id,agent_session_id,details)
    SELECT json_extract(NEW.record,'$.id'),json_extract(NEW.record,'$.execution_target_id'),
        (SELECT a.id FROM station_agent_session a WHERE
         (a.kind='codex' AND json_extract(NEW.record,'$.launch.process.kind') IN ('codex_app_server','codex_forwarded_cli')
           AND a.owner_host_id=json_extract(NEW.record,'$.launch.process.owner_host_id')
           AND a.endpoint_id=json_extract(NEW.record,'$.launch.process.endpoint_id')
           AND a.thread_id=json_extract(NEW.record,'$.launch.process.thread_id'))
         OR (a.kind='claude' AND json_extract(NEW.record,'$.launch.process.kind')='claude'
           AND a.execution_target_id=json_extract(NEW.record,'$.execution_target_id')
           AND a.thread_id=json_extract(NEW.record,'$.launch.process.session_id'))),
        json_remove(CASE json_extract(NEW.record,'$.launch.process.kind')
            WHEN 'claude' THEN json_remove(NEW.record,'$.launch.process.session_id')
            ELSE json_remove(NEW.record,'$.launch.process.owner_host_id',
                        '$.launch.process.endpoint_id','$.launch.process.thread_id') END,
            '$.id','$.execution_target_id')
    WHERE true
    ON CONFLICT(id) DO UPDATE SET details=excluded.details,agent_session_id=excluded.agent_session_id
        WHERE station_terminal.target_id=excluded.target_id
        AND (station_terminal.agent_session_id IS NULL OR station_terminal.agent_session_id=excluded.agent_session_id);
    SELECT CASE WHEN changes()<>1 THEN RAISE(ABORT,'conflicting terminal identity') END;
END;

CREATE TEMP TABLE station_old_runtime(doc TEXT CHECK(
    json_extract(doc,'$.schema_version') IS 1 AND json_type(doc,'$.revision') IS 'integer'
    AND coalesce(json_type(doc,'$.sessions'),'array')='array'));
INSERT INTO station_old_runtime SELECT CAST(payload AS TEXT) FROM station_document WHERE key='station.session_runtime.v1';
INSERT INTO station_terminal_record(record)
    SELECT value FROM station_old_runtime,json_each(doc,'$.sessions');
CREATE TEMP TABLE station_identity_check(ok INTEGER NOT NULL CHECK(ok=1));
INSERT INTO station_identity_check SELECT
    (SELECT count(*) FROM station_terminal)=(SELECT count(*) FROM station_old_runtime,json_each(doc,'$.sessions'));
UPDATE station_document SET payload=CAST(json_remove(CAST(payload AS TEXT),'$.sessions') AS BLOB)
    WHERE key='station.session_runtime.v1';
DROP TABLE station_old_runtime;

-- Only a stable reference with one unambiguous local provenance can be
-- considered. Never infer identity from a recycled tmux number or a title.
CREATE TEMP TABLE station_prior_link(ref TEXT, target TEXT, owner TEXT, endpoint TEXT, thread TEXT);
INSERT INTO station_prior_link
SELECT json_extract(session_key,'$.tmux_session_id'),json_extract(session_key,'$.execution_target'),
    owner_host_id,endpoint_id,thread_id FROM station_codex_binding
WHERE json_valid(session_key) AND enabled=1;
INSERT INTO station_prior_link
SELECT json_extract(t.value,'$.tmux_session_id'),json_extract(t.value,'$.execution_target_id'),
       json_extract(a.value,'$.owner_host_id'),json_extract(a.value,'$.endpoint_id'),json_extract(a.value,'$.thread_id')
FROM station_session_operation o,
    json_each(CASE WHEN json_valid(o.response) THEN o.response ELSE '{}' END,'$.result.projection.agent_sessions') a,
    json_each(a.value,'$.terminals') t
WHERE o.status='completed' AND json_extract(t.value,'$.execution_target_id')=json_extract(a.value,'$.execution_target_id');
INSERT INTO station_terminal(id,target_id,agent_session_id)
SELECT substr(p.ref,17),p.target,a.id FROM station_prior_link p
LEFT JOIN station_agent_session a ON a.kind='codex' AND a.owner_host_id=p.owner
    AND a.endpoint_id=p.endpoint AND a.thread_id=p.thread
WHERE p.ref GLOB 'station-session-????????-????-????-????-????????????'
    AND length(replace(substr(p.ref,17),'-',''))=32 AND substr(p.ref,17) NOT GLOB '*[^a-fA-F0-9-]*'
    AND length(p.target)>0
GROUP BY p.ref HAVING count(DISTINCT p.target)=1 AND count(DISTINCT a.id)=1 AND count(*)=count(a.id)
ON CONFLICT(id) DO NOTHING;
DROP TABLE station_prior_link;

DROP INDEX station_codex_active_session;
DROP INDEX station_codex_active_thread;
ALTER TABLE station_codex_binding DROP COLUMN session_key;
ALTER TABLE station_codex_binding DROP COLUMN owner_host_id;
ALTER TABLE station_codex_binding DROP COLUMN endpoint_id;
ALTER TABLE station_codex_binding DROP COLUMN thread_id;
CREATE UNIQUE INDEX station_codex_active_thread ON station_codex_binding(agent_session_id) WHERE enabled=1;
INSERT INTO station_identity_check SELECT NOT EXISTS(SELECT 1 FROM pragma_foreign_key_check);
DROP TABLE station_identity_check;

-- Single-terminal presentation for legacy readers. Ambiguity yields JSON null.
CREATE VIEW station_binding_read AS
SELECT b.id,a.owner_host_id,b.revision,
       coalesce((SELECT json_object('execution_target',t.target_id,'tmux_session_id','station-session-'||t.id)
            FROM station_terminal t WHERE t.agent_session_id=a.id AND t.details IS NOT NULL
            AND json_extract(t.details,'$.status')='ready'
            GROUP BY t.agent_session_id HAVING count(*)=1),'null') AS session_key,
       a.endpoint_id,a.thread_id,b.enabled,b.telegram_destination_ref,b.imessage_enabled,b.bound_at_ms
FROM station_codex_binding b JOIN station_agent_session a ON a.id=b.agent_session_id;
