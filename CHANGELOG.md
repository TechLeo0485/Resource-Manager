# Changelog

All notable changes to this project are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Added
- Cargo workspace with crates `core`, `platform-windows`, `collector`,
  `storage`, `analyzer`, `ipc`, `service`, `cli` and `ui`.
- Configuration model with `config/default.toml`, validation and
  unknown-key rejection.
- Common types: `Reading<T>` (explicit unavailable reasons), `UtcMillis`,
  session and incident IDs, incident and boot-end classifications.
- Catalog of watched Windows events, identified by channel, provider and
  event ID.
- Bounded non-blocking queue with drop accounting.
- Windows uptime and memory status queries.
- SQLite schema v1 (`migrations/0001_initial_schema.sql`) and a checksummed,
  append-only migrator; writer (WAL, `synchronous=FULL`) and read-only
  connections.
- Analyzer evidence and scoring model (no diagnostic rules yet).
- IPC message protocol with framing and validation (no transport yet).
- `crashlens-service --check` and CLI commands `config`, `db`, `snapshot`
  and `events`.
- Qt/QML dashboard shell with sidebar navigation and placeholder pages.
- GitHub Actions CI for Windows (core crates and Qt dashboard).
- Project documentation, `scripts/setup.ps1` and `scripts/build.ps1`.

### Added (Phase 2, part 1)
- Database writer thread (`spawn_writer`, `WriterHandle`): non-blocking
  submit, batched commits, immediate commits for critical records, flush,
  drain on shutdown, row-by-row retry, statistics.
- Typed records: memory sample, heartbeat, application log, setting.
- Bounded, rotating emergency log for critical records.

### Added (Phase 2, part 2)
- Metric aggregation (raw → 1 min → 15 min) with persistent watermarks, and
  tiered retention that protects crash-incident windows and never deletes
  un-aggregated rows (`retention::run`).
- `WriterHandle::request_maintenance`: runs aggregation and retention on
  the writer thread; maintenance counters added to writer statistics.

### Added (Phase 2, part 3)
- Storage budget enforcer (`budget::enforce`): live-page accounting
  including WAL/SHM, ordered oldest-first pruning that never deletes
  evidence, `over_budget` reporting, and space reclaim through incremental
  vacuum and TRUNCATE checkpoints.
- `maintenance::run` / `MaintenancePolicy`: one pass of retention followed
  by budget enforcement.

### Added (Phase 2, part 4)
- Emergency-log replay (`replay::replay`): exactly-once per file using
  replay files and a done marker; runs at writer start and before each
  maintenance pass; replay counters in writer statistics.
- Versioned, parseable emergency-log lines (`CLE1 <ts> <json>`);
  `Record::to_emergency_line` / `Record::parse_emergency_line`.

### Added (Phase 2, part 5)
- `DatabaseLogLayer`: a `tracing` layer that stores CrashLens's own
  events (default `warn` and above) in `application_logs` through the
  writer thread, with bounded `fields_json`, the current service session
  (`LogSession`) and drop counters (`LogLayerStats`). Events from
  `crashlens_storage` are never stored, to avoid feedback loops.

- Killed-process recovery test (`crates/crashlens-storage/tests/killed_process.rs`):
  a child writer process is terminated mid-batch in 4 rounds; the database
  must pass `quick_check` and foreign key checks, contain no partial
  batch, lose no committed batch and remain writable.

- Storage benchmark (`crashlens-storage` example `storage_bench`), run on
  the release build in CI; results go to the run summary and the
  `storage-bench` artifact.

### Changed (Phase 2, part 5)
- `LogRow` has a `fields_json` field; it is stored in
  `application_logs.fields_json` and kept (or replaced by an "omitted"
  marker when too long) in emergency-log lines. Older lines still parse.
- `crashlens-storage` depends on `tracing-subscriber` (already in the
  workspace).

### Changed (Phase 2, part 4)
- Heartbeat updates never move `last_heartbeat_*` backwards.
- Emergency log: maximum line 8 KiB (was 1 KiB) and minimum cap 32 KiB;
  `storage.emergency_log_max_kb` must be at least 64.
- Records are serde-serializable; `crashlens-storage` now depends on
  `serde` and `serde_json` (already in the workspace).

### Changed (Phase 2, part 3)
- New databases are created with `auto_vacuum = INCREMENTAL`.
- `WriterHandle::request_maintenance` takes a `MaintenancePolicy`.
  `retention::run` returns `RetentionReport`; `MaintenanceReport` now also
  contains the budget report.
- Retention deletes oldest rows first (shared delete helper).

### Changed
- `BoundedSender::try_push` now returns `Result<(), PushError<T>>` and hands
  the rejected item back (replaces `PushOutcome`).
- CI uploads a `rustfmt-patch` artifact when formatting differs.

### Fixed (pre-CI static review)
- `Display` impls for IDs call `fmt::Display::fmt` explicitly.
- Clippy issues in config validation and tests (`manual_range_contains`,
  `field_reassign_with_default`, `bool_assert_comparison`).
- QML unqualified-access warnings (`pragma ComponentBehavior: Bound`).

- Missing lifetime in the service's test helper (first CI run).

### Notes
- CI is green on Windows for all crates, including the Qt dashboard
  (latest: Phase 2 part 5, tracing layer and killed-process test, 118 tests).
