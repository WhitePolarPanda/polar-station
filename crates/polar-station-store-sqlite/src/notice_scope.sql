-- Preserve v18 as installed. New rows need a valid summary to enter the
-- mobile index. Target-specific ordered seeks replace the global time scan.
DROP INDEX station_notice_recent;
DROP VIEW station_notice_source;
CREATE VIEW station_notice_source AS
SELECT id, created_at_ms, json_extract(payload_json,'$.origin.execution_target_id') AS target,
       CASE record_kind WHEN 'terminal' THEN '' ELSE json_extract(payload_json,'$.origin.owner_host_id') END AS owner
FROM station_inbox_message
WHERE json_valid(payload_json) AND (record_kind='terminal' OR (record_kind='codex_completion'
       AND json_extract(payload_json,'$.source_verified')=1
       AND length(json_extract(payload_json,'$.origin.owner_host_id'))>0))
  AND length(json_extract(payload_json,'$.origin.execution_target_id'))>0;
