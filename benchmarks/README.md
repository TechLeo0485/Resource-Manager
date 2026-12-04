# Benchmarks

Measurements of CrashLens's own overhead. Only numbers from a release
build count, and only recorded numbers may be cited in
`docs/PERFORMANCE.md`.

| File | Produced by |
|---|---|
| `service-<date>.md` | `scripts\benchmark.ps1` against a running release service (read-only sampling of the process counters) |
| Storage benchmark | CI step "Storage benchmark (release)" (`crates/crashlens-storage/examples/storage_bench.rs`); see the run summary and the `storage-bench` artifact |

These files describe one machine. Check them for machine-specific details
before committing; anything sensitive belongs in `local/` instead.
