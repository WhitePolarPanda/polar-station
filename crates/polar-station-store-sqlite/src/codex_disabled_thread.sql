-- Older databases can have more than one released binding per agent session.
-- Keep every original ID. A lookup reads at most two to detect ambiguity.
CREATE INDEX station_codex_disabled_thread
ON station_codex_binding(agent_session_id, id) WHERE enabled = 0;
