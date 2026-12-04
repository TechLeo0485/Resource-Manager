# Performance

> **No measurements yet.** Nothing in this document is a measured result
> until it appears in the Results section, with the build, date and method.

## Targets (service, release build)

| Metric | Target |
|---|---|
| Average CPU (of total) | < 0.5 % |
| Idle working set | < 30 MB |
| GPU use while the dashboard is closed | none |
| Network | none |
| Database + WAL + SHM | ≤ 100 MB (default budget) |
| Persistent processes | 1 |

Optional providers (NVML, SMART, ACPI) report their overhead separately.

## Method (Phase 8 and 14)

- **Build:** `cargo build --release` (thin LTO, 1 codegen unit).
- **Self-measurement:** the service records its own CPU time
  (`GetProcessTimes`), working set and private bytes
  (`GetProcessMemoryInfo`), I/O counters (`GetProcessIoCounters`), DB file
  sizes and queue drops into `resource_usage` every 60 s.
- **External check:** PerfMon / `Get-Counter '\Process(crashlens-service)\*'`
  sampled independently, so the self-measurement can be validated.
- **Soak test:** 24 h idle desktop and 2 h typical use, default
  configuration. Report average, p95 and maximum.
- **Microbenchmarks:** CPU time per sample for each sampler; writer
  throughput (rows/s) and fsyncs/s at default rates; analysis time per
  incident.

## Storage benchmark (Phase 2)

`crates/crashlens-storage/examples/storage_bench.rs` runs on the release
build in every CI run (step "Storage benchmark (release)"). Its Markdown
output appears on the run's summary page and in the `storage-bench`
artifact. Local command, where a toolchain exists:

```text
cargo run --release -p crashlens-storage --example storage_bench [-- --realtime-secs 60]
```

It measures:

1. **Peak writer throughput:** 100 000 memory rows through the writer with
   the default configuration (the producer retries on a full queue).
2. **Critical commit round trip:** 200 heartbeats, each submitted and
   flushed; median, p95 and maximum.
3. **Default rates in real time (60 s):** the load model below through the
   writer; rows/s and commits/s. Each commit is one WAL fsync
   (`synchronous=FULL`); checkpoints add a few more.
4. **Synthetic 24 h load:** one day of raw rows at default rates inserted
   directly, then maintenance at day end + 10 min, +3 days (raw expired)
   and +16 days (1-minute rows expired). Sizes are live pages
   (`page_count − freelist_count`) above an empty database, as the budget
   counts them. A steady-state size for default retention is derived from
   these.

**Load model:** 1 GPU, 2 disks, top-10 processes, 1 ACPI thermal zone.
Every 5 s a `system`, `cpu` and `memory` row; every 10 s a `gpu` and a
`sensor` row; every 15 s two `disk` rows; every 30 s ten `process` rows and
a heartbeat. 1.27 rows/s, 109 440 rows/day. Windows events and logs are
not included (machine-dependent).

**Caveats:** CI runners are shared virtual machines, so absolute speeds
vary between runs and differ from a desktop. The real-time run uses memory
rows for every table; the commit pattern depends on timing and row count,
not the table.

## Design choices for low overhead

As written in iteration 11 (unverified, unmeasured):

- No async runtime. Four service threads, each blocked on a kernel object:
  the scheduler waits on the stop event with a timeout until the next
  task is due (`WaitForMultipleObjects`); the event reader waits on the
  Event Log signal event; the pipe server waits on an overlapped connect;
  the writer waits on its queue.
- Event Log via `EvtSubscribe` pull subscriptions: Windows signals an event
  when records arrive, and the reader drains them in batches of 64. No
  timer-driven polling.
- PDH and native APIs for metrics; no WMI at all so far (inventory comes
  from the registry and the loaded-driver list).
- Batched SQLite writes; only critical rows (heartbeat, clean stop, error
  logs) fsync on their own.
- Unavailable sensors are recorded once per change, not at every sample.
- The resource governor doubles optional intervals (CPU, memory, disk, GPU,
  temperature, processes, drive health, driver inventory) per level, up to
  ×8, when the service exceeds `governor.max_cpu_pct` or
  `max_working_set_mb`. Heartbeat, maintenance, self-monitoring and crash
  detection are never slowed.
- Self-measurement (`resource_usage`) runs every `governor.evaluation_secs`
  (default 60 s).
- Dashboard: no refresh while a page is not shown. Overview refreshes every
  5 s and Live/App Performance every 10 s, only while visible. Charts get at
  most two points per bucket (about one bucket per 2 px).

## Service overhead measurement

`scripts\benchmark.ps1` samples the running `crashlens-service` process
with Windows performance counters (CPU % of all cores, working set,
private bytes, I/O rates) and writes average, p95 and maximum to
`benchmarks\service-<date>.md`. It is read-only and must be run by the
user against a release build. **It has not been run yet.**

## Expected costs (estimates, to be replaced by measurements)

| Item | Estimate | Basis |
|---|---|---|
| Heartbeat fsync | 2 880 per day at 30 s | interval arithmetic |
| Raw metric rows | ~100k per day | default intervals, 2 disks, top-10 processes |
| DB growth | 6–8 MB per day raw before aggregation | ~60–80 B per row including indexes |

## Results

| Date | Build | Scenario | Avg CPU | Working set | DB size | Notes |
|---|---|---|---|---|---|---|
| — | — | — | — | — | — | No measurements yet |
