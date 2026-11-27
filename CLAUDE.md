# CLAUDE.md: CrashLens project instructions

CrashLens is a fully local Windows desktop stability monitor. It runs a
low-overhead Rust background service that records system health and Windows
events into SQLite, detects crashes and freezes, and runs a deterministic,
evidence-based root cause analysis. A separate Qt 6/QML dashboard (CXX-Qt)
and a CLI read that data.

Read these before working: `DEVELOPMENT_STATUS.md` (current state and next
task), `PROJECT_PLAN.md` (phases and acceptance criteria) and
`ARCHITECTURE.md` (components and decisions).

## Build environment

- **The developer machine has no Rust toolchain.** GitHub Actions
  (`.github/workflows/ci.yml`, `windows-latest`) is where code is compiled
  and tested. Do not install software on the developer machine without
  explicit approval.
- The local machine has MSVC 14.44 (VS 2022 Build Tools), Windows SDK
  10.0.26100, and Qt 6.8.3 `msvc2022_64` at `C:\Qt`. It has no WinDbg/cdb,
  no QtGraphs and no QtCharts.
- Code that has not passed CI is **unverified**. Say so in
  `DEVELOPMENT_STATUS.md`; never report it as working.
- `scripts/setup.ps1` checks the environment (read-only).
  `scripts/build.ps1` builds when a toolchain exists.

## Hard constraints

- Everything stays local. No network calls, telemetry, cloud services or web
  servers. Symbol downloads for dump analysis need explicit opt-in (see
  `docs/SECURITY.md`).
- Forbidden technologies: Python, Electron, Node.js, React, Docker, an async
  runtime in the service (no tokio), and background AI models.
- Never collect passwords, browser history, screenshots, clipboard,
  keystrokes, documents, process command lines or application content.
  Processes are recorded by image name only.
- Never fabricate readings. An unavailable metric is
  `Reading::Unavailable { reason }` in Rust and `NULL` plus a recorded
  reason in SQLite.
- Use read-only diagnostics by default. Never change BIOS, registry, drivers,
  power settings or Windows settings; never install kernel drivers; never
  install or start the Windows service; never crash, stress or reboot the
  machine. Each of these needs explicit approval.
- In conversation, do not print sensitive system data (serial numbers, user
  names, machine names, raw dumps). Machine-specific notes go in `local/`,
  which is gitignored.

## Architecture rules

- Crate dependency direction: `core` ← `platform-windows` ← `collector`;
  `core` ← `storage`, `analyzer`, `ipc`; binaries (`service`, `cli`, `ui`)
  sit on top. Library crates never depend on binaries. `ui` must not link
  `storage` writer paths.
- `unsafe` is allowed **only** in `crashlens-platform-windows`, and every
  block needs a `// SAFETY:` comment. All other crates use
  `#![forbid(unsafe_code)]`.
- The database has a single writer (the service's writer thread). Readers
  open with `Database::open_read_only`.
- Producers never block on storage. They use `crashlens_core::bounded`
  queues and count what they drop.
- No busy-waiting or polling loops. Use event-driven APIs (EvtSubscribe) and
  waitable timers. Do not run continuous WMI polling; WMI is only for rare
  queries (inventory, at most every 10 minutes).
- Windows events are identified by **channel + provider + event ID**
  together (`crashlens_core::events`).
- The analyzer is deterministic and explainable. Kernel-Power 41 alone is
  never proof of a PSU fault. Missing evidence lowers confidence. An unclear
  cause is reported as `Inconclusive`.

## Coding standards

- Use rustfmt defaults. Clippy runs with `-D warnings` in CI.
- Library errors use `thiserror`. No `unwrap`/`expect` in non-test code
  unless an invariant makes it infallible, with a comment saying why.
- Timestamps are `UtcMillis` (UTC epoch ms). Use the monotonic
  `uptime_ms` for ordering within a boot.
- Migrations are append-only (`migrations/NNNN_name.sql` plus an entry in
  `crates/crashlens-storage/src/migrations.rs`). A shipped migration is
  never edited; a checksum enforces this.
- Enumerated strings stored in SQLite come from `as_str()` on Rust enums,
  and CHECK constraints mirror them. Change both in a new migration.
- Every new behavior gets tests. Test with synthetic fixtures and temporary
  databases, never by destabilizing the machine.

## Documentation discipline

After every task, update `DEVELOPMENT_STATUS.md` (with actual results only)
and `CHANGELOG.md`. Update the relevant design document when behavior
changes: `docs/DATABASE_SCHEMA.md`, `docs/DIAGNOSTIC_RULES.md`,
`docs/PERFORMANCE.md` or `docs/SECURITY.md`. Never claim a performance
target is met without a release-build benchmark recorded in
`docs/PERFORMANCE.md`.
