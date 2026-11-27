# Requirements

Requirement IDs are referenced from `PROJECT_PLAN.md` and tests.

## Functional requirements

### Monitoring (MON)

| ID | Requirement |
|---|---|
| MON-01 | Discover hardware at startup: CPU, GPU, RAM, motherboard, BIOS, storage, OS version and build. |
| MON-02 | Sample CPU utilization (5 s), memory (5 s), CPU/GPU temperature (10 s), GPU utilization (10 s), disk (15 s), top processes (30 s), SMART health (10 min), drivers (daily). All intervals are configurable. |
| MON-03 | Collect GPU VRAM, driver version, CPU frequency and throttling, disk latency, fan, power and voltage readings where a supported provider exposes them. |
| MON-04 | Represent every unsupported reading as unavailable, with a reason. Never fabricate values. |
| MON-05 | Run optional sensor providers behind a defined interface. No extra always-running sensor application without explicit approval. |
| MON-06 | After a significant anomaly, collect extra evidence temporarily, bounded in duration, rate, memory and queue size. |
| MON-07 | Track uptime, and sleep and hibernate transitions. |
| MON-08 | Record resource-heavy processes by image name only, never command lines. |

### Events and crash detection (EVT, DET)

| ID | Requirement |
|---|---|
| EVT-01 | Subscribe to the Windows Event Log (event-driven), with persistent bookmarks. |
| EVT-02 | Backfill historical events at first run and after gaps. |
| EVT-03 | Identify events by channel, provider and event ID together. |
| EVT-04 | Collect Kernel-Power 41, EventLog 6005/6006/6008, bug checks, WHEA, display driver recovery, disk/NTFS/NVMe/storage controller errors, resource exhaustion, WER, application failures, driver install/update and dump creation failures. |
| EVT-05 | Deduplicate events. |
| DET-01 | Keep boot sessions, service sessions and heartbeats. |
| DET-02 | Classify how each boot ended: clean, planned restart, Windows Update restart, unexpected, or unknown. |
| DET-03 | Detect and distinguish blue screens, unexpected restarts and shutdowns, potential hard freezes, application crashes, GPU driver crashes, hardware errors, thermal anomalies, memory exhaustion, storage failures, driver instability and monitoring interruptions. |
| DET-04 | Never classify an application or service termination as a desktop crash without supporting evidence. |

### Storage (STO)

| ID | Requirement |
|---|---|
| STO-01 | SQLite with versioned migrations, WAL, `synchronous=FULL` for durability, and a single writer. |
| STO-02 | Configurable batch writes; critical events are committed durably right away. |
| STO-03 | Bounded in-memory queues; dropped samples are counted and reported. |
| STO-04 | Rolling storage budget (default 100 MB) that includes the WAL and SHM files. |
| STO-05 | Retention and aggregation tiers. Evidence around incidents is kept in preference to routine metrics. |
| STO-06 | Integrity checks, controlled WAL checkpoints, recovery from interrupted transactions. |
| STO-07 | A minimal, bounded emergency log when the database is unavailable. |
| STO-08 | Crash dumps are referenced by path and metadata, never copied into the database. |
| STO-09 | The dashboard has read-only database access. |

### Analysis (ANA)

| ID | Requirement |
|---|---|
| ANA-01 | Deterministic rule engine in Rust; no external AI. |
| ANA-02 | Correlate metrics, events, WHEA errors, driver changes, processes, thermals, memory pressure, storage errors, dump results and crash history. |
| ANA-03 | Timeline from 30 minutes before to 10 minutes after the incident, when data exists. |
| ANA-04 | Each result includes: incident ID, classification, suspected cause, confidence level, supporting, contradicting and missing evidence, alternatives, timestamps, recommended steps and analyzer version. |
| ANA-05 | Confidence comes from explainable evidence scores, not presented as a statistical probability. |
| ANA-06 | Kernel-Power 41 alone never implies a power supply fault. Missing evidence lowers confidence. Unclear causes are reported as inconclusive. |
| ANA-07 | Heavy analysis runs only after an abnormal event, when resources allow, or on request. |
| ANA-08 | On-demand crash dump analysis through WinDbg/cdb when it is installed. |

### User interfaces (UI, CLI, RPT)

| ID | Requirement |
|---|---|
| UI-01 | Qt Quick dashboard with sidebar sections: Overview, Live Monitoring, Crash History, Crash Analyzer, Hardware, Event Logs, Settings, App Performance. |
| UI-02 | Dark theme by default, optional light theme. |
| UI-03 | No continuous rendering when idle; refresh is reduced while minimized or hidden. |
| UI-04 | Downsampled charts, paginated tables, asynchronous queries; no heavy work on the UI thread. |
| UI-05 | No hard-coded live readings. Simulated data exists only in clearly labeled development modes. |
| UI-06 | Closing the dashboard ends its process and does not affect monitoring. |
| CLI-01 | CLI for status, configuration, database inspection, analysis and reports. |
| RPT-01 | Reports in JSON, HTML and plain text: inventory, configuration, crash history, timeline, events, metrics, probable causes, confidence, evidence and recommendations. |
| RPT-02 | Optional redaction of sensitive fields. |

### IPC (IPC)

| ID | Requirement |
|---|---|
| IPC-01 | Local named pipe only; no network listener. |
| IPC-02 | Messages: status, latest metrics, monitoring controls, configuration changes, analysis requests, health and performance. |
| IPC-03 | Privileged operations are restricted to authorized local users. |
| IPC-04 | Every message is validated (size, version, schema, field ranges). |

## Non-functional requirements (NFR)

| ID | Requirement | Target |
|---|---|---|
| NFR-01 | Service average CPU | < 0.5% of total CPU |
| NFR-02 | Service idle RAM (working set) | < 30 MB |
| NFR-03 | GPU work while the UI is closed | none |
| NFR-04 | External network communication | none |
| NFR-05 | Persistent processes by default | one (the service) |
| NFR-06 | Default database budget (DB + WAL + SHM) | 100 MB |
| NFR-07 | Busy-waiting, unnecessary threads, continuous WMI polling | none |
| NFR-08 | Disk I/O | minimal; batched writes |
| NFR-09 | Optional provider overhead | reported separately |
| NFR-10 | Performance claims | only from release-build benchmarks |

## Privacy and safety (PRV)

| ID | Requirement |
|---|---|
| PRV-01 | No collection of passwords, browser history, screenshots, clipboard, keystrokes, documents, command lines or application content. |
| PRV-02 | No upload or transmission of any collected data. |
| PRV-03 | Runtime data is stored under `%ProgramData%\CrashLens` with restrictive ACLs. |
| PRV-04 | No changes to BIOS, registry, drivers, power or Windows settings, and no kernel driver installation, without explicit approval. |
| PRV-05 | The Windows service is installed only with explicit approval. |
