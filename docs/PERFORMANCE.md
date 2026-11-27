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

## Design choices for low overhead

- No async runtime. A few threads sleeping on kernel objects (waitable
  timer, pipe, queue).
- Event Log via push subscriptions, not polling.
- PDH and native APIs for metrics. WMI only for rare inventory queries.
- Batched SQLite writes; only critical rows fsync on their own.
- Samplers reuse buffers; no per-sample heap growth.
- The resource governor lengthens optional intervals (process, GPU, sensors)
  when the budget is exceeded; core detection (events, heartbeat) is never
  throttled.
- The dashboard renders only on change, and pauses refreshes while hidden or
  minimized.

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
