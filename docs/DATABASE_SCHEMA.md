# Database schema and retention

Source of truth: `migrations/0001_initial_schema.sql`. The migrator is in
`crates/crashlens-storage/src/migrations.rs`.

## Connection settings

| Setting | Writer (service) | Reader (UI, CLI) |
|---|---|---|
| `journal_mode` | `WAL` (verified at open) | — |
| `synchronous` | `FULL` (2) | — |
| `foreign_keys` | `ON` | — |
| `busy_timeout` | 5 s | 2 s |
| `journal_size_limit` | 16 MiB | — |
| `query_only` | — | `ON` |
| Open flags | `READ_WRITE \| CREATE \| NO_MUTEX` | `READ_ONLY \| NO_MUTEX` |

All tables are `STRICT`. Only one connection writes: the service's writer
thread.

## Conventions

- `*_utc_ms` holds Unix epoch milliseconds in UTC. `mono_ms` holds
  milliseconds since boot, for ordering within a boot.
- `resolution_s` is `0` for raw samples, `60` for 1-minute aggregates and
  `900` for 15-minute aggregates. Aggregate rows keep `*_max` / `*_min`
  columns so short spikes survive downsampling.
- A `NULL` metric means **unavailable**, never zero. Reasons are recorded
  per sensor (`hardware_inventory` with `component='sensor_provider'`, or
  `sensor_readings.unavailable_reason`).
- Enumerated `TEXT` columns are protected by CHECK constraints that mirror
  Rust `as_str()` values.

## Tables

| Group | Table | Purpose / key columns |
|---|---|---|
| Meta | `schema_migrations` | version, name, checksum (FNV-1a), applied time |
| Sessions | `boot_sessions` | one per Windows boot; `boot_counter` + `boot_time_utc_ms`; `end_kind` |
| | `service_sessions` | one per service run; heartbeat (UTC + mono); `stop_reason` |
| Inventory | `hardware_inventory` | component snapshots (JSON properties); `fingerprint` avoids duplicate rows |
| | `driver_inventory` | driver snapshots; `fingerprint` |
| | `driver_changes` | added, removed or updated, from inventory diffs or events |
| Metrics | `system_metrics` | uptime, process/thread/handle counts |
| | `cpu_metrics` | usage, kernel %, frequency, temperature, throttling |
| | `gpu_metrics` | per GPU: usage, temperature, VRAM, power, clock |
| | `memory_metrics` | physical, commit, hard faults |
| | `disk_metrics` | per disk: busy, throughput, latency, queue, temperature, free space |
| | `process_metrics` | top-N by image name (no paths or command lines) |
| | `sensor_readings` | optional-provider readings, or the reason they are unavailable |
| Events | `windows_events` | normalized events; `UNIQUE(channel, record_id, time_created_utc_ms)` |
| | `event_bookmarks` | EvtSubscribe bookmark XML per channel |
| Incidents | `crash_incidents` | classification, occurrence bounds, bug check, status, `retention_protected` |
| | `system_anomalies` | threshold breaches; may link to an incident |
| | `crash_dumps` | file reference and metadata only; `UNIQUE(file_path, file_modified_utc_ms)` |
| Analysis | `analysis_results` | per run; one `is_current=1` per incident (partial unique index) |
| | `analysis_evidence` | supporting, contradicting or missing items, with rule ID, weight and source row |
| Self | `application_logs` | CrashLens's own warnings and errors |
| | `resource_usage` | CrashLens CPU, memory, I/O, DB size, queue depth, drops, governor level |
| | `application_settings` | key/value |

## Relationships

```text
boot_sessions 1─* service_sessions 1─* {system,cpu,gpu,memory,disk,process}_metrics, sensor_readings,
      │                            └─* system_anomalies, application_logs, resource_usage
      ├─* windows_events ─0..1─ driver_changes
      ├─* hardware_inventory
      └─* crash_incidents 1─* analysis_results 1─* analysis_evidence     (CASCADE)
                         ├─* crash_dumps                                 (SET NULL)
                         └─* system_anomalies                            (SET NULL)
```

Deleting a session never deletes evidence: child foreign keys use
`SET NULL`. Deleting an incident (only on explicit user request) cascades to
its analyses.

## Aggregation and retention (implemented: `crates/crashlens-storage/src/retention.rs`)

Maintenance runs on the writer thread (`WriterHandle::request_maintenance`)
after any pending batch is committed. Nothing schedules it yet; the
service scheduler will (Phases 5 and 8).

- **Incremental aggregation** raw → 60 s → 900 s. A watermark per (table,
  tier) is stored in `application_settings`
  (`retention.watermark.<table>.<res>`). It is written in the same
  transaction as the aggregate rows, so re-runs and crashes never create
  duplicates. A corrupt watermark is an error (`InvalidSetting`), not a
  silent re-aggregation.
- **Settling:** a bucket is aggregated only once it ended at least 2 min
  ago, so rows still in the writer's batch are not missed. Each run covers
  at most 24 h per table and tier.
- **Grouping:** by bucket and `service_session_id`, plus `gpu_index`,
  `disk_key` or (`provider`, `sensor_key`, `kind`, `unit`).
- **Values:** `AVG` for levels; `MAX(COALESCE(x_max, x))` /
  `MIN(COALESCE(x_min, x))` for extremes, so spikes survive every tier.
  Integer columns use `CAST(ROUND(AVG(..)) AS INTEGER)` because STRICT
  tables reject fractional values. All-NULL buckets stay NULL; a sensor
  bucket with no value keeps its `unavailable_reason`.
- **Pruning cutoff per tier** = `now − retention`, capped at the next tier's
  watermark, so un-aggregated rows are never deleted. 15-minute rows use
  `now − retention` only.
- **Protected windows:** rows within `[earliest − pre, latest + post]` of any
  incident with `retention_protected = 1` are never pruned. The bounds are
  `COALESCE(occurred_earliest, occurred, detected)` and
  `COALESCE(occurred_latest, occurred, detected)`; pre/post come from
  `analysis.pre_incident_minutes` / `post_incident_minutes` (30 / 10).
- **Chunked deletes** (5 000 rows each, autocommit) bound transaction and WAL
  size.
- `process_metrics` are not aggregated; raw rows are pruned at the raw
  retention.
- **Known simplifications:** a 15-minute average is the mean of 1-minute
  averages; `sensor_readings` has no `value_max` column, so sensor spikes
  are only kept at raw resolution and inside protected windows.

## Storage budget (Phase 2, not implemented yet)

The budget (default 100 MB) covers `crashlens.db`, `-wal` and `-shm`.
`journal_size_limit` and controlled `wal_checkpoint(TRUNCATE)` calls (every
`checkpoint_interval_secs`, and when the WAL passes 8 MiB) keep the WAL small.

**Tiers (default)**

| Data | Kept |
|---|---|
| Raw metrics | 48 h |
| 1-minute aggregates | 14 days |
| 15-minute aggregates | 180 days |
| Watched Windows events | until budget pressure |
| Incidents, dumps metadata, analysis | until the user deletes them |

**Protected windows:** for every incident, all rows from 30 minutes before to
10 minutes after the occurrence bounds are excluded from pruning while
`retention_protected = 1`.

**Pruning order under budget pressure** (oldest first, outside protected
windows): raw metrics → process metrics → 1-minute aggregates →
informational application logs → 15-minute aggregates → Windows events not in
the watch catalog → watched events older than 1 year. Incidents and analysis
results are never pruned automatically. `VACUUM` is not run routinely
(costly); `incremental_vacuum` is evaluated in Phase 2.

**Rough size estimate (unmeasured):** at default intervals with 2 disks and
top-10 processes, about 100k raw rows per day, about 6–8 MB per day
including indexes, so about 15 MB for 48 h of raw data. Phase 2 replaces
this with measured numbers.

## Durability classes

| Class | Examples | Commit |
|---|---|---|
| Critical | incident rows, heartbeat, boot/service session start and stop, KP41/BugCheck/WHEA events | immediately, in its own transaction |
| Routine | metrics, informational events, logs | batched (≤ `batch_max_rows` or `batch_max_delay_ms`) |

**Implemented (writer thread, `crates/crashlens-storage/src/writer.rs`):**

- The writer blocks on the queue and commits when any of these happens:
  `batch_max_rows` reached; `batch_max_delay_ms` elapsed since the first
  record in the batch; a critical record arrives; a flush is requested.
  It drains the queue on shutdown.
- If a batch fails, it is retried row by row inside savepoints. Rejected
  rows are counted (`rejected_rows`).
- Currently classified as critical: heartbeats and `error`-level
  application logs. Incident and event records join this class when they
  are added (Phases 3 and 4).
- Insert statements are cached per connection (`prepare_cached`).

**Emergency log** (`emergency.log` in the data directory, default 512 KB
total): critical records that could not be queued, were rejected, or could
not be written are appended there, one synced line each. The active file
rotates to `emergency.log.1` at half the cap. Routine samples are never
written there; they are dropped and counted (`QueueStats::dropped`,
`failed_rows`). **Not implemented yet:** replaying the emergency log into the
database after recovery. Its line format is human-readable and not yet a
stable replay format.
