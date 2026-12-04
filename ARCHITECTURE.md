# Architecture

## Processes

```text
┌──────────────────────────── crashlens-service.exe (LocalSystem service) ───────────────────────────┐
│                                                                                                     │
│  EvtSubscribe callbacks ─┐                                                                          │
│  (OS thread pool)        │                                                                          │
│                          ▼                                                                          │
│  Scheduler thread ──► bounded queue ──► Writer thread ──► SQLite (WAL, synchronous=FULL)            │
│  (waitable timer;        ▲  (drops are counted)    │                                                │
│   samplers, heartbeat,   │                         └──► emergency log (bounded) if DB unavailable   │
│   governor, retention)   │                                                                          │
│                          │                                                                          │
│  IPC thread (named pipe) ┘ ◄── requests: status, controls, config, analysis                         │
│  Analysis: runs on demand (scheduler thread or a short-lived worker), deferred when CPU is busy      │
└─────────────────────────────────────────────────────────────────────────────────────────────────────┘
          ▲  named pipe \\.\pipe\CrashLens.Service.v1           ▲ read-only SQLite
          │                                                     │
   crashlens-ui.exe (Qt/QML; only while open)            crashlens.exe (CLI)
```

- **The service** is the only long-lived process and the only database
  writer. It does not depend on the dashboard.
- **The dashboard** runs only when the user opens it. It reads history
  straight from SQLite (read-only) and uses IPC for live status and
  controls. Closing it ends the process.
- **The CLI** is a short-lived tool that uses the same read-only access and
  IPC.

## Threading model (service)

The target is at most 3 threads of our own, plus OS-managed callback threads.

| Thread | Job | Wakes on |
|---|---|---|
| Scheduler | Runs samplers, the heartbeat, the governor, retention and checkpoints | Waitable timer at the next due time, or the stop event |
| Writer | Drains the queue and batches inserts. Critical events commit immediately | Queue receive with timeout = `batch_max_delay_ms` |
| IPC | Serves the named pipe | Overlapped pipe I/O or the stop event |
| (OS) Event Log | `EvtSubscribe` push callbacks → `try_push` to the queue | Windows |

There is no async runtime. Everything is driven by blocking waits on kernel
objects or timeouts, with no busy loops. This keeps the idle working set
small and makes the threads easy to see in a debugger.

## Crates and dependencies

```text
                 crashlens-core
       ┌──────────┬────┴─────┬───────────┐
platform-windows storage  analyzer       ipc
       │          │          │            │
   collector      │          │            │
       └──────────┴────┬─────┴────────────┘
             service · cli · ui (binaries)
```

Status: "written" means the code exists but has not passed CI yet
(iteration 11); see `DEVELOPMENT_STATUS.md`.

| Component (spec §3) | Crate / module | Status |
|---|---|---|
| Monitoring service | `crashlens-service` (`main`, `runtime`) | `--check` verified; `--console`/`--service` written |
| Hardware discovery | `platform-windows::system` + `collector::inventory` | written |
| Hardware sensor collection | `collector::samplers`, `platform-windows::{pdh,nvml,nvme}` | written |
| Windows Event Log collector | `platform-windows::eventlog` + `collector::eventlog` + `service::events` | written |
| Process monitor | `collector::samplers::ProcessSampler` | written |
| Session and boot manager | `storage::sessions` + `service::runtime` | written |
| Crash detection engine | `analyzer::detection` + `service::detect` | written |
| SQLite storage layer | `crashlens-storage` | verified (Phase 2); `rows`, `sessions`, `queries` written |
| Root cause analysis engine | `crashlens-analyzer` (`rules`, `bugcheck`) | written (ruleset 1) |
| Resource governor | `collector::control::Governor` + `service::runtime` | written |
| Local communication | `crashlens-ipc` + `platform-windows::pipe` + `service::ipc_server` | written |
| Qt/QML dashboard | `crashlens-ui` (`bridge`, `data`, `chart`, `qml/`) | written |
| Report generator | `analyzer::report` | written |
| CLI | `crashlens-cli` | written |

### Service threads

| Thread | Wakes on | Work |
|---|---|---|
| Scheduler (main) | stop event, or the next task's due time (`WaitForMultipleObjects` timeout) | samplers → `Record`s; heartbeat; self-monitoring; maintenance and detection requests |
| `crashlens-db-writer` | queue | the only database writer; also runs `run_job` closures (sessions, detection, analysis, driver diff) |
| `crashlens-events` | Event Log signal event or stop | drains pull subscriptions in batches of 64 |
| `crashlens-ipc` | pipe connection (overlapped) or stop | one request per connection |

Crash detection runs as a writer job every 10 minutes (first run 2 minutes
after start, so the event reader can catch up). It is idempotent: incident
UIDs are stable and inserts ignore duplicates.

## Data flow for a crash

1. **During normal operation** the service writes metrics, events and a
   durable heartbeat (default every 30 s) to the active `service_sessions`
   and `boot_sessions` rows.
2. **After the next boot**, the service starts and *reconciles* the
   previous boot:
   - A clean-stop marker or EventLog 6006 / Kernel-General 13 means the
     boot ended cleanly. User32 1074 tells planned restarts and Windows
     Update restarts apart.
   - With none of those, the boot ended unexpectedly. The service then
     gathers Kernel-Power 41 (with its `BugcheckCode` and
     `PowerButtonTimestamp` fields), EventLog 6008, the WER bug check 1001,
     and new files in `%SystemRoot%\Minidump`, and opens a
     `crash_incidents` row. The occurrence time lies between the last
     heartbeat and the new boot time.
3. **Rows inside the incident window** (−30 min … +10 min) are marked as
   protected from retention.
4. **Analysis** runs when CPU allows, or when requested. Rules emit
   evidence, and the engine scores each hypothesis and stores the results
   in `analysis_results` and `analysis_evidence`.
5. **Dump analysis** (optional) runs `cdb.exe -z <dump> -c "!analyze -v; q"`
   on demand, with a timeout, at low priority, using a local symbol path
   only unless the user opts in (see `docs/SECURITY.md`).

## Key decisions

| # | Decision | Rationale |
|---|---|---|
| D1 | No async runtime in the service | Fewer threads and less memory; the workload is timer- and event-driven, not high-concurrency I/O. |
| D2 | `std::sync::mpsc::sync_channel` with `try_send` for queues | Bounded, never blocks producers, no extra dependency. A rejected push returns the item, so critical records can go to the emergency log. Revisit (crossbeam) only if queue depth metrics are needed. |
| D12 | Writer commit policy: commit when the batch is full, when the delay expires, as soon as a critical record arrives, or on flush. A failed batch is retried row by row with savepoints | Batches reduce fsyncs for routine data; evidence is never held back; one bad row cannot discard a batch. |
| D14 | Budget measured as live pages + SHM + WAL; reclaimed with `auto_vacuum=INCREMENTAL` + `incremental_vacuum` + TRUNCATE checkpoint; never a full `VACUUM` | Deleting rows alone does not shrink a SQLite file. Live-page accounting cannot over-delete when the file has not shrunk yet, and leaving out a reader-blocked WAL stops the enforcer from deleting everything to offset a WAL it cannot shrink. Full VACUUM needs about 2× the space and blocks the writer. |
| D13 | Emergency log: two files, rotated at half the cap, `sync_data` per line | Hard size bound with no read-modify-write; survives power loss line by line. |
| D3 | SQLite WAL + `synchronous=FULL` | Crash durability is the point of the tool. Measure before relaxing. |
| D4 | Dashboard reads SQLite directly (read-only) and uses IPC only for live data and control | Keeps the service simple; history queries don't go through the pipe. |
| D5 | Charts without QtCharts or QtGraphs | Neither is installed, and both are heavier than needed. **Decided (iteration 11): `QtQuick.Shapes` polylines** fed with points downsampled in Rust (min/max per bucket, ≤ 2 points per pixel pair; gaps for unavailable readings). A custom `QSGGeometryNode` item would need C++ in the bridge; revisit only if measured frame times are poor. |
| D6 | Boot identity = Windows `BootId` counter plus boot time | `GetTickCount64` survives Fast Startup "shutdowns" and cannot identify boots on its own. The `BootId` source (`HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters`) must be verified in Phase 4. |
| D7 | GPU metrics via NVML (loaded dynamically from the NVIDIA driver) plus PDH "GPU Engine" counters as a vendor-neutral fallback | No extra process, no kernel driver, read-only. |
| D8 | CPU temperature: unavailable by default | Accurate package temperature needs MSR access through a kernel driver. Known vulnerable sensor drivers (e.g. WinRing0) are unacceptable. ACPI thermal zones are reported only as "ACPI thermal zone", never as "CPU temperature". An external provider needs explicit approval. |
| D9 | SMART via `IOCTL_STORAGE_QUERY_PROPERTY` (NVMe health log) and ATA SMART passthrough, every 10 min | Disks behind RAID-mode controllers (Intel RST/VMD) may block these queries; that is reported as `BlockedByController`. |
| D10 | UI crate excluded from `default-members` | The core crates build and test without Qt. |
| D11 | Platform-independent crates use `#![forbid(unsafe_code)]` | Confines FFI risk to one crate. |

## Open questions

- **Read-only WAL access for non-admin dashboards.** SQLite needs the
  `-shm` file to exist, or the directory to be writable, to open a WAL
  database read-only. Options: keep a writer connection always open in the
  service (normal case), set `SQLITE_FCNTL_PERSIST_WAL`, or grant users
  read access to the `-shm`/`-wal` files. Current approach (iteration 11,
  untested): the service keeps its writer connection open, so `-wal` and
  `-shm` exist; the installer grants interactive users read access to
  the data directory. To be confirmed on the machine after installation.
- **Fast Startup and the boot classification.** Confirm which events are
  logged for a hybrid shutdown and the resume that follows. Phase 4.
- **Storage event providers for RAID-mode controllers** (`iaStorAVC`,
  `iaStorVD`, …). Confirm the provider names on the target machine in
  Phase 3.
