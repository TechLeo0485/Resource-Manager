# CrashLens

A lightweight, fully local Windows tool that watches system health, keeps
diagnostic evidence, and helps find out **why** a desktop crashes, freezes,
shows a blue screen or restarts unexpectedly.

> **Status: early development.** Phase 1 is complete (CI green); Phase 2
> (storage) is in progress. The monitoring service does not monitor yet. See [DEVELOPMENT_STATUS.md](DEVELOPMENT_STATUS.md)
> for what works and what is still unverified.

## Design goals

- **Local only.** No network communication, telemetry or cloud services.
- **Very low overhead.** Targets: below 0.5% average CPU and below 30 MB idle
  RAM for the service; no UI process unless you open the dashboard.
- **Honest data.** Readings that are not available are shown as
  unavailable, with the reason. Diagnoses come with supporting,
  contradicting and missing evidence, and are marked inconclusive when the
  evidence does not support a cause.

## Components

| Crate | Purpose |
|---|---|
| `crashlens-core` | Shared types, configuration, event catalog, bounded queues |
| `crashlens-platform-windows` | Native Windows API access (the only crate with `unsafe`) |
| `crashlens-collector` | Metric samplers |
| `crashlens-storage` | SQLite (WAL), migrations, retention |
| `crashlens-analyzer` | Deterministic, evidence-based root cause engine |
| `crashlens-ipc` | Named-pipe message protocol |
| `crashlens-service` | Background monitoring service |
| `crashlens-cli` | `crashlens` command-line tool |
| `crashlens-ui` | Qt 6 / QML dashboard (CXX-Qt) |

Details: [ARCHITECTURE.md](ARCHITECTURE.md).

## Building

### On GitHub Actions (primary)

Every push to `main` and every pull request runs `.github/workflows/ci.yml`
on `windows-latest`:

- **core**: rustfmt, clippy (`-D warnings`), tests, release build of the
  service and CLI.
- **ui**: installs Qt 6.8.3 (MSVC 2022 64-bit), builds the dashboard, and
  bundles the Qt runtime with `windeployqt`.

Binaries and the resolved `Cargo.lock` are uploaded as workflow artifacts.
When formatting differs, a `rustfmt-patch` artifact is uploaded too; apply
it with `git apply rustfmt.patch`.

### Locally

Requirements:

| Tool | Version |
|---|---|
| Rust (rustup) | stable, `x86_64-pc-windows-msvc` |
| Visual Studio 2022 Build Tools | "Desktop development with C++" (MSVC v143) |
| Windows SDK | 10.0.22621 or newer |
| Qt (dashboard only) | 6.8.x, `msvc2022_64`, including Qt Quick Controls |
| Debugging Tools for Windows (optional) | for crash dump analysis (Phase 13) |

```powershell
scripts\setup.ps1                 # read-only check of the toolchain
scripts\build.ps1 -NoUi -Test     # core crates and tests, no Qt needed
$env:QMAKE = 'C:\Qt\6.8.3\msvc2022_64\bin\qmake.exe'
scripts\build.ps1 -Release        # everything, including the dashboard
```

## Running (what works today)

```powershell
crashlens config defaults                 # print the default configuration
crashlens config validate config\default.toml
crashlens db init --db .\local\test.db    # create a database
crashlens db status --db .\local\test.db  # schema, journal mode, size, integrity
crashlens snapshot                        # uptime and memory, read-only
crashlens events                          # watched Windows events
crashlens-service --check --data-dir .\local\data
crashlens-ui                              # dashboard shell (placeholder pages)
```

The service does not run continuously yet, and nothing installs it as a
Windows service.

## Troubleshooting

| Problem | Fix |
|---|---|
| `qmake not found` / CXX-Qt build error | Set `QMAKE` to the full path of Qt's `qmake.exe` (MSVC build, not MinGW). |
| `link.exe` errors mentioning Git | Git's `usr\bin\link.exe` is shadowing MSVC. Build from a "Developer PowerShell for VS 2022", or make sure rustup's MSVC detection runs (do not put Git's `usr\bin` before MSVC on PATH). |
| Dashboard starts and exits, or reports missing Qt DLLs | Run `windeployqt --qmldir crates\crashlens-ui\qml crashlens-ui.exe`, or use the CI artifact, which is already bundled. |
| `crashlens-service --check` fails with access denied | The default data directory is `%ProgramData%\CrashLens`. Use `--data-dir` while developing. |

## Documentation

[REQUIREMENTS.md](REQUIREMENTS.md) · [PROJECT_PLAN.md](PROJECT_PLAN.md) ·
[ARCHITECTURE.md](ARCHITECTURE.md) · [DEVELOPMENT_STATUS.md](DEVELOPMENT_STATUS.md) ·
[CHANGELOG.md](CHANGELOG.md) · [docs/DATABASE_SCHEMA.md](docs/DATABASE_SCHEMA.md) ·
[docs/DIAGNOSTIC_RULES.md](docs/DIAGNOSTIC_RULES.md) ·
[docs/PERFORMANCE.md](docs/PERFORMANCE.md) · [docs/SECURITY.md](docs/SECURITY.md)
