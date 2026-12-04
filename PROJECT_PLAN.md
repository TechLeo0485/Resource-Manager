# Project plan

Phases are completed in order. A phase is **done** only when its criteria
are met *in CI*, with any measurements recorded in `DEVELOPMENT_STATUS.md`.

---

### Phase 0: Environment verification and safe discovery
- **Deliverables:** toolchain inventory, read-only hardware/OS discovery
  (kept in `local/`, not committed), `scripts/setup.ps1`.
- **Done when:** required and missing tools are documented with exact
  install steps, and nothing has been installed or changed.

### Phase 1: Workspace, configuration, common types
- **Deliverables:** Cargo workspace (9 crates), `Config` with TOML defaults
  and validation, `Reading<T>`, `UtcMillis`, IDs, classifications, the
  watched-event catalog, bounded queue, CI workflow, documentation set.
- **Tests:** config defaults equal `config/default.toml`, unknown keys
  rejected, invalid values rejected, round trip; queue overflow counting;
  event identity uses channel+provider+ID.
- **Done when:** `cargo clippy -D warnings` and `cargo test` pass in CI for
  all non-UI crates, and the UI crate builds in CI.

### Phase 2: SQLite storage, migrations, retention, durable logging
- **Deliverables:** migrator with checksums; schema v1; writer thread
  (batching, durable commits for critical rows); retention and aggregation
  (raw → 1 min → 15 min); budget enforcement covering DB+WAL+SHM; controlled
  checkpoints; bounded emergency log; `application_logs` tracing layer.
- **Progress** (✔ = passing in CI; ✎ = written, awaiting CI; ☐ = not
  started):
  ✔ migrator · ✔ schema v1 · ✔ writer thread · ✔ emergency log (append
  and replay) · ✔ retention/aggregation · ✔ budget enforcement ·
  ✔ controlled checkpoints · ✔ tracing layer · ✔ killed-process test · ✎ measurements (benchmark ran in CI; numbers not yet recorded).
- **Tests:** migration fresh/idempotent/tamper/too-new; FK and CHECK
  enforcement; interrupted transaction rollback; a child process killed
  mid-batch leaves a consistent DB; retention keeps incident windows;
  budget enforcement under synthetic load; the emergency log never exceeds
  its size limit.
- **Measured:** rows/s and fsyncs/s at default rates; DB growth per day
  from a synthetic 24 h load.

### Phase 3: Windows Event Log collection
- **Deliverables:** `EvtSubscribe` for catalog channels with an XPath
  filter; bookmarks in `event_bookmarks`; historical backfill (`EvtQuery`)
  with a configurable horizon; render to `windows_events` (system fields +
  EventData JSON); dedup.
- **Tests:** parsing of recorded XML fixtures (KP41, 6008, 1001, WHEA,
  4101, disk); dedup and bookmark resume; unknown events ignored.
- **Done when:** backfill on the dev machine imports the historical crash
  events, counts match `Get-WinEvent`, and no subscription polling happens.
- **Progress** (✔ = passing in CI; ✎ = written, awaiting CI; ☐ = not
  started):
  ✎ event XML parsing with redaction and catalog match (fixtures are
  hand-written in the rendered format; recorded ones from this machine
  are still to come) · ✎ subscription/backfill query · ✎ event storage
  with dedup and bookmark · ✎ `EvtSubscribe` pull subscription/bookmarks
  (Win32) · ✎ backfill horizon setting · ✎ service wiring · ☐ provider
  names verified on the dev machine.

**Phases 4–14** (iteration 11; ✎ = written, awaiting CI; nothing is
compiled yet). Per-phase status, including what is still missing, is in
the table in `DEVELOPMENT_STATUS.md`. In short: ✎ for all deliverables
except sleep/hibernate handling (4), ATA SMART (6), the CI port-scan
check (9), pagination (12), and the installer package and soak (14),
which are ☐. No "Measured" or "Done when" item has been satisfied yet.

### Phase 4: Boot sessions, heartbeats, crash detection
- **Deliverables:** boot identity (D6); service sessions; durable heartbeat;
  boot-end reconciliation; incident creation with occurrence bounds;
  minidump directory scan into `crash_dumps`; sleep/hibernate handling.
- **Tests:** simulated-crash fixtures (sequences of sessions and events)
  for each classification in DET-02/DET-03, including "app crash ≠ desktop
  crash" and "service killed ≠ desktop crash".
- **Done when:** historical unexpected shutdowns on the dev machine are
  reconstructed as incidents that match the event log.

### Phase 5: CPU, RAM, disk, process monitoring
- **Deliverables:** PDH/native samplers (CPU total and kernel, frequency;
  memory and commit; disk busy, latency, throughput, queue; top-N processes
  by image name); scheduler on a waitable timer; anomaly detection that
  triggers bounded enhanced sampling.
- **Tests:** sampler math on synthetic counter values; scheduler timing;
  enhanced-mode bounds.
- **Measured:** CPU time per sample per sampler (release build).

### Phase 6: GPU, temperature, SMART, optional sensors
- **Deliverables:** NVML provider (dynamic load); PDH GPU engine fallback;
  ACPI thermal zone (labeled as such); SMART/NVMe health; hardware and
  driver inventory with change detection; provider trait for optional
  providers; unavailable reasons recorded.
- **Tests:** missing-sensor tests (no NVML, access denied, RAID-blocked)
  produce `Unavailable` with the right kind.

### Phase 7: Root cause analysis
- **Deliverables:** incident context loader (timeline window), rule set
  from `docs/DIAGNOSTIC_RULES.md`, bug check code table, alternatives,
  missing evidence, recommendations, persistence.
- **Tests:** one fixture per rule (positive and negative); "KP41 alone ⇒
  inconclusive"; "missing data lowers confidence"; deterministic output.

### Phase 8: Windows service lifecycle and resource governor
- **Deliverables:** SCM integration (start, stop, preshutdown), install and
  uninstall scripts (run only with approval), data directory ACLs,
  self-measurement into `resource_usage`, a governor that lengthens
  optional intervals when over budget.
- **Tests:** governor reaction on synthetic overhead; clean-stop marker.
- **Measured:** 24 h idle soak: average CPU, peak and average working set,
  I/O bytes.

### Phase 9: Secure local IPC
- **Deliverables:** named-pipe server with a DACL (SYSTEM and Administrators
  full; interactive users read-only requests), client library, request
  handling.
- **Tests:** oversized/malformed/unknown-version frames; privileged request
  from an unprivileged client denied; no network listener (port scan check
  in CI).

### Phase 10: Dashboard foundation
- **Deliverables:** navigation, themes, Overview and Settings pages,
  service connection, read-only DB access (open question in
  ARCHITECTURE.md), refresh throttling when hidden or minimized.
- **Tests:** UI smoke test (offscreen platform, load Main.qml, no QML
  errors).
- **Measured:** idle dashboard CPU and GPU with the window visible vs
  minimized.

### Phase 11: Live charts and history
- **Deliverables:** chart item (D5), Rust-side downsampling (LTTB/min-max),
  time-range selection.
- **Measured:** frame time and CPU when rendering 24 h at full width.

### Phase 12: Crash history, analyzer view, event viewer
- **Deliverables:** paginated incident list, analyzer page with evidence and
  timeline, searchable event viewer with filters.

### Phase 13: Crash dumps and reports
- **Deliverables:** cdb integration (optional, timeout, local symbols by
  default); JSON, HTML and text reports with redaction.
- **Tests:** report snapshots from fixtures; redaction removes machine name,
  user names, user-profile paths and serial numbers.

### Phase 14: Optimization, reliability, packaging
- **Deliverables:** benchmarks (`benchmarks/`, `scripts/benchmark.ps1`),
  long-run soak, an installer package, final documentation.
- **Done when:** NFR-01…NFR-10 are measured and recorded in
  `docs/PERFORMANCE.md`.
