-- Preferences belong to the initiating Station. Thread identity belongs to its owner.
CREATE TABLE station_codex_profile_preference (
    execution_target_id TEXT NOT NULL,
    provider_id TEXT NOT NULL,
    name TEXT NOT NULL,
    PRIMARY KEY (execution_target_id,provider_id)
) WITHOUT ROWID;
CREATE TABLE station_codex_thread_profile (
    agent_session_id INTEGER PRIMARY KEY REFERENCES station_agent_session(id) ON DELETE CASCADE,
    settings_json TEXT NOT NULL CHECK (json_valid(settings_json))
);
