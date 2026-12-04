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

## Storage budget and checkpoints (implemented: `crates/crashlens-storage/src/budget.rs`)

The budget (default 100 MB = `storage.budget_mb` MiB) covers
`crashlens.db`, `-wal` and `-shm`. It is enforced in the same maintenance
pass as retention, after aggregation:

1. **Checkpoint:** `wal_checkpoint(TRUNCATE)` resets the WAL.
   Between passes, SQLite's automatic PASSIVE checkpoint (every 1000 pages)
   and `journal_size_limit` (16 MiB) bound the WAL.
2. **Measure usage** as live pages (`page_count − freelist_count`) × page
   size, plus the SHM and WAL files. If a reader blocked the checkpoint, the WAL is left out of the
   decision (deleting rows cannot shrink it) and `checkpoint_busy` is
   reported.
3. **Prune** only when usage is over the budget, in the order below, oldest
   first, 2 000 rows per table per round, round-robin across a step's tables.
   It stops once usage is ≤ 90 % of the budget.
4. **Reclaim:** new databases use `auto_vacuum = INCREMENTAL`;
   `incremental_vacuum` plus a TRUNCATE checkpoint return freed pages to the
   file system. Full `VACUUM` is never run automatically.
5. If the budget still cannot be met, `over_budget` is reported and a
   warning logged; evidence is **not** deleted to make room.

Known limit: between passes the WAL can temporarily add up to its
checkpoint size on top of the pruned database.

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

**Pruning order under budget pressure:** oldest first. Steps marked † skip
protected incident windows.

1. Raw metrics †, only rows already rolled up into 1-minute rows.
2. Process metrics †.
3. 1-minute aggregates †, only rows already rolled up into 15-minute rows.
4. `info`/`debug`/`trace` application logs.
5. 15-minute aggregates †.
6. `resource_usage` (CrashLens self-monitoring).
7. Windows events not in the watch catalog (`category IS NULL`) †.
8. Watched events older than 1 year †.

**Never pruned by the budget:** crash incidents, analysis results and
evidence, dump metadata, anomalies, hardware and driver inventory, driver
changes, boot and service sessions, bookmarks, settings and
`warn`/`error` logs. A unit test enforces this list.

**Rough size estimate (unmeasured):** at default intervals with 2 disks and
top-10 processes, about 100k raw rows per day, about 6–8 MB per day
including indexes, so about 15 MB for 48 h of raw data. Phase 2 replaces
this with measured numbers.

## Durability classes

| Class | Examples | Commit |
|---|---|---|
| Critical | incident rows, heartbeat, boot/service session start and stop | immediately, in its own transaction |
| Routine | metrics, Windows events (all, with their bookmark; see below), logs | batched (≤ `batch_max_rows` or `batch_max_delay_ms`) |

Windows events were planned as critical. They are routine because the
Event Log already keeps them durably: a batch that is lost (or still
uncommitted when the machine stops) is read again from the last stored
bookmark. Batches can also exceed the 8 KiB emergency-line limit.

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
`failed_rows`).

**Line format:** `CLE1 <written_utc_ms> <json>`, where the JSON is the
serialized `Record` with a `kind` tag. Lines are at most 8 KiB. Log
messages inside them are shortened to 2 KiB with control characters
replaced, so the emergency log never cuts a line mid-JSON.

**Replay** (`crates/crashlens-storage/src/replay.rs`) runs on the writer
thread when it starts and before every maintenance pass:

1. The log files are renamed to `emergency.log.replay.0` / `.replay.1`;
   new emergency writes start a fresh file.
2. Each replay file is applied in one transaction, with one savepoint per
   record. The same transaction sets the marker
   `emergency.replay_done.<file>` in `application_settings`.
3. The file is deleted, then the marker. If the process stops in between,
   the marker prevents a second application.

Unreadable lines and rejected records (for example a heartbeat for an
unknown session) are counted (`replay_lost_rows`) and logged as warnings.

## Windows events (implemented: `crates/crashlens-storage/src/records.rs`, `crates/crashlens-collector/src/eventlog.rs`)

Status: written, **awaiting CI**. The Win32 reader that feeds it is not
written yet.

- **Record:** `Record::WindowsEvents(WindowsEventBatch)`: the events read
  from one channel plus that channel's bookmark after them, applied in one
  savepoint. Either all of it is stored or none of it.
- **Deduplication:** `INSERT … ON CONFLICT (channel, record_id,
  time_created_utc_ms) DO NOTHING`. Reading the same events twice (after
  a restart, or backfill overlapping the live subscription) stores them
  once. A cleared log reuses record IDs; the creation time keeps those
  events apart.
- **Bookmark:** `event_bookmarks` is upserted per channel; a batch without
  a bookmark leaves the saved one unchanged. `event_bookmark(conn,
  channel)` reads it at start.
- **Rule for the reader (Phase 3, Win32 side):** after a batch is dropped
  (`SubmitOutcome::Dropped`), the reader must not submit a later bookmark
  until the dropped events have been submitted again (merged into the next
  batch), or it must restart from the last stored bookmark. Otherwise the
  bookmark would move past events that were never stored.
- **Columns written:** `channel`, `provider` (`Provider/@Name`),
  `event_id` (without qualifiers), `record_id`, `level`,
  `time_created_utc_ms`, `category` (`EventCategory::as_str` for catalog
  events), `data_json` (≤ 8 KiB, see `docs/SECURITY.md`),
  `ingested_utc_ms`. `message` (rendered text) and `boot_session_id`
  (Phase 4) are left `NULL`.

## Application logs (implemented: `crates/crashlens-storage/src/log_layer.rs`)

`DatabaseLogLayer` is a `tracing` layer that turns CrashLens's own events
into `application_logs` rows through the writer thread.

- **Levels:** `warn` and `error` by default (constructor argument).
  `error` rows are critical (committed immediately; emergency log if the
  queue is full); the others are routine and dropped and counted when the
  queue is full.
- **Columns:** `target` (≤ 256 B), `message` (≤ 4 KiB), `fields_json`
  (the event's other fields as a JSON object: ≤ 512 B per value, ≤ 2 KiB
  in total; fields that do not fit are counted in `_omitted_fields`),
  `service_session_id` from the shared `LogSession` (`NULL` until set).
- **No feedback loops:** events with a `crashlens_storage` target are never
  stored, and a thread-local guard ignores events raised while the layer
  is handling one.
- Span context is not stored.
- In emergency lines, `fields_json` over 1 KiB is replaced by an
  `_omitted` marker so the line stays under 8 KiB.
Heartbeats never move backwards, so replaying an old heartbeat cannot hide a
newer one.

## Sessions, incidents, metrics and analyses (written in iteration 11, not yet compiled)

Code: `crates/crashlens-storage/src/{rows,sessions,queries}.rs`. No schema
change: schema v1 already has these tables.

- **Record kinds added:** `service_stop` (critical: the clean-stop
  marker), `cpu`, `gpu`, `disk`, `processes` (one record holds the top-N
  rows of one sample), `system`, `sensor`, `resource_usage`, `anomaly`
  (routine). Unavailable values are `NULL`. A `sensor` row has either a
  value or an `unavailable_reason` (CHECK constraint); unavailable reasons
  are written only when they change.
- **Heartbeat** also updates `boot_sessions.last_heartbeat_utc_ms`, which
  is the "last sign of life" that bounds when a crash happened.
- **Work that needs the database's answer** runs on the writer thread as a
  job (`WriterHandle::run_job`): starting sessions (at startup, before
  the writer thread exists), crash detection, boot-end classification,
  dump file records, the driver inventory diff and analysis results. The
  single-writer rule holds.
- **Boot identity:** `upsert_boot_session` matches the Windows boot
  counter plus a boot time within 10 min (2 min without a counter).
- **Incidents:** `insert_incident` ignores duplicate `incident_uid`s, so
  detection can run repeatedly over the same events. Dump files are
  linked to the incident whose window contains their time (up to 30 min
  after the latest bound).
- **Driver changes:** the first snapshot is the baseline (no changes);
  later snapshots add `added`, `removed` and `updated` rows with source
  `inventory_diff`.
- **Analyses:** `save_analysis` stores the result and its evidence and
  marks it as the incident's current analysis. `incidents_needing_analysis`
  finds incidents without a current analysis from the running ruleset.
- **Readers** (`queries.rs`, read-only connections): incident list and
  lookup by number or UID, stored analysis, event search (`LIKE` with
  escaped `%`/`_`), metric series (raw ≤ 6 h, 1 min ≤ 14 d, else 15 min),
  overview, latest processes, dump list, hardware items, driver changes,
  latest resource usage and application logs.
