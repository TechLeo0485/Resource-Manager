# Development status

_Last updated: 2026-11-27_

## Summary

The foundation code is written but **not yet compiled**: the development
machine has no Rust toolchain, and CI has not run yet. Everything listed
under "Implemented" is **unverified** until the first CI run passes.

## Phase status

| Phase | Status |
|---|---|
| 0 Environment verification | **Done** |
| 1 Workspace, config, common types | **Done**: CI run 2 green (core and UI jobs). Housekeeping open: commit `Cargo.lock`, apply rustfmt patch, make rustfmt blocking |
| 2 SQLite storage | **Partial**: schema v1, migrator, writer thread and emergency log (append only) pass CI; retention, aggregation, budget, checkpoints, replay and tracing layer not started |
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

## Blockers and risks

1. **Nothing has been compiled.** Expect a first round of fixes after CI
   runs (crate API details, especially CXX-Qt 0.7 and `windows` 0.58).
2. **rustfmt** is non-blocking in CI until the code has been formatted once.
3. **No `Cargo.lock`.** CI uploads the resolved lockfile as an artifact; it
   should then be committed.
4. Open design questions are listed in `ARCHITECTURE.md` (read-only WAL for
   non-admin users, Fast Startup, RAID storage event providers).

## Benchmark results

None. See `docs/PERFORMANCE.md`.

## Next task

**Phase 1 housekeeping:** commit the `Cargo.lock` artifact; `git apply`
the `rustfmt-patch` artifact (if produced) and make the rustfmt CI step
blocking.

Then, continuing **Phase 2**: the retention and aggregation job (raw → 1 min
→ 15 min, protected incident windows), followed by the budget enforcer with
controlled WAL checkpoints.
