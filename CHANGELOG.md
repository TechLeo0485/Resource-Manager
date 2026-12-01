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
- CI is green on Windows for all crates, including the Qt dashboard.
