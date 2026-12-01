# Development status

_Last updated: 2026-12-01_

## Summary

The development machine has no Rust toolchain; GitHub Actions compiles and
tests every push. Phases 0 and 1 are done. Phase 2 (storage) is mostly
verified in CI; only the measurements remain.

## Phase status

| Phase | Status |
|---|---|
| 0 Environment verification | **Done** |
| 1 Workspace, config, common types | **Done**: CI run 2 green (core and UI jobs). Housekeeping open: apply rustfmt patch, make rustfmt blocking |
| 2 SQLite storage | **Partial**: schema v1, migrator, writer thread, emergency log (append and replay), aggregation and retention, budget enforcer and checkpoints, tracing layer and killed-process test pass CI. Storage benchmark written, **awaiting CI** results |
| 3–14 | Not started (protocol types for 9, scoring model for 7 and the UI shell for 10 exist as foundations only) |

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
- `crashlens-service`: `--check` (config → DB open/migrate → integrity).
  Monitoring is not implemented.
- `crashlens-cli`: `config defaults|validate`, `db init|status`,
  `snapshot`, `events`.
- `crashlens-ui`: CXX-Qt 0.7 shell; sidebar with 8 sections; dark/light
  theme tokens; placeholder pages that show no data.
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
- **Status:** written, **not run**. No numbers exist yet; they are
  recorded here and in `docs/PERFORMANCE.md` only after a CI run produces
  them.
- **Limitations:** CI runners are shared VMs, so speeds are indicative.
  Windows events and logs are not in the load model. Process CPU time of
  the writer is not measured (Phase 8 self-measurement).
- **CI cost:** about 60–90 s extra on the core job (mostly the real-time
  run).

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

1. **Phase 1 housekeeping:**
   - Done: `Cargo.lock` committed in `697c571` (148 packages; cxx-qt
     0.7.3, rusqlite 0.32.1, windows 0.58.0, toml 0.8.23, clap 4.6.10).
   - Still open: rustfmt is non-blocking in CI. If the run's rustfmt step
     reports differences, apply the `rustfmt-patch` artifact, then make
     the step blocking.
2. Push, then copy the "Storage measurements (Phase 2)" section from the
   CI run's summary page (or the `storage-bench` artifact) into the
   conversation, so the numbers can be recorded in `docs/PERFORMANCE.md`
   and Phase 2 can be closed.
3. Then **Phase 3**: Windows Event Log collection.
