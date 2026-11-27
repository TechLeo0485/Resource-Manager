-- CrashLens schema, migration 0001.
--
-- Migrations are append-only: never edit this file after it has shipped.
-- The migrator stores a checksum and refuses to run if it changes.
--
-- Conventions
--   *_utc_ms      Unix epoch milliseconds, UTC.
--   mono_ms       Milliseconds since boot (GetTickCount64); orders samples
--                 within one boot even when wall time jumps.
--   resolution_s  0 = raw sample; otherwise the width in seconds of an
--                 aggregate bucket (60 = 1 minute, 900 = 15 minutes).
--   NULL metric   The value was unavailable. The reason is recorded once per
--                 sensor in hardware_inventory (component 'sensor_provider')
--                 or sensor_readings.unavailable_reason; values are never
--                 fabricated.
--
-- Enumerated TEXT values are kept in sync with Rust enums
-- (crashlens_core::classification) and enforced with CHECK constraints.
-- schema_migrations is created by the migrator itself.

-- ---------------------------------------------------------------------------
-- Sessions
-- ---------------------------------------------------------------------------

CREATE TABLE boot_sessions (
    id                    INTEGER PRIMARY KEY,
    boot_counter          INTEGER,                 -- Windows BootId counter, if readable
    boot_time_utc_ms      INTEGER NOT NULL,
    first_seen_utc_ms     INTEGER NOT NULL,
    last_heartbeat_utc_ms INTEGER,
    ended_utc_ms          INTEGER,
    end_kind              TEXT CHECK (end_kind IN
                              ('clean', 'planned_restart', 'windows_update_restart', 'unexpected', 'unknown')),
    os_build              TEXT,
    UNIQUE (boot_counter, boot_time_utc_ms)
) STRICT;
CREATE INDEX idx_boot_sessions_time ON boot_sessions (boot_time_utc_ms);

CREATE TABLE service_sessions (
    id                     INTEGER PRIMARY KEY,
    session_uid            TEXT    NOT NULL UNIQUE,
    boot_session_id        INTEGER REFERENCES boot_sessions (id) ON DELETE SET NULL,
    app_version            TEXT    NOT NULL,
    started_utc_ms         INTEGER NOT NULL,
    started_mono_ms        INTEGER,
    last_heartbeat_utc_ms  INTEGER,
    last_heartbeat_mono_ms INTEGER,
    stopped_utc_ms         INTEGER,
    stop_reason            TEXT CHECK (stop_reason IN ('requested', 'system_shutdown', 'error', 'unknown'))
) STRICT;
CREATE INDEX idx_service_sessions_boot ON service_sessions (boot_session_id);
CREATE INDEX idx_service_sessions_started ON service_sessions (started_utc_ms);

-- ---------------------------------------------------------------------------
-- Inventory
-- ---------------------------------------------------------------------------

CREATE TABLE hardware_inventory (
    id              INTEGER PRIMARY KEY,
    captured_utc_ms INTEGER NOT NULL,
    boot_session_id INTEGER REFERENCES boot_sessions (id) ON DELETE SET NULL,
    component       TEXT    NOT NULL CHECK (component IN
                        ('cpu', 'gpu', 'memory', 'motherboard', 'bios', 'storage', 'os', 'sensor_provider')),
    name            TEXT    NOT NULL,
    properties_json TEXT    NOT NULL DEFAULT '{}',
    fingerprint     TEXT    NOT NULL                -- unchanged hardware is not re-inserted
) STRICT;
CREATE INDEX idx_hardware_component_time ON hardware_inventory (component, captured_utc_ms);
CREATE INDEX idx_hardware_fingerprint ON hardware_inventory (fingerprint);

CREATE TABLE driver_inventory (
    id              INTEGER PRIMARY KEY,
    captured_utc_ms INTEGER NOT NULL,
    device_name     TEXT    NOT NULL,
    device_class    TEXT,
    driver_provider TEXT,
    driver_version  TEXT,
    driver_date     TEXT,
    inf_name        TEXT,
    hardware_id     TEXT,
    is_signed       INTEGER CHECK (is_signed IN (0, 1)),
    fingerprint     TEXT    NOT NULL
) STRICT;
CREATE INDEX idx_driver_inventory_fingerprint ON driver_inventory (fingerprint);
CREATE INDEX idx_driver_inventory_device ON driver_inventory (device_name, captured_utc_ms);

-- ---------------------------------------------------------------------------
-- Metrics (raw and aggregated rows share tables; see resolution_s)
-- ---------------------------------------------------------------------------

CREATE TABLE system_metrics (
    id                 INTEGER PRIMARY KEY,
    service_session_id INTEGER REFERENCES service_sessions (id) ON DELETE SET NULL,
    ts_utc_ms          INTEGER NOT NULL,
    mono_ms            INTEGER,
    resolution_s       INTEGER NOT NULL DEFAULT 0,
    uptime_ms          INTEGER,
    process_count      INTEGER,
    thread_count       INTEGER,
    handle_count       INTEGER
) STRICT;
CREATE INDEX idx_system_metrics_ts ON system_metrics (resolution_s, ts_utc_ms);

CREATE TABLE cpu_metrics (
    id                 INTEGER PRIMARY KEY,
    service_session_id INTEGER REFERENCES service_sessions (id) ON DELETE SET NULL,
    ts_utc_ms          INTEGER NOT NULL,
    mono_ms            INTEGER,
    resolution_s       INTEGER NOT NULL DEFAULT 0,
    usage_pct          REAL,
    usage_pct_max      REAL,
    kernel_pct         REAL,
    frequency_mhz      REAL,
    temp_c             REAL,
    temp_c_max         REAL,
    throttled          INTEGER CHECK (throttled IN (0, 1))
) STRICT;
CREATE INDEX idx_cpu_metrics_ts ON cpu_metrics (resolution_s, ts_utc_ms);

CREATE TABLE gpu_metrics (
    id                 INTEGER PRIMARY KEY,
    service_session_id INTEGER REFERENCES service_sessions (id) ON DELETE SET NULL,
    ts_utc_ms          INTEGER NOT NULL,
    mono_ms            INTEGER,
    resolution_s       INTEGER NOT NULL DEFAULT 0,
    gpu_index          INTEGER NOT NULL,
    usage_pct          REAL,
    usage_pct_max      REAL,
    temp_c             REAL,
    temp_c_max         REAL,
    vram_used_bytes    INTEGER,
    vram_total_bytes   INTEGER,
    power_w            REAL,
    core_clock_mhz     REAL
) STRICT;
CREATE INDEX idx_gpu_metrics_ts ON gpu_metrics (resolution_s, ts_utc_ms);

CREATE TABLE memory_metrics (
    id                    INTEGER PRIMARY KEY,
    service_session_id    INTEGER REFERENCES service_sessions (id) ON DELETE SET NULL,
    ts_utc_ms             INTEGER NOT NULL,
    mono_ms               INTEGER,
    resolution_s          INTEGER NOT NULL DEFAULT 0,
    total_bytes           INTEGER,
    available_bytes       INTEGER,
    available_bytes_min   INTEGER,
    load_pct              REAL,
    commit_used_bytes     INTEGER,
    commit_limit_bytes    INTEGER,
    hard_faults_per_s     REAL
) STRICT;
CREATE INDEX idx_memory_metrics_ts ON memory_metrics (resolution_s, ts_utc_ms);

CREATE TABLE disk_metrics (
    id                  INTEGER PRIMARY KEY,
    service_session_id  INTEGER REFERENCES service_sessions (id) ON DELETE SET NULL,
    ts_utc_ms           INTEGER NOT NULL,
    mono_ms             INTEGER,
    resolution_s        INTEGER NOT NULL DEFAULT 0,
    disk_key            TEXT    NOT NULL,
    busy_pct            REAL,
    busy_pct_max        REAL,
    read_bytes_per_s    REAL,
    write_bytes_per_s   REAL,
    avg_latency_ms      REAL,
    avg_latency_ms_max  REAL,
    queue_length        REAL,
    temp_c              REAL,
    free_bytes          INTEGER
) STRICT;
CREATE INDEX idx_disk_metrics_ts ON disk_metrics (resolution_s, ts_utc_ms);

-- Only the image name is stored: no paths, no command lines.
CREATE TABLE process_metrics (
    id                 INTEGER PRIMARY KEY,
    service_session_id INTEGER REFERENCES service_sessions (id) ON DELETE SET NULL,
    ts_utc_ms          INTEGER NOT NULL,
    resolution_s       INTEGER NOT NULL DEFAULT 0,
    rank               INTEGER NOT NULL,
    pid                INTEGER,
    image_name         TEXT    NOT NULL,
    cpu_pct            REAL,
    working_set_bytes  INTEGER,
    private_bytes      INTEGER,
    handle_count       INTEGER,
    io_bytes_per_s     REAL
) STRICT;
CREATE INDEX idx_process_metrics_ts ON process_metrics (resolution_s, ts_utc_ms);

CREATE TABLE sensor_readings (
    id                 INTEGER PRIMARY KEY,
    service_session_id INTEGER REFERENCES service_sessions (id) ON DELETE SET NULL,
    ts_utc_ms          INTEGER NOT NULL,
    resolution_s       INTEGER NOT NULL DEFAULT 0,
    provider           TEXT    NOT NULL,
    sensor_key         TEXT    NOT NULL,
    kind               TEXT    NOT NULL CHECK (kind IN
                           ('temperature', 'fan', 'voltage', 'power', 'clock', 'load', 'health', 'other')),
    value              REAL,
    unit               TEXT,
    unavailable_reason TEXT,
    CHECK (value IS NOT NULL OR unavailable_reason IS NOT NULL)
) STRICT;
CREATE INDEX idx_sensor_readings_key_ts ON sensor_readings (sensor_key, resolution_s, ts_utc_ms);

-- ---------------------------------------------------------------------------
-- Windows events
-- ---------------------------------------------------------------------------

CREATE TABLE windows_events (
    id                  INTEGER PRIMARY KEY,
    channel             TEXT    NOT NULL,
    provider            TEXT    NOT NULL,
    event_id            INTEGER NOT NULL,
    record_id           INTEGER NOT NULL,
    level               INTEGER,
    time_created_utc_ms INTEGER NOT NULL,
    boot_session_id     INTEGER REFERENCES boot_sessions (id) ON DELETE SET NULL,
    category            TEXT,
    message             TEXT,
    data_json           TEXT    NOT NULL DEFAULT '{}',
    ingested_utc_ms     INTEGER NOT NULL,
    -- Deduplication. record_id restarts if a log is cleared, so the creation
    -- time is part of the key.
    UNIQUE (channel, record_id, time_created_utc_ms)
) STRICT;
CREATE INDEX idx_windows_events_time ON windows_events (time_created_utc_ms);
CREATE INDEX idx_windows_events_identity ON windows_events (provider, event_id, time_created_utc_ms);
CREATE INDEX idx_windows_events_category ON windows_events (category, time_created_utc_ms);

CREATE TABLE event_bookmarks (
    channel         TEXT PRIMARY KEY,
    bookmark_xml    TEXT    NOT NULL,
    last_record_id  INTEGER,
    updated_utc_ms  INTEGER NOT NULL
) STRICT;

CREATE TABLE driver_changes (
    id               INTEGER PRIMARY KEY,
    detected_utc_ms  INTEGER NOT NULL,
    change_kind      TEXT    NOT NULL CHECK (change_kind IN ('added', 'removed', 'updated')),
    device_name      TEXT    NOT NULL,
    inf_name         TEXT,
    old_version      TEXT,
    new_version      TEXT,
    source           TEXT    NOT NULL CHECK (source IN ('inventory_diff', 'event_log')),
    windows_event_id INTEGER REFERENCES windows_events (id) ON DELETE SET NULL
) STRICT;
CREATE INDEX idx_driver_changes_time ON driver_changes (detected_utc_ms);

-- ---------------------------------------------------------------------------
-- Incidents and analysis
-- ---------------------------------------------------------------------------

CREATE TABLE crash_incidents (
    id                       INTEGER PRIMARY KEY,
    incident_uid             TEXT    NOT NULL UNIQUE,
    boot_session_id          INTEGER REFERENCES boot_sessions (id) ON DELETE SET NULL,
    classification           TEXT    NOT NULL CHECK (classification IN
                                 ('blue_screen', 'unexpected_restart', 'unexpected_shutdown',
                                  'potential_hard_freeze', 'application_crash', 'gpu_driver_crash',
                                  'hardware_error', 'thermal_anomaly', 'memory_exhaustion',
                                  'storage_failure', 'driver_instability', 'monitoring_interruption',
                                  'unknown')),
    detection_source         TEXT    NOT NULL,   -- e.g. boot_reconciliation, event, backfill, dump_scan
    detected_utc_ms          INTEGER NOT NULL,
    occurred_utc_ms          INTEGER,            -- best estimate
    occurred_earliest_utc_ms INTEGER,            -- e.g. last heartbeat
    occurred_latest_utc_ms   INTEGER,            -- e.g. next boot
    bugcheck_code            INTEGER,
    bugcheck_params          TEXT,
    status                   TEXT    NOT NULL DEFAULT 'open' CHECK (status IN
                                 ('open', 'analyzed', 'inconclusive', 'dismissed')),
    retention_protected      INTEGER NOT NULL DEFAULT 1 CHECK (retention_protected IN (0, 1)),
    notes                    TEXT
) STRICT;
CREATE INDEX idx_crash_incidents_time ON crash_incidents (occurred_utc_ms);
CREATE INDEX idx_crash_incidents_boot ON crash_incidents (boot_session_id);

CREATE TABLE system_anomalies (
    id                 INTEGER PRIMARY KEY,
    service_session_id INTEGER REFERENCES service_sessions (id) ON DELETE SET NULL,
    detected_utc_ms    INTEGER NOT NULL,
    mono_ms            INTEGER,
    kind               TEXT    NOT NULL,
    severity           TEXT    NOT NULL CHECK (severity IN ('info', 'warning', 'critical')),
    metric             TEXT,
    observed_value     REAL,
    threshold          REAL,
    details_json       TEXT    NOT NULL DEFAULT '{}',
    crash_incident_id  INTEGER REFERENCES crash_incidents (id) ON DELETE SET NULL
) STRICT;
CREATE INDEX idx_system_anomalies_time ON system_anomalies (detected_utc_ms);
CREATE INDEX idx_system_anomalies_incident ON system_anomalies (crash_incident_id);

-- Dumps stay on disk; only metadata and analysis results are stored here.
CREATE TABLE crash_dumps (
    id                   INTEGER PRIMARY KEY,
    crash_incident_id    INTEGER REFERENCES crash_incidents (id) ON DELETE SET NULL,
    file_path            TEXT    NOT NULL,
    file_size_bytes      INTEGER,
    file_modified_utc_ms INTEGER NOT NULL,
    dump_kind            TEXT    NOT NULL CHECK (dump_kind IN
                             ('minidump', 'kernel', 'complete', 'automatic', 'live_kernel', 'unknown')),
    sha256               TEXT,
    discovered_utc_ms    INTEGER NOT NULL,
    analysis_status      TEXT    NOT NULL DEFAULT 'pending' CHECK (analysis_status IN
                             ('pending', 'running', 'done', 'failed', 'skipped', 'tool_unavailable')),
    analyzed_utc_ms      INTEGER,
    analysis_json        TEXT,
    UNIQUE (file_path, file_modified_utc_ms)
) STRICT;
CREATE INDEX idx_crash_dumps_incident ON crash_dumps (crash_incident_id);

CREATE TABLE analysis_results (
    id                    INTEGER PRIMARY KEY,
    crash_incident_id     INTEGER NOT NULL REFERENCES crash_incidents (id) ON DELETE CASCADE,
    analyzer_version      TEXT    NOT NULL,
    ruleset_version       INTEGER NOT NULL,
    analyzed_utc_ms       INTEGER NOT NULL,
    classification        TEXT    NOT NULL,
    primary_cause         TEXT    NOT NULL,
    confidence            TEXT    NOT NULL CHECK (confidence IN ('inconclusive', 'low', 'moderate', 'high')),
    evidence_score        REAL,
    alternatives_json     TEXT    NOT NULL DEFAULT '[]',
    recommendations_json  TEXT    NOT NULL DEFAULT '[]',
    timeline_start_utc_ms INTEGER,
    timeline_end_utc_ms   INTEGER,
    is_current            INTEGER NOT NULL DEFAULT 1 CHECK (is_current IN (0, 1))
) STRICT;
CREATE INDEX idx_analysis_results_incident ON analysis_results (crash_incident_id, analyzed_utc_ms);
-- At most one current analysis per incident; re-analysis keeps history.
CREATE UNIQUE INDEX idx_analysis_results_current
    ON analysis_results (crash_incident_id) WHERE is_current = 1;

-- Supporting, contradicting and missing evidence for each hypothesis.
CREATE TABLE analysis_evidence (
    id                 INTEGER PRIMARY KEY,
    analysis_result_id INTEGER NOT NULL REFERENCES analysis_results (id) ON DELETE CASCADE,
    hypothesis         TEXT    NOT NULL,
    polarity           TEXT    NOT NULL CHECK (polarity IN ('supporting', 'contradicting', 'missing')),
    rule_id            TEXT    NOT NULL,
    weight             REAL    NOT NULL,
    description        TEXT    NOT NULL,
    observed_utc_ms    INTEGER,
    source_table       TEXT,
    source_row_id      INTEGER
) STRICT;
CREATE INDEX idx_analysis_evidence_result ON analysis_evidence (analysis_result_id);

-- ---------------------------------------------------------------------------
-- Self-monitoring and settings
-- ---------------------------------------------------------------------------

CREATE TABLE application_logs (
    id                 INTEGER PRIMARY KEY,
    ts_utc_ms          INTEGER NOT NULL,
    level              TEXT    NOT NULL CHECK (level IN ('error', 'warn', 'info', 'debug', 'trace')),
    target             TEXT    NOT NULL,
    message            TEXT    NOT NULL,
    fields_json        TEXT,
    service_session_id INTEGER REFERENCES service_sessions (id) ON DELETE SET NULL
) STRICT;
CREATE INDEX idx_application_logs_time ON application_logs (ts_utc_ms);
CREATE INDEX idx_application_logs_level ON application_logs (level, ts_utc_ms);

CREATE TABLE resource_usage (
    id                    INTEGER PRIMARY KEY,
    service_session_id    INTEGER REFERENCES service_sessions (id) ON DELETE SET NULL,
    ts_utc_ms             INTEGER NOT NULL,
    cpu_pct               REAL,
    working_set_bytes     INTEGER,
    private_bytes         INTEGER,
    io_read_bytes         INTEGER,
    io_write_bytes        INTEGER,
    db_file_bytes         INTEGER,
    wal_file_bytes        INTEGER,
    queue_depth           INTEGER,
    queue_capacity        INTEGER,
    dropped_samples_total INTEGER,
    governor_level        INTEGER
) STRICT;
CREATE INDEX idx_resource_usage_time ON resource_usage (ts_utc_ms);

CREATE TABLE application_settings (
    key            TEXT PRIMARY KEY,
    value          TEXT    NOT NULL,
    updated_utc_ms INTEGER NOT NULL
) STRICT;
