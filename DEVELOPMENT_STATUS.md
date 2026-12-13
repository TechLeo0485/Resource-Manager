# Development status

_Last updated: 2026-12-13_

## Summary

The development machine has no Rust toolchain; GitHub Actions compiles and
tests every push. Phases 0 and 1 are done. Phase 2 (storage) is verified
in CI; its benchmark ran in CI but the numbers are not recorded yet.

Iteration 11 wrote code for **all remaining phases (3–14)**: the Event Log
reader, metric samplers, crash detection, the analyzer rules, the
Windows service, the named pipe, the CLI commands and the dashboard
pages. After four CI fix rounds, commit `5e26a99` is **green in both CI
jobs** (clippy, all unit tests, release builds, dashboard offscreen smoke
test). That verifies compilation and the synthetic-fixture tests only:
**nothing has run on this machine yet** (no real Event Log reading, no
service run, no overhead measurement).

## Phase status

| Phase | Status |
|---|---|
| 0 Environment verification | **Done** |
| 1 Workspace, config, common types | **Done**: CI run 2 green (core and UI jobs). Housekeeping open: apply rustfmt patch, make rustfmt blocking |
| 2 SQLite storage | **Partial**: schema v1, migrator, writer thread, emergency log (append and replay), aggregation and retention, budget enforcer and checkpoints, tracing layer and killed-process test pass CI. Storage benchmark ran in CI; **numbers not yet recorded** |
| 3 Windows Event Log | **CI green (commit 5e26a99), not yet run on this machine**: parsing and storage (iteration 10); Win32 pull subscriptions, bookmarks, backfill horizon (`[events] backfill_days`) and the service reader thread (iteration 11). Not done: comparing counts with `Get-WinEvent` on this machine |
| 4 Boot sessions, heartbeats, crash detection | **CI green (commit 5e26a99), not yet run on this machine**: boot identity (BootId plus boot time), service sessions, heartbeats, boot-end classification, incidents with occurrence bounds, dump scan, simulated-history test. Not done: sleep/hibernate handling; reconstruction on this machine |
| 5 CPU, RAM, disk, processes | **CI green (commit 5e26a99), not yet run on this machine**: samplers, scheduler on a kernel wait, anomaly rules, bounded enhanced mode. Not measured: CPU time per sample |
| 6 GPU, temperature, SMART, sensors | **CI green (commit 5e26a99), not yet run on this machine**: NVML, PDH GPU Engine fallback, ACPI thermal zone, NVMe health, inventory and driver diff, unavailable reasons. Not done: ATA SMART, RAID-blocked detection test |
| 7 Root cause analysis | **CI green (commit 5e26a99), not yet run on this machine**: fact loader, ruleset 1 (15 rules), bug check table, alternatives, recommendations, persistence |
| 8 Service lifecycle and governor | **CI green (commit 5e26a99), not yet run on this machine**: SCM, console mode, clean-stop marker, governor, `resource_usage`; install/uninstall scripts and ACLs written, **never run**. Not measured: 24 h soak |
| 9 Secure local IPC | **CI green (commit 5e26a99), not yet run on this machine**: pipe with DACL, no remote clients, per-request admin check; client; handler. Not done: port-scan check in CI |
| 10 Dashboard foundation | **CI green (commit 5e26a99), not yet run on this machine**: Overview and Settings, service connection, read-only DB, refresh only while a page is visible; offscreen smoke test added to CI. Not measured: idle CPU/GPU |
| 11 Live charts | **CI green (commit 5e26a99), not yet run on this machine**: D5 decided (QtQuick.Shapes), min/max downsampling in Rust, time ranges. Not measured: frame time |
| 12 History, analyzer, events | **CI green (commit 5e26a99), not yet run on this machine**: incident list (max 500, not paginated), analyzer page, event viewer with filters, CrashLens log |
| 13 Dumps and reports | **CI green (commit 5e26a99), not yet run on this machine**: cdb on demand (CLI), JSON/HTML/text reports with redaction. cdb is not installed here |
| 14 Optimization, packaging | **Partial**: `scripts/benchmark.ps1`, `benchmarks/`; Inno Setup installer and CI `package` job written, **awaiting CI**. Not done: soak, NFR measurements, code signing |

## Phase 0 results (environment, 2026-11-27)

| Tool | Found |
|---|---|
| Rust / Cargo | **Not installed.** CI compiles; local installation was declined |
| MSVC | VS 2022 Build Tools, MSVC 14.44.35207 (x64 `cl.exe` present) |
| Windows SDK | 10.0.22621.0, 10.0.26100.0 |
| Qt | 6.8.3 `msvc2022_64` at `C:\Qt` (Quick, Controls 2, Layouts, Shapes). **No QtGraphs or QtCharts** |
| CMake / Git | Present (the project is not a git repository yet) |
| WinDbg / cdb | **Not installed** (optional; Phase 13) |
| Note | Git's `usr\bin\link.exe` is on PATH and can shadow MSVC's `link.exe` in non-developer shells |

Hardware, OS and crash-history discovery results are kept in
`local/SYSTEM_DISCOVERY.md` (gitignored).

## Implemented (unverified)

- Cargo workspace with 9 crates; the UI is excluded from `default-members`.
- `crashlens-core`: `Config` (TOML, defaults, validation, unknown-key
  rejection), `Reading<T>` with unavailable reasons, `UtcMillis` with
  FILETIME conversion, session and incident IDs, `IncidentClass` and
  `BootEndKind`, the watched-event catalog (channel + provider + ID),
  a bounded queue with drop accounting, and data paths.
- `crashlens-platform-windows`: uptime (`GetTickCount64`) and memory
  (`GlobalMemoryStatusEx`).
- `crashlens-collector`: `Sampler` trait and `MemorySampler`.
- `crashlens-storage`: writer/reader open (WAL, FULL, FKs, query_only),
  checksummed append-only migrator, schema v1 (22 tables plus
  `schema_migrations`), quick_check, and file size accounting.
- `crashlens-analyzer`: evidence and scoring model and the engine; no rules.
- `crashlens-ipc`: framed JSON protocol, validation, privilege
  classification; no transport.
- `crashlens-service`: `--check` (verified in CI). `--console` and
  `--service` monitoring were written in iteration 11 and are unverified.
- `crashlens-cli`: `config defaults|validate`, `db init|status` and
  `snapshot` (verified). The commands added in iteration 11 are
  unverified.
- `crashlens-ui`: the CXX-Qt 0.7 shell was verified. Iteration 11
  replaced the placeholder pages with real pages, which are unverified.
- CI: `.github/workflows/ci.yml` (core job: fmt, clippy, test, release
  build, artifacts; ui job: Qt 6.8.3, clippy, build, windeployqt bundle).
- Documentation set and scripts (`setup.ps1`, `build.ps1`).

Test count written: 66 unit tests across the crates (none run yet).

## Iteration log

### 2026-11-27 (iteration 2): pre-CI static review

The selected task is still Phase 1 completion, which is blocked because
there is no toolchain and the code has not been pushed. Independent work
done:

- **Static compile and clippy review** of every crate against the pinned
  crate APIs. Fixed:
  - `core/ids.rs`: `self.0.fmt(f)` needed the trait in scope; it now calls
    `fmt::Display::fmt` explicitly.
  - `core/config.rs`: `manual_range_contains` in batch validation;
    `field_reassign_with_default` pattern in a test.
  - `collector`: `bool_assert_comparison` risk (`assert_eq!(…, cfg!(windows))`).
- **QML validated locally** with `qmllint` (Qt 6.8.3): Theme, NavButton and
  PlaceholderPage have no warnings. In Main.qml, unqualified-access warnings
  were fixed with `pragma ComponentBehavior: Bound`. The only remaining
  warnings concern the `com.crashlens.ui` module and `AppState`, which are
  generated during the Cargo build, so this is expected.
- **PowerShell scripts** parse without errors (`setup.ps1`, `build.ps1`).
- **CI:** when the rustfmt check fails, CI now uploads a `rustfmt-patch`
  artifact, so formatting can be fixed with `git apply` without a local
  toolchain.

Not executed: `cargo fmt`, `cargo check`, `cargo clippy`, `cargo test`
(no toolchain). No benchmarks.

### 2026-11-27 (iteration 3): Phase 2 writer thread and emergency log

CI is still blocked (the code has not been pushed), so I continued with the
next Phase 2 deliverable at the user's request.

- **Files:** new `crates/crashlens-storage/src/{writer,records,emergency}.rs`;
  modified `crates/crashlens-storage/src/lib.rs` and
  `crates/crashlens-core/src/bounded.rs`.
- **Design:** see ARCHITECTURE.md D2, D12, D13 and the "Durability classes"
  section of docs/DATABASE_SCHEMA.md.
- **Acceptance criteria and the tests that cover them** (written, **not
  run**):
  - Routine rows wait for the batch; flush commits them:
    `routine_rows_wait_for_the_batch_then_flush_commits_them`.
  - Critical rows commit immediately:
    `critical_record_commits_without_waiting`,
    `error_log_rows_are_critical_and_stored`.
  - A full batch commits without the delay:
    `full_batch_commits_without_waiting`.
  - One bad row does not discard the batch; a rejected critical row is
    saved: `rejected_record_does_not_discard_the_batch`.
  - Full queue: routine dropped and counted, critical saved:
    `full_queue_drops_routine_and_preserves_critical`.
  - Shutdown drains the queue: `dropping_handles_drains_the_queue`.
  - Read-only DB refused: `read_only_database_is_refused`.
  - Emergency log stays within its cap, sanitizes lines and creates its
    directory: 4 tests in `emergency.rs`.
- **Resource impact (reasoning, not measured):**
  - Adds 1 thread, which blocks on the channel with no polling.
  - Memory is bounded by queue capacity × record size.
  - Wakeups happen per received record or batch deadline, not per tick.
  - Fsyncs: one per batch, plus one per critical record (heartbeat default
    30 s).
- **Untested path:** the database being completely unwritable, so that both
  the batch and the row-by-row retry fail. The code sends critical records
  to the emergency log and counts routine ones as `failed_rows`. A test
  needs a lock-holding second connection with a short busy timeout;
  deferred.
- **Limitations:**
  - Emergency-log replay is not implemented.
  - The service does not use the writer yet; monitoring arrives in Phases
    4 and 5.
  - `queue_stats().enqueued` also counts flush requests.

Test count written: 66 → 81 (none run).

### 2026-11-27: CI run 1 (first push)

- Core job: compile error E0106 (missing lifetime) in the test helper `os()`
  in `crashlens-service/src/main.rs`. Fixed with an explicit lifetime.
- Cargo stopped at this error, so later errors may still appear. Results of
  the other steps and of the UI job are not yet reported.

### 2026-11-27: CI run 2: all jobs green

- Reported by the user: the core job (clippy `-D warnings`, tests, release
  build) and the UI job (Qt 6.8.3 build, windeployqt bundle) both passed.
- The exact test count and the rustfmt step outcome (non-blocking) are not
  yet recorded here; read them from the run log.
- Phase 1 acceptance criterion met. The Phase 2 parts written so far
  (migrator, schema, writer, emergency log) now compile and pass their
  tests.

### 2026-11-30 (iteration 4): Phase 2 aggregation and retention

- **Files:** new `crates/crashlens-storage/src/retention.rs`; modified
  `writer.rs` (Maintain command, `request_maintenance`, counters) and
  `lib.rs` (exports, `StorageError::InvalidSetting`).
- **Design:** see docs/DATABASE_SCHEMA.md, "Aggregation and retention".
- **Acceptance criteria and the tests that cover them** (written, **not
  run**; CI pending):
  - Raw → minute roll-up with correct average and max; NULL stays NULL:
    `raw_rows_roll_up_into_minutes_with_avg_and_max`.
  - Idempotent (no duplicate aggregates):
    `rerunning_does_not_duplicate_aggregates`.
  - All three tiers are built and the incident window is protected (481 raw
    rows kept, 959 pruned):
    `prune_keeps_protected_incident_window_and_builds_all_tiers`.
  - Un-aggregated raw rows are never pruned:
    `unaggregated_raw_rows_are_never_pruned`.
  - Chunked pruning of raw-only tables:
    `process_rows_are_pruned_in_chunks_at_raw_retention`.
  - Every table's generated SQL is valid against the STRICT schema, with
    integer rounding and sensor unavailable reasons:
    `every_table_spec_produces_valid_sql`.
  - A corrupt watermark is an error: `corrupt_watermark_is_an_error_not_a_reaggregation`.
  - Policy from config: `policy_comes_from_config`.
  - Runs on the writer after the pending batch:
    `maintenance_runs_on_the_writer_after_pending_rows`.
- **Resource impact (reasoning, not measured):**
  - No new threads.
  - Work per run is bounded: 24 h per table and tier; deletes in chunks of
    5 000 rows.
  - Aggregation queries use the existing `(resolution_s, ts_utc_ms)`
    indexes.
  - The writer queue is not drained during a maintenance pass, so a long
    pass can fill it; the queue drop counters would show this. Measure in
    Phase 8.
- **Limitations:**
  - Nothing schedules maintenance yet (service scheduler, Phases 5 and 8).
  - 15-minute averages weight minutes equally.
  - There is no `sensor_readings.value_max`.

Test count written: 81 → 90.

- **CI (commit `eb22ce1`): green** for both jobs, as reported by the user.
  The aggregation and retention criteria above are now verified.

### 2026-11-30 (iteration 5): Phase 2 storage budget and checkpoints

- **Files:** new `crates/crashlens-storage/src/{budget,maintenance}.rs`;
  modified `retention.rs` (`RetentionReport`, shared oldest-first
  `delete_oldest_chunk`), `writer.rs` (maintenance uses
  `MaintenancePolicy`) and `lib.rs` (`auto_vacuum = INCREMENTAL`, exports).
- **Design:** docs/DATABASE_SCHEMA.md, "Storage budget and checkpoints";
  ARCHITECTURE.md D14.
- **Acceptance criteria and the tests that cover them** (written, **not
  run**):
  - An over-budget database is pruned below the budget; file sizes really
    shrink; the protected window (601 rows) and the incident survive:
    `over_budget_database_is_pruned_below_budget_keeping_evidence`.
  - An unmeetable budget is reported, and rows not yet rolled up are kept:
    `unmeetable_budget_is_reported_and_unaggregated_rows_are_kept`.
  - Under budget means no deletion: `under_budget_database_is_untouched`.
  - Evidence tables are never in a pruning step:
    `steps_never_touch_evidence_tables`.
  - Budget comes from config: `policy_comes_from_config`.
  - New databases use incremental auto-vacuum: assertion added to
    `writer_uses_wal_full_sync_and_foreign_keys`.
  - The existing retention and writer tests cover the refactored delete
    helper and the new maintenance API.
- **Resource impact (reasoning, not measured):**
  - No new threads.
  - Under budget, a pass costs one TRUNCATE checkpoint and three PRAGMA
    reads.
  - Over budget, each round deletes ≤ 2 000 rows per table and then
    vacuums and checkpoints. That is heavier I/O, but only while over
    budget.
- **Limitations and risks:**
  - The test fixture sizes (768 KiB budget, 20 000 rows) are estimates; if
    CI shows the fixture is not over budget at the start, the first
    assertion says so.
  - Databases created before this change keep `auto_vacuum = NONE`; their
    pages are reused but the file does not shrink. Only development and CI
    databases exist so far.
  - The WAL can exceed the remaining headroom between passes.
  - Nothing schedules maintenance yet.

Test count written: 90 → 95.

- **CI (commit `58dd03a`): green** for both jobs, as reported by the user.
  Budget enforcement, including the real file-shrink test, is verified.

### 2026-12-01 (iteration 6): Phase 2 emergency-log replay

- **Files:** new `crates/crashlens-storage/src/replay.rs`; rewritten
  `records.rs` (serde, `CLE1` line format, heartbeat never moves backwards)
  and `emergency.rs` (`take_pending`, 8 KiB lines, replay files counted in
  `total_bytes`); modified `writer.rs` (replay at start and before
  maintenance, counters), `lib.rs`, storage `Cargo.toml` (serde,
  serde_json), `core/config.rs` (`emergency_log_max_kb` ≥ 64).
- **Design:** docs/DATABASE_SCHEMA.md, "Durability classes".
- **Acceptance criteria and the tests that cover them** (written, **not
  run**):
  - Preserved records reach the DB exactly once; files and markers are
    cleaned up: `preserved_records_reach_the_database_once`.
  - Interruption between commit and delete does not re-apply:
    `file_applied_before_an_interruption_is_not_applied_again`.
  - Losses are counted (unreadable, rejected):
    `unreadable_lines_and_rejected_records_are_counted`.
  - An old heartbeat never hides a newer one:
    `replayed_old_heartbeat_does_not_hide_a_newer_one` and
    `heartbeat_never_moves_backwards`.
  - New writes during replay go to a fresh file:
    `take_pending_hands_over_files_and_appends_start_fresh`.
  - The writer replays on start: `writer_start_replays_the_emergency_log`.
  - Line format round trip, cleaning, foreign or corrupt lines: 3 tests in
    `records.rs`.
- **Diagnostic-integrity fix found on the way:** heartbeat updates were
  unconditional, so a late or replayed heartbeat could move "last alive"
  backwards and distort freeze and crash timing. Fixed in SQL
  (`MAX`/`CASE`).
- **Resource impact (reasoning):**
  - No new threads.
  - With no emergency files, replay costs two `exists()` checks per writer
    start and per maintenance pass.
  - Replay work is bounded by the emergency log cap (default 512 KiB, plus
    up to the same again in pending files).
- **Limitations:**
  - Records still rejected on replay (for example heartbeats for sessions
    that do not exist) are dropped after being counted and logged.
  - Old-format lines (none exist outside development) count as unreadable.

Test count: 95 → 107. **CI: all jobs passed** (user report, 2026-11-30).

### 2026-12-01 (iteration 7): Phase 2 `application_logs` tracing layer

- **Files:** new `crates/crashlens-storage/src/log_layer.rs`; modified
  `records.rs` (`LogRow::fields_json`, stored and bounded in emergency
  lines), `lib.rs`, `writer.rs` (docs), `replay.rs` (test helper),
  storage `Cargo.toml` (`tracing-subscriber`, already a workspace
  dependency) and `Cargo.lock` (storage entry; it was also missing the
  `serde`/`serde_json` entries from iteration 6).
- **Design:** docs/DATABASE_SCHEMA.md, "Application logs".
- **Acceptance criteria and the tests that cover them** (written, **not
  run**):
  - Warnings and errors are stored with level, target, message and
    fields; lower levels are not:
    `warnings_and_errors_are_stored_with_their_fields`.
  - No feedback loop: `crashlens_storage` targets are never stored, while
    look-alike targets are: `storage_targets_are_never_stored`,
    `exclusion_matches_whole_path_segments`.
  - The minimum level is configurable: `minimum_level_is_respected`.
  - Rows carry the current service session:
    `rows_carry_the_current_service_session`.
  - Field data is bounded (512 B per value, 2 KiB per event, omitted
    fields counted): `large_field_sets_are_bounded`.
  - Emergency lines stay parseable with fields, and lines written before
    `fields_json` existed still parse: 2 tests in `records.rs`;
    `fields_json` is stored: `log_fields_are_stored`.
- **Behavior:** submitting never blocks. `error` events are critical
  (emergency log when the queue is full); others are dropped and counted
  (`LogLayerStats`). A thread-local guard ignores events raised while the
  layer is already handling one.
- **Resource impact (reasoning):** one queue push per stored event; at the
  default `warn` level that should be rare. No new threads.
- **Limitations:**
  - The service does not install the layer yet; it has no writer to hand
    it. That happens when the service starts its writer (Phase 4/8).
  - Span context is not recorded, only the event's own fields.
  - The minimum level is a constructor argument (default `warn`); there
    is no config key for it yet.
  - The re-entrancy guard has no direct test (nothing in the submit path
    logs outside excluded targets).

Test count: 107 → 117. **CI: passed** (user report, 2026-12-01, together with iteration 8).

### 2026-12-01 (iteration 8): Phase 2 killed-process recovery test

- **Files:** new `crates/crashlens-storage/tests/killed_process.rs`;
  `lib.rs` (docs).
- **How it works:** the test re-runs its own test binary as a child
  process (the ignored `child_writer_entry` test, which does nothing
  without the `CRASHLENS_KILL_TEST_DB` variable). The child writes groups
  through the real writer thread; each group is exactly one transaction
  (999 memory rows tagged with the group number plus the setting
  `kill_test.groups`). The parent waits until 2 new groups are committed,
  waits 0–21 ms more, and kills the child (`TerminateProcess`). 4 rounds
  on the same database.
- **Checks after each kill** (written, **not run**): `quick_check` = ok;
  no foreign key violations; schema version unchanged; no partially
  committed group; row count and the `kill_test.groups` setting agree; no
  committed group lost. Afterwards the writer can write to the database
  again.
- **Limitations:**
  - Killing a process keeps the OS file cache, so this is not a power-loss
    test (that relies on `synchronous=FULL`).
  - Whether a kill lands mid-transaction is timing-dependent; the test
    checks consistency either way.
  - The test runs about 4 child processes; expected duration a few
    seconds (unmeasured).

Test count: 117 → 118 (plus the ignored child entry). **CI: passed** (user report, 2026-12-01).

### 2026-12-01 (iteration 9): Phase 2 storage measurements (benchmark)

- **Files:** new `crates/crashlens-storage/examples/storage_bench.rs`;
  `.github/workflows/ci.yml` (step "Storage benchmark (release)" writes the
  results to the run summary and the `storage-bench` artifact);
  `docs/PERFORMANCE.md` (method, load model, caveats).
- **Measures:** peak writer rows/s and commits/s; heartbeat commit
  latency; rows/s and commits/s at default rates over 60 s real time;
  database growth from a synthetic 24 h load and after aggregation and
  expiry, with a derived steady-state size.
- **Status:** the CI run passed, so the benchmark step ran (user report,
  2026-12-02). The numbers have not been copied into this repository
  yet; they are recorded here and in `docs/PERFORMANCE.md` once the CI
  summary section is available.
- **Limitations:** CI runners are shared VMs, so speeds are indicative.
  Windows events and logs are not in the load model. Process CPU time of
  the writer is not measured (Phase 8 self-measurement).
- **CI cost:** about 60–90 s extra on the core job (mostly the real-time
  run).

### 2026-12-04 (iteration 10): Phase 3 event parsing and event storage

- **Files:**
  - `crates/crashlens-core/src/time.rs`: `UtcMillis::parse_utc` for the
    event XML `SystemTime` (strict UTC, 0–9 fraction digits).
  - `crates/crashlens-collector/src/eventlog.rs` (new): `parse_event_xml`
    to `EventRecord`; `EventRecord::watched` (catalog by channel +
    provider + ID, `EventSourceName` as fallback) and `data_json`;
    `redact`; `channel_query` (QueryList with one `Select` per provider,
    optional backfill horizon via `timediff`).
  - `crates/crashlens-collector/tests/fixtures/events/*.xml` (new, 8
    fixtures): Kernel-Power 41, EventLog 6008, WER bug check 1001,
    WHEA 18, Display 4101, disk 153, Application Error 1000, and an
    unwatched SCM 7036. They are **hand-written** in the format
    `EvtRenderEventXml` produces, with a fake computer name, user and
    SIDs; they are not recordings from this machine.
  - `crates/crashlens-storage/src/records.rs`: `Record::WindowsEvents`
    (`WindowsEventBatch`: events plus the channel bookmark, one atomic
    record), `WindowsEventRow`, `EventBookmarkRow`, `event_bookmark()`.
  - New dependency: `quick-xml` 0.37 (collector). `Cargo.lock` does not
    list it yet; CI resolves it (not `--locked`) and uploads the updated
    lock file as the `cargo-lock` artifact.
- **Behavior:**
  - Kept: channel, provider, event ID (without qualifiers), record ID,
    level, creation time, data fields. Not kept: computer name, security
    user ID, binary data, rendered message.
  - Data values: user-profile folder names become `<user>`, account SIDs
    `<sid>`; each value at most 1 KiB, at most 64 fields, `data_json` at
    most 8 KiB, with `_omitted_fields` counting what was left out.
  - Storage: duplicates (same channel, record ID and time) are ignored;
    the bookmark is written in the same record as its events, so it
    never moves past an event that was not stored.
- **Tests written:** 2 in core (timestamps), 11 in the collector (each
  fixture, redaction, bounds, malformed XML, query), 3 in storage (dedup
  and bookmark, all-or-nothing batch, emergency-line round trip).
  **Not run yet.**
- **Not done in this iteration:** the Win32 side (`EvtSubscribe` with a
  signal event, `EvtQuery` backfill, `EvtRender`, `EvtCreateBookmark`/
  `EvtUpdateBookmark`), configuration of the backfill horizon, wiring
  into the service, and verifying provider names against this machine.
  (All but the last were done in iteration 11.)

### 2026-12-04 (iteration 11): Phases 3–14 written (nothing compiled)

At the user's request ("first complete this project, then push and fix
problems") all remaining phases were written in one pass without pushing
in between. **Nothing below has been compiled, linted or run.** CI will
report the errors, and they will be fixed afterwards.

- **platform-windows** (all `unsafe` is here; each block has `// SAFETY:`):
  - `eventlog.rs`: pull subscriptions (`EvtSubscribe` with a signal event),
    `EvtNext`, `EvtRender`, and bookmarks.
  - `system.rs`: registry (KEY_READ), boot counter, OS description, CPU
    times, processes (Toolhelp; image names only), own usage, and loaded
    drivers with version info.
  - `pdh.rs`: PDH counters (English names).
  - `nvml.rs`: NVML loaded from System32 only.
  - `nvme.rs`: NVMe health log via `IOCTL_STORAGE_QUERY_PROPERTY`, opened
    `GENERIC_READ`.
  - `service.rs`: SCM dispatcher and Ctrl+C stop.
  - `pipe.rs`: named pipe server and client.
- **core:** `incident.rs` (facts shared by storage and analyzer),
  `[events]` and `[dumps]` config sections, `UtcMillis::to_utc_string`,
  and `Reading::into_value` and `unavailable_text`.
- **storage:**
  - `rows.rs`: metric, sensor, anomaly, resource-usage and service-stop
    rows.
  - `sessions.rs`: boot and service sessions, incidents, dumps, driver
    diff, hardware items, saving analyses, and the incident fact loader.
  - `queries.rs`: read-only queries for the CLI and dashboard.
  - Writer: `run_job`, which runs a closure on the writer thread.
- **collector:**
  - Samplers.
  - `control.rs`: scheduler, enhanced policy, anomaly detector and
    governor.
  - `dumps.rs`: dump scanning and cdb analysis with a timeout; local
    symbol cache unless opted in.
  - `inventory.rs`.
- **analyzer:**
  - `detection.rs`: crash clustering, occurrence bounds from the last
    heartbeat, and boot-end classification.
  - `rules.rs`: ruleset 1, 15 rules. Kernel-Power 41 alone is always
    inconclusive.
  - `bugcheck.rs`.
  - `report.rs`: JSON, text and HTML reports. Redaction covers names,
    profile paths, MACs and GUIDs; the HTML has no scripts.
- **ipc:** `read_frame`, `write_frame`, `call` and `serve_one`
  (privileged requests are checked before the handler runs);
  `LatestMetrics` and `Performance`.
- **service:**
  - `--console` and `--service` modes.
  - `runtime.rs`:
    - Startup: boot and service session, inventory, provider
      availability.
    - Threads: writer, event reader and pipe server.
    - Scheduler loop on the stop event.
    - Detection every 10 min (first run after 2 min); analysis waits
      10 min to settle and is deferred while CPU is above the threshold.
    - Clean-stop marker.
  - `ipc_server.rs`: ApplyConfig validates the TOML and saves it to
    `<data dir>\config.toml` for the next start.
  - `detect.rs`.
- **cli:** new commands `status`, `events watched|list`, `incidents`,
  `incident`, `analyze`, `report --format text|json|html [--no-redact]`,
  `metrics`, `dumps list|analyze`. The global `--data-dir` option was
  added. **Changed:** `crashlens events` is now `crashlens events
  watched`.
- **ui:**
  - `data.rs`: page JSON (read-only database, IPC for actions).
  - `chart.rs`: min/max downsampling; gaps for unavailable readings and
    long pauses.
  - The bridge has 12 invokables.
  - 8 QML pages replace the placeholders.
  - D5 decided: `QtQuick.Shapes`, not a custom scene-graph item.
- **scripts:** `install-service.ps1` and `uninstall-service.ps1` (admin;
  `-WhatIf`/confirm; uninstall keeps data unless `-RemoveData`) and
  `benchmark.ps1` (read-only process counters into `benchmarks/`).
  **None of them has been run.** Only the PowerShell parser has checked
  them (0 errors).
- **CI:** the UI job now runs `cargo test -p crashlens-ui` and an
  offscreen smoke test. The smoke test fails on QML errors or an early
  exit.
- **Local checks that did run:**
  - `qmllint` on all QML: no syntax errors. The warnings are unqualified
    delegate access (style) and one dynamic `itemAt().reload()`.
  - PowerShell parser on the three new scripts: 0 errors.
- **Tests written:** 223 `#[test]` functions in the workspace (was 118
  verified plus iteration 10's 16). **Not run.**
- **Known limitations (by design or not yet done):**
  - CPU package temperature is unavailable: no kernel driver (D8). It is
    recorded as an unavailable sensor with the reason.
  - SATA/ATA SMART is not read; NVMe only.
  - Hardware inventory does not list GPUs or disks as items (GPU names
    come from NVML samples only).
  - The dashboard reads the database on the GUI thread (small queries;
    may stutter on a very large database).
  - Settings changes take effect at the next service start, not live.
  - Dump analysis is CLI-only; results are printed, not stored.
  - Event provider names have not been checked against this machine's
    logs.
  - Performance targets are not met or measured; no service benchmark
    has run.

## Blockers and risks

1. ~~Nothing has been compiled.~~ Resolved: CI compiles and tests every
   push on `windows-latest`.
2. **rustfmt** is non-blocking in CI until the code has been formatted once.
3. ~~No `Cargo.lock`.~~ Resolved: committed in `697c571`.
4. Open design questions are listed in `ARCHITECTURE.md` (read-only WAL for
   non-admin users, Fast Startup, RAID storage event providers).

## Benchmark results

None. See `docs/PERFORMANCE.md`.

## Next task

1. ~~Push iterations 10 and 11 and fix CI errors.~~ Done: green at
   `5e26a99`. Still open: commit the `Cargo.lock` from that run's
   `cargo-lock` artifact (the committed one predates iteration 11).
2. rustfmt: apply the `rustfmt-patch` artifact, then make the step
   blocking.
3. Phase 2 close-out: record the "Storage measurements (Phase 2)" numbers
   from a CI summary in `docs/PERFORMANCE.md`.
4. After green CI, with the user's approval only:
   - `crashlens-service --console --data-dir .\local\data`: a foreground
     trial without installing anything.
   - Then, if wanted, `scripts\install-service.ps1`.
   - Then `scripts\benchmark.ps1` to measure overhead.

### 2026-12-04: CI round 1 for iteration 11 (clippy, core job)

Clippy stopped at 4 errors before any test ran. All are fixed:

- `platform-windows/system.rs`: `unnecessary_sort_by`; now uses
  `sort_by_key`.
- `analyzer/rules.rs`: `needless_lifetimes` in `markers` and `before`.
- `storage/queries.rs`: `type_complexity`; added the `ProcessUsage` alias.

Cargo stops at the first failing crates, so more errors are expected in
the crates that did not finish (collector, ipc, service, cli). The UI
job's result was not reported.

### 2026-12-04: CI round 2 (core job, tests)

- Clippy is clean, and every crate except the UI compiles. Analyzer: 38 of
  39 tests passed (the other crates' tests did not run because cargo
  stopped).
- **Real bug found by `kp41_without_bugcheck_is_an_unexpected_shutdown_with_bounds`.**
  A boot writes several start markers (Kernel-General 12, then EventLog
  6005 about 10 s later). Detection used the latest one as the boot start,
  so `occurred_latest` was up to a few seconds too late. Fixed in
  `analyzer/detection.rs`: the boot start is now the earliest start marker
  within 2 min of the last one (`SAME_BOOT_MARKERS_MS`).

### 2026-12-04: CI round 3 (core job, tests)

- Passed: analyzer 39/39 (the boot-start fix works), CLI 3/3. Collector:
  27/29.
- **Privacy bug found by `redaction_keeps_shared_folders_and_system_sids`.**
  The event-data redaction ended a profile folder name at the first space,
  so `C:\Users\Alice Smith\x.exe` became `C:\Users\<user> Smith\x.exe`,
  leaking part of the name. Fixed in `collector/eventlog.rs`: the folder
  runs to the next path separator, or ends at the first whitespace when no
  separator follows (free text). Three test cases added. The report
  redaction (`analyzer/report.rs`) never ended names at spaces and was
  not affected.
- `postponed_task_waits` was a test mistake: the 30 s heartbeat is also
  due at 120 s. The expectation is corrected; the scheduler is unchanged.
- Tests of storage, service, ipc, core and platform-windows have not run
  yet (cargo stopped at the collector).

### 2026-12-04: CI round 4 (core job, tests)

- Passed: collector (both round 3 fixes work), plus the crates before it.
  Service: 7/8.
- **SQL bug found by `detect::tests::simulated_history_is_reconstructed_once`.**
  `storage::sessions::record_dumps` relinked dumps found before their
  incident with an `UPDATE` whose correlated subquery referenced
  `crash_dumps.file_modified_utc_ms` in its `ORDER BY`; SQLite rejects it
  ("no such column"), so every dump scan with an unlinked dump failed.
  Fixed: the unlinked dumps are read and relinked row by row with the
  same incident query as new dumps (`incident_for_dump`). New test
  `dumps_found_before_their_incident_are_relinked`. **Unverified until CI.**
- CI now runs `cargo test --no-fail-fast`, so one round reports every
  failing crate. Storage, ipc, core and platform-windows tests have not
  run yet (cargo stopped at the service).

### 2026-12-13: CI round 5, green

- Commit `5e26a99`: both jobs passed, as reported by the user (core:
  clippy, all workspace tests with `--no-fail-fast`, release build,
  storage benchmark; UI: clippy, tests, release build, offscreen smoke
  test). The dump relink fix and its new test pass.
- Not verified by this: behavior on real Windows data, the service under
  SCM, install scripts, and every performance target.

### 2026-12-13: installer (awaiting CI)

- The user asked for a setup file instead of separate CI artifacts.
  Added `installer/crashlens.iss` (Inno Setup 6) and a CI job `package`
  that builds `CrashLens-Setup-<version>.exe` from the core and UI
  builds; a `v*` tag publishes it as a GitHub Release.
- The installer registers the service only if its "background monitor"
  task stays checked (the user's choice at install time), runs
  `crashlens-service --check` first, and keeps data on uninstall.
- **Unverified:** not compiled by ISCC yet, never run. Open risk from
  `ARCHITECTURE.md`: the non-elevated dashboard reading the WAL database
  is untested.
